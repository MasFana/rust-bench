//! rust-bench — efficient HTTP load & stress tester with AI-friendly JSON output.
//!
//! Output schema (schema_version = "1.0"):
//!   summary{total_requests, successful, failed, error_rate, throughput_rps, ...}
//!   latency_ms{min, mean, max, stddev, p50, p75, p90, p95, p99, p99.9, p99.99}
//!   status_codes{ "<code>": count }, errors{ "<kind>": count }
//!   coordinated_omission_corrected: bool, slo{evaluated, passed, violations[]}
//!
//! Exit code: 0 = SLO passed / no thresholds, 1 = SLO violated.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use clap::{Parser, ValueEnum};
use hdrhistogram::Histogram;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{Client, Method, Request};
use serde::Serialize;
use tokio::sync::{watch, Semaphore};

const HIST_LOW: u64 = 1;
const HIST_HIGH: u64 = 60_000_000; // 60 s in microseconds (saturating)
const HIST_SIGFIG: u8 = 3; // ~0.1% value error
const MAX_CO_STEPS: u64 = 10_000; // cap coordinated-omission synthetic samples (CPU guard)

// ---------------- CLI ----------------
#[derive(Copy, Clone, Debug, ValueEnum, PartialEq, Eq)]
enum OutputMode {
    Human,
    Json,
    Ndjson,
}

#[derive(Parser, Debug)]
#[command(
    name = "rust-bench",
    version,
    about = "Efficient HTTP load & stress tester (AI-friendly output)"
)]
struct Args {
    /// Target URL
    url: String,
    #[arg(short = 'X', long, default_value = "GET")]
    method: String,
    /// Header "Key: Value" (repeatable)
    #[arg(short = 'H', long = "header")]
    headers: Vec<String>,
    #[arg(short = 'b', long)]
    body: Option<String>,
    #[arg(long)]
    body_file: Option<String>,

    /// Closed model: number of concurrent workers
    #[arg(short = 'c', long, default_value_t = 50)]
    concurrency: usize,
    /// Open model: constant arrival rate (req/s)
    #[arg(short = 'r', long)]
    rate: Option<f64>,
    /// Stress/ramp: start rate (req/s)
    #[arg(long)]
    rate_start: Option<f64>,
    /// Stress/ramp: end rate (req/s)
    #[arg(long)]
    rate_end: Option<f64>,

    #[arg(short = 'd', long, value_parser = humantime::parse_duration, default_value = "30s")]
    duration: Duration,
    #[arg(long, value_parser = humantime::parse_duration, default_value = "0s")]
    warmup: Duration,
    /// Stop after N requests (alternative to duration)
    #[arg(short = 'n', long)]
    requests: Option<u64>,
    #[arg(long, value_parser = humantime::parse_duration, default_value = "10s")]
    timeout: Duration,
    /// Open model: max in-flight requests (bounds concurrency / detects saturation)
    #[arg(long, default_value_t = 1024)]
    max_inflight: usize,

    #[arg(long)]
    http2: bool, // force h2 prior knowledge (h2c)
    #[arg(long)]
    insecure: bool, // accept invalid TLS certs
    #[arg(long)]
    no_keepalive: bool, // disable connection reuse

    #[arg(long, value_enum, default_value_t = OutputMode::Human)]
    output: OutputMode,
    #[arg(long)]
    output_file: Option<String>,

    // SLO thresholds -> exit code 1 on violation
    #[arg(long)]
    max_p99_ms: Option<f64>,
    #[arg(long)]
    max_error_rate: Option<f64>, // 0..1
    #[arg(long)]
    min_rps: Option<f64>,

    #[arg(long, default_value_t = num_cpus::get())]
    threads: usize,
    #[arg(short = 'q', long)]
    quiet: bool,
}

// ---------------- Config ----------------
#[derive(Clone)]
struct Config {
    url: String,
    method: String,
    headers: Vec<String>,
    body: Option<Vec<u8>>,
    open: bool,
    ramp: bool,
    concurrency: usize,
    rate: f64,
    rate_start: f64,
    rate_end: f64,
    duration: Duration,
    warmup: Duration,
    requests: Option<u64>,
    timeout: Duration,
    max_inflight: usize,
    http2: bool,
    insecure: bool,
    no_keepalive: bool,
    output: OutputMode,
    output_file: Option<String>,
    max_p99_ms: Option<f64>,
    max_error_rate: Option<f64>,
    min_rps: Option<f64>,
    threads: usize,
    quiet: bool,
}

