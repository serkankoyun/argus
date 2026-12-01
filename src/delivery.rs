//! The delivery loop (`docs/DELIVERY.md`): the longer cycle around a run's
//! agent stages (intake, human gates, deploys, release) and where each run
//! stands on it. Pure: no files, no ratatui.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{Millis, Run, StageStatus};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepKind {
    Intake,
    Gate,
    Agent,
    Done,
    /// Also any kind a newer sender knows and this build does not
    /// (`serde(other)` must be the last variant).
    #[default]
    #[serde(other)]
    Auto,
}

impl StepKind {
    fn parse(s: &str) -> StepKind {
        match s {
            "intake" => StepKind::Intake,
            "gate" => StepKind::Gate,
            "agent" => StepKind::Agent,
            "done" => StepKind::Done,
            _ => StepKind::Auto,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub id: String,
    /// Text as written in the file; empty for a built-in label (translated
    /// through the `delivery-step-<id>` message).
    pub label: String,
    pub kind: StepKind,
    /// Run stages this step covers.
    pub stages: Vec<String>,
    /// Number of a human gate (1, 2, 3).
    pub gate: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LoopBack {
    pub from: String,
    pub to: String,
    /// Empty for a built-in loop (translated through `delivery-loop-<from>`).
    pub label: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DeliveryLoop {
    pub title: String,
    pub steps: Vec<Step>,
    pub loops: Vec<LoopBack>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum GateDecision {
    Approved,
    Rejected,
    Waiting,
    /// Also any decision a newer sender knows and this build does not.
    #[default]
    #[serde(other)]
    Unknown,
}

/// A human gate decision. Deliberately holds no identity: who decided is
/// personal data and stays in the orchestrator's own audit log.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GateRecord {
    pub step: String,
    pub decision: GateDecision,
    pub at: Option<Millis>,
}

/// The `delivery` block of a `run.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RunDelivery {
    pub step: String,
    pub round: u32,
    pub gates: Vec<GateRecord>,
}

/// The built-in loop: (id, kind, gate, stages).
const BUILTIN: [(&str, StepKind, u32, &[&str]); 16] = [
    ("intake", StepKind::Intake, 0, &[]),
    ("triage", StepKind::Auto, 0, &[]),
    ("gate-develop", StepKind::Gate, 1, &[]),
    ("queue", StepKind::Auto, 0, &[]),
    ("analysis", StepKind::Agent, 0, &["analysis"]),
    ("plan", StepKind::Agent, 0, &["plan"]),
    ("dev", StepKind::Agent, 0, &["dev"]),
    ("test", StepKind::Agent, 0, &["test"]),
    ("review", StepKind::Agent, 0, &["qa", "security"]),
    ("ci", StepKind::Agent, 0, &["ci"]),
    ("deploy-test", StepKind::Auto, 0, &[]),
    ("awaiting-acceptance", StepKind::Auto, 0, &[]),
    ("gate-accept", StepKind::Gate, 2, &[]),
    ("ready", StepKind::Auto, 0, &["merge"]),
    ("gate-release", StepKind::Gate, 3, &[]),
    ("live", StepKind::Done, 0, &[]),
];

/// Whether `id` names a step of the built-in loop (its label is translated).
pub fn is_builtin_id(id: &str) -> bool {
    BUILTIN.iter().any(|b| b.0 == id)
}

pub fn builtin() -> DeliveryLoop {
    let loop_back = |from: &str, to: &str| LoopBack {
        from: from.into(),
        to: to.into(),
        label: String::new(),
    };
    DeliveryLoop {
        title: String::new(),
        steps: BUILTIN
            .iter()
            .map(|(id, kind, gate, stages)| Step {
                id: id.to_string(),
                label: String::new(),
                kind: *kind,
                stages: stages.iter().map(|s| s.to_string()).collect(),
                gate: (*gate > 0).then_some(*gate),
            })
            .collect(),
        loops: vec![
            loop_back("review", "dev"),
            loop_back("ci", "dev"),
            loop_back("gate-accept", "queue"),
        ],
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

/// Parses `delivery-loop.json` leniently; `None` when it has no usable step.
pub fn parse_loop(text: &str) -> Option<DeliveryLoop> {
    let v: Value = serde_json::from_str(text).ok()?;
    let mut steps: Vec<Step> = Vec::new();
    for s in v.get("steps").and_then(Value::as_array)? {
        let id = str_of(s, "id");
        if !valid_id(id) || steps.iter().any(|x| x.id == id) {
            continue;
        }
        let label = str_of(s, "label");
        let stages = s
            .get("stages")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .filter_map(crate::source::runs::stage_key)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        steps.push(Step {
            id: id.to_string(),
            // A built-in step without its own label keeps the translated one.
            label: if label.is_empty() && !is_builtin_id(id) {
                id.to_string()
            } else {
                label.to_string()
            },
            kind: StepKind::parse(str_of(s, "kind")),
            stages,
            gate: s
                .get("gate")
                .and_then(Value::as_u64)
                .map(|g| g as u32)
                .filter(|g| *g > 0),
        });
    }
    if steps.is_empty() {
        return None;
    }
    let known = |id: &str| steps.iter().any(|s| s.id == id);
    let loops = v
        .get("loops")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter(|l| known(str_of(l, "from")) && known(str_of(l, "to")))
                .map(|l| LoopBack {
                    from: str_of(l, "from").into(),
                    to: str_of(l, "to").into(),
                    label: str_of(l, "label").into(),
                })
                .collect()
        })
        .unwrap_or_default();
    Some(DeliveryLoop {
        title: str_of(&v, "title").to_string(),
        steps,
        loops,
    })
}

fn time_of(v: &Value) -> Option<Millis> {
    match v {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => chrono::DateTime::parse_from_rfc3339(s)
            .map(|d| d.timestamp_millis())
            .ok(),
        _ => None,
    }
}

/// Parses the `delivery` block of a `run.json`. Only `step`, `decision` and
/// `at` of a gate record are read; any other field (an approver's name) is
/// never stored.
pub fn parse_delivery(v: &Value) -> Option<RunDelivery> {
    if !v.is_object() {
        return None;
    }
    let gates = v
        .get("gates")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter(|g| !str_of(g, "step").is_empty())
                .map(|g| GateRecord {
                    step: str_of(g, "step").to_string(),
                    decision: match str_of(g, "decision").to_ascii_lowercase().as_str() {
                        "approved" => GateDecision::Approved,
                        "rejected" => GateDecision::Rejected,
                        "waiting" => GateDecision::Waiting,
                        _ => GateDecision::Unknown,
                    },
                    at: g.get("at").and_then(time_of),
                })
                .collect()
        })
        .unwrap_or_default();
    Some(RunDelivery {
        step: str_of(v, "step").to_string(),
        round: v
            .get("round")
            .and_then(Value::as_u64)
            .map(|r| r as u32)
            .unwrap_or(1)
            .max(1),
        gates,
    })
}

/// Where a run stands on the loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    /// Index into the loop's steps; `None` when no step fits.
    pub step: Option<usize>,
    /// Placed by its stage files, not by a `delivery` block, past the last
    /// agent step.
    pub inferred: bool,
}

