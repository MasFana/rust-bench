# Changelog

All notable changes to this project are documented here.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
This project uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.0] - 2026-11-30

### Added

- Closed workload model (`-c`) and open workload model (`-r`, `--rate-start/--rate-end`).
- Coordinated-omission-corrected latency via HdrHistogram, with a cap on synthetic
  samples during long stalls.
- Human, JSON, and NDJSON output; optional `--output-file`.
- SLO gates for p99, error rate, and minimum RPS, with exit code 1 on violation.
- HTTP/2 prior knowledge, insecure TLS, keepalive control, custom method, headers,
  inline and file bodies.
- Static builds for x86_64 and aarch64 musl, plus x86_64 glibc.
- CI (fmt, clippy, tests, cross builds) and tagged release automation.
