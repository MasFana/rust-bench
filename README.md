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

Prebuilt static binaries are committed in `dist/` (also attached to releases), so a
clone is ready to run. To rebuild them:

```bash
./scripts/build.sh      # static x86_64 + static aarch64, into dist/
```

| Binary | Target | Linkage |
|---|---|---|
| `dist/rust-bench-x64` | x86_64-unknown-linux-gnu | static-pie |
| `dist/rust-bench-arm64` | aarch64-unknown-linux-gnu | static |

Both are fully static (`+crt-static`), so they run on any Linux of the same
architecture without libc. `ring` (used by rustls) compiles C, so building the
arm64 target needs an aarch64 cross compiler: install `gcc-aarch64-linux-gnu` and
`libc6-dev-arm64-cross` on Debian/Ubuntu, or set `ARM64_CC` / `ARM64_TOOLCHAIN` to a
[Bootlin](https://toolchains.bootlin.com) toolchain root.

Static glibc cannot resolve names through `getaddrinfo` (NSS uses `dlopen`, which
crashes in a static binary), so these builds use the pure-Rust `hickory-resolver`.
`/etc/hosts` and `/etc/resolv.conf` are still honored.

## Quick start

```bash
B=./dist/rust-bench-x64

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

## How it works

```mermaid
flowchart TD
    A["CLI arguments"] --> B["Config::from_args<br/>validate URL, rates, limits"]
    B --> C{"warmup set?"}
    C -->|"yes"| D["discard samples until warmup ends"]
    C -->|"no"| E["measure from first request"]
    D --> F{"workload model"}
    E --> F

    F -->|"closed (-c N)"| G["N worker tasks<br/>each waits for its response"]
    F -->|"open (-r, ramp)"| H["pacer sends at fixed rate<br/>semaphore bounds in-flight"]

    G --> I["reqwest client<br/>keepalive, TLS, optional h2c"]
    H --> I

    I --> J["record sample in thread-local shard<br/>HdrHistogram + status/error counters"]

    J --> K{"duration elapsed<br/>or Ctrl-C?"}
    K -->|"no"| F
    K -->|"yes"| L["merge shards"]

    L --> M["report: percentiles, RPS, errors, SLO verdict"]

    M --> N{"output mode"}
    N -->|"human"| O["progress + report on stderr"]
    N -->|"json"| P["pretty JSON on stdout"]
    N -->|"ndjson"| Q["1 Hz interval lines, then final report"]

    M --> R{"SLO thresholds"}
    R -->|"none or pass"| S["exit 0"]
    R -->|"violated"| T["exit 1"]
```

Each request is timed from its start in the closed model, and from its intended
arrival time in the open model. The latter is what corrects coordinated omission.
Samples go into per-thread histogram shards to keep contention low, and the shards
are merged once at the end.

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
scripts/build.sh            static x64 + arm64
dist/                       prebuilt static binaries (x64, arm64) + SHA256SUMS
results/                    local benchmark runs (git ignored)
.github/workflows/          CI and release automation
.agents/skills/rust-bench/  agent skill (usage and judging rules)
```

## License

MIT, see [LICENSE](LICENSE).
