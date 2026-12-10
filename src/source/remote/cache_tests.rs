//! The intel cache of `RemoteSource` and the receiving side of a remote
//! frame, without SSH: the source is built around its shared state directly.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::*;
use crate::source::intel::{MAX_LABEL, MAX_LIST, MAX_TEXT};

fn feed(seq: u64, subject: &str) -> IntelFeed {
    IntelFeed {
        host: "r1".into(),
        fetched_at: 5,
        seq,
        error: None,
        data: Some(Intel {
            generated_at: 9,
            open: vec![Finding {
                id: "f-1".into(),
                severity: Severity::Critical,
                subject: subject.into(),
                ..Default::default()
            }],
            ..Default::default()
        }),
    }
}

/// A live remote whose last frame carried `latest_intel` and whose cache holds
/// `cached`; the second tuple member is the shared state for later changes.
fn source(
    ask: bool,
    cached: Option<IntelFeed>,
    latest_intel: Option<IntelFeed>,
) -> (RemoteSource, Arc<Mutex<Shared>>) {
    let latest = Snapshot {
        source: "ssh".into(),
        intel: latest_intel,
        ..Default::default()
    };
    let shared = Arc::new(Mutex::new(Shared {
        latest: Some(latest),
        intel: cached,
        state: LinkState::Live,
        rtt_ms: Some(3),
        last_frame: Some(Instant::now()),
    }));
    let src = RemoteSource {
        target: "demo-remote".into(),
        shared: shared.clone(),
        todos: false,
        account: true,
        intel: ask,
    };
    (src, shared)
}

#[test]
fn poll_serves_the_cached_summary_only_when_asked() {
    // (asked, cache, intel left in the last frame, expected seq)
    let cases = [
        (false, Some(feed(1, "a")), None, None),
        // A frame that still carries intel is not trusted when not asked.
        (false, None, Some(feed(2, "b")), None),
        (false, Some(feed(1, "a")), Some(feed(2, "b")), None),
        (true, None, None, None),
        (true, Some(feed(1, "a")), None, Some(1)),
        // The cache wins over whatever sits in the stored frame.
        (true, Some(feed(1, "a")), Some(feed(7, "z")), Some(1)),
        (true, None, Some(feed(7, "z")), None),
    ];
    let wrong: Vec<_> = cases
        .iter()
        .enumerate()
        .filter(|(_, (ask, cached, latest, want))| {
            let (mut s, _) = source(*ask, cached.clone(), latest.clone());
            s.poll().intel.map(|f| f.seq) != *want
        })
        .map(|(n, _)| n)
        .collect();
    assert!(wrong.is_empty(), "cases {wrong:?}");
}

#[test]
fn cache_survives_frames_without_intel_and_is_replaced_by_a_newer_fetch() {
    let (mut s, shared) = source(true, Some(feed(1, "first")), None);
    // Several polls (several frames without intel) keep serving the same feed.
    for _ in 0..3 {
        let got = s.poll().intel.expect("cached");
        assert_eq!(
            (got.seq, got.data.unwrap().open[0].subject.as_str()),
            (1, "first")
        );
    }
    // The frame loop stores a newer feed; the next poll shows it.
    shared.lock().unwrap().intel = Some(feed(2, "second"));
    let got = s.poll().intel.unwrap();
    assert_eq!(got.seq, 2);
    // The caller's copy is its own: changing it does not touch the cache.
    let mut mine = s.poll();
    mine.intel.as_mut().unwrap().data = None;
    assert!(s.poll().intel.unwrap().data.is_some());
    // The rest of the snapshot is still served (the cache is not the only thing).
    assert_eq!(s.poll().source, "ssh");
}

#[test]
fn poll_survives_a_poisoned_lock() {
    let (mut s, shared) = source(true, Some(feed(1, "a")), None);
    let sh = shared.clone();
    let _ = std::thread::spawn(move || {
        let _g = sh.lock().unwrap();
        panic!("poison the lock");
    })
    .join();
    assert!(shared.lock().is_err(), "the lock should be poisoned");
    assert_eq!(s.poll().intel.map(|f| f.seq), Some(1));
}

fn frame_line(snap: Snapshot) -> String {
    serde_json::to_string(&Frame {
        v: PROTOCOL,
        snapshot: snap,
    })
    .unwrap()
}

