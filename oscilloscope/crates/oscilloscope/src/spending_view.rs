//! Draws the Signal's chart and ledger (`design/tui-design.md` §2.2)
//! from [`oscilloscope_core::spending_screen`].

use std::collections::BTreeMap;

use crate::theme::Theme;
use crate::tui::{tape_deviation_style, tape_glyph, tape_glyph_style};
use oscilloscope_core::format::{
    format_cost, format_duration, format_share_pct, format_tokens, format_tokens_arrow,
    format_usual_deviation,
};
use oscilloscope_core::names::{display_width, truncate_display_width};
use oscilloscope_core::render::RowKind;
use oscilloscope_core::spending::{
    Ahead, LedgerPhase, LedgerRow, PhaseState, Spend, Spending, round_top,
};
use oscilloscope_core::spending_screen::{
    Fold, LedgerLine, LedgerView, SpendingScreen, axis_tick_step_s,
};
use oscilloscope_core::track::Doing;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

/// The rows and columns the pane's parts take at one terminal size.
struct Sizes {
    chart_rows: u16,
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
        Sizes {
            chart_rows: match height {
                40.. => 16,
                30..=39 => 6,
                _ => 4,
            },
            spaced: tall,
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

pub struct Styles {
    text: Style,
    muted: Style,
    dim: Style,
    bold: Style,
    border: Style,
    accent: Style,
    bar: Style,
    selected: Style,
}

impl Styles {
    pub fn new(theme: &Theme, border: ratatui::style::Color) -> Self {
        let fg = |color| Style::default().fg(color);
        Styles {
            text: fg(theme.text),
            muted: fg(theme.fg_muted),
            dim: fg(theme.dim),
            bold: fg(theme.text).add_modifier(Modifier::BOLD),
            border: fg(border),
            accent: fg(theme.accent_primary).add_modifier(Modifier::BOLD),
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
struct Canvas<'a> {
    buffer: &'a mut Buffer,
    area: Rect,
}

impl Canvas<'_> {
    fn end(&self) -> u16 {
        self.area.width.saturating_sub(2)
    }

    /// Writes at `x`, `y` from the pane's corner and gives the column
    /// after the text, which ends in `⋯` when it doesn't fit.
    fn put(&mut self, x: u16, y: u16, text: &str, style: Style) -> u16 {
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

    fn put_ending_at(&mut self, end: u16, y: u16, text: &str, style: Style) {
        self.put(
            end.saturating_sub(display_width(text) as u16),
            y,
            text,
            style,
        );
    }

    fn put_all(&mut self, mut x: u16, y: u16, spans: Spans) {
        for (text, style) in spans {
            x = self.put(x, y, &text, style);
        }
    }
}

/// The title, without the parts that don't fit.
pub fn title(spending: &Spending, terminal: Rect) -> String {
    let sizes = Sizes::new(terminal);
    let columns = terminal.width.saturating_sub(sizes.chart_x + 2).max(1);
    let column_s = spending.length_s / f64::from(columns);
    let whole = "Signal · Input per Minute · Whole Run".to_string();
    let per_column = if column_s < 0.05 {
        format!("{:.0} ms", (column_s * 1e3).max(1.0))
    } else {
        format_duration(column_s)
    };
    let per_column = format!(" · {per_column} per Column");
    let key = match (sizes.ledger_rule, spending.ended) {
        (true, _) => "",
        (false, true) => " · ▰ Used",
        (false, false) => " · ▰ Used ▱ Still to Come",
    };
    let room = usize::from(terminal.width).saturating_sub(5);
    let full = format!("{whole}{per_column}{key}");
    if display_width(&full) <= room {
        return full;
    }
    format!("{whole}{key}")
}

/// What the pane tells the keys.
pub struct Drawn {
    /// The top of the chart's scale.
    pub scale_top: f64,
    /// The paths of the ledger's rows, from the top.
    pub rows: Vec<String>,
    pub selected: Option<String>,
    pub enter: Enter,
}

/// What `enter` does on the selected row.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Enter {
    #[default]
    Nothing,
    OpenStep,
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
    clock: &str,
    scale_top: f64,
    opened: &BTreeMap<String, bool>,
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
    let oscilloscope_core::spending_screen::Ledger { lines, selectable } =
        spending.ledger(&LedgerView {
            height,
            steps_in_lanes: sizes.steps_in_lanes,
            opened,
            selected: screen.selected_row.as_deref(),
        });
    // The row that stands for the selection: its own, or the innermost
    // one drawn that it is folded into.
    let selected = lines.iter().rposition(|line| {
        let (Some(path), Some(selected)) = (line.path(), screen.selected_row.as_deref()) else {
            return false;
        };
        selected
            .strip_prefix(path)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
    });
    let selected_path = selected.and_then(|at| lines[at].path());
    let selected_phase = selected_path.and_then(|path| spending.phase_of(path));

    let scale_top = draw_chart(&mut canvas, &sizes, screen, clock, scale_top, styles);
    if sizes.phases_below_axis {
        draw_phases_below_axis(&mut canvas, &sizes, y, spending, selected_phase, styles);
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
    let ledger = Ledger::new(&sizes, spending, theme, styles);
    ledger.draw_heads(&mut canvas, y);
    // The selected row stays in sight when the rows don't fit.
    let from = match selected {
        Some(at) if lines.len() > height => (at + 1).saturating_sub(height),
        _ => 0,
    };
    for (i, line) in lines.iter().enumerate().skip(from).take(height) {
        ledger.draw_line(
            &mut canvas,
            ledger_y + (i - from) as u16,
            line,
            selected == Some(i),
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

    let row = selected.and_then(|at| match &lines[at] {
        LedgerLine::Phase(phase) => Some(&phase.row),
        LedgerLine::Under(_, row) => Some(*row),
        _ => None,
    });
    let enter = match (row, selected_phase) {
        (Some(row), _) if row.only_call.is_some() => Enter::OpenStep,
        (Some(_), Some(phase)) if !phase.row.children.is_empty() => {
            let is_open = lines.iter().any(|line| match line {
                LedgerLine::Under(_, row) => phase.row.children.contains(row),
                _ => false,
            });
            Enter::Fold(phase.row.path.clone(), is_open)
        }
        _ => Enter::Nothing,
    };
    Drawn {
        scale_top,
        selected: selected_path.map(str::to_string),
        rows: selectable.into_iter().map(str::to_string).collect(),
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
fn scale_label(rate: f64) -> String {
    format_tokens_arrow(rate.round() as u64).replace(".0", "")
}

fn draw_chart(
    canvas: &mut Canvas<'_>,
    sizes: &Sizes,
    screen: &SpendingScreen,
    clock: &str,
    scale_top: f64,
    styles: &Styles,
) -> f64 {
    let spending = &screen.spending;
    let left = sizes.chart_x;
    let width = canvas.end().saturating_sub(left);
    let columns = spending.columns(width as usize);
    let peak = columns.peak();
    // A run without tokens has a scale too.
    let fitted = round_top(peak.map_or(0.0, |(rate, _)| rate).max(100.0));
    let top = if spending.ended {
        fitted
    } else {
        fitted.max(scale_top)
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

    let now = format!("Now {clock} · {}", format_duration(spending.length_s));
    let now_x = canvas.end() + 1 - display_width(&now).min(usize::from(canvas.end())) as u16;
    let step_s = axis_tick_step_s(spending.length_s, width as usize);
    let mut tick_s = 0.0;
    while tick_s <= spending.length_s {
        let x = left + (tick_s / spending.length_s.max(1e-6) * f64::from(width)) as u16;
        if x >= canvas.end() {
            break;
        }
        canvas.put(x, axis_y, "┬", styles.dim);
        let label = tick_label(tick_s);
        let label_end = x + label.len() as u16;
        let has_room = if spending.ended {
            label_end <= canvas.end()
        } else {
            label_end + 1 < now_x
        };
        if has_room {
            canvas.put(x, axis_y + 1, &label, styles.muted);
        }
        tick_s += step_s;
    }
    if !spending.ended {
        for y in 1..=axis_y {
            canvas.put(canvas.end() - 1, y, "┃", styles.accent);
        }
        let (x, y) = (canvas.area.x + now_x - 1, canvas.area.y + axis_y + 1);
        canvas.buffer.set_string(x, y, &now, styles.accent);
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
    selected: Option<&LedgerPhase>,
    styles: &Styles,
) {
    canvas.put(3, y, "phases", styles.muted);
    let width = usize::from(canvas.end().saturating_sub(sizes.chart_x));
    let cell = |s: f64| (s / spending.length_s.max(1e-6) * width as f64) as usize;
    let mut next = 0;
    for phase in &spending.phases {
        let Some((start_s, end_s)) = phase.span_s else {
            continue;
        };
        let from = cell(start_s).max(next);
        if from >= width {
            break;
        }
        let is_running = phase.state == PhaseState::Running;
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
        let (line, named) = if is_running {
            (styles.accent, styles.accent)
        } else {
            (styles.muted, styles.bold)
        };
        let (line, named) = (line.patch(ground), named.patch(ground));
        let last = if is_running { "┃" } else { "┤" };
        let x = sizes.chart_x + from as u16;
        let cells = to - from;
        if cells == 1 {
            canvas.put(x, y, if is_running { "┃" } else { "│" }, line);
            continue;
        }
        let name = format!("{} ", phase.row.name);
        let mut at = canvas.put(x, y, "├", line);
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

fn cost_text(spend: &Spend, styles: &Styles) -> (String, Style) {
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

    fn draw_line(&self, canvas: &mut Canvas<'_>, y: u16, line: &LedgerLine<'_>, selected: bool) {
        match line {
            LedgerLine::Phase(phase) => self.draw_phase(canvas, y, phase),
            LedgerLine::Under(joint, row) => {
                let x = canvas.put(4, y, joint, self.styles.border);
                let is_step = display_width(joint) > 3;
                self.draw_below(canvas, x, y, row, is_step);
            }
            LedgerLine::Doing(row) => {
                let styles = self.styles;
                let x = canvas.put(4, y, "╚═ ", styles.border);
                canvas.put(x, y, &format!("● {}", row.name), styles.accent);
                if let Doing::Call(kind, parts) = &row.doing {
                    let mut x = canvas.put(self.calls_x, y, kind, styles.accent);
                    for part in parts {
                        x = canvas.put(x, y, " · ", styles.dim);
                        let is_turn = part.starts_with("turn ");
                        let style = if is_turn { styles.accent } else { styles.text };
                        x = canvas.put(x, y, part, style);
                    }
                }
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
            canvas.put(2, y, "❯", self.styles.accent);
            let row = Rect {
                x: canvas.area.x + 1,
                y: canvas.area.y + y,
                width: canvas.end().saturating_sub(1),
                height: 1,
            };
            canvas.buffer.set_style(row, self.styles.selected);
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
                styles.accent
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
                styles.accent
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
        return format!("{} running", spend.running);
    }
    calls.split(" · ").next().unwrap_or(calls).to_string()
}
