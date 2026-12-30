//! Draws the Signal's chart and ledger (`design/tui-design.md` §2.2)
//! from [`oscilloscope_core::spending_screen`].

use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

use crate::biggest_calls_view::draw_calls;
use crate::flow_timeline::{WAIT_MARK, marked_waits, waited_text};
use crate::theme::Theme;
use crate::tui::{tape_deviation_style, tape_glyph, tape_glyph_style};
use oscilloscope_core::format::{
    format_cost, format_duration, format_share_pct, format_tokens, format_tokens_arrow,
    format_usual_deviation,
};
use oscilloscope_core::model::StatusKind;
use oscilloscope_core::names::{display_width, truncate_display_width};
use oscilloscope_core::render::RowKind;
use oscilloscope_core::spending::{
    Ahead, LedgerPhase, LedgerRow, PhaseState, Spend, Spending, round_top,
};
use oscilloscope_core::spending_chart::{ChartSize, ChartView, Window, ZOOM_STEPS};
use oscilloscope_core::spending_screen::{Fold, LedgerLine, SpendingScreen, axis_tick_step_s};
use oscilloscope_core::track::{Doing, OpenRow, going_text};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

/// The rows and columns the pane's parts take at one terminal size.
struct Sizes {
    chart_rows: u16,
    /// The Biggest Calls pane, or none when `tab` puts it in the
    /// ledger's place.
    calls_rows: u16,
    /// Blank rows between the texts beside the chart.
    spaced: bool,
    /// Where the chart and the ledger's bars start, from the pane's
    /// left border.
    chart_x: u16,
    bar_x: u16,
    bar_width: u16,
    /// Whether a phase's usual tokens and its deviation have a column
    /// each.
    separate_deviation: bool,
    steps_in_lanes: bool,
    ledger_rule: bool,
    phases_below_axis: bool,
    spent: bool,
}

impl Sizes {
    fn new(terminal: Rect) -> Self {
        let (width, height) = (terminal.width, terminal.height);
        let tall = height >= 40;
        let (chart_x, bar_x, bar_width) = match width {
            150.. => (52, 50, 24),
            100..=149 => (44, 30, 10),
            _ => (34, 20, 10),
        };
        let (chart_rows, calls_rows) = match height {
            40.. => tall_rows(height),
            30..=39 => (6, 0),
            _ => (4, 0),
        };
        Sizes {
            chart_rows,
            calls_rows,
            spaced: chart_rows >= 8,
            chart_x,
            bar_x,
            bar_width,
            separate_deviation: width >= 100,
            steps_in_lanes: tall,
            ledger_rule: tall,
            phases_below_axis: height >= 30,
            spent: height >= 30,
        }
    }
}

/// The rows of the chart and of the Biggest Calls pane at 40 rows and
/// more. From 61 rows down the calls give up the 4 rows their prompts
/// open in, the chart 10, the ledger the 4 its finished phases open in,
/// and then the calls 3 that the smallest ones have. So what folds does
/// it in §2.2's order, and the lower chart leaves the running phase its
/// lanes.
fn tall_rows(height: u16) -> (u16, u16) {
    let short = 61_u16.saturating_sub(height);
    // The chart stays even, for the label at half of its scale.
    let of_the_chart = short.saturating_sub(4).min(10).next_multiple_of(2);
    let of_the_calls = short.min(4) + short.saturating_sub(18);
    (16 - of_the_chart, 14 - of_the_calls)
}

pub struct Styles {
    pub(crate) text: Style,
    pub(crate) muted: Style,
    pub(crate) dim: Style,
    pub(crate) bold: Style,
    pub(crate) border: Style,
    pub(crate) accent: Style,
    /// Of what waits for a person.
    pub(crate) secondary: Style,
    pub(crate) bar: Style,
    pub(crate) selected: Style,
}

impl Styles {
    /// Of something that goes on: at work, or waiting for a person.
    fn live(&self, status: StatusKind) -> Style {
        match status {
            StatusKind::Asks => self.secondary,
            _ => self.accent,
        }
    }

    pub fn new(theme: &Theme, border: ratatui::style::Color) -> Self {
        let fg = |color| Style::default().fg(color);
        Styles {
            text: fg(theme.text),
            muted: fg(theme.fg_muted),
            dim: fg(theme.dim),
            bold: fg(theme.text).add_modifier(Modifier::BOLD),
            border: fg(border),
            accent: fg(theme.accent_primary).add_modifier(Modifier::BOLD),
            secondary: fg(theme.accent_secondary).add_modifier(Modifier::BOLD),
            bar: fg(theme.accent_primary),
            selected: Style::default().bg(theme.selection_bg),
        }
    }
}

type Spans = Vec<(String, Style)>;

fn width_of(spans: &Spans) -> usize {
    spans.iter().map(|(text, _)| display_width(text)).sum()
}

/// A pane to write rows of text into, never past its right border.
pub(crate) struct Canvas<'a> {
    pub(crate) buffer: &'a mut Buffer,
    pub(crate) area: Rect,
}

impl Canvas<'_> {
    fn end(&self) -> u16 {
        self.area.width.saturating_sub(2)
    }

    /// Writes at `x`, `y` from the pane's corner and gives the column
    /// after the text, which ends in `⋯` when it doesn't fit.
    pub(crate) fn put(&mut self, x: u16, y: u16, text: &str, style: Style) -> u16 {
        if y + 1 >= self.area.height || x >= self.end() {
            return x;
        }
        let room = (self.end() - x) as usize;
        let text = truncate_display_width(text, room);
        let (after, _) =
            self.buffer
                .set_stringn(self.area.x + x, self.area.y + y, &text, room, style);
        after - self.area.x
    }

    pub(crate) fn put_ending_at(&mut self, end: u16, y: u16, text: &str, style: Style) {
        self.put(
            end.saturating_sub(display_width(text) as u16),
            y,
            text,
            style,
        );
    }

    pub(crate) fn mark_selected(&mut self, y: u16, styles: &Styles) {
        self.put(2, y, "❯", styles.accent);
        self.put_selected_ground(y, styles);
    }

    fn put_selected_ground(&mut self, y: u16, styles: &Styles) {
        let row = Rect {
            x: self.area.x + 1,
            y: self.area.y + y,
            width: self.end().saturating_sub(1),
            height: 1,
        };
        self.buffer.set_style(row, styles.selected);
    }

    fn put_all(&mut self, mut x: u16, y: u16, spans: Spans) {
        for (text, style) in spans {
            x = self.put(x, y, &text, style);
        }
    }
}

/// The columns of the chart at this size, and the run they show.
pub fn chart_size(spending: &Spending, terminal: Rect) -> ChartSize {
    let sizes = Sizes::new(terminal);
    ChartSize {
        length_s: spending.length_s,
        width: usize::from(terminal.width.saturating_sub(sizes.chart_x + 2)).max(1),
        ended: spending.ended,
    }
}

/// How many rows the Biggest Calls pane has at this size. None when the
/// calls take the ledger's place.
pub fn calls_rows(terminal: Rect) -> u16 {
    Sizes::new(terminal).calls_rows
}

