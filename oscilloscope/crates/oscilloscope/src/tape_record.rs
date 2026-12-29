//! The Tape's list (`design/tui-design.md` §2.1, issue #956), drawn
//! from [`oscilloscope_core::record::Record`].

use crate::keys::App;
use crate::theme::Theme;
use crate::tui::{DrawCtx, tape_deviation_style, tape_head_rule_line, tape_rule_line};
use oscilloscope_core::format;
use oscilloscope_core::model::StatusKind;
use oscilloscope_core::names::{display_width, truncate_display_width_left_marked};
use oscilloscope_core::rail::{EdgeStyle, edge_style};
use oscilloscope_core::record::{
    self, AheadPhase, CallRow, Preview, Record, RecordAgent, RecordPhase, RecordStep, StepCost,
    StepKind,
};
use oscilloscope_core::screens::{TapeHead, TapeScreen};
use oscilloscope_core::track::{AgentCall, going_text};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use std::collections::HashSet;

/// Where the columns are, from the pane's left border's right side.
struct Columns {
    width: usize,
    /// `None` below 80 columns.
    started: Option<usize>,
    glyph: usize,
    /// Right edges.
    time: usize,
    tokens: usize,
    cost: usize,
    /// Where the result starts, from a terminal of 150 columns.
    result: Option<usize>,
}

impl Columns {
    fn new(width: usize, narrow: bool, with_result: bool) -> Self {
        let (cost, time_gap, result) = if with_result {
            let result = width.saturating_sub((width + 2) * 28 / 100 + 1);
            (result.saturating_sub(2), 11, Some(result))
        } else {
            (width.saturating_sub(1), 10, None)
        };
        let tokens = cost.saturating_sub(9);
        Columns {
            width,
            started: (!narrow).then_some(1),
            glyph: if narrow { 1 } else { 10 },
            time: tokens.saturating_sub(time_gap),
            tokens,
            cost,
            result,
        }
    }

    /// The end of a name that has a time after it.
    fn name_end(&self) -> usize {
        self.time.saturating_sub(7)
    }

    /// Where what a running call is doing starts: without a result
    /// column, in place of its tokens and cost.
    fn doing(&self) -> usize {
        self.result.unwrap_or(self.time + 3)
    }
}

/// One row's cells. The cell after a wide character's is empty.
struct Cells(Vec<(String, Style)>);

impl Cells {
    fn new(width: usize) -> Self {
        Cells(vec![(" ".to_string(), Style::default()); width])
    }

    /// Puts `text` at `x` and gives back where it ends.
    fn put(&mut self, x: usize, text: &str, style: Style) -> usize {
        let mut at = x;
        let mut last: Option<usize> = None;
        for ch in text.chars() {
            let ch = ch.to_string();
            let cells = display_width(&ch);
            if cells == 0 {
                // A combining mark is part of the character before it.
                if let Some((before, _)) = last.and_then(|last| self.0.get_mut(last)) {
                    before.push_str(&ch);
                }
                continue;
            }
            if let Some(taken) = self.0.get_mut(at..at + cells) {
                taken.fill((String::new(), style));
                taken[0].0 = ch;
                last = Some(at);
            }
            at += cells;
        }
        at
    }

    fn put_right(&mut self, end: usize, text: &str, style: Style) {
        self.put(end.saturating_sub(display_width(text)), text, style);
    }

    fn line(self, selected: Option<Color>) -> Line<'static> {
        let mut spans: Vec<(String, Style)> = Vec::new();
        for (cell, style) in self.0 {
            let style = selected.map_or(style, |bg| style.bg(bg));
            match spans.last_mut() {
                Some((text, last)) if *last == style => text.push_str(&cell),
                _ => spans.push((cell, style)),
            }
        }
        let spans = spans
            .into_iter()
            .map(|(text, style)| Span::styled(text, style));
        Line::from(spans.collect::<Vec<_>>())
    }
}

/// The figures among the step rows shown that are bold.
#[derive(Default)]
struct Most {
    time_s: f64,
    tokens: u64,
    usd: f64,
}

struct Rows<'a> {
    columns: Columns,
    usual_view: bool,
    /// The selection is the one the run's end made: the pane shows the run.
    at_run_end: bool,
    selected: Option<&'a str>,
    most: Most,
    ctx: &'a DrawCtx<'a>,
}

/// The panel title.
pub(crate) fn title(record: &Record, head: &TapeHead) -> String {
    let count = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    let ended = matches!(head, TapeHead::Ended { .. } | TapeHead::Failed { .. });
    let mut parts = vec!["Tape".to_string()];
    match record.running_phase.filter(|_| !ended) {
        Some(at) => parts.push(format!("Phase {at} of {}", record.phase_count)),
        None if record.phase_count > 0 => parts.push(count(record.phase_count, "Phase")),
        None => {}
    }
    if !ended && !record.now.is_empty() {
        let going = going_text(record.now.len(), record.asking());
        parts.push(going.replace("running", "Running").replace("ask", "Ask"));
    }
    if ended && record.handled_failures > 0 {
        parts.push(count(record.handled_failures, "Handled Failure"));
    }
    parts.join(" · ")
}

