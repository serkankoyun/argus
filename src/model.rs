//! Core data model shared by every view. A data source (the live collector or
//! the demo simulation) produces a [`Snapshot`]; views only read it.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

/// Milliseconds since the Unix epoch.
pub type Millis = i64;

pub fn now_millis() -> Millis {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as Millis)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AgentState {
    Working,
    Waiting,
    Done,
    #[default]
    Idle,
    Stalled,
}

impl AgentState {
    /// Fluent message id.
    pub fn key(self) -> &'static str {
        match self {
            AgentState::Working => "state-working",
            AgentState::Waiting => "state-waiting",
            AgentState::Done => "state-done",
            AgentState::Idle => "state-idle",
            AgentState::Stalled => "state-stalled",
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            AgentState::Working => "●",
            AgentState::Waiting => "◐",
            AgentState::Done => "✓",
            AgentState::Idle => "○",
            AgentState::Stalled => "✗",
        }
    }
}

/// Token usage, as reported by the API for each assistant turn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl Usage {
    pub fn add(&mut self, other: &Usage) {
        self.input += other.input;
        self.output += other.output;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
    }

    /// Tokens that count towards throughput (everything except cache reads).
    pub fn billed(&self) -> u64 {
        self.input + self.output + self.cache_write
    }

    /// Share of prompt tokens served from cache, 0–100.
    pub fn cache_hit_pct(&self) -> u8 {
        let prompt = self.input + self.cache_read + self.cache_write;
        (self.cache_read * 100).checked_div(prompt).unwrap_or(0) as u8
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub ts: Millis,
    pub agent: String,
    pub tool: String,
    /// Short human-readable target, e.g. a file path or command.
    pub target: String,
    pub duration_ms: Option<i64>,
    pub ok: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Agent {
    /// Unique id: the session id, or `session/agent-id` for subagents.
    pub id: String,
    pub name: String,
    pub host: String,
    pub project: String,
    /// Working directory of the session.
    #[serde(default)]
    pub cwd: String,
    pub model: String,
    /// Id of the parent agent, if this is a subagent / teammate.
    pub parent: Option<String>,
    pub team: Option<String>,
    pub state: AgentState,
    /// Tool currently running (or last used).
    pub tool: String,
    /// What the agent is doing right now, in plain words (not translated).
    pub now: String,
    pub usage: Usage,
    pub context_tokens: u64,
    pub context_window: u64,
    pub cost_usd: f64,
    pub started: Millis,
    pub last_activity: Millis,
    pub tool_calls: u32,
    pub errors: u32,
    pub git_branch: String,
    /// Files touched with (added, removed) line counts when known.
    pub files: Vec<(String, i64, i64)>,
    /// Last few lines of the transcript: (timestamp, role, text).
    pub transcript: Vec<(Millis, String, String)>,
    /// The task it was given (the spawn description), when known.
    #[serde(default)]
    pub task: String,
    /// Readable role ("Developer"), when team rules know it.
    #[serde(default)]
    pub role: String,
    /// Display name of its team, when known.
    #[serde(default)]
    pub team_label: String,
    /// Starts and steers other agents.
    #[serde(default)]
    pub coordinator: bool,
    /// Orchestrator run it works for (`R-20261114-1720-...`), from its
    /// spawn description or events.
    #[serde(default)]
    pub run: String,
    /// Agent type it was started as (`subagent_type`, e.g. `orchestra-developer`).
    #[serde(default)]
    pub agent_type: String,
}

impl Agent {
    pub fn context_pct(&self) -> u8 {
        (self.context_tokens * 100)
            .checked_div(self.context_window)
            .unwrap_or(0)
            .min(100) as u8
    }

    pub fn elapsed_secs(&self, now: Millis) -> u64 {
        ((now - self.started).max(0) / 1000) as u64
    }

    pub fn tokens(&self) -> u64 {
        self.usage.billed()
    }

    /// Its turn ended but it waits on work it started: a background command
    /// (`[bg ...]`) or agents it launched (`[wait ...]`). Not an approval, and a
    /// turn-end event does not make it idle.
    pub fn waits_on_own_work(&self) -> bool {
        self.now.starts_with("[bg ") || self.now.starts_with("[wait ")
    }

    /// A Gemini consult is in flight. Only a running call carries its time
    /// (`[0m12s] ` or `[bg 1m] `); a finished one stays as the last tool used.
    pub fn consulting_gemini(&self) -> bool {
        self.state != AgentState::Done && self.now.starts_with('[') && is_consult_target(&self.now)
    }

    /// The group an agent belongs to: its Agent Teams team, else its project.
    pub fn team_key(&self) -> String {
        match &self.team {
            Some(t) if !t.is_empty() => t.clone(),
            _ => self.project.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MsgKind {
    /// A task handed to another agent.
    Task,
    /// A plain message or question.
    #[default]
    Msg,
    /// A result / completion report.
    Result,
    /// A permission request addressed to the human.
    Perm,
    /// A finding or warning (e.g. a security issue).
    Finding,
}

impl MsgKind {
    pub fn key(self) -> &'static str {
        match self {
            MsgKind::Task => "kind-task",
            MsgKind::Msg => "kind-msg",
            MsgKind::Result => "kind-result",
            MsgKind::Perm => "kind-perm",
            MsgKind::Finding => "kind-finding",
        }
    }

    pub fn glyph(self) -> &'static str {
        match self {
            MsgKind::Task => "●",
            MsgKind::Msg => "◆",
            MsgKind::Result => "✓",
            MsgKind::Perm => "▲",
            MsgKind::Finding => "!",
        }
    }
}

/// A task without a leading run id such as `R-20261114-1538-setup-wizard`
/// (orchestrators prefix assignments with them; the detail view keeps it).
/// Empty when the task is nothing but such an id.
pub fn task_text(task: &str) -> &str {
    let t = task.trim().trim_start_matches(['·', ' ']);
    let token_end = t.find([' ', ':']).unwrap_or(t.len());
    let token = &t[..token_end];
    let digits = token.chars().filter(|c| c.is_ascii_digit()).count();
    let looks_like_id = token.len() >= 12 && digits >= 8 && token.contains('-');
    if looks_like_id {
        t[token_end..].trim_start_matches([' ', ':', '-', '·'])
    } else {
        t
    }
}

/// Id used for the human operator in messages.
pub const YOU: &str = "@you";

/// Id of the Gemini node: an agent that runs a Gemini consult (`agy -p ...`)
/// sends it a request. Gemini is not an agent: it has no state, tokens or cost.
pub const GEMINI: &str = "@gemini";

/// Tool target that stands in for a Gemini consult command. The command (and
/// with it the prompt) is never kept: only that it was a consult, and its timing.
pub const GEMINI_CONSULT: &str = "agy · Gemini";

/// A tool target that stands for a Gemini consult: [`GEMINI_CONSULT`], maybe
/// behind a `[1m05s] ` or `[bg 3m] ` marker and followed by a safe summary of
/// what else the command runs (`agy · Gemini (+ rm)`).
pub fn is_consult_target(target: &str) -> bool {
    let t = target
        .strip_prefix('[')
        .and_then(|t| t.split_once("] "))
        .map_or(target, |(_, rest)| rest);
    t.starts_with(GEMINI_CONSULT)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Message {
    pub ts: Millis,
    pub from: String,
    pub to: String,
    pub kind: MsgKind,
    /// Short label shown on arrows and chips.
    pub label: String,
    /// Full text, when available.
    pub text: String,
    /// Set when the message has been answered / completed.
    pub answered_at: Option<Millis>,
    /// For approvals raised by `argus hook`: the request id to answer.
    #[serde(default)]
    pub request: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TaskStatus {
    #[default]
    Pending,
    InProgress,
    Blocked,
    Done,
}

impl TaskStatus {
    pub fn key(self) -> &'static str {
        match self {
            TaskStatus::Pending => "task-pending",
            TaskStatus::InProgress => "task-in-progress",
            TaskStatus::Blocked => "task-blocked",
            TaskStatus::Done => "task-done",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub owner: Option<String>,
    pub status: TaskStatus,
    pub blocked_by: Vec<String>,
    /// Longer description (Agent Teams `description` when it differs from the
    /// title, or a subagent's assignment).
    #[serde(default)]
    pub detail: String,
    /// What the owner does while it is in progress (Agent Teams `activeForm`).
    #[serde(default)]
    pub active_form: String,
    /// Where it comes from: the task file (home shortened to `~`) or `spawn`.
    #[serde(default)]
    pub source: String,
    /// Since when it exists or last changed.
    #[serde(default)]
    pub since: Millis,
    /// Machine whose task list it is (lists and ids repeat across machines).
    #[serde(default)]
    pub host: String,
}

/// Open items of one `tasks/todo.md` file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TodoFile {
    /// Full path of the file.
    pub path: String,
    /// Project folder the `tasks/` folder lives in.
    pub root: String,
    /// Project name (the root folder's name).
    pub project: String,
    pub host: String,
    pub modified: Millis,
    pub items: Vec<TodoItem>,
    /// Open items left out by the caps (and 1 for a truncated file).
    pub omitted: u32,
}

/// An open checkbox (`- [ ]`) in a todo file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItem {
    /// 1-based line number.
    pub line: u32,
    pub title: String,
    /// Indented continuation lines.
    pub detail: String,
    /// The last two headings above it (`H2 › H3`).
    pub section: String,
    /// Title of the box it is nested under, if any.
    pub parent: String,
    /// It sits under a heading that means "waiting on you".
    pub waits_on_you: bool,
    /// What it waits for, from a marker such as `(waiting on: X)`.
    #[serde(default)]
    pub waits_on: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Host {
    pub name: String,
    pub region: String,
    pub connected: bool,
    pub cpu_pct: u8,
    pub mem_pct: u8,
    pub rtt_ms: Option<u32>,
    /// Claude account its Claude Code is signed in with; `None` when not read
    /// (`--no-account`, or an older remote collector).
    #[serde(default)]
    pub account: Option<Account>,
}

/// The Claude account of a host. Built by `source::account`, which masks the
/// email before it gets here: no raw address enters a snapshot, its JSON
/// output or the SSH stream. All fields empty means not signed in (API key).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    /// Organization name, e.g. `Acme`.
    #[serde(default)]
    pub org: String,
    /// Plan label derived from the organization type, e.g. `Team`.
    #[serde(default)]
    pub plan: String,
    /// Masked email, e.g. `d***@example.com`. Never the raw address.
    #[serde(default)]
    pub email: String,
}

impl Account {
    pub fn signed_in(&self) -> bool {
        !(self.org.is_empty() && self.plan.is_empty() && self.email.is_empty())
    }
}

/// Fixed-size history of a metric, one sample per collector tick.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Series {
    pub samples: VecDeque<f64>,
}

impl Series {
    pub const CAP: usize = 120;

    pub fn push(&mut self, v: f64) {
        if self.samples.len() == Self::CAP {
            self.samples.pop_front();
        }
        self.samples.push_back(v);
    }

    pub fn last(&self) -> f64 {
        self.samples.back().copied().unwrap_or(0.0)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Metrics {
    pub tokens_per_sec: Series,
    pub cost_per_hour: Series,
    pub tools_per_min: Series,
    pub msgs_per_min: Series,
    pub errors: Series,
    pub ctx_avg: Series,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub taken_at: Millis,
    pub hosts: Vec<Host>,
    pub agents: Vec<Agent>,
    /// Most recent messages, oldest first.
    pub messages: Vec<Message>,
    /// Most recent tool calls, oldest first.
    pub tools: Vec<ToolCall>,
    pub tasks: Vec<Task>,
    pub metrics: Metrics,
    /// Human-readable note about the data source (e.g. "demo", "~/.claude").
    pub source: String,
    /// Display names of teams: (team code, label).
    #[serde(default)]
    pub team_labels: Vec<(String, String)>,
    /// Problems worth showing to the user: (message id, argument).
    #[serde(default)]
    pub warnings: Vec<(String, String)>,
    /// Orchestrator runs (units of work with stages), newest first.
    #[serde(default)]
    pub runs: Vec<Run>,
    /// A team's usual roles (readable labels), from team rules; `*` applies
    /// to every team without its own list.
    #[serde(default)]
    pub team_roles: Vec<(String, Vec<String>)>,
    /// Open items of `tasks/todo.md` files next to the sessions.
    #[serde(default)]
    pub todos: Vec<TodoFile>,
    /// The orchestrator's intel summary (see `source::intel`); `None` when
    /// it is off or not asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intel: Option<IntelFeed>,
    /// The delivery loop from a `runs/delivery-loop.json`; the built-in loop
    /// when none was found (`docs/DELIVERY.md`).
    #[serde(default)]
    pub delivery_loop: Option<crate::delivery::DeliveryLoop>,
}

/// Severity of an intel finding or alarm. Sources write it in Turkish or
/// English; [`Severity::parse`] is the only place that reads the text.
/// Ordered from most to least severe.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
pub enum Severity {
    Critical,
    High,
    Medium,
    Low,
    /// Missing or not understood: never treated as critical.
    #[default]
    Unknown,
}

impl Severity {
    pub fn parse(s: &str) -> Self {
        let folded: String = s
            .trim()
            .chars()
            .map(|c| match c {
                'İ' | 'I' | 'ı' => 'i',
                'Ü' | 'ü' => 'u',
                'Ş' | 'ş' => 's',
                'Ö' | 'ö' => 'o',
                c => c.to_ascii_lowercase(),
            })
            .collect();
        match folded.as_str() {
            "kritik" | "critical" => Severity::Critical,
            "yuksek" | "high" => Severity::High,
            "orta" | "medium" => Severity::Medium,
            "dusuk" | "low" => Severity::Low,
            _ => Severity::Unknown,
        }
    }

    /// Fluent message id.
    pub fn key(self) -> &'static str {
        match self {
            Severity::Critical => "sev-critical",
            Severity::High => "sev-high",
            Severity::Medium => "sev-medium",
            Severity::Low => "sev-low",
            Severity::Unknown => "sev-unknown",
        }
    }
}

/// The latest intel summary of one machine and how fetching it went.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct IntelFeed {
    /// Machine that ran the summary command.
    pub host: String,
    /// When the last fetch finished.
    pub fetched_at: Millis,
    /// Counts finished fetches; a collector sends the feed once per new value.
    #[serde(default)]
    pub seq: u64,
    /// Code of the last fetch's failure (`timeout`, `too-large`, `bad-json`,
    /// `version`, `exit`, `spawn`, `cmd-invalid`, `not-found`); never a message
    /// or a value from the command.
    #[serde(default)]
    pub error: Option<String>,
    /// The last good summary (kept, then marked stale, when a fetch fails).
    #[serde(default)]
    pub data: Option<Intel>,
}

/// An orchestrator intel summary (`intel summary --json`, version 1), already
/// bounded and cleaned by `source::intel`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Intel {
    pub generated_at: Millis,
    /// Shadow mode: findings are recorded, nobody is alerted.
    pub shadow: bool,
    /// Emergency stop is on.
    pub stopped: bool,
    /// The source cut its own lists.
    pub truncated: bool,
    /// Items Argus left out: invalid ids or beyond its caps.
    pub dropped: u32,
    pub digest: Digest,
    /// Open findings, most severe first, then most recent.
    pub open: Vec<Finding>,
    /// Readiness checks (`R0`-`R6`).
    pub readiness: Vec<Readiness>,
    pub radar: Radar,
    /// Recent alarms, newest first.
    pub alarms: Vec<IntelAlarm>,
    pub freshness: Freshness,
    pub inbox_open: Option<u64>,
}

/// Daily digest numbers.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Digest {
    pub from: Millis,
    pub to: Millis,
    pub open_count: Option<u64>,
    /// Findings opened and closed in the window.
    pub opened: u32,
    pub closed: u32,
    /// K1: share of rejected verdicts (0-1) and its target.
    pub k1: Kpi,
    /// K2: a count and its target.
    pub k2: Kpi,
    /// False-positive rate (0-1) in `false_positive`; labelled verdict count.
    pub false_positive: Kpi,
    pub fp_labelled: Option<u64>,
    /// Actions total and the per-stage split (d2, d3, d4).
    pub actions: Option<u64>,
    pub actions_by: Option<[u64; 3]>,
    /// Items waiting for a decision.
    pub decisions: Vec<Decision>,
}

