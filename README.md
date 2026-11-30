# rust-bench

HTTP load and stress tester with two workload models, coordinated-omission-corrected
latency, JSON output, and SLO exit codes. Single Rust binary, no runtime dependencies.

- Closed model: `-c N` keeps N workers busy, each waiting for its response.
- Open model: `-r RPS` or `--rate-start/--rate-end` sends at a fixed arrival rate,
  independent of response time.
- Latency percentiles from HdrHistogram, including p99.9 and p99.99.
- Output as human-readable text, JSON, or NDJSON time series.
- SLO gates (`--max-p99-ms`, `--max-error-rate`, `--min-rps`) return exit code 1 on breach.

## Install

Prebuilt binaries are attached to releases, or build your own:

```bash
./scripts/build.sh      # x86_64 glibc + x86_64 musl + aarch64 musl, into dist/
```

| Binary | Target | Linkage |
|---|---|---|
| `dist/rust-bench-x64` | x86_64-unknown-linux-gnu | dynamic glibc |
| `dist/rust-bench-musl64` | x86_64-unknown-linux-musl | static |
| `dist/rust-bench-arm64` | aarch64-unknown-linux-musl | static |

The musl builds need a musl C compiler because `ring` (used by rustls) compiles C.
Put `x86_64-linux-musl-gcc` / `aarch64-linux-musl-gcc` on `PATH`, or point
`MUSL_CROSS_X64` / `MUSL_CROSS_ARM64` at the matching
[musl.cc](https://musl.cc) toolchain root.

## Quick start

```bash
B=./dist/rust-bench-musl64

# closed load test
$B https://api.example.com/health -c 100 -d 60s --warmup 5s --output json

# open load test with an SLO gate (exit 1 on breach)
$B https://api.example.com/health -r 2000 -d 60s \
  --max-p99-ms 200 --max-error-rate 0.01 --min-rps 1800

# stress ramp: find the saturation point
$B https://api.example.com/health --rate-start 100 --rate-end 5000 \
  -d 120s --max-inflight 4096 --output ndjson
```

Other flags: `-n N` stop after N requests, `-X` method, `-H` header (repeatable),
`-b` body, `--body-file`, `--http2`, `--insecure`, `--no-keepalive`, `--timeout`,
`--threads`, `-q`, `--output-file`. `--help` lists everything.

## Reading results

Human mode prints progress and the report to stderr. `--output json` prints only the
final pretty report to stdout. `--output ndjson` prints one interval line per second,
then the final report.

| Field | Meaning |
|---|---|
| `summary.throughput_rps` | completed requests per second |
| `summary.successful` / `failed` / `error_rate` | 2xx count, remainder, failed/total |
| `summary.max_inflight` | peak observed concurrency |
| `latency_ms.p50` ... `p99.99` | latency percentiles in ms |
| `status_codes` / `errors` | counts per status code and error kind |
| `coordinated_omission_corrected` | true for the open model |
| `slo.evaluated` / `passed` / `violations` | threshold verdict |

Judge on percentiles, not `mean`. A large gap between p99.9 and p99 means a long tail.
In the open model, `throughput_rps` below the offered rate means the server or the
generator could not keep up. In the closed model, latency is service time at fixed
concurrency, so it does not describe capacity. Little's Law helps:
`concurrency ≈ RPS × latency`.

## Development

```bash
make test        # unit tests
make lint        # rustfmt check + clippy -D warnings
make dist        # all three binaries + SHA256SUMS
```

The toolchain is pinned in `rust-toolchain.toml`.

## Layout

```
src/main.rs                 implementation
scripts/build.sh            cross-build x64, musl64, arm64
dist/                       build output (git ignored)
results/                    saved benchmark runs
.github/workflows/          CI and release automation
.agents/skills/rust-bench/  agent skill (usage and judging rules)
```

## License

MIT, see [LICENSE](LICENSE).