/// The list above the Totals row's rule: exactly `height` lines or
/// fewer. Leaves the paths of its rows in `app`, for `↑↓`.
pub(crate) fn lines(
    screen: &TapeScreen,
    header: &oscilloscope_core::render::Header,
    app: &mut App,
    (width, height): (usize, usize),
    (narrow, with_result): (bool, bool),
    ctx: &DrawCtx,
) -> Vec<Line<'static>> {
    let record = &screen.record;
    let selected = app.selected_path.clone();
    let mut rows = Rows {
        columns: Columns::new(width, narrow, with_result),
        usual_view: app.tape_tokens_view,
        at_run_end: selected.is_some() && app.tape_run_end_target == selected,
        selected: selected.as_deref(),
        most: Most::default(),
        ctx,
    };

    let list = height.saturating_sub(1);
    let half = list.saturating_sub(record.phases.len()) / 2;
    let now_heights: usize = record.now.iter().map(RecordStep::rows).sum();
    let most_now = if now_heights <= half {
        record.now.len()
    } else {
        (half * record.now.len() / now_heights.max(1)).max(2)
    };
    let now_shown = record::now_rows(&record.now, rows.selected, most_now);
    let agent = record.lone_agent.as_ref();
    let open_shown = agent.map_or([].as_slice(), |agent| {
        let open = agent.open_calls.as_slice();
        &open[open.len().saturating_sub(half.max(1))..]
    });
    let mut below = vec![rule(screen, record, header, width, ctx)];
    let mut now_paths = Vec::new();
    for &at in &now_shown {
        let step = &record.now[at];
        if agent.is_some() {
            // The agent's own row is in the record.
            if open_shown.is_empty() {
                below.push(rows.now_row(step, false));
            }
            below.extend(open_shown.iter().map(|call| rows.open_call_row(call)));
            continue;
        }
        now_paths.push(step.path.clone());
        below.push(rows.now_row(step, true));
        below.extend(step.preview.as_ref().map(|p| rows.preview(p, 2)));
    }
    let others = record.now.len() - now_shown.len();
    if others > 0 {
        let mut cells = Cells::new(width);
        let at = cells.put(rows.columns.glyph, "+ ", rows.faint());
        cells.put(at, &format!("{others} more running · 2 Flow"), rows.muted());
        below.push(cells.line(None));
    }
    below.extend(rows.ahead(record));

    let room = list.saturating_sub(below.len());
    let phase_rows = record.phases.iter().map(|phase| {
        let own = phase
            .own_call
            .as_ref()
            .filter(|c| !now_paths.contains(&c.path));
        own.map_or(1, RecordStep::rows)
    });
    let phase_rows = phase_rows.sum::<usize>();
    let own_row = agent.is_some_and(|agent| agent.after_steps.is_some());
    let free = room.saturating_sub(phase_rows + usize::from(own_row));
    let call_room = record::call_room(record, &app.tape_opened, rows.selected, free);
    let (earlier_calls, calls) = agent.map_or((None, [].as_slice()), |agent| {
        agent.latest_calls(call_room, open_shown.len())
    });
    let step_room = free.saturating_sub(calls.len() + usize::from(earlier_calls.is_some()));
    let shown = record::hand_out_rows(record, &app.tape_opened, rows.selected, step_room);
    let steps = |p: usize| {
        let steps = record.phases[p].steps.iter().enumerate();
        let of = &shown[p];
        steps.filter(move |(at, _)| of.contains(at))
    };
    let all_steps = || {
        let steps = (0..record.phases.len()).flat_map(steps);
        steps.map(|(_, step)| step)
    };
    rows.most = Most {
        time_s: all_steps().filter_map(|s| s.time_s).fold(0.0, f64::max),
        tokens: all_steps().filter_map(|s| s.tokens).max().unwrap_or(0),
        usd: all_steps().filter_map(|s| s.cost.usd).fold(0.0, f64::max),
    };
    let mut above: Vec<(Option<String>, Line<'static>)> = Vec::new();
    let mut listed: HashSet<&str> = HashSet::new();
    for (p, phase) in record.phases.iter().enumerate() {
        let runs_below = now_paths.contains(&phase.path);
        if !runs_below {
            listed.insert(&phase.path);
        }
        above.push((
            (!runs_below).then(|| phase.path.clone()),
            rows.phase_row(
                phase,
                &shown[p],
                agent.filter(|a| a.phase == p),
                !runs_below,
            ),
        ));
        let own = phase.own_call.as_ref().filter(|_| !runs_below);
        let own = own.and_then(|c| c.preview.as_ref());
        above.extend(own.map(|p| (None, rows.preview(p, 2))));
        let agent = agent.filter(|agent| agent.phase == p);
        let agent_rows = || {
            let own = agent.filter(|agent| agent.after_steps.is_some());
            let own = own.map(|a| (Some(a.step.path.clone()), rows.agent_row(&a.step)));
            let indent = if own.is_some() { 4 } else { 2 };
            let earlier = earlier_calls.as_deref();
            let earlier = earlier.map(|text| (None, rows.earlier_calls_row(text, indent)));
            let calls = calls.iter().map(|c| (None, rows.call_row(c, indent)));
            own.into_iter()
                .chain(earlier)
                .chain(calls.collect::<Vec<_>>())
        };
        let mut agent_at = agent.map(|agent| agent.after_steps.unwrap_or(0));
        for (at, step) in steps(p) {
            if agent_at.is_some_and(|agent_at| at >= agent_at) {
                agent_at = None;
                above.extend(agent_rows());
            }
            // A decision's report has the decision's path.
            let is_first = listed.insert(&step.path);
            above.push((
                is_first.then(|| step.path.clone()),
                rows.step_row(step, is_first),
            ));
            let preview = step.preview.as_ref();
            above.extend(preview.map(|p| (None, rows.preview(p, 4))));
        }
        if agent_at.is_some() {
            above.extend(agent_rows());
        }
    }

    app.tape_phases = (screen.record.phases.iter())
        .filter(|p| !p.steps.is_empty())
        .map(|p| p.path.clone())
        .collect();
    app.tape_row_paths = std::iter::once("prime".to_string())
        .chain(above.iter().filter_map(|(path, _)| path.clone()))
        .chain(now_paths)
        .collect();
    // It stays at its end while osi follows, and else keeps the
    // selected row on screen.
    let end = above.len().saturating_sub(room);
    let at = |path: &str| above.iter().position(|(p, _)| p.as_deref() == Some(path));
    let start = match rows.selected {
        _ if app.follow => end,
        Some("prime") => 0,
        Some(path) => at(path).map_or(end, |row| {
            let from = (app.tape_list_start)
                .and_then(|at| usize::try_from(at).ok())
                .unwrap_or(end)
                .min(end);
            from.clamp((row + 1).saturating_sub(room), row)
        }),
        None => end,
    };
    app.tape_list_start = isize::try_from(start).ok();
    let head = rows.heads();
    let above = above
        .into_iter()
        .skip(start)
        .take(room)
        .map(|(_, line)| line);
    std::iter::once(head)
        .chain(above)
        .chain(below)
        .take(height)
        .collect()
}

fn rule(
    screen: &TapeScreen,
    record: &Record,
    header: &oscilloscope_core::render::Header,
    width: usize,
    ctx: &DrawCtx,
) -> Line<'static> {
    let Some(clock) = &screen.clock else {
        return tape_head_rule_line(screen, header, width, ctx);
    };
    let elapsed_s = clock.elapsed_s;
    let clock = format::format_clock_time(&clock.ts, ctx.zone);
    let mut parts = vec![
        format!("Now {}", clock.unwrap_or_default()),
        format::format_duration(elapsed_s),
    ];
    let running = record.live_phases();
    if !running.is_empty() {
        parts.push(running.join(", "));
    }
    parts.push(going_text(record.now.len(), record.asking()));
    let accent = ctx.theme.accent_primary;
    tape_rule_line(&parts.join(" · "), accent, accent, true, width)
}

