//! The orchestrator's intel summary: `orchestra intel summary --json`
//! (version 1), read as an untrusted document. Parsing is lenient (unknown
//! fields are ignored, missing ones degrade) but bounded: every list has a cap,
//! every text is cleaned for the terminal and every id must match a strict
//! pattern, else the item is dropped and counted.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::text::{safe_text, valid_id};
use crate::model::*;

/// Summary format version this build reads.
pub const VERSION: u64 = 1;
/// Open findings and radar items kept.
pub const MAX_LIST: usize = 50;
/// Alarms kept.
pub const MAX_ALARMS: usize = 20;
/// Decisions kept.
pub const MAX_DECISIONS: usize = 20;
/// Readiness checks kept.
pub const MAX_READINESS: usize = 16;
/// Radar sources and topics kept.
pub const MAX_TAGS: usize = 8;
/// Longest subject.
pub const MAX_TEXT: usize = 120;
/// Longest project, source and other short labels.
pub const MAX_LABEL: usize = 40;
/// A summary older than this (or with a broken ledger) is stale.
pub const STALE_AFTER: Millis = 30 * 60_000;
/// Largest tolerated clock lead of a timestamp; further ahead is suspect.
pub const FUTURE_SKEW: Millis = 5 * 60_000;
/// Window for critical alarms shown outside the Intel view.
pub const ALARM_WINDOW: Millis = 24 * 60 * 60_000;

/// Reads one summary. Errors are codes only (`bad-json`, `version`); nothing
/// of the input is echoed.
pub fn parse(bytes: &[u8]) -> Result<Intel, &'static str> {
    let v: Value = serde_json::from_slice(bytes).map_err(|_| "bad-json")?;
    let Value::Object(_) = v else {
        return Err("bad-json");
    };
    if v.get("v").and_then(Value::as_u64) != Some(VERSION) {
        return Err("version");
    }
    let digest = v.get("digest").unwrap_or(&Value::Null);
    let window = digest.get("window").unwrap_or(&Value::Null);
    let radar = v.get("radar").unwrap_or(&Value::Null);
    let freshness = v.get("freshness").unwrap_or(&Value::Null);
    let ledger = freshness.get("ledger").unwrap_or(&Value::Null);
    let mut intel = Intel {
        generated_at: time(&v, "generatedAt"),
        shadow: flag(&v, "shadow"),
        stopped: flag(&v, "stopped"),
        truncated: flag(&v, "truncated"),
        dropped: 0,
        digest: Digest {
            from: time(window, "from"),
            to: time(window, "to"),
            open_count: count(digest, "openCount"),
            opened: len(digest, "opened"),
            closed: len(digest, "closed"),
            k1: kpi(digest.get("k1")),
            k2: kpi(digest.get("k2")),
            false_positive: fp_rate(digest.get("falsePositive")),
            fp_labelled: digest
                .get("falsePositive")
                .and_then(|f| f.get("labelled"))
                .and_then(Value::as_u64),
            actions: actions_total(digest.get("actions")),
            actions_by: actions_split(digest.get("actions")),
            decisions: list(digest, "decisions")
                .map(|d| Decision {
                    id: text(d, "id"),
                    subject: first_text(d, &["subject", "title"]),
                    project: text(d, "project"),
                    severity: Severity::parse(&text(d, "severity")),
                    since: ["at", "since", "firstSeen", "ts"]
                        .iter()
                        .map(|k| time(d, k))
                        .find(|t| *t > 0)
                        .unwrap_or(0),
                })
                .collect(),
        },
        open: list(&v, "open")
            .map(|f| Finding {
                id: text(f, "id"),
                rule: text(f, "rule"),
                severity: Severity::parse(&text(f, "severity")),
                project: text(f, "project"),
                subject: text(f, "subject"),
                first_seen: time(f, "firstSeen"),
                last_seen: time(f, "lastSeen"),
                count: count(f, "count").unwrap_or(0),
                muted: flag(f, "muted"),
            })
            .collect(),
        readiness: list(&v, "readiness")
            .map(|r| Readiness {
                id: text(r, "id"),
                ok: flag(r, "ok"),
                code: text(r, "code"),
            })
            .collect(),
        radar: Radar {
            shadow: flag(radar, "shadow"),
            stopped: flag(radar, "stopped"),
            config_ok: radar.get("configOk").and_then(Value::as_bool),
            state_ok: radar.get("stateOk").and_then(Value::as_bool),
            empty: flag(radar, "empty"),
            sources: list(radar, "sources")
                .map(|s| plain(s).unwrap_or_default())
                .collect(),
            items: list(radar, "items")
                .map(|r| RadarItem {
                    id: text(r, "id"),
                    ts: time(r, "ts"),
                    source: text(r, "source"),
                    date: text(r, "date"),
                    relevance: r.get("relevance").and_then(Value::as_f64),
                    topics: list(r, "topics")
                        .map(|t| plain(t).unwrap_or_default())
                        .collect(),
                    version: text(r, "version"),
                    sha: text(r, "sha"),
                })
                .collect(),
            item_count: count(radar, "itemCount"),
            signals: len(radar, "signals"),
            last24h: count(radar, "last24h"),
        },
        alarms: list(&v, "alarms")
            .map(|a| IntelAlarm {
                at: time(a, "at"),
                rule: text(a, "rule"),
                severity: Severity::parse(&text(a, "severity")),
                project: text(a, "project"),
                count: count(a, "count"),
            })
            .collect(),
        freshness: Freshness {
            at: time(freshness, "at"),
            ledger_ok: ledger.get("ok").and_then(Value::as_bool),
            ledger_count: count(ledger, "count"),
            ledger_breaks: count(ledger, "breaks"),
        },
        inbox_open: v.get("inbox").and_then(|i| count(i, "open")),
    };
    clean(&mut intel);
    Ok(intel)
}

