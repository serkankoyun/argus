//! Agents that do not run in Claude Code (Codex CLI, Gemini CLI, ... started by
//! an orchestrator) and so have no transcript under `~/.claude/projects/`.
//!
//! Their writer reports them in the shared event log (`docs/EVENTS.md`) with a
//! `provider` field. A session becomes external when one of its events names a
//! provider other than `anthropic`; later events of that session (`Stop`,
//! `SessionEnd`) need not repeat it. Claude Code sessions never carry
//! `provider`, so they are never turned into external agents.
//!
//! Everything shown comes from the events alone: name, model, run, tokens and
//! the cost the writer computed from its own price table. Argus never prices an
//! external model itself (its table only knows Claude models), and it never
//! reads the CLI's own session files: those hold prompts and code.

use std::collections::HashMap;

use super::events::Event;
use crate::model::{run_id_in, Agent, AgentState, Millis, Snapshot, Usage};

/// Time limit assumed when the writer does not report `timeoutS`
/// (agent-orchestra's upper bound for one session).
pub const DEFAULT_TIMEOUT_S: i64 = 1800;
/// Reported limits above a day are taken as a day (a corrupt value must not
/// overflow the stall check).
pub const MAX_TIMEOUT_S: i64 = 86_400;
/// A session silent for its time limit plus this long, without `SessionEnd`,
/// is stalled: the process that wrote it is gone.
pub const GRACE_MS: Millis = 120_000;
/// External sessions whose last event is older than this are dropped.
const HORIZON_MS: Millis = 24 * 3600 * 1000;

/// Whether `provider` names a model provider other than Anthropic.
pub fn is_external(provider: &str) -> bool {
    let p = provider.trim();
    !p.is_empty() && !p.eq_ignore_ascii_case("anthropic")
}

/// What the events say about one external session.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Session {
    pub sid: String,
    pub provider: String,
    pub model: String,
    pub agent_name: String,
    pub agent_type: String,
    pub run: String,
    pub stage: String,
    pub advisory: bool,
    pub project: String,
    pub branch: String,
    pub cwd: String,
    pub started: Millis,
    pub last: Millis,
    /// Tool started and not finished yet.
    pub running: bool,
    /// Last tool used.
    pub tool: String,
    /// Finished its turn (`Stop`).
    pub idle: bool,
    /// `SessionEnd` seen.
    pub ended: bool,
    /// `status` of `SessionEnd` (`ok`, `timeout`, `provider-error`, ...).
    pub end_status: String,
    pub tool_calls: u32,
    pub errors: u32,
    pub usage: Usage,
    /// Prompt tokens as the writer reports them (cached ones included).
    pub tok_in: u64,
    pub cost_usd: Option<f64>,
    pub timeout_s: i64,
}

