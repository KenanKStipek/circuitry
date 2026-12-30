//! Draws Runs, every run osi knows of on one screen
//! (`design/tui-design.md` §2.5), from [`oscilloscope_core::runs`].

use crate::flow_track::{Spans, Styles, doing_spans, run_lines, spans_width, window};
use crate::keys::RunsState;
use crate::runs_clock;
use crate::theme::Theme;
use crate::tui::{
    DrawCtx, FinishedStepLine, HELP_OVERLAY_HEIGHT, HELP_OVERLAY_WIDTH, MIN_HEIGHT, MIN_WIDTH,
    draw_finished_step_line, draw_key_bar, draw_too_small, fill_border_rows, help_cell, help_row,
    tape_block_title, tape_deviation_style, tape_glyph, tape_glyph_style, tape_help_row,
};
use oscilloscope_core::asking_runs::OpenQuestion;
use oscilloscope_core::diff::parse_instant;
use oscilloscope_core::format;
use oscilloscope_core::history::Outcome;
use oscilloscope_core::model::StatusKind;
use oscilloscope_core::names::{display_width, pad_display_width, truncate_display_width};
use oscilloscope_core::questions;
use oscilloscope_core::rail::{EdgeStyle, edge_style};
use oscilloscope_core::render::RowKind;
use oscilloscope_core::runs::{
    EarlierRun, FailedStep, LaneRow, RunBlock, RunState, RunsScreen, ahead, lane_rows, longest,
    place, seconds_between,
};
use oscilloscope_core::track::{Doing, OpenRow, Track};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

/// Where a run's own rows start in the pane.
pub(crate) const INDENT: usize = 5;
/// The rows an opened run keeps at the least, before the runs below it
/// scroll out of the pane instead.
const OPENED_MIN: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Size {
    /// 150 columns and more: the whole track, and the earlier runs.
    Wide,
    /// 100 to 149: the track as one row.
    Medium,
    /// Below 100: no document, usual or effects.
    Narrow,
    /// Below 80: no tokens either.
    Narrowest,
}

fn size(width: usize) -> Size {
    match width {
        150.. => Size::Wide,
        100.. => Size::Medium,
        80.. => Size::Narrow,
        _ => Size::Narrowest,
    }
}

/// `94/99`, or nothing for a run of which only its question is known.
fn effects_of(run: &RunBlock) -> String {
    let header = &run.header;
    match run.is_only_asking {
        true => String::new(),
        false => crate::tui::totals_row_effects_text(header, header.effects_planned_full),
    }
}

/// Where the head rows' columns are: the right ends of the figures, and
/// where DOCUMENT and ENDS start.
pub(crate) struct Columns {
    pub(crate) name: usize,
    document: Option<(usize, usize)>,
    time: usize,
    tokens: Option<usize>,
    usual: Option<usize>,
    cost: usize,
    effects: Option<usize>,
    ends: usize,
}

/// The widest *names*, *documents* and *effects* that the rows have.
fn columns(size: Size, names: usize, documents: usize, effects: usize) -> Columns {
    let (name_most, document_width, steps) = match size {
        Size::Wide => (40, documents.clamp(20, 32), [8, 10, 8, 9, 10, 4]),
        Size::Medium => (28, documents.clamp(8, 16), [8, 9, 7, 8, 9, 4]),
        Size::Narrow | Size::Narrowest => (18, 0, [7, 9, 0, 9, 0, 3]),
    };
    let name = names.clamp(3, name_most);
    if document_width == 0 {
        let time = INDENT + name + steps[0];
        let tokens = (size == Size::Narrow).then_some(time + steps[1]);
        let cost = tokens.unwrap_or(time) + steps[3];
        return Columns {
            name,
            document: None,
            time,
            tokens,
            usual: None,
            cost,
            effects: None,
            ends: cost + steps[5],
        };
    }
    let start = INDENT + name + 3;
    let mut end = start + document_width;
    let mut next = |step: usize| {
        end += step;
        end
    };
    Columns {
        name,
        document: Some((start, document_width)),
        time: next(steps[0]),
        tokens: Some(next(steps[1])),
        usual: Some(next(steps[2])),
        cost: next(steps[3]),
        effects: Some(next(steps[4].max(effects + 1))),
        ends: next(steps[5]),
    }
}

/// A row written from left to right at given columns.
#[derive(Default)]
pub(crate) struct Cells {
    pub(crate) spans: Spans,
    used: usize,
}

impl Cells {
    pub(crate) fn at(&mut self, column: usize, text: &str, style: Style) {
        let gap = column.saturating_sub(self.used);
        self.push(&" ".repeat(gap), Style::default());
        self.push(text, style);
    }

    pub(crate) fn right(&mut self, end: usize, text: &str, style: Style) {
        self.at(end.saturating_sub(display_width(text)), text, style);
    }

    pub(crate) fn push(&mut self, text: &str, style: Style) {
        self.used += display_width(text);
        self.spans.push((text.to_string(), style));
    }
}

pub(crate) fn cut(text: &str, width: usize) -> String {
    if display_width(text) <= width {
        return text.to_string();
    }
    let kept = truncate_display_width(text, width.saturating_sub(1));
    format!("{}⋯", kept.trim_end_matches(['⋯', '…']))
}

pub(crate) fn bold(style: Style) -> Style {
    style.add_modifier(Modifier::BOLD)
}

/// A failed step's name and its error, without the command a shell step
/// ran: `coverage: repo-b is under its floor`.
pub(crate) fn failure_text(name: &str, error: &str) -> String {
    let words: Vec<&str> = error.split_whitespace().collect();
    let error = words.join(" ");
    let after_exit = error.split_once(" failed (exit ");
    let after_exit = after_exit.and_then(|(_, rest)| rest.split_once("): "));
    let said = after_exit.map_or(error.as_str(), |(_, said)| said);
    if said.starts_with(&format!("{name}: ")) {
        said.to_string()
    } else {
        format!("{name}: {said}")
    }
}

/// `38s`, `2m05s`: the difference of the two clock times as shown, in
/// whole seconds.
fn age(from: &str, now: &str) -> Option<String> {
    let second = |ts: &str| Some(parse_instant(ts)?.timestamp());
    let seconds = (second(now)? - second(from)?).max(0) as f64;
    Some(if seconds < 60.0 {
        format!("{seconds}s")
    } else {
        format::format_duration(seconds)
    })
}

pub(crate) struct View<'a> {
    pub(crate) size: Size,
    pub(crate) width: usize,
    pub(crate) columns: Columns,
    pub(crate) styles: Styles,
    pub(crate) now: &'a str,
    pub(crate) ctx: &'a DrawCtx<'a>,
}

