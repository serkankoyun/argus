//! Independent edge-case tests for event-only agents of other providers
//! (`src/source/external.rs`), written without the implementation's rationale.
//! All data is synthetic.

use super::external::*;
use crate::model::{Agent, AgentState, Millis, Snapshot};
use crate::source::events::{parse, EventLog};
use std::path::PathBuf;

fn log_of(lines: &[&str]) -> EventLog {
    let mut log = EventLog::default();
    for l in lines {
        log.record(&parse(l).unwrap_or_else(|| panic!("not an event: {l}")));
    }
    log
}

fn list(log: &EventLog, now: Millis) -> Vec<Agent> {
    let mut snap = Snapshot::default();
    log.external.add_to(&mut snap, "h", now);
    snap.agents
}

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("argus-ext-edge-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Two concurrent sessions on different providers stay separate, with
/// their own state, model, tokens and cost.
#[test]
fn concurrent_sessions_on_two_providers_stay_apart() {
    let log = log_of(&[
        r#"{"ts":1000,"event":"SessionStart","sid":"ext-a","provider":"openai","model":"m-a","agentName":"qa-a","timeoutS":600}"#,
        r#"{"ts":1001,"event":"SessionStart","sid":"ext-b","provider":"google","model":"m-b","agentName":"qa-b","timeoutS":600}"#,
        r#"{"ts":2000,"event":"PreToolUse","sid":"ext-a","provider":"openai","tool":"shell"}"#,
        r#"{"ts":2001,"event":"Stop","sid":"ext-b"}"#,
        r#"{"ts":3000,"event":"PreToolUse","sid":"ext-b","provider":"google","tool":"grep"}"#,
        r#"{"ts":4000,"event":"SessionEnd","sid":"ext-a","status":"ok","tokIn":100,"tokOut":50,"costUsd":0.5}"#,
        r#"{"ts":4001,"event":"PostToolUse","sid":"ext-b","provider":"google","tool":"grep"}"#,
        r#"{"ts":4002,"event":"Stop","sid":"ext-b"}"#,
        r#"{"ts":4003,"event":"SessionEnd","sid":"ext-b","status":"provider-error","tokIn":7,"tokOut":3,"costUsd":0.01}"#,
    ]);
    let l = list(&log, 5000);
    assert_eq!(l.len(), 2);
    let a = l.iter().find(|x| x.id == "ext-a").unwrap();
    let b = l.iter().find(|x| x.id == "ext-b").unwrap();
    assert_eq!((a.name.as_str(), a.model.as_str()), ("qa-a", "m-a"));
    assert_eq!((b.name.as_str(), b.model.as_str()), ("qa-b", "m-b"));
    assert_eq!((a.usage.input, a.usage.output), (100, 50));
    assert_eq!((b.usage.input, b.usage.output), (7, 3));
    assert!((a.cost_usd - 0.5).abs() < 1e-12 && (b.cost_usd - 0.01).abs() < 1e-12);
    assert_eq!((a.errors, b.errors), (0, 1));
    assert_eq!((a.tool_calls, b.tool_calls), (1, 1));
    assert_eq!((a.state, b.state), (AgentState::Done, AgentState::Done));
    // Mid-way, one works while the other is idle.
    let mid = log_of(&[
        r#"{"ts":1000,"event":"SessionStart","sid":"ext-a","provider":"openai"}"#,
        r#"{"ts":1001,"event":"SessionStart","sid":"ext-b","provider":"google"}"#,
        r#"{"ts":2000,"event":"PreToolUse","sid":"ext-a","provider":"openai","tool":"shell"}"#,
        r#"{"ts":2001,"event":"Stop","sid":"ext-b"}"#,
    ]);
    let l = list(&mid, 3000);
    let st = |id: &str| l.iter().find(|x| x.id == id).unwrap().state;
    assert_eq!(st("ext-a"), AgentState::Working);
    assert_eq!(st("ext-b"), AgentState::Idle);
}

/// A session that starts before midnight and ends in the next day's file,
/// read incrementally across polls, is one session.
#[test]
fn session_spans_midnight_day_files() {
    let dir = tmp("midnight");
    let d1 = dir.join("events-2026-11-27.jsonl");
    let d2 = dir.join("events-2026-11-28.jsonl");
    std::fs::write(
        &d1,
        concat!(
            r#"{"v":1,"ts":"2026-11-27T23:59:50.000Z","event":"SessionStart","sid":"ext-m","provider":"openai","agentName":"qa-m","timeoutS":600}"#, "\n",
            r#"{"v":1,"ts":"2026-11-27T23:59:55.000Z","event":"PreToolUse","sid":"ext-m","provider":"openai","tool":"shell"}"#, "\n",
        ),
    )
    .unwrap();
    let mut log = EventLog::new(vec![dir.clone()]);
    log.poll();
    assert_eq!(
        log.external.sessions["ext-m"].state(ms("2026-11-27T23:59:56Z")),
        AgentState::Working
    );
    std::fs::write(
        &d2,
        concat!(
            r#"{"v":1,"ts":"2026-11-28T00:00:03.000Z","event":"PostToolUse","sid":"ext-m","provider":"openai","tool":"shell","status":"ok"}"#, "\n",
            r#"{"v":1,"ts":"2026-11-28T00:00:05.000Z","event":"SessionEnd","sid":"ext-m","status":"ok","tokIn":10,"tokOut":5,"costUsd":0.1}"#, "\n",
        ),
    )
    .unwrap();
    log.poll();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(log.external.sessions.len(), 1);
    let s = &log.external.sessions["ext-m"];
    assert!(s.ended);
    assert_eq!(s.started, ms("2026-11-27T23:59:50Z"));
    assert_eq!(s.last, ms("2026-11-28T00:00:05Z"));
    assert_eq!(s.tool_calls, 1);
    assert_eq!(s.agent("h", s.last + 1).state, AgentState::Done);
}

fn ms(rfc: &str) -> Millis {
    chrono::DateTime::parse_from_rfc3339(rfc)
        .unwrap()
        .timestamp_millis()
}

/// If the next day's file is read before the previous day's (sorted by name
/// it is not, but a late flush can order lines oddly), totals still land.
#[test]
fn late_lines_do_not_reopen_an_ended_session() {
    let log = log_of(&[
        r#"{"ts":5000,"event":"SessionEnd","sid":"e1","provider":"openai","status":"ok","tokIn":10}"#,
        r#"{"ts":1000,"event":"SessionStart","sid":"e1","provider":"openai","agentName":"late"}"#,
        r#"{"ts":2000,"event":"PreToolUse","sid":"e1","tool":"shell"}"#,
    ]);
    let a = &list(&log, 6000)[0];
    assert_eq!(a.state, AgentState::Done);
    assert_eq!(a.started, 1000);
    assert_eq!(a.last_activity, 5000);
    assert_eq!(a.name, "late");
}

/// Hostile or broken numeric values: negative, fractional, string, NaN-like
/// and out-of-range numbers never become token or cost figures.
#[test]
fn odd_numbers_are_ignored_not_trusted() {
    for (frag, cost, tin) in [
        (r#""tokIn":-5,"tokOut":-1,"costUsd":-0.5"#, 0.0, 0),
        (r#""tokIn":1.5,"tokOut":2.5,"costUsd":"0.5""#, 0.0, 0),
        (r#""tokIn":"12","tokOut":null,"costUsd":null"#, 0.0, 0),
        (r#""tokIn":0,"tokOut":0,"costUsd":0.0"#, 0.0, 0),
        (r#""tokIn":7,"costUsd":1e300"#, 1e300, 7),
    ] {
        let l = format!(
            r#"{{"ts":2,"event":"SessionEnd","sid":"n1","provider":"openai","status":"ok",{frag}}}"#
        );
        let log = log_of(&[&l]);
        let a = &list(&log, 3)[0];
        assert_eq!(a.cost_usd, cost, "{frag}");
        assert_eq!(a.usage.input, tin, "{frag}");
        assert!(a.cost_usd.is_finite());
    }
    // Not valid JSON numbers: the whole line is not an event, no panic.
    for bad in ["NaN", "Infinity", "-Infinity", "1e999"] {
        let l = format!(
            r#"{{"ts":2,"event":"SessionEnd","sid":"n2","provider":"openai","costUsd":{bad}}}"#
        );
        // 1e999 may be rejected or read as infinity; either way never shown as non-finite.
        if let Some(e) = parse(&l) {
            assert!(e.cost_usd.is_none(), "{bad}");
        }
    }
}

/// cached > input never underflows; the latest total wins.
#[test]
fn cached_above_input_saturates_and_last_total_wins() {
    let log = log_of(&[
        r#"{"ts":1,"event":"SessionStart","sid":"c1","provider":"openai"}"#,
        r#"{"ts":2,"event":"Stop","sid":"c1","tokIn":100,"tokCached":500,"tokOut":9}"#,
        r#"{"ts":3,"event":"SessionEnd","sid":"c1","status":"ok","tokIn":1000,"tokCached":400,"tokOut":20,"costUsd":1.0}"#,
    ]);
    let a = &list(&log, 4)[0];
    assert_eq!(a.usage.input, 600);
    assert_eq!(a.usage.cache_read, 400);
    assert_eq!(a.usage.output, 20);
    let log = log_of(&[
        r#"{"ts":1,"event":"SessionEnd","sid":"c2","provider":"openai","tokIn":10,"tokCached":500}"#,
    ]);
    assert_eq!(list(&log, 2)[0].usage.input, 0);
}

/// Very large token totals must not panic the TUI. `Usage::billed` adds
/// plain u64 values, so input + output overflows (debug build panics).
/// Fixed: `Usage` arithmetic saturates (test-b.md B-1).
#[test]
fn huge_token_totals_do_not_panic() {
    let log = log_of(&[
        r#"{"ts":1,"event":"SessionEnd","sid":"h1","provider":"openai","status":"ok","tokIn":18446744073709551615,"tokOut":18446744073709551615}"#,
    ]);
    let a = &list(&log, 2)[0];
    assert_eq!(a.tokens(), u64::MAX);
    assert_eq!(a.usage.cache_hit_pct(), 0);
}

/// Large but sane totals are shown exactly.
#[test]
fn large_totals_are_exact() {
    let log = log_of(&[
        r#"{"ts":1,"event":"SessionEnd","sid":"h2","provider":"openai","status":"ok","tokIn":4000000000000,"tokOut":1000000000000,"costUsd":123456.78}"#,
    ]);
    let a = &list(&log, 2)[0];
    assert_eq!(a.tokens(), 5_000_000_000_000);
    assert!((a.cost_usd - 123456.78).abs() < 1e-6);
}

/// Unknown provider strings are external (shown), anthropic spellings are not.
#[test]
fn unknown_provider_is_external_anthropic_spellings_are_not() {
    for p in ["mystery-llm", "OPENAI", "x", "ollama/local"] {
        let l = format!(r#"{{"ts":1,"event":"SessionStart","sid":"p","provider":"{p}"}}"#);
        assert_eq!(list(&log_of(&[&l]), 2).len(), 1, "{p}");
    }
    for p in ["anthropic", "Anthropic", "ANTHROPIC", "  anthropic  ", ""] {
        let l = format!(r#"{{"ts":1,"event":"SessionStart","sid":"p","provider":"{p}"}}"#);
        assert!(list(&log_of(&[&l]), 2).is_empty(), "{p:?}");
    }
    // Non-string provider types are ignored (treated as missing).
    let log = log_of(&[r#"{"ts":1,"event":"SessionStart","sid":"p","provider":42}"#]);
    assert!(list(&log, 2).is_empty());
}

/// Without agentName the name is provider + sid tail, safe for short and
/// multibyte sids.
#[test]
fn missing_agent_name_gets_provider_based_name() {
    let log = log_of(&[
        r#"{"ts":1,"event":"SessionStart","sid":"ext-0123456789abcdef","provider":"openai"}"#,
        r#"{"ts":1,"event":"SessionStart","sid":"ab","provider":"google"}"#,
        r#"{"ts":1,"event":"SessionStart","sid":"ext-çğüşıöçğüş","provider":"local"}"#,
        r#"{"ts":1,"event":"SessionStart","sid":"ext-n","provider":"openai","agentName":""}"#,
    ]);
    let l = list(&log, 2);
    let name = |id: &str| l.iter().find(|a| a.id == id).unwrap().name.clone();
    assert_eq!(name("ext-0123456789abcdef"), "openai-89abcdef");
    assert_eq!(name("ab"), "google-ab");
    assert_eq!(name("ext-çğüşıöçğüş"), "local-üşıöçğüş");
    assert_eq!(name("ext-n"), "openai-ext-n");
}

/// SessionEnd as the very first (or only) event: Done, no tool calls, and
/// a failed end is counted once.
#[test]
fn session_end_before_any_tool() {
    let log = log_of(&[
        r#"{"ts":1,"event":"SessionStart","sid":"s1","provider":"openai"}"#,
        r#"{"ts":2,"event":"SessionEnd","sid":"s1","status":"output-invalid","exit":8}"#,
        r#"{"ts":3,"event":"SessionEnd","sid":"s2","provider":"google","status":"ok"}"#,
    ]);
    let l = list(&log, 4);
    let a = l.iter().find(|a| a.id == "s1").unwrap();
    assert_eq!((a.state, a.tool_calls, a.errors), (AgentState::Done, 0, 1));
    assert_eq!(a.now, "output-invalid");
    assert_eq!(a.cost_usd, 0.0);
    let b = l.iter().find(|a| a.id == "s2").unwrap();
    assert_eq!(
        (b.state, b.errors, b.now.as_str()),
        (AgentState::Done, 0, "")
    );
}

/// Characterisation: a SessionStart that arrives after SessionEnd for the
/// same sid does not reopen it (stays Done). The orchestrator uses a fresh
/// `ext-<uuid>` per run, so this is low risk; pinned so a change is noticed.
#[test]
fn later_session_start_with_same_sid_stays_done() {
    let log = log_of(&[
        r#"{"ts":1,"event":"SessionStart","sid":"r1","provider":"openai","agentName":"first"}"#,
        r#"{"ts":2,"event":"SessionEnd","sid":"r1","status":"ok","costUsd":0.1}"#,
        r#"{"ts":10,"event":"SessionStart","sid":"r1","provider":"openai","agentName":"second"}"#,
        r#"{"ts":11,"event":"PreToolUse","sid":"r1","tool":"shell"}"#,
    ]);
    let a = &list(&log, 12)[0];
    assert_eq!(a.state, AgentState::Done);
    assert_eq!(a.name, "second");
    assert_eq!(a.tool_calls, 1);
    assert_eq!(a.started, 1);
}

/// timeoutS of zero or a negative number falls back to the default limit.
#[test]
fn bad_timeout_falls_back_to_default() {
    for t in ["0", "-30", "\"600\"", "1.5"] {
        let l = format!(
            r#"{{"ts":0,"event":"SessionStart","sid":"t","provider":"openai","timeoutS":{t}}}"#
        );
        let log = log_of(&[&l]);
        let limit = DEFAULT_TIMEOUT_S * 1000 + GRACE_MS;
        assert_eq!(list(&log, limit)[0].state, AgentState::Working, "{t}");
        assert_eq!(list(&log, limit + 1)[0].state, AgentState::Stalled, "{t}");
    }
}

/// A Claude Code session carrying `advisory`, `model`, tokens and cost but
/// no provider stays a Claude session; no external agent is made.
#[test]
fn claude_session_with_advisory_but_no_provider_stays_claude() {
    let log = log_of(&[
        r#"{"ts":1,"event":"SessionStart","sid":"cl-1","advisory":true,"model":"claude-opus-5-5","stage":"qa"}"#,
        r#"{"ts":2,"event":"SessionEnd","sid":"cl-1","status":"ok","tokIn":5,"tokOut":5,"costUsd":9.9}"#,
    ]);
    assert!(log.external.sessions.is_empty());
    assert!(list(&log, 3).is_empty());
    assert!(log.sessions.contains_key("cl-1"));
    // With a transcript agent present, advisory events must not alter it.
    let mut snap = Snapshot::default();
    snap.agents.push(Agent {
        id: "cl-1".into(),
        name: "claude".into(),
        cost_usd: 1.0,
        ..Agent::default()
    });
    log.external.add_to(&mut snap, "h", 3);
    assert_eq!(snap.agents.len(), 1);
    assert!(!snap.agents[0].advisory);
    assert_eq!(snap.agents[0].cost_usd, 1.0);
}

/// CRLF line endings (a log written or copied on Windows) parse normally.
#[test]
fn crlf_event_file_is_read() {
    let dir = tmp("crlf");
    let body = [
        r#"{"v":1,"ts":"2026-11-28T10:00:00.000Z","event":"SessionStart","sid":"ext-w","provider":"openai","agentName":"qa-w","timeoutS":600}"#,
        r#"{"v":1,"ts":"2026-11-28T10:00:01.000Z","event":"PreToolUse","sid":"ext-w","provider":"openai","tool":"shell"}"#,
        r#"{"v":1,"ts":"2026-11-28T10:00:02.000Z","event":"SessionEnd","sid":"ext-w","status":"ok","tokIn":3,"costUsd":0.02}"#,
    ]
    .join("\r\n")
        + "\r\n";
    std::fs::write(dir.join("events-2026-11-28.jsonl"), body).unwrap();
    let mut log = EventLog::new(vec![dir.clone()]);
    log.poll();
    let _ = std::fs::remove_dir_all(&dir);
    let s = &log.external.sessions["ext-w"];
    assert!(s.ended && s.tool_calls == 1);
    assert_eq!(s.agent_name, "qa-w");
    assert_eq!(s.cost_usd, Some(0.02));
}

/// A half-written last line (no newline yet) is held back and completed on
/// the next poll, with no duplicate or lost event.
#[test]
fn partial_line_is_completed_on_next_poll() {
    use std::io::Write;
    let dir = tmp("partial");
    let path = dir.join("events-2026-11-28.jsonl");
    let first = r#"{"ts":1,"event":"SessionStart","sid":"pp","provider":"openai"}"#;
    let second = r#"{"ts":2,"event":"PreToolUse","sid":"pp","tool":"shell"}"#;
    std::fs::write(&path, format!("{first}\n{}", &second[..20])).unwrap();
    let mut log = EventLog::new(vec![dir.clone()]);
    log.poll();
    assert_eq!(log.external.sessions["pp"].tool_calls, 0);
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    writeln!(f, "{}", &second[20..]).unwrap();
    log.poll();
    log.poll();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(log.external.sessions["pp"].tool_calls, 1);
}

/// Prompt-like or argument-like fields in an event are never carried into
/// the agent shown (KVKK: events hold no content, and Argus shows none).
#[test]
fn content_fields_never_reach_the_agent() {
    let log = log_of(&[
        r#"{"ts":1,"event":"SessionStart","sid":"k1","provider":"openai","prompt":"SYNTH-PROMPT-TEXT","toolInput":"SYNTH-ARGS","stderr":"SYNTH-ERR"}"#,
        r#"{"ts":2,"event":"PreToolUse","sid":"k1","tool":"shell","command":"SYNTH-CMD","tool_input":{"command":"SYNTH-CMD2"}}"#,
    ]);
    let a = &list(&log, 3)[0];
    let dump = format!("{a:?}");
    for s in ["SYNTH-PROMPT-TEXT", "SYNTH-ARGS", "SYNTH-ERR", "SYNTH-CMD"] {
        assert!(!dump.contains(s), "{s} leaked: {dump}");
    }
    assert!(a.transcript.is_empty());
}

/// Remote host view: the collector's frame (JSON) carries the new fields
/// through `decode_frame`, and an old frame without `advisory` still loads.
#[test]
fn remote_frame_carries_external_agent_fields() {
    let log = log_of(&[
        r#"{"ts":1000,"event":"SessionStart","sid":"ext-r","provider":"openai","model":"gpt-x","agentName":"qa-r","run":"R-20261128-1205-coklu-saglayici","advisory":true,"agentType":"orchestra-qa-reviewer","project":"argus","branch":"b"}"#,
        r#"{"ts":2000,"event":"SessionEnd","sid":"ext-r","status":"ok","tokIn":50,"tokCached":10,"tokOut":5,"costUsd":0.25}"#,
    ]);
    let mut snap = Snapshot::default();
    log.external.add_to(&mut snap, "remote-1", 3000);
    let line = serde_json::to_string(&crate::source::remote::Frame {
        v: 1,
        snapshot: snap,
    })
    .unwrap();
    let f = crate::source::remote::decode_frame(&line, false, false).unwrap();
    let a = &f.snapshot.agents[0];
    assert_eq!(a.host, "remote-1");
    assert_eq!(a.model, "gpt-x");
    assert_eq!(a.name, "qa-r");
    assert!(a.advisory);
    assert_eq!(a.run, "R-20261128-1205-coklu-saglayici");
    assert_eq!(
        (a.usage.input, a.usage.cache_read, a.usage.output),
        (40, 10, 5)
    );
    assert!((a.cost_usd - 0.25).abs() < 1e-12);
    assert_eq!(a.state, AgentState::Done);
    // Older collector: no `advisory` key.
    let mut v: serde_json::Value = serde_json::from_str(&line).unwrap();
    v["snapshot"]["agents"][0]
        .as_object_mut()
        .unwrap()
        .remove("advisory");
    let f = crate::source::remote::decode_frame(&v.to_string(), false, false).unwrap();
    assert!(!f.snapshot.agents[0].advisory);
}

/// MultiSource merges a remote source's external agent next to a local one
/// without dropping or rewriting the new fields.
#[test]
fn multi_source_keeps_external_fields() {
    struct Fake(Snapshot);
    impl crate::source::Source for Fake {
        fn poll(&mut self) -> Snapshot {
            self.0.clone()
        }
    }
    let now = crate::model::now_millis();
    let mk = |id: &str, host: &str, adv: bool| Agent {
        id: id.into(),
        host: host.into(),
        model: "gpt-x".into(),
        advisory: adv,
        cost_usd: 0.5,
        last_activity: now,
        ..Agent::default()
    };
    let a = Snapshot {
        agents: vec![mk("l1", "local", false)],
        ..Snapshot::default()
    };
    let b = Snapshot {
        agents: vec![mk("r1", "remote", true)],
        ..Snapshot::default()
    };
    let mut m = crate::source::multi::MultiSource::new(
        vec![Box::new(Fake(a)), Box::new(Fake(b))],
        false,
        false,
    );
    let s = crate::source::Source::poll(&mut m);
    assert_eq!(s.agents.len(), 2);
    let r = s.agents.iter().find(|x| x.id == "r1").unwrap();
    assert!(r.advisory && r.model == "gpt-x" && (r.cost_usd - 0.5).abs() < 1e-12);
    assert!(!s.agents.iter().find(|x| x.id == "l1").unwrap().advisory);
}

/// A ProviderDenied line (no sid) amid real sessions, plus oversized junk
/// and a binary-ish line, leaves the external list intact.
#[test]
fn denied_and_junk_lines_leave_sessions_intact() {
    let dir = tmp("junk");
    let mut body = String::new();
    body.push_str(r#"{"v":1,"ts":"2026-11-28T10:00:00.000Z","event":"SessionStart","sid":"ext-j","provider":"openai"}"#);
    body.push('\n');
    body.push_str(r#"{"v":1,"ts":"2026-11-28T10:00:01.000Z","event":"ProviderDenied","provider":"openai","project":"Claimer","reason":"repo-policy","rule":"claimer-protected"}"#);
    body.push('\n');
    body.push_str(&"x".repeat(200_000));
    body.push('\n');
    body.push_str("\u{0}\u{1}\u{2}\n{\"ts\":\n[]\nnull\n\"str\"\n");
    body.push_str(r#"{"v":1,"ts":"2026-11-28T10:00:02.000Z","event":"SessionEnd","sid":"ext-j","status":"ok"}"#);
    body.push('\n');
    std::fs::write(dir.join("events-2026-11-28.jsonl"), body).unwrap();
    let mut log = EventLog::new(vec![dir.clone()]);
    log.poll();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(log.external.sessions.len(), 1);
    assert!(log.external.sessions["ext-j"].ended);
    // ProviderDenied never creates an agent, a session or a warning-ish state.
    assert!(!log.sessions.contains_key(""));
}
