//! Delivery view (`d`): the delivery loop around the agent stages (intake,
//! human gates, deploys, release) drawn as boxes, every run placed on it, and
//! a run table below. The model is [`crate::delivery`]; this module draws it.

use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::Frame;

use super::common::*;
use crate::app::App;
use crate::delivery::{self, DeliveryLoop, GateDecision, Placement, Step, StepKind};
use crate::i18n::I18n;
use crate::model::Run;

/// Box height: border, label, count, border.
const BOX_H: u16 = 4;
/// Columns between boxes in a row (for the arrow).
const GAP: u16 = 2;
const MIN_BOX_W: u16 = 20;
/// Below this width the loop is a plain list.
const MIN_GRID_W: u16 = 40;

/// The loop the view draws: the one read from a file, else the built-in one.
pub fn active_loop(app: &App) -> DeliveryLoop {
    app.snapshot
        .delivery_loop
        .clone()
        .unwrap_or_else(delivery::builtin)
}

/// A step's text: as written in the file, else the translated built-in label.
pub fn step_label(i: &I18n, s: &Step) -> String {
    if s.label.is_empty() {
        i.t(&format!("delivery-step-{}", s.id))
    } else {
        s.label.clone()
    }
}

/// Runs in table order with their placement: runs waiting on a person first,
/// then by how far along the loop they are.
pub fn placed_runs<'a>(lp: &DeliveryLoop, runs: &'a [Run]) -> Vec<(&'a Run, Placement)> {
    let mut v: Vec<(&Run, Placement)> = runs.iter().map(|r| (r, delivery::place(lp, r))).collect();
    let at_gate = |p: &Placement| p.step.is_some_and(|i| lp.steps[i].kind == StepKind::Gate);
    v.sort_by_key(|(r, p)| {
        (
            !at_gate(p),
            std::cmp::Reverse(p.step),
            std::cmp::Reverse(r.updated),
        )
    });
    v
}

/// Grid geometry: boxes per row and box width for an area `width` wide.
fn grid(width: u16, steps: usize) -> (usize, u16) {
    let per_row = ((width + GAP) / (MIN_BOX_W + GAP)).max(1) as usize;
    let per_row = per_row.min(steps.max(1));
    let w = (width + GAP) / per_row as u16 - GAP;
    (per_row, w)
}

/// Height of the loop pane's content for `width` columns.
fn loop_height(width: u16, steps: usize) -> u16 {
    if width < MIN_GRID_W {
        return steps as u16;
    }
    let (per_row, _) = grid(width, steps);
    let rows = steps.div_ceil(per_row) as u16;
    // One connector line between rows.
    rows * (BOX_H + 1) - 1
}

pub fn draw(frame: &mut Frame, area: Rect, app: &App) {
    let lp = active_loop(app);
    let i = &app.i18n;
    let runs = placed_runs(&lp, &app.snapshot.runs);
    let sel = app
        .delivery_sel
        .min(runs.len().saturating_sub(1))
        .min(runs.len());
    let mut counts = vec![0usize; lp.steps.len()];
    for (_, p) in &runs {
        if let Some(s) = p.step {
            counts[s] += 1;
        }
    }
    // Until some run carries a delivery block, steps only those can reach
    // are not connected.
    let any_block = app.snapshot.runs.iter().any(|r| r.delivery.is_some());
    let connected = delivery::connected(&lp);
    let title = if lp.title.is_empty() {
        i.t("delivery-title")
    } else {
        lp.title.clone()
    };
    let content = loop_height(area.width.saturating_sub(2), lp.steps.len());
    // Loop, legend line, borders; the run table gets the rest (at least 5 lines).
    let top_h = (content + 3).min(area.height.saturating_sub(5)).max(3);
    let [top, bottom] =
        Layout::vertical([Constraint::Length(top_h), Constraint::Min(0)]).areas(area);
    let block = pane(title, true);
    let inner = block.inner(top);
    frame.render_widget(block, top);
    let selected_step = runs.get(sel).and_then(|(_, p)| p.step);
    let view = LoopView {
        lp: &lp,
        counts: &counts,
        connected: &connected,
        any_block,
        selected: selected_step,
    };
    let buf = frame.buffer_mut();
    let [map, legend] = Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(inner);
    if map.width < MIN_GRID_W {
        view.draw_list(buf, map, i);
    } else {
        view.draw_grid(buf, map, i);
    }
    draw_legend(buf, legend, &lp, i);
    draw_table(frame, bottom, app, &lp, &runs, sel);
}

struct LoopView<'a> {
    lp: &'a DeliveryLoop,
    counts: &'a [usize],
    connected: &'a [bool],
    any_block: bool,
    selected: Option<usize>,
}