impl Config {
    fn from_args(a: Args) -> Result<Self> {
        reqwest::Url::parse(&a.url).context("invalid URL")?;
        let open = a.rate.is_some() || a.rate_start.is_some();
        let ramp = a.rate_start.is_some() && a.rate_end.is_some();
        let rate = a.rate.or(a.rate_start).unwrap_or(1.0);
        let rate_start = a.rate_start.unwrap_or(rate);
        let rate_end = a.rate_end.unwrap_or(rate);
        if open && (rate <= 0.0 || rate_start <= 0.0 || rate_end <= 0.0) {
            bail!("rates must be > 0");
        }
        if a.concurrency == 0 {
            bail!("concurrency must be >= 1");
        }
        if a.max_inflight == 0 {
            bail!("max-inflight must be >= 1");
        }
        if a.threads == 0 {
            bail!("threads must be >= 1");
        }
        if let Some(er) = a.max_error_rate {
            if !(0.0..=1.0).contains(&er) {
                bail!("max-error-rate must be in [0,1]");
            }
        }
        let body = if let Some(p) = &a.body_file {
            Some(std::fs::read(p).with_context(|| format!("read body file {p}"))?)
        } else {
            a.body.as_ref().map(|s| s.clone().into_bytes())
        };
        Ok(Self {
            url: a.url,
            method: a.method.to_uppercase(),
            headers: a.headers,
            body,
            open,
            ramp,
            concurrency: a.concurrency,
            rate,
            rate_start,
            rate_end,
            duration: a.duration,
            warmup: a.warmup,
            requests: a.requests,
            timeout: a.timeout,
            max_inflight: a.max_inflight,
            http2: a.http2,
            insecure: a.insecure,
            no_keepalive: a.no_keepalive,
            output: a.output,
            output_file: a.output_file,
            max_p99_ms: a.max_p99_ms,
            max_error_rate: a.max_error_rate,
            min_rps: a.min_rps,
            threads: a.threads,
            quiet: a.quiet,
        })
    }
    fn rate_at(&self, elapsed: f64) -> f64 {
        if self.ramp {
            let frac = (elapsed / self.duration.as_secs_f64().max(1e-9)).clamp(0.0, 1.0);
            self.rate_start + (self.rate_end - self.rate_start) * frac
        } else {
            self.rate
        }
    }
}

// ---------------- Error classification ----------------
#[derive(Copy, Clone, Eq, Hash, PartialEq, Debug)]
enum ErrorKind {
    Timeout,
    Connect,
    Body,
    Decode,
    Redirect,
    Request,
    Other,
}
impl ErrorKind {
    fn from_reqwest(e: &reqwest::Error) -> Self {
        if e.is_timeout() {
            Self::Timeout
        } else if e.is_connect() {
            Self::Connect
        } else if e.is_body() {
            Self::Body
        } else if e.is_decode() {
            Self::Decode
        } else if e.is_redirect() {
            Self::Redirect
        } else if e.is_request() {
            Self::Request
        } else {
            Self::Other
        }
    }
    fn as_str(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Connect => "connect",
            Self::Body => "body",
            Self::Decode => "decode",
            Self::Redirect => "redirect",
            Self::Request => "request",
            Self::Other => "other",
        }
    }
}

// ---------------- Sharded stats (low contention) ----------------
struct Shard {
    hist: Histogram<u64>,
    status: HashMap<u16, u64>,
    errors: HashMap<ErrorKind, u64>,
    total: u64,
    ok: u64,
    err: u64,
    bytes: u64,
}
impl Shard {
    fn new() -> Result<Self> {
        Ok(Self {
            hist: Histogram::<u64>::new_with_bounds(HIST_LOW, HIST_HIGH, HIST_SIGFIG)?,
            status: HashMap::new(),
            errors: HashMap::new(),
            total: 0,
            ok: 0,
            err: 0,
            bytes: 0,
        })
    }
}
struct Stats {
    shards: Vec<Mutex<Shard>>,
    issued: AtomicU64,
    inflight: AtomicU64,
    inflight_max: AtomicU64,
}
impl Stats {
    fn new(n: usize) -> Result<Self> {
        let mut shards = Vec::with_capacity(n);
        for _ in 0..n {
            shards.push(Mutex::new(Shard::new()?));
        }
        Ok(Self {
            shards,
            issued: AtomicU64::new(0),
            inflight: AtomicU64::new(0),
            inflight_max: AtomicU64::new(0),
        })
    }
}
static NSHARDS: AtomicU64 = AtomicU64::new(0);
static SHARD_SEQ: AtomicU64 = AtomicU64::new(0);
thread_local! {
    static SHARD_IDX: u64 = SHARD_SEQ.fetch_add(1, Ordering::Relaxed) % NSHARDS.load(Ordering::Relaxed).max(1);
}