/// The title, without the parts that don't fit.
pub fn title(spending: &Spending, view: &SpendingView, terminal: Rect) -> String {
    let sizes = Sizes::new(terminal);
    let size = chart_size(spending, terminal);
    // The bars' key, where the ledger has no rule to show it.
    let key = match (sizes.ledger_rule || view.on_calls, spending.ended) {
        (true, _) => "",
        (false, true) => " · ▰ Used",
        (false, false) => " · ▰ Used ▱ Still to Come",
    };
    let what = "Signal · Input per Minute";
    if let Some(step) = view.chart.zoom_step(size) {
        return format!("{what} · {} per Column{key}", ZOOM_STEPS[step].1);
    }
    let column_s = Window::whole(size.length_s, size.width).column_s;
    let per_column = if column_s < 0.05 {
        format!("{:.0} ms", (column_s * 1e3).max(1.0))
    } else {
        format_duration(column_s)
    };
    let room = usize::from(terminal.width).saturating_sub(5);
    let full = format!("{what} · Whole Run · {per_column} per Column{key}");
    if display_width(&full) <= room {
        return full;
    }
    format!("{what} · Whole Run{key}")
}

/// What the keys chose on the Signal.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpendingView {
    pub chart: ChartView,
    /// The top of the chart's scale, kept because it only grows while
    /// the run goes on.
    pub scale_top: f64,
    /// The phases `enter` opened or folded, by path.
    pub opened: BTreeMap<String, bool>,
    /// Whether `tab` went to Biggest Calls.
    pub on_calls: bool,
    /// The call selected there, by its id.
    pub call: Option<String>,
}

/// What the pane tells the keys.
pub struct Drawn {
    /// The top of the chart's scale.
    pub scale_top: f64,
    /// The paths of the ledger's rows, from the top.
    pub rows: Rc<[String]>,
    pub selected: Option<String>,
    pub enter: Enter,
    /// The ledger's rows of a single call, by the call's path.
    pub ledger_calls: HashSet<String>,
}

/// What `enter` does on the selected row.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Enter {
    #[default]
    Nothing,
    /// Opens the step at this path full-screen.
    OpenStep(String),
    /// Opens or folds the phase at this path: `true` when it is open.
    Fold(String, bool),
}

/// Everything in the pane above its Totals row.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    buffer: &mut Buffer,
    area: Rect,
    terminal: Rect,
    screen: &SpendingScreen,
    clock_at: &dyn Fn(f64) -> String,
    view: &SpendingView,
    theme: &Theme,
    styles: &Styles,
) -> Drawn {
    let sizes = Sizes::new(terminal);
    let spending = &screen.spending;
    let mut canvas = Canvas { buffer, area };
    let below_ledger = 1 + usize::from(sizes.spent) + usize::from(sizes.ledger_rule);
    let mut y = 1 + sizes.chart_rows + 2;
    let ledger_y = y + u16::from(sizes.phases_below_axis) + u16::from(sizes.ledger_rule) + 1;
    let is_ahead_shown = spending.ahead.is_some();
    let height = (area.height as usize)
        .saturating_sub(usize::from(ledger_y) + below_ledger + usize::from(is_ahead_shown) + 1);
    let shown = screen.ledger(height, sizes.steps_in_lanes, &view.opened);
    let (lines, selected) = (&shown.lines, shown.selected);
    let row = selected.and_then(|at| spending.row_of(&lines[at]));
    let phase_at = selected.and_then(|at| match lines[at] {
        LedgerLine::Phase(phase) | LedgerLine::Under(_, phase, _) => Some(phase),
        _ => None,
    });
    let selected_phase = phase_at.map(|at| &spending.phases[at]);

    let scale_top = draw_chart(&mut canvas, &sizes, screen, clock_at, view, styles);
    if sizes.phases_below_axis {
        draw_phases_below_axis(
            &mut canvas,
            &sizes,
            y,
            spending,
            (view, selected_phase),
            styles,
        );
        y += 1;
    }
    if sizes.ledger_rule {
        let key = if spending.ended {
            "▰ used "
        } else {
            "▰ used  ▱ still to come "
        };
        let mut x = canvas.put(2, y, "╶─ ", styles.border);
        x = canvas.put(x, y, "spending by phase  ", styles.bold);
        x = canvas.put(x, y, key, styles.muted);
        let rule = canvas.end().saturating_sub(x + 1) as usize;
        x = canvas.put(x, y, &"─".repeat(rule), styles.border);
        canvas.put(x, y, "╴", styles.border);
        y += 1;
    }
    // The selected row stays in sight when the rows don't fit.
    let from = match selected {
        Some(at) if lines.len() > height => (at + 1).saturating_sub(height),
        _ => 0,
    };
    let calls_for_ledger = (view.on_calls && sizes.calls_rows == 0).then(|| {
        draw_calls(
            &mut canvas,
            (y, height),
            terminal.width,
            spending,
            &HashSet::new(),
            view.call.as_deref(),
            true,
            (theme, styles),
        )
    });
    let ledger = Ledger::new(&sizes, spending, theme, styles);
    let height = if calls_for_ledger.is_some() {
        0
    } else {
        ledger.draw_heads(&mut canvas, y);
        height
    };
    for (i, line) in lines.iter().enumerate().skip(from).take(height) {
        ledger.draw_line(
            &mut canvas,
            ledger_y + (i - from) as u16,
            spending,
            line,
            selected == Some(i),
            !view.on_calls,
        );
    }
    // Above the Totals row and the pane's border.
    let mut y = area.height - 3;
    if sizes.ledger_rule {
        let rule = "─".repeat(usize::from(canvas.end()));
        let style = Style::default().fg(theme.border);
        canvas
            .buffer
            .set_string(area.x + 1, area.y + y, &rule, style);
        y -= 1;
    }
    if let Some(ahead) = &spending.ahead {
        draw_sums(
            &mut canvas,
            y,
            "Ahead",
            ahead_text(spending, ahead, area, styles),
            styles,
        );
        y -= 1;
    }
    if sizes.spent {
        draw_sums(
            &mut canvas,
            y,
            "Spent",
            spent_text(spending, styles),
            styles,
        );
    }

    let only_call = row.and_then(|row| row.only_call.clone());
    let enter = match (only_call, row, selected_phase) {
        (Some(call), ..) => Enter::OpenStep(call),
        (None, Some(_), Some(phase)) if !phase.row.children.is_empty() => {
            let is_open = lines.iter().any(
                |line| matches!(line, LedgerLine::Under(_, under, _) if Some(*under) == phase_at),
            );
            Enter::Fold(phase.row.path.clone(), is_open)
        }
        _ => Enter::Nothing,
    };
    if let Some(calls) = calls_for_ledger {
        return Drawn {
            scale_top,
            rows: calls.rows,
            selected: calls.selected,
            enter: calls.enter,
            ledger_calls: HashSet::new(),
        };
    }
    let rows = lines.iter().filter_map(|line| spending.row_of(line));
    Drawn {
        ledger_calls: rows.filter_map(|row| row.only_call.clone()).collect(),
        scale_top,
        selected: row.map(|row| row.path.clone()),
        rows: shown.selectable.clone(),
        enter,
    }
}

/// The largest of `texts` that fits, or the last one.
fn that_fits(texts: Vec<Spans>, room: usize) -> Spans {
    let last = texts.len().saturating_sub(1);
    let at = texts.iter().position(|text| width_of(text) <= room);
    texts
        .into_iter()
        .nth(at.unwrap_or(last))
        .unwrap_or_default()
}

