//! Lifecycle events: an open, append-only JSONL format that tells Argus exactly
//! what an agent is doing, instead of guessing it from transcripts.
//!
//! Claude Code only writes a transcript line when a step finishes, so during a
//! long `Bash` command or while it waits for the user the transcript is silent.
//! `argus hook --install` registers `argus hook --event` for Claude Code's
//! lifecycle hooks, which appends one line per event to
//! `<claude dir>/argus/events/events-YYYY-MM-DD.jsonl`. Any other tool can write
//! the same format (see `docs/EVENTS.md`) to a directory listed in
//! `ARGUS_EVENTS`.
//!
//! One line:
//! `{"v":1,"ts":"2026-11-14T10:43:25.767Z","event":"PreToolUse","sid":"<session>",
//!   "agentId":"<subagent>","tool":"Bash","status":"..."}`
//! Parsing is lenient: `ts` may be RFC 3339 or epoch milliseconds, `sid` may be
//! `session_id`, `agentId` may be `agent_id`, `tool` may be `tool_name`.

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::{json, Value};

use crate::model::{now_millis, AgentState, Millis, MsgKind, Snapshot};

/// Event files untouched for longer than this are ignored.
const HORIZON: Duration = Duration::from_secs(24 * 3600);
/// Event files older than this are deleted by `argus hook --event`.
const KEEP_DAYS: u64 = 3;
/// A tool reported as started but never finished is trusted for this long.
const MAX_TOOL_MS: Millis = 6 * 3600 * 1000;

pub fn dir(root: &Path) -> PathBuf {
    root.join("argus").join("events")
}

/// Directories read for events: Argus's own, the ones in `ARGUS_EVENTS`
/// (a path list), and known tools that write the same format.
pub fn dirs(root: &Path) -> Vec<PathBuf> {
    let mut out = vec![dir(root)];
    if let Some(list) = std::env::var_os("ARGUS_EVENTS") {
        out.extend(std::env::split_paths(&list).filter(|p| !p.as_os_str().is_empty()));
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        // agent-orchestra logs Claude Code hook events in this format.
        out.push(PathBuf::from(home).join(".agent-orchestra").join("events"));
    }
    out.dedup();
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub ts: Millis,
    pub event: String,
    pub sid: String,
    pub agent_id: String,
    pub tool: String,
    pub status: String,
    /// Permission mode, when the writer reports it.
    pub mode: String,
    /// On a spawn event: the id of the subagent it started.
    pub spawned: String,
    /// Display name of the agent (or of the spawned subagent).
    pub agent_name: String,
    pub team: String,
    /// On a spawn event: the task given to the subagent.
    pub desc: String,
    /// The current task of the agent that wrote the event (any event may set it).
    pub task: String,
    /// Orchestrator run the spawned agent works for.
    pub run: String,
    /// On a spawn event: the type the subagent was started as.
    pub agent_type: String,
    /// Model provider of a session that does not run in Claude Code
    /// (`openai`, `google`, ...). Empty for Claude Code sessions.
    pub provider: String,
    /// Model id the session runs on, when the writer reports it.
    pub model: String,
    /// Orchestrator stage the session works in (e.g. `ikinci-goz-qa-openai`).
    pub stage: String,
    /// The session only advises (a second opinion); it never decides a stage.
    pub advisory: bool,
    /// Project (folder) name, git branch and working folder of the session.
    pub project: String,
    pub branch: String,
    pub cwd: String,
    /// Process exit code reported on `SessionEnd`.
    pub exit: Option<i64>,
    /// Token totals reported by the writer (usually on `SessionEnd`).
    pub tok_in: Option<u64>,
    pub tok_out: Option<u64>,
    pub tok_cached: Option<u64>,
    pub tok_reasoning: Option<u64>,
    /// Cost in USD computed by the writer from its own price table.
    pub cost_usd: Option<f64>,
    /// Time limit of the session in seconds, when the writer reports it.
    pub timeout_s: Option<i64>,
}

/// Permission modes in which Claude Code never shows a permission prompt.
pub fn mode_never_asks(mode: &str) -> bool {
    matches!(mode, "bypassPermissions" | "auto" | "dontAsk" | "yolo")
}

