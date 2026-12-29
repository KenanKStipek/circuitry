//! Draws the Flow's timeline (`design/tui-design.md` §2.3, "Timeline
//! (`t`)", issue #941) from [`oscilloscope_core::timeline`].

use crate::flow_track::{
    Drawn, Spans, Styles, TIME_WIDTH, hanger_glyph_style, hanger_spans, spans_width, window,
};
use crate::theme::Theme;
use crate::tui::{tape_glyph, tape_glyph_style};
use oscilloscope_core::format::format_duration;
use oscilloscope_core::hangers::Hanger;
use oscilloscope_core::level::is_under;
use oscilloscope_core::model::StatusKind;
use oscilloscope_core::names::{display_width, pad_display_width, truncate_display_width};
use oscilloscope_core::questions::Wait;
use oscilloscope_core::rail::{EdgeStyle, edge_style};
use oscilloscope_core::render::RowKind;
use oscilloscope_core::timeline::{
    CallRow, Scale, Timeline, TimelineCall, TimelinePhase, fold_call_rows, words_place,
};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

/// The first row, the ticks' times and the ticks.
const HEAD_ROWS: usize = 3;
/// Between a row's name or time and what follows it.
const GAP: usize = 2;

/// The cells left of the scale: names, times and the gap after them.
fn names_width(area_width: usize) -> usize {
    match area_width {
        185.. => 50,
        98.. => 40,
        _ => 30,
    }
}

/// What the keys last did to the timeline.
pub struct View<'a> {
    /// How far cut names are moved.
    pub scroll: usize,
    pub selected: Option<&'a str>,
    /// What following selects, a lane or a call.
    pub followed: Option<&'a str>,
}

fn blank(cells: usize) -> (String, Style) {
    (" ".repeat(cells), Style::default())
}

/// Moves on to cell `to` of a row, never back.
fn pad_to(spans: &mut Spans, to: usize) {
    let used = spans_width(spans);
    if to > used {
        spans.push(blank(to - used));
    }
}

fn head_spans(scale: Scale, waits: &[Wait], room: usize, styles: &Styles, theme: &Theme) -> Spans {
    let warning = Style::default().fg(theme.warning);
    let per_cell = scale.per_cell_s;
    let per_cell = if per_cell < 0.1 {
        format!("{:.0} ms", per_cell * 1000.0)
    } else {
        format_duration(per_cell)
    };
    let short = format!("{per_cell} per column");
    let waited = waited_text(waits).map(|waited| {
        let mark = (format!("{WAIT_MARK} "), styles.secondary);
        vec![mark, (format!("{waited}   "), styles.muted)]
    });
    let waited = waited.unwrap_or_default();
    let mut whole: Spans = vec![
        blank(3),
        (
            format!("calls share a row where they fit · {short}   "),
            styles.muted,
        ),
        ("◆ ".to_string(), styles.secondary),
        ("decision  ".to_string(), styles.muted),
        ("✗ ".to_string(), warning),
        ("failed  ".to_string(), styles.muted),
        ("▲ ".to_string(), warning),
        ("warned".to_string(), styles.muted),
    ];
    let mut some = whole[..2].to_vec();
    let mut least = vec![blank(3), (format!("{short}   "), styles.muted)];
    some.extend(waited.clone());
    least.extend(waited.clone());
    whole.splice(2..2, waited);
    [whole, some, least, vec![blank(3), (short, styles.muted)]]
        .into_iter()
        .find(|spans| spans_width(spans) <= room)
        .unwrap_or_default()
}

/// Where the run waited for a person: its own time stood there.
pub const WAIT_MARK: char = '?';

/// The waits that are long enough to have a mark.
pub fn marked_waits(waits: &[Wait]) -> impl Iterator<Item = &Wait> {
    waits.iter().filter(|wait| wait.waited_s >= 1.0)
}