struct Sample {
    value_us: u64,
    expected_us: u64,
    co: bool,
    status: Option<u16>,
    error: Option<ErrorKind>,
    bytes: u64,
    ok: bool,
}

fn record(stats: &Stats, sample: Sample) {
    let Sample {
        value_us,
        expected_us,
        co,
        status,
        error,
        bytes,
        ok,
    } = sample;
    let idx = SHARD_IDX.with(|i| *i) as usize % stats.shards.len();
    let mut g = stats.shards[idx].lock().unwrap();
    g.total += 1;
    if ok {
        g.ok += 1;
    } else {
        g.err += 1;
    }
    g.bytes += bytes;
    if let Some(c) = status {
        *g.status.entry(c).or_insert(0) += 1;
    }
    if let Some(e) = error {
        *g.errors.entry(e).or_insert(0) += 1;
    }
    let v = value_us.min(HIST_HIGH);
    if co {
        let ei = expected_us.max(1);
        let capped = v.min(ei.saturating_mul(MAX_CO_STEPS)); // bound CPU under heavy stalls
        let _ = g.hist.record_correct(capped, ei); // value pre-clamped to HIST_HIGH
    } else {
        g.hist.saturating_record(v);
    }
}

fn sum_counters(s: &Stats) -> (u64, u64, u64, u64) {
    let (mut t, mut o, mut e, mut b) = (0, 0, 0, 0);
    for sh in &s.shards {
        let g = sh.lock().unwrap();
        t += g.total;
        o += g.ok;
        e += g.err;
        b += g.bytes;
    }
    (t, o, e, b)
}

// ---------------- Request execution ----------------
async fn fire_once(
    client: Arc<Client>,
    tmpl: Arc<Request>,
    stats: Arc<Stats>,
    measuring: Arc<AtomicBool>,
    ideal: Option<Instant>,
    expected_us: u64,
) {
    let cur = stats.inflight.fetch_add(1, Ordering::Relaxed) + 1;
    stats.inflight_max.fetch_max(cur, Ordering::Relaxed);

    let req = tmpl.try_clone().expect("cloneable request template");
    let start = Instant::now();
    let mut status = None;
    let mut error = None;
    let mut bytes = 0u64;
    let mut ok = false;

    match client.execute(req).await {
        Ok(resp) => {
            let code = resp.status().as_u16();
            status = Some(code);
            match resp.bytes().await {
                // read full body -> measure complete transfer + reuse conn
                Ok(b) => {
                    bytes = b.len() as u64;
                    ok = (200..300).contains(&code);
                }
                Err(e) => {
                    error = Some(ErrorKind::from_reqwest(&e));
                }
            }
        }
        Err(e) => {
            error = Some(ErrorKind::from_reqwest(&e));
        }
    }
    let end = Instant::now();
    if measuring.load(Ordering::Relaxed) {
        let base = ideal.unwrap_or(start); // open model: measure from intended start (CO)
        let value_us = end.duration_since(base).as_micros() as u64;
        record(
            &stats,
            Sample {
                value_us,
                expected_us,
                co: ideal.is_some(),
                status,
                error,
                bytes,
                ok,
            },
        );
    }
    stats.inflight.fetch_sub(1, Ordering::Relaxed);
}

async fn worker_closed(
    client: Arc<Client>,
    tmpl: Arc<Request>,
    stats: Arc<Stats>,
    measuring: Arc<AtomicBool>,
    stop: watch::Receiver<bool>,
    requests: Option<u64>,
) {
    loop {
        if *stop.borrow() {
            break;
        }
        if let Some(n) = requests {
            if stats.issued.fetch_add(1, Ordering::Relaxed) >= n {
                break;
            }
        }
        fire_once(
            client.clone(),
            tmpl.clone(),
            stats.clone(),
            measuring.clone(),
            None,
            0,
        )
        .await;
    }
}