/// `1M`, `750k`: a label of the scale.
pub(crate) fn scale_label(rate: f64) -> String {
    format_tokens_arrow(rate.round() as u64).replace(".0", "")
}

fn draw_chart(
    canvas: &mut Canvas<'_>,
    sizes: &Sizes,
    screen: &SpendingScreen,
    clock_at: &dyn Fn(f64) -> String,
    view: &SpendingView,
    styles: &Styles,
) -> f64 {
    let spending = &screen.spending;
    let left = sizes.chart_x;
    let width = canvas.end().saturating_sub(left);
    let size = ChartSize {
        length_s: spending.length_s,
        width: usize::from(width),
        ended: spending.ended,
    };
    let window = view.chart.window(size);
    let is_whole_run = view.chart.zoom_step(size).is_none();
    let columns = spending.columns(&window);
    let peak = columns.peak();
    // A run without tokens has a scale too.
    let fitted = round_top(peak.map_or(0.0, |(rate, _)| rate).max(100.0));
    // A zoomed chart keeps its scale while it moves over the run.
    let top = if spending.ended && is_whole_run {
        fitted
    } else {
        fitted.max(view.scale_top)
    };
    let rows = sizes.chart_rows;
    let axis_y = 1 + rows;
    for (x, (&new, &cached)) in columns.new.iter().zip(&columns.cached).enumerate() {
        let x = left + x as u16;
        let cells = |tokens: f64| tokens / top * f64::from(rows);
        let eighths = ((cells(new) * 8.0).round() as u16).max(u16::from(new > 0.0));
        let height = cells(new + cached).round() as u16;
        for row in 0..rows {
            let y = axis_y - 1 - row;
            match eighths.saturating_sub(row * 8) {
                0 if row < height => canvas.put(x, y, "░", styles.muted),
                0 => x,
                part => {
                    let glyph =
                        ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"][usize::from(part.min(8)) - 1];
                    canvas.put(x, y, glyph, styles.accent)
                }
            };
        }
    }
    let labels: &[u16] = if rows >= 16 { &[4, 3, 2, 1] } else { &[2, 1] };
    let parts = labels[0];
    let mut label_width = 0;
    for part in labels {
        let label = scale_label(top * f64::from(*part) / f64::from(parts));
        label_width = label_width.max(label.len());
        canvas.put_ending_at(
            left - 1,
            1 + rows - rows * part / parts,
            &label,
            styles.muted,
        );
    }
    canvas.put(left - 2, axis_y, "0", styles.muted);
    canvas.put(left, axis_y, &"─".repeat(width as usize), styles.dim);

    let cursor = view.chart.cursor(size);
    let is_now_shown = !spending.ended && view.chart.reaches_the_end(size);
    let marked = match cursor {
        Some((x, at_s)) => {
            let rate = format_tokens(columns.total(x).round() as u64);
            let text = format!(
                "{} · {} · {rate}/min",
                clock_at(at_s),
                format_duration(at_s)
            );
            Some((text, x as u16))
        }
        None if spending.ended => None,
        None => {
            let (clock, length) = (clock_at(size.length_s), format_duration(size.length_s));
            Some((format!("Now {clock} · {length}"), width))
        }
    };
    // Its label is under the mark, as far as the chart's ends allow.
    let label = marked.map(|(text, x)| {
        let label_width = display_width(&text).min(usize::from(canvas.end())) as u16;
        let latest = canvas.end() + 1 - label_width;
        let x = if cursor.is_some() {
            (left + x)
                .saturating_sub(label_width / 2)
                .max(left)
                .min(latest)
        } else {
            latest
        };
        (text, x, x + label_width)
    });
    let step_s = axis_tick_step_s(window.end_s() - window.start_s(), width as usize);
    let mut tick_s = (window.start_s() / step_s).ceil() * step_s;
    while tick_s <= spending.length_s {
        let x = left + window.x(tick_s).max(0.0) as u16;
        if x >= canvas.end() {
            break;
        }
        canvas.put(x, axis_y, "┬", styles.dim);
        let text = tick_label(tick_s);
        let text_end = x + text.len() as u16;
        let is_clear = |(_, from, to): &(String, u16, u16)| text_end + 1 < *from || x > *to;
        if text_end <= canvas.end() && label.as_ref().is_none_or(is_clear) {
            canvas.put(x, axis_y + 1, &text, styles.muted);
        }
        tick_s += step_s;
    }
    // The run's own time stood there, and nothing was sent.
    for wait in marked_waits(&spending.waits) {
        let x = window.x(wait.at_s).max(-1.0);
        if wait.at_s >= window.start_s() && x < f64::from(width) {
            let x = left + x as u16;
            for y in 1..axis_y {
                canvas.put(x, y, "┊", styles.secondary);
            }
            canvas.put(x, axis_y, &WAIT_MARK.to_string(), styles.secondary);
        }
    }
    if is_now_shown {
        for y in 1..=axis_y {
            canvas.put(canvas.end() - 1, y, "┃", styles.accent);
        }
    }
    if let Some((x, _)) = cursor {
        let x = left + x as u16;
        canvas.put(x, axis_y, "┃", styles.bold);
        let column = Rect::new(canvas.area.x + x, canvas.area.y + 1, 1, axis_y);
        canvas.buffer.set_style(column, styles.selected);
    }
    if let Some((text, x, _)) = &label {
        let (x, y) = (
            canvas.area.x + x - u16::from(cursor.is_none()),
            canvas.area.y + axis_y + 1,
        );
        let style = if cursor.is_some() {
            styles.bold
        } else {
            styles.accent
        };
        canvas.buffer.set_string(x, y, text, style);
    }

    let room = usize::from(left - 1).saturating_sub(label_width + 1 + 3);
    let text = |text: &str| (text.to_string(), styles.text);
    let muted = |text: &str| (text.to_string(), styles.muted);
    let mut beside: Vec<Vec<Spans>> = Vec::new();
    let new = ("█ ".to_string(), styles.accent);
    if display_width("░ input read again from cache") <= room {
        beside.push(vec![vec![new, muted("new input")]]);
        beside.push(vec![vec![muted("░ input read again from cache")]]);
    } else {
        beside.push(vec![vec![new, muted("new  ░ from cache")]]);
    }
    let mut groups = vec![beside.len()];
    let per_minute = |rate: f64| text(&format!("{}/min ", format_tokens(rate.round() as u64)));
    if let Some((rate, at_s)) = peak {
        let at = muted(&format!("at {}", format_duration(at_s)));
        beside.push(vec![
            vec![muted("peak  "), per_minute(rate), at],
            vec![muted("peak  "), per_minute(rate)],
        ]);
    }
    // Also where a zoomed chart has no input.
    let mut inputs = spending.spans.iter().map(|span| span.new + span.cached);
    if inputs.any(|input| input > 0.0) {
        let (name, rate, over): (_, _, &[&str]) = if spending.ended {
            (
                "mean  ",
                spending.rate_over(spending.length_s),
                &["over the run"],
            )
        } else if spending.length_s < 60.0 {
            ("rate  ", spending.rate_over(60.0), &["so far"])
        } else {
            let over: &[&str] = &["over the last minute", "last minute"];
            ("rate  ", spending.rate_over(60.0), over)
        };
        let mut forms: Vec<Spans> = over
            .iter()
            .map(|over| vec![muted(name), per_minute(rate), muted(over)])
            .collect();
        forms.push(vec![muted(name), per_minute(rate)]);
        beside.push(forms);
        groups.push(beside.len());
    }
    if let Some(waited) = waited_text(&spending.waits) {
        let mark = (format!("{WAIT_MARK} "), styles.secondary);
        let short = waited.trim_end_matches(" for you");
        beside.push(vec![
            vec![mark.clone(), muted(&waited)],
            vec![mark, muted(short)],
        ]);
    }
    if spending.undrawn_prompts > 0 {
        let n = spending.undrawn_prompts;
        let prompts = if n == 1 { "prompt" } else { "prompts" };
        beside.push(vec![
            vec![muted(&format!("{n} running {prompts} not drawn yet"))],
            vec![muted(&format!("{n} {prompts} not drawn yet"))],
        ]);
    }
    let mut y = 1;
    for (i, forms) in beside.into_iter().enumerate() {
        y += u16::from(sizes.spaced && groups.contains(&i));
        canvas.put_all(3, y, that_fits(forms, room));
        y += 1;
    }
    top
}

