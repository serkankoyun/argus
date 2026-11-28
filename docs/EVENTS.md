# Argus event format (v1)

Claude Code writes a transcript line only when a step finishes. During a long `Bash`
command, or while a session waits for you, the transcript is silent and Argus can only
guess. Lifecycle events remove the guessing: one JSON object per line, appended to a
`.jsonl` file, that says what a session is doing **now**.

Any tool can write them: an orchestrator, a wrapper script, a CI job. Argus reads:

| Directory | Written by |
|---|---|
| `~/.claude/argus/events/` | `argus hook --event`, installed by `argus hook --install` |
| `~/.agent-orchestra/events/` | agent-orchestra (same format) |
| every directory in `ARGUS_EVENTS` | your own tools (a path list, `:`-separated; `;` on Windows) |

Files modified in the last 24 hours are read, incrementally. File names are free; Argus
writes `events-YYYY-MM-DD.jsonl` and deletes its own files after 3 days.

## One event

```json
{"v":1,"ts":"2026-11-14T10:43:25.767Z","event":"PreToolUse","sid":"1b4bba2e-…","tool":"Bash"}
```

| Field | Required | Meaning |
|---|---|---|
| `v` | no | Format version, `1` |
| `ts` | yes | RFC 3339 time or epoch milliseconds |
| `event` | yes | One of the events below (Claude Code hook names) |
| `sid` | yes | Session id: the transcript file name under `~/.claude/projects/` |
| `agentId` | no | Subagent id (the `agent-<id>.jsonl` file of that session) |
| `tool` | no | Tool name for tool events |
| `status` | no | For `Notification`: `idle_prompt`, `permission_prompt`, … |
| `team` | no | Team of the agent that wrote the event (or of the spawned subagent) |
| `agentName` | no | Display name of that agent |
| `task` | no | Current task of the agent that wrote the event (or of the spawned subagent); any event may update it |
| `desc` | no | On a spawn event: the task given to the subagent, shown next to it |
| `spawnedAgentId` | no | On the event of a tool that started a subagent: that subagent's id; `agentName` and `team` then describe it |
| `mode` | no | Permission mode; `auto`, `bypassPermissions` and `dontAsk` mean the session never waits for approvals |

### Agents of other providers

Sessions that do not run in Claude Code (Codex CLI, Gemini CLI, … started by an
orchestrator) have no transcript. Their writer adds `provider` and Argus lists them from
the events alone:

```json
{"v":1,"ts":"…","event":"SessionStart","sid":"ext-…","provider":"openai","model":"<model>","agentType":"orchestra-qa-reviewer","agentName":"qa-ikinci-goz-openai","run":"R-…","stage":"ikinci-goz-qa-openai","advisory":true,"project":"argus","branch":"feat/x","cwd":"~/work/argus","timeoutS":900}
{"v":1,"ts":"…","event":"SessionEnd","sid":"ext-…","status":"ok","exit":0,"tokIn":12000,"tokOut":3000,"tokCached":2000,"costUsd":0.42}
```

| Field | Meaning |
|---|---|
| `provider` | Model provider other than `anthropic` (`openai`, `google`, `local`). One event naming it makes the session external; later events of that session (`Stop`, `SessionEnd`) need not repeat it. Events with `agentId` never do |
| `model` | Model id, shown like a Claude model |
| `agentType` | Type the agent works as; places it in a run stage |
| `run`, `stage` | Orchestrator run id and the stage file it writes |
| `advisory` | `true`: a second opinion. Shown, but it never works or decides a run stage |
| `project`, `branch`, `cwd` | Project name, git branch, working folder (`~` is expanded) |
| `timeoutS` | Time limit of the session in seconds (default 1800, at most 86400) |
| `exit` | Process exit code on `SessionEnd` |
| `tokIn`, `tokOut`, `tokCached` | Token totals (the latest value counts). `tokIn` includes cached prompt tokens, `tokOut` includes reasoning tokens. Other token fields (`tokReasoning`) are ignored |
| `costUsd` | Cost computed by the writer. Argus shows it as is and never estimates a cost for an external session |

Use a new `sid` for every session (agent-orchestra writes one `ext-<uuid>` per run). A
session is final once its `SessionEnd` is read: a later `SessionStart` with the same `sid`
updates its name and counts but does not reopen it.

Token totals and sums saturate at the largest 64-bit number and `timeoutS` is capped at a
day, so a corrupt line never crashes Argus or wraps to a wrong number.

States: `SessionStart`, `PreToolUse`, `PostToolUse` → working; `Stop` → idle; `SessionEnd`
→ finished (a `status` other than `ok`, such as `timeout` or `provider-error`, counts as an
error and is shown as its activity). No `SessionEnd` and no event for `timeoutS` + 120
seconds → stalled. Lines without `sid` (agent-orchestra's `ProviderDenied`) are not events
and are skipped silently; Argus is not an alarm channel. Never put prompts, tool arguments,
output or personal data in events.

Unknown fields are ignored. `session_id`, `agent_id`, `tool_name`, `hook_event_name` and
`notification_type` are accepted as aliases, so raw Claude Code hook payloads with a `ts`
work too.

## How events change what Argus shows

| Event | Effect |
|---|---|
| `PreToolUse` | working, running that tool (until `PostToolUse`); never shown as "waiting for approval" |
| `PostToolUse`, `UserPromptSubmit`, `SessionStart` | working |
| `PermissionRequest`, `Notification` with `permission…` | waiting for approval |
| `Notification` with `idle…`, `Stop` | idle, waiting for a prompt |
| `SessionEnd` | finished (moves to History) |
| `SubagentStop` with `agentId` | that subagent finished (until it is resumed: later activity revives it) |

Events that carry `agentId` describe that subagent (`PreToolUse` with `agentId` means the
subagent is running a tool), so subagents get exact states too.

When a transcript line is newer than the last event, the transcript wins.
