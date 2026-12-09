//! SPIKE 0154, ported to 0159, 0163, 0169 and (spec 0181) beside-the-lane refreshes: two job records, one for the lane and one for a pack refresh, chosen by a thread-local set around the refresh future's polls (`in_refresh`).
//! SPIKE 0154, ported to 0159, 0163 and 0169 (temporary, never landed): where one worker job's wall time goes.
//!
//! Enabled by `KO_ACCT_FILE` (one JSON line per job is appended to that file). One job runs at a
//! time (one lane), so a global record of the job in progress is enough. Callers record
//! intervals of a category (`Cat`); at the end of the job the wall time is cut into
//! non-overlapping parts: at every instant the category with the lowest number among the
//! intervals that cover it gets the instant, instants covered by none are "other" (CPU of the
//! server, scheduling, pool waits, anything not instrumented). Sums of the raw durations (which
//! may overlap) are reported beside the parts.
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::future::Future;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Instant;

#[derive(Clone, Copy)]
pub enum Cat {
    Commit = 0,
    Sql = 1,
    Queue = 2,
    Limiter = 3,
    Model = 4,
    Index = 5,
    Vault = 6,
    Write = 7,
}
const N: usize = 8;
const NAMES: [&str; N] = ["commit", "sql", "queue", "limiter", "model", "index", "vault", "write"];

static ON: AtomicBool = AtomicBool::new(false);
static FILE: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();

