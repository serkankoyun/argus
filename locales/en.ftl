# Argus — English (default)
# Translators: copy this file to <lang>.ftl and translate the values.
# Keep the message ids and { $placeholders } unchanged.

## Views
view-overview = Overview
view-sequence = Sequence
view-agent = Agent
view-fleet = Fleet
view-graph = Graph
view-room = Room
view-lanes = Lanes
view-channel = Channel
view-taskmap = Task map
view-pair = Pair

placeholder = This view arrives in { $milestone }. Press 1 for the Overview.

## Header
header-summary = { $hosts } hosts · { $agents } agents · { $active } active
status-live = live
status-paused = paused

## Panes
pane-hosts = Hosts
pane-agents = Agents

## Agent table columns
col-agent = AGENT
col-host = HOST
col-state = STATE
col-tool = TOOL
col-tokens = TOKENS
col-context = CONTEXT
col-cost = COST
col-time = TIME
col-model = MODEL
col-account = ACCOUNT
account-none = API key / not signed in

## Agent states
state-working = working
state-waiting = waiting
state-done = done
state-idle = idle
state-stalled = stalled

## Key hints
key-views = views
key-next = next view
key-select = select
key-pause = pause
key-quit = quit

## v0.1 additions
status-demo = demo
header-waiting = { $n } waiting
header-stalled = { $n } stalled
loading = Reading Claude Code sessions…
empty = No recent Claude Code sessions in { $dir }. Start one, or try `argus --demo`.
pane-flow = Flow · tasks & messages
pane-metrics = Metrics
pane-events = Events
flow-empty = No messages between agents yet.
m-tokens = tokens/s
m-cost = cost/h
m-tools = tools/min
m-msgs = msgs/min
m-errors = errors
m-ctx = ctx avg
key-detail = detail

## What an agent is doing now
now-thinking = thinking…
now-waiting = waiting for approval: { $what }
now-idle = waiting for input
now-done = finished
now-stalled = no progress ({ $what })

## Message kinds
kind-task = task
kind-msg = msg
kind-result = result
kind-perm = approval?
kind-finding = finding

## Task status
task-pending = PENDING
task-in-progress = IN PROGRESS
task-blocked = BLOCKED
task-done = DONE

## Graph
pane-graph = Live graph
graph-legend = ● task  ◆ msg  ✓ result  ▲ approval  ! finding · brighter edge = more traffic
pane-traffic = Traffic · 15 min
pane-now = Now
you = you
approvals-pending = { $n } approval(s) pending
press-a = press a to approve

## Room
pane-room = Who is doing what, and asking whom
now-label = now
pane-requests = Open requests
pane-conversations = Recent conversations
req-answered = ✓ ANSWERED
req-answered-in = answered in { $t }
req-approval = NEEDS APPROVAL
req-new = NEW
req-working = IN PROGRESS
req-on-hold = ◐ WAITING
req-waiting = waiting { $t }
req-running = running { $t }
req-none = No open requests.

## Lanes
pane-lanes = Agents and the messages between them
lanes-legend = Read · Edit · Bash · agents · web  │  ┊ message  │  z zoom ({ $w })
lanes-now = now
lanes-now-col = NOW / WAITING FOR
lanes-waiting-for = waiting for
lanes-asked-by = asked by
pane-matrix = Who asks whom for what
matrix-corner = from ↓ / to →

## Agent detail
agent-none = No agent selected. Pick one with ↑↓ in the Overview.
agent-model = model
agent-parent = parent
agent-project = project
agent-branch = branch
agent-context = Context
agent-ctx-used = used
agent-ctx-free = free
agent-compact = auto-compact
agent-compact-now = imminent
agent-compact-at = at { $p }%
agent-tokens = Tokens & cost (est.)
agent-input = input
agent-output = output
agent-cache-read = cache read
agent-cache-write = cache write
agent-cost = cost
agent-tools = tool calls
agent-errors = errors
agent-activity = Activity · tool calls/min · 30 min
agent-tool-calls = Tool calls
agent-files = Files touched
agent-no-files = No files edited yet.
agent-transcript = Transcript
col-target = TARGET
col-dur = DUR
col-status = STATUS
status-running = running

## Sequence
pane-sequence = Sequence · newest at the bottom
pane-tasks = Tasks
pane-message = Latest message
unassigned = unassigned
tasks-none = No tasks yet (Agent Teams task lists appear here).

## Fleet
col-region = REGION
col-collector = COLLECTOR
col-rtt = RTT
col-cpu = CPU
col-mem = MEM
col-agents = AGENTS
col-last = LAST EVENT
collector-ok = ok
collector-down = reconnecting
ago = { $t } ago
pane-alerts = Alerts
alert-waiting = { $what }
alert-stalled = stalled · { $what }
alert-context = context at { $p }% · compaction soon
alert-host-down = collector link down · buffering locally
alerts-none = All clear.
pane-hub = Data source
info-source = source
info-hosts = hosts
info-agents = agents
info-messages = messages
info-cost = cost (est.)
info-connect = Add machines: press : then type connect user@server
cost-by-agent = { $host } · cost by agent

