//! Draws the Signal's Biggest Calls (`design/tui-design.md` §2.2) from
//! [`oscilloscope_core::biggest_calls`].

use std::collections::HashSet;
use std::rc::Rc;

use crate::spending_view::{Canvas, Enter, Styles, cost_text};
use crate::theme::Theme;
use crate::tui::{tape_glyph, tape_glyph_style};
use oscilloscope_core::biggest_calls::{BiggestCall, CallLine, SingleCall, call_lines, call_on};
use oscilloscope_core::format::{format_share_pct, format_tokens};
use oscilloscope_core::names::{display_width, truncate_display_width};
use oscilloscope_core::render::RowKind;
use oscilloscope_core::spending::{Spend, Spending};
use ratatui::style::Style;

pub const TITLE: &str = "Biggest Calls · A Loop's Prompts Together";

/// Where the columns are, from the pane's left border: their ends, but
/// for the bar and the last one.
struct CallColumns {
    /// `None` where the calls' names need the room.
    bar: Option<(u16, u16)>,
    tokens_end: u16,
    share_end: u16,
    turns_end: u16,
    context_end: u16,
    cost_end: u16,
    cached_end: u16,
    kind_x: Option<u16>,
}

impl CallColumns {
    fn new(terminal_width: u16) -> Self {
        let (bar, tokens_end) = match terminal_width {
            150.. => (Some((50, 24)), 82),
            110..=149 => (Some((36, 10)), 54),
            _ => (None, 38),
        };
        let ends = if bar.is_some() {
            [6, 13, 25, 35, 43]
        } else {
            [6, 12, 25, 33, 40]
        };
        let [share_end, turns_end, context_end, cost_end, cached_end] =
            ends.map(|offset| tokens_end + offset);
        CallColumns {
            bar,
            tokens_end,
            share_end,
            turns_end,
            context_end,
            cost_end,
            cached_end,
            kind_x: bar.map(|_| cached_end + 2),
        }
    }
}

/// What the calls tell the keys.
pub struct DrawnCalls {
    /// The ids of the rows `↑↓` move over, from the top.
    pub rows: Rc<[String]>,
    pub selected: Option<String>,
    pub enter: Enter,
}

/// The heads at `y`, and the calls in `height` rows below them.
#[allow(clippy::too_many_arguments)]
pub fn draw_calls(
    canvas: &mut Canvas<'_>,
    (y, height): (u16, usize),
    terminal_width: u16,
    spending: &Spending,
    in_ledger: &HashSet<&str>,
    selected: Option<&str>,
    has_focus: bool,
    (theme, styles): (&Theme, &Styles),
) -> DrawnCalls {
    let calls = &spending.calls;
    let columns = CallColumns::new(terminal_width);
    let bold = styles.bold;
    canvas.put(4, y, "CALL", bold);
    for (end, head) in [
        (columns.tokens_end, "TOKENS"),
        (columns.share_end, "SHARE"),
        (columns.turns_end, "TURNS"),
        (columns.context_end, "CONTEXT"),
        (columns.cost_end, "COST"),
        (columns.cached_end, "CACHED"),
    ] {
        canvas.put_ending_at(end, y, head, bold);
    }
    let lines = call_lines(calls, height, in_ledger);
    let on: Vec<_> = lines.iter().map(|line| call_on(calls, line)).collect();
    // A prompt that is folded away again leaves the mark on its row.
    let holds = |id: &str| {
        let call = calls.iter().find(|call| call.id == id);
        call.is_some_and(|call| call.calls.iter().any(|c| Some(c.id.as_str()) == selected))
    };
    let at = selected.and_then(|selected| {
        let own = on.iter().position(|on| on.is_some_and(|o| o.0 == selected));
        own.or_else(|| on.iter().position(|on| on.is_some_and(|o| holds(o.0))))
    });
    let at = at.or_else(|| on.iter().position(Option::is_some));
    let view = CallsView {
        columns,
        tokens: spending.tokens().max(1) as f64,
        largest_bar: spending.largest_bar().max(1) as f64,
        theme,
        styles,
    };
    for (i, line) in lines.iter().enumerate() {
        view.draw_line(canvas, y + 1 + i as u16, calls, line);
        if has_focus && at == Some(i) {
            canvas.mark_selected(y + 1 + i as u16, styles);
        }
    }
    if calls.is_empty() {
        canvas.put(4, y + 1, "no calls yet", styles.muted);
    }
    DrawnCalls {
        rows: on.iter().flatten().map(|on| on.0.to_string()).collect(),
        selected: at.and_then(|at| on[at]).map(|on| on.0.to_string()),
        enter: match at.and_then(|at| on[at]) {
            Some((_, path)) => Enter::OpenStep(path.to_string()),
            None => Enter::Nothing,
        },
    }
}