fn text(v: &Value, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|k| v.get(*k).and_then(Value::as_str))
        .unwrap_or("")
        .to_string()
}

/// Parses one line; `None` when it is not an event.
pub fn parse(line: &str) -> Option<Event> {
    let v: Value = serde_json::from_str(line).ok()?;
    let ts = match v.get("ts") {
        Some(Value::Number(n)) => n.as_i64()?,
        Some(Value::String(s)) => chrono::DateTime::parse_from_rfc3339(s)
            .ok()?
            .timestamp_millis(),
        _ => return None,
    };
    let event = text(&v, &["event", "hook_event_name"]);
    let sid = text(&v, &["sid", "session_id"]);
    if event.is_empty() || sid.is_empty() {
        return None;
    }
    Some(Event {
        ts,
        event,
        sid,
        agent_id: text(&v, &["agentId", "agent_id"]),
        tool: text(&v, &["tool", "tool_name"]),
        status: text(&v, &["status", "notification_type"]),
        mode: text(&v, &["mode", "permission_mode", "permissionMode"]),
        spawned: text(&v, &["spawnedAgentId", "spawned_agent_id"]),
        agent_name: text(&v, &["agentName", "agent_name"]),
        team: text(&v, &["team", "teamName"]),
        desc: text(&v, &["desc", "description"]),
        task: text(&v, &["task"]),
        run: text(&v, &["run", "runId", "run_id"]),
        agent_type: text(&v, &["subagentType", "subagent_type", "agentType"]),
        provider: text(&v, &["provider"]),
        model: text(&v, &["model"]),
        stage: text(&v, &["stage"]),
        advisory: v.get("advisory").and_then(Value::as_bool).unwrap_or(false),
        project: text(&v, &["project"]),
        branch: text(&v, &["branch", "gitBranch"]),
        cwd: text(&v, &["cwd"]),
        exit: v.get("exit").and_then(Value::as_i64),
        tok_in: count(&v, "tokIn"),
        tok_out: count(&v, "tokOut"),
        tok_cached: count(&v, "tokCached"),
        tok_reasoning: count(&v, "tokReasoning"),
        cost_usd: v
            .get("costUsd")
            .and_then(Value::as_f64)
            .filter(|c| c.is_finite() && *c >= 0.0),
        timeout_s: v.get("timeoutS").and_then(Value::as_i64).filter(|t| *t > 0),
    })
}

/// A non-negative whole number field; anything else counts as missing.
fn count(v: &Value, key: &str) -> Option<u64> {
    v.get(key).and_then(Value::as_u64)
}

/// What the events say about one session.
#[derive(Debug, Clone, Default)]
pub struct Live {
    pub last: Millis,
    /// Tool started (PreToolUse) and not finished yet.
    pub running: Option<(String, Millis)>,
    /// Waiting for a permission answer.
    pub asking: bool,
    /// Finished its turn or waits for a prompt.
    pub idle: bool,
    pub ended: bool,
    /// Subagent id -> time of its last `SubagentStop`. A subagent can be
    /// resumed (a message continues it), so later activity revives it.
    pub finished_subagents: HashMap<String, Millis>,
    pub mode: String,
}

impl Live {
    fn apply(&mut self, e: &Event) {
        if !e.mode.is_empty() {
            self.mode = e.mode.clone();
        }
        if e.ts < self.last {
            return;
        }
        self.last = e.ts;
        match e.event.as_str() {
            "PreToolUse" => {
                self.running = Some((e.tool.clone(), e.ts));
                self.asking = false;
                self.idle = false;
            }
            "PostToolUse" | "PostToolUseFailure" | "UserPromptSubmit" | "SessionStart" => {
                self.running = None;
                self.asking = false;
                self.idle = false;
                self.ended = false;
            }
            "PermissionRequest" => self.asking = true,
            "Notification" if e.status.contains("permission") => self.asking = true,
            "Notification" if e.status.contains("idle") => {
                self.idle = true;
                self.running = None;
            }
            "Stop" | "SubagentStop" => {
                self.idle = true;
                self.running = None;
                self.asking = false;
            }
            "SessionEnd" => {
                self.ended = true;
                self.running = None;
                self.asking = false;
            }
            _ => {}
        }
    }
}