/// `0`, `15s`, `1m15s`, `1h05m`: a tick's time, to the second below an
/// hour.
fn tick_label(seconds: f64) -> String {
    match seconds.round() as u64 {
        0 => "0".to_string(),
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m{:02}s", s / 60, s % 60),
        s => format!("{}h{:02}m", s / 3600, s % 3600 / 60),
    }
}

fn draw_phases_below_axis(
    canvas: &mut Canvas<'_>,
    sizes: &Sizes,
    y: u16,
    spending: &Spending,
    (view, selected): (&SpendingView, Option<&LedgerPhase>),
    styles: &Styles,
) {
    canvas.put(3, y, "phases", styles.muted);
    let width = usize::from(canvas.end().saturating_sub(sizes.chart_x));
    let size = ChartSize {
        length_s: spending.length_s,
        width,
        ended: spending.ended,
    };
    let window = view.chart.window(size);
    let is_end_shown = view.chart.reaches_the_end(size);
    let cell = |s: f64| window.x(s).max(0.0) as usize;
    let mut next = 0;
    for phase in &spending.phases {
        let Some((start_s, end_s)) = phase.span_s else {
            continue;
        };
        let is_running = phase.state == PhaseState::Running;
        if !is_running && end_s < window.start_s() {
            continue;
        }
        let from = cell(start_s).max(next);
        if from >= width {
            break;
        }
        let to = if is_running {
            width
        } else {
            cell(end_s).clamp(from + 1, width)
        };
        // A phase of one cell gives it up to one that starts in it.
        next = if to == from + 1 { from } else { to };
        let is_selected = selected.is_some_and(|s| s.row.path == phase.row.path);
        let ground = if is_selected {
            styles.selected
        } else {
            Style::default()
        };
        let (line, named) = if phase.row.status == StatusKind::Asks {
            (styles.secondary, styles.secondary)
        } else if is_running {
            (styles.accent, styles.accent)
        } else {
            (styles.muted, styles.bold)
        };
        let (line, named) = (line.patch(ground), named.patch(ground));
        // A span that goes on past the chart has no end there.
        let is_cut = !is_end_shown && (is_running || window.end_s() < end_s);
        let last = match (is_cut, is_running) {
            (true, _) => "─",
            (false, true) => "┃",
            (false, false) => "┤",
        };
        let first = if start_s < window.start_s() {
            "─"
        } else {
            "├"
        };
        let x = sizes.chart_x + from as u16;
        let cells = to - from;
        if cells == 1 {
            canvas.put(x, y, if last == "┃" { "┃" } else { "│" }, line);
            continue;
        }
        let name = format!("{} ", phase.row.name);
        let mut at = canvas.put(x, y, first, line);
        let mut used = 2;
        if cells >= display_width(&name) + 3 {
            at = canvas.put(at, y, " ", line);
            at = canvas.put(at, y, &name, named);
            used += 1 + display_width(&name);
        }
        at = canvas.put(at, y, &"─".repeat(cells - used), line);
        canvas.put(at, y, last, line);
    }
}

fn draw_sums(canvas: &mut Canvas<'_>, y: u16, name: &str, text: Spans, styles: &Styles) {
    canvas.put(4, y, name, styles.bold);
    canvas.put_all(11, y, text);
}

fn spent_text(spending: &Spending, styles: &Styles) -> Spans {
    let total = spending.tokens().max(1) as f64;
    let mut out = Spans::new();
    let agents = (&spending.agents, spending.agents.agents, "agent");
    let calls = spending.prompts.prompts + spending.prompts.decisions;
    for (spend, count, noun) in [agents, (&spending.prompts, calls, "prompt")] {
        if count == 0 {
            continue;
        }
        if !out.is_empty() {
            out.push((" · ".to_string(), styles.dim));
        }
        let plural = if count == 1 { "" } else { "s" };
        let share = format_share_pct(spend.tokens as f64 / total * 100.0);
        out.push((format!("{count} {noun}{plural} "), styles.muted));
        out.push((format!("{} ", format_tokens(spend.tokens)), styles.text));
        out.push((format!("{share} "), styles.muted));
        out.push(cost_text(spend, styles));
    }
    if out.is_empty() {
        out.push(("no tokens yet".to_string(), styles.muted));
    }
    out
}

pub(crate) fn cost_text(spend: &Spend, styles: &Styles) -> (String, Style) {
    match spend.cost_usd {
        Some(usd) => (format_cost(usd, spend.cost_is_lower_bound()), styles.text),
        None => ("no price".to_string(), styles.muted),
    }
}

/// `~$1.35` with a sign or `~` before it, or nothing for no cost.
fn cost_after(mark: &str, usd: f64) -> String {
    if usd > 0.0 {
        format!(", {mark}{}", format_cost(usd, false))
    } else {
        String::new()
    }
}

fn ahead_text(spending: &Spending, ahead: &Ahead, area: Rect, styles: &Styles) -> Spans {
    let spent_usd =
        spending.agents.cost_usd.unwrap_or(0.0) + spending.prompts.cost_usd.unwrap_or(0.0);
    let ends = format!(
        "~{}{}",
        format_tokens(spending.tokens() + ahead.tokens),
        cost_after("~", spent_usd + ahead.cost_usd)
    );
    let form = |rarer_cost: bool, rarer: usize, ends_at: &str| {
        let mut out = vec![(
            format!(
                "~{}{}",
                format_tokens(ahead.tokens),
                cost_after("~", ahead.cost_usd)
            ),
            styles.text,
        )];
        for (name, tokens, usd) in ahead.rarer.iter().take(rarer) {
            let cost = if rarer_cost {
                cost_after("+", *usd)
            } else {
                String::new()
            };
            out.push((" · ".to_string(), styles.dim));
            out.push((format!("+{}{cost} ", format_tokens(*tokens)), styles.text));
            out.push((format!("if {name} runs"), styles.muted));
        }
        out.push((" · ".to_string(), styles.dim));
        out.push((ends_at.to_string(), styles.muted));
        out.push((ends.clone(), styles.text));
        out
    };
    let mut forms = vec![form(true, ahead.rarer.len(), "ends at ")];
    forms.extend(
        (0..=ahead.rarer.len())
            .rev()
            .map(|n| form(false, n, "ends ")),
    );
    that_fits(forms, usize::from(area.width).saturating_sub(13))
}

