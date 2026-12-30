//! Draws Runs' clock (`design/tui-design.md` §2.5, "The runs on one
//! clock (`t`)"), from [`oscilloscope_core::clock`].

use crate::flow_track::{Spans, spans_width};
use crate::runs_screen::{INDENT, Size, View, bold, cut, failure_text};
use oscilloscope_core::clock::{
    Axis, Fold, Grid, LaneRows, Piece, Reach, RunClock, Window, epoch_s, fold, label_cell,
    round_top,
};
use oscilloscope_core::format;
use oscilloscope_core::model::StatusKind;
use oscilloscope_core::names::display_width;
use oscilloscope_core::runs::{FailedStep, RunBlock, RunState, place};
use oscilloscope_core::spending::Columns;
use oscilloscope_core::track::is_live;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;

/// The rows above the first run: what the marks mean, the times, and
/// the axis.
const HEAD_ROWS: usize = 3;
/// The rows of a run's input when it is whole.
const INPUT_ROWS: usize = 2;
const EIGHTHS: [&str; 8] = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];

type LocalTime = chrono::DateTime<chrono::FixedOffset>;

/// The pane, by its own rows and columns.
struct Canvas<'a> {
    buffer: &'a mut Buffer,
    area: Rect,
}

impl Canvas<'_> {
    /// What is outside the pane is left out.
    fn put(&mut self, x: usize, y: usize, text: &str, style: Style) {
        let room = usize::from(self.area.width).saturating_sub(x);
        if y < usize::from(self.area.height) && room > 0 {
            let (x, y) = (self.area.x + x as u16, self.area.y + y as u16);
            self.buffer.set_stringn(x, y, text, room, style);
        }
    }

    fn put_all(&mut self, mut x: usize, y: usize, spans: &Spans) {
        for (text, style) in spans {
            self.put(x, y, text, *style);
            x += display_width(text);
        }
    }
}

/// Where the runs' own columns end and the axis is.
struct Clock<'a> {
    view: &'a View<'a>,
    time: usize,
    tokens: Option<usize>,
    chart: usize,
    grid: Grid,
    now: Option<i64>,
}

/// `0.5s`, `2s`, `5m`, `2h`.
fn per_column_text(cell_s: f64) -> String {
    match cell_s {
        s if s < 60.0 => format!("{s}s"),
        s if s < 3600.0 => format!("{}m", s / 60.0),
        s => format!("{}h", s / 3600.0),
    }
}

/// What the end of a run's lane says. `marked`: a failed phase's own mark
/// can be seen in front of it.
fn end_label(view: &View, run: &RunBlock, marked: bool) -> (String, Style) {
    let style = view.state_style(run.state).1;
    match run.state {
        RunState::Paused if run.header.waits.cannot_go_on.is_some() => {
            ("can't go on".to_string(), view.styles.secondary)
        }
        RunState::Paused => ("paused".to_string(), view.styles.secondary),
        _ if run.asks() => ("waits for you".to_string(), view.styles.secondary),
        RunState::Waits => (String::new(), style),
        RunState::Running => {
            let eta = run.header.history_eta_ts.as_deref();
            let eta = eta.map(|ts| view.clock(ts)).unwrap_or_default();
            (eta, bold(view.styles.text))
        }
        RunState::Ended => ("ok".to_string(), style),
        RunState::Failed => {
            let phases = run.clock.iter().flat_map(|clock| &clock.phases);
            let failed = phases
                .last()
                .is_some_and(|p| p.status == StatusKind::Failed);
            let text = if marked && failed {
                "failed"
            } else {
                "✗ failed"
            };
            (text.to_string(), style)
        }
    }
}

fn axis(view: &View, runs: &[&RunBlock]) -> Option<Axis> {
    let clocks = runs.iter().filter_map(|run| run.clock.as_ref());
    let first_s = clocks.map(|clock| clock.start_s).reduce(f64::min)?;
    let running = runs.iter().any(|run| run.state.is_going());
    let reaches = runs.iter().filter_map(|run| {
        Some(Reach {
            end_s: run.clock.as_ref()?.end_s(),
            // The Now line can stand on the mark.
            label: display_width(&end_label(view, run, !running).0),
        })
    });
    Some(Axis {
        first_s,
        reaches: reaches.collect(),
        now_s: epoch_s(view.now).filter(|_| running),
    })
}

/// The run's handled failures, or those that weren't, each with when it
/// failed. A resumed run has some from before its own start, when it had
/// no lane: they are left out.
fn failures(run: &RunBlock, handled: bool) -> impl Iterator<Item = (f64, &FailedStep)> {
    let start_s = run.clock.as_ref().map(|clock| clock.start_s);
    let failed = run
        .failed
        .iter()
        .filter(move |step| step.handled == handled);
    failed
        .filter_map(|step| Some((epoch_s(step.failed_at.as_deref()?)?, step)))
        .filter(move |(at_s, _)| start_s.is_none_or(|start_s| *at_s >= start_s))
}