/// Applies the caps, id patterns and text cleaning. Idempotent: run again on
/// summaries that arrive from a remote collector.
pub fn clean(i: &mut Intel) {
    let mut dropped = 0usize;
    fn keep(dropped: &mut usize, n: usize, cap: usize) -> usize {
        *dropped += n.saturating_sub(cap);
        cap
    }

    let n = i.open.len();
    i.open.retain(|f| valid_id(&f.id));
    dropped += n - i.open.len();
    i.open.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then(b.last_seen.cmp(&a.last_seen))
    });
    let n = i.open.len();
    i.open.truncate(keep(&mut dropped, n, MAX_LIST));
    for f in &mut i.open {
        f.rule = id_or_empty(&f.rule);
        f.project = safe_text(&f.project, MAX_LABEL);
        f.subject = safe_text(&f.subject, MAX_TEXT);
    }

    let d = &mut i.digest.decisions;
    let n = d.len();
    d.retain(|x| valid_id(&x.id));
    dropped += n - d.len();
    let n = d.len();
    d.truncate(keep(&mut dropped, n, MAX_DECISIONS));
    for x in d.iter_mut() {
        x.subject = safe_text(&x.subject, MAX_TEXT);
        x.project = safe_text(&x.project, MAX_LABEL);
    }

    let n = i.readiness.len();
    i.readiness.retain(|r| valid_id(&r.id));
    dropped += n - i.readiness.len();
    let n = i.readiness.len();
    i.readiness.truncate(keep(&mut dropped, n, MAX_READINESS));
    for r in &mut i.readiness {
        r.code = id_or_empty(&r.code);
    }

    let r = &mut i.radar;
    r.sources = r
        .sources
        .iter()
        .map(|s| safe_text(s, MAX_LABEL))
        .filter(|s| !s.is_empty())
        .take(MAX_TAGS)
        .collect();
    let n = r.items.len();
    r.items.retain(|x| valid_id(&x.id));
    dropped += n - r.items.len();
    let n = r.items.len();
    r.items.truncate(keep(&mut dropped, n, MAX_LIST));
    for x in &mut r.items {
        x.source = safe_text(&x.source, MAX_LABEL);
        x.date = safe_text(&x.date, 32);
        x.version = safe_text(&x.version, 32);
        x.sha = safe_text(&x.sha, MAX_LABEL);
        x.relevance = x.relevance.filter(|v| v.is_finite());
        x.topics = x
            .topics
            .iter()
            .map(|t| safe_text(t, 24))
            .filter(|t| !t.is_empty())
            .take(MAX_TAGS)
            .collect();
    }

    // Newest first, so the cap keeps the latest alarms.
    i.alarms.sort_by_key(|a| std::cmp::Reverse(a.at));
    let n = i.alarms.len();
    i.alarms.truncate(keep(&mut dropped, n, MAX_ALARMS));
    for a in &mut i.alarms {
        a.rule = id_or_empty(&a.rule);
        a.project = safe_text(&a.project, MAX_LABEL);
    }

    for k in [
        &mut i.digest.k1,
        &mut i.digest.k2,
        &mut i.digest.false_positive,
    ] {
        k.value = k.value.filter(|v| v.is_finite());
        k.target = k.target.filter(|v| v.is_finite());
    }
    i.dropped = i
        .dropped
        .saturating_add(dropped.min(u32::MAX as usize) as u32);
}

/// Cleans a feed that arrived from elsewhere (a remote frame): the summary
/// by [`clean`], the host as text and the error as a code.
pub fn clean_feed(feed: &mut IntelFeed) {
    feed.host = safe_text(&feed.host, MAX_LABEL);
    if let Some(e) = feed.error.as_mut() {
        if !valid_id(e) {
            *e = "bad-json".into();
        }
    }
    if let Some(d) = feed.data.as_mut() {
        clean(d);
    }
}

/// Whether the summary should not be trusted as current: its freshness mark
/// (or, without one, its generation time) is older than [`STALE_AFTER`], or
/// the audit ledger is broken.
pub fn is_stale(i: &Intel, now: Millis) -> bool {
    let at = if i.freshness.at > 0 {
        i.freshness.at
    } else {
        i.generated_at
    };
    at <= 0 || now - at > STALE_AFTER || at - now > FUTURE_SKEW || ledger_broken(i)
}

pub fn ledger_broken(i: &Intel) -> bool {
    i.freshness.ledger_ok == Some(false)
}

/// Critical alarms of the last 24 hours, newest first.
pub fn critical_alarms(i: &Intel, now: Millis) -> Vec<&IntelAlarm> {
    i.alarms
        .iter()
        .filter(|a| {
            a.severity == Severity::Critical
                && a.at > 0
                && now - a.at <= ALARM_WINDOW
                && a.at - now <= FUTURE_SKEW
        })
        .collect()
}