impl View<'_> {
    fn theme(&self) -> &Theme {
        self.ctx.theme
    }

    pub(crate) fn clock(&self, ts: &str) -> String {
        format::format_clock_time(ts, self.ctx.zone).unwrap_or_default()
    }

    pub(crate) fn state_style(&self, state: RunState) -> (char, Style) {
        let fg = |color| Style::default().fg(color);
        match state {
            RunState::Running => ('●', self.styles.accent),
            RunState::Waits | RunState::Paused => ('?', self.styles.secondary),
            RunState::Ended => ('✓', fg(self.theme().status_done)),
            RunState::Failed => ('✗', fg(self.theme().status_failed)),
        }
    }

    fn heads(&self) -> Option<Line<'static>> {
        let (document, _) = self.columns.document?;
        let faint = self.styles.dim;
        let mut row = Cells::default();
        row.at(INDENT, "RUN", faint);
        row.at(document, "DOCUMENT", faint);
        let columns = [
            (Some(self.columns.time), "TIME"),
            (self.columns.tokens, "TOKENS"),
            (self.columns.usual, "USUAL"),
            (Some(self.columns.cost), "COST"),
            (self.columns.effects, "EFFECTS"),
        ];
        for (end, name) in columns {
            if let Some(end) = end {
                row.right(end, name, faint);
            }
        }
        row.at(self.columns.ends, "ENDS", faint);
        Some(window(row.spans, 0, self.width))
    }

    /// A head row, its cells on the selection's background when it is
    /// the selected one.
    fn head_line(&self, row: Cells, selected: bool) -> Line<'static> {
        let end = self.width.saturating_sub(1);
        let mut line = window(row.spans, 0, end);
        if selected {
            let used: usize = line.spans.iter().map(|s| display_width(&s.content)).sum();
            line.spans.push(Span::raw(" ".repeat(end - used.min(end))));
            for span in line.spans.iter_mut().skip(1) {
                span.style = span.style.bg(self.theme().selection_bg);
            }
        }
        line
    }

    pub(crate) fn head_start(&self, glyph: (char, Style), selected: bool) -> Cells {
        let mut row = Cells::default();
        row.push(" ", Style::default());
        row.push(if selected { "❯ " } else { "  " }, self.styles.accent);
        row.push(&format!("{} ", glyph.0), glyph.1);
        row
    }

    fn run_head(&self, run: &RunBlock, selected: bool) -> Line<'static> {
        let styles = &self.styles;
        let header = &run.header;
        let mut row = self.head_start(self.state_style(run.state), selected);
        row.push(&cut(&run.name, self.columns.name), bold(styles.text));
        if let Some((start, width)) = self.columns.document {
            row.at(start, &cut(&run.document, width), styles.muted);
        }
        if run.is_only_asking {
            row.right(self.columns.time, "—", styles.dim);
            row.at(self.columns.ends, "", styles.text);
            self.push_waits(&mut row, run);
            return self.head_line(row, selected);
        }
        let time = format::format_duration(header.elapsed_s);
        row.right(self.columns.time, &time, styles.text);
        if let Some(end) = self.columns.tokens {
            let (sent, received, _) = crate::tui::totals_row_tokens(header);
            row.right(
                end,
                &format::format_tokens(sent + received),
                bold(styles.text),
            );
        }
        if let Some(end) = self.columns.usual {
            match header.usual_dev_pct {
                Some(pct) => row.right(
                    end,
                    &format::format_usual_deviation(pct),
                    bold(tape_deviation_style(pct, self.theme())),
                ),
                None => row.right(end, "—", styles.dim),
            }
        }
        let cost = header.cost.map_or_else(
            || "—".to_string(),
            |cost| format::format_cost(cost.usd, cost.is_lower_bound),
        );
        row.right(self.columns.cost, &cost, styles.text);
        if let Some(end) = self.columns.effects {
            row.right(end, &effects_of(run), styles.text);
        }
        row.at(self.columns.ends, "", styles.text);
        match run.state {
            _ if run.asks() => self.push_waits(&mut row, run),
            RunState::Running | RunState::Waits | RunState::Paused => self.push_eta(&mut row, run),
            _ => {
                let failed = match run.state {
                    RunState::Failed => run.failed.iter().find(|step| !step.handled),
                    _ => None,
                };
                let place = failed.map(|step| step.place.as_str());
                self.push_end(&mut row, run.ended_at.as_deref(), run.state, place, true);
            }
        }
        self.head_line(row, selected)
    }

    /// Nobody knows when a person answers: how long it waits stands in the place of the ETA.
    fn push_waits(&self, row: &mut Cells, run: &RunBlock) {
        let oldest = run.header.waits.open.first();
        let waited = oldest.map(|oldest| format::format_duration(oldest.waited_s));
        let mut waited = waited.map_or(String::new(), |waited| format!(" · {waited}"));
        let used = row.used + display_width(&waited);
        let fits = |words: &str| used + display_width(words) < self.width;
        let words = match run.state {
            RunState::Paused if run.header.waits.cannot_go_on.is_some() => {
                let words = "can't go on";
                if !fits(words) {
                    waited.clear();
                }
                words
            }
            RunState::Paused if fits("paused, not running") => "paused, not running",
            RunState::Paused => "paused",
            _ => "waits for you",
        };
        row.push(words, self.styles.secondary);
        row.push(&waited, self.styles.text);
    }

    /// `lead` (`? `, or how far the run is), the step that asks and its question; then
    /// who wrote it, if a model did, its options and how to answer.
    fn question_rows(&self, run: &RunBlock, lead: Option<Spans>) -> Vec<Line<'static>> {
        const MOST: usize = 3;
        let styles = &self.styles;
        let open = &run.header.waits.open;
        let mut lead = lead;
        let mut out = Vec::new();
        for asked in open.iter().take(MOST) {
            let own = vec![("? ".to_string(), styles.secondary)];
            let mut row = lead.take().unwrap_or(own);
            let place = questions::place(&asked.path);
            match place.split_once(" › ") {
                Some((phase, step)) => {
                    row.push((phase.to_string(), styles.secondary));
                    row.push((format!(" › {step}"), styles.text));
                }
                None => row.push((place, styles.secondary)),
            }
            let form = asked.form.as_ref();
            let says = form.map(OpenQuestion::says).unwrap_or_default();
            row.push((format!("   {says}"), bold(styles.text)));
            out.push(self.below(row));
            if let Some(author) = form.and_then(OpenQuestion::author) {
                out.push(self.below(vec![(format!("   {author}"), styles.muted)]));
            }
            let run_id = run.header.run_id.as_deref();
            let command = questions::answer_command(run_id.unwrap_or(&run.key));
            let mut row: Spans = vec![("╚═ ".to_string(), styles.border)];
            let choices = form.and_then(OpenQuestion::choices);
            let choices = choices.map_or(String::new(), |choices| choices + "   ");
            let room = self.room().saturating_sub(3);
            // With `a` in the key bar, what can be chosen is worth more than the command.
            if display_width(&choices) + display_width(&command) <= room {
                row.push((choices, styles.text));
                row.push((command, styles.muted));
            } else {
                row.push((cut(choices.trim_end(), room), styles.text));
            }
            out.push(self.below(row));
        }
        if open.len() > MOST {
            let more = format!("+ {} more questions", open.len() - MOST);
            out.push(self.below(vec![(more, styles.muted)]));
        }
        out
    }

    fn push_eta(&self, row: &mut Cells, run: &RunBlock) {
        let styles = &self.styles;
        row.push("ETA   ", styles.muted);
        let Some(eta) = run.header.history_eta_ts.as_deref() else {
            row.push("—", styles.dim);
            return;
        };
        row.push(&self.clock(eta), bold(styles.text));
        if let Some(left) = seconds_between(self.now, eta).filter(|left| *left > 0.0) {
            let left = format::format_usual_time(left);
            let about = if left.starts_with('<') { "" } else { "~" };
            row.push(&format!(" · {about}{left} left"), styles.text);
        }
        if self.size == Size::Wide {
            for phase in &run.header.history_eta_rarer {
                let more = format!(
                    ", +{} if {} runs ({} of {})",
                    format::format_usual_time(phase.usual_s),
                    phase.name,
                    phase.worked_runs,
                    phase.runs
                );
                row.push(&more, styles.muted);
            }
        }
    }

    fn push_end(
        &self,
        row: &mut Cells,
        ended_at: Option<&str>,
        state: RunState,
        place: Option<&str>,
        current: bool,
    ) {
        let muted = self.styles.muted;
        let (word, style) = match state {
            RunState::Failed => ("failed", self.state_style(state).1),
            _ => ("ok", self.state_style(state).1),
        };
        let ago = ended_at.and_then(|ts| age(ts, self.now));
        if self.columns.document.is_none() {
            row.push(word, style);
            if let Some(ago) = ago {
                row.push(&format!(" · {ago} ago"), muted);
            }
            return;
        }
        row.push("ended ", muted);
        if let Some(ts) = ended_at {
            let clock = self.clock(ts);
            row.push(&clock, if current { self.styles.text } else { muted });
        }
        if let Some(ago) = ago {
            row.push(&format!(" · {ago} ago"), muted);
        }
        row.push(" · ", muted);
        row.push(word, style);
        if let (Size::Wide, Some(place)) = (self.size, place) {
            row.push(&format!(" in {place}"), self.styles.text);
        }
    }

    fn earlier_head(&self, run: &EarlierRun, selected: bool) -> Line<'static> {
        let styles = &self.styles;
        let muted = styles.muted;
        let state = match run.outcome {
            Outcome::Ok => RunState::Ended,
            _ => RunState::Failed,
        };
        let mut row = self.head_start(self.state_style(state), selected);
        let name = cut(&run.name, self.columns.name);
        match name.split_once(" · ") {
            Some((document, generated)) => {
                row.push(document, styles.text);
                row.push(&format!(" · {generated}"), muted);
            }
            None => row.push(&name, styles.text),
        }
        if let Some((start, width)) = self.columns.document {
            row.at(start, &cut(&run.document, width), muted);
        }
        row.right(
            self.columns.time,
            &format::format_duration(run.wall_s),
            muted,
        );
        if let Some(end) = self.columns.tokens {
            row.right(end, &format::format_tokens(run.tokens), muted);
        }
        let cost = run
            .cost_usd
            .map_or_else(|| "—".to_string(), |usd| format::format_cost(usd, false));
        row.right(self.columns.cost, &cost, muted);
        if let Some(end) = self.columns.effects {
            row.right(end, &run.effects.to_string(), muted);
        }
        row.at(self.columns.ends, "", muted);
        self.push_end(&mut row, Some(&run.ended_at), state, None, false);
        if !run.openable {
            row.push(" · files gone", styles.dim);
        }
        self.head_line(row, selected)
    }

    /// A row of a run's own, cut to the pane.
    fn below(&self, spans: Spans) -> Line<'static> {
        let mut row: Spans = vec![(" ".repeat(INDENT), self.styles.border)];
        row.extend(spans);
        window(row, 0, self.width.saturating_sub(1))
    }

    fn room(&self) -> usize {
        self.width.saturating_sub(INDENT + 1)
    }

    /// `✓✓✓✓●·····`
    fn track_glyphs(&self, track: &Track) -> Spans {
        let styles = &self.styles;
        let mut out = Spans::new();
        for phase in &track.phases {
            let glyph = tape_glyph(RowKind::Unknown, phase.status);
            let style = match edge_style(phase.status) {
                EdgeStyle::Live => styles.live(phase.status),
                EdgeStyle::Ahead => styles.dim,
                EdgeStyle::Past => tape_glyph_style(RowKind::Unknown, phase.status, self.theme())
                    .remove_modifier(Modifier::BOLD),
            };
            out.push((glyph.to_string(), style));
        }
        out
    }

    /// `✓✓✓✓●····· 5/10 check 3.7s of ~24s`
    fn place_spans(&self, track: &Track, run: &RunBlock) -> Spans {
        let styles = &self.styles;
        let mut out = self.track_glyphs(track);
        let place = place(track, &run.header.history_phases);
        out.push((format!(" {}/{} ", place.at, place.of), bold(styles.text)));
        if let Some((name, time, status)) = place.phase {
            let style = match run.state {
                RunState::Failed => bold(self.state_style(run.state).1),
                _ => styles.live(status),
            };
            out.push((name, style));
            out.push((format!(" {time}"), styles.text));
        }
        out
    }

    /// The track as one row: where the run is, then what is ahead, the
    /// last ones as `2 more` when they don't fit.
    fn track_row(&self, run: &RunBlock) -> Line<'static> {
        let styles = &self.styles;
        let ahead = ahead(&run.track, &run.header.history_phases);
        let row = |shown: usize| {
            let mut out = self.place_spans(&run.track, run);
            for (i, (name, usual)) in ahead.iter().take(shown).enumerate() {
                if i == 0 {
                    out.push(("   next ".to_string(), styles.muted));
                } else {
                    out.push((" · ".to_string(), styles.dim));
                }
                out.push((name.clone(), styles.muted));
                if !usual.is_empty() {
                    out.push((format!(" {usual}"), styles.text));
                }
            }
            match ahead.len() - shown {
                0 => {}
                more if shown == 0 => out.push((format!("   {more} more"), styles.muted)),
                more => out.push((format!(" · {more} more"), styles.muted)),
            }
            out
        };
        let fits = |spans: &Spans| spans_width(spans) <= self.room();
        let shown = (0..=ahead.len()).rev().map(row).find(fits);
        self.below(shown.unwrap_or_else(|| self.place_spans(&run.track, run)))
    }

    /// What a call is and what it is at: `agent · turn 4 · bash ls`.
    fn call_spans(&self, call: &OpenRow) -> Vec<Spans> {
        let Doing::Call(kind, parts) = &call.doing else {
            return vec![doing_spans(call, false, &self.styles, self.theme())];
        };
        std::iter::once(vec![(kind.to_string(), self.styles.accent)])
            .chain(
                parts
                    .iter()
                    .map(|part| vec![(part.clone(), self.styles.text)]),
            )
            .collect()
    }

    fn longest_spans(&self, call: &OpenRow) -> Spans {
        let time = call.time_s.map(format::format_duration).unwrap_or_default();
        vec![
            ("longest ".to_string(), self.styles.muted),
            (format!("{} {time}", call.name), self.styles.text),
        ]
    }

    fn joined(&self, parts: Vec<Spans>) -> Spans {
        let mut out = Spans::new();
        for (i, part) in parts.into_iter().enumerate() {
            if i > 0 {
                out.push((" · ".to_string(), self.styles.dim));
            }
            out.extend(part);
        }
        out
    }

    /// `head`, then how many calls are running and the longest one, its
    /// own parts dropped from the last until the row fits `room`.
    fn running_spans(
        &self,
        head: Option<Spans>,
        count: usize,
        call: Option<&OpenRow>,
        room: usize,
    ) -> Spans {
        let mut fixed: Vec<Spans> = head.into_iter().collect();
        if count > 0 {
            fixed.push(vec![(format!("{count} running"), self.styles.text)]);
        }
        let Some(call) = call else {
            return self.joined(fixed);
        };
        fixed.push(self.longest_spans(call));
        let parts: &[String] = match &call.doing {
            Doing::Call(_, parts) => parts,
            _ => &[],
        };
        let row = |kept: usize| {
            let mut row = fixed.clone();
            if kept > 0 {
                row.push(vec![(parts[..kept].join(" · "), self.styles.text)]);
            }
            self.joined(row)
        };
        (0..=parts.len())
            .rev()
            .map(row)
            .find(|row| spans_width(row) <= room)
            .unwrap_or_else(|| row(0))
    }

    fn lane_line(&self, lane: &LaneRow, last: bool, name_end: usize) -> Line<'static> {
        let styles = &self.styles;
        let mut row: Spans = vec![
            (if last { "╚═ " } else { "╠═ " }.to_string(), styles.border),
            ("● ".to_string(), styles.accent),
        ];
        let name_room = name_end.saturating_sub(5);
        let name = pad_display_width(&cut(&lane.name, name_room), name_room);
        row.push((name, styles.accent));
        let time = lane.row.time_s.map(format::format_duration);
        row.push((format!("{:>8}  ", time.unwrap_or_default()), styles.text));
        let room = self.room().saturating_sub(spans_width(&row));
        if matches!(lane.row.doing, Doing::Call(..)) {
            row.extend(self.joined(self.call_spans(lane.row)));
            return self.below(row);
        }
        let passes = lane.passes.map(|(name, count)| {
            vec![
                (format!("● {name}"), styles.accent),
                (format!(" {count}"), styles.text),
            ]
        });
        row.extend(self.running_spans(passes, lane.running.len(), lane.longest(), room));
        self.below(row)
    }

    /// Every lane in one row, below 100 columns.
    fn lanes_in_one(&self, lanes: &[LaneRow]) -> Option<Line<'static>> {
        let calls: Vec<&OpenRow> = lanes.iter().flat_map(|l| l.running.clone()).collect();
        let row = match calls.as_slice() {
            [] => return None,
            [call] => {
                let time = call.time_s.map(format::format_duration).unwrap_or_default();
                let mut row: Spans = vec![
                    (call.name.clone(), self.styles.accent),
                    (format!(" {time}  "), self.styles.text),
                ];
                row.extend(self.joined(self.call_spans(call)));
                row
            }
            _ => self.running_spans(None, calls.len(), longest(&calls), self.room()),
        };
        Some(self.below(row))
    }

    /// The rows under a running run. `opened` is how many rows its
    /// lanes and calls may take when it is the only one going.
    fn running_rows(&self, run: &RunBlock, opened: Option<usize>) -> Vec<Line<'static>> {
        if run.is_only_asking {
            return self.question_rows(run, None);
        }
        let mut out = Vec::new();
        if self.size != Size::Wide && run.state != RunState::Running && run.asks() {
            let place = place(&run.track, &run.header.history_phases);
            let mut lead = self.track_glyphs(&run.track);
            let at = format!(" {}/{} ", place.at, place.of);
            lead.push((at, bold(self.styles.text)));
            return self.question_rows(run, Some(lead));
        }
        if self.size == Size::Wide {
            let rows = opened.unwrap_or(0);
            let name_end = 44;
            let track = run_lines(
                &run.track,
                self.room(),
                rows,
                name_end,
                &self.styles,
                self.theme(),
            );
            out.extend(track.into_iter().map(|line| {
                let mut spans = vec![Span::styled(" ".repeat(INDENT), self.styles.border)];
                spans.extend(line.spans);
                Line::from(spans)
            }));
            if opened.is_some() {
                out.extend(self.question_rows(run, None));
                return out;
            }
        } else {
            out.push(self.track_row(run));
        }
        let lanes = lane_rows(&run.track);
        match self.size {
            Size::Wide | Size::Medium => {
                let name_end = if self.size == Size::Wide { 44 } else { 29 };
                let last = lanes.len().saturating_sub(1);
                let rows = lanes.iter().enumerate();
                out.extend(rows.map(|(i, lane)| self.lane_line(lane, i == last, name_end)));
            }
            _ => out.extend(self.lanes_in_one(&lanes)),
        }
        out.extend(self.question_rows(run, None));
        out
    }

    fn failure_spans(&self, step: &FailedStep) -> Spans {
        let color = if step.handled {
            self.theme().warning
        } else {
            self.theme().status_failed
        };
        let text = match (&step.error, step.handled) {
            (Some(error), false) => failure_text(&step.name, error),
            (None, false) => step.place.clone(),
            (_, true) => format!("{} failed, handled", step.place),
        };
        vec![
            ("  ✗ ".to_string(), Style::default().fg(color)),
            (text, self.styles.text),
        ]
    }

    /// A finished run's one row: a failure that ended it comes before
    /// those that were handled.
    fn finished_row(&self, run: &RunBlock) -> Line<'static> {
        let mut row = self.place_spans(&run.track, run);
        let mut failed: Vec<&FailedStep> = run.failed.iter().collect();
        failed.sort_by_key(|step| step.handled);
        if let Some(first) = failed.first() {
            row.extend(self.failure_spans(first));
            if failed.len() > 1 {
                row.push((format!(" · {} more", failed.len() - 1), self.styles.muted));
            }
        }
        if let (Size::Wide, Some(said)) = (self.size, &run.said) {
            row.push(("  said ".to_string(), self.styles.muted));
            row.push((said.clone(), self.styles.text));
        }
        self.below(row)
    }

    pub(crate) fn group_rule(&self, name: &str, says: &str) -> Line<'static> {
        let used = 4 + display_width(name) + 2 + display_width(says) + 1;
        let rest = self.width.saturating_sub(used + 2);
        Line::from(vec![
            Span::styled(" ╶─ ", self.styles.border),
            Span::styled(format!("{name}  "), bold(self.styles.text)),
            Span::styled(format!("{says} "), self.styles.muted),
            Span::styled(format!("{}╴", "─".repeat(rest)), self.styles.border),
        ])
    }
}