async fn run_open(
    client: Arc<Client>,
    tmpl: Arc<Request>,
    stats: Arc<Stats>,
    measuring: Arc<AtomicBool>,
    cfg: Config,
    mut stop: watch::Receiver<bool>,
) {
    let sem = Arc::new(Semaphore::new(cfg.max_inflight));
    let start = Instant::now();
    let mut next = start;
    loop {
        if *stop.borrow() {
            break;
        }
        if let Some(n) = cfg.requests {
            if stats.issued.load(Ordering::Relaxed) >= n {
                break;
            }
        }
        let rate = cfg.rate_at(start.elapsed().as_secs_f64()).max(0.001);
        let period = Duration::from_secs_f64(1.0 / rate);
        next += period;
        let now = Instant::now();
        if next > now {
            tokio::select! {
                biased;
                _ = stop.changed() => break,
                _ = tokio::time::sleep_until(next.into()) => {}
            }
        }
        if *stop.borrow() {
            break;
        }
        let permit = tokio::select! {
            biased;
            _ = stop.changed() => break,
            p = sem.clone().acquire_owned() => p.expect("semaphore open"),
        };
        let ideal = next;
        stats.issued.fetch_add(1, Ordering::Relaxed);
        let expected_us = period.as_micros() as u64;
        let (c, t, s, m) = (
            client.clone(),
            tmpl.clone(),
            stats.clone(),
            measuring.clone(),
        );
        tokio::spawn(async move {
            let _permit = permit; // held until request completes -> bounds in-flight
            fire_once(c, t, s, m, Some(ideal), expected_us).await;
        });
    }
    // drain in-flight so final report is complete
    let _ = tokio::time::timeout(
        cfg.timeout + Duration::from_secs(2),
        sem.acquire_many(cfg.max_inflight as u32),
    )
    .await;
}

// ---------------- Live progress ----------------
async fn live(
    stats: Arc<Stats>,
    mut stop: watch::Receiver<bool>,
    mode: OutputMode,
    quiet: bool,
    start: Instant,
) {
    if quiet || mode == OutputMode::Json {
        let _ = stop.changed().await;
        return;
    }
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut last_total = 0u64;
    let mut last = Instant::now();
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => break,
            _ = tick.tick() => {
                let (total, ok, err, bytes) = sum_counters(&stats);
                let now = Instant::now();
                let dt = now.duration_since(last).as_secs_f64().max(1e-9);
                let rps = total.saturating_sub(last_total) as f64 / dt;
                last_total = total; last = now;
                let inflight = stats.inflight.load(Ordering::Relaxed);
                let er = if total > 0 { err as f64 / total as f64 } else { 0.0 };
                match mode {
                    OutputMode::Ndjson => {
                        println!("{}", serde_json::json!({
                            "type":"interval","elapsed_s":round3(start.elapsed().as_secs_f64()),
                            "rps":round3(rps),"total":total,"ok":ok,"err":err,
                            "error_rate":round6(er),"inflight":inflight,"bytes":bytes
                        }));
                    }
                    _ => eprintln!("[{:>6.1}s] rps={:>8.0} total={:>9} ok={:>9} err={:>7} err_rate={:>5.2}% inflight={:>5}",
                        start.elapsed().as_secs_f64(), rps, total, ok, err, er * 100.0, inflight),
                }
            }
        }
    }
}

// ---------------- Report ----------------
#[derive(Serialize)]
struct ToolInfo {
    name: String,
    version: String,
}
#[derive(Serialize)]
struct Target {
    url: String,
    method: String,
}
#[derive(Serialize)]
struct ConfigEcho {
    load_model: String,
    ramp: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    concurrency: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rate_rps: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rate_start_rps: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rate_end_rps: Option<f64>,
    duration_s: f64,
    warmup_s: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    requests: Option<u64>,
    timeout_ms: u64,
    max_inflight: usize,
    http2: bool,
    keepalive: bool,
    insecure: bool,
    worker_threads: usize,
}
#[derive(Serialize)]
struct Env {
    os: String,
    arch: String,
    logical_cpus: usize,
    worker_threads: usize,
}
#[derive(Serialize)]
struct Summary {
    measured_duration_s: f64,
    total_requests: u64,
    successful: u64,
    failed: u64,
    error_rate: f64,
    throughput_rps: f64,
    bytes_received: u64,
    throughput_mbps: f64,
    max_inflight: u64,
}
#[derive(Serialize)]
struct Latency {
    min: f64,
    mean: f64,
    max: f64,
    stddev: f64,
    p50: f64,
    p75: f64,
    p90: f64,
    p95: f64,
    p99: f64,
    #[serde(rename = "p99.9")]
    p99_9: f64,
    #[serde(rename = "p99.99")]
    p99_99: f64,
}
#[derive(Serialize)]
struct SloResult {
    evaluated: bool,
    passed: bool,
    violations: Vec<String>,
}
#[derive(Serialize)]
struct Report {
    schema_version: String,
    tool: ToolInfo,
    timestamp: String,
    target: Target,
    config: ConfigEcho,
    environment: Env,
    summary: Summary,
    latency_ms: Latency,
    status_codes: HashMap<String, u64>,
    errors: HashMap<String, u64>,
    coordinated_omission_corrected: bool,
    slo: SloResult,
    notes: Vec<String>,
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}
fn round6(x: f64) -> f64 {
    (x * 1_000_000.0).round() / 1_000_000.0
}