## Channel
pane-channels = Channels
chan-approvals = approvals
chan-direct = direct messages
chan-hosts = hosts
chan-perm = { $who } NEEDS APPROVAL → you: { $what }   [a] approve  [r] reject
chan-input-hint = :msg <text> · a approve · > new run
pane-members = Members · now

## Task map
pane-taskmap = Dependencies and hand-offs
pane-bottlenecks = Bottlenecks
bottlenecks = Bottlenecks
bottlenecks-none = Nothing is blocked.
holds-n = holds up { $n } task(s)
critical-path = Critical path
tasks-progress = { $done } of { $total } tasks done
stage-analysis = Analysis
stage-plan = Plan
stage-dev = Development
stage-test = Test
stage-qa = QA
stage-security = Security
stage-ci = CI
stage-merge = Merge
pane-runs = Runs · { $n } active of { $total }
run-meta = started { $start } · last work { $ago } ago
run-lead = lead
run-rejects = { $stage } rejected { $n }×
bn-slow = Longest in a stage
bn-rejects = Rework loops
bn-blocked = Blocked
bn-none = none
pane-utilization = Agent utilization · 15 min

## Pair
pair-none = No conversation partner yet.
pair-quiet = No message in flight.
pair-history = earlier messages
pair-channel = Channel between them
pair-others = Everyone else, now

## Commands
key-approve = approve
key-reject = reject
key-cmd = command
key-prompt = new run
input-cmd-hint = :connect user@host · :msg <text> · :run <dir> <prompt> · :view <name> · :lang tr · esc
input-prompt-hint = prompt for a new Claude Code run in the selected agent's project · enter to start
no-approvals = no pending approvals
unknown-cmd = unknown command: { $cmd }

## Teams
view-teams = Teams
team-label = team
key-team = next team
teams-agents = agents
teams-tasks = { $n } open tasks
teams-msgs = msgs 15m
teams-filtered = all views filtered to this team · t to change
teams-cross = Requests between teams
teams-from = FROM TEAM
teams-to = TO TEAM
teams-count = MSGS
teams-latest = LATEST
teams-open = open team
key-team-move = choose team
key-leave-team = all teams

## Hosts filter and history
host-label = host
key-host = host
key-show-done = show finished
key-hide-done = hide finished
fleet-hint = ↑↓ choose a host · enter shows only that host · s cycles hosts anywhere
view-history = History
history-title = Finished agents · { $n } · ${ $cost }
history-hint = finished agents are hidden from other views · f shows them there too
history-empty = No finished agents yet.
history-last = Last finished
col-team = TEAM
col-finished = FINISHED
col-outcome = OUTCOME
empty-hidden = { $n } sessions are hidden: they finished, or a host or team filter is on. Press f to show finished agents, esc to clear the filters, H for History.

## argus init
init-default-team = no-team
init-none = No team pattern found in { $n } agent names. Names shaped like role-team-work (for example qa-payments-refunds) can be grouped; otherwise write teams.json by hand (see INSTALL.md).
init-preview = Agents per team with these rules:
init-hint = Nothing saved. Run `argus init --write` to save these rules to { $path }, then edit the file if needed.
init-written = Saved to { $path }. Argus picks it up within a second; edit the file to rename teams or add labels.
init-missing-file = Warning: teams_file { $path } in your current teams.json does not exist, so its team codes and names are not used. Point it at an existing file.

## Plain-word activities
act-test = running tests
act-build = building
act-install = installing packages
act-wait = waiting
act-inspect = looking through files
act-gemini = Consulting Gemini
gemini-running = { $n } consult(s) running
gemini-usage = tokens ? · cost ?
gemini-compound = (+ compound command)
gemini-unclear = (+ compound command — full text in Claude approval screen)
warn-teams-file = teams_file { $arg } does not exist: team codes and names from it are not used
warn-intel = Intel summary failed ({ $arg }); see Troubleshooting
teams-idle = finished teams
teams-coordinator = Coordinator
teams-roles = Roles
now-background = waiting for its background job: { $what }
now-children = waiting for the agents it started: { $what }