/// `waited 3m12s for you`
pub fn waited_text(waits: &[Wait]) -> Option<String> {
    let waited_s: f64 = marked_waits(waits).map(|wait| wait.waited_s).sum();
    (waited_s > 0.0).then(|| format!("waited {} for you", format_duration(waited_s)))
}

/// The ticks' times over the ticks, with a mark for each wait.
fn axis_rows(scale: Scale, waits: &[Wait], names: usize, styles: &Styles) -> [Spans; 2] {
    let ticks = scale.ticks();
    let mut times: Spans = Vec::new();
    for &(cell, at) in &ticks {
        let text = match at {
            0 => "0".to_string(),
            1..60 => format!("{at}s"),
            _ => format_duration(at as f64),
        };
        if cell + display_width(&text) <= scale.width {
            pad_to(&mut times, names + cell);
            times.push((text, styles.muted));
        }
    }
    let mut axis = vec!['─'; scale.width];
    for (cell, _) in ticks {
        axis[cell] = '┬';
    }
    for wait in marked_waits(waits) {
        axis[scale.cell(wait.at_s)] = WAIT_MARK;
    }
    let mut line = vec![blank(names)];
    for part in axis.chunk_by(|a, b| (*a == WAIT_MARK) == (*b == WAIT_MARK)) {
        let style = match part[0] {
            WAIT_MARK => styles.secondary,
            _ => styles.dim,
        };
        line.push((part.iter().collect(), style));
    }
    [times, line]
}

/// `✗ coverage failed  ◆ clean_first → else  +1 routine`.
fn words_spans(hangers: &[Hanger], styles: &Styles, theme: &Theme) -> Spans {
    let mut out = Spans::new();
    for (i, hanger) in hangers.iter().enumerate() {
        if i > 0 {
            out.push(("  ".to_string(), styles.muted));
        }
        out.extend(hanger_spans(hanger, styles, theme));
    }
    out
}

/// A phase's words, and the cells beside its span they get.
struct Words {
    spans: Spans,
    at: usize,
    room: usize,
}

impl Words {
    fn of(phase: &TimelinePhase, scale: Scale, styles: &Styles, theme: &Theme) -> Option<Words> {
        let (from, to) = span_cells(phase, scale)?;
        let spans = words_spans(&phase.hangers, styles, theme);
        let (at, room) = words_place((from, to), spans_width(&spans), scale.width);
        (!spans.is_empty()).then_some(Words { spans, at, room })
    }

    fn fit_beside_the_span(&self) -> bool {
        spans_width(&self.spans) <= self.room
    }

    /// For a line of their own: from the span's first cell, or as far
    /// left of it as they need.
    fn below(self, phase: &TimelinePhase, scale: Scale) -> Words {
        let from = span_cells(phase, scale).map_or(0, |(from, _)| from);
        let at = from.min(scale.width.saturating_sub(spans_width(&self.spans)));
        Words {
            at,
            room: scale.width - at,
            ..self
        }
    }

    fn cut_to_room(self) -> Spans {
        let shown = window(self.spans, 0, self.room).spans.into_iter();
        shown.map(|s| (s.content.into_owned(), s.style)).collect()
    }
}

/// The first and last cell of a phase's span.
fn span_cells(phase: &TimelinePhase, scale: Scale) -> Option<(usize, usize)> {
    let span = phase.span?;
    Some((scale.cell(span.start_s), scale.cell(span.end_s)))
}

