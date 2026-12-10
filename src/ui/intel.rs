//! Intel view (`i`): the orchestrator's intel summary, read only. Header with
//! state tags, one summary line, then open findings, decisions, readiness,
//! alarms and radar; two columns from 100 columns up, one below.

use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::Frame;

use super::common::*;
use crate::app::{App, View};
use crate::model::{Intel, IntelFeed, Kpi, Millis, Severity};
use crate::source::intel::{critical_alarms, is_stale, ledger_broken};

/// Width from which the sections sit in two columns.
const TWO_COLUMNS: u16 = 100;
/// Rows a section shows before `+n more`.
const MAX_FINDINGS: usize = 12;
const MAX_ROWS: usize = 6;

type Seg = (String, Style);

pub fn draw(frame: &mut Frame, area: Rect, app: &App) {
    let block = pane(app.view_name(View::Intel), true);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let buf = frame.buffer_mut();
    let lines = match app.full.intel.as_ref() {
        Some(feed) => match &feed.data {
            Some(data) => return draw_intel(buf, inner, app, feed, data),
            None => vec![vec![(no_data(app, feed), Style::new().fg(AMBER))]],
        },
        None if !app.intel_enabled => vec![vec![(app.i18n.t("intel-off"), dim())]],
        None => vec![vec![(app.i18n.t("intel-waiting"), dim())]],
    };
    for (y, l) in (inner.y..).zip(lines.iter()) {
        write_line(buf, inner, inner.x, y, inner.width, l);
    }
}

/// Why there is no summary, from the error code only.
fn no_data(app: &App, feed: &IntelFeed) -> String {
    let code = feed.error.as_deref().unwrap_or("");
    app.i18n
        .t_args("intel-none", &[("why", reason(app, code).as_str())])
}

fn reason(app: &App, code: &str) -> String {
    match code {
        "not-found" | "cmd-invalid" | "timeout" | "too-large" | "bad-json" | "version" | "exit"
        | "spawn" => app.i18n.t(&format!("intel-err-{code}")),
        other => app.i18n.t_args("intel-err-other", &[("code", other)]),
    }
}

fn dim() -> Style {
    Style::new().fg(DIM)
}

fn sev_style(s: Severity) -> Style {
    let c: Color = match s {
        Severity::Critical => RED,
        Severity::High => AMBER,
        Severity::Medium => CYAN,
        Severity::Low | Severity::Unknown => DIM,
    };
    Style::new().fg(c)
}

fn sev_glyph(s: Severity) -> &'static str {
    match s {
        Severity::Critical => "✗",
        Severity::High => "▲",
        Severity::Medium => "●",
        Severity::Low => "○",
        Severity::Unknown => "?",
    }
}

fn ago(app: &App, ts: Millis) -> String {
    if ts <= 0 {
        return "—".into();
    }
    duration(((app.now - ts) / 1000).max(0) as u64)
}

/// A number without needless decimals; `—` when missing.
fn num(v: Option<f64>) -> String {
    match v {
        Some(x) if x.fract() == 0.0 && x.abs() < 1e15 => format!("{}", x as i64),
        Some(x) => format!("{x:.2}"),
        None => "—".into(),
    }
}

/// A 0-1 share as a percentage; `—` when missing.
fn pct(v: Option<f64>) -> String {
    v.map_or("—".into(), |x| format!("{:.0}%", x * 100.0))
}

fn split(v: Option<[u64; 3]>) -> String {
    v.map_or("—".into(), |[a, b, c]| format!("{a}/{b}/{c}"))
}

fn count(v: Option<u64>) -> String {
    v.map_or("—".into(), |n| n.to_string())
}

fn check(v: Option<bool>) -> &'static str {
    match v {
        Some(true) => "✓",
        Some(false) => "✗",
        None => "—",
    }
}

/// Writes segments from (x, y), clipped to `w` columns and the area.
fn write_line(buf: &mut ratatui::buffer::Buffer, area: Rect, x: u16, y: u16, w: u16, segs: &[Seg]) {
    if y >= area.y + area.height {
        return;
    }
    let end = x.saturating_add(w).min(area.x + area.width);
    let mut cx = x;
    for (text, style) in segs {
        if cx >= end {
            break;
        }
        let room = (end - cx) as usize;
        put(
            buf,
            Rect::new(cx, y, (end - cx).max(1), 1),
            cx,
            y,
            trunc(text, room),
            *style,
        );
        cx = cx.saturating_add(ratatui::text::Line::raw(trunc(text, room)).width() as u16);
    }
}