/// Why no question of another program can be shown, in the place of the questions.
fn trouble_lines(screen: &RunsScreen, width: usize, ctx: &DrawCtx) -> Vec<Line<'static>> {
    let Some(trouble) = &screen.trouble else {
        return Vec::new();
    };
    let style = Style::default().fg(ctx.theme.warning);
    let lines = crate::tui::wrap_each_line(trouble, width.saturating_sub(4));
    let lines = lines
        .into_iter()
        .map(|line| Line::styled(format!("   {line}"), style));
    lines.chain([Line::default()]).collect()
}

/// The list's rows, and the first and last of the selected run's.
fn list_rows(
    view: &View,
    screen: &RunsScreen,
    cursor: usize,
    height: usize,
) -> (Vec<Line<'static>>, usize, usize) {
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut chosen = (0, 0);
    let wide = view.size == Size::Wide;
    let finished_rows = screen.finished.len() * 2;
    let earlier_shown = wide || screen.running.is_empty() && screen.finished.is_empty();
    let blank = Line::default;
    out.extend(trouble_lines(screen, view.width, view.ctx));
    for (i, run) in screen.running.iter().enumerate() {
        if i > 0 {
            out.push(blank());
        }
        let first = out.len();
        out.push(view.run_head(run, i == cursor));
        let opened = (wide && screen.running.len() == 1).then(|| {
            let groups = [screen.finished.len() * 2, screen.earlier.len()];
            let below: usize = groups.iter().filter(|n| **n > 0).map(|n| n + 2).sum();
            let track_rows = view.running_rows(run, Some(0)).len();
            height
                .saturating_sub(below + 1 + track_rows)
                .max(OPENED_MIN)
        });
        out.extend(view.running_rows(run, opened));
        if i == cursor {
            chosen = (first, out.len());
        }
    }
    let running = screen.running.len();
    if finished_rows > 0 && wide {
        if running > 0 {
            out.push(blank());
        }
        out.push(view.group_rule("finished", "these stay until dismissed"));
    }
    for (i, run) in screen.finished.iter().enumerate() {
        if !wide && !out.is_empty() {
            out.push(blank());
        }
        let first = out.len();
        let selected = running + i == cursor;
        out.push(view.run_head(run, selected));
        out.push(view.finished_row(run));
        if selected {
            chosen = (first, out.len());
        }
    }
    if earlier_shown && !screen.earlier.is_empty() {
        if !out.is_empty() {
            out.push(blank());
        }
        out.push(view.group_rule("earlier", "from the history, open read-only"));
        let before = running + screen.finished.len();
        for (i, run) in screen.earlier.iter().enumerate() {
            let selected = before + i == cursor;
            if selected {
                chosen = (out.len(), out.len() + 1);
            }
            out.push(view.earlier_head(run, selected));
        }
    }
    (out, chosen.0, chosen.1)
}