/// A phase's `─` span with its marks, and `words` beside it, from the
/// scale's first cell.
fn span_spans(
    phase: &TimelinePhase,
    words: Option<Words>,
    scale: Scale,
    styles: &Styles,
    theme: &Theme,
) -> Spans {
    let Some((from, to)) = span_cells(phase, scale) else {
        return Spans::new();
    };
    // Two marks in one cell: a failure hides a warning, and either a
    // decision.
    let rank = |hanger: &Hanger| match hanger {
        Hanger::Failed { handled: false, .. } => 0,
        Hanger::Failed { handled: true, .. } => 1,
        Hanger::Warning { .. } => 2,
        Hanger::Else { .. } | Hanger::Routine { .. } => 3,
    };
    let mut marks: Vec<Option<&Hanger>> = vec![None; to - from + 1];
    for &(at_s, nth) in &phase.marks {
        let mark = &mut marks[scale.cell(at_s).clamp(from, to) - from];
        let hanger = &phase.hangers[nth];
        if mark.is_none_or(|other| rank(hanger) < rank(other)) {
            *mark = Some(hanger);
        }
    }
    let line = marks.into_iter().map(|mark| match mark {
        Some(hanger) => {
            let glyph = hanger.glyph().unwrap_or('◆');
            (glyph.to_string(), hanger_glyph_style(hanger, styles, theme))
        }
        None => ("─".to_string(), styles.muted),
    });
    let (words_at, words) = words.map_or((to, Spans::new()), |w| (w.at, w.cut_to_room()));
    let mut out = Spans::new();
    if words_at < from {
        pad_to(&mut out, words_at);
        out.extend(words);
        pad_to(&mut out, from);
        out.extend(line);
    } else {
        pad_to(&mut out, from);
        out.extend(line);
        if !words.is_empty() {
            pad_to(&mut out, words_at);
            out.extend(words);
        }
    }
    out
}

/// `8 at once · 9 rows`, or as much of it as `room` has.
fn overlap_text(phase: &TimelinePhase, rows: usize, room: usize) -> String {
    if phase.calls.is_empty() {
        return String::new();
    }
    let rows = format!("{rows} {}", if rows == 1 { "row" } else { "rows" });
    [format!("{} at once · {rows}", phase.at_once), rows]
        .into_iter()
        .find(|text| display_width(text) <= room)
        .unwrap_or_default()
}

fn cut_name(name: &str, room: usize) -> String {
    if display_width(name) <= room {
        return name.to_string();
    }
    let kept = truncate_display_width(name, room.saturating_sub(1));
    format!("{}⋯", kept.trim_end_matches(['⋯', '…']))
}

fn phase_spans(
    phase: &TimelinePhase,
    rows: usize,
    run_ended: bool,
    name_width: usize,
    names: usize,
    styles: &Styles,
    theme: &Theme,
) -> Spans {
    let edge = edge_style(phase.status);
    let mut name_style = styles.text.add_modifier(ratatui::style::Modifier::BOLD);
    let mut glyph_style = tape_glyph_style(RowKind::Unknown, phase.status, theme);
    let mut time = phase.time_s.map(format_duration).unwrap_or_default();
    match edge {
        EdgeStyle::Past => {}
        EdgeStyle::Live => {
            glyph_style = styles.live(phase.status);
            name_style = glyph_style;
        }
        EdgeStyle::Ahead => {
            glyph_style = styles.dim;
            name_style = if run_ended { styles.dim } else { styles.muted };
            if run_ended {
                time = "not run".to_string();
            }
        }
    }
    let time_style = match edge {
        EdgeStyle::Live => styles.text,
        EdgeStyle::Past => styles.muted,
        EdgeStyle::Ahead => styles.dim,
    };
    let name = pad_display_width(&cut_name(&phase.name, name_width), name_width);
    let mut out = vec![
        (
            format!("{} ", tape_glyph(RowKind::Unknown, phase.status)),
            glyph_style,
        ),
        (format!("{name} "), name_style),
        (format!("{time:>TIME_WIDTH$}"), time_style),
    ];
    let room = names.saturating_sub(spans_width(&out) + 2 * GAP);
    let overlap = overlap_text(phase, rows, room);
    if !overlap.is_empty() {
        out.push((format!("{:GAP$}{overlap}", ""), styles.muted));
    }
    pad_to(&mut out, names);
    out
}

