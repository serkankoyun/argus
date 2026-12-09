//! The Intel view with extreme numbers and a hostile tab title: it draws
//! without panic and the screen holds no control characters.

use std::sync::mpsc;

use ratatui::backend::TestBackend;
use ratatui::Terminal;

use super::*;
use crate::i18n::I18n;
use crate::model::*;
use crate::source::text::is_unsafe;
use crate::source::Channels;

const FIXTURE: &str = include_str!("../../../tests/fixtures/intel/summary-v1.json");

fn app(intel: Option<IntelFeed>, lang: &str, now: Millis) -> App {
    let (snap_tx, snap_rx) = mpsc::channel();
    let (ctl_tx, _ctl_rx) = mpsc::channel();
    let (_note_tx, note_rx) = mpsc::channel();
    snap_tx
        .send(Snapshot {
            taken_at: now,
            intel,
            ..Default::default()
        })
        .unwrap();
    let mut app = App::new(
        I18n::new(Some(lang)),
        Channels {
            snapshots: snap_rx,
            controls: ctl_tx,
            notices: note_rx,
        },
        false,
    );
    app.on_tick();
    app.view = View::Intel;
    app.now = now;
    app
}

fn screen(app: &App, w: u16, h: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    terminal.draw(|f| crate::ui::draw(f, app)).unwrap();
    let buf = terminal.backend().buffer();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>() + "\n")
        .collect()
}

#[test]
fn extreme_times_and_counts_render_everywhere() {
    let base = crate::source::intel::parse(FIXTURE.as_bytes()).unwrap();
    let times = [i64::MIN, -1, 0, 1, i64::MAX];
    let mut failures = Vec::new();
    for &t in &times {
        for &now in &[0, 1_800_000_000_000, i64::MAX] {
            let mut i = base.clone();
            i.generated_at = t;
            i.freshness.at = t;
            i.digest.from = t;
            i.digest.to = t;
            i.digest.open_count = Some(u64::MAX);
            i.digest.opened = u32::MAX;
            i.inbox_open = Some(u64::MAX);
            i.dropped = u32::MAX;
            for f in &mut i.open {
                f.first_seen = t;
                f.last_seen = t;
                f.count = u64::MAX;
            }
            for a in &mut i.alarms {
                a.at = t;
                a.count = Some(u64::MAX);
            }
            for r in &mut i.radar.items {
                r.ts = t;
                r.relevance = Some(f64::MAX);
            }
            i.digest.k1.value = Some(f64::MAX);
            i.digest.k1.target = Some(f64::MIN);
            let feed = IntelFeed {
                host: "demo-host".into(),
                seq: u64::MAX,
                fetched_at: t,
                error: None,
                data: Some(i),
            };
            for (w, h) in [(40, 10), (80, 24), (200, 60)] {
                let a = app(Some(feed.clone()), "en", now);
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| screen(&a, w, h)));
                match r {
                    Ok(s) => {
                        if s.lines().any(|l| l.chars().any(is_unsafe)) {
                            failures.push(format!("control char t={t} now={now} {w}x{h}"));
                        }
                    }
                    Err(_) => failures.push(format!("panic t={t} now={now} {w}x{h}")),
                }
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

/// The custom tab title from the environment is cleaned before it is drawn.
#[test]
fn hostile_tab_title_is_drawn_clean() {
    let titles = [
        "\u{1b}[31mAcmeDesk",
        "\u{1b}]0;pwn\u{7}AcmeDesk",
        "Acme\u{202E}Desk",
        &"A".repeat(300),
    ];
    for raw in titles {
        let mut a = app(None, "en", 1_800_000_000_000);
        a.intel_title = crate::app::intel_title(Some(raw));
        for (w, h) in [(80, 24), (200, 50)] {
            let s = screen(&a, w, h);
            assert!(
                !s.lines().any(|l| l.chars().any(is_unsafe)),
                "{raw:?} {w}x{h}"
            );
            // The cleaned title is what shows (positive evidence the tab drew).
            let t = a.intel_title.clone().unwrap();
            assert!(
                s.contains(&t) || w < 100,
                "title {t:?} not on screen at {w}x{h}"
            );
        }
    }
}