struct CallsView<'a> {
    columns: CallColumns,
    tokens: f64,
    largest_bar: f64,
    theme: &'a Theme,
    styles: &'a Styles,
}

impl CallsView<'_> {
    fn draw_line(&self, canvas: &mut Canvas<'_>, y: u16, calls: &[BiggestCall], line: &CallLine) {
        let styles = self.styles;
        match *line {
            CallLine::Call(at) => self.draw_call(canvas, y, &calls[at]),
            CallLine::Prompt(at, prompt, is_last) => {
                let single = &calls[at].calls[prompt];
                let joint = if is_last { "╚═ " } else { "╠═ " };
                let x = canvas.put(6, y, joint, styles.border);
                self.put_name(canvas, x, y, &[(single.passes.as_str(), styles.muted)]);
                self.draw_figures(canvas, y, &single.spend, 0, (styles.muted, styles.muted));
                self.draw_cached(canvas, y, 0, single.cached, styles.muted);
            }
            CallLine::OtherPrompts(at, from) => {
                let x = canvas.put(6, y, "╚═ ", styles.border);
                let text = other_prompts(&calls[at].calls[from..], calls[at].unlisted);
                canvas.put(x, y, &text, styles.muted);
            }
            CallLine::OtherCalls(from) => self.draw_others(canvas, y, &calls[from..]),
        }
    }

    /// Cut before the next column starts.
    fn put_name(&self, canvas: &mut Canvas<'_>, mut x: u16, y: u16, parts: &[(&str, Style)]) {
        let end = self
            .columns
            .bar
            .map_or(self.columns.tokens_end - 8, |b| b.0);
        for (text, style) in parts {
            let room = usize::from(end.saturating_sub(x + 1));
            x = canvas.put(x, y, &truncate_display_width(text, room), *style);
        }
    }

    fn draw_call(&self, canvas: &mut Canvas<'_>, y: u16, call: &BiggestCall) {
        let styles = self.styles;
        let glyph = tape_glyph(RowKind::Unknown, call.status);
        let glyph_style = tape_glyph_style(RowKind::Unknown, call.status, self.theme);
        let x = canvas.put(4, y, &format!("{glyph} "), glyph_style);
        let after = if call.is_shared() {
            format!(" ×{}", call.count())
        } else {
            let passes = call.calls.first().map_or("", |only| only.passes.as_str());
            let space = if passes.is_empty() { "" } else { " " };
            format!("{space}{passes}")
        };
        match &call.step {
            Some(step) => {
                let phase = format!("{} ", call.phase);
                let parts = [
                    (phase.as_str(), styles.muted),
                    ("› ", styles.dim),
                    (step.as_str(), styles.text),
                    (after.as_str(), styles.muted),
                ];
                self.put_name(canvas, x, y, &parts);
            }
            None => {
                let parts = [(call.phase.as_str(), styles.text), (&after, styles.muted)];
                self.put_name(canvas, x, y, &parts);
            }
        }
        // A text too wide for the column moves what is right of it.
        let context = context_text(call);
        let column = self.columns.context_end - self.columns.turns_end;
        let over = (display_width(&context) as u16 + 1).saturating_sub(column);
        self.draw_figures(canvas, y, &call.spend, over, (styles.bar, styles.text));
        let turns = match call.spend.turns {
            0 => "—".to_string(),
            turns => turns.to_string(),
        };
        canvas.put_ending_at(self.columns.turns_end, y, &turns, styles.text);
        canvas.put_ending_at(self.columns.context_end + over, y, &context, styles.text);
        self.draw_cached(canvas, y, over, call.cached, styles.text);
        if let Some(x) = self.columns.kind_x {
            canvas.put(x + over, y, &call.kind_text(), styles.muted);
        }
    }

    fn cells(&self, tokens: u64) -> usize {
        let width = self.columns.bar.map_or(0, |bar| bar.1);
        let share = tokens as f64 / self.largest_bar;
        (share * f64::from(width)).round() as usize
    }
}

/// An agent's `18k → 43k`, a shared row's `28.6 kt each`.
fn context_text(call: &BiggestCall) -> String {
    let k = |tokens: u64| format!("{}k", (tokens + 500) / 1000);
    match (call.context, call.each) {
        (Some((Some(first), last)), _) if call.spend.turns != 1 => {
            format!("{} → {}", k(first), k(last))
        }
        (Some((_, last)), _) => k(last),
        (None, Some(each)) => format!("{} each", format_tokens(each)),
        (None, None) => String::new(),
    }
}