/// The row's name: its longest call with that call's lane in front, and
/// how much of the name the column cuts. A cut name moves by `scroll`.
fn call_label(
    call: &TimelineCall,
    last: bool,
    names: usize,
    scroll: usize,
    styles: &Styles,
) -> (Spans, usize) {
    let joint = if last { "╚═ " } else { "╠═ " };
    let lane = call.lane.as_ref().map(|lane| format!("{lane} "));
    let name: Spans = [
        lane.map(|lane| (lane, styles.muted)),
        Some((call.name.clone(), styles.text)),
    ]
    .into_iter()
    .flatten()
    .collect();
    let room = names.saturating_sub(display_width(joint) + 1 + TIME_WIDTH + GAP);
    let cut = spans_width(&name).saturating_sub(room);
    let mut out = vec![(joint.to_string(), styles.border)];
    let shown = window(name, scroll.min(cut), room);
    out.extend(
        shown
            .spans
            .into_iter()
            .map(|s| (s.content.into_owned(), s.style)),
    );
    let time = call_time(call);
    out.push((format!(" {time}"), styles.muted));
    pad_to(&mut out, names);
    (out, cut)
}

fn call_time(call: &TimelineCall) -> String {
    match call.status {
        StatusKind::Asks => "waits".to_string(),
        _ => format_duration(call.span.end_s - call.span.start_s),
    }
}

/// A bar's text when `━ … ━` around it fits: the call's name and time,
/// else the last part of its name.
fn bar_text(call: &TimelineCall, cells: usize) -> Option<String> {
    let time = call_time(call);
    let step = call.name.rsplit(" › ").next().unwrap_or_default();
    let last_part = step.rsplit('/').next().unwrap_or_default();
    [format!("{} {time}", call.name), last_part.to_string()]
        .into_iter()
        .find(|text| !text.is_empty() && display_width(text) + 4 <= cells)
}

fn bar_style(status: StatusKind, styles: &Styles, theme: &Theme) -> Style {
    match edge_style(status) {
        EdgeStyle::Live => styles.live(status),
        _ => Style::default().fg(tape_glyph_style(RowKind::Unknown, status, theme)
            .fg
            .unwrap_or(theme.text)),
    }
}

fn bars_spans(row: &CallRow, calls: &[TimelineCall], styles: &Styles, theme: &Theme) -> Spans {
    let mut out = Spans::new();
    for bar in &row.bars {
        let call = &calls[bar.call];
        let cells = bar.to - bar.from + 1;
        let style = bar_style(call.status, styles, theme);
        pad_to(&mut out, bar.from);
        match bar_text(call, cells) {
            Some(text) => {
                let rest = cells - display_width(&text) - 3;
                out.push(("━ ".to_string(), style));
                out.push((text, styles.text));
                out.push((format!(" {}", "━".repeat(rest)), style));
            }
            None => out.push(("━".repeat(cells), style)),
        }
    }
    out
}

/// The first call of the followed lane that has a row, or the followed
/// call itself.
fn followed_call<'a>(
    phases: &[&'a TimelinePhase],
    rows: &[Vec<&CallRow>],
    followed: &str,
) -> Option<&'a str> {
    phases.iter().zip(rows).find_map(|(phase, rows)| {
        rows.iter()
            .flat_map(|row| &row.bars)
            .map(|bar| bar.call)
            .filter(|&call| is_under(followed, &phase.calls[call].path))
            .min()
            .map(|call| phase.calls[call].path.as_str())
    })
}

/// The call `↑↓` land on in a row: the selected or the `followed` one
/// when it is in it, else the one it is named after.
fn row_call(
    row: &CallRow,
    calls: &[TimelineCall],
    selected: Option<&str>,
    followed: Option<&str>,
) -> String {
    let in_row = |path: &str| row.bars.iter().any(|bar| calls[bar.call].path == path);
    [selected, followed]
        .into_iter()
        .flatten()
        .find(|path| in_row(path))
        .unwrap_or(&calls[row.longest].path)
        .to_string()
}

