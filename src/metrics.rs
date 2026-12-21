//! Process counters exposed to operators without adding a metrics dependency.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

#[derive(Debug, Default)]
pub struct Metrics {
    pub requests: AtomicU64,
    pub active: AtomicU64,
    pub connections: AtomicU64,
    pub status_2xx: AtomicU64,
    pub status_3xx: AtomicU64,
    pub status_4xx: AtomicU64,
    pub status_5xx: AtomicU64,
    pub response_bytes: AtomicU64,
    pub request_bytes: AtomicU64,
    pub uploads_completed: AtomicU64,
    pub uploads_failed: AtomicU64,
    pub zip_builds: AtomicU64,
    pub auth_denied: AtomicU64,
}

#[cfg(unix)]
fn rss_bytes_from_max_rss(max_rss: Option<i64>) -> u64 {
    let raw = max_rss
        .and_then(|value| u64::try_from(value).ok())
        .unwrap_or(0);
    #[cfg(target_os = "macos")]
    {
        raw
    }
    #[cfg(not(target_os = "macos"))]
    {
        raw.saturating_mul(1024)
    }
}

/// Resident set size of the current process in bytes (peak RSS from getrusage).
/// Linux reports kilobytes; macOS reports bytes.
#[cfg(unix)]
pub fn memory_rss_bytes() -> u64 {
    use nix::sys::resource::{UsageWho, getrusage};
    rss_bytes_from_max_rss(
        getrusage(UsageWho::RUSAGE_SELF)
            .ok()
            .map(|usage| usage.max_rss()),
    )
}

#[cfg(not(unix))]
pub fn memory_rss_bytes() -> u64 {
    0
}

impl Metrics {
    pub fn observe_status(&self, status: u16) {
        match status {
            200..=299 => self.status_2xx.fetch_add(1, Ordering::Relaxed),
            300..=399 => self.status_3xx.fetch_add(1, Ordering::Relaxed),
            400..=499 => self.status_4xx.fetch_add(1, Ordering::Relaxed),
            500..=599 => self.status_5xx.fetch_add(1, Ordering::Relaxed),
            _ => 0,
        };
    }

    pub fn snapshot(&self, started_unix: u64) -> Value {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or(started_unix);
        json!({
            "uptime_seconds": now.saturating_sub(started_unix),
            "requests_total": self.requests.load(Ordering::Relaxed),
            "active_requests": self.active.load(Ordering::Relaxed),
            "responses_2xx": self.status_2xx.load(Ordering::Relaxed),
            "responses_3xx": self.status_3xx.load(Ordering::Relaxed),
            "responses_4xx": self.status_4xx.load(Ordering::Relaxed),
            "responses_5xx": self.status_5xx.load(Ordering::Relaxed),
            "response_bytes": self.response_bytes.load(Ordering::Relaxed),
            "request_bytes": self.request_bytes.load(Ordering::Relaxed),
            "uploads_completed": self.uploads_completed.load(Ordering::Relaxed),
            "uploads_failed": self.uploads_failed.load(Ordering::Relaxed),
            "zip_builds": self.zip_builds.load(Ordering::Relaxed),
            "auth_denied": self.auth_denied.load(Ordering::Relaxed),
        })
    }

    pub fn prometheus(&self, started_unix: u64) -> String {
        let snapshot = self.snapshot(started_unix);
        let mut out = String::new();
        for (name, value) in snapshot.as_object().into_iter().flatten() {
            let metric = format!("xwing_{name}");
            let help = metric.replace('_', " ");
            out.push_str(&format!("# HELP {metric} {help}\n# TYPE {metric} gauge\n"));
            let number = value.as_u64().unwrap_or_default();
            out.push_str(&format!("{metric} {number}\n"));
        }
        out
    }
}

pub struct ActiveGuard<'a>(pub &'a Metrics);

impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::Relaxed);
    }
}

pub struct ConnectionGuard(Arc<Metrics>);

impl ConnectionGuard {
    pub fn new(metrics: Arc<Metrics>) -> Self {
        metrics.connections.fetch_add(1, Ordering::Relaxed);
        Self(metrics)
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.0.connections.fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_status_bucket_and_snapshot_field_is_covered() {
        let metrics = Metrics::default();
        for status in [200, 301, 404, 503, 0] {
            metrics.observe_status(status);
        }
        assert_eq!(metrics.status_2xx.load(Ordering::Relaxed), 1);
        assert_eq!(metrics.status_3xx.load(Ordering::Relaxed), 1);
        assert_eq!(metrics.status_4xx.load(Ordering::Relaxed), 1);
        assert_eq!(metrics.status_5xx.load(Ordering::Relaxed), 1);
        let snapshot = metrics.snapshot(0);
        assert_eq!(snapshot["responses_2xx"], 1);
        let text = metrics.prometheus(0);
        assert!(text.contains("xwing_requests_total"));
        assert!(text.contains("xwing_responses_5xx"));
        let guard = ActiveGuard(&metrics);
        metrics.active.fetch_add(1, Ordering::Relaxed);
        drop(guard);
        assert_eq!(metrics.active.load(Ordering::Relaxed), 0);

        let metrics = Arc::new(metrics);
        let connection = ConnectionGuard::new(metrics.clone());
        assert_eq!(metrics.connections.load(Ordering::Relaxed), 1);
        drop(connection);
        assert_eq!(metrics.connections.load(Ordering::Relaxed), 0);
    }

    #[cfg(unix)]
    #[test]
    fn rss_bytes_handles_failure_negative_and_positive_values() {
        assert_eq!(rss_bytes_from_max_rss(None), 0);
        assert_eq!(rss_bytes_from_max_rss(Some(-1)), 0);
        #[cfg(target_os = "macos")]
        let expected = 4096;
        #[cfg(not(target_os = "macos"))]
        let expected = 4096 * 1024;
        assert_eq!(rss_bytes_from_max_rss(Some(4096)), expected);
    }
}