impl LoopView<'_> {
    fn color(&self, s: &Step) -> Color {
        match s.kind {
            StepKind::Gate => AMBER,
            StepKind::Agent => CYAN,
            StepKind::Intake => ACCENT,
            StepKind::Done => GREEN,
            StepKind::Auto => DIM,
        }
    }

    fn not_connected(&self, idx: usize) -> bool {
        !self.any_block && !self.connected[idx] && self.counts[idx] == 0
    }

    fn count_text(&self, i: &I18n, idx: usize) -> String {
        if self.not_connected(idx) {
            return i.t("delivery-not-connected");
        }
        match self.counts[idx] {
            0 => "·".into(),
            n => i.t_args("delivery-runs", &[("n", &n.to_string())]),
        }
    }

    fn draw_grid(&self, buf: &mut Buffer, area: Rect, i: &I18n) {
        let n = self.lp.steps.len();
        let (per_row, w) = grid(area.width, n);
        for (idx, step) in self.lp.steps.iter().enumerate() {
            let row = idx / per_row;
            let pos = idx % per_row;
            // Snake: odd rows run right to left.
            let col = if row % 2 == 0 { pos } else { per_row - 1 - pos };
            let x = area.x + col as u16 * (w + GAP);
            let y = area.y + row as u16 * (BOX_H + 1);
            self.draw_box(buf, area, Rect::new(x, y, w, BOX_H), idx, step, i);
            let last_in_row = pos == per_row - 1 || idx == n - 1;
            if idx + 1 < n && !last_in_row {
                let (ax, arrow) = if row % 2 == 0 {
                    (x + w, "─►")
                } else {
                    (x.saturating_sub(GAP), "◄─")
                };
                put(buf, area, ax, y + 1, arrow, Style::new().fg(BORDER));
            } else if idx + 1 < n {
                // Down to the next row, under this box.
                put(
                    buf,
                    area,
                    x + w / 2,
                    y + BOX_H,
                    "▼",
                    Style::new().fg(BORDER),
                );
            }
        }
    }

    fn draw_box(&self, buf: &mut Buffer, clip: Rect, r: Rect, idx: usize, step: &Step, i: &I18n) {
        let dim = self.not_connected(idx);
        let mut border = Style::new().fg(if dim { BORDER } else { self.color(step) });
        if self.selected == Some(idx) {
            border = border.fg(FG).add_modifier(Modifier::BOLD);
        }
        let inner_w = r.width.saturating_sub(2) as usize;
        let horiz = "─".repeat(inner_w);
        put(buf, clip, r.x, r.y, format!("┌{horiz}┐"), border);
        put(
            buf,
            clip,
            r.x,
            r.y + BOX_H - 1,
            format!("└{horiz}┘"),
            border,
        );
        for dy in 1..BOX_H - 1 {
            put(buf, clip, r.x, r.y + dy, "│", border);
            put(buf, clip, r.x + r.width - 1, r.y + dy, "│", border);
        }
        // Gates carry their title in the top border.
        if step.kind == StepKind::Gate {
            let t = i.t_args(
                "delivery-gate",
                &[("n", &step.gate.map(|g| g.to_string()).unwrap_or_default())],
            );
            putn(
                buf,
                clip,
                r.x + 1,
                r.y,
                format!(" {t} "),
                inner_w,
                border.add_modifier(Modifier::BOLD),
            );
        }
        let label = format!("{}.{}", idx + 1, step_label(i, step));
        let fg = if dim { DIM } else { FG };
        putn(
            buf,
            clip,
            r.x + 1,
            r.y + 1,
            trunc(&label, inner_w),
            inner_w,
            Style::new().fg(fg),
        );
        let count = self.count_text(i, idx);
        let style = if self.counts[idx] > 0 {
            Style::new()
                .fg(if step.kind == StepKind::Gate {
                    AMBER
                } else {
                    GREEN
                })
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(DIM)
        };
        putn(
            buf,
            clip,
            r.x + 1,
            r.y + 2,
            trunc(&count, inner_w),
            inner_w,
            style,
        );
    }

    fn draw_list(&self, buf: &mut Buffer, area: Rect, i: &I18n) {
        for (idx, step) in self.lp.steps.iter().enumerate() {
            let y = area.y + idx as u16;
            let dim = self.not_connected(idx);
            let mut style = Style::new().fg(if dim { DIM } else { self.color(step) });
            if self.selected == Some(idx) {
                style = style.add_modifier(Modifier::BOLD);
            }
            let gate = match (step.kind, step.gate) {
                (StepKind::Gate, Some(g)) => format!("[{g}] "),
                (StepKind::Gate, None) => "[?] ".into(),
                _ => String::new(),
            };
            let text = format!(
                "{:>2} {gate}{}  {}",
                idx + 1,
                step_label(i, step),
                self.count_text(i, idx)
            );
            put(
                buf,
                area,
                area.x,
                y,
                trunc(&text, area.width as usize),
                style,
            );
        }
    }
}