/// The ledger's columns, and what its bars are drawn against.
struct Ledger<'a> {
    bar_x: u16,
    bar_width: u16,
    separate_deviation: bool,
    tokens_end: u16,
    share_end: u16,
    usual_end: u16,
    deviation_end: u16,
    cost_end: u16,
    calls_x: u16,
    largest_bar: u64,
    tokens: u64,
    theme: &'a Theme,
    styles: &'a Styles,
}

/// How a row's figures are drawn.
struct RowStyles {
    glyph: Style,
    name: Style,
    bar: Style,
    tokens: Style,
    cost: Style,
    calls: Style,
}

impl<'a> Ledger<'a> {
    fn new(sizes: &Sizes, spending: &Spending, theme: &'a Theme, styles: &'a Styles) -> Self {
        let from = sizes.bar_x + sizes.bar_width;
        let ends = if sizes.separate_deviation {
            [8, 14, 27, 33, 43, 45]
        } else {
            [7, 13, 24, 24, 33, 34]
        };
        let [
            tokens_end,
            share_end,
            usual_end,
            deviation_end,
            cost_end,
            calls_x,
        ] = ends.map(|offset| from + offset);
        Ledger {
            bar_x: sizes.bar_x,
            bar_width: sizes.bar_width,
            separate_deviation: sizes.separate_deviation,
            tokens_end,
            share_end,
            usual_end,
            deviation_end,
            cost_end,
            calls_x,
            largest_bar: spending.largest_bar(),
            tokens: spending.tokens(),
            theme,
            styles,
        }
    }

    fn draw_heads(&self, canvas: &mut Canvas<'_>, y: u16) {
        let bold = self.styles.bold;
        canvas.put(4, y, "PHASE", bold);
        canvas.put_ending_at(self.tokens_end, y, "TOKENS", bold);
        canvas.put_ending_at(self.share_end, y, "SHARE", bold);
        canvas.put_ending_at(self.usual_end, y, "USUAL", bold);
        canvas.put_ending_at(self.cost_end, y, "COST", bold);
        canvas.put(self.calls_x, y, "CALLS", bold);
    }

    fn draw_line(
        &self,
        canvas: &mut Canvas<'_>,
        y: u16,
        spending: &Spending,
        line: &LedgerLine,
        selected: bool,
        has_focus: bool,
    ) {
        match line {
            LedgerLine::Phase(phase) => self.draw_phase(canvas, y, &spending.phases[*phase]),
            LedgerLine::Under(joint, phase, _) => {
                let Some(row) = spending.row_of(line) else {
                    return;
                };
                let x = canvas.put(4, y, joint, self.styles.border);
                let is_step = display_width(joint) > 3;
                self.draw_below(canvas, x, y, row, is_step);
                let doing = spending.phases[*phase].doing.as_ref();
                if let Some(doing) = doing.filter(|doing| doing.path == row.path) {
                    // Over its `1 asks`, which is shorter.
                    self.draw_doing(canvas, y, doing);
                }
            }
            LedgerLine::Doing(phase) => {
                let Some(row) = &spending.phases[*phase].doing else {
                    return;
                };
                let styles = self.styles;
                let x = canvas.put(4, y, "╚═ ", styles.border);
                let style = styles.live(row.status);
                let glyph = tape_glyph(RowKind::Unknown, row.status);
                canvas.put(x, y, &format!("{glyph} {}", row.name), style);
                self.draw_doing(canvas, y, row);
            }
            LedgerLine::Folded(fold, count) => {
                let text = match fold {
                    Fold::WithoutTokens => format!("+ {count} phases without tokens"),
                    Fold::Ahead => format!("+ {count} phases ahead"),
                    Fold::Smallest => format!("+ {count} smaller phases"),
                };
                canvas.put(4, y, &text, self.styles.muted);
            }
        }
        if selected {
            // Without the keys the row keeps its ground, as its phase
            // does under the chart.
            if has_focus {
                canvas.mark_selected(y, self.styles);
            } else {
                canvas.put_selected_ground(y, self.styles);
            }
        }
    }

    fn draw_doing(&self, canvas: &mut Canvas<'_>, y: u16, row: &OpenRow) {
        let styles = self.styles;
        let Doing::Call(kind, parts) = &row.doing else {
            return;
        };
        let mut x = canvas.put(self.calls_x, y, kind, styles.live(row.status));
        for part in parts {
            x = canvas.put(x, y, " · ", styles.dim);
            let is_turn = part.starts_with("turn ");
            let style = if is_turn { styles.accent } else { styles.text };
            x = canvas.put(x, y, part, style);
        }
    }

    fn cells(&self, tokens: u64) -> usize {
        let share = tokens as f64 / self.largest_bar.max(1) as f64;
        (share * f64::from(self.bar_width)).round() as usize
    }

    /// Glyph and name, cut before the bars start.
    fn draw_name(
        &self,
        canvas: &mut Canvas<'_>,
        x: u16,
        y: u16,
        row: (char, &str),
        how: &RowStyles,
    ) {
        let x = canvas.put(x, y, &format!("{} ", row.0), how.glyph);
        let room = usize::from(self.bar_x.saturating_sub(x + 1));
        canvas.put(x, y, &truncate_display_width(row.1, room), how.name);
    }

    /// The columns a phase, a lane and a step all have.
    fn draw_spend(&self, canvas: &mut Canvas<'_>, y: u16, row: &LedgerRow, how: &RowStyles) {
        let spend = &row.spend;
        let muted = self.styles.muted;
        canvas.put(
            self.bar_x,
            y,
            &"▰".repeat(self.cells(spend.tokens)),
            how.bar,
        );
        if spend.tokens > 0 {
            let share = spend.tokens as f64 / self.tokens.max(1) as f64 * 100.0;
            canvas.put_ending_at(self.tokens_end, y, &format_tokens(spend.tokens), how.tokens);
            canvas.put_ending_at(self.share_end, y, &format_share_pct(share), muted);
            let (cost, style) = cost_text(spend, self.styles);
            let style = if spend.cost_usd.is_some() {
                how.cost
            } else {
                style
            };
            canvas.put_ending_at(self.cost_end, y, &cost, style);
        } else {
            canvas.put_ending_at(self.tokens_end, y, "—", self.styles.dim);
        }
        let calls = spend.calls_text(row.waiting);
        let room = usize::from(canvas.end().saturating_sub(self.calls_x));
        let calls = if display_width(&calls) <= room {
            calls
        } else {
            short_calls_text(spend, &calls)
        };
        canvas.put(self.calls_x, y, &calls, how.calls);
    }

