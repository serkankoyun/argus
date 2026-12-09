//! The orchestrator's intel summary: `orchestra intel summary --json`
//! (version 1), read as an untrusted document. Parsing is lenient (unknown
//! fields are ignored, missing ones degrade) but bounded: every list has a cap,
//! every text is cleaned for the terminal and every id must match a strict
//! pattern, else the item is dropped and counted.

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
            false_positive: kpi(digest.get("falsePositive")),
            actions: count(digest, "actions").or_else(|| {
                digest
                    .get("actions")
                    .and_then(Value::as_array)
                    .map(|a| a.len() as u64)
            }),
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

/// Whether the summary should not be trusted as current: its freshness mark
/// (or, without one, its generation time) is older than [`STALE_AFTER`], or
/// the audit ledger is broken.
pub fn is_stale(i: &Intel, now: Millis) -> bool {
    let at = if i.freshness.at > 0 {
        i.freshness.at
    } else {
        i.generated_at
    };
    at <= 0 || now - at > STALE_AFTER || ledger_broken(i)
}

pub fn ledger_broken(i: &Intel) -> bool {
    i.freshness.ledger_ok == Some(false)
}

/// Critical alarms of the last 24 hours, newest first.
pub fn critical_alarms(i: &Intel, now: Millis) -> Vec<&IntelAlarm> {
    i.alarms
        .iter()
        .filter(|a| a.severity == Severity::Critical && a.at > 0 && now - a.at <= ALARM_WINDOW)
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

#[cfg(test)]
mod tests {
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
}