fn evaluate_slo(cfg: &Config, p99_ms: f64, error_rate: f64, rps: f64) -> SloResult {
    let mut v = Vec::new();
    if let Some(m) = cfg.max_p99_ms {
        if p99_ms > m {
            v.push(format!("p99 {p99_ms:.3}ms > {m:.3}ms"));
        }
    }
    if let Some(m) = cfg.max_error_rate {
        if error_rate > m {
            v.push(format!("error_rate {error_rate:.4} > {m:.4}"));
        }
    }
    if let Some(m) = cfg.min_rps {
        if rps < m {
            v.push(format!("rps {rps:.1} < {m:.1}"));
        }
    }
    let evaluated =
        cfg.max_p99_ms.is_some() || cfg.max_error_rate.is_some() || cfg.min_rps.is_some();
    SloResult {
        evaluated,
        passed: v.is_empty(),
        violations: v,
    }
}

fn build_report(
    stats: &Stats,
    cfg: &Config,
    measured_secs: f64,
    inflight_max: u64,
) -> Result<Report> {
    let mut hist = Histogram::<u64>::new_with_bounds(HIST_LOW, HIST_HIGH, HIST_SIGFIG)?;
    let mut status: HashMap<u16, u64> = HashMap::new();
    let mut errors: HashMap<ErrorKind, u64> = HashMap::new();
    let (mut total, mut ok, mut err, mut bytes) = (0u64, 0u64, 0u64, 0u64);
    for sh in &stats.shards {
        let g = sh.lock().unwrap();
        hist.add(&g.hist)?;
        total += g.total;
        ok += g.ok;
        err += g.err;
        bytes += g.bytes;
        for (k, v) in &g.status {
            *status.entry(*k).or_insert(0) += v;
        }
        for (k, v) in &g.errors {
            *errors.entry(*k).or_insert(0) += v;
        }
    }
    let n = hist.len();
    let q = |p: f64| {
        if n > 0 {
            hist.value_at_quantile(p) as f64 / 1000.0
        } else {
            0.0
        }
    };
    let latency = Latency {
        min: round3(if n > 0 {
            hist.min() as f64 / 1000.0
        } else {
            0.0
        }),
        mean: round3(if n > 0 { hist.mean() / 1000.0 } else { 0.0 }),
        max: round3(if n > 0 {
            hist.max() as f64 / 1000.0
        } else {
            0.0
        }),
        stddev: round3(if n > 0 { hist.stdev() / 1000.0 } else { 0.0 }),
        p50: round3(q(0.50)),
        p75: round3(q(0.75)),
        p90: round3(q(0.90)),
        p95: round3(q(0.95)),
        p99: round3(q(0.99)),
        p99_9: round3(q(0.999)),
        p99_99: round3(q(0.9999)),
    };
    let error_rate = if total > 0 {
        err as f64 / total as f64
    } else {
        0.0
    };
    let rps = total as f64 / measured_secs;
    let summary = Summary {
        measured_duration_s: round3(measured_secs),
        total_requests: total,
        successful: ok,
        failed: err,
        error_rate: round6(error_rate),
        throughput_rps: round3(rps),
        bytes_received: bytes,
        throughput_mbps: round3(bytes as f64 * 8.0 / measured_secs / 1e6),
        max_inflight: inflight_max,
    };
    let mut notes = Vec::new();
    if cfg.open {
        notes.push(
            "Open workload model: fixed arrival rate independent of server response time.".into(),
        );
        notes.push("Latency is coordinated-omission corrected (HdrHistogram); extreme stalls capped at MAX_CO_STEPS.".into());
    } else {
        notes.push("Closed workload model: fixed concurrency; each worker waits for its previous response.".into());
    }
    if total == 0 {
        notes
            .push("No samples recorded (test shorter than warmup, or all requests failed).".into());
    }

    let slo = evaluate_slo(cfg, latency.p99, error_rate, rps);

    Ok(Report {
        schema_version: "1.0".into(),
        tool: ToolInfo {
            name: "rust-bench".into(),
            version: env!("CARGO_PKG_VERSION").into(),
        },
        timestamp: chrono::Utc::now().to_rfc3339(),
        target: Target {
            url: cfg.url.clone(),
            method: cfg.method.clone(),
        },
        config: ConfigEcho {
            load_model: if cfg.open { "open" } else { "closed" }.into(),
            ramp: cfg.ramp,
            concurrency: if cfg.open {
                None
            } else {
                Some(cfg.concurrency)
            },
            rate_rps: if cfg.open && !cfg.ramp {
                Some(cfg.rate)
            } else {
                None
            },
            rate_start_rps: if cfg.ramp { Some(cfg.rate_start) } else { None },
            rate_end_rps: if cfg.ramp { Some(cfg.rate_end) } else { None },
            duration_s: cfg.duration.as_secs_f64(),
            warmup_s: cfg.warmup.as_secs_f64(),
            requests: cfg.requests,
            timeout_ms: cfg.timeout.as_millis() as u64,
            max_inflight: cfg.max_inflight,
            http2: cfg.http2,
            keepalive: !cfg.no_keepalive,
            insecure: cfg.insecure,
            worker_threads: cfg.threads,
        },
        environment: Env {
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            logical_cpus: num_cpus::get(),
            worker_threads: cfg.threads,
        },
        summary,
        latency_ms: latency,
        status_codes: status.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        errors: errors
            .iter()
            .map(|(k, v)| (k.as_str().to_string(), *v))
            .collect(),
        coordinated_omission_corrected: cfg.open,
        slo,
        notes,
    })
}