/// How many runs `↑↓` can reach at this width: the earlier ones have no
/// rows where they fold. They are never on the clock.
pub fn selectable(screen: &RunsScreen, width: u16) -> usize {
    let current = screen.running.len() + screen.finished.len();
    if size(width as usize) == Size::Wide || current == 0 {
        current + screen.earlier.len()
    } else {
        current
    }
}

/// Every run osi knows of (`tui-design.md` §2.5), the whole screen.
pub fn draw_runs(
    frame: &mut Frame,
    screen: &RunsScreen,
    state: &RunsState,
    scan_enabled: bool,
    now: &str,
    ctx: &DrawCtx,
) {
    let area = frame.area();
    if let Some(bg) = ctx.theme.background {
        let background = Style::default().bg(bg).fg(ctx.theme.text);
        frame.render_widget(Block::default().style(background), area);
    }
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        draw_too_small(frame, area, ctx);
        return;
    }
    let row = |y: u16| Rect {
        y: area.y + y,
        height: 1,
        ..area
    };
    draw_header_band(frame, row(0), screen, now, ctx);
    let pane = Rect {
        height: area.height - 3,
        ..row(1)
    };
    let border = ctx.theme.border_focused;
    let block = Block::default()
        .borders(Borders::ALL)
        .border_set(ratatui::symbols::border::ROUNDED)
        .title(tape_block_title("Runs", border, ctx))
        .border_style(Style::default().fg(border));
    let inner = block.inner(pane);
    frame.render_widget(block, pane);
    if screen.keys().is_empty() {
        let mut lines = trouble_lines(screen, inner.width as usize, ctx);
        lines.extend(no_runs_lines(scan_enabled, ctx));
        frame.render_widget(Paragraph::new(lines), inner);
    } else {
        draw_runs_list(frame, inner, screen, state, now, ctx);
    }
    let status = row(area.height - 2);
    let says = |text: &str| Line::styled(format!(" {text}"), Style::default().fg(ctx.theme.text));
    if let Some(note) = &state.note {
        let note = note.line((area.width as usize).saturating_sub(1));
        frame.render_widget(Paragraph::new(says(&note)), status);
    } else if let Some(run) = asking_run(screen, state.cursor) {
        let spans = crate::tui::question_spans(&run.header, Some(&run.name), area.width, ctx);
        let line = Line::from(spans.unwrap_or_default());
        frame.render_widget(Paragraph::new(line), status);
    } else if screen.newest_finished().is_some() {
        draw_runs_status_line(frame, status, screen, now, ctx);
    } else if screen.running.is_empty() {
        let text = "nothing running · looking again every 2s";
        frame.render_widget(Paragraph::new(says(text)), status);
    }
    let current = screen.running.get(state.cursor);
    let answer = current.and_then(|run| crate::tui::answer_key(&run.header));
    let answer = answer.into_iter();
    let is_paused = current.is_some_and(|run| run.state == RunState::Paused);
    let dismiss = match is_paused {
        true => "Forget",
        false => "Dismiss",
    };
    let keys: &[(&str, &str)] = match state.clock {
        true => &[
            ("←→", "Scroll"),
            ("+/-", "Zoom"),
            ("↑↓", "Select"),
            ("enter", "Open"),
            ("t", "Blocks"),
        ],
        false => &[("↑↓", "Select"), ("enter", "Open"), ("t", "Timeline")],
    };
    let others = [("x", dismiss), ("?", "Help"), ("q", "Quit")];
    let keys = answer.chain(keys.iter().copied()).chain(others);
    draw_key_bar(frame, row(area.height - 1), &keys.collect::<Vec<_>>(), ctx);
    if state.help_open {
        draw_runs_help(frame, state.clock, ctx);
    }
    let mut runs = screen.running.iter();
    if let Some(run) = runs.find(|run| Some(&run.key) == state.forgets.as_ref()) {
        draw_forget(frame, run, ctx);
    }
}

