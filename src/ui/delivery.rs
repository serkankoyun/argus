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
/// Run table: borders, header and two rows.
const TABLE_MIN_H: u16 = 5;
/// Narrowest column of the compact list.
const MIN_COL_W: u16 = 16;

/// The loop the view draws: the one read from a file, else the built-in one.
pub fn active_loop(app: &App) -> DeliveryLoop {
    app.snapshot
        .delivery_loop
        .clone()
        .filter(|l| !l.steps.is_empty())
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
    (rows * (BOX_H + 1)).saturating_sub(1)
}

/// How the loop is drawn in an area of `width` x `height` (the whole view).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// Boxes with arrows, `content` lines tall.
    Grid { content: u16 },
    /// One line per step, column after column, `rows` lines tall.
    Columns { rows: u16 },
}

/// Boxes when they fit above a usable run table, else a compact list that
/// keeps every step on screen.
fn shape(width: u16, height: u16, steps: usize) -> Shape {
    // Pane borders and the legend line.
    let room = height.saturating_sub(TABLE_MIN_H + 3).max(1);
    if width >= MIN_GRID_W {
        let content = loop_height(width, steps);
        if content <= room {
            return Shape::Grid { content };
        }
    }
    let max_cols = (width / MIN_COL_W).max(1) as usize;
    let cols = steps.div_ceil(room as usize).clamp(1, max_cols);
    Shape::Columns {
        rows: steps.div_ceil(cols).max(1) as u16,
    }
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
    let shape = shape(area.width.saturating_sub(2), area.height, lp.steps.len());
    let content = match shape {
        Shape::Grid { content } => content,
        Shape::Columns { rows } => rows,
    };
    // Loop, legend line, borders; the run table gets the rest.
    let top_h = (content + 3)
        .min(area.height.saturating_sub(TABLE_MIN_H))
        .max(3);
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
    match shape {
        Shape::Grid { .. } => view.draw_grid(buf, map, i),
        Shape::Columns { rows } => view.draw_columns(buf, map, i, rows),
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
            n => i.t_count("delivery-runs", "n", n),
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

    /// Steps one per line, down `rows` lines and then on to the next column.
    fn draw_columns(&self, buf: &mut Buffer, area: Rect, i: &I18n, rows: u16) {
        let rows = rows.max(1) as usize;
        let cols = self.lp.steps.len().div_ceil(rows).max(1) as u16;
        let col_w = (area.width / cols).max(1);
        for (idx, step) in self.lp.steps.iter().enumerate() {
            let x = area.x + (idx / rows) as u16 * col_w;
            let y = area.y + (idx % rows) as u16;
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
            let w = col_w.saturating_sub(1).max(1) as usize;
            putn(buf, area, x, y, trunc(&text, w), w, style);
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
    let heads = [
        i.t("delivery-col-run"),
        i.t("delivery-col-step"),
        i.t("delivery-col-round"),
        i.t("delivery-col-gates"),
        i.t("delivery-col-age"),
    ];
    // Columns: run id, step, round, gates, age, then the goal in the rest.
    // Each gate mark is three cells ("2✓ ").
    let gates = lp.steps.iter().filter(|s| s.kind == StepKind::Gate).count() as u16;
    let gates_w = (gates * 3 + 1).max(heads[3].chars().count() as u16 + 1);
    let widths: [u16; 5] = [34, 24, 5, gates_w, 7];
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boxes_only_when_they_fit_above_the_table() {
        assert_eq!(loop_height(120, 0), 0);
        // Tall enough: the box grid.
        assert!(matches!(shape(138, 43, 16), Shape::Grid { .. }));
        // 80x24: boxes would need 29 lines, so two columns of eight.
        assert_eq!(shape(78, 20, 16), Shape::Columns { rows: 8 });
        // Narrow and tall: one column.
        assert_eq!(shape(30, 40, 16), Shape::Columns { rows: 16 });
        // Tiny: never zero rows or columns.
        assert_eq!(shape(4, 2, 16), Shape::Columns { rows: 16 });
        assert_eq!(shape(4, 2, 0), Shape::Columns { rows: 1 });
    }
}