fn id_or_empty(s: &str) -> String {
    if valid_id(s) {
        s.to_string()
    } else {
        String::new()
    }
}

fn flag(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn time(v: &Value, key: &str) -> Millis {
    v.get(key)
        .and_then(super::claude::time_of)
        .unwrap_or_default()
}

fn count(v: &Value, key: &str) -> Option<u64> {
    v.get(key).and_then(Value::as_u64)
}

/// Length of an array field (capped), 0 when it is not one.
fn len(v: &Value, key: &str) -> u32 {
    v.get(key)
        .and_then(Value::as_array)
        .map_or(0, |a| a.len().min(u32::MAX as usize) as u32)
}

/// Elements of an array field; nothing when it is missing or not an array.
fn list<'a>(v: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|a| a.iter())
        .into_iter()
        .flatten()
}

/// A string or number as text (cleaned later by [`clean`]).
fn plain(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(plain).unwrap_or_default()
}

fn first_text(v: &Value, keys: &[&str]) -> String {
    keys.iter()
        .map(|k| text(v, k))
        .find(|s| !s.is_empty())
        .unwrap_or_default()
}

/// `{labelled, falsePositive, rate}`; the rate is 0-1 or null. A bare number
/// or `{value}` is read softly as the rate.
fn fp_rate(v: Option<&Value>) -> Kpi {
    let rate = match v {
        Some(o @ Value::Object(_)) => o
            .get("rate")
            .or_else(|| o.get("value"))
            .and_then(Value::as_f64),
        Some(Value::Number(n)) => n.as_f64(),
        _ => None,
    };
    Kpi {
        value: rate.filter(|r| r.is_finite() && (0.0..=1.0).contains(r)),
        target: None,
    }
}

/// `{d2, d3, d4}` counts.
fn actions_split(v: Option<&Value>) -> Option<[u64; 3]> {
    let o = v?.as_object()?;
    let n = |k: &str| o.get(k).and_then(Value::as_u64);
    Some([n("d2")?, n("d3")?, n("d4")?])
}

/// Sum of the split; a bare number or an array length is read softly.
fn actions_total(v: Option<&Value>) -> Option<u64> {
    match v? {
        Value::Number(n) => n.as_u64(),
        Value::Array(a) => Some(a.len() as u64),
        o => actions_split(Some(o)).map(|s| s.iter().fold(0u64, |a, b| a.saturating_add(*b))),
    }
}

/// `{value, target}`, or a bare number as the value.
fn kpi(v: Option<&Value>) -> Kpi {
    match v {
        Some(Value::Number(n)) => Kpi {
            value: n.as_f64(),
            target: None,
        },
        Some(o @ Value::Object(_)) => Kpi {
            value: o.get("value").and_then(Value::as_f64),
            target: o.get("target").and_then(Value::as_f64),
        },
        _ => Kpi::default(),
    }
}

// ---------------------------------------------------------------------------
// Running the summary command.

/// The only arguments ever passed: nothing comes from the environment.
pub const INTEL_ARGV: [&str; 3] = ["intel", "summary", "--json"];
/// Largest stdout read; one byte more is `too-large`.
pub const MAX_STDOUT: usize = 256 * 1024;
/// Longest a fetch may take.
pub const TIMEOUT: Duration = Duration::from_secs(5);
/// Time between fetches, and the shortest allowed.
pub const EVERY: Duration = Duration::from_secs(60);
pub const MIN_EVERY: Duration = Duration::from_secs(30);
/// Environment variable naming the command (an absolute path to a file).
pub const CMD_VAR: &str = "ARGUS_INTEL_CMD";

/// A located summary command: `program args... intel summary --json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntelCommand {
    pub program: PathBuf,
    /// Arguments before [`INTEL_ARGV`] (the script, when run through `node`).
    pub prefix: Vec<PathBuf>,
}

impl IntelCommand {
    pub fn argv(&self) -> Vec<std::ffi::OsString> {
        self.prefix
            .iter()
            .map(|p| p.clone().into_os_string())
            .chain(INTEL_ARGV.iter().map(|a| a.into()))
            .collect()
    }
}

