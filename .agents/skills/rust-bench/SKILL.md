---
name: rust-bench
description: Run HTTP load/stress/soak benchmarks and judge results. Use when asked to benchmark, load-test, stress-test, or measure latency/throughput of a web API or endpoint, or to gate a service on SLO (p99, error rate, RPS) — closed and open workload models, coordinated-omission-corrected latencies, JSON/NDJSON report, pass/fail exit code.
---

# rust-bench — HTTP load & stress tester

Binaries (repo root = crate root of this skill's project):

| Path | Target | Linkage |
|---|---|---|
| `dist/rust-bench-musl64` | x86_64-unknown-linux-musl | static-pie, portable |
| `dist/rust-bench-arm64` | aarch64-unknown-linux-musl | static, ARM64 |
| `dist/rust-bench-x64` | x86_64-unknown-linux-gnu | dynamic glibc |
| `target/release/rust-bench` | host | after a plain `cargo build --release` |

Prefer `dist/rust-bench-musl64` on x86_64 and `dist/rust-bench-arm64` on ARM64. All
are stripped, LTO, `--release`. Rust, `tokio` + `reqwest`(rustls), `HdrHistogram`.

Rebuild all: `./scripts/build.sh` (or `make dist`). Glibc only: `cargo build --release`.
The musl builds need an x86_64/aarch64 musl C compiler for `ring` (see README; set
`MUSL_CROSS_X64` / `MUSL_CROSS_ARM64` or put `*-linux-musl-gcc` on `PATH`).

Two workload models, one binary:

| Model | Flag | Behaviour | Use for |
|---|---|---|---|
| closed | `-c N` (default 50) | N workers, each waits for its response | fixed-connection capacity |
| open | `-r RPS`, or `--rate-start/--rate-end` (ramp) | fixed arrival rate, independent of response time | real traffic shape, saturation point |

`--max-inflight` (default 1024) bounds concurrent requests in open model; hitting it = generator/server saturation.

## Recipes

```bash
B=./dist/rust-bench-musl64

# load, closed
$B https://api.example.com/health -c 100 -d 60s --output json

# load, open + warmup + SLO gate (CI)
$B https://api.example.com/health -r 2000 -d 60s --warmup 5s \
  --max-p99-ms 200 --max-error-rate 0.01 --min-rps 1800 --output json; echo "exit=$?"

# stress: find saturation point
$B https://api.example.com/health --rate-start 100 --rate-end 5000 -d 120s \
  --max-inflight 4096 --output ndjson

# spike / soak / scalability
$B URL -r 5000 -d 5s        # spike: sharp jump
$B URL -r 1000 -d 2h        # soak: leak/degradation watch (interval lines)
$B URL --rate-start 100 --rate-end 5000 -d 600s   # scalability: gradual ramp

# POST body + headers, h2c, self-signed TLS
$B URL -X POST -H 'Content-Type: application/json' -b '{"u":1}' -r 500 -d 30s
$B http://localhost:8080/ --http2 -r 1000 -d 20s
$B https://staging.local/ --insecure -c 50 -d 20s
```

Also: `-n N` (stop after N requests), `--body-file F`, `--no-keepalive`, `--timeout 10s`, `--threads N` (default = logical CPUs), `-q` (suppress report; note: in human mode this silences everything), `--output-file F` (always writes pretty JSON, any mode). Keep the repo clean: write saved runs to `results/`.

## Reading the output

Human mode = report on stderr, 1 Hz progress lines. `--output json` = pretty report on stdout, no progress. `--output ndjson` = 1 Hz interval lines, then one final report line.

| Field (JSON) | Meaning |
|---|---|
| `summary.throughput_rps` | completed requests/s (not only good ones) |
| `summary.successful` / `failed` / `error_rate` | 2xx count, remainder, failed/total |
| `summary.max_inflight` | observed peak concurrency |
| `summary.throughput_mbps` | received payload rate |
| `latency_ms.p50…p99.99` | percentiles, ms; `mean`/`stddev` also present |
| `status_codes`, `errors` | per-code counts; error kinds `timeout|connect|body|decode|redirect|request|other` |
| `coordinated_omission_corrected` | true for open model only |
| `slo.evaluated/passed/violations` | threshold verdict |
| `notes`, `config`, `environment`, `schema_version` | semantics + config echo + host |

Exit codes: `0` = no thresholds or SLO passed; `1` = SLO violated (or fatal error).

## Judging results (rules, not vibes)

1. Never judge on `mean`. Read `p99`/`p99.9`; a p99.9 ≫ p99 ≫ p50 gap = long tail, report it.
2. Open model corrects coordinated omission: latency measured from each request's *intended* start. So `throughput_rps` below `rate_rps` means the server or generator fell behind, not that the tool throttled.
3. Closed model reports *service* latency at fixed concurrency, not arrival-rate behaviour. Do not extrapolate capacity from it.
4. Little's Law: `concurrency ≈ RPS × latency`. At saturation, `max_inflight` approaches `--max-inflight` while RPS plateaus and errors/latency climb — that plateau is the saturation point.
5. Capacity claim valid only if the load generator was not the bottleneck: client CPU not pegged, `max_inflight` well under the cap, achieved RPS ≈ offered RPS.
6. Soak: compare interval lines over time; rising latency at flat RPS = degradation/leak.

## Limits

- One URL/method template per run; no multi-step scenarios, no think time.
- Client-side latency (includes network), not server processing time.
- If the generator itself saturates, CO correction over-reports latency. Use `--threads`, multiple instances, and aggregate.
- Hundreds of thousands of RPS: run several instances in parallel; one process has more overhead than `wrk2`.
- CO synthetic samples are capped at 10000 steps per stall (`MAX_CO_STEPS` in `src/main.rs`).

## Verification loop

```bash
$B http://127.0.0.1:8391/ -r 200 -d 3s --output json | jq '.summary,.latency_ms,.slo'
$B http://127.0.0.1:9/ -c 2 -d 2s --output json | jq -c '.errors'    # dead port -> {"connect":N}
```

Report conclusions with the evidence fields you read, never with an invented number.