/// Incremental reader over all event directories.
#[derive(Default)]
pub struct EventLog {
    dirs: Vec<PathBuf>,
    offsets: HashMap<PathBuf, (u64, Vec<u8>)>,
    pub sessions: HashMap<String, Live>,
    /// Agent id -> (name, team, task) reported by events.
    pub identities: HashMap<String, (String, String, String)>,
    /// Spawned agent id -> id of the agent whose spawn event started it.
    pub spawners: HashMap<String, String>,
    /// Spawned agent id -> (run, agent type) from its spawn event.
    pub runs: HashMap<String, (String, String)>,
    /// Sessions of other providers, known only from events.
    pub external: super::external::External,
}

impl EventLog {
    pub fn new(dirs: Vec<PathBuf>) -> Self {
        Self {
            dirs,
            ..Self::default()
        }
    }

    /// Session events go to the session; events carrying `agentId` come from a
    /// subagent of that session and go to `<sid>/<agentId>`, the subagent's id.
    pub fn record(&mut self, e: &Event) {
        if e.spawned.is_empty() {
            self.external.record(e);
        }
        // Names and teams: a spawn event describes the subagent it started,
        // any other event the agent that wrote it.
        let who = if !e.spawned.is_empty() {
            Some(format!("{}/{}", e.sid, e.spawned))
        } else if !e.team.is_empty() || !e.task.is_empty() {
            Some(if e.agent_id.is_empty() {
                e.sid.clone()
            } else {
                format!("{}/{}", e.sid, e.agent_id)
            })
        } else {
            None
        };
        if let Some(id) = who {
            let slot = self.identities.entry(id).or_default();
            if !e.agent_name.is_empty() {
                slot.0 = e.agent_name.clone();
            }
            if !e.team.is_empty() {
                slot.1 = e.team.clone();
            }
            // Writers that drop the run id may leave its separator ("· task").
            let clean = |t: &str| t.trim().trim_start_matches(['·', ' ']).to_string();
            if !e.spawned.is_empty() && !clean(&e.desc).is_empty() {
                slot.2 = clean(&e.desc);
            }
            if !clean(&e.task).is_empty() {
                slot.2 = clean(&e.task);
            }
        }
        if !e.spawned.is_empty() {
            let by = if e.agent_id.is_empty() {
                e.sid.clone()
            } else {
                format!("{}/{}", e.sid, e.agent_id)
            };
            self.spawners.insert(format!("{}/{}", e.sid, e.spawned), by);
            if !e.run.is_empty() || !e.agent_type.is_empty() {
                self.runs.insert(
                    format!("{}/{}", e.sid, e.spawned),
                    (e.run.clone(), e.agent_type.clone()),
                );
            }
            // The spawn itself is a tool event of the spawning session.
            let parent = Event {
                spawned: String::new(),
                ..e.clone()
            };
            return self.record(&parent);
        }
        if e.agent_id.is_empty() {
            self.sessions.entry(e.sid.clone()).or_default().apply(e);
            return;
        }
        if e.event == "SubagentStop" {
            let parent = self.sessions.entry(e.sid.clone()).or_default();
            parent.finished_subagents.insert(e.agent_id.clone(), e.ts);
        }
        let key = format!("{}/{}", e.sid, e.agent_id);
        self.sessions.entry(key).or_default().apply(e);
    }