/// Finds the summary command. `env` reads environment variables (injected for
/// tests). `ARGUS_INTEL_CMD` wins and must be an absolute path to a regular
/// file (`.mjs`/`.js` files run through `node`); otherwise `orchestra` on
/// `PATH`, then the usual install places. `Ok(None)`: not installed.
pub fn find_command(
    env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
) -> Result<Option<IntelCommand>, &'static str> {
    let path_dirs: Vec<PathBuf> = env("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    let on_path = |name: &str| -> Option<PathBuf> {
        let names: Vec<String> = if cfg!(windows) {
            vec![format!("{name}.exe"), format!("{name}.cmd")]
        } else {
            vec![name.to_string()]
        };
        path_dirs
            .iter()
            .filter(|d| d.is_absolute())
            .flat_map(|d| names.iter().map(move |n| d.join(n)))
            .find(|p| p.is_file())
    };
    let script = |file: PathBuf| -> Result<Option<IntelCommand>, &'static str> {
        let is_js = file
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("mjs") || e.eq_ignore_ascii_case("js"));
        if !is_js {
            return Ok(Some(IntelCommand {
                program: file,
                prefix: vec![],
            }));
        }
        match on_path("node") {
            Some(node) => Ok(Some(IntelCommand {
                program: node,
                prefix: vec![file],
            })),
            None => Err("not-found"),
        }
    };
    if let Some(raw) = env(CMD_VAR).filter(|v| !v.is_empty()) {
        // A trailing separator names a directory; macOS would still resolve it to the file.
        let last = raw.as_encoded_bytes().last().copied();
        if last == Some(b'/') || (cfg!(windows) && last == Some(b'\\')) {
            return Err("cmd-invalid");
        }
        let p = PathBuf::from(raw);
        if !p.is_absolute() {
            return Err("cmd-invalid");
        }
        // Checked at its real location, which is what runs.
        let real = std::fs::canonicalize(&p).map_err(|_| "cmd-invalid")?;
        let meta = std::fs::metadata(&real).map_err(|_| "cmd-invalid")?;
        if !meta.is_file() {
            return Err("cmd-invalid");
        }
        return script(real);
    }
    if let Some(p) = on_path("orchestra") {
        return script(p);
    }
    let home = env("HOME")
        .or_else(|| env("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|h| h.is_absolute());
    if let Some(home) = home {
        let bin = home.join(".local/bin/orchestra");
        if bin.is_file() {
            return script(bin);
        }
        let mjs = home.join(".agent-orchestra/repo/bin/orchestra.mjs");
        if mjs.is_file() {
            return script(mjs);
        }
    }
    Ok(None)
}

/// Runs a located command and returns its stdout, or an error code.
pub trait Runner: Send + Sync {
    fn run(&self, cmd: &IntelCommand) -> Result<Vec<u8>, &'static str>;
}

/// Runs the command without a shell, with no stdin and no stderr, a time
/// limit and an output limit; the child is killed and reaped on either.
pub struct CommandRunner {
    pub timeout: Duration,
    pub max: usize,
}

impl Default for CommandRunner {
    fn default() -> Self {
        Self {
            timeout: TIMEOUT,
            max: MAX_STDOUT,
        }
    }
}

impl Runner for CommandRunner {
    fn run(&self, cmd: &IntelCommand) -> Result<Vec<u8>, &'static str> {
        let mut c = Command::new(&cmd.program);
        c.args(cmd.argv())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW: no console window flashes up every minute.
            c.creation_flags(0x0800_0000);
        }
        let mut child = c.spawn().map_err(|_| "spawn")?;
        let Some(mut out) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err("spawn");
        };
        let limit = self.max as u64 + 1;
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("argus-intel-read".into())
            .spawn(move || {
                let mut buf = Vec::new();
                let ok = (&mut out).take(limit).read_to_end(&mut buf).is_ok();
                let _ = tx.send(ok.then_some(buf));
            })
            .map_err(|_| "spawn")?;
        let deadline = Instant::now() + self.timeout;
        let mut bytes: Option<Option<Vec<u8>>> = None;
        let mut status = None;
        loop {
            if bytes.is_none() {
                if let Ok(b) = rx.try_recv() {
                    if b.as_ref().is_some_and(|b| b.len() > self.max) {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err("too-large");
                    }
                    bytes = Some(b);
                }
            }
            if status.is_none() {
                status = child.try_wait().ok().flatten();
            }
            if let (Some(b), Some(st)) = (&bytes, status) {
                if !st.success() {
                    return Err("exit");
                }
                return b.clone().ok_or("exit");
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err("timeout");
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
}

type Locate = dyn Fn() -> Result<Option<IntelCommand>, &'static str> + Send + Sync;

/// Fetches the summary in the background: at most one fetch at a time, one
/// every [`EVERY`] (never more often than [`MIN_EVERY`]). A failed fetch keeps
/// the previous summary and records only an error code.
pub struct IntelWorker {
    runner: Arc<dyn Runner>,
    locate: Arc<Locate>,
    every: Duration,
    in_flight: Arc<AtomicBool>,
    latest: Arc<Mutex<Option<IntelFeed>>>,
    last_start: Option<Instant>,
}

impl IntelWorker {
    /// The real command, found in the process environment.
    pub fn system() -> Self {
        Self::new(
            Arc::new(CommandRunner::default()),
            Arc::new(|| find_command(&|k| std::env::var_os(k))),
            EVERY,
        )
    }

    pub fn new(runner: Arc<dyn Runner>, locate: Arc<Locate>, every: Duration) -> Self {
        Self {
            runner,
            locate,
            every: every.max(MIN_EVERY),
            in_flight: Arc::new(AtomicBool::new(false)),
            latest: Arc::new(Mutex::new(None)),
            last_start: None,
        }
    }

    pub fn every(&self) -> Duration {
        self.every
    }

    /// Starts a fetch when one is due (the first one right away).
    pub fn tick(&mut self, host: &str) {
        let due = self.last_start.is_none_or(|t| t.elapsed() >= self.every);
        if due && self.trigger(host) {
            self.last_start = Some(Instant::now());
        }
    }

    /// Starts a fetch unless one is running; returns whether it started.
    pub fn trigger(&self, host: &str) -> bool {
        if self
            .in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        let (runner, locate, latest, flight) = (
            self.runner.clone(),
            self.locate.clone(),
            self.latest.clone(),
            self.in_flight.clone(),
        );
        let host = host.to_string();
        let started = thread::Builder::new()
            .name("argus-intel".into())
            .spawn(move || {
                let result = fetch(runner.as_ref(), locate.as_ref());
                if let Ok(mut g) = latest.lock() {
                    let prev = g.take();
                    *g = Some(next_feed(prev, &host, result));
                }
                flight.store(false, Ordering::Release);
            })
            .is_ok();
        if !started {
            self.in_flight.store(false, Ordering::Release);
        }
        started
    }

    /// The latest feed, if a fetch has finished.
    pub fn feed(&self) -> Option<IntelFeed> {
        self.latest.lock().ok().and_then(|g| g.clone())
    }
}

/// One fetch: locate, run, parse.
pub fn fetch(runner: &dyn Runner, locate: &Locate) -> Result<Intel, &'static str> {
    let cmd = locate()?.ok_or("not-found")?;
    parse(&runner.run(&cmd)?)
}