fn header(app: &App, feed: &IntelFeed, i: &Intel) -> Vec<Seg> {
    let t = &app.i18n;
    let mut segs: Vec<Seg> = vec![
        (app.view_name(View::Intel), bold().fg(ACCENT)),
        (" · ".into(), dim()),
        (feed.host.clone(), Style::new().fg(CYAN)),
        (" · ".into(), dim()),
        (
            if i.generated_at > 0 {
                t.t_args(
                    "intel-generated",
                    &[("t", ago(app, i.generated_at).as_str())],
                )
            } else {
                "—".into()
            },
            dim(),
        ),
    ];
    let mut tag = |key: &str, color: Color| {
        segs.push((format!("  [{}]", t.t(key)), Style::new().fg(color)));
    };
    if i.shadow {
        tag("tag-shadow", PURPLE);
    }
    if i.stopped {
        tag("tag-stopped", RED);
    }
    if is_stale(i, app.now) {
        tag("tag-stale", AMBER);
    }
    if ledger_broken(i) {
        tag("tag-ledger", RED);
    }
    if i.truncated {
        tag("tag-truncated", DIM);
    }
    if i.dropped > 0 {
        segs.push((
            format!(
                "  [{}]",
                t.t_args("tag-dropped", &[("n", i.dropped.to_string().as_str())])
            ),
            dim(),
        ));
    }
    if let Some(code) = &feed.error {
        segs.push((
            format!(
                "  {}",
                t.t_args("intel-fetch-failed", &[("code", code.as_str())])
            ),
            Style::new().fg(AMBER),
        ));
    }
    segs
}

fn summary(app: &App, i: &Intel) -> Vec<Seg> {
    let t = &app.i18n;
    let d = &i.digest;
    let open = d.open_count.unwrap_or(i.open.len() as u64);
    let kpi = |key: &str, k: &Kpi, ratio: bool| {
        let f = if ratio { pct } else { num };
        t.t_args(
            key,
            &[
                ("value", f(k.value).as_str()),
                ("target", f(k.target).as_str()),
            ],
        )
    };
    let k1_over = matches!((d.k1.value, d.k1.target), (Some(v), Some(g)) if v > g);
    let sep = || (" · ".to_string(), dim());
    vec![
        (
            t.t_args("intel-open", &[("n", open.to_string().as_str())]),
            bold().fg(FG),
        ),
        sep(),
        (
            t.t_args(
                "intel-moved",
                &[
                    ("opened", d.opened.to_string().as_str()),
                    ("closed", d.closed.to_string().as_str()),
                ],
            ),
            Style::new().fg(FG),
        ),
        sep(),
        (
            kpi("intel-k1", &d.k1, true),
            Style::new().fg(if k1_over { AMBER } else { FG }),
        ),
        sep(),
        (kpi("intel-k2", &d.k2, false), Style::new().fg(FG)),
        sep(),
        (
            t.t_args(
                "intel-fp",
                &[
                    ("value", pct(d.false_positive.value).as_str()),
                    ("n", count(d.fp_labelled).as_str()),
                ],
            ),
            Style::new().fg(FG),
        ),
        sep(),
        (
            t.t_args(
                "intel-actions",
                &[
                    ("value", count(d.actions).as_str()),
                    ("split", split(d.actions_by).as_str()),
                ],
            ),
            Style::new().fg(FG),
        ),
        sep(),
        (
            t.t_args("intel-inbox", &[("value", count(i.inbox_open).as_str())]),
            Style::new().fg(FG),
        ),
    ]
}

/// A titled list of lines.
struct Section {
    title: String,
    lines: Vec<Vec<Seg>>,
}

fn section(app: &App, key: &str, mut lines: Vec<Vec<Seg>>, total: usize, cap: usize) -> Section {
    if lines.is_empty() {
        lines.push(vec![(app.i18n.t("intel-empty"), dim())]);
    }
    if total > cap {
        lines.push(vec![(
            app.i18n
                .t_args("intel-more", &[("n", (total - cap).to_string().as_str())]),
            dim(),
        )]);
    }
    Section {
        title: app.i18n.t(key),
        lines,
    }
}