fn print_human(r: &Report) {
    let s = &r.summary;
    let l = &r.latency_ms;
    eprintln!("\n===== rust-bench report =====");
    eprintln!("target        : {} {}", r.target.method, r.target.url);
    eprintln!(
        "model         : {}{}",
        r.config.load_model,
        if r.config.ramp { " (ramp)" } else { "" }
    );
    eprintln!("duration      : {:.2}s (measured)", s.measured_duration_s);
    eprintln!(
        "requests      : {} total | {} ok | {} failed",
        s.total_requests, s.successful, s.failed
    );
    eprintln!("error rate    : {:.3}%", s.error_rate * 100.0);
    eprintln!(
        "throughput    : {:.1} req/s | {:.2} Mbit/s",
        s.throughput_rps, s.throughput_mbps
    );
    eprintln!("max inflight  : {}", s.max_inflight);
    eprintln!(
        "latency (ms)  : min {:.2} | mean {:.2} | max {:.2} | sd {:.2}",
        l.min, l.mean, l.max, l.stddev
    );
    eprintln!(
        "  p50 {:.2}  p90 {:.2}  p95 {:.2}  p99 {:.2}  p99.9 {:.2}  p99.99 {:.2}",
        l.p50, l.p90, l.p95, l.p99, l.p99_9, l.p99_99
    );
    if !r.status_codes.is_empty() {
        let mut v: Vec<_> = r.status_codes.iter().collect();
        v.sort();
        eprintln!(
            "status codes  : {}",
            v.iter()
                .map(|(k, c)| format!("{k}={c}"))
                .collect::<Vec<_>>()
                .join("  ")
        );
    }
    if !r.errors.is_empty() {
        eprintln!(
            "errors        : {}",
            r.errors
                .iter()
                .map(|(k, c)| format!("{k}={c}"))
                .collect::<Vec<_>>()
                .join("  ")
        );
    }
    if r.slo.evaluated {
        eprintln!(
            "SLO           : {}",
            if r.slo.passed { "PASS" } else { "FAIL" }
        );
        for v in &r.slo.violations {
            eprintln!("  - {v}");
        }
    }
    eprintln!("=============================");
}