    pub fn poll(&mut self) {
        let mut files: Vec<PathBuf> = self
            .dirs
            .iter()
            .filter_map(|d| std::fs::read_dir(d).ok())
            .flat_map(|r| r.flatten().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "jsonl") && recent(p))
            .collect();
        files.sort();
        for path in files {
            let (offset, partial) = self.offsets.entry(path.clone()).or_default();
            let Ok(mut f) = File::open(&path) else {
                continue;
            };
            let len = f.metadata().map(|m| m.len()).unwrap_or(0);
            if len < *offset {
                *offset = 0;
                partial.clear();
            }
            if len == *offset || f.seek(SeekFrom::Start(*offset)).is_err() {
                continue;
            }
            let mut buf = Vec::new();
            if f.read_to_end(&mut buf).is_err() {
                continue;
            }
            *offset += buf.len() as u64;
            partial.extend_from_slice(&buf);
            let Some(end) = partial.iter().rposition(|b| *b == b'\n') else {
                continue;
            };
            let complete: Vec<u8> = partial.drain(..=end).collect();
            for line in String::from_utf8_lossy(&complete).lines() {
                if let Some(e) = parse(line) {
                    self.record(&e);
                }
            }
        }
    }

    /// Corrects agent states in `snap` with what the events say.
    pub fn apply(&self, snap: &mut Snapshot, now: Millis) {
        let mut approved = HashSet::new();
        // A subagent started by another subagent (a team lead) hangs under it.
        let known: HashSet<String> = snap.agents.iter().map(|a| a.id.clone()).collect();
        for a in &mut snap.agents {
            if let Some(p) = self.spawners.get(&a.id) {
                if *p != a.id && known.contains(p) && a.parent.is_some() {
                    a.parent = Some(p.clone());
                }
            }
        }
        for a in &mut snap.agents {
            if let Some((name, team, task)) = self.identities.get(&a.id) {
                if !name.is_empty() {
                    a.name = name.clone();
                }
                if !team.is_empty() {
                    a.team = Some(team.clone());
                }
                // An explicit task from events beats a guess; a bare run id or
                // a bare agent name ("desc":"analist-hekim-verisi") does not.
                let bare_name = crate::model::name_in_description(task) == Some(task.trim());
                if bare_name && a.name.starts_with("agent-") {
                    a.name = task.trim().to_string();
                }
                if !task.is_empty()
                    && !bare_name
                    && (a.task.is_empty() || !crate::model::task_text(task).is_empty())
                {
                    a.task = task.clone();
                }
            }
            if let Some((run, kind)) = self.runs.get(&a.id) {
                if a.run.is_empty() && crate::model::run_id_in(run).is_some() {
                    a.run = run.clone();
                }
                if a.agent_type.is_empty() {
                    a.agent_type = kind.clone();
                }
            }
            let (root, sub) = match a.id.split_once('/') {
                Some((r, s)) => (r, Some(s)),
                None => (a.id.as_str(), None),
            };
            if let Some(sub) = sub {
                let stopped = self
                    .sessions
                    .get(root)
                    .and_then(|l| l.finished_subagents.get(sub))
                    .copied();
                let later = self.sessions.get(a.id.as_str()).map_or(0, |l| l.last);
                if let Some(at) = stopped {
                    // A turn ends while it waits on background work or on the
                    // agents it started: that stop is not the end of the job.
                    let waiting = a.state == AgentState::Waiting;
                    if !waiting && at + 1000 >= a.last_activity && at >= later {
                        a.state = AgentState::Done;
                        continue;
                    }
                }
            }
            // A session (or the parent of a subagent) that never asks for
            // permission is not waiting for an approval.
            let quiet = [a.id.as_str(), root]
                .iter()
                .filter_map(|k| self.sessions.get(*k))
                .any(|l| mode_never_asks(&l.mode) && !l.asking);
            // (Waiting on its own background job is not an approval.)
            if quiet && a.state == AgentState::Waiting && !a.waits_on_own_work() {
                a.state = AgentState::Working;
                approved.insert(a.id.clone());
            }
            let Some(live) = self.sessions.get(a.id.as_str()) else {
                continue;
            };
            if live.last + 1000 < a.last_activity {
                continue; // The transcript is newer than the last event.
            }
            if live.ended {
                a.state = AgentState::Done;
            } else if live.asking {
                a.state = AgentState::Waiting;
            } else if let Some((tool, since)) = &live.running {
                if now - since < MAX_TOOL_MS {
                    a.state = AgentState::Working;
                    if !tool.is_empty() {
                        a.tool = tool.clone();
                    }
                    a.last_activity = a.last_activity.max(live.last);
                    approved.insert(a.id.clone());
                }
            } else if live.idle && a.state == AgentState::Waiting && a.waits_on_own_work() {
                // Its turn ended, but it still waits on its own background work.
                approved.insert(a.id.clone());
            } else if live.idle && (a.state != AgentState::Done || now - live.last < 30 * 60_000) {
                a.state = AgentState::Idle;
                approved.insert(a.id.clone());
            }
        }
        // A running or idle agent is not waiting for an approval.
        snap.messages.retain(|m| {
            !(m.kind == MsgKind::Perm && m.request.is_none() && approved.contains(&m.from))
        });
    }
}