/// `x` on a paused run.
fn draw_forget(frame: &mut Frame, run: &RunBlock, ctx: &DrawCtx) {
    let (area, theme) = (frame.area(), ctx.theme);
    let text = Style::default().fg(theme.text);
    let key = bold(Style::default().fg(theme.keyhint_key));
    let lines = vec![
        Line::styled(
            "Its questions, their answers and what it has done go.",
            text,
        ),
        Line::styled(
            "What it would have tidied up at its end isn't done then.",
            text,
        ),
        Line::default(),
        Line::from(vec![
            Span::styled("y", key),
            Span::styled(" Forget It   ", text),
            Span::styled("any other key", key),
            Span::styled(" Keep It", text),
        ]),
    ];
    let (width, height) = (62.min(area.width), 6);
    let popup = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    };
    let name = cut(&run.name, width as usize - 14);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_set(ratatui::symbols::border::ROUNDED)
        .border_style(Style::default().fg(theme.border_focused))
        .title(Span::styled(format!(" Forget {name}? "), bold(text)))
        .style(Style::default().bg(theme.bg_surface));
    frame.render_widget(Clear, popup);
    frame.render_widget(Paragraph::new(lines).block(block), popup);
}

/// The run whose question the status line names: the selected one, or the first that asks.
fn asking_run(screen: &RunsScreen, cursor: usize) -> Option<&RunBlock> {
    let selected = screen.running.get(cursor).filter(|run| run.asks());
    selected.or_else(|| screen.asking().next())
}