impl Session {
    fn apply(&mut self, e: &Event) {
        // Identity fields: the latest non-empty value wins, whatever the order.
        let keep = |slot: &mut String, v: &str| {
            if !v.is_empty() {
                *slot = v.to_string();
            }
        };
        keep(&mut self.provider, &e.provider);
        keep(&mut self.model, &e.model);
        keep(&mut self.agent_name, &e.agent_name);
        keep(&mut self.agent_type, &e.agent_type);
        if run_id_in(&e.run).is_some() {
            self.run = e.run.clone();
        }
        keep(&mut self.stage, &e.stage);
        keep(&mut self.project, &e.project);
        keep(&mut self.branch, &e.branch);
        keep(&mut self.cwd, &e.cwd);
        self.advisory |= e.advisory;
        if let Some(t) = e.timeout_s {
            self.timeout_s = t.clamp(1, MAX_TIMEOUT_S);
        }
        // Totals are reported as totals (usually once, on `SessionEnd`).
        // Providers count cached prompt tokens inside the input; Argus keeps
        // them apart like Claude's usage (cache hit share), whichever of the
        // two totals arrives last.
        if let Some(n) = e.tok_in {
            self.tok_in = n;
        }
        if let Some(n) = e.tok_cached {
            self.usage.cache_read = n;
        }
        if e.tok_in.is_some() || e.tok_cached.is_some() {
            self.usage.input = self.tok_in.saturating_sub(self.usage.cache_read);
        }
        if let Some(n) = e.tok_out {
            self.usage.output = n;
        }
        if let Some(c) = e.cost_usd {
            self.cost_usd = Some(c);
        }
        if self.started == 0 || e.ts < self.started {
            self.started = e.ts;
        }
        match e.event.as_str() {
            "PreToolUse" => self.tool_calls += 1,
            "PostToolUseFailure" => self.errors += 1,
            "SessionEnd" => {
                self.end_status = e.status.clone();
                if !e.status.is_empty() && e.status != "ok" {
                    self.errors += 1;
                }
            }
            _ => {}
        }
        if !e.tool.is_empty() {
            self.tool = e.tool.clone();
        }
        // States follow the latest event; late lines only add counts.
        if e.ts < self.last {
            return;
        }
        self.last = e.ts;
        match e.event.as_str() {
            "PreToolUse" => {
                self.running = true;
                self.idle = false;
            }
            "SessionStart" | "PostToolUse" | "PostToolUseFailure" | "UserPromptSubmit" => {
                self.running = false;
                self.idle = false;
            }
            "Stop" => {
                self.running = false;
                self.idle = true;
            }
            "SessionEnd" => {
                self.running = false;
                self.ended = true;
            }
            _ => {}
        }
    }

    /// State at `now`.
    pub fn state(&self, now: Millis) -> AgentState {
        let limit = if self.timeout_s > 0 {
            self.timeout_s
        } else {
            DEFAULT_TIMEOUT_S
        };
        if self.ended {
            AgentState::Done
        } else if now.saturating_sub(self.last)
            > limit.saturating_mul(1000).saturating_add(GRACE_MS)
        {
            AgentState::Stalled
        } else if self.idle {
            AgentState::Idle
        } else {
            AgentState::Working
        }
    }

    /// The agent Argus shows for this session.
    pub fn agent(&self, host: &str, now: Millis) -> Agent {
        let state = self.state(now);
        let name = if self.agent_name.is_empty() {
            let tail: String = self.sid.chars().rev().take(8).collect();
            format!(
                "{}-{}",
                self.provider,
                tail.chars().rev().collect::<String>()
            )
        } else {
            self.agent_name.clone()
        };
        let project = if self.project.is_empty() {
            self.cwd
                .rsplit(['/', '\\'])
                .find(|p| !p.is_empty())
                .unwrap_or("")
                .to_string()
        } else {
            self.project.clone()
        };
        // Why it ended, when it did not end well (a code, not prose).
        let now_text = match state {
            AgentState::Done if !self.end_status.is_empty() && self.end_status != "ok" => {
                self.end_status.clone()
            }
            AgentState::Working if self.running => self.tool.clone(),
            _ => String::new(),
        };
        Agent {
            id: self.sid.clone(),
            name,
            host: host.to_string(),
            project,
            cwd: expand_home(&self.cwd),
            model: self.model.clone(),
            state,
            tool: self.tool.clone(),
            now: now_text,
            usage: self.usage,
            cost_usd: self.cost_usd.unwrap_or(0.0),
            started: self.started,
            last_activity: self.last,
            tool_calls: self.tool_calls,
            errors: self.errors,
            git_branch: self.branch.clone(),
            run: self.run.clone(),
            agent_type: self.agent_type.clone(),
            advisory: self.advisory,
            ..Agent::default()
        }
    }
}

/// `~/x` with the home folder written out, so run folders next to it are found.
fn expand_home(cwd: &str) -> String {
    let Some(rest) = cwd.strip_prefix('~') else {
        return cwd.to_string();
    };
    match std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        Ok(home) if !home.is_empty() => format!("{}{rest}", home.trim_end_matches(['/', '\\'])),
        _ => cwd.to_string(),
    }
}

/// External sessions seen in the event log.
#[derive(Debug, Default)]
pub struct External {
    pub sessions: HashMap<String, Session>,
}