fn recent(p: &Path) -> bool {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|age| age < HORIZON)
}

/// `argus hook --event`: turns a Claude Code hook payload into one event line.
pub fn line_from_hook(payload: &Value, ts: Millis) -> Option<String> {
    let s = |k: &str| payload.get(k).and_then(Value::as_str).unwrap_or("");
    let event = s("hook_event_name");
    let sid = s("session_id");
    if event.is_empty() || sid.is_empty() {
        return None;
    }
    let ts = chrono::DateTime::from_timestamp_millis(ts)?
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let mut v = json!({ "v": 1, "ts": ts, "event": event, "sid": sid });
    for (from, to) in [
        ("agent_id", "agentId"),
        ("tool_name", "tool"),
        ("notification_type", "status"),
        ("permission_mode", "mode"),
        ("cwd", "cwd"),
    ] {
        if !s(from).is_empty() {
            v[to] = json!(s(from));
        }
    }
    Some(v.to_string())
}

/// Appends a hook payload to today's event file. Never fails loudly: a hook
/// must not disturb Claude Code.
pub fn record(root: &Path, input: &str) {
    let Ok(payload) = serde_json::from_str::<Value>(input) else {
        return;
    };
    let now = now_millis();
    let Some(line) = line_from_hook(&payload, now) else {
        return;
    };
    let dir = dir(root);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let day = chrono::Utc::now().format("%Y-%m-%d");
    let path = dir.join(format!("events-{day}.jsonl"));
    let fresh = !path.exists();
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{line}");
    }
    if fresh {
        prune(&dir);
    }
}

fn prune(dir: &Path) {
    let keep = Duration::from_secs(KEEP_DAYS * 24 * 3600);
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age > keep);
        if old && e.path().extension().is_some_and(|x| x == "jsonl") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Claude Code hook events recorded by `argus hook --event`.