/// A measured value and its target; `None` shows as `—`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Kpi {
    pub value: Option<f64>,
    pub target: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    pub id: String,
    pub rule: String,
    pub severity: Severity,
    pub project: String,
    pub subject: String,
    pub first_seen: Millis,
    pub last_seen: Millis,
    pub count: u64,
    pub muted: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    pub id: String,
    pub subject: String,
    pub project: String,
    pub severity: Severity,
    pub since: Millis,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Readiness {
    pub id: String,
    pub ok: bool,
    pub code: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Radar {
    pub shadow: bool,
    pub stopped: bool,
    pub config_ok: Option<bool>,
    pub state_ok: Option<bool>,
    pub empty: bool,
    pub sources: Vec<String>,
    pub items: Vec<RadarItem>,
    pub item_count: Option<u64>,
    pub signals: u32,
    pub last24h: Option<u64>,
}

/// A radar item. Its URL is not kept: Argus shows no links from the feed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RadarItem {
    pub id: String,
    pub ts: Millis,
    pub source: String,
    pub date: String,
    pub relevance: Option<f64>,
    pub topics: Vec<String>,
    pub version: String,
    pub sha: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct IntelAlarm {
    pub at: Millis,
    pub rule: String,
    pub severity: Severity,
    pub project: String,
    pub count: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Freshness {
    pub at: Millis,
    pub ledger_ok: Option<bool>,
    pub ledger_count: Option<u64>,
    pub ledger_breaks: Option<u64>,
}

/// The pipeline stages of a run, in order.
pub const STAGES: [&str; 8] = [
    "analysis", "plan", "dev", "test", "qa", "security", "ci", "merge",
];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StageStatus {
    #[default]
    Pending,
    Running,
    /// Its agent waits (on a background job, on agents it started, on approval).
    Waiting,
    Done,
    /// The latest decision rejected the work (RET, VETO).
    Rejected,
    Blocked,
    /// Not part of this run's pipeline.
    Skipped,
}

impl StageStatus {
    pub fn glyph(self) -> &'static str {
        match self {
            StageStatus::Pending => "○",
            StageStatus::Running => "●",
            StageStatus::Waiting => "◐",
            StageStatus::Done => "✓",
            StageStatus::Rejected => "✗",
            StageStatus::Blocked => "▲",
            StageStatus::Skipped => "-",
        }
    }

    pub fn active(self) -> bool {
        matches!(self, StageStatus::Running | StageStatus::Waiting)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RunStage {
    /// One of [`STAGES`].
    pub key: String,
    pub status: StageStatus,
    /// Latest review decision as written (`KABUL`, `RET`, `ONAY`, `VETO`, ...).
    pub decision: String,
    /// Names of the agents working on it now (or last, when none is live).
    pub owners: Vec<String>,
    /// Since when it is in its current status.
    pub since: Millis,
    /// Agents started for it (dev and test rounds).
    pub rounds: u32,
    /// Rejecting decisions so far (rework loops).
    pub rejections: u32,
    /// Agent type planned for it in `run.json` (e.g. `orchestra-test-writer`).
    #[serde(default)]
    pub agent: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub goal: String,
    pub team: Option<String>,
    pub host: String,
    pub created: Millis,
    /// Latest change: a stage file or an agent's activity.
    pub updated: Millis,
    /// Always the eight [`STAGES`], in order.
    pub stages: Vec<RunStage>,
    /// Name of the team lead driving it, when one started its agents.
    pub lead: Option<String>,
    /// Where an orchestrator says the run is in the delivery loop.
    #[serde(default)]
    pub delivery: Option<crate::delivery::RunDelivery>,
}

impl Run {
    pub fn active(&self) -> bool {
        self.stages.iter().any(|s| s.status.active())
    }

    /// The stage the run is in: the first active one, else the first one that
    /// is neither done nor skipped.
    pub fn current(&self) -> Option<&RunStage> {
        self.stages
            .iter()
            .find(|s| s.status.active())
            .or_else(|| {
                self.stages
                    .iter()
                    .find(|s| matches!(s.status, StageStatus::Rejected | StageStatus::Blocked))
            })
            .or_else(|| {
                self.stages
                    .iter()
                    .find(|s| s.status == StageStatus::Pending)
            })
    }
}

/// The agent name in a spawn description, by the conventions orchestrators
/// use for agents started without a `name`: `<agent-name> · <run> · <task>`
/// or `<run> <agent-name>`. A name is one lowercase kebab-case word.
pub fn name_in_description(desc: &str) -> Option<&str> {
    let is_name = |t: &str| {
        t.contains('-')
            && run_id_in(t).is_none()
            && t.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    };
    let parts: Vec<&str> = desc.split(" · ").map(str::trim).collect();
    if parts.len() > 1 {
        return parts.into_iter().find(|p| is_name(p));
    }
    let words: Vec<&str> = desc.split_whitespace().collect();
    match words.as_slice() {
        [w] if is_name(w) => Some(w),
        [a, b] if run_id_in(a).is_some() && is_name(b) => Some(b),
        _ => None,
    }
}

/// The run id in a description or task (`R-20261114-1720-slug`), if any.
pub fn run_id_in(text: &str) -> Option<&str> {
    text.split(|c: char| c.is_whitespace() || c == '·' || c == ',' || c == '(' || c == ')')
        .map(|t| t.trim_matches(|c: char| c == ':' || c == '`' || c == '"' || c == '*'))
        .find(|t| {
            let b = t.as_bytes();
            b.len() >= 11
                && t.starts_with("R-")
                && b[2..10].iter().all(u8::is_ascii_digit)
                && b[10] == b'-'
        })
}

/// Whether `path` is `root` or a folder below it (`/a/b` is not within `/a/bc`).
/// Both `/` and `\\` separate folders.
pub fn path_within(path: &str, root: &str) -> bool {
    let root = root.trim_end_matches(['/', '\\']);
    if root.is_empty() || path.is_empty() {
        return false;
    }
    match path.strip_prefix(root) {
        Some(rest) => rest.is_empty() || rest.starts_with(['/', '\\']),
        None => false,
    }
}

impl Snapshot {
    /// Display name of a team, if one is known.
    /// The configured roles of a team (its own list, else the `*` list).
    pub fn roles_of(&self, team: &str) -> Option<&[String]> {
        let find = |k: &str| self.team_roles.iter().find(|(t, _)| t == k);
        find(team).or_else(|| find("*")).map(|(_, r)| r.as_slice())
    }

    pub fn team_label(&self, team: &str) -> Option<&str> {
        self.team_labels
            .iter()
            .find(|(t, _)| t == team)
            .map(|(_, l)| l.as_str())
    }

    pub fn total_cost(&self) -> f64 {
        self.agents.iter().map(|a| a.cost_usd).sum()
    }

    pub fn agent(&self, id: &str) -> Option<&Agent> {
        self.agents.iter().find(|a| a.id == id)
    }

    /// Display name for an agent id (or the human operator).
    pub fn name_of<'a>(&'a self, id: &'a str) -> &'a str {
        if id == YOU {
            return "you";
        }
        if id == GEMINI {
            return "Gemini";
        }
        self.agent(id).map(|a| a.name.as_str()).unwrap_or(id)
    }

    /// Team keys in a stable order (busiest first).
    pub fn teams(&self) -> Vec<String> {
        let mut out: Vec<(String, usize)> = Vec::new();
        for a in &self.agents {
            let k = a.team_key();
            match out.iter_mut().find(|(t, _)| *t == k) {
                Some((_, n)) => *n += 1,
                None => out.push((k, 1)),
            }
        }
        out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        out.into_iter().map(|(t, _)| t).collect()
    }

    /// Host names in a stable order (busiest first).
    pub fn host_names(&self) -> Vec<String> {
        let mut out: Vec<(String, usize)> =
            self.hosts.iter().map(|h| (h.name.clone(), 0)).collect();
        for a in &self.agents {
            match out.iter_mut().find(|(h, _)| *h == a.host) {
                Some((_, n)) => *n += 1,
                None => out.push((a.host.clone(), 1)),
            }
        }
        out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        out.into_iter().map(|(h, _)| h).collect()
    }

    /// Only the agents of `team`, their tools and tasks, and every message
    /// with at least one end in the team (cross-team messages included).
    pub fn filtered(&self, team: &str) -> Snapshot {
        self.scoped(Some(team), None)
    }

    /// Agents matching the optional team and host, with their tools, tasks and
    /// every message that has at least one end among them. Hosts are kept when
    /// they match the host filter and (with a team filter) run one of the agents.
    pub fn scoped(&self, team: Option<&str>, host: Option<&str>) -> Snapshot {
        let keep =
            |a: &Agent| team.is_none_or(|t| a.team_key() == t) && host.is_none_or(|h| a.host == h);
        let ids: Vec<&str> = self
            .agents
            .iter()
            .filter(|a| keep(a))
            .map(|a| a.id.as_str())
            .collect();
        let inside = |id: &str| ids.contains(&id);
        let hosts: Vec<&str> = self
            .agents
            .iter()
            .filter(|a| inside(&a.id))
            .map(|a| a.host.as_str())
            .collect();
        Snapshot {
            taken_at: self.taken_at,
            hosts: self
                .hosts
                .iter()
                .filter(|h| host.is_none_or(|x| h.name == x))
                .filter(|h| team.is_none() || hosts.contains(&h.name.as_str()))
                .cloned()
                .collect(),
            agents: self
                .agents
                .iter()
                .filter(|a| inside(&a.id))
                .cloned()
                .collect(),
            messages: self
                .messages
                .iter()
                .filter(|m| inside(&m.from) || inside(&m.to))
                .cloned()
                .collect(),
            tools: self
                .tools
                .iter()
                .filter(|t| inside(&t.agent))
                .cloned()
                .collect(),
            tasks: self
                .tasks
                .iter()
                .filter(|t| {
                    t.owner.as_deref().is_none_or(|o| {
                        inside(o) || self.agents.iter().any(|a| a.name == o && keep(a))
                    })
                })
                .cloned()
                .collect(),
            metrics: self.metrics.clone(),
            source: self.source.clone(),
            team_labels: self.team_labels.clone(),
            warnings: self.warnings.clone(),
            team_roles: self.team_roles.clone(),
            delivery_loop: self.delivery_loop.clone(),
            runs: self
                .runs
                .iter()
                .filter(|r| team.is_none_or(|t| r.team.as_deref() == Some(t)))
                .filter(|r| host.is_none_or(|h| r.host == h))
                .cloned()
                .collect(),
            // A todo file belongs to a team when one of its agents works in
            // (or below) the file's project folder.
            todos: self
                .todos
                .iter()
                .filter(|f| host.is_none_or(|h| f.host == h))
                .filter(|f| {
                    team.is_none()
                        || self
                            .agents
                            .iter()
                            .any(|a| keep(a) && path_within(&a.cwd, &f.root))
                })
                .cloned()
                .collect(),
            // One summary per setup: not scoped by team or host.
            intel: self.intel.clone(),
        }
    }

    /// Removes finished agents, their tool calls and messages exchanged only among
    /// finished agents. Hosts are kept.
    pub fn hide_finished(&mut self) {
        let done: Vec<String> = self
            .agents
            .iter()
            .filter(|a| a.state == AgentState::Done)
            .map(|a| a.id.clone())
            .collect();
        if done.is_empty() {
            return;
        }
        let gone = |id: &str| done.iter().any(|d| d == id);
        self.agents.retain(|a| a.state != AgentState::Done);
        self.tools.retain(|t| !gone(&t.agent));
        self.messages
            .retain(|m| !(gone(&m.from) && (gone(&m.to) || m.to == YOU || m.to == GEMINI)));
    }

    /// Agents ordered as a tree: each root followed by its descendants,
    /// as `(index into agents, depth)`.
    pub fn tree_order(&self) -> Vec<(usize, usize)> {
        fn walk(s: &Snapshot, parent: Option<&str>, depth: usize, out: &mut Vec<(usize, usize)>) {
            for (i, a) in s.agents.iter().enumerate() {
                if a.parent.as_deref() == parent && !out.iter().any(|(j, _)| *j == i) {
                    out.push((i, depth));
                    walk(s, Some(a.id.as_str()), depth + 1, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(self, None, 0, &mut out);
        // Agents whose parent is unknown are shown as roots.
        for (i, a) in self.agents.iter().enumerate() {
            if !out.iter().any(|(j, _)| *j == i) {
                out.push((i, 0));
                walk(self, Some(a.id.as_str()), 1, &mut out);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gemini_is_named_and_leaves_with_finished_agents() {
        let mut s = Snapshot {
            agents: vec![Agent {
                id: "a".into(),
                state: AgentState::Done,
                ..Agent::default()
            }],
            messages: vec![Message {
                from: "a".into(),
                to: GEMINI.into(),
                ..Message::default()
            }],
            ..Snapshot::default()
        };
        assert_eq!(s.name_of(GEMINI), "Gemini");
        let mut a = Agent {
            state: AgentState::Working,
            now: format!("[0m12s] {GEMINI_CONSULT}"),
            ..Agent::default()
        };
        assert!(a.consulting_gemini());
        a.now = GEMINI_CONSULT.into(); // finished: only the last tool used
        assert!(!a.consulting_gemini());
        s.hide_finished();
        assert!(s.messages.is_empty());
    }

    fn agent(id: &str, parent: Option<&str>) -> Agent {
        Agent {
            id: id.into(),
            name: id.into(),
            host: "local".into(),
            project: String::new(),
            cwd: String::new(),
            model: String::new(),
            parent: parent.map(Into::into),
            team: None,
            state: AgentState::Idle,
            tool: String::new(),
            now: String::new(),
            usage: Usage::default(),
            context_tokens: 50,
            context_window: 200,
            cost_usd: 0.0,
            started: 0,
            last_activity: 0,
            tool_calls: 0,
            errors: 0,
            git_branch: String::new(),
            files: vec![],
            transcript: vec![],
            ..Agent::default()
        }
    }

    #[test]
    fn tree_order_nests_children_after_parents() {
        let s = Snapshot {
            agents: vec![
                agent("b", Some("a")),
                agent("a", None),
                agent("c", Some("zz")),
            ],
            ..Default::default()
        };
        assert_eq!(s.tree_order(), vec![(1, 0), (0, 1), (2, 0)]);
    }

    #[test]
    fn run_ids_are_dropped_from_tasks() {
        assert_eq!(
            task_text("R-20261114-1538-kurulum-si liste adimi"),
            "liste adimi"
        );
        assert_eq!(task_text("R-20261114-1538-kurulum-si"), "");
        assert_eq!(
            task_text("R-20261114-1538-x · Gezinme testi"),
            "Gezinme testi"
        );
        assert_eq!(task_text("Fix the login form"), "Fix the login form");
    }

    #[test]
    fn scoping_and_hiding_finished() {
        let mut a = agent("a", None);
        a.host = "h1".into();
        let mut b = agent("b", Some("a"));
        b.host = "h2".into();
        b.state = AgentState::Done;
        let mut s = Snapshot {
            agents: vec![a, b],
            ..Default::default()
        };
        s.hosts = ["h1", "h2"]
            .iter()
            .map(|n| Host {
                name: n.to_string(),
                region: String::new(),
                connected: true,
                cpu_pct: 0,
                mem_pct: 0,
                rtt_ms: None,
                account: None,
            })
            .collect();
        let h2 = s.scoped(None, Some("h2"));
        assert_eq!(h2.agents.len(), 1);
        assert_eq!(h2.hosts.len(), 1);
        s.hide_finished();
        assert_eq!(s.agents.len(), 1);
        assert_eq!(s.hosts.len(), 2);
    }

    #[test]
    fn scoped_keeps_todos_of_team_folders() {
        let mut a = agent("a", None);
        a.team = Some("shop".into());
        a.cwd = "/w/shop/api".into();
        let mut b = agent("b", None);
        b.team = Some("docs".into());
        b.cwd = "/w/docs".into();
        let file = |root: &str, host: &str| TodoFile {
            path: format!("{root}/tasks/todo.md"),
            root: root.into(),
            host: host.into(),
            ..TodoFile::default()
        };
        let s = Snapshot {
            agents: vec![a, b],
            todos: vec![
                file("/w/shop", "local"),
                file("/w/docs", "local"),
                file("/w/sh", "local"),
                file("/w/shop/api", "other"),
            ],
            ..Default::default()
        };
        let roots =
            |s: &Snapshot| -> Vec<String> { s.todos.iter().map(|f| f.root.clone()).collect() };
        assert_eq!(
            roots(&s.scoped(Some("shop"), None)),
            ["/w/shop", "/w/shop/api"]
        );
        assert_eq!(roots(&s.scoped(Some("docs"), None)), ["/w/docs"]);
        assert_eq!(roots(&s.scoped(None, Some("other"))), ["/w/shop/api"]);
        assert_eq!(s.scoped(None, None).todos.len(), 4);
        assert!(path_within("/a/b", "/a/b/"));
        assert!(path_within("C:\\w\\x\\y", "C:\\w\\x"));
        assert!(!path_within("/a/bc", "/a/b"));
        assert!(!path_within("", "/a"));
    }

    #[test]
    fn usage_math() {
        let u = Usage {
            input: 10,
            output: 5,
            cache_read: 80,
            cache_write: 10,
        };
        assert_eq!(u.billed(), 25);
        assert_eq!(u.cache_hit_pct(), 80);
        assert_eq!(agent("a", None).context_pct(), 25);
    }
}