/// The runs' lanes over the pane's rows, `runs` not empty.
pub fn draw(
    buffer: &mut Buffer,
    area: Rect,
    view: &View,
    runs: &[&RunBlock],
    selected: usize,
    window: &Window,
) {
    let (time, tokens, gap) = match view.size {
        Size::Wide | Size::Medium => (8, Some(9), 3),
        Size::Narrow => (7, Some(8), 2),
        Size::Narrowest => (7, None, 2),
    };
    let time = INDENT + view.columns.name + time;
    let tokens = tokens.map(|width| time + width);
    let chart = tokens.unwrap_or(time) + gap;
    let width = usize::from(area.width).saturating_sub(chart + 1);
    let Some(axis) = axis(view, runs).filter(|_| width > 0) else {
        return;
    };
    let grid = window.grid(&axis, width);
    let now = axis.now_s.map(|now_s| grid.cell(now_s));
    let clock = Clock {
        view,
        time,
        tokens,
        chart,
        grid,
        now,
    };
    let canvas = &mut Canvas { buffer, area };
    let waited = |run: &&RunBlock| {
        let mut clocks = run.clock.iter();
        clocks.any(|of_run| clock.waits(of_run).next().is_some())
    };
    clock.draw_head(canvas, runs.iter().any(waited));
    let lanes: Vec<LaneRows> = runs
        .iter()
        .map(|run| LaneRows {
            running: run.state.is_going(),
            handled: failures(run, true).next().is_some(),
        })
        .collect();
    let height = usize::from(area.height).saturating_sub(HEAD_ROWS);
    let folded = fold(&lanes, selected, height);
    let inputs: Vec<Columns> = runs
        .iter()
        .map(|run| grid.input(run.clock.iter()))
        .collect();
    let peaks = inputs.iter().filter_map(Columns::peak);
    let top = round_top(peaks.map(|(rate, _)| rate).fold(100.0, f64::max));
    let mut y = HEAD_ROWS;
    for (at, &rows) in folded.rows.iter().enumerate() {
        let at = folded.from + at;
        let rows_with_gap = rows + usize::from(folded.spaced);
        clock.draw_now(canvas, y, rows_with_gap);
        clock.draw_run(canvas, y, rows, runs[at], at == selected);
        if rows > 1 {
            let input_rows = if rows > 2 { INPUT_ROWS } else { 1 };
            clock.draw_input(canvas, y + 1, input_rows, &inputs[at], top);
            clock.draw_beside_input(canvas, y + 1, runs[at]);
        }
        if rows > INPUT_ROWS + 1 {
            clock.draw_handled(canvas, y + INPUT_ROWS + 1, runs[at]);
        }
        y += rows_with_gap;
    }
    if folded.more > 0 {
        let more = format!("+ {} more", folded.more);
        canvas.put(INDENT, y, &more, view.styles.muted);
        y += 1;
    }
    clock.draw_all_runs(canvas, y, runs, &folded);
}