fn draw_legend(buf: &mut Buffer, area: Rect, lp: &DeliveryLoop, i: &I18n) {
    let label_of = |id: &str| {
        lp.steps
            .iter()
            .find(|s| s.id == id)
            .map(|s| step_label(i, s))
            .unwrap_or_default()
    };
    let parts: Vec<String> = lp
        .loops
        .iter()
        .map(|l| {
            let why = if l.label.is_empty() && delivery::is_builtin_id(&l.from) {
                i.t(&format!("delivery-loop-{}", l.from))
            } else {
                l.label.clone()
            };
            let path = format!("{} ↺ {}", label_of(&l.from), label_of(&l.to));
            if why.is_empty() {
                path
            } else {
                format!("{path} ({why})")
            }
        })
        .collect();
    if parts.is_empty() {
        return;
    }
    let text = format!("{}: {}", i.t("delivery-loops"), parts.join(" · "));
    put(
        buf,
        area,
        area.x,
        area.y,
        trunc(&text, area.width as usize),
        Style::new().fg(DIM),
    );
}

fn gate_glyph(d: GateDecision) -> (&'static str, Color) {
    match d {
        GateDecision::Approved => ("✓", GREEN),
        GateDecision::Rejected => ("✗", RED),
        GateDecision::Waiting => ("◐", AMBER),
        GateDecision::Unknown => ("?", DIM),
    }
}

fn draw_table(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    lp: &DeliveryLoop,
    runs: &[(&Run, Placement)],
    sel: usize,
) {
    let i = &app.i18n;
    let block = pane(i.t("delivery-runs-pane"), false);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let buf = frame.buffer_mut();
    if runs.is_empty() {
        put(
            buf,
            inner,
            inner.x,
            inner.y,
            i.t("delivery-no-runs"),
            Style::new().fg(DIM),
        );
        return;
    }
    // Columns: run id, step, round, gates, age, then the goal in the rest.
    let widths: [u16; 5] = [34, 24, 5, 10, 7];
    let heads = [
        i.t("delivery-col-run"),
        i.t("delivery-col-step"),
        i.t("delivery-col-round"),
        i.t("delivery-col-gates"),
        i.t("delivery-col-age"),
    ];
    let mut x = inner.x;
    let head = Style::new().fg(DIM).add_modifier(Modifier::BOLD);
    for (w, h) in widths.iter().zip(&heads) {
        putn(buf, inner, x, inner.y, h, *w as usize - 1, head);
        x += w;
    }
    put(buf, inner, x, inner.y, i.t("delivery-col-goal"), head);
    let goal_x = x;
    let visible = inner.height.saturating_sub(1) as usize;
    // Keep the selected row in view.
    let first = sel.saturating_sub(visible.saturating_sub(1));
    for (row, (r, p)) in runs.iter().enumerate().skip(first).take(visible) {
        let y = inner.y + 1 + (row - first) as u16;
        let selected = row == sel;
        let base = if selected {
            Style::new().bg(SELECTED_BG).fg(FG)
        } else {
            Style::new().fg(FG)
        };
        if selected {
            put(
                buf,
                inner,
                inner.x,
                y,
                " ".repeat(inner.width as usize),
                base,
            );
        }
        let mut x = inner.x;
        putn(buf, inner, x, y, trunc(&r.id, 33), 33, base.fg(ACCENT));
        x += widths[0];
        let step = match p.step {
            Some(s) => {
                let mark = if p.inferred { "~" } else { "" };
                format!("{mark}{}", step_label(i, &lp.steps[s]))
            }
            None => "—".into(),
        };
        let at_gate = p.step.is_some_and(|s| lp.steps[s].kind == StepKind::Gate);
        let step_style = if at_gate { base.fg(AMBER) } else { base };
        putn(buf, inner, x, y, trunc(&step, 23), 23, step_style);
        x += widths[1];
        let round = r
            .delivery
            .as_ref()
            .map(|d| d.round.to_string())
            .unwrap_or_else(|| "—".into());
        put(buf, inner, x, y, round, base.fg(DIM));
        x += widths[2];
        let mut gx = x;
        for (num, d) in delivery::gate_marks(lp, r, *p) {
            let (g, c) = gate_glyph(d);
            put(buf, inner, gx, y, format!("{num}{g}"), base.fg(c));
            gx += 3;
        }
        x += widths[3];
        let age = duration(((app.now - r.updated).max(0) / 1000) as u64);
        put(buf, inner, x, y, age, base.fg(DIM));
        let room = (inner.x + inner.width).saturating_sub(goal_x) as usize;
        putn(buf, inner, goal_x, y, trunc(&r.goal, room), room, base);
    }
}