/// What the receiving side does with intel it did not ask for, and how it
/// re-cleans intel it did ask for: every path ends in a bounded, clean feed.
#[test]
fn frames_are_reduced_to_what_was_asked_and_cleaned_again() {
    let esc = "\u{1b}[2J\u{202E}\u{200B}";
    // Fields a hostile remote sends: bad ids, ESC text, an error that is not a code.
    let mut hostile = feed(3, &format!("{esc}subject{}", "x".repeat(500)));
    hostile.host = format!("{esc}{}", "h".repeat(200));
    hostile.error = Some(format!("{esc} details; rm -rf"));
    {
        let d = hostile.data.as_mut().unwrap();
        let item = d.open[0].clone();
        d.open = (0..70)
            .map(|n| Finding {
                id: format!("f-{n}"),
                ..item.clone()
            })
            .chain(
                ["bad id", "", "a/b", "ü", &"i".repeat(65)].map(|id| Finding {
                    id: id.into(),
                    ..item.clone()
                }),
            )
            .collect();
        d.open[0].project = format!("{esc}proj");
        d.open[0].rule = format!("{esc}rule");
        d.alarms = vec![
            IntelAlarm {
                at: 1,
                rule: "no good".into(),
                project: format!("{esc}p"),
                ..Default::default()
            };
            30
        ];
    }
    let line = frame_line(Snapshot {
        intel: Some(hostile),
        ..Default::default()
    });
    // Not asked for: dropped on arrival, whatever else is on.
    for (todos, account) in [(false, false), (false, true), (true, false), (true, true)] {
        let f = decode_frame(&line, todos, account, false).unwrap();
        assert!(
            f.snapshot.intel.is_none(),
            "todos={todos} account={account}"
        );
        assert_eq!(f.v, PROTOCOL);
    }
    // Asked for: cleaned again.
    let f = decode_frame(&line, false, true, true).unwrap();
    let feed = f.snapshot.intel.expect("asked for");
    assert!(feed.host.chars().count() <= MAX_LABEL && !feed.host.contains('\u{1b}'));
    assert!(feed.host.starts_with("[2J"), "{:?}", feed.host);
    assert_eq!(feed.error.as_deref(), Some("bad-json"));
    let d = feed.data.unwrap();
    assert_eq!(d.open.len(), MAX_LIST);
    // 5 bad ids, 20 findings over the cap (70 valid) and 10 alarms over theirs (30 sent).
    assert_eq!(d.dropped, 5 + (70 - MAX_LIST as u32) + 10);
    assert!(d.open.iter().all(|f| f.subject.chars().count() <= MAX_TEXT));
    assert!(d.open.iter().all(|f| !f.subject.contains('\u{1b}')));
    assert!(d.open.iter().all(|f| !f.project.contains('\u{1b}')));
    assert!(d.open.iter().all(|f| f.rule.is_empty()));
    assert_eq!(d.alarms.len(), crate::source::intel::MAX_ALARMS);
    assert!(d
        .alarms
        .iter()
        .all(|a| a.rule.is_empty() && !a.project.contains('\u{1b}')));
    // Cleaning is a fixed point: a second pass (a relay) changes nothing.
    let mut again = d.clone();
    crate::source::intel::clean(&mut again);
    assert_eq!(again, d);
}

/// A line that is not a frame is an error for that line only; it never turns
/// into a half-read intel summary.
#[test]
fn broken_lines_never_yield_intel() {
    let good = frame_line(Snapshot {
        intel: Some(feed(1, "ok")),
        ..Default::default()
    });
    let cut = &good[..good.len() / 2];
    let cases = [
        "",
        "not json",
        "{}",
        r#"{"v":1}"#,
        r#"{"v":1,"snapshot":{"intel":"x"}}"#,
        r#"{"v":1,"snapshot":{"intel":{"seq":"x"}}}"#,
        cut,
    ];
    let wrong: Vec<_> = cases
        .iter()
        .filter(|l| decode_frame(l, true, true, true).is_ok_and(|f| f.snapshot.intel.is_some()))
        .collect();
    assert!(wrong.is_empty(), "{wrong:?}");
    // The intact line is accepted, so the rows above fail for their own reason.
    assert!(decode_frame(&good, false, true, true)
        .unwrap()
        .snapshot
        .intel
        .is_some());
}