fn findings(app: &App, i: &Intel) -> Section {
    let lines = i
        .open
        .iter()
        .take(MAX_FINDINGS)
        .map(|f| {
            let style = if f.muted {
                dim()
            } else {
                sev_style(f.severity)
            };
            let mut l = vec![
                (format!("{} ", sev_glyph(f.severity)), style),
                (
                    format!("{:<9}", trunc(&app.i18n.t(f.severity.key()), 8)),
                    style,
                ),
                (
                    format!("{:<11}", trunc(&f.project, 10)),
                    Style::new().fg(CYAN),
                ),
                (
                    format!("{:<15}", trunc(&f.rule, 14)),
                    Style::new().fg(PURPLE),
                ),
                (format!("{:>6} ", ago(app, f.last_seen)), dim()),
                (
                    f.subject.clone(),
                    Style::new().fg(if f.muted { DIM } else { FG }),
                ),
            ];
            if f.count > 1 {
                l.push((format!(" ×{}", f.count), dim()));
            }
            if f.muted {
                l.push((format!(" ({})", app.i18n.t("intel-muted")), dim()));
            }
            l
        })
        .collect();
    section(
        app,
        "pane-intel-findings",
        lines,
        i.open.len(),
        MAX_FINDINGS,
    )
}

fn decisions(app: &App, i: &Intel) -> Section {
    let d = &i.digest.decisions;
    let lines = d
        .iter()
        .take(MAX_ROWS)
        .map(|x| {
            vec![
                ("► ".to_string(), Style::new().fg(AMBER)),
                (format!("{:<9}", trunc(&x.id, 8)), Style::new().fg(PURPLE)),
                (
                    format!("{:<11}", trunc(&x.project, 10)),
                    Style::new().fg(CYAN),
                ),
                (format!("{:>6} ", ago(app, x.since)), dim()),
                (x.subject.clone(), Style::new().fg(FG)),
            ]
        })
        .collect();
    section(app, "pane-intel-decisions", lines, d.len(), MAX_ROWS)
}

fn readiness(app: &App, i: &Intel) -> Section {
    let mut lines = Vec::new();
    if !i.readiness.is_empty() {
        let mut row = Vec::new();
        for r in &i.readiness {
            let (g, c) = if r.ok { ("✓", GREEN) } else { ("✗", RED) };
            row.push((format!("{} {g}  ", r.id), Style::new().fg(c)));
        }
        lines.push(row);
        for r in i.readiness.iter().filter(|r| !r.ok) {
            lines.push(vec![
                (format!("{} ", r.id), Style::new().fg(RED)),
                (
                    if r.code.is_empty() {
                        "—".to_string()
                    } else {
                        r.code.clone()
                    },
                    Style::new().fg(FG),
                ),
            ]);
        }
    }
    let n = lines.len();
    section(app, "pane-intel-readiness", lines, n, n)
}

fn alarms(app: &App, i: &Intel) -> Section {
    let recent: Vec<_> = i
        .alarms
        .iter()
        .filter(|a| a.at > 0 && app.now - a.at <= crate::source::intel::ALARM_WINDOW)
        .collect();
    let lines = recent
        .iter()
        .take(MAX_ROWS)
        .map(|a| {
            let style = sev_style(a.severity);
            let mut l = vec![
                (format!("{} ", clock(a.at)), dim()),
                (format!("{} ", sev_glyph(a.severity)), style),
                (
                    format!("{:<9}", trunc(&app.i18n.t(a.severity.key()), 8)),
                    style,
                ),
                (
                    format!(
                        "{:<15}",
                        trunc(if a.rule.is_empty() { "—" } else { &a.rule }, 14)
                    ),
                    Style::new().fg(PURPLE),
                ),
                (a.project.clone(), Style::new().fg(CYAN)),
            ];
            if let Some(n) = a.count.filter(|n| *n > 1) {
                l.push((format!(" ×{n}"), dim()));
            }
            l
        })
        .collect();
    section(app, "pane-intel-alarms", lines, recent.len(), MAX_ROWS)
}

