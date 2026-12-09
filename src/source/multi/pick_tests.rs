//! Which host's intel summary the merged snapshot shows, and that the merge
//! keeps it separate from the other hosts' data.

use super::*;
use crate::source::Source;

fn feed(host: &str, generated: Option<Millis>, error: Option<&str>) -> IntelFeed {
    IntelFeed {
        host: host.into(),
        error: error.map(str::to_string),
        data: generated.map(|g| Intel {
            generated_at: g,
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn host_choice_edges() {
    let f = feed;
    // (candidates in source order, chosen host)
    let cases: Vec<(Vec<IntelFeed>, Option<&str>)> = vec![
        // Data of any age beats an error-only feed.
        (
            vec![f("a", None, Some("timeout")), f("b", Some(1), None)],
            Some("b"),
        ),
        (
            vec![f("a", Some(1), None), f("b", None, Some("exit"))],
            Some("a"),
        ),
        // A feed with data and a newer error still counts as data.
        (
            vec![f("a", None, None), f("b", Some(3), Some("timeout"))],
            Some("b"),
        ),
        // generatedAt 0 and negative values are still "data".
        (vec![f("a", None, None), f("b", Some(0), None)], Some("b")),
        (
            vec![f("a", Some(-5), None), f("b", Some(-9), None)],
            Some("a"),
        ),
        (
            vec![f("a", Some(0), None), f("b", Some(-1), None)],
            Some("a"),
        ),
        // Extremes.
        (
            vec![f("a", Some(i64::MAX), None), f("b", Some(1), None)],
            Some("a"),
        ),
        (
            vec![f("a", Some(i64::MIN), None), f("b", Some(i64::MIN), None)],
            Some("a"),
        ),
        // Three-way: newest wins wherever it sits; ties go to the earliest.
        (
            vec![
                f("a", Some(5), None),
                f("b", Some(9), None),
                f("c", Some(7), None),
            ],
            Some("b"),
        ),
        (
            vec![
                f("a", Some(5), None),
                f("b", Some(7), None),
                f("c", Some(9), None),
            ],
            Some("c"),
        ),
        (
            vec![
                f("a", Some(9), None),
                f("b", Some(9), None),
                f("c", Some(9), None),
            ],
            Some("a"),
        ),
        (
            vec![
                f("a", Some(5), None),
                f("b", Some(9), None),
                f("c", Some(9), None),
            ],
            Some("b"),
        ),
        // No data anywhere: the first feed (so its error code is what shows).
        (
            vec![
                f("a", None, Some("not-found")),
                f("b", None, Some("timeout")),
            ],
            Some("a"),
        ),
        (vec![f("only", Some(1), None)], Some("only")),
    ];
    let wrong: Vec<_> = cases
        .into_iter()
        .enumerate()
        .filter(|(_, (c, want))| pick_intel(c.clone()).map(|f| f.host).as_deref() != *want)
        .map(|(n, _)| n)
        .collect();
    assert!(wrong.is_empty(), "cases {wrong:?}");
}

struct Fake(Option<IntelFeed>, &'static str);

impl Source for Fake {
    fn poll(&mut self) -> Snapshot {
        Snapshot {
            source: self.1.into(),
            intel: self.0.clone(),
            ..Default::default()
        }
    }
}

/// Through `MultiSource::poll`: one summary, from the chosen host, and sources
/// without intel (a remote that was not asked) do not hide the local one.
#[test]
fn merged_snapshot_carries_one_summary() {
    let mk = |sources: Vec<Fake>| {
        let boxed: Vec<Box<dyn Source>> = sources
            .into_iter()
            .map(|s| Box::new(s) as Box<dyn Source>)
            .collect();
        MultiSource::new(boxed, false, true, false).poll()
    };
    let none = mk(vec![]);
    assert!(none.intel.is_none());
    let local_only = mk(vec![
        Fake(Some(feed("local", Some(4), None)), "local"),
        Fake(None, "ssh"),
        Fake(None, "ssh"),
    ]);
    assert_eq!(local_only.intel.map(|f| f.host).as_deref(), Some("local"));
    let remote_newer = mk(vec![
        Fake(Some(feed("local", Some(4), None)), "local"),
        Fake(Some(feed("r1", Some(8), None)), "ssh"),
        Fake(Some(feed("r2", Some(6), None)), "ssh"),
    ]);
    assert_eq!(remote_newer.intel.map(|f| f.host).as_deref(), Some("r1"));
    let no_local = mk(vec![
        Fake(None, "local"),
        Fake(Some(feed("r2", Some(6), None)), "ssh"),
    ]);
    assert_eq!(no_local.intel.map(|f| f.host).as_deref(), Some("r2"));
    // Source names are still joined: the intel field did not replace the rest.
    let both = mk(vec![
        Fake(Some(feed("local", Some(4), None)), "local"),
        Fake(None, "ssh"),
    ]);
    assert_eq!(both.source, "local + ssh");
}