impl Rows<'_> {
    fn theme(&self) -> &Theme {
        self.ctx.theme
    }

    fn muted(&self) -> Style {
        Style::default().fg(self.theme().fg_muted)
    }

    fn faint(&self) -> Style {
        Style::default().fg(self.theme().dim)
    }

    fn text(&self) -> Style {
        Style::default().fg(self.theme().text)
    }

    fn accent(&self) -> Style {
        Style::default()
            .fg(self.theme().accent_primary)
            .add_modifier(Modifier::BOLD)
    }

    fn background(&self, path: &str, may_be_selected: bool) -> Option<Color> {
        (may_be_selected && self.selected == Some(path) && !self.at_run_end)
            .then_some(self.theme().selection_bg)
    }

    fn heads(&self) -> Line<'static> {
        let c = &self.columns;
        let mut cells = Cells::new(c.width);
        let faint = self.faint();
        if let Some(x) = c.started {
            cells.put(x, "started", faint);
        }
        cells.put(c.glyph + 2, "step", faint);
        cells.put_right(c.time, "time", faint);
        cells.put_right(
            c.tokens,
            if self.usual_view { "usual" } else { "tokens" },
            faint,
        );
        cells.put_right(c.cost, "cost", faint);
        if let Some(x) = c.result {
            cells.put(x, "result", faint);
        }
        cells.line(None)
    }

    fn glyph(&self, status: StatusKind) -> (char, Style) {
        let color = |color| Style::default().fg(color);
        match status {
            StatusKind::Failed | StatusKind::Aborted => ('✗', color(self.theme().status_failed)),
            StatusKind::FailedHandled => ('✗', color(self.theme().warning)),
            StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued => {
                ('●', self.accent())
            }
            StatusKind::Asks => ('?', crate::tui::asks_style(self.theme())),
            StatusKind::Done => ('✓', color(self.theme().status_done)),
            StatusKind::Pending | StatusKind::Skipped | StatusKind::Cancelled => {
                ('·', self.faint())
            }
        }
    }

    /// The start and the glyph; gives back where the name starts.
    fn lead(
        &self,
        cells: &mut Cells,
        ts: Option<&str>,
        glyph: (char, Style),
        indent: usize,
    ) -> usize {
        let clock = ts.and_then(|ts| format::format_clock_time(ts, self.ctx.zone));
        if let (Some(x), Some(clock)) = (self.columns.started, clock) {
            cells.put(x, &clock, self.faint());
        }
        let x = self.columns.glyph + indent;
        cells.put(x, &glyph.0.to_string(), glyph.1);
        x + 2
    }

    fn figures(
        &self,
        cells: &mut Cells,
        (time_s, tokens, cost): (Option<f64>, Option<u64>, StepCost),
        deviation: Option<f64>,
        styles: [Style; 3],
    ) {
        let c = &self.columns;
        if let Some(s) = time_s {
            cells.put_right(c.time, &format::format_duration(s), styles[0]);
        }
        let Some(tokens) = tokens else {
            if let (true, Some(pct)) = (self.usual_view, deviation) {
                self.put_deviation(cells, Some(pct));
            }
            return;
        };
        if self.usual_view {
            self.put_deviation(cells, deviation);
        } else {
            cells.put_right(c.tokens, &format::format_tokens(tokens), styles[1]);
        }
        let price = cost
            .usd
            .map(|usd| format::format_cost(usd, cost.is_lower_bound));
        cells.put_right(c.cost, price.as_deref().unwrap_or("—"), styles[2]);
    }

    fn put_deviation(&self, cells: &mut Cells, deviation: Option<f64>) {
        let end = self.columns.tokens;
        match deviation {
            Some(pct) => {
                let text = format::format_usual_deviation(pct);
                cells.put_right(end, &text, tape_deviation_style(pct, self.theme()));
            }
            None => cells.put_right(end, "—", self.faint()),
        }
    }

    fn phase_row(
        &self,
        phase: &RecordPhase,
        shown: &HashSet<usize>,
        agent: Option<&RecordAgent>,
        selectable: bool,
    ) -> Line<'static> {
        let mut cells = Cells::new(self.columns.width);
        let glyph = self.glyph(phase.status);
        let live = edge_style(phase.status) == EdgeStyle::Live;
        let x = self.lead(&mut cells, phase.started.as_deref(), glyph, 0);
        let end = self.columns.name_end();
        let name = record::cut_to(&phase.name, end.saturating_sub(x));
        let bold = self.text().add_modifier(Modifier::BOLD);
        let x = cells.put(x, &name, if live { glyph.1 } else { bold }) + 2;
        if let Some(fold) = phase.fold_text(shown) {
            let short = fold.split(" · ").next().unwrap_or_default();
            let fits = |text: &str| x + display_width(text) <= end;
            if let Some(text) = [fold.as_str(), short].into_iter().find(|t| fits(t)) {
                cells.put(x, text, self.muted());
            }
        }
        // History has a phase's usual time, and its usual tokens only
        // when the phase is one call.
        let by_time = (phase.time_s.filter(|_| !live)).and_then(|s| percent(s, phase.usual_s()?));
        let deviation = (phase.own_call.as_ref())
            .and_then(token_deviation)
            .or(by_time);
        let is_agent = |agent: &&RecordAgent| agent.after_steps.is_none();
        if let (None, Some(agent)) = (self.columns.result, agent.filter(is_agent)) {
            self.agent_doing(&mut cells, &agent.step);
            return cells.line(self.background(&phase.path, selectable));
        }
        let figures = (phase.time_s, phase.tokens, phase.cost);
        self.figures(&mut cells, figures, deviation, [self.text(); 3]);
        if let Some(x) = self.columns.result {
            match &phase.own_call {
                Some(call) if !live => self.result(&mut cells, x, call),
                _ => {
                    let agent = agent.filter(is_agent);
                    let made_of = agent.map_or(&phase.made_of, |a| &a.step.result);
                    let usual = phase.usual_s().filter(|_| live);
                    let mut x = x;
                    if let Some(s) = usual {
                        x = cells.put(
                            x,
                            &format!("of {}", format::format_about_usual_time(s)),
                            self.text(),
                        );
                        if !made_of.is_empty() {
                            x = cells.put(x, " · ", self.muted());
                        }
                    }
                    let x = cells.put(x, made_of, self.muted());
                    if phase.failed > 0 {
                        let ended_run = phase.status == StatusKind::Failed;
                        let theme = self.theme();
                        let color = if ended_run {
                            theme.status_failed
                        } else {
                            theme.warning
                        };
                        let x = cells.put(x, " · ", self.muted());
                        let failed = format!("{} failed", phase.failed);
                        cells.put(x, &failed, Style::default().fg(color));
                    }
                }
            }
        }
        cells.line(self.background(&phase.path, selectable))
    }

    fn name(&self, cells: &mut Cells, x: usize, end: usize, step: &RecordStep, style: Style) {
        let (lead, name) = record::fit_name(&step.lanes, &step.name, end.saturating_sub(x));
        let x = cells.put(x, &lead, self.muted());
        cells.put(x, &name, style);
    }

    fn step_row(&self, step: &RecordStep, selectable: bool) -> Line<'static> {
        let mut cells = Cells::new(self.columns.width);
        let second = Style::default()
            .fg(self.theme().accent_secondary)
            .add_modifier(Modifier::BOLD);
        let (glyph, style) = match step.kind {
            StepKind::Decision { .. } => (('◆', second), self.muted()),
            StepKind::Report { warning } => {
                let warning_style = Style::default().fg(self.theme().warning);
                let style = if warning { warning_style } else { self.muted() };
                (('▸', style), style)
            }
            _ => (self.glyph(step.status), self.text()),
        };
        let x = self.lead(&mut cells, step.started.as_deref(), glyph, 2);
        let is_report = matches!(step.kind, StepKind::Report { .. });
        // A report has no figures: its words run on.
        let end = if is_report {
            self.columns.width - 1
        } else {
            self.columns.name_end()
        };
        self.name(&mut cells, x, end, step, style);
        let most = |is_most: bool| {
            if is_most {
                self.text().add_modifier(Modifier::BOLD)
            } else {
                self.muted()
            }
        };
        let styles = [
            most(
                step.time_s
                    .is_some_and(|s| s > 0.0 && s >= self.most.time_s),
            ),
            most(step.tokens.is_some_and(|n| n > 0 && n >= self.most.tokens)),
            most(step.cost.usd.is_some_and(|usd| usd >= self.most.usd)),
        ];
        let deviation = token_deviation(step);
        let figures = (step.time_s, step.tokens, step.cost);
        self.figures(&mut cells, figures, deviation, styles);
        if let Some(x) = self.columns.result {
            self.result(&mut cells, x, step);
        }
        cells.line(self.background(&step.path, selectable))
    }

    fn result(&self, cells: &mut Cells, x: usize, step: &RecordStep) {
        let end = self.columns.width - 1;
        let room = |x: usize| end.saturating_sub(x);
        if !step.is_failure() {
            cells.put(x, &record::cut_to(&step.result, room(x)), self.muted());
            return;
        }
        let handled = step.status == StatusKind::FailedHandled;
        let theme = self.theme();
        let color = Style::default().fg(if handled {
            theme.warning
        } else {
            theme.status_failed
        });
        let parts = [step.exit.as_deref(), handled.then_some("handled")];
        let lead: Vec<&str> = parts.into_iter().flatten().collect();
        let x = cells.put(x, &lead.join(" · "), color);
        let gap = if lead.is_empty() { "" } else { " · " };
        let said = if handled { self.muted() } else { color };
        let x = cells.put(x, gap, said);
        cells.put(x, &record::cut_to(&step.result, room(x)), said);
    }

    /// An agent running alone, under its phase.
    fn agent_row(&self, step: &RecordStep) -> Line<'static> {
        let mut cells = Cells::new(self.columns.width);
        let glyph = ('●', self.accent());
        let x = self.lead(&mut cells, step.started.as_deref(), glyph, 2);
        self.name(&mut cells, x, self.columns.name_end(), step, self.accent());
        if self.columns.result.is_some() {
            let figures = (None, step.tokens, step.cost);
            self.figures(&mut cells, figures, token_deviation(step), [self.text(); 3]);
        }
        self.agent_doing(&mut cells, step);
        cells.line(self.background(&step.path, true))
    }

    /// Its time, its turn and its context.
    fn agent_doing(&self, cells: &mut Cells, step: &RecordStep) {
        let c = &self.columns;
        let time = step.time_s.map(format::format_duration).unwrap_or_default();
        cells.put_right(c.time, &time, self.text());
        let doing = record::cut_to(&step.result, (c.width - 1).saturating_sub(c.doing()));
        let turn = doing.find(" · ").unwrap_or(doing.len());
        let x = cells.put(c.doing(), &doing[..turn], self.text());
        cells.put(x, &doing[turn..], self.muted());
    }

    fn earlier_calls_row(&self, text: &str, indent: usize) -> Line<'static> {
        let mut cells = Cells::new(self.columns.width);
        cells.put(self.columns.glyph + indent, text, self.faint());
        cells.line(None)
    }

    /// The tool and its target, up to the time.
    fn call_name(&self, cells: &mut Cells, x: usize, call: &AgentCall, styles: [Style; 2]) {
        let end = self.columns.name_end();
        let tool = record::cut_to(&call.tool, end.saturating_sub(x));
        let x = cells.put(x, &tool, styles[0]) + 2;
        let target = call.target.as_deref().unwrap_or_default();
        let (_, target) = record::fit_name(&[], target, end.saturating_sub(x));
        cells.put(x, &target, styles[1]);
    }

    fn call_row(&self, row: &CallRow, indent: usize) -> Line<'static> {
        let c = &self.columns;
        let mut cells = Cells::new(c.width);
        let time_s = match row {
            CallRow::Call(call) => {
                let glyph = self.glyph(call.status);
                let x = self.lead(&mut cells, call.start_ts.as_deref(), glyph, indent);
                self.call_name(&mut cells, x, call, [self.text(), self.muted()]);
                if let (Some(x), Some(said)) = (c.result, &call.said) {
                    let room = (c.width - 1).saturating_sub(x);
                    cells.put(x, &record::cut_to(said, room), self.muted());
                }
                call.time_s
            }
            CallRow::Reads {
                count,
                started,
                time_s,
            } => {
                let glyph = ('+', self.faint());
                let x = self.lead(&mut cells, started.as_deref(), glyph, indent);
                let text = format!("{count} reads and searches");
                let text = record::cut_to(&text, c.name_end().saturating_sub(x));
                cells.put(x, &text, self.muted());
                *time_s
            }
        };
        let time = time_s.map(format::format_duration).unwrap_or_default();
        cells.put_right(c.time, &time, self.muted());
        cells.line(None)
    }

    /// The open call of an agent running alone, on the Now band.
    fn open_call_row(&self, call: &AgentCall) -> Line<'static> {
        let c = &self.columns;
        let mut cells = Cells::new(c.width);
        let glyph = ('●', self.accent());
        let x = self.lead(&mut cells, call.start_ts.as_deref(), glyph, 0);
        self.call_name(&mut cells, x, call, [self.accent(), self.text()]);
        let time = call.time_s.map(format::format_duration).unwrap_or_default();
        cells.put_right(c.time, &time, self.text());
        let room = (c.width - 1).saturating_sub(c.doing());
        let said = call.said.as_deref().unwrap_or_default();
        cells.put(c.doing(), &record::cut_to(said, room), self.muted());
        cells.line(None)
    }

    fn now_row(&self, step: &RecordStep, selectable: bool) -> Line<'static> {
        let c = &self.columns;
        let mut cells = Cells::new(c.width);
        let glyph = self.glyph(step.status);
        let x = self.lead(&mut cells, step.started.as_deref(), glyph, 0);
        self.name(&mut cells, x, c.name_end(), step, glyph.1);
        let room = (c.width - 1).saturating_sub(c.doing());
        let is_long = display_width(&step.result) > room;
        if is_long && oscilloscope_core::silence::is_row_text(&step.result) {
            // How long its model has been silent says about as much as its time.
            cells.put_right(c.width - 1, &step.result, self.text());
        } else {
            let time = step.time_s.map(format::format_duration).unwrap_or_default();
            cells.put_right(c.time, &time, self.text());
            cells.put(c.doing(), &record::cut_to(&step.result, room), self.text());
        }
        if c.result.is_some() && step.kind == StepKind::Agent {
            let figures = (None, step.tokens, step.cost);
            self.figures(&mut cells, figures, None, [self.text(); 3]);
        }
        cells.line(self.background(&step.path, selectable))
    }

    /// The start of the text sent, or the end of the reply so far.
    fn preview(&self, preview: &Preview, indent: usize) -> Line<'static> {
        let mut cells = Cells::new(self.columns.width);
        let x = self.columns.glyph + indent;
        let room = (self.columns.width - 1).saturating_sub(x);
        let text = preview.text.as_str();
        let text = if preview.is_reply_tail && display_width(text) > room {
            truncate_display_width_left_marked(text.trim_start_matches("⋯ "), room)
        } else {
            record::cut_to(text, room)
        };
        cells.put(x, &text, self.faint());
        cells.line(None)
    }

    fn ahead(&self, record: &Record) -> Option<Line<'static>> {
        if record.ahead.is_empty() {
            return None;
        }
        let start = if self.columns.started.is_some() {
            10
        } else {
            7
        };
        let room = (self.columns.width - 1).saturating_sub(start);
        let mut cells = Cells::new(self.columns.width);
        cells.put(1, "ahead", self.muted());
        let mut x = start;
        for (text, style) in ahead_spans(&record.ahead, room, self.theme()) {
            x = cells.put(x, &text, style);
        }
        Some(cells.line(None))
    }
}