fn radar(app: &App, i: &Intel) -> Section {
    let r = &i.radar;
    let mut lines = vec![vec![(
        app.i18n.t_args(
            "intel-radar-line",
            &[
                (
                    "items",
                    count(r.item_count.or(Some(r.items.len() as u64))).as_str(),
                ),
                ("day", count(r.last24h).as_str()),
                ("config", check(r.config_ok)),
                ("state", check(r.state_ok)),
            ],
        ),
        dim(),
    )]];
    for x in r.items.iter().take(MAX_ROWS) {
        let mut l = vec![
            (format!("{:<11}", trunc(&x.date, 10)), dim()),
            (
                format!("{:<15}", trunc(&x.source, 14)),
                Style::new().fg(CYAN),
            ),
            (format!("{:<9}", trunc(&x.version, 8)), Style::new().fg(FG)),
            (format!("{:>5} ", pct(x.relevance)), Style::new().fg(GREEN)),
        ];
        if !x.topics.is_empty() {
            l.push((x.topics.join(", "), Style::new().fg(PURPLE)));
        }
        lines.push(l);
    }
    let shown = lines.len();
    section(app, "pane-intel-radar", lines, r.items.len() + 1, shown)
}

/// Draws sections one under the other from `y`; returns the next free row.
fn draw_sections(
    buf: &mut ratatui::buffer::Buffer,
    area: Rect,
    x: u16,
    mut y: u16,
    w: u16,
    sections: &[Section],
) -> u16 {
    let bottom = area.y + area.height;
    for s in sections {
        if y >= bottom {
            break;
        }
        write_line(buf, area, x, y, w, &[(s.title.clone(), bold().fg(ACCENT))]);
        y += 1;
        for l in &s.lines {
            if y >= bottom {
                break;
            }
            write_line(buf, area, x, y, w, l);
            y += 1;
        }
        y += 1;
    }
    y
}

fn draw_intel(
    buf: &mut ratatui::buffer::Buffer,
    area: Rect,
    app: &App,
    feed: &IntelFeed,
    i: &Intel,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    write_line(buf, area, area.x, area.y, area.width, &header(app, feed, i));
    write_line(buf, area, area.x, area.y + 1, area.width, &summary(app, i));
    let top = area.y + 3;
    if area.width >= TWO_COLUMNS {
        let left_w = area.width * 3 / 5;
        let right_x = area.x + left_w + 2;
        let right_w = area.width.saturating_sub(left_w + 2);
        draw_sections(
            buf,
            area,
            area.x,
            top,
            left_w,
            &[findings(app, i), decisions(app, i)],
        );
        draw_sections(
            buf,
            area,
            right_x,
            top,
            right_w,
            &[readiness(app, i), alarms(app, i), radar(app, i)],
        );
    } else {
        draw_sections(
            buf,
            area,
            area.x,
            top,
            area.width,
            &[
                findings(app, i),
                alarms(app, i),
                readiness(app, i),
                decisions(app, i),
                radar(app, i),
            ],
        );
    }
}

