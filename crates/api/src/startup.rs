//! How long each step of a start takes. A Machine that sleeps when idle starts again for the
//! request that wakes it, so every millisecond here is time that person waits for the page.
//!
//! [`mark`] logs each step with the milliseconds since the first mark; when the server listens,
//! [`write_report`] also writes them to `KO_DATA_DIR/last-start.json` (and the system uptime at
//! the first mark, which tells how long the Machine took to boot before the process ran).

use std::sync::Mutex;
use std::time::Instant;

struct Clock {
    first: Instant,
    /// Set by [`write_report`]: the start is over and later marks are ignored, so code that
    /// also runs on every request (a tenant's runtime) records nothing after the start.
    done: bool,
    uptime_at_first: Option<f64>,
    steps: Vec<(&'static str, u128)>,
}

static CLOCK: Mutex<Option<Clock>> = Mutex::new(None);

fn uptime() -> Option<f64> {
    std::fs::read_to_string("/proc/uptime")
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// Records that `step` is done, and logs it.
pub fn mark(step: &'static str) {
    let Ok(mut clock) = CLOCK.lock() else { return };
    let clock = clock.get_or_insert_with(|| Clock {
        first: Instant::now(),
        done: false,
        uptime_at_first: uptime(),
        steps: Vec::new(),
    });
    if clock.done {
        return;
    }
    let ms = clock.first.elapsed().as_millis();
    clock.steps.push((step, ms));
    tracing::info!(step, ms, "start step");
}

/// The steps so far as JSON: `{"uptime_at_first_s": .., "steps": [{"step": .., "ms": ..}]}`.
pub fn report() -> serde_json::Value {
    let Ok(clock) = CLOCK.lock() else {
        return serde_json::Value::Null;
    };
    match clock.as_ref() {
        None => serde_json::Value::Null,
        Some(c) => serde_json::json!({
            "uptime_at_first_s": c.uptime_at_first,
            "steps": c.steps.iter().map(|(s, ms)| serde_json::json!({"step": s, "ms": ms})).collect::<Vec<_>>(),
        }),
    }
}

/// Writes [`report`] to `KO_DATA_DIR/last-start.json` when that variable is set. A failure is
/// logged and otherwise ignored: the report is for people, the start does not depend on it.
pub fn write_report() {
    if let Ok(mut clock) = CLOCK.lock()
        && let Some(c) = clock.as_mut()
    {
        c.done = true;
    }
    let Some(dir) = std::env::var_os("KO_DATA_DIR") else {
        return;
    };
    let path = std::path::Path::new(&dir).join("last-start.json");
    if let Err(e) = std::fs::write(&path, report().to_string()) {
        tracing::warn!(error = %e, "cannot write last-start.json");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_are_in_order_and_counted_from_the_first() {
        mark("a");
        mark("b");
        let r = report();
        let steps = r["steps"].as_array().cloned().unwrap_or_default();
        let names: Vec<_> = steps.iter().filter_map(|s| s["step"].as_str()).collect();
        let a = names.iter().position(|n| *n == "a");
        let b = names.iter().position(|n| *n == "b");
        assert!(matches!((a, b), (Some(a), Some(b)) if a < b));
    }
}