fn finished(s: StageStatus) -> bool {
    matches!(s, StageStatus::Done | StageStatus::Skipped)
}

/// Places a run on the loop (`docs/DELIVERY.md`, "Placing a run").
pub fn place(lp: &DeliveryLoop, run: &Run) -> Placement {
    let at = |i: Option<usize>, inferred| Placement { step: i, inferred };
    if let Some(d) = &run.delivery {
        if let Some(i) = lp.steps.iter().position(|s| s.id == d.step) {
            return at(Some(i), false);
        }
    }
    let covering = |key: &str| {
        lp.steps
            .iter()
            .position(|s| s.stages.iter().any(|k| k == key))
    };
    let agent_stage = |key: &str| {
        lp.steps
            .iter()
            .any(|s| s.kind == StepKind::Agent && s.stages.iter().any(|k| k == key))
    };
    let unfinished_agent_work = run
        .stages
        .iter()
        .any(|s| agent_stage(&s.key) && !finished(s.status));
    let last_agent = lp.steps.iter().rposition(|s| s.kind == StepKind::Agent);
    if unfinished_agent_work || last_agent.is_none() {
        let cur = run.current();
        // A rejected stage (review veto, red CI) goes back along its loop.
        if let Some(c) = cur.filter(|c| c.status == StageStatus::Rejected) {
            if let Some(from) = covering(&c.key) {
                let back = lp
                    .loops
                    .iter()
                    .find(|l| l.from == lp.steps[from].id)
                    .and_then(|l| lp.steps.iter().position(|s| s.id == l.to));
                return at(Some(back.unwrap_or(from)), false);
            }
        }
        let by_current = cur.and_then(|c| covering(&c.key));
        let by_first = || {
            run.stages
                .iter()
                .filter(|s| agent_stage(&s.key) && !finished(s.status))
                .find_map(|s| covering(&s.key))
        };
        return at(by_current.or_else(by_first), false);
    }
    // Every agent stage is done: the run has left the agents' part.
    let next = last_agent.map(|i| i + 1).filter(|i| *i < lp.steps.len());
    at(next.or(last_agent), true)
}