/// Number of critical alarms of the last 24 hours (for the header chip).
pub fn critical_count(app: &App) -> usize {
    app.full
        .intel
        .as_ref()
        .and_then(|f| f.data.as_ref())
        .map_or(0, |d| critical_alarms(d, app.now).len())
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::Terminal;

    use super::*;
    use crate::i18n::I18n;
    use crate::model::*;
    use crate::source::Channels;

    const FIXTURE: &str = include_str!("../../tests/fixtures/intel/summary-v1.json");

    fn fixture() -> Intel {
        crate::source::intel::parse(FIXTURE.as_bytes()).unwrap()
    }

    fn feed(data: Option<Intel>, error: Option<&str>) -> IntelFeed {
        IntelFeed {
            host: "demo-host".into(),
            fetched_at: 1,
            seq: 1,
            error: error.map(str::to_string),
            data,
        }
    }

    /// An app showing `intel`, with the clock `after` ms past its freshness mark.
    fn app(intel: Option<IntelFeed>, lang: &str, after: Millis) -> App {
        let (snap_tx, snap_rx) = mpsc::channel();
        let (ctl_tx, _ctl_rx) = mpsc::channel();
        let (_note_tx, note_rx) = mpsc::channel();
        let at = fixture().freshness.at;
        snap_tx
            .send(Snapshot {
                taken_at: at,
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
        app.now = at + after;
        app
    }

    fn screen(app: &App, w: u16, h: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| super::super::draw(f, app)).unwrap();
        let buf = terminal.backend().buffer();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>() + "\n")
            .collect()
    }

    fn row_of(s: &str, text: &str) -> usize {
        s.lines()
            .position(|l| l.contains(text))
            .unwrap_or_else(|| panic!("{text} missing:\n{s}"))
    }

    #[test]
    fn shows_every_section_in_order() {
        for lang in ["en", "tr"] {
            let app = app(Some(feed(Some(fixture()), None)), lang, 5 * 60_000);
            let s = screen(&app, 200, 60);
            for key in [
                "pane-intel-findings",
                "pane-intel-decisions",
                "pane-intel-readiness",
                "pane-intel-alarms",
                "pane-intel-radar",
                "tag-shadow",
            ] {
                assert!(s.contains(&app.i18n.t(key)), "{lang} {key}:\n{s}");
            }
            assert!(s.contains("demo-host"), "{s}");
            assert!(!s.contains(&app.i18n.t("tag-stale")), "{s}");
            // Most severe first, then the most recent.
            let rows: Vec<usize> = [
                "Example critical finding",
                "Example finding one",
                "Example finding four",
                "Example finding two",
            ]
            .iter()
            .map(|t| row_of(&s, t))
            .collect();
            assert!(rows.windows(2).all(|w| w[0] < w[1]), "{rows:?}\n{s}");
            assert!(s.contains("K1 25% / 20%"), "{s}");
            assert!(s.contains("K2 1 / 0"), "{s}");
            assert!(s.contains("R3 ✗") && s.contains("missing-config"), "{s}");
            assert!(s.contains("Approve the example rule threshold"), "{s}");
            assert!(s.contains("release, cli"), "{s}");
            assert!(
                !s.contains("example.com"),
                "radar links are not shown:\n{s}"
            );
        }
    }

    #[test]
    fn stale_and_ledger_tags() {
        // (minutes after the freshness mark, ledger ok, stale tag, ledger tag)
        let cases = [
            (29, true, false, false),
            (31, true, true, false),
            (1, false, true, true),
        ];
        for (min, ok, stale, ledger) in cases {
            let mut i = fixture();
            i.freshness.ledger_ok = Some(ok);
            let app = app(Some(feed(Some(i), None)), "en", min * 60_000);
            let top = screen(&app, 200, 8);
            assert_eq!(top.contains("[stale]"), stale, "{min} {ok}:\n{top}");
            assert_eq!(
                top.contains("[ledger broken]"),
                ledger,
                "{min} {ok}:\n{top}"
            );
        }
        // A failed fetch keeps the previous summary and says so with the code.
        let app = app(Some(feed(Some(fixture()), Some("timeout"))), "en", 0);
        let s = screen(&app, 200, 8);
        assert!(s.contains("last fetch failed (timeout)"), "{s}");
    }

    #[test]
    fn missing_values_show_a_dash_and_no_data_says_why() {
        let bare = Intel {
            generated_at: fixture().generated_at,
            ..Default::default()
        };
        let s = screen(&app(Some(feed(Some(bare), None)), "en", 0), 160, 20);
        assert!(s.contains("K1 — / —") && s.contains("FP —"), "{s}");
        assert!(s.contains("actions —") && s.contains("inbox —"), "{s}");
        let s = screen(&app(Some(feed(None, Some("not-found"))), "en", 0), 160, 10);
        assert!(
            s.contains(
                "No intel data: `orchestra` not found (ARGUS_INTEL_CMD, see Troubleshooting)"
            ),
            "{s}"
        );
        let s = screen(&app(Some(feed(None, Some("weird-code"))), "en", 0), 160, 10);
        assert!(s.contains("the command failed (weird-code)"), "{s}");
        let mut off = app(None, "en", 0);
        off.intel_enabled = false;
        assert!(screen(&off, 120, 10).contains("Intel is off (--no-intel)."));
        assert!(screen(&app(None, "en", 0), 120, 10).contains("Waiting for the first"));
    }

    /// The largest summary the caps allow.
    fn largest() -> Intel {
        let long = "w".repeat(120);
        let mut i = fixture();
        i.open = (0..50)
            .map(|n| Finding {
                id: format!("f-{n}"),
                rule: "r".repeat(64),
                severity: Severity::Critical,
                project: "p".repeat(40),
                subject: long.clone(),
                count: 9,
                ..Default::default()
            })
            .collect();
        i.alarms = (0..20)
            .map(|n| IntelAlarm {
                at: i.freshness.at - n,
                rule: "a".repeat(64),
                severity: Severity::Critical,
                project: "p".repeat(40),
                count: Some(3),
            })
            .collect();
        i.digest.decisions = (0..20)
            .map(|n| Decision {
                id: format!("d-{n}"),
                subject: long.clone(),
                ..Default::default()
            })
            .collect();
        i.readiness = (0..16)
            .map(|n| Readiness {
                id: format!("R{n}"),
                ok: n % 2 == 0,
                code: "c".repeat(64),
            })
            .collect();
        i.radar.items = (0..50)
            .map(|n| RadarItem {
                id: format!("rd-{n}"),
                topics: vec!["t".repeat(24); 8],
                source: "s".repeat(40),
                ..Default::default()
            })
            .collect();
        i
    }

    #[test]
    fn renders_at_every_size_and_keeps_the_top_lines() {
        let data = [
            Some(fixture()),
            Some(Intel::default()),
            Some(largest()),
            None,
        ];
        for d in data {
            for lang in ["en", "tr"] {
                let app = app(Some(feed(d.clone(), None)), lang, 0);
                for (w, h) in [(40, 10), (80, 24), (200, 60), (99, 30), (100, 30), (1, 1)] {
                    let s = screen(&app, w, h);
                    if d.is_some() && w == 40 {
                        // Title, summary and the first rows still show.
                        assert!(s.contains(&app.view_name(View::Intel)), "{s}");
                        assert!(
                            s.contains(
                                &app.i18n
                                    .t_args("intel-open", &[("n", "")])
                                    .trim_end()
                                    .to_string()
                            ),
                            "{s}"
                        );
                    }
                }
            }
        }
        let app = app(Some(feed(Some(largest()), None)), "en", 0);
        let s = screen(&app, 200, 60);
        assert!(s.contains("+38 more"), "{s}");
    }

    #[test]
    fn keys_tabs_and_title() {
        let mut a = app(None, "en", 0);
        let press = |a: &mut App, code| a.on_key(KeyEvent::new(code, KeyModifiers::NONE));
        a.view = View::Overview;
        press(&mut a, KeyCode::Char('i'));
        assert_eq!(a.view, View::Intel);
        a.view = View::Overview;
        a.input = Some(":view intel".into());
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.view, View::Intel);
        // F12 stays History; Tab visits all 15 views and comes back.
        press(&mut a, KeyCode::F(12));
        assert_eq!(a.view, View::History);
        a.view = View::Overview;
        let mut seen = vec![];
        for _ in 0..View::ALL.len() {
            press(&mut a, KeyCode::Tab);
            seen.push(a.view);
        }
        assert_eq!(seen.len(), 15);
        assert_eq!(seen[12], View::Intel);
        assert_eq!(a.view, View::Overview);
        for w in [40u16, 80, 120] {
            let titles = super::super::tab_titles(&a, w);
            assert_eq!(titles.len(), 15);
            assert!(
                super::super::tabs_width(&titles) <= w as usize || w < 60,
                "{w}"
            );
            assert!(titles[13].starts_with('i'), "{titles:?}");
        }
        // A custom tab name is cleaned, capped and used everywhere.
        let cases = [
            (None, None),
            (Some(""), None),
            (Some(" \u{1b}[31m "), Some("[31m")),
            (Some("Ops"), Some("Ops")),
            (Some("\u{202E}Ops\u{200B}"), Some("Ops")),
            (Some("A very long intel tab name"), Some("A very long int…")),
        ];
        for (raw, want) in cases {
            assert_eq!(crate::app::intel_title(raw).as_deref(), want, "{raw:?}");
        }
        a.intel_title = crate::app::intel_title(Some("Ops"));
        assert!(screen(&a, 200, 4).contains("i Ops"));
        a.view = View::Overview;
        a.input = Some(":view ops".into());
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.view, View::Intel);
    }

    /// §8c signals outside the Intel view: S1 critical alarms (header chip
    /// and Fleet, at most 3 lines then `+n`), S2 broken ledger (Fleet).
    #[test]
    fn critical_alarms_and_broken_ledger_reach_fleet_and_header() {
        let at = fixture().freshness.at;
        let alarm = |sev: Severity, hours: i64| IntelAlarm {
            at: at - hours * 3_600_000,
            rule: "demo-rule-c".into(),
            severity: sev,
            project: "demo".into(),
            count: None,
        };
        // (alarms, ledger ok, header chip, Fleet alarm lines, `+n more`, ledger line)
        let cases = [
            (
                vec![alarm(Severity::Critical, 0)],
                true,
                Some("1 critical"),
                1,
                None,
                false,
            ),
            (
                vec![alarm(Severity::Critical, 24)],
                true,
                Some("1 critical"),
                1,
                None,
                false,
            ),
            (
                vec![alarm(Severity::Critical, 25)],
                true,
                None,
                0,
                None,
                false,
            ),
            (vec![alarm(Severity::High, 0)], true, None, 0, None, false),
            (
                vec![alarm(Severity::Unknown, 0)],
                true,
                None,
                0,
                None,
                false,
            ),
            (
                (0..5).map(|h| alarm(Severity::Critical, h)).collect(),
                true,
                Some("5 critical"),
                3,
                Some("+2 more critical intel alarms"),
                false,
            ),
            (vec![], false, None, 0, None, true),
            (vec![], true, None, 0, None, false),
        ];
        for (n, (alarms, ok, chip, rows, more, ledger)) in cases.into_iter().enumerate() {
            let mut i = fixture();
            i.alarms = alarms;
            i.freshness.ledger_ok = Some(ok);
            let mut a = app(Some(feed(Some(i), None)), "en", 0);
            a.view = View::Fleet;
            let s = screen(&a, 187, 40);
            let head = s.lines().next().unwrap();
            match chip {
                Some(c) => assert!(head.contains(&format!(" · {c}")), "case {n}: {head}"),
                None => assert!(!head.contains("critical"), "case {n}: {head}"),
            }
            let lines = s
                .lines()
                .filter(|l| l.contains("intel: demo-rule-c critical"))
                .count();
            assert_eq!(lines, rows, "case {n}:\n{s}");
            assert_eq!(s.contains("+2 more critical"), more.is_some(), "case {n}");
            assert_eq!(s.contains("intel: audit ledger broken"), ledger, "case {n}");
        }
        // No summary: no chip, no lines.
        let mut a = app(None, "en", 0);
        a.view = View::Fleet;
        let s = screen(&a, 187, 40);
        assert!(!s.contains("intel:") && !s.lines().next().unwrap().contains("critical"));
    }

    /// The demo summary is synthetic, already clean, and every screen agrees
    /// on its critical alarms: header chip, Fleet lines and Intel rows.
    #[test]
    fn demo_intel_is_clean_and_consistent_across_screens() {
        use crate::source::Source;
        for lang in ["en", "tr"] {
            let snap = crate::source::demo::DemoSource::new(lang).poll();
            let feed = snap.intel.clone().expect("demo intel");
            let data = feed.data.clone().unwrap();
            let mut again = data.clone();
            crate::source::intel::clean(&mut again);
            assert_eq!(again, data, "{lang}: clean is a no-op on demo data");
            assert_eq!(data.dropped, 0);
            let mut a = app(Some(feed), lang, 0);
            a.now = data.generated_at + 60_000;
            let critical = critical_alarms(&data, a.now);
            assert_eq!(critical.len(), 1);
            let rule = critical[0].rule.as_str();
            let chip = a.i18n.t_args("header-intel-critical", &[("n", "1")]);
            let fleet_line = a.i18n.t_args("alert-intel-critical", &[("rule", rule)]);
            let sev = a.i18n.t("sev-critical");
            let at = clock(critical[0].at);
            for view in [View::Fleet, View::Intel, View::Overview] {
                a.view = view;
                let s = screen(&a, 200, 50);
                assert!(s.lines().next().unwrap().contains(&chip), "{lang} {view:?}");
                match view {
                    View::Fleet => {
                        assert!(s.contains(&fleet_line) && s.contains(&at), "{lang}:\n{s}")
                    }
                    View::Intel => {
                        let row = s
                            .lines()
                            .find(|l| l.contains(&at))
                            .unwrap_or_else(|| panic!("{lang}:\n{s}"));
                        assert!(row.contains(&sev) && row.contains(rule), "{row}");
                        assert!(!s.contains(&format!("[{}]", a.i18n.t("tag-stale"))));
                    }
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod attack_tests;