pub const HOOK_EVENTS: &[&str] = &[
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PermissionRequest",
    "Notification",
    "Stop",
    "SubagentStop",
    "SessionEnd",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Agent, Message};

    #[test]
    fn parses_own_and_compatible_lines() {
        let e = parse(r#"{"v":1,"ts":"2026-11-14T10:43:25.767Z","event":"PostToolUse","sid":"s1","tool":"Bash","durMs":20}"#).unwrap();
        assert_eq!(
            (e.event.as_str(), e.sid.as_str(), e.tool.as_str()),
            ("PostToolUse", "s1", "Bash")
        );
        assert!(e.ts > 1_700_000_000_000);
        let e = parse(r#"{"ts":5,"hook_event_name":"Stop","session_id":"s2"}"#).unwrap();
        assert_eq!((e.ts, e.event.as_str()), (5, "Stop"));
        assert!(parse(r#"{"ts":5,"event":"Stop"}"#).is_none());
        assert!(parse("not json").is_none());
    }

    #[test]
    fn spawn_events_name_subagents() {
        let mut log = EventLog::default();
        log.record(&parse(r#"{"ts":5,"event":"PostToolUse","sid":"s","tool":"Agent","spawnedAgentId":"a1","agentName":"qa-provizyon-x"}"#).unwrap());
        log.record(
            &parse(r#"{"ts":6,"event":"PostToolUse","sid":"s","agentId":"a2","team":"kurum-agi"}"#)
                .unwrap(),
        );
        assert_eq!(log.identities["s/a1"].0, "qa-provizyon-x");
        // agent-orchestra's log, Nov 14: the run id moved to "run", its separator stayed.
        log.record(&parse(r#"{"v":1,"ts":"2026-11-14T16:54:52.915Z","event":"PostToolUse","sid":"s","tool":"Agent","run":"R-20261114-1515-kabuk-tasarim-kurulum-si","agentName":"qa-kabuk-tasarim-kurulum-sihirbazi","desc":"· Kurulum sihirbazı ve Baş Yönetici panosu bağımsız QA","spawnedAgentId":"ae4b9c"}"#).unwrap());
        assert_eq!(
            log.identities["s/ae4b9c"].2,
            "Kurulum sihirbazı ve Baş Yönetici panosu bağımsız QA"
        );
        assert_eq!(log.identities["s/a2"].1, "kurum-agi");
        assert!(log.sessions.contains_key("s"));
    }

    #[test]
    fn hook_payload_round_trips() {
        let p = json!({"hook_event_name":"Notification","session_id":"s","notification_type":"idle_prompt","cwd":"/w"});
        let e = parse(&line_from_hook(&p, 1_794_652_662_022).unwrap()).unwrap();
        assert_eq!(e.status, "idle_prompt");
        assert_eq!(e.ts, 1_794_652_662_022);
    }

    fn snap_with(state: AgentState, last: Millis) -> Snapshot {
        let mut s = Snapshot::default();
        for id in ["s", "s/sub"] {
            s.agents.push(Agent {
                id: id.into(),
                state,
                last_activity: last,
                ..Agent::default()
            });
        }
        s.messages.push(Message {
            from: "s".into(),
            to: crate::model::YOU.into(),
            kind: MsgKind::Perm,
            ..Message::default()
        });
        s
    }

    #[test]
    fn events_correct_guessed_states() {
        let mut log = EventLog::default();
        let ev = |ts, event: &str, extra: &str| {
            parse(&format!(
                r#"{{"ts":{ts},"event":"{event}","sid":"s"{extra}}}"#
            ))
            .unwrap()
        };
        log.record(&ev(1000, "PreToolUse", r#","tool":"Bash""#));
        // A subagent running a long command is working, not waiting.
        log.record(&ev(1000, "PreToolUse", r#","tool":"Bash","agentId":"sub""#));
        // A long Bash command looked like a pending approval; it is running.
        let mut snap = snap_with(AgentState::Waiting, 900);
        log.apply(&mut snap, 400_000);
        assert_eq!(snap.agents[0].state, AgentState::Working);
        assert_eq!(snap.agents[1].state, AgentState::Working);
        assert!(snap.messages.is_empty());
        log.record(&ev(2000, "Notification", r#","status":"idle_prompt""#));
        log.record(&ev(2100, "SubagentStop", r#","agentId":"sub""#));
        let mut snap = snap_with(AgentState::Working, 1900);
        log.apply(&mut snap, 3000);
        assert_eq!(snap.agents[0].state, AgentState::Idle);
        assert_eq!(snap.agents[1].state, AgentState::Done);
        // A turn that ends while its own background job or started agents
        // still run (live: coordinator polling CI, lead waiting for its tester)
        // stays waiting.
        let mut snap = snap_with(AgentState::Waiting, 1900);
        snap.agents[0].now = "[bg 2m] until az pipelines runs show".into();
        snap.agents[1].now = "[wait 16m] testci-kabuk-tasarim-gezinme".into();
        log.apply(&mut snap, 3000);
        assert_eq!(snap.agents[0].state, AgentState::Waiting);
        assert_eq!(snap.agents[1].state, AgentState::Waiting);
        // Sessions in auto mode never wait for approvals.
        let mut log = EventLog::default();
        log.record(&parse(r#"{"ts":5,"event":"PostToolUse","sid":"s","mode":"auto"}"#).unwrap());
        let mut snap = snap_with(AgentState::Waiting, 900);
        log.apply(&mut snap, 1000);
        assert_eq!(snap.agents[1].state, AgentState::Working);
        assert!(snap.messages.is_empty());
    }
}