fn status_style(kind: StatusKind, theme: &Theme) -> Style {
    let fg = |color| Style::default().fg(color);
    match kind {
        StatusKind::Running => bold(fg(theme.accent_primary)),
        StatusKind::Asks => crate::tui::asks_style(theme),
        StatusKind::Failed => fg(theme.status_failed),
        _ => fg(theme.status_done),
    }
}

/// `osi  Runs · ● 3 Running · ✓ 1 Ended · ✗ 1 Failed`, the counts alone
/// where their words don't fit.
fn draw_header_band(frame: &mut Frame, area: Rect, screen: &RunsScreen, now: &str, ctx: &DrawCtx) {
    let theme = ctx.theme;
    let fg = |color| Style::default().fg(color);
    let left = |words: bool| -> Spans {
        let mut out: Spans = vec![
            (" osi  ".to_string(), bold(fg(theme.accent_primary))),
            ("Runs".to_string(), fg(theme.text)),
        ];
        let mut item = |text: String, style: Style| {
            out.push((" · ".to_string(), fg(theme.dim)));
            out.push((text, style));
        };
        if screen.running.is_empty() {
            item("◌ Nothing Running".to_string(), bold(fg(theme.fg_muted)));
        }
        for (glyph, count, word, kind) in header_counts(screen) {
            if count > 0 {
                let word = if words {
                    format!(" {word}")
                } else {
                    String::new()
                };
                item(format!("{glyph} {count}{word}"), status_style(kind, theme));
            }
        }
        out
    };
    let chip = fg(theme.on_accent).bg(theme.accent_secondary);
    let clock = format::format_clock_time(now, ctx.zone).unwrap_or_default();
    let mut right: Spans = vec![
        ("  RUNS  ".to_string(), chip),
        (format!("  {clock} "), fg(theme.statusbar_fg)),
    ];
    let spare =
        (area.width as usize).saturating_sub(spans_width(&right) + spans_width(&left(false)) + 1);
    right.insert(
        0,
        (crate::tui::theme_banner_text(ctx, spare), fg(theme.dim)),
    );
    let room = (area.width as usize).saturating_sub(spans_width(&right));
    let mut spans = left(true);
    if spans_width(&spans) >= room {
        spans = left(false);
    }
    let gap = room.saturating_sub(spans_width(&spans));
    spans.push((" ".repeat(gap), Style::default()));
    spans.extend(right);
    let line: Vec<Span> = spans
        .into_iter()
        .map(|(text, style)| Span::styled(text, style))
        .collect();
    let base = fg(theme.statusbar_fg).bg(theme.statusbar_bg);
    frame.render_widget(Paragraph::new(Line::from(line)).style(base), area);
}

/// No run at all: where osi looked, and the ways to start one.
fn no_runs_lines(scan_enabled: bool, ctx: &DrawCtx) -> Vec<Line<'static>> {
    let text = Style::default().fg(ctx.theme.text);
    let muted = Style::default().fg(ctx.theme.fg_muted);
    let looked = if scan_enabled {
        "registry · process scan · live state in cwd · history"
    } else {
        "registry · history"
    };
    let mut lines = vec![
        Line::from(vec![
            Span::styled(" Looked ", muted),
            Span::styled(looked, text),
        ]),
        Line::from(vec![
            Span::styled(" Found  ", muted),
            Span::styled("0 runs", text),
        ]),
        Line::default(),
        Line::styled(" Start One", bold(text)),
    ];
    for (command, does) in [
        ("osi demo.yml config.json", "run a document and attach"),
        ("osi watch ./run", "attach to a run directory"),
        ("osi --engine electricity …", "run on the Rust engine"),
    ] {
        lines.push(Line::styled(format!(" {command:<29}{does}"), muted));
    }
    lines
}

/// Runs' `?`. Its Key has the symbols of what is on the screen, the
/// blocks or the clock: both don't fit.
fn draw_runs_help(frame: &mut Frame, clock: bool, ctx: &DrawCtx) {
    let area = frame.area();
    let popup = Rect {
        x: area.x + 2,
        y: area.y + 5,
        width: HELP_OVERLAY_WIDTH.min(area.width.saturating_sub(2)),
        height: HELP_OVERLAY_HEIGHT.min(area.height.saturating_sub(5)),
    };
    let theme = ctx.theme;
    let surface = Style::default().bg(theme.bg_surface);
    let border = theme.border_focused;
    let block = Block::default()
        .borders(Borders::ALL)
        .border_set(ratatui::symbols::border::ROUNDED)
        .title(tape_block_title("Help · Runs", border, ctx))
        .border_style(surface.fg(border))
        .style(surface);
    let inner = block.inner(popup);
    frame.render_widget(Clear, popup);
    frame.render_widget(block, popup);
    fill_border_rows(frame, inner, border);
    let content = Rect {
        x: inner.x + 1,
        width: inner.width.saturating_sub(1),
        ..inner
    };
    let width = content.width;
    let muted = Style::default().fg(theme.fg_muted);
    let mut rows: Vec<Vec<Line>> = [
        ("↑ ↓", "select a run", "enter", "open its Flow"),
        ("j k", "same as ↑ ↓", "esc", "from a run: back here"),
        ("g G", "first / last run, Home End", "?", "this help"),
        ("x", "dismiss, or forget", "X", "dismiss all finished"),
        ("t", "one clock / blocks", "T", "colour theme"),
        ("← →", "on the clock: scroll", "+ -", "on the clock: zoom"),
        ("q", "quit; the runs go on", "a", "answer what a run asks"),
    ]
    .iter()
    .map(|(k1, d1, k2, d2)| tape_help_row(k1, d1, k2, d2, ctx, width))
    .collect();
    rows.push(vec![Line::default()]);
    rows.push(vec![Line::styled("Key", muted)]);
    let key = if clock {
        clock_help_key_rows(theme, width)
    } else {
        blocks_help_key_rows(theme, width)
    };
    rows.extend(key);
    let lines = rows.concat();
    frame.render_widget(Paragraph::new(lines).style(surface), content);
}