/// One fetch right now, for `argus snapshot --intel`.
pub fn fetch_now(host: &str) -> IntelFeed {
    let result = fetch(&CommandRunner::default(), &|| {
        find_command(&|k| std::env::var_os(k))
    });
    next_feed(None, host, result)
}

/// Footer warning for a failed fetch: `(message id, code)`. A missing command
/// is not a warning (most machines have no orchestrator); the Intel view says so.
pub fn warning(feed: &IntelFeed) -> Option<(String, String)> {
    feed.error
        .as_deref()
        .filter(|c| *c != "not-found")
        .map(|c| ("warn-intel".to_string(), c.to_string()))
}

/// The feed after a fetch: new data replaces the old; an error keeps it.
pub fn next_feed(
    prev: Option<IntelFeed>,
    host: &str,
    result: Result<Intel, &'static str>,
) -> IntelFeed {
    let prev = prev.unwrap_or_default();
    let (error, data) = match result {
        Ok(i) => (None, Some(i)),
        Err(code) => (Some(code.to_string()), prev.data),
    };
    IntelFeed {
        host: host.to_string(),
        fetched_at: now_millis(),
        seq: prev.seq + 1,
        error,
        data,
    }
}

#[cfg(test)]
mod attack_tests;
#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    const FIXTURE: &str = include_str!("../../tests/fixtures/intel/summary-v1.json");

    fn ms(s: &str) -> Millis {
        chrono::DateTime::parse_from_rfc3339(s)
            .unwrap()
            .timestamp_millis()
    }

    #[test]
    fn reads_the_v1_fixture() {
        let i = parse(FIXTURE.as_bytes()).unwrap();
        assert_eq!(i.generated_at, ms("2026-12-09T08:00:00Z"));
        assert!(i.shadow && !i.stopped && !i.truncated);
        assert_eq!(i.digest.open_count, Some(4));
        assert_eq!((i.digest.opened, i.digest.closed), (2, 1));
        assert_eq!(i.digest.k1.value, Some(0.25));
        assert_eq!(i.digest.k1.target, Some(0.2));
        assert_eq!(i.digest.k2.value, Some(1.0));
        assert_eq!(i.digest.k2.target, Some(0.0));
        assert_eq!(i.digest.decisions.len(), 1);
        // Contract shapes: falsePositive {labelled, falsePositive, rate}, actions {d2, d3, d4}.
        assert_eq!(i.digest.false_positive.value, Some(0.0833));
        assert_eq!(i.digest.fp_labelled, Some(12));
        assert_eq!(i.digest.actions, Some(5));
        assert_eq!(i.digest.actions_by, Some([2, 2, 1]));
        // Most severe first, then the most recent.
        let order: Vec<_> = i.open.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(order, ["f-3", "f-1", "f-4", "f-2"]);
        assert_eq!(i.open[0].severity, Severity::Critical);
        assert_eq!(i.readiness.len(), 7);
        assert!(i.readiness.iter().any(|r| r.id == "R3" && !r.ok));
        assert_eq!(i.radar.items.len(), 2);
        assert_eq!(i.radar.items[0].topics, ["release", "cli"]);
        assert_eq!(i.alarms.len(), 2);
        assert_eq!(i.alarms[0].at, ms("2026-12-09T07:40:00Z"));
        assert_eq!(i.freshness.ledger_ok, Some(true));
        assert_eq!(i.inbox_open, Some(3));
        assert_eq!(i.dropped, 0);
    }

    #[test]
    fn severity_has_one_normalizer() {
        let cases = [
            ("kritik", Severity::Critical),
            ("KRİTİK", Severity::Critical),
            ("Critical", Severity::Critical),
            ("yüksek", Severity::High),
            ("Yuksek", Severity::High),
            ("HIGH", Severity::High),
            ("orta", Severity::Medium),
            ("medium", Severity::Medium),
            ("düşük", Severity::Low),
            ("DUSUK", Severity::Low),
            ("low", Severity::Low),
            (" kritik ", Severity::Critical),
            ("", Severity::Unknown),
            ("blocker", Severity::Unknown),
            ("kritik!", Severity::Unknown),
        ];
        let wrong: Vec<_> = cases
            .iter()
            .filter(|(s, want)| Severity::parse(s) != *want)
            .map(|(s, _)| *s)
            .collect();
        assert!(wrong.is_empty(), "{wrong:?}");
    }

    /// Malformed or hostile documents: an error code or a bounded, clean result.
    #[test]
    fn parse_is_lenient_and_bounded() {
        let base: Value = serde_json::from_str(FIXTURE).unwrap();
        let with = |f: &dyn Fn(&mut Value)| {
            let mut v = base.clone();
            f(&mut v);
            serde_json::to_vec(&v).unwrap()
        };
        assert_eq!(parse(b"not json"), Err("bad-json"));
        assert_eq!(parse(b"[1,2]"), Err("bad-json"));
        assert_eq!(parse(&with(&|v| v["v"] = 2.into())), Err("version"));
        assert_eq!(parse(&with(&|v| v["v"] = "1".into())), Err("version"));
        let no_v = with(&|v| {
            v.as_object_mut().unwrap().remove("v");
        });
        assert_eq!(parse(&no_v), Err("version"));
        // Unknown fields are ignored, missing ones degrade.
        let extra = with(&|v| v["future"] = serde_json::json!({"x": [1, 2]}));
        assert!(parse(&extra).is_ok());
        let bare = parse(br#"{"v":1}"#).unwrap();
        assert!(bare.open.is_empty() && bare.digest.k1.value.is_none());
        // Wrong types degrade to defaults.
        let typed = parse(&with(&|v| {
            v["open"] = "x".into();
            v["digest"]["k1"] = serde_json::json!([1]);
            v["alarms"][0]["at"] = true.into();
            v["readiness"][0]["ok"] = "yes".into();
        }))
        .unwrap();
        assert!(typed.open.is_empty());
        assert_eq!(typed.digest.k1, Kpi::default());
        assert!(!typed.readiness.iter().any(|r| r.id == "R0" && r.ok));
        // Caps: 60 findings keep 50 and count 10 as dropped; bad ids are dropped.
        let many = parse(&with(&|v| {
            let item = v["open"][0].clone();
            v["open"] = (0..60)
                .map(|n| {
                    let mut it = item.clone();
                    it["id"] = format!("f-{n}").into();
                    it
                })
                .chain([serde_json::json!({"id": "bad id", "severity": "kritik"})])
                .collect::<Vec<_>>()
                .into();
        }))
        .unwrap();
        assert_eq!(many.open.len(), MAX_LIST);
        assert_eq!(many.dropped, 11);
        // Long and hostile text is cut and cleaned everywhere.
        let hostile =
            "\u{1b}]0;x\u{7}\u{202E}\u{200B}\u{FEFF}\u{9b}31m".to_string() + &"y".repeat(300);
        let dirty = parse(&with(&|v| {
            v["open"][0]["subject"] = hostile.clone().into();
            v["open"][0]["project"] = hostile.clone().into();
            v["open"][0]["rule"] = hostile.clone().into();
            v["radar"]["items"][0]["source"] = hostile.clone().into();
            v["radar"]["items"][0]["topics"] = serde_json::json!([hostile.clone()]);
            v["digest"]["decisions"][0]["subject"] = hostile.clone().into();
            v["alarms"][0]["project"] = hostile.clone().into();
        }))
        .unwrap();
        fn strings(v: &Value, out: &mut Vec<String>) {
            match v {
                Value::String(s) => out.push(s.clone()),
                Value::Array(a) => a.iter().for_each(|x| strings(x, out)),
                Value::Object(o) => o.values().for_each(|x| strings(x, out)),
                _ => {}
            }
        }
        let mut all = Vec::new();
        strings(&serde_json::to_value(&dirty).unwrap(), &mut all);
        let unsafe_left: Vec<_> = all
            .iter()
            .filter(|s| s.chars().any(super::super::text::is_unsafe))
            .collect();
        assert!(unsafe_left.is_empty(), "{unsafe_left:?}");
        assert!(all.iter().all(|s| s.chars().count() <= MAX_TEXT));
        assert_eq!(dirty.open.iter().find(|f| f.id == "f-1").unwrap().rule, "");
        // Cleaning twice changes nothing.
        let mut again = dirty.clone();
        clean(&mut again);
        assert_eq!(again, dirty);
    }

    /// Seeded random mutations of the fixture never panic.
    #[test]
    fn mutated_documents_never_panic() {
        let base = FIXTURE.as_bytes();
        let mut seed: u64 = 0x5eed;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..200 {
            let mut doc = base.to_vec();
            for _ in 0..1 + next() % 8 {
                let at = (next() as usize) % doc.len();
                match next() % 3 {
                    0 => doc[at] = (next() % 256) as u8,
                    1 => {
                        doc.remove(at);
                    }
                    _ => doc.insert(at, b"{}[],:\"0e\\"[(next() % 10) as usize]),
                }
            }
            let _ = parse(&doc);
        }
    }

    #[test]
    fn staleness_and_critical_window() {
        let mut i = parse(FIXTURE.as_bytes()).unwrap();
        let at = i.freshness.at;
        assert!(!is_stale(&i, at + 29 * 60_000));
        assert!(is_stale(&i, at + 31 * 60_000));
        i.freshness.ledger_ok = Some(false);
        assert!(is_stale(&i, at) && ledger_broken(&i));
        i.freshness = Freshness::default();
        i.generated_at = 0;
        assert!(is_stale(&i, at), "no time at all is stale");

        let alarm = |sev: Severity, age_h: i64| IntelAlarm {
            at: at - age_h * 3_600_000,
            rule: "r".into(),
            severity: sev,
            ..Default::default()
        };
        // (alarm, shown)
        let cases = [
            (alarm(Severity::Critical, 0), true),
            (alarm(Severity::Critical, 24), true),
            (alarm(Severity::Critical, 25), false),
            (alarm(Severity::High, 1), false),
            (alarm(Severity::Unknown, 1), false),
            (
                IntelAlarm {
                    at: 0,
                    severity: Severity::Critical,
                    ..Default::default()
                },
                false,
            ),
        ];
        let wrong: Vec<_> = cases
            .iter()
            .enumerate()
            .filter(|(_, (a, shown))| {
                let i = Intel {
                    alarms: vec![a.clone()],
                    ..Default::default()
                };
                critical_alarms(&i, at).is_empty() == *shown
            })
            .map(|(n, _)| n)
            .collect();
        assert!(wrong.is_empty(), "cases {wrong:?}");
    }

    #[test]
    fn argv_is_fixed() {
        let direct = IntelCommand {
            program: "/opt/x/orchestra".into(),
            prefix: vec![],
        };
        assert_eq!(direct.argv(), ["intel", "summary", "--json"]);
        let node = IntelCommand {
            program: "/usr/bin/node".into(),
            prefix: vec!["/opt/x/orchestra.mjs".into()],
        };
        assert_eq!(
            node.argv(),
            ["/opt/x/orchestra.mjs", "intel", "summary", "--json"]
        );
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("argus-intel-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn find_command_order_and_checks() {
        let root = temp("find");
        let file = |rel: &str| {
            let p = root.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "x").unwrap();
            p
        };
        let exe = |n: &str| {
            if cfg!(windows) {
                format!("{n}.exe")
            } else {
                n.to_string()
            }
        };
        let tool = file("tool/run");
        let mjs = file("tool/orchestra.mjs");
        let node = file(&format!("nodebin/{}", exe("node")));
        let on_path = file(&format!("pathbin/{}", exe("orchestra")));
        let local = file("home1/.local/bin/orchestra");
        let repo = file("home2/.agent-orchestra/repo/bin/orchestra.mjs");
        std::fs::create_dir_all(root.join("empty")).unwrap();
        let s = |p: &Path| p.as_os_str().to_owned();
        let join = |ps: &[&Path]| std::env::join_paths(ps.iter().map(|p| p.to_path_buf())).unwrap();
        let canon = |p: &Path| std::fs::canonicalize(p).unwrap();
        type Want = Result<Option<IntelCommand>, &'static str>;
        let cmd = |program: PathBuf, prefix: Vec<PathBuf>| -> Want {
            Ok(Some(IntelCommand { program, prefix }))
        };
        // (variables, expected)
        let cases: Vec<(Vec<(&str, std::ffi::OsString)>, Want)> = vec![
            (vec![(CMD_VAR, "relative/run".into())], Err("cmd-invalid")),
            (vec![(CMD_VAR, s(&root.join("tool")))], Err("cmd-invalid")),
            (
                vec![(CMD_VAR, s(&root.join("missing")))],
                Err("cmd-invalid"),
            ),
            (vec![(CMD_VAR, s(&tool))], cmd(canon(&tool), vec![])),
            (
                vec![(CMD_VAR, s(&mjs)), ("PATH", join(&[&root.join("nodebin")]))],
                cmd(node.clone(), vec![canon(&mjs)]),
            ),
            (vec![(CMD_VAR, s(&mjs))], Err("not-found")),
            // The variable wins over PATH.
            (
                vec![
                    (CMD_VAR, s(&tool)),
                    ("PATH", join(&[&root.join("pathbin")])),
                ],
                cmd(canon(&tool), vec![]),
            ),
            (
                vec![("PATH", join(&[&root.join("empty"), &root.join("pathbin")]))],
                cmd(on_path.clone(), vec![]),
            ),
            (
                vec![("HOME", s(&root.join("home1")))],
                cmd(local.clone(), vec![]),
            ),
            (
                vec![
                    ("HOME", s(&root.join("home2"))),
                    ("PATH", join(&[&root.join("nodebin")])),
                ],
                cmd(node.clone(), vec![repo.clone()]),
            ),
            (vec![("HOME", s(&root.join("empty")))], Ok(None)),
            (vec![], Ok(None)),
        ];
        let wrong: Vec<_> = cases
            .iter()
            .enumerate()
            .filter(|(_, (vars, want))| {
                let got =
                    find_command(&|k| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone()));
                &got != want
            })
            .map(|(n, _)| n)
            .collect();
        let _ = std::fs::remove_dir_all(&root);
        assert!(wrong.is_empty(), "cases {wrong:?}");
    }

    #[cfg(unix)]
    #[test]
    fn runner_limits() {
        let sh = |script: &str| IntelCommand {
            program: "/bin/sh".into(),
            prefix: vec!["-c".into(), script.into()],
        };
        let quick = CommandRunner {
            timeout: Duration::from_millis(300),
            max: MAX_STDOUT,
        };
        let t0 = Instant::now();
        assert_eq!(quick.run(&sh("sleep 5")), Err("timeout"));
        assert!(
            t0.elapsed() < Duration::from_millis(1500),
            "{:?}",
            t0.elapsed()
        );
        // An endless writer is cut at the limit, not at the timeout.
        let t0 = Instant::now();
        assert_eq!(quick.run(&sh("yes")), Err("too-large"));
        assert!(t0.elapsed() < Duration::from_millis(1500));
        let full = CommandRunner::default();
        let bytes = |n: usize| sh(&format!("head -c {n} /dev/zero"));
        assert_eq!(full.run(&bytes(MAX_STDOUT + 1)), Err("too-large"));
        assert_eq!(
            full.run(&bytes(MAX_STDOUT)).map(|b| b.len()),
            Ok(MAX_STDOUT)
        );
        assert_eq!(full.run(&sh("exit 3")), Err("exit"));
        assert_eq!(full.run(&sh("printf '{}'")), Ok(b"{}".to_vec()));
        // stdin is closed: a command that reads it ends at once.
        assert_eq!(full.run(&sh("cat; printf ok")), Ok(b"ok".to_vec()));
        let missing = IntelCommand {
            program: "/nonexistent/orchestra".into(),
            prefix: vec![],
        };
        assert_eq!(full.run(&missing), Err("spawn"));
    }

    /// Counts runs and returns the fixture after a pause.
    struct Slow(
        std::sync::atomic::AtomicUsize,
        Duration,
        Result<Vec<u8>, &'static str>,
    );

    impl Runner for Slow {
        fn run(&self, _: &IntelCommand) -> Result<Vec<u8>, &'static str> {
            self.0.fetch_add(1, Ordering::SeqCst);
            thread::sleep(self.1);
            self.2.clone()
        }
    }

    fn located() -> Arc<Locate> {
        Arc::new(|| {
            Ok(Some(IntelCommand {
                program: "/x".into(),
                prefix: vec![],
            }))
        })
    }

    fn wait_for(w: &IntelWorker, seq: u64) -> IntelFeed {
        let t0 = Instant::now();
        loop {
            if let Some(f) = w.feed().filter(|f| f.seq >= seq) {
                return f;
            }
            assert!(t0.elapsed() < Duration::from_secs(5), "no feed");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn single_flight_and_interval_floor() {
        let runner = Arc::new(Slow(
            Default::default(),
            Duration::from_millis(200),
            Ok(FIXTURE.as_bytes().to_vec()),
        ));
        let w = IntelWorker::new(runner.clone(), located(), Duration::from_secs(1));
        assert_eq!(w.every(), MIN_EVERY);
        let started = (0..10).filter(|_| w.trigger("h")).count();
        assert_eq!(started, 1);
        let f = wait_for(&w, 1);
        assert_eq!(runner.0.load(Ordering::SeqCst), 1);
        assert_eq!((f.host.as_str(), f.error.as_deref()), ("h", None));
        assert!(f.data.is_some());
        // tick: the first fetch is due at once, the next one only after `every`.
        let mut w = IntelWorker::new(runner.clone(), located(), EVERY);
        w.tick("h");
        wait_for(&w, 1);
        for _ in 0..5 {
            w.tick("h");
        }
        thread::sleep(Duration::from_millis(50));
        assert_eq!(runner.0.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn failures_keep_the_last_summary_and_only_a_code() {
        // Not installed: no data and the code only.
        let none: Arc<Locate> = Arc::new(|| Ok(None));
        let fail = Arc::new(Slow(Default::default(), Duration::ZERO, Err("exit")));
        let w = IntelWorker::new(fail.clone(), none, EVERY);
        w.trigger("h");
        let f = wait_for(&w, 1);
        assert_eq!(
            (f.error.as_deref(), f.data.is_none()),
            (Some("not-found"), true)
        );
        assert_eq!(fail.0.load(Ordering::SeqCst), 0);
        // A good summary, then failures: the data stays, the error is a code.
        let good = next_feed(None, "h", parse(FIXTURE.as_bytes()));
        for code in [
            "timeout",
            "too-large",
            "bad-json",
            "version",
            "exit",
            "spawn",
        ] {
            let f = next_feed(Some(good.clone()), "h", Err(code));
            assert_eq!(f.error.as_deref(), Some(code));
            assert_eq!(f.data, good.data);
            assert_eq!(f.seq, good.seq + 1);
        }
        let bad = next_feed(Some(good.clone()), "h", parse(b"\x1b]0;evil\x07"));
        assert_eq!(bad.error.as_deref(), Some("bad-json"));
    }

    /// Timestamps far in the future are suspect: stale, and not critical.
    #[test]
    fn future_timestamps_are_suspect() {
        let mut i = parse(FIXTURE.as_bytes()).unwrap();
        let now = i.freshness.at;
        i.freshness.at = now + FUTURE_SKEW;
        assert!(!is_stale(&i, now));
        i.freshness.at = now + FUTURE_SKEW + 1;
        assert!(is_stale(&i, now));
        let mut a = i
            .alarms
            .iter()
            .find(|a| a.severity == Severity::Critical)
            .unwrap()
            .clone();
        i.alarms = vec![a.clone()];
        assert_eq!(critical_alarms(&i, now).len(), 1);
        a.at = now + FUTURE_SKEW + 1;
        i.alarms = vec![a];
        assert!(critical_alarms(&i, now).is_empty());
    }
}