/// Steps a run can reach without a `delivery` block: those covering a stage
/// and the step right after the last agent step.
pub fn connected(lp: &DeliveryLoop) -> Vec<bool> {
    let after_agents = lp
        .steps
        .iter()
        .rposition(|s| s.kind == StepKind::Agent)
        .map(|i| i + 1);
    lp.steps
        .iter()
        .enumerate()
        .map(|(i, s)| !s.stages.is_empty() || Some(i) == after_agents)
        .collect()
}

/// The decision shown for each human gate of the loop (in gate order): the
/// latest record for that gate, `Waiting` when the run stands at the gate
/// with no record, else `Unknown`.
pub fn gate_marks(lp: &DeliveryLoop, run: &Run, placed: Placement) -> Vec<(u32, GateDecision)> {
    let mut gates: Vec<(usize, &Step)> = lp
        .steps
        .iter()
        .enumerate()
        .filter(|(_, s)| s.kind == StepKind::Gate)
        .collect();
    gates.sort_by_key(|(i, s)| (s.gate.unwrap_or(u32::MAX), *i));
    gates
        .iter()
        .enumerate()
        .map(|(n, (i, s))| {
            let num = s.gate.unwrap_or(n as u32 + 1);
            let recorded = run
                .delivery
                .as_ref()
                .and_then(|d| d.gates.iter().rev().find(|g| g.step == s.id))
                .map(|g| g.decision);
            let d = match recorded {
                Some(d) => d,
                None if placed.step == Some(*i) => GateDecision::Waiting,
                None => GateDecision::Unknown,
            };
            (num, d)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{RunStage, STAGES};

    fn run(statuses: [StageStatus; 8]) -> Run {
        Run {
            id: "R-20261201-1000-x".into(),
            stages: STAGES
                .iter()
                .zip(statuses)
                .map(|(k, status)| RunStage {
                    key: k.to_string(),
                    status,
                    ..RunStage::default()
                })
                .collect(),
            ..Run::default()
        }
    }

    use StageStatus::{Done as D, Pending as P, Rejected as X, Running as R, Skipped as S};

    fn step_id(lp: &DeliveryLoop, p: Placement) -> &str {
        p.step.map(|i| lp.steps[i].id.as_str()).unwrap_or("-")
    }

    #[test]
    fn builtin_loop_matches_the_contract() {
        let lp = builtin();
        assert_eq!(lp.steps.len(), 16);
        let gates: Vec<_> = lp
            .steps
            .iter()
            .filter(|s| s.kind == StepKind::Gate)
            .map(|s| (s.id.as_str(), s.gate))
            .collect();
        assert_eq!(
            gates,
            [
                ("gate-develop", Some(1)),
                ("gate-accept", Some(2)),
                ("gate-release", Some(3))
            ]
        );
        assert_eq!(lp.loops.len(), 3);
        // Built-in labels are translated, never hard-coded.
        assert!(lp.steps.iter().all(|s| s.label.is_empty()));
    }

    #[test]
    fn delivery_step_wins_when_known() {
        let lp = builtin();
        let mut r = run([D, D, R, P, P, P, P, P]);
        r.delivery = Some(RunDelivery {
            step: "gate-accept".into(),
            round: 2,
            gates: vec![],
        });
        let p = place(&lp, &r);
        assert_eq!((step_id(&lp, p), p.inferred), ("gate-accept", false));
        // An unknown step falls back to the stages.
        r.delivery.as_mut().unwrap().step = "somewhere-else".into();
        let p = place(&lp, &r);
        assert_eq!((step_id(&lp, p), p.inferred), ("dev", false));
    }

    #[test]
    fn stage_based_placement() {
        let lp = builtin();
        let p = place(&lp, &run([D, D, D, R, P, P, P, P]));
        assert_eq!((step_id(&lp, p), p.inferred), ("test", false));
        // A fresh run with nothing started waits at its first stage.
        assert_eq!(step_id(&lp, place(&lp, &run([P; 8]))), "analysis");
    }

    #[test]
    fn rejected_stage_follows_its_loop_back() {
        let lp = builtin();
        // QA veto: review -> dev.
        assert_eq!(
            step_id(&lp, place(&lp, &run([S, S, D, D, X, P, P, P]))),
            "dev"
        );
        // Red CI: ci -> dev, even with every other agent stage done.
        let p = place(&lp, &run([D, D, D, D, D, S, X, P]));
        assert_eq!((step_id(&lp, p), p.inferred), ("dev", false));
        // A live stage wins over an older rejection.
        assert_eq!(
            step_id(&lp, place(&lp, &run([D, D, R, D, X, P, P, P]))),
            "dev"
        );
        // A running review wins over a red CI: the run is in review.
        assert_eq!(
            step_id(&lp, place(&lp, &run([D, D, D, D, R, P, X, P]))),
            "review"
        );
        // No loop from the covering step: the run stays put.
        let mut lp = lp;
        lp.loops.clear();
        assert_eq!(
            step_id(&lp, place(&lp, &run([S, S, D, D, X, P, P, P]))),
            "review"
        );
    }

    #[test]
    fn unknown_wire_values_are_tolerated() {
        let k: StepKind = serde_json::from_str("\"Checkpoint\"").unwrap();
        let d: GateDecision = serde_json::from_str("\"Deferred\"").unwrap();
        assert_eq!((k, d), (StepKind::Auto, GateDecision::Unknown));
        let g: GateRecord =
            serde_json::from_str(r#"{"step":"gate-accept","decision":"Escalated","at":null}"#)
                .unwrap();
        assert_eq!(g.decision, GateDecision::Unknown);
    }

    #[test]
    fn review_step_covers_qa_and_security() {
        let lp = builtin();
        let qa = place(&lp, &run([D, D, D, D, R, P, P, P]));
        let sec = place(&lp, &run([D, D, D, D, D, R, P, P]));
        assert_eq!(step_id(&lp, qa), "review");
        assert_eq!(step_id(&lp, sec), "review");
    }

    #[test]
    fn all_agent_stages_done_infers_the_next_step() {
        let lp = builtin();
        // Merge is not an agent stage: pending merge does not hold the run.
        let p = place(&lp, &run([D, S, D, D, D, S, D, P]));
        assert_eq!((step_id(&lp, p), p.inferred), ("deploy-test", true));
        let p = place(&lp, &run([D, D, D, D, D, D, D, D]));
        assert_eq!((step_id(&lp, p), p.inferred), ("deploy-test", true));
    }

    #[test]
    fn bad_file_falls_back_to_the_builtin_loop() {
        assert!(parse_loop("not json").is_none());
        assert!(parse_loop(r#"{"version":1,"steps":[{"label":"no id"}]}"#).is_none());
        assert!(parse_loop(r#"{"steps":"nope"}"#).is_none());
        let lp = parse_loop(
            r#"{"version":1,"title":"Mine","extra":true,
                "steps":[{"id":"intake","kind":"intake"},{"id":"Bad Id"},
                         {"id":"work","label":"Work","kind":"agent","stages":["dev","qa"]},
                         {"id":"ok","label":"Approve","kind":"gate","gate":1},
                         {"id":"x","kind":"weird"}],
                "loops":[{"from":"work","to":"intake","label":"back"},{"from":"work","to":"nowhere"}]}"#,
        )
        .unwrap();
        let ids: Vec<_> = lp.steps.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["intake", "work", "ok", "x"]);
        assert_eq!(lp.title, "Mine");
        // A built-in id without a label keeps the translated label; others show their id.
        assert_eq!(lp.steps[0].label, "");
        assert_eq!(lp.steps[3].label, "x");
        assert_eq!(lp.steps[3].kind, StepKind::Auto);
        assert_eq!(lp.steps[2].gate, Some(1));
        assert_eq!(lp.loops.len(), 1);
        // Placement on a file loop: past the last agent step, inferred.
        let p = place(&lp, &run([D, D, D, D, D, D, D, P]));
        assert_eq!((step_id(&lp, p), p.inferred), ("ok", true));
    }

    #[test]
    fn gate_records_keep_no_identity() {
        let v: Value = serde_json::from_str(
            r#"{"step":"gate-accept","round":2,"gates":[
                {"step":"gate-develop","decision":"approved","at":"2026-12-01T09:12:00Z","by":"someone","email":"x@example.invalid"},
                {"step":"gate-accept","decision":"rejected","at":1764600000000,"approver":"someone"},
                {"decision":"approved"}]}"#,
        )
        .unwrap();
        let d = parse_delivery(&v).unwrap();
        assert_eq!(d.round, 2);
        assert_eq!(d.gates.len(), 2);
        assert_eq!(d.gates[0].decision, GateDecision::Approved);
        assert_eq!(d.gates[1].at, Some(1_764_600_000_000));
        // Nothing but step, decision and time survives, even serialized
        // for a remote snapshot.
        let json = serde_json::to_string(&d).unwrap();
        assert!(
            !json.contains("someone") && !json.contains("example"),
            "{json}"
        );
        assert!(parse_delivery(&Value::Null).is_none());
    }

    #[test]
    fn gate_marks_and_connected_steps() {
        let lp = builtin();
        let mut r = run([D, D, D, D, D, D, D, P]);
        r.delivery = Some(RunDelivery {
            step: "gate-accept".into(),
            round: 2,
            gates: vec![GateRecord {
                step: "gate-develop".into(),
                decision: GateDecision::Approved,
                at: None,
            }],
        });
        let marks = gate_marks(&lp, &r, place(&lp, &r));
        assert_eq!(
            marks,
            [
                (1, GateDecision::Approved),
                (2, GateDecision::Waiting),
                (3, GateDecision::Unknown)
            ]
        );
        let c = connected(&lp);
        let on = |id: &str| c[lp.steps.iter().position(|s| s.id == id).unwrap()];
        assert!(on("analysis") && on("review") && on("ready") && on("deploy-test"));
        assert!(!on("intake") && !on("gate-develop") && !on("gate-release") && !on("live"));
    }
}