fn blocks_help_key_rows(theme: &Theme, width: u16) -> Vec<Vec<Line<'static>>> {
    let text = Style::default().fg(theme.text);
    let muted = Style::default().fg(theme.fg_muted);
    let dim = Style::default().fg(theme.dim);
    let running = status_style(StatusKind::Running, theme);
    let done = status_style(StatusKind::Done, theme);
    let failed = status_style(StatusKind::Failed, theme);
    [
        ("●", running, "running", "✓", done, "ended, or a phase done"),
        ("✗", failed, "failed", "·", dim, "a phase ahead"),
        (
            "╠═ ╚═",
            text,
            "side by side, a row each",
            "╶ ╴",
            muted,
            "a heading",
        ),
        (
            "↑ ↓",
            text,
            "sent · received",
            "USUAL",
            muted,
            "against earlier runs",
        ),
        ("≈ ~", text, "an estimate", "≥", text, "at least"),
        (
            "❯",
            running,
            "the selected run",
            "›",
            muted,
            "path separator",
        ),
        (
            "⋯",
            muted,
            "a name cut short",
            "?",
            status_style(StatusKind::Asks, theme),
            "waits for your answer",
        ),
    ]
    .into_iter()
    .map(|(symbol, style, means, symbol2, style2, means2)| {
        help_row(
            help_cell(symbol, style),
            help_cell(means, text),
            help_cell(symbol2, style2),
            help_cell(means2, text),
            width,
        )
    })
    .collect()
}

/// The symbols of the runs on one clock, each in the style it is drawn
/// in.
fn clock_help_key_rows(theme: &Theme, width: u16) -> Vec<Vec<Line<'static>>> {
    let styles = Styles::new(theme, theme.border_focused);
    let (text, muted, dim, accent) = (styles.text, styles.muted, styles.dim, styles.accent);
    let state = |symbol: &str, kind| (symbol.to_string(), status_style(kind, theme));
    let space = || (" ".to_string(), text);
    let states = vec![
        state("●", StatusKind::Running),
        space(),
        state("✓", StatusKind::Done),
        space(),
        state("✗", StatusKind::Failed),
    ];
    let cell = help_cell;
    [
        (
            states,
            "running · ended · failed",
            cell("❯", accent),
            "the selected run",
        ),
        (
            cell("├──┤ │", muted),
            "a phase that has run",
            cell("├╌╌┤", dim),
            "ahead, at its usual time",
        ),
        (
            cell("┃", accent),
            "now",
            cell("? ····", styles.secondary),
            "waits for you · waited",
        ),
        (
            cell("▁▂▃▄▅▆▇█", accent),
            "new input per minute",
            Vec::new(),
            "",
        ),
        (
            cell("░", muted),
            "read again from cache",
            cell("┬", dim),
            "a tick of the time axis",
        ),
        (
            cell("↑ ↓", text),
            "sent · received",
            cell("≈ ~ ≥", text),
            "an estimate · at least",
        ),
        (
            cell("╶ ╴", muted),
            "a heading",
            cell("› ⋯", muted),
            "in a path · cut short",
        ),
    ]
    .into_iter()
    .map(|(symbol, means, symbol2, means2)| {
        help_row(
            symbol,
            cell(means, text),
            symbol2,
            cell(means2, text),
            width,
        )
    })
    .collect()
}

/// Runs' list and its Totals row, inside the pane's border.
pub fn draw_runs_list(
    frame: &mut Frame,
    area: Rect,
    screen: &RunsScreen,
    state: &RunsState,
    now: &str,
    ctx: &DrawCtx,
) {
    let width = area.width as usize;
    let size = size(width + 2);
    let blocks = || screen.running.iter().chain(&screen.finished);
    let earlier = !state.clock
        && selectable(screen, area.width + 2) > screen.running.len() + screen.finished.len();
    let earlier = || screen.earlier.iter().filter(|_| earlier);
    let names = blocks().map(|run| &run.name);
    let names = names.chain(earlier().map(|run| &run.name));
    let documents = blocks().map(|run| &run.document);
    let documents = documents.chain(earlier().map(|run| &run.document));
    let widest = |texts: &mut dyn Iterator<Item = &String>| -> usize {
        texts.map(|text| display_width(text)).max().unwrap_or(0)
    };
    let (mut names, mut documents) = (names, documents);
    let effects = blocks().map(effects_of);
    let effects: Vec<String> = effects
        .chain(earlier().map(|run| run.effects.to_string()))
        .collect();
    let view = View {
        size,
        width,
        columns: columns(
            size,
            widest(&mut names),
            widest(&mut documents),
            widest(&mut effects.iter()),
        ),
        styles: Styles::new(ctx.theme, ctx.theme.border_focused),
        now,
        ctx,
    };
    let has_totals = !screen.running.is_empty() || !screen.finished.is_empty();
    let totals = if has_totals { 2 } else { 0 };
    if state.clock && has_totals {
        let runs: Vec<&RunBlock> = blocks().collect();
        let lanes = Rect {
            height: area.height.saturating_sub(2),
            ..area
        };
        let buffer = frame.buffer_mut();
        runs_clock::draw(buffer, lanes, &view, &runs, state.cursor, &state.window);
        draw_totals(frame, area, &view, screen);
        return;
    }
    let mut lines: Vec<Line<'static>> = view.heads().into_iter().collect();
    let height = (area.height as usize).saturating_sub(lines.len() + totals);
    let (rows, first, last) = list_rows(&view, screen, state.cursor, height);
    // The selected run's rows are always in the pane, its head first.
    let from = last.saturating_sub(height).min(first);
    let from = if last <= height { 0 } else { from };
    lines.extend(rows.into_iter().skip(from).take(height));
    frame.render_widget(Paragraph::new(lines), area);
    if has_totals {
        draw_totals(frame, area, &view, screen);
    }
}

/// The pane's last two rows.
fn draw_totals(frame: &mut Frame, area: Rect, view: &View, screen: &RunsScreen) {
    if area.height <= 2 {
        return;
    }
    let rule = Line::styled(
        format!(" {}", "─".repeat(view.width.saturating_sub(2))),
        Style::default().fg(view.ctx.theme.border),
    );
    let row = Rect {
        y: area.y + area.height - 2,
        height: 2,
        ..area
    };
    let totals = window(totals_spans(view, screen), 0, view.width.saturating_sub(1));
    frame.render_widget(Paragraph::new(vec![rule, totals]), row);
}