    fn draw_below(&self, canvas: &mut Canvas<'_>, x: u16, y: u16, row: &LedgerRow, is_step: bool) {
        let styles = self.styles;
        let is_running = row.spend.running > 0;
        let figures = if is_running {
            styles.text
        } else {
            styles.muted
        };
        let how = RowStyles {
            glyph: tape_glyph_style(RowKind::Unknown, row.status, self.theme),
            name: if is_running && !is_step {
                styles.live(row.status)
            } else {
                styles.text
            },
            bar: styles.muted,
            tokens: figures,
            cost: figures,
            calls: figures,
        };
        let name = match row.passes {
            Some((done, total)) => format!("{} {done} of {total}", row.name),
            None => row.name.clone(),
        };
        let glyph = tape_glyph(RowKind::Unknown, row.status);
        self.draw_name(canvas, x, y, (glyph, &name), &how);
        self.draw_spend(canvas, y, row, &how);
    }

    fn draw_phase(&self, canvas: &mut Canvas<'_>, y: u16, phase: &LedgerPhase) {
        let styles = self.styles;
        let row = &phase.row;
        let glyph = tape_glyph(RowKind::Unknown, row.status);
        if matches!(phase.state, PhaseState::Waiting | PhaseState::Passed) {
            self.draw_waiting(canvas, y, phase);
            return;
        }
        let is_running = phase.state == PhaseState::Running;
        let how = RowStyles {
            glyph: tape_glyph_style(RowKind::Unknown, row.status, self.theme),
            name: if is_running {
                styles.live(row.status)
            } else {
                styles.text
            },
            bar: styles.bar,
            tokens: styles.text,
            cost: styles.text,
            calls: if is_running {
                styles.text
            } else {
                styles.muted
            },
        };
        self.draw_name(canvas, 4, y, (glyph, &row.name), &how);
        self.draw_spend(canvas, y, row, &how);
        let used = self.cells(row.spend.tokens);
        let ahead = self.cells(phase.bar_tokens()).saturating_sub(used);
        canvas.put(
            self.bar_x + used as u16,
            y,
            &"▱".repeat(ahead),
            styles.muted,
        );
        let usual = phase.usual_tokens();
        if usual == 0 || (row.spend.tokens == 0 && !is_running) {
            return;
        }
        let is_over = row.spend.tokens > usual;
        let has_deviation = !is_running || is_over;
        if self.separate_deviation || !has_deviation {
            let (text, style) = if is_running {
                (format!("of ~{}", format_tokens(usual)), styles.text)
            } else {
                (format!("~{}", format_tokens(usual)), styles.muted)
            };
            canvas.put_ending_at(self.usual_end, y, &text, style);
        }
        if has_deviation {
            let pct = (row.spend.tokens as f64 / usual as f64 - 1.0) * 100.0;
            let text = format_usual_deviation(pct);
            let style = tape_deviation_style(pct, self.theme);
            canvas.put_ending_at(self.deviation_end, y, &text, style);
        }
    }

    fn draw_waiting(&self, canvas: &mut Canvas<'_>, y: u16, phase: &LedgerPhase) {
        let styles = self.styles;
        let how = RowStyles {
            glyph: styles.dim,
            name: styles.muted,
            bar: styles.muted,
            tokens: styles.muted,
            cost: styles.muted,
            calls: styles.muted,
        };
        self.draw_name(canvas, 4, y, ('·', &phase.row.name), &how);
        if phase.state == PhaseState::Passed {
            canvas.put(self.calls_x, y, "not run", styles.muted);
            return;
        }
        let Some(usual) = &phase.usual else {
            return;
        };
        let bar = "▱".repeat(self.cells(phase.bar_tokens()));
        canvas.put(self.bar_x, y, &bar, styles.muted);
        let (text, style) = match phase.usual_tokens() {
            0 => ("—".to_string(), styles.dim),
            tokens => (format!("~{}", format_tokens(tokens)), styles.text),
        };
        canvas.put_ending_at(self.usual_end, y, &text, style);
        if let Some(usd) = usual.usual_cost_usd.filter(|usd| *usd > 0.0) {
            let cost = format!("~{}", format_cost(usd, false));
            canvas.put_ending_at(self.cost_end, y, &cost, styles.muted);
        }
        let runs = format!("runs {} of {}", usual.worked_runs, usual.runs);
        canvas.put(self.calls_x, y, &runs, styles.muted);
    }
}