impl Clock<'_> {
    fn end(&self) -> usize {
        self.chart + self.grid.width
    }

    /// The pane's column of a cell of the axis that is on the screen.
    fn column(&self, cell: i64) -> Option<usize> {
        let cell = usize::try_from(cell).ok()?;
        (cell < self.grid.width).then_some(self.chart + cell)
    }

    fn local(&self, at_s: f64) -> Option<LocalTime> {
        let at = chrono::DateTime::from_timestamp_micros((at_s * 1e6).round() as i64)?;
        Some(self.view.ctx.zone.local(at))
    }

    fn today(&self) -> Option<chrono::NaiveDate> {
        Some(self.local(epoch_s(self.view.now)?)?.date_naive())
    }

    /// `17:48:48`, or `Dec 31 17:48:48` on another day than today.
    fn clock(&self, at_s: f64) -> String {
        let Some(at) = self.local(at_s) else {
            return String::new();
        };
        let is_today = self.today().is_none_or(|today| today == at.date_naive());
        let date = if is_today { "" } else { "%b %-d " };
        at.format(&format!("{date}%H:%M:%S")).to_string()
    }

    /// Writes from a cell of the axis on, and not left or right of it.
    fn put(&self, canvas: &mut Canvas, from: i64, y: usize, text: &str, style: Style) {
        for (cell, c) in (from..).zip(text.chars()) {
            if let Some(x) = self.column(cell) {
                canvas.put(x, y, c.encode_utf8(&mut [0; 4]), style);
            }
        }
    }

    fn draw_now(&self, canvas: &mut Canvas, y: usize, rows: usize) {
        if let Some(x) = self.now.and_then(|now| self.column(now)) {
            for y in y..y + rows {
                canvas.put(x, y, "┃", self.view.styles.accent);
            }
        }
    }

    fn draw_head(&self, canvas: &mut Canvas, waited: bool) {
        let styles = &self.view.styles;
        let (muted, dim) = (styles.muted, styles.dim);
        let item = |text: &str, style: Style| (text.to_string(), style);
        let per_column = per_column_text(self.grid.cell_s);
        let mut row: Spans = vec![
            item("runs ", muted),
            item("› ", dim),
            item("timeline", styles.text),
        ];
        let parts: [Spans; 4] = [
            vec![item(
                &format!("   one clock · {per_column} per column"),
                muted,
            )],
            vec![item("   ├──┤ ran", muted)],
            vec![
                item("  ├╌╌┤ ", dim),
                item("ahead, at its usual time", muted),
            ],
            vec![
                item("    input per minute  ", muted),
                item("█ ", styles.accent),
                item("new  ░ read again from cache", muted),
            ],
        ];
        let mut parts = Vec::from(parts);
        if waited {
            let what = vec![
                item("  ···· ", styles.secondary),
                item("waited for you", muted),
            ];
            parts.insert(2, what);
        }
        for part in parts {
            if 1 + spans_width(&row) + spans_width(&part) >= self.view.width {
                break;
            }
            row.extend(part);
        }
        canvas.put_all(1, 0, &row);
        self.draw_times(canvas, 1);
        self.draw_axis(canvas, 2);
    }

    fn ticks(&self) -> Vec<(usize, f64)> {
        let ahead_of_utc_s = |at_s: f64| {
            let at = self.local(at_s);
            at.map_or(0.0, |at| f64::from(at.offset().local_minus_utc()))
        };
        self.grid.ticks(ahead_of_utc_s)
    }

    fn draw_axis(&self, canvas: &mut Canvas, y: usize) {
        let dim = self.view.styles.dim;
        canvas.put(self.chart, y, &"─".repeat(self.grid.width), dim);
        for (cell, _) in self.ticks() {
            canvas.put(self.chart + cell, y, "┬", dim);
        }
        self.draw_now(canvas, y, 1);
    }

    /// The time at each tick that has room for it beside the Now one. At
    /// midnight it is the date. A time on another day than the one left
    /// of it has its date too, unless the next day's needs the room.
    fn draw_times(&self, canvas: &mut Canvas, y: usize) {
        let styles = &self.view.styles;
        let now = self.now.and_then(|now| self.column(now)).map(|x| {
            let text = format!("Now {}", self.view.clock(self.view.now));
            let end = (x + text.len()).min(self.end());
            (end.saturating_sub(text.len()).max(self.chart), text)
        });
        let ticks = self.ticks().into_iter();
        let ticks: Vec<(usize, LocalTime)> = ticks
            .filter_map(|(cell, at_s)| Some((self.chart + cell, self.local(at_s)?)))
            .collect();
        let is_midnight = |at: &LocalTime| at.time() == chrono::NaiveTime::MIN;
        let mut free_from = 0;
        let mut day = self.today();
        for (nth, (x, at)) in ticks.iter().enumerate() {
            if now
                .as_ref()
                .is_some_and(|(from, _)| (free_from..*x).contains(from))
            {
                day = self.today();
            }
            let next_day = ticks.get(nth + 1).filter(|(_, at)| is_midnight(at));
            let fits = |(text, _): &(String, bool)| {
                let end = x + text.len();
                *x >= free_from
                    && end <= self.end()
                    && next_day.is_none_or(|(next, _)| end < *next)
                    && (now.as_ref()).is_none_or(|(from, now)| end < *from || *x > from + now.len())
            };
            let date = at.format("%b %-d").to_string();
            let time = at.format("%H:%M:%S").to_string();
            let texts = if is_midnight(at) {
                vec![(date, true)]
            } else if day == Some(at.date_naive()) {
                vec![(time, false)]
            } else {
                vec![(format!("{date} {time}"), true), (time, false)]
            };
            if let Some((text, has_date)) = texts.into_iter().find(fits) {
                canvas.put(*x, y, &text, styles.muted);
                free_from = x + text.len() + 1;
                if has_date {
                    day = Some(at.date_naive());
                }
            }
        }
        if let Some((x, text)) = now {
            canvas.put(x, y, &text, styles.accent);
        }
    }

    fn draw_run(&self, canvas: &mut Canvas, y: usize, rows: usize, run: &RunBlock, selected: bool) {
        let styles = &self.view.styles;
        let mut head = self
            .view
            .head_start(self.view.state_style(run.state), selected);
        head.push(&cut(&run.name, self.view.columns.name), bold(styles.text));
        let time = match run.is_only_asking {
            true => ("—".to_string(), styles.dim),
            false => (format::format_duration(run.header.elapsed_s), styles.text),
        };
        head.right(self.time, &time.0, time.1);
        if let Some(end) = self.tokens.filter(|_| !run.is_only_asking) {
            let (sent, received, _) = crate::tui::totals_row_tokens(&run.header);
            let tokens = format::format_tokens(sent + received);
            head.right(end, &tokens, bold(styles.text));
        }
        head.at(self.chart - 1, "", styles.text);
        if selected {
            for (_, style) in head.spans.iter_mut().skip(1) {
                *style = style.bg(self.view.ctx.theme.selection_bg);
            }
        }
        canvas.put_all(0, y, &head.spans);
        if let Some(clock) = &run.clock {
            self.draw_lane(canvas, y, run, clock);
        }
        if rows > 1 {
            let mut at: Spans = Vec::new();
            match run.state {
                RunState::Running | RunState::Waits | RunState::Paused => {
                    if let Some((name, time, status)) =
                        place(&run.track, &run.header.history_phases).phase
                    {
                        at.push((format!("{name} "), styles.live(status)));
                        at.push((time, styles.text));
                    }
                }
                RunState::Ended => {
                    let ended = run.ended_at.as_deref().and_then(epoch_s);
                    let ended = ended.map(|ended_s| self.clock(ended_s));
                    let ended = ended.unwrap_or_default();
                    // The date can leave no room for the word.
                    if "ended ".len() + ended.len() < self.chart - INDENT {
                        at.push(("ended ".to_string(), styles.muted));
                    }
                    at.push((ended, styles.text));
                }
                RunState::Failed => {
                    let step = run.failed.iter().find(|step| !step.handled);
                    at.extend(step.map(|step| (step.place.clone(), styles.text)));
                }
            }
            let room = self.chart - 1 - INDENT;
            let mut x = INDENT;
            for (text, style) in at {
                let text = cut(&text, (INDENT + room).saturating_sub(x));
                canvas.put(x, y + 1, &text, style);
                x += display_width(&text);
            }
        }
    }

    fn draw_lane(&self, canvas: &mut Canvas, y: usize, run: &RunBlock, clock: &RunClock) {
        let pieces = clock.pieces(&self.grid, self.now);
        for piece in &pieces {
            self.draw_piece(canvas, y, clock, piece);
        }
        let Some(last) = pieces.last() else { return };
        for (at_s, _) in failures(run, false) {
            let cell = self.grid.cell(at_s);
            // One in the last two cells is the mark the phase ends in.
            if cell + 1 < last.to && Some(cell) != self.now {
                self.put(canvas, cell, y, "✗", bold(self.failed()));
            }
        }
        let (text, style) = end_label(self.view, run, self.now != Some(last.to));
        let from = label_cell(last.to, display_width(&text), self.now);
        self.put(canvas, from, y, &text, style);
    }

    /// The cells of a run's waits, each up to the one it goes on in.
    fn waits(&self, clock: &RunClock) -> impl Iterator<Item = (i64, i64)> {
        let now_s = epoch_s(self.view.now).unwrap_or(0.0);
        let waits = clock.waits.iter().map(move |(from, to)| {
            let to = to.unwrap_or(now_s);
            (self.grid.cell(*from), self.grid.cell(to))
        });
        waits.filter(|(from, to)| from < to)
    }

    fn failed(&self) -> Style {
        self.view.state_style(RunState::Failed).1
    }

    fn draw_piece(&self, canvas: &mut Canvas, y: usize, clock: &RunClock, piece: &Piece) {
        let phase = &clock.phases[piece.phase];
        let styles = &self.view.styles;
        let failed = phase.status == StatusKind::Failed;
        let live = is_live(phase.status) && self.now.is_some();
        let (line, name_style) = match phase.ran_until_s {
            None => (styles.dim, styles.muted),
            Some(_) if live => {
                let style = styles.live(phase.status);
                (style, style)
            }
            Some(_) if failed => (self.failed(), bold(self.failed())),
            Some(_) => (styles.muted, bold(styles.text)),
        };
        let Piece { from, to, .. } = *piece;
        let now = self.now.filter(|now| (from..=to).contains(now));
        let waited: Vec<(i64, i64)> = self.waits(clock).collect();
        for cell in from..=to {
            let waited = waited.iter().any(|(from, to)| (*from..*to).contains(&cell));
            let ahead = phase.ran_until_s.is_none() || (live && now.is_some_and(|now| cell > now));
            let style = if ahead { styles.dim } else { line };
            let (glyph, style) = match cell {
                _ if now == Some(cell) => continue,
                _ if failed && cell == to => ("✗", bold(style)),
                _ if from == to && now.is_none() => ("│", style),
                _ if cell == from => ("├", style),
                _ if cell == to => ("┤", style),
                _ if waited => ("·", styles.secondary),
                _ if ahead => ("╌", style),
                _ => ("─", style),
            };
            self.put(canvas, cell, y, glyph, style);
        }
        let name = format!(" {} ", phase.name);
        let width = display_width(&name) as i64;
        let left = from.max(-1) + 1;
        let right = to.min(self.grid.width as i64);
        let sides = match now {
            Some(now) => [
                (left, now.min(self.grid.width as i64)),
                (now.max(-1) + 1, right),
            ],
            None => [(left, right), (0, 0)],
        };
        let side = sides.into_iter().find(|(from, to)| to - from >= width);
        if let (Some((from, _)), false) = (side, phase.name.is_empty()) {
            self.put(canvas, from, y, &name, name_style);
        }
    }

    /// The input of each column from `y` down, `top` a minute the
    /// highest. The Now line keeps its column.
    fn draw_input(&self, canvas: &mut Canvas, y: usize, rows: usize, columns: &Columns, top: f64) {
        let styles = &self.view.styles;
        let now = self.now.and_then(|now| self.column(now));
        for (x, (&new, &cached)) in columns.new.iter().zip(&columns.cached).enumerate() {
            let x = self.chart + x;
            if now == Some(x) {
                continue;
            }
            let cells = |tokens: f64| tokens / top * rows as f64;
            let eighths = ((cells(new) * 8.0).round() as usize).max(usize::from(new > 0.0));
            let height = cells(new + cached).round() as usize;
            for row in 0..rows {
                let y = y + rows - 1 - row;
                match eighths.saturating_sub(row * 8) {
                    0 if row < height => canvas.put(x, y, "░", styles.muted),
                    0 => {}
                    part => canvas.put(x, y, EIGHTHS[part.min(8) - 1], styles.accent),
                }
            }
        }
    }

    /// What is left out of a run's lane, right of now, or why it failed.
    fn draw_beside_input(&self, canvas: &mut Canvas, y: usize, run: &RunBlock) {
        let styles = &self.view.styles;
        let (from, text, style) = match run.state {
            RunState::Running | RunState::Waits | RunState::Paused => {
                let rarer = run.header.history_eta_rarer.iter();
                let texts: Vec<String> = rarer
                    .map(|phase| {
                        format!(
                            "+{} if {} runs ({} of {})",
                            format::format_usual_time(phase.usual_s),
                            phase.name,
                            phase.worked_runs,
                            phase.runs
                        )
                    })
                    .collect();
                (self.now.map(|now| now + 2), texts.join(", "), styles.muted)
            }
            RunState::Failed => {
                let step = run.failed.iter().find(|step| !step.handled);
                let error = step.and_then(|step| Some((step, step.error.as_deref()?)));
                let text = error.map(|(step, error)| failure_text(&step.name, error));
                let end = run
                    .clock
                    .as_ref()
                    .map(|clock| self.grid.cell(clock.end_s()));
                let text = text.unwrap_or_default();
                let from = end.map(|end| label_cell(end, display_width(&text), self.now));
                (from, text, styles.text)
            }
            RunState::Ended => return,
        };
        if let Some(from) = from.filter(|from| *from >= 0) {
            let room = (self.grid.width as i64 - from).max(0) as usize;
            if room > 1 {
                self.put(canvas, from, y, &cut(&text, room), style);
            }
        }
    }

    /// The failures a run went on after, each where it happened, named
    /// on the side that has room.
    fn draw_handled(&self, canvas: &mut Canvas, y: usize, run: &RunBlock) {
        let styles = &self.view.styles;
        let mut marks: Vec<(i64, String)> = failures(run, true)
            .map(|(at_s, step)| {
                let place = step.place.rsplit(" › ").next().unwrap_or(&step.place);
                (self.grid.cell(at_s), format!("{place} failed, handled"))
            })
            .collect();
        marks.sort_by_key(|(cell, _)| *cell);
        let warning = Style::default().fg(self.view.ctx.theme.status_failed_handled);
        let mut free_from = 0;
        for (nth, (cell, text)) in marks.iter().enumerate() {
            let width = display_width(text) as i64;
            let mark = marks.get(nth + 1).map_or(i64::MAX, |(next, _)| *next);
            let line = self.now.filter(|now| now > cell).unwrap_or(i64::MAX);
            let until = mark.min(line).min(self.grid.width as i64 + 1);
            let after = cell + 2;
            let before = cell - 1 - width;
            if *cell >= -1 && after + width < until {
                self.put(canvas, after, y, text, styles.text);
                free_from = after + width + 1;
            } else {
                if *cell <= self.grid.width as i64 && before >= free_from {
                    self.put(canvas, before, y, text, styles.text);
                }
                free_from = cell + 2;
            }
            if self.now != Some(*cell) {
                self.put(canvas, *cell, y, "✗", warning);
            }
        }
    }

    /// All runs' input together, from the heading at `y` down.
    fn draw_all_runs(&self, canvas: &mut Canvas, y: usize, runs: &[&RunBlock], folded: &Fold) {
        let clocks = runs.iter().filter_map(|run| run.clock.as_ref());
        let columns = self.grid.input(clocks);
        let peak = columns.peak();
        let rule = |says: &str| self.view.group_rule("all runs", says);
        let peak_text = peak.map(|(rate, middle_s)| {
            let at = self.clock(self.grid.from_s + middle_s - columns.column_s / 2.0);
            let rate = format::format_tokens(rate.round() as u64);
            format!("peak {rate}/min at {at}")
        });
        let rule = match peak_text {
            None => rule("input per minute"),
            Some(peak) => {
                let whole = rule(&format!("input per minute · {peak}"));
                let fits = whole.width() <= self.view.width;
                if fits { whole } else { rule(&peak) }
            }
        };
        let spans = rule.spans.into_iter();
        let spans: Spans = spans.map(|s| (s.content.into_owned(), s.style)).collect();
        canvas.put_all(0, y, &spans);
        let rows = folded.chart;
        if rows == 0 {
            return;
        }
        let y = y + 1;
        let top = round_top(peak.map_or(0.0, |(rate, _)| rate).max(100.0));
        self.draw_input(canvas, y, rows, &columns, top);
        let parts = if rows >= 16 { 4 } else { 2 };
        let label = |canvas: &mut Canvas, y: usize, text: &str| {
            let x = (self.chart - 1).saturating_sub(text.len());
            canvas.put(x, y, text, self.view.styles.muted);
        };
        for part in 1..=parts {
            let text = crate::spending_view::scale_label(top * part as f64 / parts as f64);
            label(canvas, y + rows - rows * part / parts, &text);
        }
        label(canvas, y + rows, "0");
        self.draw_now(canvas, y, rows);
        self.draw_axis(canvas, y + rows);
        self.draw_times(canvas, y + rows + 1);
    }
}