fn output_report(r: &Report, cfg: &Config) -> Result<()> {
    if let Some(path) = &cfg.output_file {
        std::fs::write(path, serde_json::to_string_pretty(r)?)
            .with_context(|| format!("write {path}"))?;
    }
    match cfg.output {
        OutputMode::Json => println!("{}", serde_json::to_string_pretty(r)?),
        OutputMode::Ndjson => println!("{}", serde_json::to_string(r)?),
        OutputMode::Human => {
            if !cfg.quiet {
                print_human(r);
            }
        }
    }
    Ok(())
}

// ---------------- Setup helpers ----------------
fn build_client(cfg: &Config) -> Result<Client> {
    let pool = if cfg.no_keepalive {
        0
    } else if cfg.open {
        cfg.max_inflight
    } else {
        cfg.concurrency
    };
    let mut b = Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(cfg.timeout)
        .pool_max_idle_per_host(pool)
        .pool_idle_timeout(Duration::from_secs(90))
        .danger_accept_invalid_certs(cfg.insecure)
        .user_agent(concat!("rust-bench/", env!("CARGO_PKG_VERSION")));
    if cfg.http2 {
        b = b.http2_prior_knowledge();
    }
    Ok(b.build()?)
}

fn build_template(client: &Client, cfg: &Config) -> Result<Request> {
    let method = Method::from_bytes(cfg.method.as_bytes()).context("invalid method")?;
    let mut headers = HeaderMap::new();
    for h in &cfg.headers {
        let (k, v) = h.split_once(':').context("header must be 'Key: Value'")?;
        let name = HeaderName::from_bytes(k.trim().as_bytes()).context("invalid header name")?;
        let val = HeaderValue::from_str(v.trim()).context("invalid header value")?;
        headers.insert(name, val);
    }
    let url = reqwest::Url::parse(&cfg.url).context("invalid URL")?;
    let mut rb = client.request(method, url).headers(headers);
    if let Some(b) = &cfg.body {
        rb = rb.body(b.clone());
    }
    Ok(rb.build()?)
}

// ---------------- Main ----------------
async fn async_main(cfg: Config) -> Result<i32> {
    let nshards = cfg.threads.max(1);
    NSHARDS.store(nshards as u64, Ordering::Relaxed);
    let stats = Arc::new(Stats::new(nshards)?);
    let client = Arc::new(build_client(&cfg)?);
    let tmpl = Arc::new(build_template(&client, &cfg)?);
    let measuring = Arc::new(AtomicBool::new(cfg.warmup.is_zero()));
    let measure_start = Arc::new(Mutex::new(Instant::now()));
    let (stop_tx, stop_rx) = watch::channel(false);
    let test_start = Instant::now();

    if !cfg.warmup.is_zero() {
        let m = measuring.clone();
        let ms = measure_start.clone();
        let w = cfg.warmup;
        let mut rx = stop_rx.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = rx.changed() => {},
                _ = tokio::time::sleep(w) => { *ms.lock().unwrap() = Instant::now(); m.store(true, Ordering::Relaxed); }
            }
        });
    } else {
        *measure_start.lock().unwrap() = test_start;
    }

    {
        let tx = stop_tx.clone();
        let d = cfg.duration;
        tokio::spawn(async move {
            tokio::time::sleep(d).await;
            let _ = tx.send(true);
        });
    }
    {
        let tx = stop_tx.clone();
        tokio::spawn(async move {
            let _ = tokio::signal::ctrl_c().await;
            let _ = tx.send(true);
        });
    }

    let live_handle = {
        let s = stats.clone();
        let rx = stop_rx.clone();
        let mode = cfg.output;
        let q = cfg.quiet;
        let st = test_start;
        tokio::spawn(async move {
            live(s, rx, mode, q, st).await;
        })
    };

    if !cfg.quiet && cfg.output == OutputMode::Human {
        eprintln!(
            "rust-bench -> {} {} | model={} | duration={:?} | threads={}",
            cfg.method,
            cfg.url,
            if cfg.open { "open" } else { "closed" },
            cfg.duration,
            cfg.threads
        );
    }

    if cfg.open {
        run_open(
            client.clone(),
            tmpl.clone(),
            stats.clone(),
            measuring.clone(),
            cfg.clone(),
            stop_rx.clone(),
        )
        .await;
    } else {
        let mut set = tokio::task::JoinSet::new();
        for _ in 0..cfg.concurrency {
            set.spawn(worker_closed(
                client.clone(),
                tmpl.clone(),
                stats.clone(),
                measuring.clone(),
                stop_rx.clone(),
                cfg.requests,
            ));
        }
        while let Some(r) = set.join_next().await {
            r.context("worker task failed")?;
        }
    }

    let measure_end = Instant::now();
    let _ = stop_tx.send(true);
    let _ = live_handle.await;

    let measured_secs = measure_end
        .duration_since(*measure_start.lock().unwrap())
        .as_secs_f64()
        .max(1e-9);
    let inflight_max = stats.inflight_max.load(Ordering::Relaxed);
    let report = build_report(&stats, &cfg, measured_secs, inflight_max)?;
    output_report(&report, &cfg)?;
    Ok(if report.slo.passed { 0 } else { 1 })
}

