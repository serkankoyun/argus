//! Combines several sources (local + remote hosts) into one snapshot.

use super::remote::RemoteSource;
use super::{Control, Notice, Source};
use crate::model::*;

pub struct MultiSource {
    sources: Vec<Box<dyn Source>>,
    metrics: Metrics,
    last: Option<(Millis, u64, f64)>,
    /// Ask remote hosts (also those added with `:connect`) for todo items.
    remote_todos: bool,
    /// Show the (masked) Claude account of remote hosts.
    account: bool,
    /// Ask remote hosts (also those added with `:connect`) for their intel summary.
    remote_intel: bool,
}

impl MultiSource {
    pub fn new(
        sources: Vec<Box<dyn Source>>,
        remote_todos: bool,
        account: bool,
        remote_intel: bool,
    ) -> Self {
        Self {
            sources,
            metrics: Metrics::default(),
            last: None,
            remote_todos,
            account,
            remote_intel,
        }
    }
}

/// The one intel summary shown for several hosts: one with data first, then
/// the newest `generatedAt`; on a tie the earlier source (the local machine
/// comes first).
pub fn pick_intel(feeds: impl IntoIterator<Item = IntelFeed>) -> Option<IntelFeed> {
    let rank = |f: &IntelFeed| {
        (
            f.data.is_some(),
            f.data.as_ref().map_or(0, |d| d.generated_at),
        )
    };
    let mut best: Option<IntelFeed> = None;
    for f in feeds {
        if best.as_ref().is_none_or(|b| rank(&f) > rank(b)) {
            best = Some(f);
        }
    }
    best
}

impl Source for MultiSource {
    fn poll(&mut self) -> Snapshot {
        let now = now_millis();
        let mut out = Snapshot {
            taken_at: now,
            ..Default::default()
        };
        let mut sources = Vec::new();
        let mut intel = Vec::new();
        for s in &mut self.sources {
            let snap = s.poll();
            sources.push(snap.source.clone());
            out.hosts.extend(snap.hosts);
            out.agents.extend(snap.agents);
            out.messages.extend(snap.messages);
            out.tools.extend(snap.tools);
            out.tasks.extend(snap.tasks);
            out.runs.extend(snap.runs);
            out.team_roles.extend(snap.team_roles);
            out.team_labels.extend(snap.team_labels);
            out.warnings.extend(snap.warnings);
            // Merged by hand: `..Default` above would silently drop new fields.
            out.todos.extend(snap.todos);
            intel.extend(snap.intel);
            // The first host with its own, non-empty loop definition wins.
            if out.delivery_loop.is_none() {
                out.delivery_loop = snap.delivery_loop.filter(|l| !l.steps.is_empty());
            }
        }
        out.intel = pick_intel(intel);
        // With remote hosts, hide the local machine when it has no agents of its own.
        if self.sources.len() > 1 {
            let agents = &out.agents;
            out.hosts
                .retain(|h| h.region != "local" || agents.iter().any(|a| a.host == h.name));
        }
        out.messages.sort_by_key(|m| m.ts);
        out.tools.sort_by_key(|t| t.ts);
        out.agents
            .sort_by_key(|a| std::cmp::Reverse(a.last_activity));
        super::claude::update_metrics(&mut self.metrics, &mut self.last, &out, now);
        out.metrics = self.metrics.clone();
        out.source = sources.join(" + ");
        out
    }

    fn owns(&self, agent: &str) -> bool {
        self.sources.iter().any(|s| s.owns(agent))
    }

    fn control(&mut self, c: &Control) -> Notice {
        match c {
            Control::AddHost(target) => {
                self.sources.push(Box::new(RemoteSource::new(
                    target.clone(),
                    self.remote_todos,
                    self.account,
                    self.remote_intel,
                )));
                Ok(format!("connecting to {target}"))
            }
            Control::Decide { agent, .. } | Control::Resume { agent, .. } => {
                match self.sources.iter_mut().find(|s| s.owns(agent)) {
                    Some(s) => s.control(c),
                    None => Err("unknown agent".into()),
                }
            }
            Control::Run { host, .. } => {
                let target = match host {
                    None => self.sources.first_mut(),
                    Some(h) => self
                        .sources
                        .iter_mut()
                        .find(|s| s.host().as_deref() == Some(h.as_str())),
                };
                match target {
                    Some(s) => s.control(c),
                    None => Err("unknown host".into()),
                }
            }
        }
    }
}

#[cfg(test)]
mod pick_tests;
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_summary_for_many_hosts() {
        let feed = |host: &str, generated: Option<Millis>| IntelFeed {
            host: host.into(),
            data: generated.map(|g| Intel {
                generated_at: g,
                ..Default::default()
            }),
            ..Default::default()
        };
        // (candidates in source order, chosen host)
        let cases = [
            (vec![], None),
            (vec![feed("local", None)], Some("local")),
            (vec![feed("local", None), feed("r1", Some(5))], Some("r1")),
            (
                vec![feed("local", Some(5)), feed("r1", Some(9))],
                Some("r1"),
            ),
            (
                vec![feed("local", Some(9)), feed("r1", Some(5))],
                Some("local"),
            ),
            (
                vec![feed("local", Some(5)), feed("r1", Some(5))],
                Some("local"),
            ),
            (vec![feed("r1", None), feed("r2", None)], Some("r1")),
        ];
        let wrong: Vec<_> = cases
            .into_iter()
            .enumerate()
            .filter(|(_, (c, want))| pick_intel(c.clone()).map(|f| f.host).as_deref() != *want)
            .map(|(n, _)| n)
            .collect();
        assert!(wrong.is_empty(), "cases {wrong:?}");
    }
}