struct Iv {
    cat: usize,
    a: Instant,
    b: Instant,
    key: Option<String>,
}
struct Step {
    name: &'static str,
    a: Instant,
    b: Instant,
}
#[derive(Default)]
struct Cmt {
    n: u64,
    us: u64,
    moved: u64,
}
struct Job {
    t0: Instant,
    cpu0: u64,
    kind: String,
    sources: usize,
    people: usize,
    ivs: Vec<Iv>,
    steps: Vec<Step>,
    stmts: BTreeMap<String, (u64, u64)>,
    commits: BTreeMap<String, Cmt>,
}
static JOB: Mutex<Option<Job>> = Mutex::new(None);
static RJOB: Mutex<Option<Job>> = Mutex::new(None);
thread_local! {
    static IN_REFRESH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn job() -> MutexGuard<'static, Option<Job>> {
    if IN_REFRESH.with(|c| c.get()) {
        RJOB.lock().unwrap_or_else(|e| e.into_inner())
    } else {
        JOB.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Spec 0181: runs `f` with the refresh record selected for each of its polls (everything it records, SQL events and steps included, goes to the refresh's job record, not the lane's).
pub fn in_refresh<'a, F: Future<Output = ()> + Send + 'a>(f: F) -> impl Future<Output = ()> + Send + 'a {
    let mut f = Box::pin(f);
    std::future::poll_fn(move |cx| {
        let prev = IN_REFRESH.with(|c| c.replace(true));
        let r = f.as_mut().poll(cx);
        IN_REFRESH.with(|c| c.set(prev));
        r
    })
}

/// Turns the accounting on when `KO_ACCT_FILE` names a file. Call once at start.
pub fn init() {
    let f = std::env::var("KO_ACCT_FILE").ok().and_then(|p| OpenOptions::new().create(true).append(true).open(p).ok());
    let on = f.is_some();
    let _ = FILE.set(f.map(Mutex::new));
    ON.store(on, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    ON.load(Ordering::Relaxed)
}

fn cpu_ticks() -> u64 {
    // utime + stime of the process, in clock ticks (100 a second).
    let Ok(s) = std::fs::read_to_string("/proc/self/stat") else { return 0 };
    let Some(rest) = s.rsplit_once(')').map(|x| x.1) else { return 0 };
    let f: Vec<&str> = rest.split_whitespace().collect();
    let g = |i: usize| f.get(i).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    g(11) + g(12)
}

/// A job starts now. Returns whether this call opened the record: a record that is already open (a job of another drain is running in this slot) is left alone, and the caller must not `finish`.
pub fn begin() -> bool {
    if !enabled() {
        return false;
    }
    let mut g = job();
    if let Some(j) = g.as_ref()
        && j.t0.elapsed().as_secs() < 900
    {
        return false;
    }
    *g = Some(Job {
        t0: Instant::now(),
        cpu0: cpu_ticks(),
        kind: String::new(),
        sources: 0,
        people: 0,
        ivs: Vec::new(),
        steps: Vec::new(),
        stmts: BTreeMap::new(),
        commits: BTreeMap::new(),
    });
    true
}

pub fn set_kind(kind: &str, sources: usize) {
    if let Some(j) = job().as_mut() {
        j.kind = kind.to_owned();
        j.sources = sources;
    }
}

/// A Remember group (spike 0163): how many turns and how many distinct people (chains) it has.
pub fn note_group(turns: usize, people: usize) {
    if let Some(j) = job().as_mut() {
        j.sources = turns;
        j.people = people;
    }
}

pub fn record(cat: Cat, a: Instant, b: Instant) {
    if !enabled() {
        return;
    }
    if let Some(j) = job().as_mut() {
        j.ivs.push(Iv { cat: cat as usize, a, b, key: None });
    }
}

/// A SQL statement the driver reports finished, `secs` ago started; `queue` when it touches the job queue.
pub fn sql_event(summary: &str, secs: f64) {
    if !enabled() {
        return;
    }
    let b = Instant::now();
    let a = b.checked_sub(std::time::Duration::from_secs_f64(secs)).unwrap_or(b);
    let queue = summary.contains(" jobs");
    if let Some(j) = job().as_mut() {
        let key: String = summary.chars().take(90).collect();
        j.ivs.push(Iv { cat: if queue { Cat::Queue as usize } else { Cat::Sql as usize }, a, b, key: Some(key.clone()) });
        STMTS.fetch_add(1, Ordering::Relaxed);
        let e = j.stmts.entry(key).or_default();
        e.0 += 1;
        e.1 += (secs * 1e6) as u64;
    }
}

/// A store commit call (the whole `Store::commit`) ended: by message, with whether it lost the head race.
pub fn note_commit(message: &str, a: Instant, moved: bool) {
    if !enabled() {
        return;
    }
    let b = Instant::now();
    if let Some(j) = job().as_mut() {
        j.ivs.push(Iv { cat: Cat::Write as usize, a, b, key: None });
        let e = j.commits.entry(message.to_owned()).or_default();
        e.n += 1;
        e.us += b.duration_since(a).as_micros() as u64;
        if moved {
            e.moved += 1;
        }
    }
}

pub struct Span {
    cat: Option<Cat>,
    name: &'static str,
    a: Instant,
}
impl Drop for Span {
    fn drop(&mut self) {
        let b = Instant::now();
        match self.cat {
            Some(c) => record(c, self.a, b),
            None => {
                if enabled()
                    && let Some(j) = job().as_mut()
                {
                    j.steps.push(Step { name: self.name, a: self.a, b });
                }
            }
        }
    }
}
/// A step of the job (flat, not nested): reported with its own wall time and parts.
pub fn step(name: &'static str) -> Span {
    Span { cat: None, name, a: Instant::now() }
}
pub fn span(cat: Cat) -> Span {
    Span { cat: Some(cat), name: "", a: Instant::now() }
}
/// Runs `f`, recording its wall time as `cat`.
pub async fn timed<T>(cat: Cat, f: impl Future<Output = T>) -> T {
    let _s = span(cat);
    f.await
}

fn parts(a: Instant, b: Instant, ivs: &[Iv]) -> ([u64; N], u64, [u64; N], [u64; N]) {
    // Sweep over the interval ends clipped to [a, b].
    let mut ev: Vec<(Instant, i32, usize)> = Vec::new();
    let mut sums = [0u64; N];
    let mut counts = [0u64; N];
    for iv in ivs {
        let (s, e) = (iv.a.max(a), iv.b.min(b));
        if e <= s {
            continue;
        }
        ev.push((s, 1, iv.cat));
        ev.push((e, -1, iv.cat));
        sums[iv.cat] += e.duration_since(s).as_micros() as u64;
        counts[iv.cat] += 1;
    }
    ev.sort_by_key(|x| (x.0, x.1));
    let mut active = [0i32; N];
    let mut out = [0u64; N];
    let mut other = 0u64;
    let mut at = a;
    for (t, d, c) in ev {
        if t > at {
            let us = t.duration_since(at).as_micros() as u64;
            match active.iter().position(|n| *n > 0) {
                Some(i) => out[i] += us,
                None => other += us,
            }
            at = t;
        }
        active[c] += d;
    }
    if b > at {
        other += b.duration_since(at).as_micros() as u64;
    }
    (out, other, sums, counts)
}

fn arr(v: &[u64; N]) -> String {
    let items: Vec<String> = (0..N).map(|i| format!("\"{}\":{}", NAMES[i], v[i])).collect();
    format!("{{{}}}", items.join(","))
}

/// The job ended; `ran` is whether `run_once` took a job (an idle poll is reported as kind "idle").
pub fn finish(ran: bool) {
    if !enabled() {
        return;
    }
    let Some(j) = job().take() else { return };
    let b = Instant::now();
    let wall = b.duration_since(j.t0).as_micros() as u64;
    let cpu_us = cpu_ticks().saturating_sub(j.cpu0) * 10_000;
    let (p, other, sums, counts) = parts(j.t0, b, &j.ivs);
    let mut steps = Vec::new();
    for s in &j.steps {
        let (sp, so, ss, sc) = parts(s.a, s.b, &j.ivs);
        let mut sk: BTreeMap<&str, u64> = BTreeMap::new();
        for iv in &j.ivs {
            if let Some(k) = &iv.key
                && iv.b > s.a
                && iv.b <= s.b
            {
                *sk.entry(k.as_str()).or_default() += 1;
            }
        }
        let skv: Vec<String> = sk.iter().map(|(k, v)| format!("{}:{}", serde_json::Value::String((*k).to_owned()), v)).collect();
        steps.push(format!(
            "{{\"name\":\"{}\",\"wall\":{},\"parts\":{},\"other\":{},\"sum\":{},\"n\":{},\"stmts\":{{{}}}}}",
            s.name,
            s.b.duration_since(s.a).as_micros(),
            arr(&sp),
            so,
            arr(&ss),
            arr(&sc),
            skv.join(",")
        ));
    }
    let stmts: Vec<String> = j
        .stmts
        .iter()
        .map(|(k, v)| format!("{}:[{},{}]", serde_json::Value::String(k.clone()), v.0, v.1))
        .collect();
    let commits: Vec<String> = j
        .commits
        .iter()
        .map(|(k, v)| format!("{}:[{},{},{}]", serde_json::Value::String(k.clone()), v.n, v.us, v.moved))
        .collect();
    let kind = if ran { j.kind.as_str() } else { "idle" };
    let line = format!(
        "{{\"kind\":{},\"sources\":{},\"people\":{},\"t_end\":{},\"wall\":{},\"cpu_us\":{},\"parts\":{},\"other\":{},\"sum\":{},\"n\":{},\"steps\":[{}],\"stmts\":{{{}}},\"commits\":{{{}}}}}\n",
        serde_json::Value::String(kind.to_owned()),
        j.sources,
        j.people,
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros()),
        wall,
        cpu_us,
        arr(&p),
        other,
        arr(&sums),
        arr(&counts),
        steps.join(","),
        stmts.join(","),
        commits.join(",")
    );
    if let Some(Some(f)) = FILE.get()
        && let Ok(mut f) = f.lock()
    {
        let _ = f.write_all(line.as_bytes());
    }
}

/// Spike 0169: whether the pack-freshness events are written (the same switch as the accounting).
pub fn fresh_enabled() -> bool {
    enabled()
}

/// Spike 0169: one line to `KO_ACCT_FILE` + ".fresh" (a pack refresh's covered stale keys with the time of the save that made each stale).
pub fn fresh_line(line: &str) {
    let Ok(p) = std::env::var("KO_ACCT_FILE") else { return };
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(format!("{p}.fresh")) {
        let _ = f.write_all(line.as_bytes());
    }
}

/// Spike 0171: summary model calls issued by the pack builder (the counter a refresh reads before and after).
pub static PK_CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Spike 0171: one line to `KO_ACCT_FILE` + ".refresh" for every `PackBuilder::refresh_keys` call (ok or not): keys, lost commits (re-pins), planning passes, keys planned again, summary calls, wall time.
pub fn refresh_line(line: &str) {
    let Ok(p) = std::env::var("KO_ACCT_FILE") else { return };
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(format!("{p}.refresh")) {
        let _ = f.write_all(line.as_bytes());
    }
}


// ---- Spike 0177: re-pins, the reason one stopped, worker reruns with their cause.
use std::sync::atomic::AtomicU64;
static WHY: Mutex<String> = Mutex::new(String::new());
static STMTS: AtomicU64 = AtomicU64::new(0);

pub fn stmt_count() -> u64 {
    STMTS.load(Ordering::Relaxed)
}

pub fn repin_line(line: &str) {
    let Ok(p) = std::env::var("KO_ACCT_FILE") else { return };
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(format!("{p}.repin")) {
        let _ = f.write_all(line.as_bytes());
    }
}

/// The reason of the last `only_adds_unread` that answered false (or of the last place a loss ended), kept for the worker's rerun line.
pub fn set_why(s: &str) {
    *WHY.lock().unwrap_or_else(|e| e.into_inner()) = s.to_owned();
}

pub fn take_why() -> String {
    std::mem::take(&mut *WHY.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Called at each `return Ok(false)` of repin.rs; the reason is recorded, the answer is false. An empty reason keeps the one already set (the walk's own false).
pub fn why_false(reason: &str, detail: &str) -> bool {
    if !reason.is_empty() {
        *WHY.lock().unwrap_or_else(|e| e.into_inner()) = format!("{reason}|{detail}");
    }
    false
}

/// An `only_adds_unread` call ended (`ok`: harmless, the job writes again); `us` is the resolve and the log walk.
pub fn repin_check(k: &str, ok: bool, us: u128) {
    let why = if ok { String::new() } else { take_why() };
    repin_line(&format!(r#"{{"ev":"repin","k":"{k}","ok":{ok},"check_us":{us},"why":{}}}
"#, serde_json::Value::String(why.clone())));
    if !ok {
        set_why(&format!("{k}:{why}"));
    }
}

/// A loss that ended the job's own writing (no re-pin tried).
pub fn repin_check_why(k: &str, why: &str) {
    repin_line(&format!(r#"{{"ev":"repin","k":"{k}","ok":false,"check_us":0,"why":"{why}"}}
"#));
    set_why(&format!("{k}:{why}"));
}

/// The worker ran a job again (or gave up) after `HeadMoved`; `us` is the length of the lost attempt.
pub fn rerun(kind: &str, lost: u32, us: u128, gave_up: bool) {
    let why = take_why();
    repin_line(&format!(r#"{{"ev":"rerun","kind":"{kind}","lost":{lost},"attempt_us":{us},"gave_up":{gave_up},"why":{}}}
"#, serde_json::Value::String(why)));
}
