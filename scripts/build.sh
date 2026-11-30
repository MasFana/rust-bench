#!/usr/bin/env bash
# Build rust-bench for x86_64 and aarch64, musl static plus x86_64 glibc.
# Outputs to dist/ with SHA256SUMS.
#
# Cross compilers (rustls/ring needs a real musl C compiler):
#   x86_64:  x86_64-linux-musl-gcc  in PATH, or MUSL_CROSS_X64=/path/to/x86_64-linux-musl-cross
#   aarch64: aarch64-linux-musl-gcc in PATH, or MUSL_CROSS_ARM64=/path/to/aarch64-linux-musl-cross
set -euo pipefail

cd "$(dirname "$0")/.."
mkdir -p dist

X64_MUSL="${MUSL_CROSS_X64:-/tmp/opencode/x86_64-linux-musl-cross}"
ARM_MUSL="${MUSL_CROSS_ARM64:-/tmp/opencode/aarch64-linux-musl-cross}"

resolve_cc() { # $1 = gcc name, $2 = toolchain root
  if command -v "$1" >/dev/null 2>&1; then
    dirname "$(command -v "$1")"
  elif [ -x "$2/bin/$1" ]; then
    echo "$2/bin"
  else
    echo ""
  fi
}

build_target() { # $1 = rust target triple, $2 = output suffix
  local triple="$1" suffix="$2"
  local upper; upper="$(echo "$triple" | tr '[:lower:]-' '[:upper:]_')"
  local cc="" prefix=""
  case "$triple" in
    x86_64-unknown-linux-musl)  prefix=x86_64-linux-musl;  cc="$(resolve_cc x86_64-linux-musl-gcc  "$X64_MUSL")" ;;
    aarch64-unknown-linux-musl) prefix=aarch64-linux-musl; cc="$(resolve_cc aarch64-linux-musl-gcc "$ARM_MUSL")" ;;
  esac
  if [ -n "$cc" ]; then
    export "CC_${triple//-/_}=$prefix-gcc"
    export "AR_${triple//-/_}=$prefix-ar"
    export "CARGO_TARGET_${upper}_LINKER=$prefix-gcc"
    export PATH="$cc:$PATH"
  elif [[ "$triple" == *musl* ]]; then
    echo "error: no $prefix-gcc found (set MUSL_CROSS_X64/MUSL_CROSS_ARM64)" >&2
    exit 1
  fi
  echo "==> $triple -> dist/rust-bench-$suffix"
  cargo build --release --target "$triple"
  cp "target/$triple/release/rust-bench" "dist/rust-bench-$suffix"
}

build_target x86_64-unknown-linux-gnu  x64
build_target x86_64-unknown-linux-musl musl64
build_target aarch64-unknown-linux-musl arm64

echo "==> checksums"
(cd dist && sha256sum rust-bench-* > SHA256SUMS && cat SHA256SUMS)

echo "==> verify"
file dist/rust-bench-*
