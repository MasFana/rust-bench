#!/usr/bin/env bash
# Build statically linked rust-bench for x86_64 and aarch64 (glibc, +crt-static).
# Outputs dist/rust-bench-x64, dist/rust-bench-arm64 and dist/SHA256SUMS.
#
# DNS uses hickory-resolver (pure Rust) on purpose: static glibc's getaddrinfo
# goes through NSS/dlopen and can crash in a static binary.
#
# arm64 needs a cross gcc. Provide one of:
#   ARM64_CC=aarch64-linux-gnu-gcc          (Debian/Ubuntu cross package)
#   ARM64_TOOLCHAIN=/path/to/toolchain      (Bootlin root, gcc under bin/)
# or have aarch64-linux-gnu-gcc / aarch64-buildroot-linux-gnu-gcc on PATH.
set -euo pipefail

cd "$(dirname "$0")/.."
mkdir -p dist

find_arm_cc() {
  if [ -n "${ARM64_CC:-}" ]; then echo "$ARM64_CC"; return; fi
  for c in aarch64-linux-gnu-gcc aarch64-buildroot-linux-gnu-gcc; do
    if command -v "$c" >/dev/null 2>&1; then command -v "$c"; return; fi
  done
  if [ -n "${ARM64_TOOLCHAIN:-}" ]; then
    for c in aarch64-linux-gnu-gcc aarch64-buildroot-linux-gnu-gcc; do
      if [ -x "$ARM64_TOOLCHAIN/bin/$c" ]; then echo "$ARM64_TOOLCHAIN/bin/$c"; return; fi
    done
  fi
  echo ""
}

build_x64() {
  echo "==> x86_64 static (glibc)"
  RUSTFLAGS="-C target-feature=+crt-static" \
    cargo build --release --target x86_64-unknown-linux-gnu
  cp target/x86_64-unknown-linux-gnu/release/rust-bench dist/rust-bench-x64
}

build_arm64() {
  local cc; cc="$(find_arm_cc)"
  if [ -z "$cc" ]; then
    echo "error: no aarch64 cross gcc found (set ARM64_CC or ARM64_TOOLCHAIN)" >&2
    exit 1
  fi
  local prefix; prefix="$(basename "$cc")"; prefix="${prefix%gcc}"
  echo "==> aarch64 static (glibc) using $cc"
  export PATH="$(dirname "$cc"):$PATH"
  export "CC_aarch64_unknown_linux_gnu=${prefix}gcc"
  export "AR_aarch64_unknown_linux_gnu=${prefix}ar"
  export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER="${prefix}gcc"
  RUSTFLAGS="-C target-feature=+crt-static" \
    cargo build --release --target aarch64-unknown-linux-gnu
  cp target/aarch64-unknown-linux-gnu/release/rust-bench dist/rust-bench-arm64
}

build_x64
build_arm64

echo "==> checksums"
(cd dist && sha256sum rust-bench-x64 rust-bench-arm64 > SHA256SUMS && cat SHA256SUMS)

echo "==> verify"
file dist/rust-bench-x64 dist/rust-bench-arm64
for b in dist/rust-bench-x64 dist/rust-bench-arm64; do
  if [ "$(readelf -d "$b" 2>/dev/null | grep -c NEEDED)" -eq 0 ]; then
    echo "ok: $b is static"
  else
    echo "error: $b is not static" >&2
    exit 1
  fi
done