impl External {
    /// Takes one event: it starts an external session when it names a
    /// non-Anthropic provider and updates a session already known as external.
    /// Subagent events (`agentId`) belong to Claude Code sessions.
    pub fn record(&mut self, e: &Event) {
        if !e.agent_id.is_empty() {
            return;
        }
        if !is_external(&e.provider) && !self.sessions.contains_key(&e.sid) {
            return;
        }
        let s = self.sessions.entry(e.sid.clone()).or_default();
        s.sid = e.sid.clone();
        s.apply(e);
    }

    /// Adds the external agents to `snap`. An id the snapshot already has (a
    /// transcript exists) is left alone; sessions silent for a day are dropped.
    pub fn add_to(&self, snap: &mut Snapshot, host: &str, now: Millis) {
        let mut list: Vec<&Session> = self
            .sessions
            .values()
            .filter(|s| now.saturating_sub(s.last) < HORIZON_MS)
            .filter(|s| !snap.agents.iter().any(|a| a.id == s.sid))
            .collect();
        list.sort_by_key(|s| (s.started, s.sid.clone()));
        for s in list {
            snap.agents.push(s.agent(host, now));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::events::{parse, EventLog};

    const FIXTURE: &str = include_str!("../../tests/fixtures/events/external.jsonl");

    fn ms(rfc: &str) -> Millis {
        chrono::DateTime::parse_from_rfc3339(rfc)
            .unwrap()
            .timestamp_millis()
    }

    /// The fixture's lines up to (not including) the first line containing `until`.
    fn log_until(until: Option<&str>) -> EventLog {
        let mut log = EventLog::default();
        for line in FIXTURE.lines() {
            if until.is_some_and(|u| line.contains(u)) {
                break;
            }
            if let Some(e) = parse(line) {
                log.record(&e);
            }
        }
        log
    }

    fn agents(log: &EventLog, now: Millis) -> Vec<Agent> {
        let mut snap = Snapshot::default();
        log.external.add_to(&mut snap, "dev-1", now);
        snap.agents
    }

    /// AK-14: an event-only external session is listed with its identity,
    /// model, run, cost and tokens.
    #[test]
    fn event_only_session_becomes_an_agent() {
        let log = log_until(None);
        let end = ms("2026-11-28T10:02:01.000Z");
        let list = agents(&log, end + 1000);
        assert_eq!(list.len(), 1, "only the external session: {list:?}");
        let a = &list[0];
        assert_eq!(a.id, "ext-0001");
        assert_eq!(a.name, "qa-ikinci-goz-openai");
        assert_eq!(a.model, "gpt-x-codex");
        assert_eq!(a.agent_type, "orchestra-qa-reviewer");
        assert_eq!(a.run, "R-20261128-1205-coklu-saglayici");
        assert_eq!(a.project, "argus");
        assert_eq!(a.git_branch, "feat/external-agents");
        assert_eq!(a.host, "dev-1");
        assert!(a.advisory);
        assert!((a.cost_usd - 0.42).abs() < 1e-9);
        assert_eq!(a.usage.input, 10_000);
        assert_eq!(a.usage.cache_read, 2_000);
        assert_eq!(a.usage.output, 3_000);
        assert_eq!(a.tokens(), 13_000);
        assert_eq!(a.tool_calls, 2);
        assert_eq!(a.errors, 0);
        assert_eq!(a.started, ms("2026-11-28T10:00:00.000Z"));
        assert_eq!(a.last_activity, end);
        assert!(a.transcript.is_empty());
        assert!(!a.cwd.starts_with('~'), "home expanded: {}", a.cwd);
    }

    /// The writer's cost is shown as is; Argus's Claude price table never
    /// estimates or overrides it, even for a model name it would price.
    #[test]
    fn writer_cost_is_never_repriced() {
        let mut log = EventLog::default();
        for l in [
            r#"{"ts":1000,"event":"SessionStart","sid":"x1","provider":"google","model":"claude-opus-5-5"}"#,
            r#"{"ts":2000,"event":"SessionEnd","sid":"x1","status":"ok","tokIn":1000000,"tokOut":1000000}"#,
            r#"{"ts":1000,"event":"SessionStart","sid":"x2","provider":"openai","model":"claude-opus-5-5"}"#,
            r#"{"ts":2000,"event":"SessionEnd","sid":"x2","status":"ok","tokIn":1000000,"costUsd":0.01}"#,
        ] {
            log.record(&parse(l).unwrap());
        }
        let list = agents(&log, 3000);
        let cost = |id: &str| list.iter().find(|a| a.id == id).unwrap().cost_usd;
        assert_eq!(cost("x1"), 0.0, "no costUsd: no estimate");
        assert!((cost("x2") - 0.01).abs() < 1e-12);
    }

    /// AK-15: Working while a tool runs and between tools, Idle after `Stop`,
    /// Done after `SessionEnd`, Stalled when silent past the limit.
    #[test]
    fn states_follow_the_lifecycle() {
        let state = |until: Option<&str>, now: &str| agents(&log_until(until), ms(now))[0].state;
        // Tool running (after the first PreToolUse).
        let a = agents(
            &log_until(Some("\"durMs\":812")),
            ms("2026-11-28T10:00:05.500Z"),
        );
        assert_eq!(a[0].state, AgentState::Working);
        assert_eq!(a[0].tool, "shell");
        assert_eq!(a[0].now, "shell");
        assert_eq!(
            state(Some("read_file"), "2026-11-28T10:00:06.500Z"),
            AgentState::Working
        );
        assert_eq!(
            state(Some("\"event\":\"SessionEnd\""), "2026-11-28T10:02:00.500Z"),
            AgentState::Idle
        );
        assert_eq!(state(None, "2026-11-28T10:02:02.000Z"), AgentState::Done);
        // Done stays done, however long ago.
        assert_eq!(state(None, "2026-11-28T18:00:00.000Z"), AgentState::Done);
        // No SessionEnd: stalled after timeoutS (600 s) + 120 s of silence.
        let idle_until = Some("\"event\":\"SessionEnd\"");
        assert_eq!(
            state(idle_until, "2026-11-28T10:13:59.000Z"),
            AgentState::Idle
        );
        assert_eq!(
            state(idle_until, "2026-11-28T10:14:01.000Z"),
            AgentState::Stalled
        );
        // A running tool stalls too (the writer died mid-tool).
        assert_eq!(
            state(Some("\"durMs\":812"), "2026-11-28T10:12:06.000Z"),
            AgentState::Stalled
        );
    }

    #[test]
    fn default_limit_and_failed_end() {
        let mut log = EventLog::default();
        log.record(
            &parse(r#"{"ts":0,"event":"SessionStart","sid":"g1","provider":"google"}"#).unwrap(),
        );
        let limit = (DEFAULT_TIMEOUT_S * 1000 + GRACE_MS) as Millis;
        assert_eq!(
            agents(&log, limit).first().unwrap().state,
            AgentState::Working
        );
        assert_eq!(
            agents(&log, limit + 1).first().unwrap().state,
            AgentState::Stalled
        );
        // Unnamed sessions get a provider-based name.
        assert_eq!(agents(&log, 1)[0].name, "google-g1");
        log.record(
            &parse(r#"{"ts":10,"event":"SessionEnd","sid":"g1","status":"timeout","exit":124}"#)
                .unwrap(),
        );
        let a = &agents(&log, 20)[0];
        assert_eq!(a.state, AgentState::Done);
        assert_eq!(a.errors, 1);
        assert_eq!(a.now, "timeout");
        // Sessions silent for a day leave the list.
        assert!(agents(&log, 10 + HORIZON_MS).is_empty());
    }

    /// AK-16: a Claude Code session (no `provider`, or `anthropic`) never
    /// becomes an external agent, and a transcript agent is never duplicated.
    #[test]
    fn claude_sessions_stay_claude() {
        let log = log_until(None);
        assert!(!log.external.sessions.contains_key("claude-0001"));
        assert!(log.sessions.contains_key("claude-0001"));
        let mut log = EventLog::default();
        for l in [
            r#"{"ts":1,"event":"SessionStart","sid":"c1"}"#,
            r#"{"ts":2,"event":"PreToolUse","sid":"c1","tool":"Bash"}"#,
            r#"{"ts":3,"event":"SessionEnd","sid":"c1","status":"ok","tokIn":5}"#,
            r#"{"ts":1,"event":"SessionStart","sid":"c2","provider":"anthropic"}"#,
            r#"{"ts":1,"event":"PreToolUse","sid":"c3","agentId":"a1","provider":"openai"}"#,
        ] {
            log.record(&parse(l).unwrap());
        }
        assert!(log.external.sessions.is_empty());
        assert!(agents(&log, 10).is_empty());
        // An id the snapshot already has keeps its transcript agent.
        let log = log_until(None);
        let mut snap = Snapshot::default();
        snap.agents.push(Agent {
            id: "ext-0001".into(),
            name: "from-transcript".into(),
            ..Agent::default()
        });
        log.external
            .add_to(&mut snap, "dev-1", ms("2026-11-28T10:03:00Z"));
        assert_eq!(snap.agents.len(), 1);
        assert_eq!(snap.agents[0].name, "from-transcript");
    }

    /// AK-18: a `ProviderDenied` line has no `sid`: it is not an event, and
    /// reading a log full of odd lines never panics.
    #[test]
    fn denied_and_broken_lines_are_ignored() {
        let denied = FIXTURE
            .lines()
            .find(|l| l.contains("ProviderDenied"))
            .unwrap();
        assert!(parse(denied).is_none());
        let dir = std::env::temp_dir().join(format!("argus-external-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("events-2026-11-28.jsonl"), FIXTURE).unwrap();
        let mut log = EventLog::new(vec![dir.clone()]);
        log.poll();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(log.external.sessions.len(), 1);
        let s = &log.external.sessions["ext-0001"];
        assert!(s.ended);
        assert_eq!(s.tool_calls, 2);
        assert!(!log.sessions.keys().any(|k| k.is_empty()));
    }

    /// QA Q-1: a huge `timeoutS` is capped at a day and never overflows the
    /// stall check; a far-off clock does not either.
    #[test]
    fn huge_timeout_is_capped() {
        let mut log = EventLog::default();
        log.record(&parse(r#"{"ts":0,"event":"SessionStart","sid":"t1","provider":"openai","timeoutS":9223372036854775807}"#).unwrap());
        let s = &log.external.sessions["t1"];
        assert_eq!(s.timeout_s, MAX_TIMEOUT_S);
        let limit = MAX_TIMEOUT_S * 1000 + GRACE_MS;
        assert_eq!(s.state(limit), AgentState::Working);
        assert_eq!(s.state(limit + 1), AgentState::Stalled);
        assert_eq!(s.state(Millis::MAX), AgentState::Stalled);
        assert_eq!(s.state(Millis::MIN), AgentState::Working);
    }

    /// QA Q-2: `tokCached` arriving after `tokIn` still moves the cached
    /// share out of the input, in either order.
    #[test]
    fn cached_total_alone_recomputes_input() {
        let mut log = EventLog::default();
        for l in [
            r#"{"ts":1,"event":"SessionStart","sid":"c1","provider":"google"}"#,
            r#"{"ts":2,"event":"Stop","sid":"c1","tokIn":1000}"#,
            r#"{"ts":3,"event":"SessionEnd","sid":"c1","status":"ok","tokCached":400}"#,
        ] {
            log.record(&parse(l).unwrap());
        }
        let u = log.external.sessions["c1"].usage;
        assert_eq!((u.input, u.cache_read), (600, 400));
        log.record(&parse(r#"{"ts":4,"event":"SessionEnd","sid":"c1","tokIn":1500}"#).unwrap());
        let u = log.external.sessions["c1"].usage;
        assert_eq!((u.input, u.cache_read), (1100, 400));
    }

    #[test]
    fn provider_names() {
        assert!(is_external("openai"));
        assert!(is_external("google"));
        assert!(is_external("local"));
        assert!(!is_external(""));
        assert!(!is_external(" "));
        assert!(!is_external("Anthropic"));
    }
}