#[cfg(test)]
mod tests {
    use crate::keys::RunsState;
    use crate::runs_screen::draw_runs_list;
    use crate::theme::{Theme, ThemeName};
    use crate::tui::DrawCtx;
    use oscilloscope_core::clock::{ClockPhase, RunClock};
    use oscilloscope_core::format::ClockZone;
    use oscilloscope_core::model::{ProcessState, RunModel, StatusKind};
    use oscilloscope_core::phase::{PhaseUsual, RarerPhase};
    use oscilloscope_core::plan::PlanTree;
    use oscilloscope_core::render::RowKind;
    use oscilloscope_core::runs::{FailedStep, RunBlock, RunState, RunsScreen};
    use oscilloscope_core::spending::InputSpan;
    use oscilloscope_core::track::{Phase, Track};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::layout::Rect;

    /// `2026-01-01T00:00:00Z`, when every run here starts.
    const START_S: f64 = 1_767_225_600.0;

    fn ts(after_s: f64) -> String {
        let at = chrono::DateTime::from_timestamp_millis(((START_S + after_s) * 1000.0) as i64);
        at.unwrap().to_rfc3339()
    }

    /// A run in its only phase, `phase`, that usually takes 100 s.
    fn run(name: &str, state: RunState, phase: &str) -> RunBlock {
        let mut header = oscilloscope_core::render::build(
            "run.yml",
            "cof",
            &PlanTree::empty(),
            &mut RunModel::new(),
            None,
            ProcessState::Running,
            0.0,
            &ts(0.0),
            &[],
        )
        .header;
        header.history_eta_ts = Some(ts(100.0));
        header.history_phases = std::sync::Arc::new(vec![PhaseUsual {
            name: phase.to_string(),
            usual_s: Some(100.0),
            range_s: None,
            usual_tokens: None,
            usual_cost_usd: None,
            worked_runs: 10,
            runs: 10,
        }]);
        let status = match state {
            RunState::Running => StatusKind::Running,
            RunState::Waits | RunState::Paused => StatusKind::Asks,
            RunState::Ended => StatusKind::Done,
            RunState::Failed => StatusKind::Failed,
        };
        let running = state == RunState::Running;
        let track = Track {
            phases: vec![Phase {
                path: format!("prime.{phase}"),
                name: phase.to_string(),
                kind: RowKind::Tool,
                status,
                time_s: Some(1.0),
                tokens: None,
                usual: None,
                description: None,
                hangers: Vec::new().into(),
            }],
            ..Track::default()
        };
        let ended_s = if running { 100.0 } else { 40.0 };
        RunBlock {
            is_only_asking: false,
            key: name.to_string(),
            name: name.to_string(),
            document: "run.yml".to_string(),
            state,
            header,
            started_at: Some(ts(0.0)),
            ended_at: (!running).then(|| ts(ended_s)),
            track,
            failed: Vec::new(),
            said: None,
            last_finished: None,
            clock: Some(RunClock {
                start_s: START_S,
                phases: vec![ClockPhase {
                    name: phase.to_string(),
                    status,
                    start_s: START_S,
                    ran_until_s: Some(START_S + if running { 1.0 } else { ended_s }),
                    end_s: START_S + ended_s,
                }],
                waits: Vec::new(),
                input: Vec::new(),
            }),
        }
    }