/// `check ~24s · fix ~17s in 4 of 10 · 3 more`: the waiting phases in
/// `room` cells, the last ones only counted when they don't all fit.
pub(crate) fn ahead_spans(
    ahead: &[AheadPhase],
    room: usize,
    theme: &Theme,
) -> Vec<(String, Style)> {
    let fg = |color| Style::default().fg(color);
    let (muted, faint, text) = (fg(theme.fg_muted), fg(theme.dim), fg(theme.text));
    let figure = |phase: &AheadPhase| {
        let usual = phase.usual_s.map(format::format_about_usual_time);
        let runs = phase.in_runs.map(|(n, of)| format!("in {n} of {of}"));
        usual.into_iter().chain(runs).collect::<Vec<_>>().join(" ")
    };
    let len = |phase: &AheadPhase| {
        let figure = display_width(&figure(phase));
        display_width(&phase.name) + figure + usize::from(figure > 0)
    };
    let count = ahead.len();
    let taken = |n: usize| {
        let names: usize = ahead[..n].iter().map(len).sum();
        let rest = if n < count {
            format!("{} more", count - n).len() + 3
        } else {
            0
        };
        names + 3 * n.saturating_sub(1) + rest
    };
    let shown = (1..=count).rev().find(|&n| taken(n) <= room).unwrap_or(1);
    let mut out = Vec::new();
    for (at, phase) in ahead.iter().take(shown).enumerate() {
        if at > 0 {
            out.push((" · ".to_string(), faint));
        }
        out.push((phase.name.clone(), muted));
        let figure = figure(phase);
        if !figure.is_empty() {
            out.push((format!(" {figure}"), text));
        }
    }
    if shown < count {
        out.push((format!(" · {} more", count - shown), muted));
    }
    out
}