/// The Totals row for the running and the finished runs together.
fn totals_spans(view: &View, screen: &RunsScreen) -> Spans {
    let styles = &view.styles;
    let blocks = || screen.running.iter().chain(&screen.finished);
    let (mut sent, mut received, mut live) = (0, 0, false);
    for run in blocks() {
        let (s, r, l) = crate::tui::totals_row_tokens(&run.header);
        sent += s;
        received += r;
        live |= l;
    }
    let total = format::format_tokens(sent + received);
    let compact = view.columns.document.is_none();
    let mut out: Spans = vec![(" Totals ".to_string(), bold(styles.text))];
    if !compact {
        let arrows = format!(
            "{}↑{} ↓{} · ",
            if live { "≈" } else { "" },
            format::format_tokens_arrow(sent),
            format::format_tokens_arrow(received)
        );
        out.push((arrows, if live { styles.dim } else { styles.text }));
    }
    out.push((total, bold(styles.text)));
    if !compact {
        let runs = blocks().count();
        let word = if runs == 1 { "run" } else { "runs" };
        out.push((format!("  across {runs} {word}"), styles.muted));
    }
    let etas = screen.running.iter();
    let mut etas: Vec<&str> = etas
        .filter_map(|run| run.header.history_eta_ts.as_deref())
        .collect();
    etas.sort_by_key(|ts| parse_instant(ts));
    let mut end = |word: &str, ts: &str| {
        out.push((format!("  {word} "), styles.muted));
        out.push((view.clock(ts), styles.text));
    };
    // The last end is known only when every running run has one.
    let all_known = etas.len() == screen.running.len();
    match etas.as_slice() {
        [] => {}
        [only] if all_known => end("ends", only),
        [first, .., last] if all_known => {
            end("first ends", first);
            end("last ends", last);
        }
        [first, ..] => end("first ends", first),
    }
    let waited = blocks().map(|run| match run.header.waits.open.first() {
        Some(oldest) if run.is_only_asking => oldest.waited_s,
        _ => run.header.waits.paused_s,
    });
    let waited: f64 = waited.sum();
    if waited >= 1.0 && !compact {
        out.push(("  waited ".to_string(), styles.muted));
        out.push((format::format_duration(waited), styles.text));
    }
    let costs: Vec<_> = blocks().filter_map(|run| run.header.cost).collect();
    out.push(("  Cost ".to_string(), styles.muted));
    if costs.is_empty() {
        out.push(("—".to_string(), styles.dim));
    } else {
        let usd = costs.iter().map(|cost| cost.usd).sum();
        let is_lower_bound =
            costs.iter().any(|cost| cost.is_lower_bound) || costs.len() < blocks().count();
        out.push((format::format_cost(usd, is_lower_bound), styles.text));
    }
    out
}

/// `Order status · build › repo-a › edit finished · ↑28.5k ↓238 · 0.4s
/// ago`: the tokens go first when it doesn't fit, then the middle of the
/// step's place.
fn draw_runs_status_line(
    frame: &mut Frame,
    area: Rect,
    screen: &RunsScreen,
    now: &str,
    ctx: &DrawCtx,
) {
    let Some((run, last)) = screen.newest_finished() else {
        return;
    };
    let line = FinishedStepLine {
        last: Some(&last),
        run: Some(&run),
        tokens: true,
        dialog_open: false,
    };
    draw_finished_step_line(frame, area, &line, now, ctx);
}

/// The header band's counts of the running and the undismissed runs.
fn header_counts(screen: &RunsScreen) -> [(char, usize, &'static str, StatusKind); 4] {
    let count = |state| screen.count(state);
    let asking = screen.asking().count();
    let waits = match asking {
        1 => "Waits for You",
        _ => "Wait for You",
    };
    [
        ('?', asking, waits, StatusKind::Asks),
        (
            '●',
            count(RunState::Running),
            "Running",
            StatusKind::Running,
        ),
        ('✓', count(RunState::Ended), "Ended", StatusKind::Done),
        ('✗', count(RunState::Failed), "Failed", StatusKind::Failed),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The right ends of the figures, from DOCUMENT's own start.
    fn from_document(columns: &Columns) -> Vec<usize> {
        let (start, _) = columns.document.unwrap();
        [
            Some(columns.time),
            columns.tokens,
            columns.usual,
            Some(columns.cost),
            columns.effects,
            Some(columns.ends),
        ]
        .into_iter()
        .map(|end| end.unwrap() - start)
        .collect()
    }

    #[test]
    fn a_long_theme_name_never_takes_the_clocks_place() {
        let theme = Theme::for_name(crate::theme::ThemeName::Terminal);
        let zone = chrono::FixedOffset::east_opt(0).unwrap();
        let screen = RunsScreen::default();
        for name in ["catppuccin-mocha".to_string(), "墨".repeat(40)] {
            let ctx = DrawCtx {
                theme: &theme,
                theme_banner: Some(&name),
                zone: &zone,
                no_animation: true,
            };
            for width in [50, 60, 80, 120] {
                let backend = ratatui::backend::TestBackend::new(width, 1);
                let mut terminal = ratatui::Terminal::new(backend).unwrap();
                terminal
                    .draw(|f| draw_header_band(f, f.area(), &screen, "2026-01-01T00:00:05Z", &ctx))
                    .unwrap();
                let text = terminal.backend().to_string();
                // After a row with wide characters `TestBackend` says so.
                let row = text.split('"').nth(1).unwrap().trim_end();
                assert!(row.contains("  RUNS  "), "{width}: {row:?}");
                assert!(row.ends_with("00:00:05"), "{width}: {row:?}");
                assert_eq!(row.contains("  theme: "), width >= 80, "{width}: {row:?}");
            }
        }
    }

    #[test]
    fn the_columns_stand_where_the_frames_have_them() {
        let wide = columns(size(187), "change · misty-spruce".chars().count(), 10, 5);
        assert_eq!(wide.document, Some((29, 20)));
        assert_eq!(from_document(&wide), [28, 38, 46, 55, 65, 69]);
        let medium = columns(size(120), "Delivery windows".len(), 10, 5);
        assert_eq!(medium.document, Some((24, 10)));
        assert_eq!(from_document(&medium), [18, 27, 34, 42, 51, 55]);
    }

    #[test]
    fn below_100_columns_document_usual_and_effects_go_and_below_80_tokens() {
        let narrow = columns(size(80), "Delivery windows".len(), 10, 5);
        assert!(narrow.document.is_none() && narrow.usual.is_none() && narrow.effects.is_none());
        assert_eq!(
            (narrow.time, narrow.tokens, narrow.cost, narrow.ends),
            (28, Some(37), 46, 49)
        );
        let narrowest = columns(size(79), "Delivery windows".len(), 10, 5);
        assert_eq!(
            (narrowest.tokens, narrowest.cost, narrowest.ends),
            (None, 37, 40)
        );
    }

    #[test]
    fn a_failure_names_its_step_once_and_leaves_the_command_out() {
        let shell = "/x/task failed (exit 1): coverage: repo-b is\nunder its floor";
        assert_eq!(
            failure_text("coverage", shell),
            "coverage: repo-b is under its floor"
        );
        assert_eq!(
            failure_text("lint", shell),
            "lint: coverage: repo-b is under its floor"
        );
        assert_eq!(
            failure_text("save", "/x/task failed (exit 1)"),
            "save: /x/task failed (exit 1)"
        );
    }

    #[test]
    fn an_age_is_the_difference_of_the_clock_times_as_shown() {
        let now = "2026-01-01T00:02:05.400Z";
        assert_eq!(age("2026-01-01T00:01:27Z", now).as_deref(), Some("38s"));
        assert_eq!(age("2026-01-01T00:00:00Z", now).as_deref(), Some("2m05s"));
        // 2m05.4s - 27.9s is 37.5s; the clocks read 02:05 and 01:27.
        let from = "2026-01-01T00:01:27.900Z";
        assert_eq!(age(from, now).as_deref(), Some("38s"));
    }
}