## Backlog view
view-queue = Backlog
pane-queue = Backlog
pane-queue-detail = Item
queue-now = NOW
queue-queued = QUEUED
queue-waiting = WAITING
queue-you = Waiting on you
queue-pool = Unassigned pool
queue-pool-tasks = tasks: { $group }
queue-pool-tasks-plain = tasks
queue-group = { $n } queued · longest wait { $wait }
queue-bottleneck = bottleneck
queue-totals = { $n } items · you { $you }
queue-reason-now = working on it
queue-reason-turn = its turn: { $pos } of { $n }
queue-reason-tasks = waits for { $ids }
queue-reason-stage = waits for { $stage }
queue-reason-rejected = rejected at { $stage } ({ $decision }), rework
queue-reason-blocked = blocked at { $stage }
queue-reason-agent = waits for { $who }
queue-reason-you = waits for you
queue-reason-approval = waits for your approval
queue-reason-pool = unassigned
queue-reason-waits-on = waits for { $what }
queue-src-task = task #{ $id }
queue-src-run = run { $id }
queue-src-request = request
queue-src-agent = agent
queue-more = +{ $n } more in { $file }
queue-root = root: { $what }
queue-holds = holds { $n } items
queue-detail-owner = Owner
queue-detail-state = State
queue-detail-age = Age
queue-detail-description = Description
queue-detail-context = Context
queue-detail-source = Source
queue-detail-blockers = Blocked by
queue-detail-chain = Why it waits
queue-age-file = file changed { $ago } ago
queue-empty = Nothing queued. Agent Teams tasks, runs/ and tasks/todo.md feed this view.
queue-todos-off = tasks/todo.md reading is off (--no-todos).
queue-no-owner = This item has no owner yet
key-queue = backlog
key-queue-move = choose item
key-open-owner = owner's detail

# Intel view
view-intel = Intel
intel-off = Intel is off (--no-intel).
intel-waiting = Waiting for the first intel summary…
intel-none = No intel data: { $why } (ARGUS_INTEL_CMD, see Troubleshooting)
intel-err-not-found = `orchestra` not found
intel-err-cmd-invalid = ARGUS_INTEL_CMD is not an absolute path to a file
intel-err-timeout = the command took longer than 5 seconds
intel-err-too-large = the output is larger than 256 KiB
intel-err-bad-json = the output is not valid JSON
intel-err-version = unsupported summary version
intel-err-exit = the command failed
intel-err-spawn = the command could not start
intel-err-other = the command failed ({ $code })
intel-generated = generated { $t } ago
intel-fetch-failed = last fetch failed ({ $code }), showing the previous summary
tag-shadow = shadow
tag-stopped = stopped
tag-stale = stale
tag-truncated = truncated
tag-ledger = ledger broken
tag-dropped = { $n } left out
intel-open = open { $n }
intel-moved = +{ $opened } −{ $closed }
intel-k1 = K1 { $value } / { $target }
intel-k2 = K2 { $value } / { $target }
intel-fp = FP { $value } ({ $n })
intel-actions = actions { $value } ({ $split })
intel-inbox = inbox { $value }
pane-intel-findings = Open findings
pane-intel-decisions = Waiting for a decision
pane-intel-readiness = Readiness
pane-intel-radar = Radar
pane-intel-alarms = Alarms (24 h)
intel-empty = none
intel-more = +{ $n } more
intel-muted = muted
intel-radar-line = { $items } items · { $day } in 24 h · config { $config } · state { $state }
sev-critical = critical
sev-high = high
sev-medium = medium
sev-low = low
sev-unknown = unknown
header-intel-critical = { $n } critical
alert-intel-critical = intel: { $rule } critical
alert-intel-ledger = intel: audit ledger broken
alert-intel-more = +{ $n } more critical intel alarms

# Delivery view (d)
view-delivery = Delivery
delivery-title = Delivery loop
delivery-gate = human gate { $n }
delivery-not-connected = not connected
delivery-runs = { $n } { $n ->
    [one] run
   *[other] runs
}
delivery-loops = Loops back
delivery-runs-pane = Runs on the loop  (~ placed by stage files)
delivery-no-runs = No runs yet. Runs are folders runs/<run-id>/ next to the sessions.
delivery-col-run = Run
delivery-col-step = Step
delivery-col-round = Rnd
delivery-col-gates = Gates
delivery-col-age = Age
delivery-col-goal = Goal
key-delivery-move = choose run
delivery-step-intake = Request / bug
delivery-step-triage = Triage, personal data scan
delivery-step-gate-develop = Take into development
delivery-step-queue = Development queue
delivery-step-analysis = Analysis
delivery-step-plan = Plan (+ threat model)
delivery-step-dev = Development
delivery-step-test = Independent test
delivery-step-review = QA + security (veto)
delivery-step-ci = CI scans
delivery-step-deploy-test = Test / UAT deploy
delivery-step-awaiting-acceptance = Awaiting acceptance test
delivery-step-gate-accept = Acceptance test
delivery-step-ready = Ready for production
delivery-step-gate-release = Production approval
delivery-step-live = Live, request closed
delivery-loop-review = QA or security reject
delivery-loop-ci = CI red
delivery-loop-gate-accept = acceptance rejected, next round