/// The first phase drawn when not all have a line: the selected or
/// running one is always among them.
fn first_phase(timeline: &Timeline, view: &View<'_>, room: usize) -> usize {
    let phases = &timeline.phases;
    let holds = |path: &str| phases.iter().position(|p| is_under(&p.path, path));
    let at = [view.selected, view.followed]
        .into_iter()
        .flatten()
        .find_map(holds)
        .or_else(|| {
            phases
                .iter()
                .position(|p| edge_style(p.status) == EdgeStyle::Live)
        })
        .unwrap_or(0);
    (at + 1).saturating_sub(room.max(1))
}

/// The first row, the scale, and a line per phase over its calls' rows,
/// in `area`.
pub fn draw_timeline(
    frame: &mut ratatui::Frame,
    area: Rect,
    timeline: &Timeline,
    breadcrumb: Vec<Span<'static>>,
    view: &View<'_>,
    border: ratatui::style::Color,
    theme: &Theme,
) -> Drawn {
    let styles = Styles::new(theme, border);
    // A blank cell on each side.
    let width = (area.width as usize).saturating_sub(2);
    let height = area.height as usize;
    let names = names_width(area.width as usize);
    let scale = Scale::new(timeline.length_s, width.saturating_sub(names));

    let crumb_width: usize = breadcrumb.iter().map(|s| display_width(&s.content)).sum();
    let mut first = breadcrumb;
    let head = head_spans(
        scale,
        &timeline.waits,
        (width + 1).saturating_sub(crumb_width),
        &styles,
        theme,
    );
    first.extend(
        head.into_iter()
            .map(|(text, style)| Span::styled(text, style)),
    );
    let mut lines = vec![Line::from(first)];
    let line = |spans: Spans| {
        let mut out = vec![Span::raw(" ")];
        out.extend(window(spans, 0, width).spans);
        Line::from(out)
    };
    lines.extend(axis_rows(scale, &timeline.waits, names, &styles).map(line));

    let room = height.saturating_sub(HEAD_ROWS);
    let from = first_phase(timeline, view, room);
    let phases: Vec<&TimelinePhase> = timeline.phases.iter().skip(from).take(room).collect();
    let packed = timeline.call_rows(scale);
    let mut spare = room - phases.len();
    // Words with no room beside their span take a row before any call.
    let words: Vec<(Option<Words>, Option<Words>)> = phases
        .iter()
        .map(|phase| match Words::of(phase, scale, &styles, theme) {
            Some(words) if !words.fit_beside_the_span() && spare > 0 => {
                spare -= 1;
                (None, Some(words.below(phase, scale)))
            }
            words => (words, None),
        })
        .collect();
    let packed = fold_call_rows(&packed[from..from + phases.len()], spare);

    let followed = view
        .followed
        .and_then(|path| followed_call(&phases, &packed, path));

    let name_width = timeline
        .phases
        .iter()
        .map(|phase| display_width(&phase.name))
        .max()
        .unwrap_or(0)
        .min(names - 2 - 1 - TIME_WIDTH - GAP);
    let mut max_scroll = 0;
    let mut selectable = Vec::new();
    for ((phase, rows), (beside, below)) in phases.iter().zip(&packed).zip(words) {
        let mut spans = phase_spans(
            phase,
            rows.len(),
            timeline.run_ended,
            name_width,
            names,
            &styles,
            theme,
        );
        spans.extend(span_spans(phase, beside, scale, &styles, theme));
        lines.push(line(spans));
        if let Some(words) = below {
            let joint = if rows.is_empty() { "" } else { "║" };
            let mut spans = vec![(joint.to_string(), styles.border)];
            pad_to(&mut spans, names + words.at);
            spans.extend(words.cut_to_room());
            lines.push(line(spans));
        }
        for (at, row) in rows.iter().enumerate() {
            let named = &phase.calls[row.longest];
            let last = at + 1 == rows.len();
            let (mut spans, cut) = call_label(named, last, names, view.scroll, &styles);
            max_scroll = max_scroll.max(cut);
            spans.extend(bars_spans(row, &phase.calls, &styles, theme));
            lines.push(line(spans));
            selectable.push(row_call(row, &phase.calls, view.selected, followed));
        }
    }
    lines.truncate(height);
    frame.render_widget(Paragraph::new(lines), area);
    Drawn {
        max_scroll,
        stations: timeline.phases.iter().map(|p| p.path.clone()).collect(),
        rows: selectable,
        followed: followed.map(str::to_string),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeName;
    use oscilloscope_core::timeline::{Span as Time, pack_calls};

    fn call(name: &str, start_s: f64, end_s: f64) -> TimelineCall {
        TimelineCall {
            path: format!("prime.fan.{name}"),
            name: name.to_string(),
            lane: None,
            status: StatusKind::Done,
            span: Time { start_s, end_s },
        }
    }

    fn phase(name: &str, start_s: f64, end_s: f64) -> TimelinePhase {
        TimelinePhase {
            path: format!("prime.{name}"),
            name: name.to_string(),
            status: StatusKind::Done,
            time_s: Some(end_s - start_s),
            span: Some(Time { start_s, end_s }),
            clock_span: None,
            hangers: [].into(),
            marks: Vec::new(),
            at_once: 1,
            calls: Vec::new(),
        }
    }

    fn timeline(phases: Vec<TimelinePhase>) -> Timeline {
        Timeline::new(68.0, true, phases)
    }

    const NOTHING: View<'static> = View {
        scroll: 0,
        selected: None,
        followed: None,
    };

    /// Drawn 100 cells wide: 40 for the names, 58 for the scale.
    fn drawn(timeline: &Timeline, view: &View<'_>, height: u16) -> (Vec<String>, Drawn) {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, height)).unwrap();
        let mut out = None;
        terminal
            .draw(|f| {
                let crumb = vec![Span::raw(" run › timeline")];
                let area = f.area();
                out = Some(draw_timeline(
                    f,
                    area,
                    timeline,
                    crumb,
                    view,
                    theme.border,
                    &theme,
                ));
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let row = |y: u16| -> String {
            let cells = (0..100).map(|x| buffer[(x, y)].symbol());
            cells.collect::<String>().trim_end().to_string()
        };
        ((0..height).map(row).collect(), out.unwrap())
    }

    #[test]
    fn a_bar_with_room_carries_its_calls_name_and_time_else_the_names_last_part() {
        let list = call("ui/orders/list.ts", 0.0, 11.4);
        assert_eq!(
            bar_text(&list, 27).as_deref(),
            Some("ui/orders/list.ts 11.4s")
        );
        assert_eq!(bar_text(&list, 26).as_deref(), Some("list.ts"));
        assert_eq!(bar_text(&list, 11).as_deref(), Some("list.ts"));
        assert_eq!(bar_text(&list, 10), None);
        let step = call("pass 2 › check", 0.0, 3.0);
        assert_eq!(bar_text(&step, 9).as_deref(), Some("check"));
    }

    #[test]
    fn a_bar_with_text_keeps_its_length() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let styles = Styles::new(&theme, theme.border);
        let calls = [call("lint", 0.0, 20.0)];
        let rows = pack_calls(&calls, Scale::new(100.0, 100));
        let text: String = bars_spans(&rows[0], &calls, &styles, &theme)
            .into_iter()
            .map(|(text, _)| text)
            .collect();
        assert_eq!(text, "━ lint 20.0s ━━━━━━");
        assert_eq!(display_width(&text), rows[0].bars[0].to + 1);
    }

    #[test]
    fn a_phase_counts_the_rows_shown_and_a_waiting_one_has_no_span() {
        let mut fan = phase("fan", 0.0, 58.0);
        fan.at_once = 3;
        fan.calls = vec![
            call("long", 0.0, 58.0),
            call("short", 0.0, 9.0),
            call("mid", 0.0, 30.0),
        ];
        let mut after = phase("after", 0.0, 0.0);
        (after.status, after.span, after.time_s) = (StatusKind::Pending, None, None);
        let mut timeline = timeline(vec![fan, after]);
        timeline.length_s = 58.0;
        let (rows, _) = drawn(&timeline, &NOTHING, 8);
        assert!(
            rows[3].starts_with(" ✓ fan      58.0s  3 at once · 3 rows"),
            "{}",
            rows[3]
        );
        assert_eq!(rows[7], " · after  not run");
        let (rows, list) = drawn(&timeline, &NOTHING, 7);
        assert!(rows[3].contains("  3 at once · 2 rows "), "{}", rows[3]);
        assert!(rows[4].starts_with(" ╠═ long 58.0s "), "{}", rows[4]);
        assert!(rows[5].starts_with(" ╚═ mid 30.0s "), "{}", rows[5]);
        assert_eq!(list.rows, ["prime.fan.long", "prime.fan.mid"]);
        assert_eq!(list.stations, ["prime.fan", "prime.after"]);
    }

    /// A row gives the keys the selected call, else the followed one,
    /// when either is one of its own.
    #[test]
    fn up_and_down_start_from_the_selected_call_wherever_it_is_in_its_row() {
        let mut fan = phase("fan", 0.0, 58.0);
        fan.at_once = 2;
        fan.calls = vec![
            call("long", 0.0, 30.0),
            call("other", 0.0, 58.0),
            call("next", 30.0, 40.0),
        ];
        let timeline = timeline(vec![fan]);
        let rows = |selected, followed| {
            let view = View {
                scroll: 0,
                selected,
                followed,
            };
            drawn(&timeline, &view, 8).1.rows
        };
        assert_eq!(rows(None, None), ["prime.fan.long", "prime.fan.other"]);
        let next = Some("prime.fan.next");
        assert_eq!(rows(next, None), ["prime.fan.next", "prime.fan.other"]);
        assert_eq!(rows(None, next), ["prime.fan.next", "prime.fan.other"]);
    }

    /// A lane has no row of its own here: its first call that has one
    /// stands for it, though a row above holds a later one.
    #[test]
    fn a_followed_lane_is_its_first_call_with_a_row() {
        let mut fan = phase("fan", 0.0, 58.0);
        fan.at_once = 3;
        fan.calls = vec![
            call("a.one", 0.0, 9.0),
            call("b.one", 0.0, 9.0),
            call("c.one", 0.0, 58.0),
            call("b.two", 9.0, 50.0),
            call("a.two", 9.0, 20.0),
        ];
        let timeline = timeline(vec![fan]);
        let followed = |path, height| {
            let view = View {
                followed: Some(path),
                ..NOTHING
            };
            let list = drawn(&timeline, &view, height).1;
            (list.rows, list.followed)
        };
        let (rows, first) = followed("prime.fan.b", 9);
        assert_eq!(
            rows,
            ["prime.fan.b.two", "prime.fan.b.one", "prime.fan.c.one"]
        );
        assert_eq!(first.as_deref(), Some("prime.fan.b.one"));
        // The row of its first call has folded away.
        let (rows, first) = followed("prime.fan.b", 6);
        assert_eq!(rows, ["prime.fan.b.two", "prime.fan.c.one"]);
        assert_eq!(first.as_deref(), Some("prime.fan.b.two"));
        assert_eq!(followed("prime.other", 9).1, None);
    }

    #[test]
    fn a_cut_name_scrolls_in_its_column_and_the_bars_stay() {
        let name = "a/directory/with_a_long/name.ts";
        let mut fan = phase("fan", 0.0, 58.0);
        fan.at_once = 2;
        fan.calls = vec![call(name, 0.0, 9.0), call("b", 0.0, 58.0)];
        let timeline = timeline(vec![fan]);
        let scrolled = |scroll| {
            let view = View { scroll, ..NOTHING };
            drawn(&timeline, &view, 8)
        };
        let (rows, list) = scrolled(0);
        assert_eq!(list.max_scroll, 5);
        assert!(
            rows[4].starts_with(" ╠═ a/directory/with_a_long/n⋯ 9.0s"),
            "{}",
            rows[4]
        );
        let (moved, _) = scrolled(10);
        assert!(
            moved[4].starts_with(" ╠═ ectory/with_a_long/name.ts 9.0s"),
            "{}",
            moved[4]
        );
        let bar = |row: &str| row.chars().position(|c| c == '━');
        assert_eq!(bar(&rows[4]), bar(&moved[4]));
        assert_eq!(rows[5], moved[5]);
    }

    #[test]
    fn the_words_stand_left_of_a_span_that_ends_with_the_run() {
        let hold = || Hanger::Else {
            name: "hold".to_string(),
            times: vec![None],
        };
        let mut early = phase("early", 0.0, 10.0);
        early.hangers = [hold()].into();
        early.marks = vec![(0.0, 0)];
        let mut late = phase("late", 50.0, 68.0);
        late.hangers = [hold()].into();
        late.marks = vec![(68.0, 0)];
        let (rows, _) = drawn(&timeline(vec![early, late]), &NOTHING, 6);
        assert!(
            rows[3].ends_with("  ◆──────── ◆ hold → else"),
            "{}",
            rows[3]
        );
        assert!(
            rows[4].ends_with("  ◆ hold → else ───────────────◆"),
            "{}",
            rows[4]
        );
    }

    /// A phase that fills the scale has its words on a line of its own,
    /// above its calls, and so has one with too few cells on each side.
    #[test]
    fn words_with_no_room_beside_the_span_are_on_the_line_below() {
        let failed = |name: &str| Hanger::Failed {
            name: name.to_string(),
            handled: false,
            times: vec![None],
        };
        let mut only = phase("only", 0.0, 68.0);
        only.hangers = [failed("coverage")].into();
        only.marks = vec![(68.0, 0)];
        let row = |cells: usize, text: &str| format!("{}{text}", " ".repeat(cells));
        let (rows, _) = drawn(&timeline(vec![only.clone()]), &NOTHING, 6);
        assert!(rows[3].ends_with(&format!("  {}✗", "─".repeat(57))));
        assert_eq!(rows[4], row(41, "✗ coverage failed"));

        only.at_once = 2;
        only.calls = vec![call("long", 0.0, 68.0), call("short", 0.0, 9.0)];
        let mut late = phase("late", 14.0, 60.0);
        late.hangers = [failed("a_name_of_twenty_one")].into();
        late.marks = vec![(60.0, 0)];
        let both = timeline(vec![only, late]);
        let (rows, _) = drawn(&both, &NOTHING, 9);
        assert_eq!(rows[4], format!(" ║{}", row(39, "✗ coverage failed")));
        assert!(rows[5].starts_with(" ╠═ long"), "{}", rows[5]);
        assert!(rows[6].starts_with(" ╚═ short"), "{}", rows[6]);
        assert!(rows[7].starts_with(" ✓ late"), "{}", rows[7]);
        // Cell 11 of the scale, where its span starts.
        assert_eq!(rows[8], row(41 + 11, "✗ a_name_of_twenty_one failed"));

        // The calls' rows go first, then the lower phase's words, which
        // are cut beside its span.
        let (rows, list) = drawn(&both, &NOTHING, 6);
        assert_eq!(list.rows, Vec::<String>::new());
        assert_eq!(rows[4], row(41, "✗ coverage failed"));
        assert!(rows[5].contains("✗ a_name_⋯ ─"), "{}", rows[5]);
    }

    #[test]
    fn with_more_phases_than_rows_the_selected_one_is_drawn() {
        let names = ["a", "b", "c", "d", "e"];
        let phases = names.iter().map(|n| phase(n, 0.0, 9.0)).collect();
        let timeline = timeline(phases);
        let shown = |selected| {
            let view = View {
                selected,
                ..NOTHING
            };
            let (rows, _) = drawn(&timeline, &view, 5);
            rows[3..]
                .iter()
                .map(|r| r.chars().nth(3).unwrap())
                .collect::<String>()
        };
        assert_eq!(shown(None), "ab");
        assert_eq!(shown(Some("prime.d.call")), "cd");
        assert_eq!(shown(Some("prime.e")), "de");
    }
}