/// One count for a narrow `CALLS`: the calls running, else the first.
fn short_calls_text(spend: &Spend, calls: &str) -> String {
    if spend.running > 0 {
        let going = going_text(spend.running as usize, spend.asking as usize);
        let first = going.split(" · ").next();
        return first.unwrap_or_default().to_string();
    }
    calls.split(" · ").next().unwrap_or(calls).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeName;
    use oscilloscope_core::model::StatusKind;
    use oscilloscope_core::screens::TapeHead;
    use oscilloscope_core::spending::InputSpan;

    fn row(path: &str, tokens: u64, children: Vec<LedgerRow>) -> LedgerRow {
        LedgerRow {
            path: path.to_string(),
            name: path.rsplit('.').next().unwrap().to_string(),
            status: StatusKind::Done,
            spend: Spend {
                tokens,
                prompts: 1,
                ..Default::default()
            },
            passes: None,
            waiting: 0,
            only_call: None,
            children,
        }
    }

    fn phase(name: &str, state: PhaseState, tokens: u64, lanes: &[&str]) -> LedgerPhase {
        let path = format!("prime.{name}");
        let lanes = lanes
            .iter()
            .map(|lane| row(&format!("{path}.{lane}"), 1, Vec::new()));
        LedgerPhase {
            state,
            span_s: None,
            usual: None,
            row: row(&path, tokens, lanes.collect()),
            doing: None,
        }
    }

    #[test]
    fn a_narrow_row_does_not_say_that_a_question_runs() {
        let short = |running, asking| {
            let spend = Spend {
                running,
                asking,
                ..Default::default()
            };
            short_calls_text(&spend, "")
        };
        assert_eq!(short(2, 0), "2 running");
        assert_eq!(short(2, 1), "1 running");
        assert_eq!(short(1, 1), "1 asks");
    }

    /// A run of `length_s` whose `tokens` were all sent in its first
    /// second.
    fn screen(length_s: f64, ended: bool, tokens: f64, phases: Vec<LedgerPhase>) -> SpendingScreen {
        SpendingScreen {
            spending: Spending {
                length_s,
                ended,
                spans: vec![InputSpan {
                    start_s: 0.0,
                    end_s: 1.0,
                    new: tokens,
                    cached: 0.0,
                }],
                phases,
                ..Default::default()
            },
            now_ts: String::new(),
            selected_row: None,
            open_step: None,
            last_finished: None,
            head: TapeHead::Normal,
            drawn_ledger: Default::default(),
        }
    }

    fn draw_at(
        size: (u16, u16),
        screen: &SpendingScreen,
        scale_top: f64,
        opened: &BTreeMap<String, bool>,
    ) -> (Drawn, String) {
        let view = SpendingView {
            scale_top,
            opened: opened.clone(),
            ..Default::default()
        };
        draw_view(size, screen, &view)
    }

    fn draw_view(
        (width, height): (u16, u16),
        screen: &SpendingScreen,
        view: &SpendingView,
    ) -> (Drawn, String) {
        let terminal = Rect::new(0, 0, width, height);
        let area = Rect::new(0, 0, width, height - 3);
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let mut buffer = Buffer::empty(area);
        let styles = Styles::new(&theme, theme.border_focused);
        let drawn = draw(
            &mut buffer,
            area,
            terminal,
            screen,
            &|_| "12:00:00".to_string(),
            view,
            &theme,
            &styles,
        );
        let rows: Vec<String> = (0..area.height)
            .map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect())
            .collect();
        (drawn, rows.join("\n"))
    }

    /// The screen's first row with `text`, its columns one space apart.
    fn row_with(text: &str, screen: &str) -> String {
        let row = screen.lines().find(|row| row.contains(text));
        let row = row.unwrap_or_else(|| panic!("no {text:?} in:\n{screen}"));
        row.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn the_scale_only_grows_while_the_run_goes_on_and_fits_once_it_has_ended() {
        let none = BTreeMap::new();
        let top = |length_s, ended, kept| {
            let screen = screen(length_s, ended, 10_000.0, Vec::new());
            let (drawn, text) = draw_at((120, 30), &screen, kept, &none);
            (drawn.scale_top, text)
        };
        // 10 kt in the first second, 600 kt/min.
        let (first, text) = top(20.0, false, 0.0);
        assert_eq!(first, 8e5);
        assert!(text.contains("800k") && text.contains("400k"), "{text}");
        // A column of several seconds has a lower rate, on the same scale.
        let (later, text) = top(600.0, false, first);
        assert_eq!(later, 8e5);
        assert!(text.contains("800k"), "{text}");
        assert_eq!(top(20.0, false, 1e5).0, 8e5);
        let (ended, text) = top(600.0, true, first);
        assert_eq!(ended, 8e4);
        assert!(text.contains("80k") && !text.contains("800k"), "{text}");
    }

    /// 44 columns of a 44th of 49 seconds end just before 49 seconds do.
    #[test]
    fn the_whole_run_reaches_its_end_where_its_columns_round_below_it() {
        let ends = |state| {
            let mut last = phase("build", state, 1, &[]);
            last.span_s = Some((1.0, 49.0));
            let ended = state == PhaseState::Ended;
            let screen = screen(49.0, ended, 10_000.0, vec![last]);
            let size = chart_size(&screen.spending, Rect::new(0, 0, 80, 30));
            let window = SpendingView::default().chart.window(size);
            assert!(window.end_s() < 49.0, "{}", size.width);
            let (_, text) = draw_at((80, 30), &screen, 0.0, &BTreeMap::new());
            // The chart, its axis, its labels and the phases.
            let rows = text.lines().skip(1).take(9);
            let end = |row: &str| row.chars().nth(77).unwrap();
            rows.map(end).collect::<String>()
        };
        assert_eq!(ends(PhaseState::Running), "┃┃┃┃┃┃┃s┃");
        assert_eq!(ends(PhaseState::Ended), "      ─ ┤");
    }

    #[test]
    fn the_rate_beside_the_chart_says_what_it_is_over() {
        let none = BTreeMap::new();
        let rate = |length_s, ended| {
            let screen = screen(length_s, ended, 10_000.0, Vec::new());
            let (_, text) = draw_at((187, 61), &screen, 0.0, &none);
            let name = if ended { "mean" } else { "rate" };
            row_with(name, &text)
        };
        assert!(rate(30.0, false).contains("rate 20.0 kt/min so far"));
        assert!(rate(120.0, false).contains("rate 0 t/min over the last minute"));
        assert!(rate(120.0, true).contains("mean 5.0 kt/min over the run"));
    }

    /// The input of the run is all in its first second.
    #[test]
    fn a_zoomed_chart_without_input_has_the_rate_and_no_peak() {
        let beside = |ended, tokens, zoomed| {
            let screen = screen(120.0, ended, tokens, Vec::new());
            let mut view = SpendingView::default();
            if zoomed {
                let terminal = Rect::new(0, 0, 187, 61);
                view.chart.zoom_in(chart_size(&screen.spending, terminal));
            }
            let (_, text) = draw_view((187, 61), &screen, &view);
            ["peak  ", "rate  ", "mean  "].map(|name| text.contains(name))
        };
        assert_eq!(beside(false, 10_000.0, false), [true, true, false]);
        assert_eq!(beside(false, 10_000.0, true), [false, true, false]);
        assert_eq!(beside(true, 10_000.0, true), [false, false, true]);
        assert_eq!(beside(false, 0.0, false), [false, false, false]);
    }

    /// The run's rate is highest at its start, left of the zoomed chart.
    #[test]
    fn an_ended_runs_zoomed_chart_keeps_its_scale_while_the_cursor_moves() {
        let terminal = Rect::new(0, 0, 187, 61);
        let screen = screen(600.0, true, 10_000.0, Vec::new());
        let size = chart_size(&screen.spending, terminal);
        let mut view = SpendingView::default();
        view.chart.to_start();
        view.chart.zoom_in(size);
        let draw_top = |view: &mut SpendingView| {
            view.scale_top = draw_view((187, 61), &screen, view).0.scale_top;
            view.scale_top
        };
        let top = draw_top(&mut view);
        assert_eq!(top, 4e5);
        while view.chart.window(size).start_s() < 1.0 {
            view.chart.move_cursor(1, size);
        }
        let columns = screen.spending.columns(&view.chart.window(size));
        assert_eq!(columns.peak(), None);
        assert_eq!(draw_top(&mut view), top);
        // The whole run is fitted again.
        view.chart.zoom_out(size);
        assert_eq!(draw_top(&mut view), 2e5);
    }

    #[test]
    fn running_prompts_are_counted_beside_the_chart() {
        let none = BTreeMap::new();
        let mut screen = screen(30.0, false, 10_000.0, Vec::new());
        let mut text = |prompts| {
            screen.spending.undrawn_prompts = prompts;
            draw_at((187, 61), &screen, 0.0, &none).1
        };
        assert!(!text(0).contains("not drawn yet"));
        assert!(text(1).contains("1 running prompt not drawn yet"));
        assert!(text(8).contains("8 running prompts not drawn yet"));
    }

    #[test]
    fn the_title_has_the_time_of_a_column_where_it_fits() {
        let title_at = |length_s, width, height| {
            let screen = screen(length_s, false, 1.0, Vec::new());
            let terminal = Rect::new(0, 0, width, height);
            title(&screen.spending, &SpendingView::default(), terminal)
        };
        let whole = "Signal · Input per Minute · Whole Run";
        assert_eq!(
            title_at(36.1, 187, 61),
            format!("{whole} · 0.3s per Column")
        );
        assert_eq!(
            title_at(1.5, 187, 61),
            format!("{whole} · 11 ms per Column")
        );
        assert_eq!(
            title_at(36.1, 80, 24),
            format!("{whole} · ▰ Used ▱ Still to Come")
        );
    }

    #[test]
    fn the_title_names_each_zoom_step_and_the_whole_run_past_the_last() {
        let terminal = Rect::new(0, 0, 187, 61);
        // Longer than the chart at a minute per column.
        let screen = screen(10_000.0, false, 1.0, Vec::new());
        let size = chart_size(&screen.spending, terminal);
        let mut view = SpendingView::default();
        let whole = title(&screen.spending, &view, terminal);
        assert!(whole.contains("· Whole Run · 1m15s per Column"), "{whole}");
        let steps = [
            "1 min", "30 s", "10 s", "5 s", "2 s", "1 s", "500 ms", "200 ms", "100 ms", "50 ms",
        ];
        for step in steps {
            view.chart.zoom_in(size);
            assert_eq!(
                title(&screen.spending, &view, terminal),
                format!("Signal · Input per Minute · {step} per Column")
            );
        }
        for _ in steps {
            view.chart.zoom_out(size);
        }
        assert_eq!(title(&screen.spending, &view, terminal), whole);
    }

    /// The rows of the chart and of Biggest Calls, and the ledger's.
    fn rows_at(height: u16) -> (u16, u16, u16) {
        let sizes = Sizes::new(Rect::new(0, 0, 187, height));
        // The header, status line and key bar; the pane's borders, the
        // axis, the phases, the rule, the heads, the sums and Totals.
        let ledger = height - 3 - sizes.calls_rows - sizes.chart_rows - 11;
        (sizes.chart_rows, sizes.calls_rows, ledger)
    }

    #[test]
    fn the_rows_opened_in_biggest_calls_fold_first() {
        assert_eq!(rows_at(61), (16, 14, 17));
        for (height, calls) in [(60, 13), (59, 12), (58, 11), (57, 10)] {
            assert_eq!(rows_at(height), (16, calls, 17), "{height}");
        }
        // Rows past the frame's are the ledger's.
        assert_eq!(rows_at(70), (16, 14, 26));
    }

    #[test]
    fn the_chart_gets_lower_before_the_ledger_gives_up_a_row() {
        for height in 47..=56 {
            let (chart, calls, ledger) = rows_at(height);
            assert_eq!(chart, 6 + (height - 47) / 2 * 2, "{height}");
            assert_eq!(calls, 10, "{height}");
            assert_eq!(ledger, 17 + (height - 47) % 2, "{height}");
        }
    }

    #[test]
    fn the_rows_for_finished_phases_fold_second() {
        for (height, ledger) in [(46, 16), (45, 15), (44, 14), (43, 13)] {
            assert_eq!(rows_at(height), (6, 10, ledger), "{height}");
        }
    }

    #[test]
    fn the_smallest_calls_fold_last_above_40_rows() {
        for (height, calls) in [(42, 9), (41, 8), (40, 7)] {
            assert_eq!(rows_at(height), (6, calls, 13), "{height}");
        }
    }

    #[test]
    fn below_40_rows_the_calls_the_steps_in_lanes_and_the_rule_go() {
        let at = |height| {
            let sizes = Sizes::new(Rect::new(0, 0, 187, height));
            (
                (sizes.calls_rows, sizes.steps_in_lanes, sizes.ledger_rule),
                (sizes.chart_rows, sizes.phases_below_axis, sizes.spent),
            )
        };
        assert_eq!(at(40), ((7, true, true), (6, true, true)));
        assert_eq!(at(39), ((0, false, false), (6, true, true)));
        assert_eq!(at(30), ((0, false, false), (6, true, true)));
        assert_eq!(at(29), ((0, false, false), (4, false, false)));
    }

    #[test]
    fn the_selected_row_is_marked_and_enter_opens_or_folds_its_phase() {
        use PhaseState::{Ended, Running};
        let phases = vec![
            phase("plan", Ended, 50, &["read", "write"]),
            phase("build", Running, 90, &["a", "b"]),
        ];
        let mut screen = screen(30.0, false, 10_000.0, phases);
        // `plan` opens by itself in rows to spare, unless `enter` folded it.
        let mut opened = BTreeMap::from([("prime.plan".to_string(), false)]);

        screen.selected_row = Some("prime.build".to_string());
        let (drawn, text) = draw_at((187, 61), &screen, 0.0, &opened);
        assert!(row_with("build", &text).starts_with("❯ ✓ build"), "{text}");
        assert_eq!(
            *drawn.rows,
            [
                "prime.plan",
                "prime.build",
                "prime.build.a",
                "prime.build.b"
            ]
        );
        assert_eq!(drawn.enter, Enter::Fold("prime.build".to_string(), true));

        screen.selected_row = Some("prime.plan".to_string());
        let (drawn, text) = draw_at((187, 61), &screen, 0.0, &opened);
        assert!(row_with("plan", &text).starts_with("❯ ✓ plan"), "{text}");
        assert!(row_with("build", &text).starts_with("✓ build"), "{text}");
        assert!(!text.contains("✓ write"), "{text}");
        assert_eq!(drawn.enter, Enter::Fold("prime.plan".to_string(), false));

        opened.insert("prime.plan".to_string(), true);
        let (drawn, text) = draw_at((187, 61), &screen, 0.0, &opened);
        assert!(row_with("write", &text).starts_with("╚═ ✓ write"), "{text}");
        assert_eq!(drawn.enter, Enter::Fold("prime.plan".to_string(), true));
        assert_eq!(
            drawn.rows[..3],
            ["prime.plan", "prime.plan.read", "prime.plan.write"]
        );

        // A row folded away leaves the mark on its phase.
        opened.insert("prime.build".to_string(), false);
        screen.selected_row = Some("prime.build.b".to_string());
        let (drawn, text) = draw_at((187, 61), &screen, 0.0, &opened);
        assert!(row_with("build", &text).starts_with("❯ ✓ build"), "{text}");
        assert_eq!(drawn.selected.as_deref(), Some("prime.build"));
    }

    #[test]
    fn enter_opens_a_row_of_a_single_call_and_nothing_on_one_without() {
        let mut plan = phase("plan", PhaseState::Ended, 50, &[]);
        plan.row.only_call = Some("prime.plan.ask".to_string());
        let ship = phase("ship", PhaseState::Waiting, 0, &[]);
        let mut screen = screen(30.0, false, 10_000.0, vec![plan, ship]);
        screen.selected_row = Some("prime.plan".to_string());
        let none = BTreeMap::new();
        let drawn = draw_at((120, 30), &screen, 0.0, &none).0;
        assert_eq!(drawn.enter, Enter::OpenStep("prime.plan.ask".to_string()));
        screen.selected_row = Some("prime.ship".to_string());
        let drawn = draw_at((120, 30), &screen, 0.0, &none).0;
        assert_eq!(drawn.enter, Enter::Nothing);
    }

    #[test]
    fn the_smallest_finished_phases_share_a_row_when_the_terminal_is_short() {
        let mut phases: Vec<LedgerPhase> = (0..14)
            .map(|i| phase(&format!("part{i:02}"), PhaseState::Ended, 100 - i, &[]))
            .collect();
        phases.push(phase("last", PhaseState::Running, 1, &[]));
        let screen = screen(30.0, false, 10_000.0, phases);
        let none = BTreeMap::new();
        let (_, tall) = draw_at((187, 61), &screen, 0.0, &none);
        assert!(!tall.contains("smaller phases") && tall.contains("part13"));
        let (drawn, short) = draw_at((120, 30), &screen, 0.0, &none);
        let shared = row_with("smaller phases", &short);
        let shown = short.lines().filter(|row| row.contains("✓ part")).count();
        assert!(
            shared.starts_with(&format!("+ {} smaller phases", 14 - shown)),
            "{short}"
        );
        assert!(
            short.contains("part00") && short.contains("last"),
            "{short}"
        );
        assert_eq!(drawn.rows.len(), 15);
    }
}
