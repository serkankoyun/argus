# Delivery loop format (v1)

A run (`runs/<run-id>/`, see the Task map) covers the agent stages: analysis, plan,
development, test, QA, security, CI, merge. Many teams wrap those stages in a longer
**delivery loop**: a request enters a tracker, a person takes it into development, agents
do the work, the change is deployed to a test environment, a person accepts it and a
person approves the production release. The Delivery view (`d`) draws that loop and
places every run on it.

Everything here is optional. With no files at all, Argus draws its built-in loop and
places runs by their stage files and live agents.

## Loop definition: `runs/delivery-loop.json`

Argus reads `delivery-loop.json` from each `runs/` folder it already reads. The first
valid file found wins; otherwise the built-in loop below is used.

```json
{
  "version": 1,
  "title": "Secure SDLC delivery loop",
  "steps": [
    { "id": "intake", "label": "Request / bug", "kind": "intake" },
    { "id": "gate-develop", "label": "Take into development", "kind": "gate", "gate": 1 },
    { "id": "analysis", "label": "Analysis", "kind": "agent", "stages": ["analysis"] },
    { "id": "review", "label": "QA + security", "kind": "agent", "stages": ["qa", "security"] }
  ],
  "loops": [
    { "from": "review", "to": "dev", "label": "QA reject" }
  ]
}
```

| Field | Meaning |
|---|---|
| `version` | `1` |
| `title` | Shown as the view title |
| `steps[].id` | Unique id (`[a-z0-9-]`, at most 32 characters) |
| `steps[].label` | Text shown in the box; data, shown as written (not translated) |
| `steps[].kind` | `intake` (request enters), `auto` (automatic step), `gate` (a person decides), `agent` (agent stages), `done` (closed). Unknown kinds count as `auto` |
| `steps[].stages` | Run stages (`analysis`, `plan`, `dev`, `test`, `qa`, `security`, `ci`, `merge`) this step covers; any kind may have them |
| `steps[].gate` | Number shown on a human gate (`1`, `2`, `3`) |
| `loops[]` | Ways back: `from` and `to` are step ids, `label` is shown in the legend |

Parsing is lenient: unknown fields are ignored, a step without `id` is dropped, a loop that
names an unknown step is dropped, and a file with no usable steps falls back to the
built-in loop. Argus only displays the loop; enforcing it (for example that the human gates
cannot be removed) is the orchestrator's job.

## Built-in loop

| # | id | kind | stages | label (en) |
|---|---|---|---|---|
| 1 | `intake` | intake | | Request / bug |
| 2 | `triage` | auto | | Triage, personal data scan |
| 3 | `gate-develop` | gate 1 | | Take into development |
| 4 | `queue` | auto | | Development queue |
| 5 | `analysis` | agent | analysis | Analysis |
| 6 | `plan` | agent | plan | Plan (+ threat model) |
| 7 | `dev` | agent | dev | Development |
| 8 | `test` | agent | test | Independent test |
| 9 | `review` | agent | qa, security | QA + security (veto) |
| 10 | `ci` | agent | ci | CI scans |
| 11 | `deploy-test` | auto | | Test / UAT deploy |
| 12 | `awaiting-acceptance` | auto | | Awaiting acceptance test |
| 13 | `gate-accept` | gate 2 | | Acceptance test |
| 14 | `ready` | auto | merge | Ready for production |
| 15 | `gate-release` | gate 3 | | Production approval |
| 16 | `live` | done | | Live, request closed |

Loops: `review` → `dev` (QA or security reject), `ci` → `dev` (CI red), `gate-accept` →
`queue` (acceptance rejected, next round).

## Run position: `delivery` in `run.json`

An orchestrator may record where a run is in the loop:

```json
{
  "id": "R-20261201-1030-login-limit",
  "goal": "...",
  "stages": [ ... ],
  "delivery": {
    "step": "gate-accept",
    "round": 2,
    "gates": [
      { "step": "gate-develop", "decision": "approved", "at": "2026-12-01T09:12:00Z" },
      { "step": "gate-accept", "decision": "rejected", "at": "2026-12-01T15:40:00Z" }
    ]
  }
}
```

| Field | Meaning |
|---|---|
| `delivery.step` | Id of the step the run is in now |
| `delivery.round` | Delivery round, starting at 1; an acceptance reject starts the next one |
| `delivery.gates[]` | Human gate decisions so far: `step` (a gate step id), `decision` (`approved`, `rejected`, `waiting`), `at` (RFC 3339 or epoch ms) |

**No identities.** Who opened a gate is personal data and belongs in the orchestrator's
own audit log, not in run files. Argus ignores any other field in a gate record and never
shows one.

## Placing a run

1. `delivery.step` names a known step: the run is there.
2. Otherwise the run is placed by its stages: the step that covers its current stage (the
   first active one, else the first not done or skipped). When every stage of an agent step
   is done, the run is placed on the first step after the last agent step, marked
   *inferred*. A stage whose latest decision rejects (`RET`, `VETO`, `REJECT`, and CI red:
   `KIRMIZI`, `RED`, `FAIL`) is not done: unless another stage is active, the run is placed on
   the target of the loop whose `from` is the step covering that stage (`review` → `dev`,
   `ci` → `dev`), or stays on that step if there is no such loop.

   A stage file's decision comes from the front matter `decision` (or `verdict`) and from
   labelled body lines (`Karar:`, `Sonuç:`, `Decision:`, `Verdict:`); a later body line wins,
   since later rounds are appended. Review words
   (`KABUL`, `ONAY`, `RET`, `VETO`, ...) may also stand alone on a line. The CI-red words
   `KIRMIZI`, `RED` and `FAIL` count only after a label or as the front matter value: a
   `## RED` heading, a bare `FAIL` line or a table cell is prose. Lines inside code blocks
   and table rows are never read as decisions, and a line naming both outcomes
   (`Karar: KABUL / RET`) is a template.
3. Steps no run can reach without a `delivery` block (intake, gates, deploy, live) show
   "not connected" until some run carries a `delivery` block.

A run at a `gate` step is waiting on a person.
