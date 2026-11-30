# Contributing

## Setup

1. Install Rust via [rustup](https://rustup.rs). The pinned toolchain in
   `rust-toolchain.toml` is installed automatically on first build.
2. Optional, for static builds: an `x86_64` and/or `aarch64` musl cross compiler
   from [musl.cc](https://musl.cc), on `PATH` or via `MUSL_CROSS_X64` /
   `MUSL_CROSS_ARM64`.

```bash
make test
make lint
make dist
```

## Before opening a pull request

- `cargo fmt --all` and `cargo clippy --all-targets -- -D warnings` pass.
- New behavior has a unit test where practical.
- Output schema changes are called out, since downstream tooling parses the JSON.
- Keep PRs focused. Unrelated refactors belong in their own change.

## Commit messages

Short imperative subject, blank line, then a body explaining why when the change is
not obvious. Example:

```
Add ramp-rate clamp test

Ramp interpolation was untested past the run duration.
```

## Reporting bugs

Include the command line, the tool version (`rust-bench --version`), the platform,
and the relevant report fields. Redact hostnames and credentials from URLs.

## License

By contributing you agree that your changes are licensed under the MIT license.