    /// The pane's rows `now_s` after the runs' start.
    fn rows(runs: Vec<RunBlock>, now_s: f64, cursor: usize, size: (u16, u16)) -> Vec<Vec<char>> {
        rows_in_zone(&hours_ahead(0), runs, now_s, cursor, size)
    }

    fn hours_ahead(of_utc: i32) -> chrono::FixedOffset {
        chrono::FixedOffset::east_opt(of_utc * 3600).unwrap()
    }

    fn rows_in_zone(
        zone: &dyn ClockZone,
        runs: Vec<RunBlock>,
        now_s: f64,
        cursor: usize,
        size: (u16, u16),
    ) -> Vec<Vec<char>> {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone,
            no_animation: true,
        };
        let state = RunsState {
            clock: true,
            cursor,
            ..RunsState::default()
        };
        let screen = RunsScreen::new(runs, Vec::new());
        let (width, height) = size;
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let area = Rect::new(0, 0, width, height);
        terminal
            .draw(|f| draw_runs_list(f, area, &screen, &state, &ts(now_s), &ctx))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let cell = |x, y| buffer[(x, y)].symbol().chars().next().unwrap();
        let row = |y| (0..width).map(|x| cell(x, y)).collect();
        (0..height).map(row).collect()
    }

    fn text(row: &[char]) -> String {
        row.iter().collect()
    }

    /// A run that starts `from_s` after the others and is a minute old.
    fn later(from_s: f64) -> RunBlock {
        let mut run = run("later", RunState::Running, "build");
        let clock = run.clock.as_mut().unwrap();
        clock.start_s += from_s;
        clock.phases[0].start_s += from_s;
        clock.phases[0].ran_until_s = Some(clock.start_s + 60.0);
        clock.phases[0].end_s += from_s;
        run
    }

    /// The times over the axis, of a run that ended 40 s after its start
    /// and one that starts `days` later.
    fn times_over(days: f64, zone: &dyn ClockZone, width: u16) -> String {
        let from_s = days * 86_400.0;
        let runs = vec![run("earlier", RunState::Ended, "build"), later(from_s)];
        let rows = rows_in_zone(zone, runs, from_s + 60.0, 0, (width, 24));
        let times = text(&rows[AXIS - 1]);
        times.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// The earlier run starts at midnight UTC on January 1st.
    #[test]
    fn a_tick_at_midnight_is_its_date_and_a_time_on_a_new_day_has_it_too() {
        let utc = hours_ahead(0);
        let within_a_day = "06:00:00 08:00:00 10:00:00 12:00:00 14:00:00 Now 17:01:00";
        assert_eq!(times_over(0.5, &hours_ahead(5), 120), within_a_day);
        let two_days = "Jan 1 08:00:00 16:00:00 Jan 2 08:00:00 16:00:00 Jan 3 Now 04:49:00";
        assert_eq!(times_over(2.2, &utc, 150), two_days);
        // `Now` covers the tick at midnight after it.
        let behind = "Dec 31 20:00:00 Jan 1 04:00:00 08:00:00 12:00:00 16:00:00 20:00:00";
        let after = "Now 23:49:00 Jan 2 04:00:00";
        assert_eq!(
            times_over(1.2, &hours_ahead(-5), 187),
            format!("{behind} {after}")
        );
        // Days apart, every tick is a day.
        let days = "Jan 1 Jan 2 Jan 3 Jan 4 Jan 5 Jan 6 Now 00:01:00 Jan 9 Jan 10";
        assert_eq!(times_over(6.0, &utc, 150), days);
    }

    #[test]
    fn a_date_in_front_of_the_first_time_gives_way_to_the_next_day() {
        // Twelve columns from 22:00 to midnight.
        let times =
            "22:00:00 Jan 1 02:00:00 04:00:00 06:00:00 08:00:00 10:00:00 Now 11:53:48 14:00:00";
        assert_eq!(times_over(0.62, &hours_ahead(-3), 150), times);
    }

    #[test]
    fn days_start_at_midnight_after_the_clock_went_back() {
        struct GoesBack;
        impl ClockZone for GoesBack {
            fn local(
                &self,
                utc: chrono::DateTime<chrono::Utc>,
            ) -> chrono::DateTime<chrono::FixedOffset> {
                let summer = (utc.timestamp() as f64) < START_S + 90_000.0;
                utc.with_timezone(&hours_ahead(i32::from(summer)))
            }
        }
        let days = "12:00:00 Jan 2 12:00:00 Jan 3 12:00:00 Jan 4 Now 07:13:00 Jan 5 12:00:00";
        assert_eq!(times_over(3.3, &GoesBack, 150), days);
    }

    #[test]
    fn a_day_long_run_at_80_columns_has_a_tick_at_noon() {
        let (from_s, now_s) = (6.0 * 3600.0, 23.0 * 3600.0);
        let mut run = run("eighteen character", RunState::Running, "build");
        let clock = run.clock.as_mut().unwrap();
        clock.start_s += from_s;
        clock.phases[0].start_s += from_s;
        clock.phases[0].ran_until_s = Some(START_S + now_s);
        clock.phases[0].end_s = START_S + now_s;
        let rows = rows(vec![run], now_s, 0, (80, 24));
        let times = text(&rows[AXIS - 1]);
        assert!(times.contains(" 12:00:00 "), "{times}");
    }

    #[test]
    fn a_run_that_ended_on_another_day_and_a_peak_there_have_their_date() {
        let mut earlier = run("earlier", RunState::Ended, "build");
        // Less than half a millisecond ahead of the next second.
        earlier.ended_at = Some("2026-01-01T00:00:40.999700+00:00".to_string());
        earlier.clock.as_mut().unwrap().input = vec![InputSpan {
            start_s: 0.0,
            end_s: 40.0,
            new: 600.0,
            cached: 0.0,
        }];
        let said = |now_s: f64, width: u16| {
            let runs = vec![earlier.clone(), later(now_s - 60.0)];
            let rows = rows(runs, now_s, 0, (width, 24));
            let rows: Vec<String> = rows.iter().map(|row| text(row)).collect();
            let at = |what: &str| rows.iter().position(|row| row.contains(what)).unwrap();
            (rows[at("earlier") + 1].clone(), rows[at("peak ")].clone())
        };
        let (ended, peak) = said(3600.0, 150);
        assert!(ended.contains(" ended 00:00:40 "), "{ended}");
        assert!(peak.contains("input per minute · peak "), "{peak}");
        assert!(peak.contains("/min at 00:00:00 "), "{peak}");
        let two_days_s = 2.2 * 86_400.0;
        let (ended, peak) = said(two_days_s, 150);
        assert!(ended.contains(" ended Jan 1 00:00:40 "), "{ended}");
        assert!(peak.contains("input per minute · peak "), "{peak}");
        assert!(peak.contains("/min at Jan 1 00:00:00 "), "{peak}");
        // Where they don't fit, the words in front of them go.
        let (ended, peak) = said(two_days_s, 60);
        assert!(ended.contains("    Jan 1 00:00:40 "), "{ended}");
        assert!(peak.contains("all runs  peak "), "{peak}");
        assert!(peak.contains("/min at Jan 1 00:00:00 "), "{peak}");
    }

    /// The row of the axis, and those of the first run: its lane, and its
    /// input's first.
    const AXIS: usize = 2;
    const LANE: usize = 3;
    const BELOW_LANE: usize = 4;

    #[test]
    fn a_phases_name_is_left_of_the_now_line_or_right_of_it_and_never_under_it() {
        // Its name and the blanks beside it are wider than half its lane.
        let name = "acceptance of every region";
        let mut seen = [false; 3];
        for now_s in 1..100 {
            let run = run("Refunds", RunState::Running, name);
            let rows = rows(vec![run], f64::from(now_s), 0, (100, 20));
            let now = rows[AXIS].iter().position(|c| *c == '┃').unwrap();
            let lane = &rows[LANE];
            assert_eq!(lane[now], '┃', "{}", text(lane));
            let (left, right) = (text(&lane[..now]), text(&lane[now + 1..]));
            let named = [left.contains(name), right.contains(name)];
            if named == [false, false] {
                let lane = text(lane);
                assert!(
                    !lane.contains("accept") && !lane.contains("region"),
                    "{lane}"
                );
                let beside = text(&rows[BELOW_LANE]);
                assert!(beside.contains("acceptance"), "{beside}");
            }
            assert_ne!(named, [true, true], "{}", text(lane));
            let at = named.iter().position(|named| *named).unwrap_or(2);
            seen[at] = true;
        }
        assert_eq!(seen, [true; 3], "left, right, only in the left column");
    }

    #[test]
    fn a_phase_that_rarely_runs_is_named_right_of_now_and_has_no_lane() {
        let mut run = run("Refunds", RunState::Running, "check");
        run.header.history_eta_rarer = vec![RarerPhase {
            name: "fix".to_string(),
            usual_s: 17.0,
            worked_runs: 4,
            runs: 10,
        }];
        let rows = rows(vec![run], 20.0, 0, (100, 20));
        let now = rows[AXIS].iter().position(|c| *c == '┃').unwrap();
        assert!(!text(&rows[LANE]).contains("fix"), "{}", text(&rows[LANE]));
        let below = text(&rows[BELOW_LANE][now..]);
        assert!(below.starts_with("┃ +17s if fix runs (4 of 10)"), "{below}");
    }

    #[test]
    fn the_now_line_goes_through_every_lane_and_the_chart_and_goes_with_the_last_running_run() {
        let runs = |last| {
            let mut runs = vec![
                run("Refunds", RunState::Ended, "check"),
                run("Orders", last, "check"),
            ];
            for run in &mut runs {
                // Into the column that holds now.
                run.clock.as_mut().unwrap().input = vec![InputSpan {
                    start_s: 0.0,
                    end_s: 61.0,
                    new: 40_000.0,
                    cached: 40_000.0,
                }];
            }
            runs
        };
        let drawn = rows(runs(RunState::Running), 61.0, 0, (100, 30));
        let now = drawn[AXIS].iter().position(|c| *c == '┃').unwrap();
        assert!(!" ┃".contains(drawn[BELOW_LANE + 1][now - 1]));
        let axes: Vec<usize> = (0..drawn.len())
            .filter(|y| text(&drawn[*y]).contains('┬'))
            .collect();
        assert_eq!(axes.len(), 2, "above the lanes and below the chart");
        for (y, row) in drawn.iter().enumerate().take(axes[1] + 1).skip(AXIS) {
            if !text(row).contains("all runs") {
                assert_eq!(row[now], '┃', "row {y}: {}", text(row));
            }
        }
        for row in rows(runs(RunState::Failed), 61.0, 0, (100, 30)) {
            assert!(!row.contains(&'┃'), "{}", text(&row));
        }
    }

    #[test]
    fn a_resumed_run_shows_no_failure_from_before_its_own_start() {
        let failed = |name: &str, handled: bool, at_s: f64| FailedStep {
            name: name.to_string(),
            place: format!("check › {name}"),
            error: None,
            handled,
            failed_at: Some(ts(at_s)),
        };
        // It starts 30 s after the run above it.
        let drawn = |failures: Vec<FailedStep>| {
            let mut resumed = run("Resumed", RunState::Running, "check");
            let clock = resumed.clock.as_mut().unwrap();
            clock.start_s += 30.0;
            clock.phases[0].start_s += 30.0;
            clock.phases[0].ran_until_s = Some(clock.phases[0].start_s + 1.0);
            resumed.failed = failures;
            let runs = vec![
                run("Refunds", RunState::Running, "check"),
                resumed,
                run("Orders", RunState::Ended, "check"),
            ];
            let rows = rows(runs, 80.0, 0, (100, 40));
            let rows: Vec<String> = rows.iter().map(|row| text(row)).collect();
            rows
        };
        let without = drawn(Vec::new());
        let before = vec![failed("repo-a", true, 10.0), failed("repo-b", false, 15.0)];
        assert_eq!(drawn(before), without);

        // From its start on they are there, the handled one in a row of
        // its own.
        let since = drawn(vec![
            failed("repo-a", true, 30.0),
            failed("repo-b", false, 45.0),
        ]);
        let at = |rows: &[String], what: &str| rows.iter().position(|row| row.contains(what));
        let lane = at(&since, "Resumed").unwrap();
        assert!(since[lane].contains('✗'), "{}", since[lane]);
        assert_eq!(at(&since, "✗ repo-a failed, handled"), Some(lane + 3));
        assert_eq!(at(&since, "Orders"), Some(lane + 5));
        assert_eq!(at(&without, "Orders"), Some(lane + 4));
    }

    #[test]
    fn a_run_that_has_just_ended_leaves_the_now_line_its_column() {
        // It ended in the column that holds now, or in the one left of it.
        for (state, ended_s, wanted) in [
            (RunState::Failed, 60.5, "─┃ ✗ failed"),
            (RunState::Failed, 59.0, "─✗┃ failed"),
            (RunState::Ended, 60.5, "─┃ ok"),
            (RunState::Ended, 59.0, "─┤┃ ok"),
        ] {
            let mut ended = run("Refunds", state, "check");
            let phase = &mut ended.clock.as_mut().unwrap().phases[0];
            phase.end_s = START_S + ended_s;
            phase.ran_until_s = Some(phase.end_s);
            let runs = vec![run("Orders", RunState::Running, "check"), ended];
            let rows = rows(runs, 61.0, 0, (100, 30));
            assert!(text(&rows[0]).contains("2s per column"));
            let mut lanes = rows.iter().map(|row| text(row));
            let lane = lanes.find(|row| row.contains("Refunds")).unwrap();
            assert!(lane.trim_end().ends_with(wanted), "{wanted}: {lane}");
        }
    }

    #[test]
    fn of_twenty_runs_the_selected_one_shows_at_80x24_with_the_others_counted() {
        for selected in 0..20 {
            let runs = (0..20).map(|nth| {
                let state = if nth < 8 {
                    RunState::Running
                } else {
                    RunState::Ended
                };
                run(&format!("Run {nth:02}"), state, "check")
            });
            // Inside the pane's border, over the status line and the keys.
            let rows = rows(runs.collect(), 60.0, selected, (78, 19));
            let rows: Vec<String> = rows.iter().map(|row| text(row)).collect();
            let screen = rows.join("\n");
            let shown = rows.iter().filter(|row| row.contains("Run ")).count();
            let picked = rows.iter().filter(|row| row.contains('❯'));
            assert_eq!(picked.count(), 1, "{selected}:\n{screen}");
            let more = format!("+ {} more", 20 - shown);
            assert!(screen.contains(&more), "{selected}: {more:?} in\n{screen}");
            assert!(screen.contains("all runs"), "{selected}:\n{screen}");
            assert!(rows[18].contains("Totals"), "{selected}:\n{screen}");
        }
    }
}
