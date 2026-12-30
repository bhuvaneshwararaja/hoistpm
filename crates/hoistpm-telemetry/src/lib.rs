//! Stage timings, counters, logging setup and OpenTelemetry (OTLP/HTTP JSON).

use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct Stage {
    name: &'static str,
    start: Duration,
    end: Duration,
}

struct Profile {
    epoch: Instant,
    wall: SystemTime,
    stages: Mutex<Vec<Stage>>,
}

fn profile() -> &'static Profile {
    static P: OnceLock<Profile> = OnceLock::new();
    P.get_or_init(|| Profile { epoch: Instant::now(), wall: SystemTime::now(), stages: Mutex::new(vec![]) })
}

macro_rules! counters {
    ($($id:ident $name:literal),*) => {
        pub mod counter { use super::*; $(pub static $id: AtomicU64 = AtomicU64::new(0);)* }
        fn counters() -> Vec<(&'static str, u64)> { vec![$(($name, counter::$id.load(Relaxed))),*] }
    };
}
counters!(REQUESTS "http.requests", NOT_MODIFIED "http.not_modified", BYTES "http.bytes",
    DOWNLOADED "packages.downloaded", REUSED "packages.reused", LINKED "packages.linked");

pub fn add(c: &AtomicU64, n: u64) {
    c.fetch_add(n, Relaxed);
}

/// Start the clock. Call first thing in `main`.
pub fn start() {
    profile();
}

/// Records a stage from creation to drop. Stages may overlap.
pub struct Guard(&'static str, Duration);

pub fn stage(name: &'static str) -> Guard {
    Guard(name, profile().epoch.elapsed())
}
impl Drop for Guard {
    fn drop(&mut self) {
        let p = profile();
        let s = Stage { name: self.0, start: self.1, end: p.epoch.elapsed() };
        p.stages.lock().unwrap_or_else(|e| e.into_inner()).push(s);
    }
}

pub fn elapsed() -> Duration {
    profile().epoch.elapsed()
}

pub fn report_json() -> Value {
    let p = profile();
    let mut st: Vec<Value> = vec![];
    let ms = |d: Duration| (d.as_secs_f64() * 1e6).round() / 1e3;
    for s in p.stages.lock().unwrap().iter() {
        st.push(json!({"name": s.name, "startMs": ms(s.start), "durationMs": ms(s.end - s.start)}));
    }
    st.sort_by(|a, b| a["startMs"].as_f64().partial_cmp(&b["startMs"].as_f64()).unwrap());
    let c: serde_json::Map<_, _> = counters().into_iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
    json!({"totalMs": ms(p.epoch.elapsed()), "stages": st, "counters": c})
}

/// Human-readable waterfall for `--timing`.
pub fn report_text() -> String {
    let r = report_json();
    let total = r["totalMs"].as_f64().unwrap().max(0.001);
    let mut o = String::from("\nInstallation profile (stages overlap)\n");
    for s in r["stages"].as_array().unwrap() {
        let (a, d) = (s["startMs"].as_f64().unwrap(), s["durationMs"].as_f64().unwrap());
        let (off, len) = ((a / total * 40.0) as usize, ((d / total * 40.0).ceil() as usize).max(1));
        let bar = format!("{}{}", " ".repeat(off.min(39)), "█".repeat(len.min(40 - off.min(39))));
        o += &format!("  {:<22}{:>9.1} ms  |{bar:<40}|\n", s["name"].as_str().unwrap(), d);
    }
    o += &format!("  {:<22}{total:>9.1} ms\n", "total");
    for (k, v) in r["counters"].as_object().unwrap() {
        o += &format!("  {k:<22}{v:>9}\n");
    }
    o
}

/// OTLP/HTTP JSON trace payload with one root span and one child per stage.
pub fn otlp(command: &str, ok: bool) -> Value {
    let p = profile();
    let nanos = |d: Duration| (p.wall.duration_since(UNIX_EPOCH).unwrap_or_default() + d).as_nanos().to_string();
    let seed = p.wall.duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() ^ ((std::process::id() as u128) << 96);
    let trace = format!("{seed:032x}");
    let span = |i: u64| format!("{:016x}", (seed as u64).wrapping_add(i.wrapping_mul(0x9E37_79B9_7F4A_7C15)) | 1);
    let kv = |k: &str, v: u64| json!({"key": k, "value": {"intValue": v.to_string()}});
    let st = |k: &str, v: &str| json!({"key": k, "value": {"stringValue": v}});
    let mut spans = vec![json!({
        "traceId": trace, "spanId": span(0), "name": format!("hoistpm {command}"), "kind": 1,
        "startTimeUnixNano": nanos(Duration::ZERO), "endTimeUnixNano": nanos(p.epoch.elapsed()),
        "attributes": counters().iter().map(|(k, v)| kv(&format!("hoistpm.{k}"), *v)).collect::<Vec<_>>(),
        "status": {"code": if ok { 1 } else { 2 }}
    })];
    for (i, s) in p.stages.lock().unwrap().iter().enumerate() {
        spans.push(json!({
            "traceId": trace, "spanId": span(i as u64 + 1), "parentSpanId": span(0), "name": s.name, "kind": 1,
            "startTimeUnixNano": nanos(s.start), "endTimeUnixNano": nanos(s.end)
        }));
    }
    json!({"resourceSpans": [{
        "resource": {"attributes": [
            st("service.name", &std::env::var("OTEL_SERVICE_NAME").unwrap_or_else(|_| "hoistpm".into())),
            st("service.version", env!("CARGO_PKG_VERSION")),
            st("os.type", std::env::consts::OS)]},
        "scopeSpans": [{"scope": {"name": "hoistpm"}, "spans": spans}]
    }]})
}

/// Where to send traces, following the OpenTelemetry environment variables.
pub fn otlp_endpoint() -> Option<String> {
    let get = |k| std::env::var(k).ok().filter(|s: &String| !s.is_empty());
    get("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT")
        .or_else(|| get("OTEL_EXPORTER_OTLP_ENDPOINT").map(|e| format!("{}/v1/traces", e.trim_end_matches('/'))))
}

/// `HOISTPM_LOG` (or `--loglevel`) controls diagnostics on stderr.
pub fn init_logging(level: Option<&str>) {
    let filter = std::env::var("HOISTPM_LOG").ok().or_else(|| {
        Some(match level? {
            "silly" => "hoistpm=trace,hoistpm_core=trace,hoistpm_resolver=trace,hoistpm_registry=trace,hoistpm_fetcher=trace,hoistpm_installer=trace,hoistpm_lifecycle=trace",
            "verbose" => "hoistpm=debug,hoistpm_core=debug,hoistpm_resolver=debug,hoistpm_registry=debug,hoistpm_fetcher=debug,hoistpm_installer=debug,hoistpm_lifecycle=debug",
            _ => return None,
        }.to_string())
    });
    if let Some(f) = filter {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::new(f))
            .with_writer(std::io::stderr)
            .with_target(false)
            .try_init();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spans_are_linked() {
        start();
        drop(stage("resolve"));
        let v = otlp("install", true);
        let s = &v["resourceSpans"][0]["scopeSpans"][0]["spans"];
        assert_eq!(s[1]["parentSpanId"], s[0]["spanId"]);
        assert_eq!(s[0]["traceId"].as_str().unwrap().len(), 32);
        assert_eq!(s[1]["spanId"].as_str().unwrap().len(), 16);
        assert!(report_text().contains("resolve"));
    }
}