/// `+ 21 more done, 21.1 kt to 36.9 kt · 8 running`, and `· 40 later`
/// for those of which only the sum is known.
fn other_prompts(others: &[SingleCall], later: u64) -> String {
    let done: Vec<u64> = others
        .iter()
        .filter(|call| call.spend.running == 0)
        .map(|call| call.spend.tokens)
        .collect();
    let mut parts = Vec::new();
    if let (Some(&largest), Some(&smallest)) = (done.first(), done.last()) {
        let (largest, smallest) = (format_tokens(largest), format_tokens(smallest));
        let range = if largest == smallest {
            largest
        } else {
            format!("{smallest} to {largest}")
        };
        parts.push(format!("{} more done, {range}", done.len()));
    }
    let running = others.len() - done.len();
    if running > 0 {
        parts.push(format!("{running} running"));
    }
    if later > 0 {
        parts.push(format!("{later} later"));
    }
    format!("+ {}", parts.join(" · "))
}

impl CallsView<'_> {
    /// The bar, the tokens, their share and the cost, that one `over`
    /// cells to the right of its column.
    fn draw_figures(
        &self,
        canvas: &mut Canvas<'_>,
        y: u16,
        spend: &Spend,
        over: u16,
        (bar_style, style): (Style, Style),
    ) {
        if let Some((x, _)) = self.columns.bar {
            canvas.put(x, y, &"▰".repeat(self.cells(spend.tokens)), bar_style);
        }
        let share = format_share_pct(spend.tokens as f64 / self.tokens * 100.0);
        let tokens = format_tokens(spend.tokens);
        canvas.put_ending_at(self.columns.tokens_end, y, &tokens, style);
        canvas.put_ending_at(self.columns.share_end, y, &share, self.styles.muted);
        let (cost, unpriced) = cost_text(spend, self.styles);
        let style = if spend.cost_usd.is_some() {
            style
        } else {
            unpriced
        };
        canvas.put_ending_at(self.columns.cost_end + over, y, &cost, style);
    }

    fn draw_cached(
        &self,
        canvas: &mut Canvas<'_>,
        y: u16,
        over: u16,
        cached: Option<f64>,
        style: Style,
    ) {
        if let Some(share) = cached {
            let text = format!("{:.0}%", share * 100.0);
            canvas.put_ending_at(self.columns.cached_end + over, y, &text, style);
        }
    }

    fn draw_others(&self, canvas: &mut Canvas<'_>, y: u16, others: &[BiggestCall]) {
        let muted = self.styles.muted;
        let largest = others.first().map_or(0, |call| call.spend.tokens) as f64;
        let under = (largest / self.tokens * 100.0).floor() as u64 + 1;
        let each = if others.len() == 1 { "" } else { " each" };
        let text = format!("+ {} more, under {under}%{each}", others.len());
        canvas.put(4, y, &text, muted);
        let spend = Spend::sum(others.iter().map(|call| &call.spend));
        self.draw_figures(canvas, y, &spend, 0, (muted, muted));
        if let Some(x) = self.columns.kind_x {
            let names: Vec<String> = others.iter().map(BiggestCall::name).collect();
            canvas.put(x, y, &names.join(" · "), muted);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeName;
    use oscilloscope_core::model::StatusKind;
    use oscilloscope_core::spending::{CallKind, LedgerPhase, LedgerRow, PhaseState};
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;

    fn agent() -> BiggestCall {
        let spend = Spend {
            tokens: 218_000,
            cost_usd: Some(0.2),
            turns: 7,
            agents: 1,
            ..Default::default()
        };
        BiggestCall {
            id: "prime.plan.write".to_string(),
            kind: CallKind::Agent,
            phase: "plan".to_string(),
            step: Some("write".to_string()),
            status: StatusKind::Done,
            spend,
            cached: Some(0.8),
            context: Some((Some(18_400), 43_000)),
            each: None,
            model: Some("m".to_string()),
            calls: vec![single("prime.plan.write", spend)],
            unlisted: 0,
        }
    }

    fn single(path: &str, spend: Spend) -> SingleCall {
        SingleCall {
            id: path.to_string(),
            path: path.to_string(),
            passes: String::new(),
            status: StatusKind::Done,
            spend,
            cached: Some(0.7),
        }
    }

    /// Two prompts of a loop.
    fn prompts() -> BiggestCall {
        let spend = |tokens, prompts| Spend {
            tokens,
            prompts,
            ..Default::default()
        };
        BiggestCall {
            id: "prime.build.edit".to_string(),
            kind: CallKind::Prompt,
            phase: "build".to_string(),
            step: Some("edit".to_string()),
            spend: spend(57_200, 2),
            cached: Some(0.7),
            context: None,
            each: Some(28_600),
            calls: vec![
                single("prime.build.edit.iter_1", spend(30_000, 1)),
                single("prime.build.edit.iter_0", spend(27_200, 1)),
            ],
            ..agent()
        }
    }

    fn draw(width: u16, calls: Vec<BiggestCall>, selected: Option<&str>) -> (DrawnCalls, String) {
        // The largest phase, which has a full bar.
        let row = LedgerRow {
            path: "prime.plan".to_string(),
            name: "plan".to_string(),
            status: StatusKind::Done,
            spend: agent().spend,
            passes: None,
            waiting: 0,
            only_call: None,
            children: Vec::new(),
        };
        let spending = Spending {
            phases: vec![LedgerPhase {
                state: PhaseState::Ended,
                span_s: None,
                usual: None,
                row,
                doing: None,
            }],
            calls,
            ..Default::default()
        };
        let area = Rect::new(0, 0, width, 7);
        let mut buffer = Buffer::empty(area);
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let mut canvas = Canvas {
            buffer: &mut buffer,
            area,
        };
        let drawn = draw_calls(
            &mut canvas,
            (1, 3),
            width,
            &spending,
            &HashSet::new(),
            selected,
            true,
            (&theme, &Styles::new(&theme, theme.border_focused)),
        );
        let rows: Vec<String> = (0..area.height)
            .map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect())
            .collect();
        (drawn, rows.join("\n"))
    }

    #[test]
    fn a_shared_row_counts_the_prompts_it_doesnt_list() {
        let others = |later| other_prompts(&prompts().calls[1..], later);
        assert_eq!(others(0), "+ 1 more done, 27.2 kt");
        assert_eq!(others(40), "+ 1 more done, 27.2 kt · 40 later");
        assert_eq!(other_prompts(&[], 40), "+ 40 later");
        let calls = BiggestCall {
            unlisted: 40,
            ..prompts()
        };
        let (_, screen) = draw(150, vec![calls], None);
        assert!(screen.contains("build › edit ×42 "), "{screen}");
        assert!(screen.contains("╠═ "), "{screen}");
        assert!(
            screen.contains("╚═ + 1 more done, 27.2 kt · 40 later"),
            "{screen}"
        );
    }

    /// The words of the first row with `text`.
    fn row_with(text: &str, screen: &str) -> String {
        let row = screen.lines().find(|row| row.contains(text));
        let row = row.unwrap_or_else(|| panic!("no {text:?} in:\n{screen}"));
        row.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn a_call_has_every_figure_at_each_width() {
        for (width, bar, kind) in [
            (187, true, " agent · m"),
            (149, true, " agent · m"),
            (110, true, " agent · m"),
            (109, false, ""),
            (80, false, ""),
        ] {
            let (_, screen) = draw(width, vec![agent(), prompts()], None);
            assert_eq!(
                row_with("CALL", &screen),
                "CALL TOKENS SHARE TURNS CONTEXT COST CACHED"
            );
            let agent = row_with("plan", &screen);
            assert_eq!(agent.contains('▰'), bar, "{width}: {agent}");
            let figures = format!("7 18k → 43k $0.20 80%{kind}");
            assert!(agent.ends_with(&figures), "{width}: {agent}");
            // The widest text of the column leaves the cached share whole.
            let prompts = row_with("build", &screen);
            assert!(prompts.contains("— 28.6 kt each"), "{width}: {prompts}");
            assert!(prompts.contains(" 70%"), "{width}: {prompts}");
        }
    }

    #[test]
    fn the_mark_is_on_the_selected_call_else_on_the_largest() {
        let calls = || vec![agent(), prompts()];
        let (drawn, screen) = draw(187, calls(), None);
        assert_eq!(*drawn.rows, ["prime.plan.write", "prime.build.edit"]);
        assert!(row_with("plan", &screen).starts_with("❯ ✓"), "{screen}");
        assert_eq!(drawn.enter, Enter::OpenStep("prime.plan.write".to_string()));
        // A shared row opens its largest prompt, also when the selected
        // prompt has no row of its own.
        for selected in ["prime.build.edit", "prime.build.edit.iter_0"] {
            let (drawn, screen) = draw(187, calls(), Some(selected));
            assert!(row_with("build", &screen).starts_with("❯ ✓"), "{screen}");
            assert_eq!(drawn.selected.as_deref(), Some("prime.build.edit"));
            let largest = "prime.build.edit.iter_1".to_string();
            assert_eq!(drawn.enter, Enter::OpenStep(largest));
        }
        let (drawn, screen) = draw(187, Vec::new(), None);
        assert!(screen.contains("no calls yet"));
        assert!(drawn.rows.is_empty() && drawn.enter == Enter::Nothing);
    }
}