fn main() -> Result<()> {
    let cfg = Config::from_args(Args::parse())?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(cfg.threads)
        .enable_all()
        .build()?;
    let code = rt.block_on(async_main(cfg))?;
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        Config {
            url: "https://example.com/".into(),
            method: "GET".into(),
            headers: Vec::new(),
            body: None,
            open: false,
            ramp: false,
            concurrency: 10,
            rate: 1.0,
            rate_start: 1.0,
            rate_end: 1.0,
            duration: Duration::from_secs(100),
            warmup: Duration::ZERO,
            requests: None,
            timeout: Duration::from_secs(10),
            max_inflight: 1024,
            http2: false,
            insecure: false,
            no_keepalive: false,
            output: OutputMode::Human,
            output_file: None,
            max_p99_ms: None,
            max_error_rate: None,
            min_rps: None,
            threads: 1,
            quiet: false,
        }
    }

    #[test]
    fn rounding_keeps_three_decimals() {
        assert_eq!(round3(1.23456), 1.235);
        assert_eq!(round3(0.0), 0.0);
        assert_eq!(round6(0.1234567), 0.123457);
    }

    #[test]
    fn ramp_interpolates_linearly() {
        let mut c = cfg();
        c.ramp = true;
        c.rate_start = 10.0;
        c.rate_end = 20.0;
        c.duration = Duration::from_secs(100);
        assert!((c.rate_at(0.0) - 10.0).abs() < 1e-9);
        assert!((c.rate_at(50.0) - 15.0).abs() < 1e-9);
        assert!((c.rate_at(100.0) - 20.0).abs() < 1e-9);
        // clamped past the end of the run
        assert!((c.rate_at(250.0) - 20.0).abs() < 1e-9);
    }

    #[test]
    fn flat_rate_is_constant() {
        let c = cfg();
        assert_eq!(c.rate_at(0.0), 1.0);
        assert_eq!(c.rate_at(99.0), 1.0);
    }

    #[test]
    fn slo_passes_without_thresholds() {
        let r = evaluate_slo(&cfg(), 500.0, 0.5, 1.0);
        assert!(!r.evaluated);
        assert!(r.passed);
        assert!(r.violations.is_empty());
    }

    #[test]
    fn slo_flags_every_violation() {
        let mut c = cfg();
        c.max_p99_ms = Some(100.0);
        c.max_error_rate = Some(0.01);
        c.min_rps = Some(500.0);
        let r = evaluate_slo(&c, 150.0, 0.02, 400.0);
        assert!(r.evaluated);
        assert!(!r.passed);
        assert_eq!(r.violations.len(), 3);
    }

    #[test]
    fn slo_passes_when_within_limits() {
        let mut c = cfg();
        c.max_p99_ms = Some(100.0);
        c.max_error_rate = Some(0.01);
        c.min_rps = Some(500.0);
        let r = evaluate_slo(&c, 50.0, 0.0, 600.0);
        assert!(r.evaluated);
        assert!(r.passed);
        assert!(r.violations.is_empty());
    }

    #[test]
    fn histogram_records_and_reports_quantiles() {
        let mut h = Histogram::<u64>::new_with_bounds(HIST_LOW, HIST_HIGH, HIST_SIGFIG).unwrap();
        for us in [1_000u64, 2_000, 3_000, 4_000] {
            h.saturating_record(us);
        }
        assert_eq!(h.len(), 4);
        assert!(h.value_at_quantile(0.5) >= 1_000);
        assert!(h.value_at_quantile(0.99) <= HIST_HIGH);
    }
}