fn token_deviation(step: &RecordStep) -> Option<f64> {
    percent(step.tokens? as f64, step.usual_tokens? as f64)
}

fn percent(value: f64, usual: f64) -> Option<f64> {
    (usual > 0.0).then_some((value / usual - 1.0) * 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(width: usize, put: impl FnOnce(&mut Cells)) -> String {
        let mut cells = Cells::new(width);
        put(&mut cells);
        cells.line(None).to_string()
    }

    #[test]
    fn a_wide_name_leaves_the_columns_after_it_in_place() {
        let row = |name: &str| {
            drawn(20, |cells| {
                let end = cells.put(1, name, Style::default());
                assert_eq!(end, 1 + display_width(name));
                cells.put_right(20, "1.2s", Style::default());
            })
        };
        assert_eq!(row("orders.ts"), " orders.ts      1.2s");
        assert_eq!(row("注文.ts"), " 注文.ts        1.2s");
        assert_eq!(row("cafe\u{301}.ts"), " cafe\u{301}.ts        1.2s");
    }

    #[test]
    fn a_wide_character_with_one_cell_left_is_not_drawn() {
        let row = drawn(4, |cells| {
            cells.put(1, "注文", Style::default());
        });
        assert_eq!(row, " 注 ");
    }

    /// A prompt has no node until it replies: osi, attached while it is
    /// in flight, has only the step before it to go by.
    #[test]
    fn the_now_rule_names_a_phase_that_is_likely_running() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("main.yml");
        let document = "name: main\neffects:\n\
            \x20 - {type: tool, name: fetch, provider: shell, params: {command: ls}}\n\
            \x20 - {type: prompt, name: draft, template: Write it.}\n";
        std::fs::write(&file, document).unwrap();
        let program =
            oscilloscope_core::plan::compile(&file, None, &indexmap::IndexMap::new()).unwrap();
        let plan = oscilloscope_core::plan::PlanTree::from_program(&program);
        let state = serde_json::json!({"prime": {
            "value": null,
            "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": null},
            "fetch": {"value": "", "meta": {
                "created_at": "2026-01-01T00:00:00Z", "completed_at": "2026-01-01T00:00:01Z",
            }},
        }});
        let now = "2026-01-01T00:00:05Z";
        let mut model = oscilloscope_core::model::RunModel::new();
        let rendered = oscilloscope_core::render::build(
            "main.yml",
            "cof",
            &plan,
            &mut model,
            Some(&state),
            oscilloscope_core::model::ProcessState::Running,
            0.0,
            now,
            &[],
        );
        let screen = oscilloscope_core::screens::build_tape(
            &rendered.rows,
            &rendered.unfolded_rows,
            &rendered.header,
            &oscilloscope_core::model::flatten_state(&state),
            &plan,
            &model,
            Some(&state),
            None,
            false,
            now,
        );
        let draft = (screen.record.phases.iter()).find(|p| p.name == "draft");
        assert_eq!(draft.unwrap().status, StatusKind::LikelyRunning);
        let ctx = DrawCtx {
            theme: &Theme::for_name(crate::theme::ThemeName::Terminal),
            theme_banner: None,
            zone: &chrono::FixedOffset::east_opt(0).unwrap(),
            no_animation: false,
        };
        let rule = rule(&screen, &screen.record, &rendered.header, 60, &ctx).to_string();
        assert_eq!(
            rule.trim_end_matches("━"),
            "━━ Now 00:00:05 · 5.0s · draft · 1 running "
        );
    }

    const AGENT: &str = "name: main\neffects:\n\
        \x20 - {type: tool, name: walk, provider: agent, params: {engine: pi, prompt: hi}}\n";

    /// The agent in a phase, after a tool.
    const AGENT_IN_PHASE: &str = "name: main\neffects:\n\
        \x20 - type: dynamic\n    name: verify\n    flow: tree\n    effects:\n\
        \x20     - {type: tool, name: build, provider: shell, params: {command: make}}\n\
        \x20     - {type: tool, name: walk, provider: agent, params: {engine: pi, prompt: hi}}\n";

    fn walk_live(updated_at: &str) -> serde_json::Value {
        serde_json::json!({
            "engine": "pi", "turns": 4, "tool_calls": 3, "context_tokens": 29_600,
            "transcript": "walk.jsonl", "updated_at": format!("2026-01-01T00:{updated_at}Z"),
            "current_tool": {"name": "bash", "started_at": "2026-01-01T00:00:50Z"},
        })
    }

    fn walk_step(live: serde_json::Value) -> serde_json::Value {
        serde_json::json!({"value": null, "meta": {
            "created_at": "2026-01-01T00:00:10Z", "completed_at": null,
            "provider": "agent", "live": live,
        }})
    }

    fn agent_state(live: serde_json::Value) -> serde_json::Value {
        serde_json::json!({"prime": {
            "value": null, "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": null},
            "walk": walk_step(live),
        }})
    }

    /// `build` has finished, or runs beside the agent.
    fn phase_state(live: serde_json::Value, build_ended: bool) -> serde_json::Value {
        let ended = build_ended.then_some("2026-01-01T00:00:09Z");
        serde_json::json!({"prime": {
            "value": null, "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": null},
            "verify": {
                "value": null,
                "meta": {"created_at": "2026-01-01T00:00:05Z", "completed_at": null},
                "build": {"value": "", "meta": {
                    "created_at": "2026-01-01T00:00:05Z", "completed_at": ended,
                    "provider": "shell",
                }},
                "walk": walk_step(live),
            },
        }})
    }

    fn call(
        id: u64,
        tool: &str,
        target: &str,
        start: &str,
        ms: Option<u64>,
    ) -> Vec<serde_json::Value> {
        let t = format!("2026-01-01T00:{start}Z");
        let mut lines = vec![
            serde_json::json!({"t": t, "type": "reply", "text": format!("Trying {target}.")}),
            serde_json::json!(
                {"t": t, "type": "tool_start", "id": id, "tool": tool, "target": target}
            ),
        ];
        lines.extend(ms.map(
            |ms| serde_json::json!({"t": t, "type": "tool_end", "id": id, "ok": true, "ms": ms}),
        ));
        lines
    }

    /// Two finished calls and one that is open.
    fn walk_transcript() -> Vec<serde_json::Value> {
        let mut lines = call(1, "bash", "task serve", "00:12", Some(2200));
        lines.extend(call(2, "edit", "src/shop.ts", "00:20", Some(1000)));
        lines.extend(call(3, "bash", "task order", "00:50", None));
        lines
    }

    /// The rows of the Tape at 00:01:00, each with single spaces, and
    /// the paths `↑↓` move over.
    fn agent_rows(
        document: &str,
        state: &serde_json::Value,
        transcript: &[serde_json::Value],
        (process, height): (oscilloscope_core::model::ProcessState, usize),
    ) -> (Vec<String>, Vec<String>) {
        agent_rows_in(document, state, transcript, process, ((140, height), true))
    }

    /// [`agent_rows`] in a list of `size`, with a result column or not.
    fn agent_rows_in(
        document: &str,
        state: &serde_json::Value,
        transcript: &[serde_json::Value],
        process: oscilloscope_core::model::ProcessState,
        (size, with_result): ((usize, usize), bool),
    ) -> (Vec<String>, Vec<String>) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("main.yml");
        std::fs::write(&file, document).unwrap();
        let program =
            oscilloscope_core::plan::compile(&file, None, &indexmap::IndexMap::new()).unwrap();
        let plan = oscilloscope_core::plan::PlanTree::from_program(&program);
        let now = "2026-01-01T00:01:00Z";
        let mut model = oscilloscope_core::model::RunModel::new();
        let rendered = oscilloscope_core::render::build(
            "main.yml",
            "cof",
            &plan,
            &mut model,
            Some(state),
            process,
            0.0,
            now,
            &[],
        );
        let mut screen = oscilloscope_core::screens::build_tape(
            &rendered.rows,
            &rendered.unfolded_rows,
            &rendered.header,
            &oscilloscope_core::model::flatten_state(state),
            &plan,
            &model,
            Some(state),
            None,
            false,
            now,
        );
        record::add_transcript(&mut screen.record, now, &mut |of| {
            assert_eq!(of.path, "walk.jsonl");
            let view = oscilloscope_core::transcript::step_transcript_view;
            let view = || view(transcript, false, of);
            (!transcript.is_empty()).then(|| std::rc::Rc::new(view()))
        });
        let ctx = DrawCtx {
            theme: &Theme::for_name(crate::theme::ThemeName::Terminal),
            theme_banner: None,
            zone: &chrono::FixedOffset::east_opt(0).unwrap(),
            no_animation: false,
        };
        let mut app = App::new(false);
        let lines = lines(
            &screen,
            &rendered.header,
            &mut app,
            size,
            (false, with_result),
            &ctx,
        );
        let text = |line: &Line| {
            let line = line.to_string();
            line.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let rows = lines.iter().skip(1).map(text).collect();
        (rows, app.tape_row_paths)
    }

    const RUNNING: oscilloscope_core::model::ProcessState =
        oscilloscope_core::model::ProcessState::Running;

    /// The rows from the agent's own to the last, without the rule.
    fn from_agent(rows: &[String]) -> Vec<&str> {
        let at = rows.iter().position(|row| row.contains("● walk"));
        let rows = rows[at.unwrap_or_else(|| panic!("{rows:#?}"))..].iter();
        rows.map(String::as_str)
            .filter(|row| !row.starts_with("━━"))
            .collect()
    }

    #[test]
    fn a_lone_agent_has_its_finished_calls_under_it_and_its_open_one_on_now() {
        let state = phase_state(walk_live("00:59"), true);
        let (rows, paths) = agent_rows(AGENT_IN_PHASE, &state, &walk_transcript(), (RUNNING, 30));
        assert!(rows[1].starts_with("00:00:05 ✓ build 4.0s"), "{rows:#?}");
        let calls = [
            "00:00:10 ● walk 50.0s turn 4 · ctx 30k",
            "00:00:12 ✓ bash task serve 2.2s Trying task serve.",
            "00:00:20 ✓ edit src/shop.ts 1.0s Trying src/shop.ts.",
            "00:00:50 ● bash task order 10.0s Trying task order.",
        ];
        assert_eq!(from_agent(&rows), calls);
        // The selection goes from the step before it to the agent.
        let selectable = [
            "prime",
            "prime.verify",
            "prime.verify.build",
            "prime.verify.walk",
        ];
        assert_eq!(paths, selectable);
    }

    #[test]
    fn a_phase_that_is_the_agent_says_what_it_is_at_on_its_own_row() {
        let state = agent_state(walk_live("00:59"));
        let (rows, paths) = agent_rows(AGENT, &state, &walk_transcript(), (RUNNING, 30));
        let calls = [
            "00:00:10 ● walk 50.0s turn 4 · ctx 30k",
            "00:00:12 ✓ bash task serve 2.2s Trying task serve.",
            "00:00:20 ✓ edit src/shop.ts 1.0s Trying src/shop.ts.",
            "00:00:50 ● bash task order 10.0s Trying task order.",
        ];
        assert_eq!(from_agent(&rows), calls);
        assert_eq!(paths, ["prime", "prime.walk"]);
    }

    /// The lists of a 120- and an 80-column terminal have no result
    /// column.
    #[test]
    fn without_a_result_column_the_agents_turn_is_in_place_of_its_tokens_and_cost() {
        let mut live = walk_live("00:59");
        live["tokens_sent"] = 52_000.into();
        live["cost_usd"] = 0.12.into();
        let calls = [
            "00:00:10 ● walk 50.0s turn 4 · ctx 30k",
            "00:00:12 ✓ bash task serve 2.2s",
            "00:00:20 ✓ edit src/shop.ts 1.0s",
            "00:00:50 ● bash task order 10.0s Trying task ord⋯",
        ];
        for width in [74, 78] {
            let shown = |document: &str, state: &serde_json::Value| {
                let list = ((width, 20), false);
                agent_rows_in(document, state, &walk_transcript(), RUNNING, list).0
            };
            let in_phase = shown(AGENT_IN_PHASE, &phase_state(live.clone(), true));
            assert_eq!(from_agent(&in_phase), calls, "{width}");
            let is_phase = shown(AGENT, &agent_state(live.clone()));
            assert_eq!(from_agent(&is_phase), calls, "{width}");
        }
        let wide = agent_rows(
            AGENT_IN_PHASE,
            &phase_state(live, true),
            &walk_transcript(),
            (RUNNING, 30),
        );
        let row = from_agent(&wide.0)[0];
        assert!(row.contains("$0.12 turn 4 · ctx 30k"), "{row}");
    }

    #[test]
    fn between_two_calls_now_has_the_agents_own_row() {
        let mut live = walk_live("00:59");
        live["current_tool"] = serde_json::Value::Null;
        let state = phase_state(live, true);
        let transcript = &walk_transcript()[..6];
        let (rows, paths) = agent_rows(AGENT_IN_PHASE, &state, transcript, (RUNNING, 30));
        let calls = [
            "00:00:10 ● walk 50.0s turn 4 · ctx 30k",
            "00:00:12 ✓ bash task serve 2.2s Trying task serve.",
            "00:00:20 ✓ edit src/shop.ts 1.0s Trying src/shop.ts.",
            "00:00:10 ● walk 50.0s turn 4 · ctx 30k",
        ];
        assert_eq!(from_agent(&rows), calls);
        let agent = paths.iter().filter(|path| *path == "prime.verify.walk");
        assert_eq!(agent.count(), 1, "{paths:?}");
    }

    #[test]
    fn without_a_transcript_now_has_the_agent_and_names_its_tool() {
        let state = phase_state(walk_live("00:59"), true);
        let (rows, _) = agent_rows(AGENT_IN_PHASE, &state, &[], (RUNNING, 30));
        let own = [
            "00:00:10 ● walk 50.0s turn 4 · ctx 30k",
            "00:00:10 ● walk 50.0s turn 4 · bash · ctx 30k",
        ];
        assert_eq!(from_agent(&rows), own);
    }

    #[test]
    fn a_quiet_agent_says_for_how_long_and_its_open_call_stays_on_now() {
        let state = phase_state(walk_live("00:19"), true);
        let (rows, _) = agent_rows(AGENT_IN_PHASE, &state, &walk_transcript(), (RUNNING, 30));
        let rows = from_agent(&rows);
        assert_eq!(
            rows[0],
            "00:00:10 ● walk 50.0s turn 4 · quiet 41s · ctx 30k"
        );
        assert_eq!(
            rows[3],
            "00:00:50 ● bash task order 10.0s Trying task order."
        );
    }

    #[test]
    fn a_stopped_agent_has_its_row_and_none_of_its_calls() {
        let state = phase_state(walk_live("00:59"), true);
        let stopped = oscilloscope_core::model::ProcessState::exited(true);
        let (rows, _) = agent_rows(AGENT_IN_PHASE, &state, &walk_transcript(), (stopped, 30));
        let text = rows.join("\n");
        assert!(text.contains("walk"), "{text}");
        assert!(text.contains("stopped · turn 4"), "{text}");
        assert!(!text.contains("task"), "{text}");
    }

    #[test]
    fn an_agent_beside_another_call_has_only_its_now_row() {
        let state = phase_state(walk_live("00:59"), false);
        let (rows, paths) = agent_rows(AGENT_IN_PHASE, &state, &walk_transcript(), (RUNNING, 30));
        let own = ["00:00:10 ● walk 50.0s turn 4 · bash · ctx 30k"];
        assert_eq!(from_agent(&rows), own);
        assert_eq!(paths.last().unwrap(), "prime.verify.walk");
    }

    #[test]
    fn two_agents_have_only_their_now_rows() {
        let document = AGENT_IN_PHASE.replace(
            "name: build, provider: shell, params: {command: make}",
            "name: build, provider: agent, params: {engine: pi, prompt: hi}",
        );
        let mut state = phase_state(walk_live("00:59"), false);
        let mut build = walk_step(walk_live("00:59"));
        build["meta"]["created_at"] = "2026-01-01T00:00:05Z".into();
        state["prime"]["verify"]["build"] = build;
        let (rows, _) = agent_rows(&document, &state, &walk_transcript(), (RUNNING, 30));
        let text = rows.join("\n");
        assert!(!text.contains("task"), "{text}");
        assert_eq!(text.matches("● build").count(), 1, "{text}");
        assert_eq!(text.matches("● walk").count(), 1, "{text}");
    }

    /// The run it resumes left its agent's calls in the same file, the
    /// last one still open.
    #[test]
    fn a_resumed_runs_agent_has_only_the_calls_it_made_itself() {
        let state = phase_state(walk_live("00:59"), true);
        let mut transcript = call(1, "bash", "task old", "00:02", Some(900));
        transcript.extend(call(2, "bash", "task older", "00:04", None));
        let (rows, _) = agent_rows(AGENT_IN_PHASE, &state, &transcript, (RUNNING, 30));
        assert!(!rows.join("\n").contains("task old"), "{rows:#?}");
        assert_eq!(from_agent(&rows).len(), 2, "{rows:#?}");
        transcript.extend(walk_transcript());
        let (rows, _) = agent_rows(AGENT_IN_PHASE, &state, &transcript, (RUNNING, 30));
        assert!(!rows.join("\n").contains("task old"), "{rows:#?}");
        assert!(!rows.join("\n").contains("earlier"), "{rows:#?}");
        assert_eq!(from_agent(&rows).len(), 4, "{rows:#?}");
    }

    /// The attempt before was cut off in the middle of its call.
    #[test]
    fn a_call_an_earlier_attempt_left_open_is_not_on_now() {
        let state = phase_state(walk_live("00:59"), true);
        let mut transcript = call(4, "bash", "task cut", "00:11", None);
        transcript.extend(walk_transcript());
        let (rows, _) = agent_rows(AGENT_IN_PHASE, &state, &transcript, (RUNNING, 30));
        let rows = from_agent(&rows);
        assert_eq!(rows[1], "00:00:11 · bash task cut Trying task cut.");
        assert_eq!(rows.len(), 5, "{rows:#?}");
    }

    #[test]
    fn a_low_list_gives_up_the_agents_first_calls_and_no_phase() {
        let state = phase_state(walk_live("00:59"), true);
        let mut transcript = Vec::new();
        for id in 1..=6 {
            let start = format!("00:{}", 11 + id);
            transcript.extend(call(id, "bash", &format!("task {id}"), &start, Some(500)));
        }
        transcript.extend(call(7, "read", "plan.md", "00:20", Some(500)));
        transcript.extend(call(8, "grep", "window", "00:21", Some(700)));
        let (rows, _) = agent_rows(AGENT_IN_PHASE, &state, &transcript, (RUNNING, 8));
        assert_eq!(rows.len(), 7, "{rows:#?}");
        assert!(
            rows[0].starts_with("00:00:05 ● verify + 1 step"),
            "{rows:#?}"
        );
        let calls = [
            "00:00:10 ● walk 50.0s turn 4 · ctx 30k",
            "… 5 earlier calls",
            "00:00:17 ✓ bash task 6 0.5s Trying task 6.",
            "00:00:20 + 2 reads and searches 1.2s",
            "00:00:10 ● walk 50.0s turn 4 · bash · ctx 30k",
        ];
        assert_eq!(from_agent(&rows), calls);
    }

    #[test]
    fn open_calls_a_low_list_has_no_rows_for_are_counted() {
        let state = agent_state(walk_live("00:59"));
        let mut transcript = call(1, "bash", "task 1", "00:11", Some(500));
        for id in 2..=6 {
            let start = format!("00:{}", 11 + id);
            transcript.extend(call(id, "bash", &format!("task {id}"), &start, None));
        }
        let (rows, _) = agent_rows(AGENT, &state, &transcript, (RUNNING, 8));
        assert_eq!(rows.len(), 7, "{rows:#?}");
        let calls = |text: &str| rows.iter().filter(|r| r.contains(text)).count();
        assert_eq!(calls("● bash task"), 3, "{rows:#?}");
        assert_eq!(calls("✓ bash task 1"), 1, "{rows:#?}");
        assert_eq!(calls("… 2 earlier calls"), 1, "{rows:#?}");
        let (rows, _) = agent_rows(AGENT, &state, &transcript, (RUNNING, 30));
        assert!(!rows.join("\n").contains("earlier"), "{rows:#?}");
    }

    #[test]
    fn a_failed_step_has_its_row_before_the_agents_calls_on_a_low_list() {
        let mut state = phase_state(walk_live("00:59"), true);
        state["prime"]["verify"]["build"]["meta"]["error"] = "make failed (exit 2)".into();
        let mut transcript = Vec::new();
        for id in 1..=9 {
            let start = format!("00:{}", 11 + id);
            transcript.extend(call(id, "bash", &format!("task {id}"), &start, Some(500)));
        }
        for (height, calls) in [(8, 1), (9, 2), (11, 4)] {
            let (rows, _) = agent_rows(AGENT_IN_PHASE, &state, &transcript, (RUNNING, height));
            assert_eq!(rows.len(), height - 1, "{rows:#?}");
            assert!(rows[1].contains("✗ build"), "{rows:#?}");
            let rows = from_agent(&rows);
            assert_eq!(rows[1], format!("… {} earlier calls", 9 - calls));
            assert_eq!(rows.len(), calls + 3, "{rows:#?}");
            assert!(rows[calls + 1].contains("task 9"), "{rows:#?}");
        }
    }
}
