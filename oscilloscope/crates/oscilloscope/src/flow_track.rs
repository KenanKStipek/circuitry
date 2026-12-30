//! Draws the Flow's track and the running phase below it
//! (`design/tui-design.md` §2.3, issue #941) from
//! [`oscilloscope_core::track`].

use crate::tape_record::ahead_spans;
use crate::theme::Theme;
use crate::tui::{tape_glyph, tape_glyph_style};
use oscilloscope_core::format::{
    ClockZone, format_about_usual_time, format_clock_time, format_duration, format_tokens,
    format_usual_range,
};
use oscilloscope_core::hangers::Hanger;
use oscilloscope_core::model::StatusKind;
use oscilloscope_core::names::{display_width, pad_display_width, truncate_display_width};
use oscilloscope_core::phase::PhaseUsual;
use oscilloscope_core::rail::{Detail, EdgeStyle, Headline, Station, edge_style};
use oscilloscope_core::record::{AheadPhase, cut_to};
use oscilloscope_core::render::RowKind;
use oscilloscope_core::silence::is_row_text;
use oscilloscope_core::track::{
    Doing, LoneAgent, OpenRow, Opened, Phase, Shown, Track, fit_rows, going_text, rows_wanted,
    running_rows_fit,
};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

/// The cells a row's time takes, right-aligned after its name.
pub(crate) const TIME_WIDTH: usize = 8;
const JOIN: &str = "── ";
/// The cells the names of a lone agent's fields take.
const FIELD_WIDTH: usize = 9;

pub(crate) struct Styles {
    pub(crate) text: Style,
    pub(crate) muted: Style,
    pub(crate) dim: Style,
    pub(crate) border: Style,
    pub(crate) accent: Style,
    pub(crate) secondary: Style,
}

impl Styles {
    pub(crate) fn new(theme: &Theme, border: ratatui::style::Color) -> Self {
        let fg = |color| Style::default().fg(color);
        Styles {
            text: fg(theme.text),
            muted: fg(theme.fg_muted),
            dim: fg(theme.dim),
            border: fg(border),
            accent: fg(theme.accent_primary).add_modifier(Modifier::BOLD),
            secondary: fg(theme.accent_secondary).add_modifier(Modifier::BOLD),
        }
    }

    /// Of something that goes on: a step at work, or one that waits for a person.
    pub(crate) fn live(&self, status: StatusKind) -> Style {
        match status {
            StatusKind::Asks => self.secondary,
            _ => self.accent,
        }
    }
}

/// One station: its glyph and whole name over two lines of figures.
struct Stop {
    /// What `←→` select here; `End` has none.
    path: Option<String>,
    glyph: char,
    name: String,
    lines: [String; 2],
    width: usize,
    join: Style,
    glyph_style: Style,
    name_style: Style,
    line_style: Style,
    running: bool,
    /// What hangs from it, one text each.
    hangers: Vec<Spans>,
}

fn stop(glyph: char, name: &str, lines: [String; 2]) -> Stop {
    let width = (2 + display_width(name))
        .max(display_width(&lines[0]))
        .max(display_width(&lines[1]));
    Stop {
        path: None,
        glyph,
        name: name.to_string(),
        lines,
        width,
        join: Style::default(),
        glyph_style: Style::default(),
        name_style: Style::default(),
        line_style: Style::default(),
        running: false,
        hangers: Vec::new(),
    }
}

fn edge_stop(station: &Station, styles: &Styles, reached: bool) -> Stop {
    let headline = match &station.headline {
        Headline::Clock(text) | Headline::Text(text) => text.clone(),
        _ => String::new(),
    };
    let detail = match &station.detail {
        Detail::Engine(text) | Detail::Text(text) => text.clone(),
        _ => String::new(),
    };
    Stop {
        join: if reached { styles.muted } else { styles.dim },
        glyph_style: styles.muted,
        name_style: if reached { styles.text } else { styles.muted },
        line_style: styles.muted,
        ..stop('■', &station.name, [headline, detail])
    }
}

/// The two lines under a phase that runs or waits.
fn usual_lines(phase: &Phase, run_ended: bool) -> [String; 2] {
    let usual = phase.usual.as_ref().filter(|_| !run_ended);
    let time = usual
        .and_then(|u| u.usual_s)
        .map(format_about_usual_time)
        .unwrap_or_default();
    if phase.status == StatusKind::Asks {
        return ["waits".to_string(), String::new()];
    }
    if edge_style(phase.status) == EdgeStyle::Live {
        let of = if time.is_empty() {
            time
        } else {
            format!("of {time}")
        };
        return [phase.time_s.map(format_duration).unwrap_or_default(), of];
    }
    // A skipped phase isn't waiting for anything.
    if phase.status != StatusKind::Pending {
        return Default::default();
    }
    let runs = usual
        .filter(|u| u.worked_runs < u.runs)
        .map(PhaseUsual::runs_text)
        .unwrap_or_default();
    [time, runs]
}

/// The track's rows of stations, each no wider than `width`. Only the
/// Flow has `Start` and `End`, where there is room, and what hangs from
/// a phase besides its failures.
fn track_rows(
    track: &Track,
    on_flow: bool,
    width: usize,
    styles: &Styles,
    theme: &Theme,
) -> Vec<Vec<Stop>> {
    let mut stops: Vec<Stop> = track
        .phases
        .iter()
        .map(|phase| {
            let lines = if edge_style(phase.status) == EdgeStyle::Past {
                [
                    phase.time_s.map(format_duration).unwrap_or_default(),
                    phase.tokens.map(format_tokens).unwrap_or_default(),
                ]
            } else {
                usual_lines(phase, track.run_ended)
            };
            let glyph = tape_glyph(RowKind::Unknown, phase.status);
            let base = stop(glyph, &phase.name, lines);
            match edge_style(phase.status) {
                EdgeStyle::Past => Stop {
                    join: styles.muted,
                    glyph_style: tape_glyph_style(RowKind::Unknown, phase.status, theme),
                    name_style: styles.text,
                    line_style: styles.muted,
                    ..base
                },
                EdgeStyle::Live => Stop {
                    join: styles.live(phase.status),
                    glyph_style: styles.live(phase.status),
                    name_style: styles.live(phase.status),
                    line_style: styles.text,
                    running: true,
                    ..base
                },
                EdgeStyle::Ahead if track.run_ended => Stop {
                    join: styles.dim,
                    glyph_style: styles.dim,
                    name_style: styles.dim,
                    line_style: styles.dim,
                    ..stop(glyph, &phase.name, ["not run".to_string(), String::new()])
                },
                EdgeStyle::Ahead => Stop {
                    join: styles.dim,
                    glyph_style: styles.dim,
                    name_style: styles.muted,
                    line_style: styles.muted,
                    ..base
                },
            }
        })
        .collect();
    for (stop, phase) in stops.iter_mut().zip(&track.phases) {
        stop.path = Some(phase.path.clone());
        stop.hangers = phase
            .hangers
            .iter()
            .filter(|h| on_flow || matches!(h, Hanger::Failed { .. }))
            .map(|h| hanger_spans(h, styles, theme))
            .collect();
    }
    let total = |stops: &[Stop]| {
        stops.iter().map(|s| s.width + 1).sum::<usize>() + 3 * stops.len().saturating_sub(1)
    };
    if let Some((start, end)) = track.edges.as_ref().filter(|_| on_flow) {
        let edges = [
            edge_stop(start, styles, true),
            edge_stop(end, styles, track.run_ended),
        ];
        if total(&stops) + total(&edges) + 3 <= width + 1 {
            let [mut start_stop, end] = edges;
            start_stop.path = Some(start.path.clone());
            stops.insert(0, start_stop);
            stops.push(end);
        }
    }
    let mut rows: Vec<Vec<Stop>> = vec![Vec::new()];
    for next in stops {
        let row = rows.last_mut().expect("starts with one row");
        if !row.is_empty() && total(row) + 3 + next.width > width {
            rows.push(vec![next]);
        } else {
            row.push(next);
        }
    }
    rows
}

/// Where each station of a row starts.
fn starts(row: &[Stop]) -> Vec<usize> {
    let mut x = 0;
    row.iter()
        .map(|s| {
            let at = x;
            x += s.width + 1 + 3;
            at
        })
        .collect()
}

pub(crate) type Spans = Vec<(String, Style)>;

fn station_lines(row: &[Stop], styles: &Styles) -> [Spans; 3] {
    let mut out: [Spans; 3] = Default::default();
    for (i, s) in row.iter().enumerate() {
        if i > 0 {
            out[0].push((JOIN.to_string(), s.join));
            out[1].push(("   ".to_string(), s.join));
            out[2].push(("   ".to_string(), s.join));
        }
        out[0].push((format!("{} ", s.glyph), s.glyph_style));
        out[0].push((pad_display_width(&s.name, s.width - 1), s.name_style));
        for (line, text) in s.lines.iter().enumerate() {
            let style = if line == 0 {
                s.line_style
            } else {
                styles.muted
            };
            out[line + 1].push((pad_display_width(text, s.width + 1), style));
        }
    }
    out
}

/// The style of a hanger's glyph. Only a failure's says whether it was
/// handled.
pub(crate) fn hanger_glyph_style(hanger: &Hanger, styles: &Styles, theme: &Theme) -> Style {
    let failure = |status| tape_glyph_style(RowKind::Unknown, status, theme);
    match hanger {
        Hanger::Failed { handled: false, .. } => failure(StatusKind::Failed),
        Hanger::Failed { handled: true, .. } => failure(StatusKind::FailedHandled),
        Hanger::Warning { .. } => Style::default().fg(theme.warning),
        Hanger::Else { .. } | Hanger::Routine { .. } => styles.secondary,
    }
}

/// One hanger's glyph, when it has one, and words.
pub(crate) fn hanger_spans(hanger: &Hanger, styles: &Styles, theme: &Theme) -> Spans {
    let glyph_style = hanger_glyph_style(hanger, styles, theme);
    let words_style = match hanger {
        Hanger::Failed { .. } | Hanger::Warning { .. } => styles.text,
        Hanger::Else { .. } => styles.muted,
        Hanger::Routine { .. } => styles.dim,
    };
    let glyph = hanger.glyph().map(|g| (format!("{g} "), glyph_style));
    glyph
        .into_iter()
        .chain([(hanger.words(), words_style)])
        .collect()
}

pub(crate) fn spans_width(spans: &Spans) -> usize {
    spans.iter().map(|(text, _)| display_width(text)).sum()
}

/// `hangers` two cells apart, on as many lines as it takes for none to
/// be wider than `width`, unless one alone is.
fn hanger_lines(hangers: &[Spans], width: usize) -> Vec<Spans> {
    let mut lines: Vec<Spans> = Vec::new();
    for hanger in hangers {
        match lines.last_mut() {
            Some(line) if spans_width(line) + 2 + spans_width(hanger) <= width => {
                line.push(("  ".to_string(), Style::default()));
                line.extend(hanger.iter().cloned());
            }
            _ => lines.push(hanger.clone()),
        }
    }
    lines
}

/// The rows of hangers below one row of stations, from the last
/// station to the first: each as high as it goes with a blank cell
/// before what is right of it, a `│` above it up to its station.
fn hanger_rows(row: &[Stop], width: usize, styles: &Styles) -> Vec<Spans> {
    struct Hung {
        x: usize,
        first: usize,
        lines: Vec<Spans>,
    }
    let mut hung: Vec<Hung> = Vec::new();
    for (stop, x) in row.iter().zip(starts(row)).rev() {
        let lines = hanger_lines(&stop.hangers, width.saturating_sub(x + 2));
        if lines.is_empty() {
            continue;
        }
        let is_free = |y: usize, line: &Spans| {
            hung.iter()
                .filter(|right| y < right.first + right.lines.len())
                .all(|right| x + 2 + spans_width(line) < right.x)
        };
        let lowest = hung.iter().map(|right| right.first + right.lines.len());
        let lowest = lowest.max().unwrap_or(0);
        let first = (0..lowest)
            .find(|first| lines.iter().zip(*first..).all(|(line, y)| is_free(y, line)))
            .unwrap_or(lowest);
        hung.push(Hung { x, first, lines });
    }
    let height = hung.iter().map(|h| h.first + h.lines.len()).max();
    (0..height.unwrap_or(0))
        .map(|y| {
            let mut out = Spans::new();
            for h in hung.iter().rev() {
                let line = y.checked_sub(h.first).map(|nth| h.lines.get(nth));
                let joint = match line {
                    None => "│",
                    Some(Some(_)) if y == h.first => "└ ",
                    Some(Some(_)) => "  ",
                    Some(None) => continue,
                };
                let blank = h.x.saturating_sub(spans_width(&out));
                out.push((format!("{}{joint}", " ".repeat(blank)), styles.dim));
                out.extend(line.flatten().into_iter().flatten().cloned());
            }
            out
        })
        .collect()
}

/// The cells `from..from + width` of `spans`, its last one `⋯` when
/// more follows.
pub(crate) fn window(spans: Spans, from: usize, width: usize) -> Line<'static> {
    let total: usize = spans.iter().map(|(t, _)| display_width(t)).sum();
    let cut = total > from + width && width > 0;
    let end = from + width - usize::from(cut);
    let (mut x, mut out) = (0, Vec::new());
    for (text, style) in spans {
        let mut kept = String::new();
        for c in text.chars() {
            let w = display_width(c.encode_utf8(&mut [0; 4]));
            if x >= from && x + w <= end {
                kept.push(c);
            }
            x += w;
        }
        if !kept.is_empty() {
            out.push(Span::styled(kept, style));
        }
        if cut && x > end {
            out.push(Span::styled("⋯", style));
            break;
        }
    }
    Line::from(out)
}

/// `line` in at most `width` cells, its last one `⋯` when it is cut.
pub fn cut_line(line: Line<'static>, width: usize) -> Line<'static> {
    let style = line.style;
    let spans = line.spans.into_iter();
    let spans = spans.map(|s| (s.content.into_owned(), s.style)).collect();
    window(spans, 0, width).style(style)
}

/// *live* is the style of its phase on the track.
fn opened_rule(
    opened: &Opened,
    live: Style,
    notch: Option<usize>,
    width: usize,
    styles: &Styles,
) -> Spans {
    let mut text = String::new();
    if let Some((kind, section)) = &opened.section {
        if *kind == RowKind::Loop {
            text.push_str("⟳ ");
        }
        text.push_str(section);
        text.push_str(" · ");
    }
    let going = going_text(opened.running_calls, opened.asking_calls);
    text.push_str(&format!("{going} "));
    rule((&opened.name, live), text, notch, width, styles)
}

fn rule(
    (name, name_style): (&str, Style),
    text: String,
    notch: Option<usize>,
    width: usize,
    styles: &Styles,
) -> Spans {
    let mut out: Spans = vec![
        ("╶─ ".to_string(), styles.border),
        (format!("{name}  "), name_style),
        (text, styles.muted),
    ];
    let used: usize = out.iter().map(|(t, _)| display_width(t)).sum();
    let end = width.saturating_sub(1);
    match notch.filter(|&x| x >= used && x < end) {
        Some(x) => {
            out.push(("─".repeat(x - used), styles.border));
            out.push(("┴".to_string(), name_style));
            out.push(("─".repeat(end - x - 1), styles.border));
        }
        None => out.push(("─".repeat(end.saturating_sub(used)), styles.border)),
    }
    out.push(("╴".to_string(), styles.border));
    out
}

/// With `running_step_only` a lane's other steps are left out.
pub(crate) fn doing_spans(
    row: &OpenRow,
    running_step_only: bool,
    styles: &Styles,
    theme: &Theme,
) -> Spans {
    let mut out = Spans::new();
    match &row.doing {
        Doing::Section(text) => {
            out.push(("⟳ ".to_string(), styles.secondary));
            out.push((text.clone(), styles.muted));
        }
        Doing::Steps(steps) => {
            let steps = steps.iter().map(|step| (edge_style(step.status), step));
            let shown = steps.filter(|(edge, _)| !running_step_only || *edge == EdgeStyle::Live);
            for (i, (edge, step)) in shown.enumerate() {
                if i > 0 {
                    out.push((" ─ ".to_string(), styles.dim));
                }
                if step.kind == RowKind::If {
                    out.push(("◆ ".to_string(), styles.secondary));
                    out.push((step.name.clone(), styles.muted));
                    continue;
                }
                let glyph = format!("{} ", tape_glyph(RowKind::Unknown, step.status));
                let (glyph_style, name_style) = match edge {
                    EdgeStyle::Live => (styles.live(step.status), styles.live(step.status)),
                    EdgeStyle::Ahead => (styles.dim, styles.muted),
                    EdgeStyle::Past => (
                        tape_glyph_style(RowKind::Unknown, step.status, theme),
                        styles.text,
                    ),
                };
                out.push((glyph, glyph_style));
                out.push((step.name.clone(), name_style));
                if let (EdgeStyle::Live, Some(count)) = (edge, &step.count) {
                    out.push((format!(" {count}"), styles.text));
                }
            }
        }
        Doing::Call(kind, parts) => {
            let (kind_style, dot, text) = match edge_style(row.status) {
                EdgeStyle::Live => (styles.live(row.status), styles.dim, styles.text),
                EdgeStyle::Past => (styles.muted, styles.dim, styles.muted),
                EdgeStyle::Ahead => (styles.muted, styles.muted, styles.muted),
            };
            // How long a model has been silent only fits a narrow row alone.
            let is_silent = parts.iter().any(|part| is_row_text(part));
            if !is_silent {
                out.push((kind.to_string(), kind_style));
            }
            if !parts.is_empty() {
                if !is_silent {
                    out.push((" · ".to_string(), dot));
                }
                out.push((parts.join(" · "), text));
            }
        }
    }
    out
}

/// The rows below an agent that runs alone: what it is doing, its last
/// words and its last tool calls.
fn lone_agent_rows(
    agent: &LoneAgent,
    zone: &dyn ClockZone,
    styles: &Styles,
    theme: &Theme,
) -> Vec<Spans> {
    let field = |name: &str| (format!("{name:<FIELD_WIDTH$}"), styles.muted);
    let mut out = Vec::new();
    let doing: Vec<&String> = agent.doing.iter().chain(&agent.tool_calls).collect();
    if !doing.is_empty() {
        let mut row = vec![field("doing")];
        for (i, part) in doing.into_iter().enumerate() {
            if i > 0 {
                row.push((" · ".to_string(), styles.dim));
            }
            let style = if i == 0 { styles.accent } else { styles.text };
            row.push((part.clone(), style));
        }
        out.push(row);
    }
    if let Some(said) = &agent.said {
        out.push(vec![field("said"), (said.clone(), styles.text)]);
    }
    let tools = agent.calls.iter().map(|call| display_width(&call.tool));
    let tool_width = tools.max().unwrap_or(0);
    for (i, call) in agent.calls.iter().enumerate() {
        let live = edge_style(call.status) == EdgeStyle::Live;
        let clock = call.start_ts.as_deref();
        let clock = clock
            .and_then(|ts| format_clock_time(ts, zone))
            .unwrap_or_default();
        let time = call.time_s.map(format_duration).unwrap_or_default();
        let (time_style, target_style) = if live {
            (styles.text, styles.text)
        } else {
            (styles.muted, styles.muted)
        };
        out.push(vec![
            field(if i == 0 { "calls" } else { "" }),
            (
                format!("{} ", tape_glyph(RowKind::Unknown, call.status)),
                tape_glyph_style(RowKind::Unknown, call.status, theme),
            ),
            (format!("{clock:<8}"), styles.muted),
            (format!("{time:>TIME_WIDTH$}  "), time_style),
            (
                format!("{}  ", pad_display_width(&call.tool, tool_width)),
                styles.text,
            ),
            (call.target.clone().unwrap_or_default(), target_style),
        ]);
    }
    out
}

/// The same rows for the Selected pane.
pub fn lone_agent_lines(
    agent: &LoneAgent,
    zone: &dyn ClockZone,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let styles = Styles::new(theme, theme.border);
    lone_agent_rows(agent, zone, &styles, theme)
        .into_iter()
        .map(|spans| {
            let spans = spans
                .into_iter()
                .map(|(text, style)| Span::styled(text, style));
            Line::from(spans.collect::<Vec<_>>())
        })
        .collect()
}

/// The `ahead` table in at most `height` rows, the blank one above its
/// rule among them.
fn ahead_rows(phases: &[&Phase], height: usize, width: usize, styles: &Styles) -> Vec<Spans> {
    if phases.is_empty() || height < 3 {
        return Vec::new();
    }
    let runs = phases.iter().find_map(|p| p.usual.as_ref()).map(|u| u.runs);
    let text = runs
        .map(|runs| format!("usual time and range over the last {runs} successful runs "))
        .unwrap_or_default();
    let name_style = styles.text.add_modifier(Modifier::BOLD);
    let mut out = vec![
        Vec::new(),
        rule(("ahead", name_style), text, None, width, styles),
    ];
    let cells: Vec<[String; 4]> = phases
        .iter()
        .map(|phase| {
            let usual = phase.usual.as_ref();
            let time = usual.and_then(|u| u.usual_s).map(format_about_usual_time);
            let range = usual.and_then(|u| u.range_s).map(format_usual_range);
            [
                phase.name.clone(),
                time.unwrap_or_default(),
                range.unwrap_or_default(),
                usual.map(PhaseUsual::runs_text).unwrap_or_default(),
            ]
        })
        .collect();
    // The columns are as wide as all the phases need, drawn or not.
    let widest = |column: usize, least: usize| {
        let widths = cells.iter().map(|row| display_width(&row[column]));
        widths.max().unwrap_or(0).max(least)
    };
    let (name_width, runs_width) = (widest(0, 0), widest(3, 0));
    let (time_width, range_width) = (widest(1, 5), widest(2, 7));
    for (phase, [name, time, range, runs_text]) in phases.iter().zip(&cells).take(height - 2) {
        let mut row = vec![
            ("   ".to_string(), styles.dim),
            ("· ".to_string(), styles.dim),
            (
                format!("{}  ", pad_display_width(name, name_width)),
                styles.text,
            ),
        ];
        if runs.is_some() {
            let range = pad_display_width(range, range_width);
            let runs_text = pad_display_width(runs_text, runs_width);
            row.push((format!("{time:>time_width$}  "), styles.text));
            row.push((format!("{range}  {runs_text}  "), styles.muted));
        }
        row.push((phase.description.clone().unwrap_or_default(), styles.muted));
        out.push(row);
    }
    out
}

/// How wide a row's name and time are.
#[derive(Clone, Copy)]
enum Columns {
    /// The same on every row: the names end in this cell.
    Aligned(usize),
    /// As wide as the text, for the one row of a lone agent; its name
    /// still ends before this cell.
    Own(usize),
}

fn row_spans(
    joint: &str,
    row: &OpenRow,
    columns: Columns,
    running_step_only: bool,
    styles: &Styles,
    theme: &Theme,
) -> Spans {
    let edge = edge_style(row.status);
    let call = matches!(row.doing, Doing::Call(..));
    let glyph_kind = match &row.doing {
        Doing::Section(text) if text.starts_with("pass ") => RowKind::Loop,
        _ => RowKind::Unknown,
    };
    let (glyph_style, name_style, time_style) = match edge {
        EdgeStyle::Live if call && !matches!(columns, Columns::Own(_)) => {
            (styles.live(row.status), styles.text, styles.text)
        }
        EdgeStyle::Live => {
            let live = styles.live(row.status);
            (live, live, styles.text)
        }
        EdgeStyle::Past => (
            tape_glyph_style(glyph_kind, row.status, theme),
            styles.text,
            styles.muted,
        ),
        EdgeStyle::Ahead => (styles.dim, styles.muted, styles.muted),
    };
    let (Columns::Aligned(name_end) | Columns::Own(name_end)) = columns;
    let room = name_end.saturating_sub(display_width(joint) + 2);
    let name = if display_width(&row.name) > room {
        let kept = truncate_display_width(&row.name, room.saturating_sub(1));
        format!("{}⋯", kept.trim_end_matches(['⋯', '…']))
    } else {
        row.name.clone()
    };
    let time = row.time_s.map(format_duration).unwrap_or_default();
    let (name, time) = match columns {
        Columns::Aligned(_) => (
            pad_display_width(&name, room),
            format!("{time:>TIME_WIDTH$}  "),
        ),
        Columns::Own(_) => (name, format!("  {time}  ")),
    };
    let mut out = vec![
        (joint.to_string(), styles.border),
        (
            format!("{} ", tape_glyph(glyph_kind, row.status)),
            glyph_style,
        ),
        (name, name_style),
        (time, time_style),
    ];
    out.extend(doing_spans(row, running_step_only, styles, theme));
    out
}

/// A line below the track. Only a phase's rows scroll sideways, not a
/// rule or the `ahead` table; one that stands for a lane or a call has
/// its path.
enum Below {
    Fixed(Spans),
    Row(Spans, Option<String>),
}

/// The lines moved `scroll` cells, with how far they can move. Every row
/// moves the same, however long its own text, so the columns stay in line.
fn scroll_rows(below: Vec<Below>, scroll: usize, width: usize) -> (Vec<Line<'static>>, usize) {
    let max_scroll = below
        .iter()
        .map(|line| match line {
            Below::Fixed(_) => 0,
            Below::Row(spans, _) => {
                let total: usize = spans.iter().map(|(t, _)| display_width(t)).sum();
                total.saturating_sub(width)
            }
        })
        .max()
        .unwrap_or(0);
    let from = scroll.min(max_scroll);
    let lines = below
        .into_iter()
        .map(|line| match line {
            Below::Fixed(spans) => window(spans, 0, width),
            Below::Row(spans, _) => window(spans, from, width),
        })
        .collect();
    (lines, max_scroll)
}

/// The rows of the next of `phases` opened phases, its rule among them,
/// when `left` rows are left for them all.
fn opened_room(left: usize, phases: usize) -> usize {
    (left / phases).max(1)
}

/// Whether `left` rows give every opened phase its rule and every
/// running lane and call in it a row.
fn opened_fits(opened: &[Opened], mut left: usize) -> bool {
    opened.iter().enumerate().all(|(i, phase)| {
        let room = opened_room(left, opened.len() - i);
        let fits = left > 0 && running_rows_fit(&phase.rows, room - 1);
        left = left.saturating_sub(1 + fit_rows(&phase.rows, room - 1).len());
        fits
    })
}

/// How the pane's rows above the opened phase are drawn.
pub enum Head<'a> {
    /// The stations with their figures and what hangs from them, under
    /// the text of `▾ Now`.
    Stations { now: &'a str },
    /// One row for the track, [`one_row_track`]'s, on the breadcrumb's,
    /// and one for what is ahead. A lane shows its running step only.
    OneRow(Spans),
}

/// The part of `count` glyphs that `room` cells show, around the one at
/// `at`, a cut end taking one cell for its `⋯`.
fn glyphs_shown(count: usize, at: usize, room: usize) -> std::ops::Range<usize> {
    if count <= room {
        return 0..count;
    }
    let shown = room.saturating_sub(2).max(1);
    let first = at.saturating_sub(shown / 2).min(count - shown);
    first..first + shown
}

/// The cells a phase's name keeps in [`one_row_track`] while there are
/// glyphs that can give way to it.
const MIN_PHASE_NAME_WIDTH: usize = 12;

/// `✓✓✓●······ 4/10 build 13.9s of ~46s` in `room` cells: a glyph for
/// each phase, then the place, the name and the times of each one that
/// runs. With none running it is the phase the run failed or stopped in,
/// and without one the count of the phases that have ended. A second
/// running phase that doesn't fit is only its glyph. A name too long to
/// leave the glyphs and the times their room is cut. A level with no
/// phases yet has nothing here.
pub(crate) fn one_row_track(track: &Track, room: usize, theme: &Theme) -> Spans {
    let styles = Styles::new(theme, theme.border);
    let phases = &track.phases;
    if phases.is_empty() {
        return Spans::new();
    }
    let at = |wanted: &dyn Fn(StatusKind) -> bool| -> Vec<usize> {
        let phases = phases.iter().enumerate();
        let phases = phases.filter(|(_, phase)| wanted(phase.status));
        phases.map(|(i, _)| i).collect()
    };
    let mut named = at(&|status| edge_style(status) == EdgeStyle::Live);
    if named.is_empty() {
        named = at(&|status| {
            use StatusKind::{Aborted, Cancelled, Failed};
            matches!(status, Failed | Cancelled | Aborted)
        });
        named.truncate(1);
    }
    let bold = styles.text.add_modifier(Modifier::BOLD);
    let glyph_style = |status| match edge_style(status) {
        EdgeStyle::Live => styles.live(status),
        EdgeStyle::Ahead => styles.dim,
        EdgeStyle::Past => tape_glyph_style(RowKind::Unknown, status, theme),
    };
    let count = phases.len();
    let ended = at(&|status| edge_style(status) == EdgeStyle::Past).len();
    let mut words: Spans = Vec::new();
    for &i in &named {
        let phase = &phases[i];
        let [time, of] = usual_lines(phase, track.run_ended);
        let times = if edge_style(phase.status) == EdgeStyle::Live {
            [time, of]
        } else {
            [
                phase.time_s.map(format_duration).unwrap_or_default(),
                String::new(),
            ]
        };
        // A phase whose own row isn't written yet has no time.
        let times: Vec<String> = times.into_iter().filter(|t| !t.is_empty()).collect();
        let gap = if times.is_empty() { "" } else { " " };
        let name_style = glyph_style(phase.status).add_modifier(Modifier::BOLD);
        let place = format!("{}/{count} ", i + 1);
        let times = times.join(" ");
        let mut name = phase.name.clone();
        if words.is_empty() {
            let others = count + 1 + display_width(&format!("{place}{gap}{times}"));
            let left = room.saturating_sub(others);
            name = cut_to(&name, left.max(MIN_PHASE_NAME_WIDTH));
        }
        let next = vec![
            (place, bold),
            (format!("{name}{gap}"), name_style),
            (times, styles.text),
        ];
        if words.is_empty() {
            words = next;
        } else if count + 1 + spans_width(&words) + 3 + spans_width(&next) <= room {
            words.push((" · ".to_string(), styles.dim));
            words.extend(next);
        }
    }
    if words.is_empty() {
        words.push((format!("{ended}/{count}"), bold));
    }
    let glyph_room = room.saturating_sub(1 + spans_width(&words));
    let middle = named.first().copied().unwrap_or(ended);
    let shown = glyphs_shown(count, middle, glyph_room);
    let mut out = Spans::new();
    if shown.start > 0 {
        out.push(("⋯".to_string(), styles.dim));
    }
    for phase in &phases[shown.clone()] {
        let glyph = tape_glyph(RowKind::Unknown, phase.status);
        out.push((glyph.to_string(), glyph_style(phase.status)));
    }
    if shown.end < count {
        out.push(("⋯".to_string(), styles.dim));
    }
    out.push((" ".to_string(), styles.dim));
    out.extend(words);
    out
}

/// What the pane, stations or timeline, tells the keys: how far its rows
/// can scroll sideways, and what they can select.
pub struct Drawn {
    pub max_scroll: usize,
    /// The stations drawn, `Start` among them unless it gave way. `End`
    /// is never one to select.
    pub stations: Vec<String>,
    /// The lanes and calls that have a row, from the top.
    pub rows: Vec<String>,
    /// The one of `rows` that stands for the followed lane on the
    /// timeline, where a lane has no row of its own.
    pub followed: Option<String>,
}

/// The opened phases, each a rule and its rows, in `height` rows. An agent
/// that runs alone has its own rows below its call.
fn opened_rows(
    track: &Track,
    (width, height): (usize, usize),
    lone_agent: Option<(&LoneAgent, &[Spans])>,
    (name_end, running_step_only): (usize, bool),
    notch: Option<usize>,
    styles: &Styles,
    theme: &Theme,
) -> Vec<Below> {
    let mut left = height;
    let mut below: Vec<Below> = Vec::new();
    let phases = track.opened.len();
    for (i, opened) in track.opened.iter().enumerate() {
        let room = opened_room(left, phases - i);
        let notch = notch.filter(|_| i == 0);
        if left == 0 {
            break;
        }
        let phase = track.phases.iter().find(|phase| phase.path == opened.phase);
        let live = phase.map_or(styles.accent, |phase| styles.live(phase.status));
        below.push(Below::Fixed(opened_rule(
            opened, live, notch, width, styles,
        )));
        let shown = fit_rows(&opened.rows, room - 1);
        left = left.saturating_sub(1 + shown.len());
        let columns = if shown.len() == 1 && phases == 1 && lone_agent.is_some() {
            Columns::Own(name_end)
        } else {
            Columns::Aligned(name_end)
        };
        for row in shown {
            let agent_rows = match row.what {
                Shown::Row(r) => lone_agent.filter(|(agent, _)| agent.path == r.path),
                Shown::More(_) => None,
            };
            let under_agent = agent_rows.map(|(_, rows)| {
                let last = row.joint.ends_with("╚═ ");
                let above: String = row.joint.chars().rev().skip(3).collect();
                let above: String = above.chars().rev().collect();
                (format!("{above}{}", if last { "   " } else { "║  " }), rows)
            });
            below.push(match row.what {
                Shown::Row(r) => Below::Row(
                    row_spans(&row.joint, r, columns, running_step_only, styles, theme),
                    Some(r.path.clone()),
                ),
                Shown::More(text) => {
                    Below::Row(vec![(row.joint, styles.border), (text, styles.muted)], None)
                }
            });
            if let Some((lead, rows)) = under_agent {
                for mut spans in rows.iter().cloned() {
                    spans.insert(0, (lead.clone(), styles.border));
                    below.push(Below::Row(spans, None));
                }
            }
        }
    }
    below
}

/// A run's track on Runs, without the breadcrumb, `▾ Now`, `Start` and
/// `End`, and with `opened` rows for its running phases below it (none for 0).
pub(crate) fn run_lines(
    track: &Track,
    width: usize,
    opened: usize,
    name_end: usize,
    styles: &Styles,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let rows = track_rows(track, false, width, styles, theme);
    let mut lines = Vec::new();
    for row in &rows {
        for line in station_lines(row, styles) {
            lines.push(window(line, 0, width + 1));
        }
        for line in hanger_rows(row, width, styles) {
            lines.push(window(line, 0, width));
        }
    }
    let notch = rows.last().and_then(|row| {
        let at = row.iter().position(|s| s.running)?;
        Some(starts(row)[at])
    });
    let columns = (name_end, false);
    let below = opened_rows(track, (width, opened), None, columns, notch, styles, theme);
    lines.extend(scroll_rows(below, 0, width).0);
    lines
}

/// The rows above the first opened phase.
struct Above {
    lines: Vec<Line<'static>>,
    /// What `←→` select.
    stations: Vec<String>,
    /// Where the first opened phase's rule points up at its station.
    notch: Option<usize>,
}

fn indent(line: Line<'static>) -> Line<'static> {
    let mut spans = vec![Span::raw(" ")];
    spans.extend(line.spans);
    Line::from(spans)
}

/// The track on the breadcrumb's row, then the phases still waiting.
fn above_in_one_row(
    track: &Track,
    breadcrumb: Vec<Span<'static>>,
    track_row: Spans,
    width: usize,
    styles: &Styles,
    theme: &Theme,
) -> Above {
    let mut first: Spans = breadcrumb
        .into_iter()
        .map(|span| (span.content.into_owned(), span.style))
        .collect();
    first.push(("  ".to_string(), styles.dim));
    first.extend(track_row);
    let mut lines = vec![window(first, 0, width + 1)];
    let waiting = track.phases.iter();
    let waiting = waiting.filter(|p| p.status == StatusKind::Pending && !track.run_ended);
    let waiting: Vec<AheadPhase> = waiting
        .map(|p| AheadPhase::new(&p.name, p.usual.as_ref()))
        .collect();
    if !waiting.is_empty() {
        let mut row = vec![("ahead  ".to_string(), styles.muted)];
        row.extend(ahead_spans(&waiting, width.saturating_sub(7), theme));
        lines.push(indent(window(row, 0, width)));
    }
    Above {
        lines,
        stations: track.phases.iter().map(|p| p.path.clone()).collect(),
        notch: None,
    }
}

/// The breadcrumb, `▾ Now`, and the stations with what hangs from them.
/// The opened phases want `wanted` rows below.
fn above_with_stations(
    track: &Track,
    breadcrumb: Vec<Span<'static>>,
    now_text: &str,
    wanted: usize,
    (width, height): (usize, usize),
    styles: &Styles,
    theme: &Theme,
) -> Above {
    let rows = track_rows(track, true, width, styles, theme);
    let running = rows.iter().enumerate().find_map(|(i, row)| {
        let at = row.iter().position(|s| s.running)?;
        Some((i, starts(row)[at]))
    });
    let crumb_width: usize = breadcrumb.iter().map(|s| display_width(&s.content)).sum();
    let head = 1 + 3 * rows.len();
    let mut hangers: Vec<Vec<Spans>> = rows
        .iter()
        .map(|row| hanger_rows(row, width, styles))
        .collect();
    let hanging: usize = hangers.iter().map(Vec::len).sum();
    let with_hangers = head + usize::from(running.is_some()) + hanging;
    let folded = hanging > 0
        && (with_hangers > height || !opened_fits(&track.opened, height - with_hangers));
    if folded {
        hangers.iter_mut().for_each(Vec::clear);
    }
    // Now shares the breadcrumb's row when a row of its own would
    // cost a running call its own, or what hangs from the phases has
    // folded, and only right of the breadcrumb.
    let own_now_row = running.is_some_and(|(row, x)| {
        let room = hanging > 0 || head + 1 + wanted <= height;
        row > 0 || (room && !folded) || crumb_width + 2 > x + 1
    });
    let mut lines: Vec<Line<'static>> = vec![Line::from(breadcrumb)];
    let now_at = |x: usize| -> Spans {
        let x = x.min(width.saturating_sub(display_width(now_text)));
        vec![
            (" ".repeat(x), styles.border),
            (now_text.to_string(), styles.accent),
        ]
    };
    if let (Some((_, x)), false) = (running, own_now_row) {
        lines[0].spans.push(Span::styled(
            " ".repeat((x + 1).saturating_sub(crumb_width)),
            styles.border,
        ));
        let now = vec![(now_text.to_string(), styles.accent)];
        lines[0]
            .spans
            .extend(window(now, 0, width.saturating_sub(x)).spans);
    }
    let mut stations: Vec<String> = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        if let (Some((at, x)), true) = (running, own_now_row) {
            if at == i {
                lines.push(indent(window(now_at(x), 0, width)));
            }
        }
        if lines.len() < height {
            stations.extend(row.iter().filter_map(|s| s.path.clone()));
        }
        for line in station_lines(row, styles) {
            // The last station's own padding never counts as text.
            lines.push(indent(window(line, 0, width + 1)));
        }
        for line in std::mem::take(&mut hangers[i]) {
            lines.push(indent(window(line, 0, width)));
        }
    }
    let notch = running.filter(|(row, _)| *row + 1 == rows.len());
    Above {
        lines,
        stations,
        notch: notch.map(|(_, x)| x),
    }
}

/// The breadcrumb, the track and the opened phase, in `area`.
/// With `agent_in_pane` the Selected pane has the rows of the agent that
/// runs alone.
#[allow(clippy::too_many_arguments)]
pub fn draw_track(
    frame: &mut ratatui::Frame,
    area: Rect,
    track: &Track,
    breadcrumb: Vec<Span<'static>>,
    head: Head,
    scroll: usize,
    agent_in_pane: bool,
    border: ratatui::style::Color,
    theme: &Theme,
    zone: &dyn ClockZone,
) -> Drawn {
    let styles = Styles::new(theme, border);
    let width = (area.width as usize).saturating_sub(2);
    let height = area.height as usize;
    let wanted: usize = track
        .opened
        .iter()
        .map(|o| 1 + rows_wanted(&o.rows))
        .sum::<usize>();
    let one_row = matches!(head, Head::OneRow(_));
    let Above {
        mut lines,
        stations,
        notch,
    } = match head {
        Head::Stations { now } => above_with_stations(
            track,
            breadcrumb,
            now,
            wanted,
            (width, height),
            &styles,
            theme,
        ),
        Head::OneRow(track_row) => {
            above_in_one_row(track, breadcrumb, track_row, width, &styles, theme)
        }
    };
    let name_end = if area.width >= 185 { 46 } else { 40 };
    let mut left = height.saturating_sub(lines.len());
    let lone_agent = track.lone_agent.as_ref();
    let agent_rows = lone_agent
        .filter(|_| !agent_in_pane)
        .map(|agent| lone_agent_rows(agent, zone, &styles, theme))
        .unwrap_or_default();
    // The agent's rows and then the table come before the rows of calls
    // that don't run.
    let spare = left.saturating_sub(wanted);
    let agent_height = agent_rows.len().min(spare);
    let ahead = if one_row {
        Vec::new()
    } else {
        ahead_rows(&track.ahead(), spare - agent_height, width, &styles)
    };
    left -= agent_height + ahead.len();
    let lone_agent = lone_agent.map(|agent| (agent, &agent_rows[..agent_height]));
    let columns = (name_end, one_row);
    let mut below = opened_rows(
        track,
        (width, left),
        lone_agent,
        columns,
        notch,
        &styles,
        theme,
    );
    below.extend(ahead.into_iter().map(Below::Fixed));
    let rows = below
        .iter()
        .take(height.saturating_sub(lines.len()))
        .filter_map(|line| match line {
            Below::Row(_, path) => path.clone(),
            Below::Fixed(_) => None,
        })
        .collect();
    let (scrolled, max_scroll) = scroll_rows(below, scroll, width);
    lines.extend(scrolled.into_iter().map(indent));
    lines.truncate(height);
    frame.render_widget(Paragraph::new(lines), area);
    Drawn {
        max_scroll,
        stations,
        rows,
        followed: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeName;
    use oscilloscope_core::track::Phase;

    /// The names of `track_rows`'s rows for `names`, six cells wide
    /// each, at the run's own level or a level inside it.
    fn rows_at(names: &[&str], run_level: bool, width: usize) -> Vec<Vec<String>> {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let track = track_of(names, run_level, false);
        track_rows(
            &track,
            true,
            width,
            &Styles::new(&theme, theme.border),
            &theme,
        )
        .into_iter()
        .map(|row| row.into_iter().map(|s| s.name).collect())
        .collect()
    }

    /// The track of a level with these phases, by name, status and time.
    fn track_with(phases: &[(&str, StatusKind, f64)], run_ended: bool) -> Track {
        let names: Vec<&str> = phases.iter().map(|(name, ..)| *name).collect();
        let mut track = track_of(&names, true, run_ended);
        for (phase, (_, status, time_s)) in track.phases.iter_mut().zip(phases) {
            phase.status = *status;
            phase.time_s = (*status != StatusKind::Pending).then_some(*time_s);
        }
        track
    }

    fn one_row(track: &Track, room: usize) -> String {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let spans = one_row_track(track, room, &theme);
        spans.into_iter().map(|(text, _)| text).collect()
    }

    use StatusKind::{Done, Failed, FailedHandled, Pending, Running, Skipped};

    #[test]
    fn a_track_of_one_row_names_the_running_phase_with_its_place() {
        let mut track = track_with(
            &[
                ("plan", Done, 2.0),
                ("build", Running, 13.9),
                ("check", Pending, 0.0),
            ],
            false,
        );
        assert_eq!(one_row(&track, 60), "✓●· 2/3 build 13.9s");
        track.phases[1].usual = Some(usual("build", Some((40.0, 45.6, 50.0)), 10));
        assert_eq!(one_row(&track, 60), "✓●· 2/3 build 13.9s of ~46s");
        // Between two phases, the next one has no time of its own yet.
        track.phases[1].time_s = None;
        assert_eq!(one_row(&track, 60), "✓●· 2/3 build of ~46s");
        track.phases[1].usual = None;
        assert_eq!(one_row(&track, 60), "✓●· 2/3 build");
        // With none running, only how many have ended.
        track.phases[1].status = Done;
        assert_eq!(one_row(&track, 60), "✓✓· 2/3");
    }

    #[test]
    fn a_track_of_one_row_cuts_a_long_name_and_keeps_the_glyphs_and_the_times() {
        let name = "n".repeat(60);
        let track_of_phases = |count: usize| {
            let mut phases = vec![("plan", Done, 2.0), (name.as_str(), Running, 13.9)];
            phases.resize(count, ("check", Pending, 0.0));
            let mut track = track_with(&phases, false);
            track.phases[1].usual = Some(usual(&name, Some((40.0, 45.6, 50.0)), 10));
            track
        };
        let track = track_of_phases(10);
        let whole = format!("✓●········ 2/10 {name} 13.9s of ~46s");
        let width = display_width(&whole);
        assert_eq!(one_row(&track, width), whole);
        let cut = format!("✓●········ 2/10 {}⋯ 13.9s of ~46s", "n".repeat(58));
        assert_eq!(one_row(&track, width - 1), cut);
        // The name keeps twelve cells, and then the glyphs give way.
        let cut = format!("✓●········ 2/10 {}⋯ 13.9s of ~46s", "n".repeat(11));
        assert_eq!(one_row(&track, display_width(&cut)), cut);
        let many = one_row(&track_of_phases(40), 60);
        let words = format!("⋯ 2/40 {}⋯ 13.9s of ~46s", "n".repeat(11));
        assert!(many.starts_with("✓●·") && many.ends_with(&words), "{many}");
        assert!(display_width(&many) <= 60, "{many}");
    }

    #[test]
    fn a_track_of_one_row_names_every_running_phase_it_has_room_for() {
        let track = track_with(
            &[
                ("plan", Done, 2.0),
                ("build", Running, 13.9),
                ("lint", Running, 3.0),
            ],
            false,
        );
        let both = "✓●● 2/3 build 13.9s · 3/3 lint 3.0s";
        let width = display_width(both);
        assert_eq!(one_row(&track, width), both);
        assert_eq!(one_row(&track, width - 1), "✓●● 2/3 build 13.9s");
    }

    #[test]
    fn a_track_of_one_row_tells_a_failure_that_ended_the_run_from_a_handled_one() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let phases = |last| {
            [
                ("plan", Done, 2.0),
                ("lint", FailedHandled, 1.0),
                ("check", last, 12.3),
                ("ship", Pending, 0.0),
            ]
        };
        let failed = track_with(&phases(Failed), true);
        assert_eq!(one_row(&failed, 60), "✓✗✗· 3/4 check 12.3s");
        let spans = one_row_track(&failed, 60, &theme);
        let colour = |at: usize| spans[at].1.fg;
        assert_eq!(colour(1), Some(theme.warning));
        assert_eq!(colour(2), Some(theme.status_failed));
        let name = spans.iter().find(|(text, _)| text == "check ").unwrap();
        assert_eq!(name.1.fg, Some(theme.status_failed));
        // While the run goes on, the phase that runs is the one named.
        let handled = track_with(&phases(Running), false);
        assert_eq!(one_row(&handled, 60), "✓✗●· 3/4 check 12.3s");
    }

    #[test]
    fn a_finished_runs_track_of_one_row_counts_the_phases_that_ran() {
        let all = [("plan", Done, 2.0), ("ship", Done, 1.0)];
        assert_eq!(one_row(&track_with(&all, true), 60), "✓✓ 2/2");
        let skipped = [("plan", Done, 2.0), ("ship", Skipped, 0.0)];
        assert_eq!(one_row(&track_with(&skipped, true), 60), "✓· 1/2");
        // A level whose phases aren't written yet has none to count.
        assert_eq!(one_row(&track_with(&[], false), 60), "");
    }

    #[test]
    fn a_track_of_one_row_with_too_many_phases_keeps_those_around_the_running_one() {
        let names: Vec<String> = (1..=40).map(|i| format!("p{i}")).collect();
        let at = |running: usize| {
            let status = |i: usize| match i.cmp(&running) {
                std::cmp::Ordering::Less => Done,
                std::cmp::Ordering::Equal => Running,
                std::cmp::Ordering::Greater => Pending,
            };
            let phases = names.iter().enumerate();
            let phases: Vec<_> = phases.map(|(i, n)| (n.as_str(), status(i), 1.0)).collect();
            one_row(&track_with(&phases, false), 25)
        };
        assert_eq!(at(0), "●·········⋯ 1/40 p1 1.0s");
        assert_eq!(at(20), "⋯✓✓✓✓●···⋯ 21/40 p21 1.0s");
        assert_eq!(at(39), "⋯✓✓✓✓✓✓✓● 40/40 p40 1.0s");
    }

    /// The Flow's rows in `width` cells with the track on one of them.
    fn drawn_in_one_row(track: &Track, width: u16) -> Vec<String> {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = chrono::FixedOffset::east_opt(0).unwrap();
        let backend = ratatui::backend::TestBackend::new(width, 12);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                let head = Head::OneRow(one_row_track(track, width as usize - 7, &theme));
                let crumb = vec![Span::raw(" run")];
                let (area, border) = (f.area(), theme.border);
                draw_track(f, area, track, crumb, head, 0, false, border, &theme, &zone);
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let row = |y| {
            (0..width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        };
        (0..12).map(|y| row(y).trim_end().to_string()).collect()
    }

    #[test]
    fn the_waiting_phases_share_one_row_and_those_without_room_are_counted() {
        let mut track = track_with(
            &[
                ("build", Running, 13.9),
                ("check", Pending, 0.0),
                ("fix", Pending, 0.0),
                ("ship", Pending, 0.0),
            ],
            false,
        );
        track.phases[1].usual = Some(usual("check", Some((20.0, 24.0, 30.0)), 10));
        track.phases[2].usual = Some(usual("fix", Some((9.0, 17.0, 20.0)), 4));
        let whole = " ahead  check ~24s · fix ~17s in 4 of 10 · ship";
        // A row ends one cell before the pane does.
        let width = display_width(whole) as u16 + 1;
        assert_eq!(drawn_in_one_row(&track, width)[1], whole);
        assert_eq!(
            drawn_in_one_row(&track, width - 1)[1],
            " ahead  check ~24s · 2 more"
        );
        // With nothing waiting the row is the opened phase's.
        for phase in &mut track.phases[1..] {
            phase.status = Done;
        }
        assert_eq!(drawn_in_one_row(&track, width)[1], "");
        // What never ran in a run that has ended isn't ahead.
        let ended = track_with(&[("plan", Failed, 1.0), ("ship", Pending, 0.0)], true);
        assert_eq!(drawn_in_one_row(&ended, 60)[1], "");
    }

    #[test]
    fn a_lane_below_a_track_of_one_row_shows_its_running_step_only() {
        use serde_json::json;
        let document = "name: main
effects:
  - name: build
    type: dynamic
    flow: tree
    effects:
      - name: api
        type: dynamic
        effects:
          - {name: plan, type: prompt, template: hi}
          - {name: edit, type: prompt, template: hi}
          - {name: test, type: prompt, template: hi}
      - {name: lint, type: prompt, template: hi}
";
        let (start, now) = ("2026-01-01T00:00:00Z", "2026-01-01T00:00:10Z");
        let running = json!({"value": null, "meta": {"created_at": start, "completed_at": null}});
        let state = json!({"prime": {"meta": {"created_at": start}, "build": {
            "value": null, "meta": {"created_at": start, "completed_at": null},
            "api": {
                "value": null, "meta": {"created_at": start, "completed_at": null},
                "plan": {"value": "a", "meta": {
                    "created_at": start, "completed_at": "2026-01-01T00:00:05Z",
                }},
                "edit": running,
            },
            "lint": running,
        }}});
        let track = track_at(document, &state, now);
        let stations = drawn(&track, (90, 24), "▾ Now", false).join("\n");
        assert!(stations.contains("✓ plan ─ ● edit ─ · test"), "{stations}");
        let folded = drawn_in_one_row(&track, 90);
        let lane = folded.iter().find(|row| row.contains("● api")).unwrap();
        assert!(lane.ends_with("  ● edit"), "{folded:#?}");
    }

    /// Waiting phases with these names.
    fn track_of(names: &[&str], run_level: bool, run_ended: bool) -> Track {
        let edge = |name: &str| Station {
            path: String::new(),
            selectable: false,
            is_edge: true,
            row_kind: RowKind::Unknown,
            status: StatusKind::Pending,
            name: name.to_string(),
            headline: Headline::Text(String::new()),
            detail: Detail::Text(String::new()),
        };
        Track {
            edges: run_level.then(|| (edge("Start"), edge("End"))),
            run_ended,
            phases: names
                .iter()
                .map(|name| Phase {
                    path: name.to_string(),
                    name: name.to_string(),
                    kind: RowKind::Prompt,
                    status: StatusKind::Pending,
                    time_s: None,
                    tokens: None,
                    usual: None,
                    description: None,
                    hangers: [].into(),
                })
                .collect(),
            opened: Vec::new(),
            lone_agent: None,
        }
    }

    fn opened(phase: &str, running_calls: usize, rows: Vec<OpenRow>) -> Opened {
        Opened {
            phase: phase.to_string(),
            name: phase.to_string(),
            section: None,
            running_calls,
            asking_calls: 0,
            rows,
        }
    }

    /// The rows of the screen, each without the blanks at its end.
    fn drawn(
        track: &Track,
        (width, height): (u16, u16),
        now: &str,
        agent_in_pane: bool,
    ) -> Vec<String> {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = chrono::FixedOffset::east_opt(0).unwrap();
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|f| {
                let breadcrumb = vec![Span::raw(" run")];
                let border = theme.border;
                let area = f.area();
                draw_track(
                    f,
                    area,
                    track,
                    breadcrumb,
                    Head::Stations { now },
                    0,
                    agent_in_pane,
                    border,
                    &theme,
                    &zone,
                );
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                let row: String = (0..width).map(|x| buffer[(x, y)].symbol()).collect();
                row.trim_end().to_string()
            })
            .collect()
    }

    fn usual(name: &str, times: Option<(f64, f64, f64)>, worked_runs: usize) -> PhaseUsual {
        PhaseUsual {
            name: name.to_string(),
            usual_s: times.map(|(_, usual_s, _)| usual_s),
            range_s: times.map(|(shortest_s, _, longest_s)| (shortest_s, longest_s)),
            usual_tokens: None,
            usual_cost_usd: None,
            worked_runs,
            runs: 10,
        }
    }

    /// The track of `document` at the run's own level, as `state` has it.
    fn track_at(document: &str, state: &serde_json::Value, now: &str) -> Track {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("main.yml");
        std::fs::write(&file, document).unwrap();
        let program =
            oscilloscope_core::plan::compile(&file, None, &indexmap::IndexMap::new()).unwrap();
        let plan = oscilloscope_core::plan::PlanTree::from_program(&program);
        let mut model = oscilloscope_core::model::RunModel::new();
        let rendered = oscilloscope_core::render::build_folded(
            "main.yml",
            "watch",
            &plan,
            &mut model,
            Some(state),
            oscilloscope_core::model::ProcessState::Running,
            0.0,
            now,
            &[],
            true,
            &Default::default(),
        );
        oscilloscope_core::rail::build_level_track(
            &rendered.unfolded_rows,
            &oscilloscope_core::model::flatten_state(state),
            &plan,
            &rendered.header,
            Some(state),
            &chrono::FixedOffset::east_opt(0).unwrap(),
            &model,
            now,
            "prime",
        )
    }

    /// `walk` runs in `verify`, and `ship`, `fix` and `report` wait.
    fn lone_agent_track(transcript: &[serde_json::Value]) -> Track {
        use serde_json::json;
        let document = "name: main
effects:
  - name: verify
    type: dynamic
    flow: chain
    effects:
      - {name: walk, type: tool, provider: agent, params: {engine: pi, prompt: hi}}
  - {name: ship, type: tool, provider: shell, description: Writes the release note., params: {command: ls}}
  - {name: fix, type: tool, provider: shell, params: {command: ls}}
  - {name: report, type: tool, provider: shell, params: {command: ls}}
";
        let (start, now) = ("2026-01-01T17:49:14.6Z", "2026-01-01T17:49:30Z");
        let live = json!({
            "engine": "pi", "model": "large", "updated_at": now, "transcript": "walk.jsonl",
            "turns": 4, "tool_calls": 2, "tools": {"bash": {"calls": 2, "ms": 1000}},
            "current_tool": {"name": "bash", "started_at": now},
        });
        let state = json!({"prime": {"meta": {"created_at": start}, "verify": {
            "value": null, "meta": {"created_at": start, "completed_at": null},
            "walk": {"value": null, "meta": {
                "created_at": start, "completed_at": null, "provider": "agent", "live": live,
            }},
        }}});
        let mut track = track_at(document, &state, now);
        let view = oscilloscope_core::transcript::build_transcript_view(transcript, false);
        let view = std::rc::Rc::new(view);
        oscilloscope_core::track::add_transcripts(&mut track, now, &mut |_| {
            (!transcript.is_empty()).then(|| view.clone())
        });
        track.phases[0].usual = Some(usual("verify", Some((20.0, 30.0, 40.0)), 10));
        track.phases[1].usual = Some(usual("ship", Some((0.2, 0.4, 1.0)), 10));
        track.phases[2].usual = Some(usual("fix", Some((14.0, 17.0, 20.0)), 4));
        track.phases[3].usual = Some(usual("report", None, 0));
        track
    }

    fn walk_transcript() -> Vec<serde_json::Value> {
        use serde_json::json;
        vec![
            json!({"t": "2026-01-01T17:49:24Z", "type": "tool_start", "id": 1, "tool": "bash", "target": "task serve"}),
            json!({"t": "2026-01-01T17:49:25Z", "type": "tool_end", "id": 1, "ok": true, "ms": 1000}),
            json!({"t": "2026-01-01T17:49:28Z", "type": "reply", "text": "Looking.\n"}),
            json!({"t": "2026-01-01T17:49:29Z", "type": "tool_start", "id": 2, "tool": "bash", "target": "task order"}),
        ]
    }

    const AGENT_ROWS: [&str; 5] = [
        " ╚═ ● walk  15.4s  agent · pi · large",
        "    doing    turn 4 · bash task order · 2 tool calls: 2 bash",
        "    said     Looking.",
        "    calls    ● 17:49:29    1.0s  bash  task order",
        "             ✓ 17:49:24    1.0s  bash  task serve",
    ];

    fn below_the_rule<'a>(rows: &'a [String], phase: &str) -> Vec<&'a str> {
        let rule = rows.iter().position(|r| r.contains(&format!("╶─ {phase}")));
        let rule = rule.unwrap_or_else(|| panic!("no opened phase: {rows:#?}"));
        let mut below: Vec<&str> = rows[rule + 1..].iter().map(String::as_str).collect();
        while below.last() == Some(&"") {
            below.pop();
        }
        below
    }

    #[test]
    fn a_phase_shows_its_usual_time_and_how_often_it_did_work() {
        let lines = |usual: Option<PhaseUsual>, status, run_ended| {
            let mut track = track_of(&["fix"], false, run_ended);
            track.phases[0].status = status;
            track.phases[0].time_s = (status == StatusKind::Running).then_some(13.9);
            track.phases[0].usual = usual;
            usual_lines(&track.phases[0], run_ended)
        };
        let seldom = || Some(usual("fix", Some((14.0, 17.0, 20.0)), 4));
        let always = || Some(usual("fix", Some((0.1, 0.2, 0.3)), 10));
        let never = || Some(usual("fix", None, 0));
        let (waits, runs) = (StatusKind::Pending, StatusKind::Running);
        assert_eq!(lines(seldom(), waits, false), ["~17s", "runs 4 of 10"]);
        assert_eq!(lines(always(), waits, false), ["<1s", ""]);
        assert_eq!(lines(never(), waits, false), ["", "runs 0 of 10"]);
        assert_eq!(lines(None, waits, false), ["", ""]);
        assert_eq!(lines(seldom(), StatusKind::Skipped, false), ["", ""]);
        assert_eq!(lines(seldom(), runs, false), ["13.9s", "of ~17s"]);
        assert_eq!(lines(never(), runs, false), ["13.9s", ""]);
        assert_eq!(lines(None, runs, false), ["13.9s", ""]);
    }

    #[test]
    fn an_agent_that_runs_alone_has_its_rows_and_ahead_below_it() {
        let rows = drawn(
            &lone_agent_track(&walk_transcript()),
            (90, 24),
            "▾ Now",
            false,
        );
        let column = |row: usize, text: &str| {
            let at = rows[row].find(text).unwrap();
            rows[row][..at].chars().count()
        };
        assert_eq!(column(2, "· fix"), column(3, "~17s"));
        assert_eq!(column(2, "· fix"), column(4, "runs 4 of 10"));
        assert_eq!(column(2, "● verify"), column(4, "of ~30s"));
        let below = below_the_rule(&rows, "verify");
        assert_eq!(below[..5], AGENT_ROWS);
        assert_eq!(below[5], "");
        assert!(
            below[6]
                .starts_with(" ╶─ ahead  usual time and range over the last 10 successful runs ──"),
            "{}",
            below[6]
        );
        assert_eq!(
            below[7..],
            [
                "    · ship      <1s  <1s–1s   runs 10 of 10  Writes the release note.",
                "    · fix      ~17s  14s–20s  runs 4 of 10",
                "    · report                  runs 0 of 10",
            ]
        );
    }

    /// The agent's row then says what it is at, and there is room for
    /// the rows it would have alone.
    #[test]
    fn an_agent_beside_another_running_call_has_only_its_own_row() {
        use serde_json::json;
        let document = "name: main
effects:
  - name: verify
    type: dynamic
    flow: tree
    effects:
      - {name: walk, type: tool, provider: agent, params: {engine: pi, prompt: hi}}
      - {name: serve, type: tool, provider: shell, params: {command: ls}}
  - {name: ship, type: tool, provider: shell, description: Writes the release note., params: {command: ls}}
";
        let (start, now) = ("2026-01-01T17:49:14.6Z", "2026-01-01T17:49:30Z");
        let live = json!({
            "engine": "pi", "model": "large", "updated_at": now, "transcript": "walk.jsonl",
            "turns": 4, "tool_calls": 2, "tools": {"bash": {"calls": 2, "ms": 1000}},
            "current_tool": {"name": "bash", "started_at": now},
        });
        let state = json!({"prime": {"meta": {"created_at": start}, "verify": {
            "value": null, "meta": {"created_at": start, "completed_at": null},
            "walk": {"value": null, "meta": {
                "created_at": start, "completed_at": null, "provider": "agent", "live": live,
            }},
            "serve": {"value": null, "meta": {
                "created_at": start, "completed_at": null, "provider": "shell",
            }},
        }}});
        let mut track = track_at(document, &state, now);
        let transcript = walk_transcript();
        let view = oscilloscope_core::transcript::build_transcript_view(&transcript, false);
        let view = std::rc::Rc::new(view);
        oscilloscope_core::track::add_transcripts(&mut track, now, &mut |_| Some(view.clone()));
        let rows = drawn(&track, (90, 24), "▾ Now", false);
        let below = below_the_rule(&rows, "verify");
        assert_eq!(below.len(), 2, "{below:#?}");
        assert!(below[0].starts_with(" ╠═ ● walk "), "{below:#?}");
        assert!(
            below[0].ends_with("  agent · turn 4 · bash task order"),
            "{below:#?}"
        );
        assert!(below[1].starts_with(" ╚═ ● serve "), "{below:#?}");
    }

    #[test]
    fn without_a_transcript_a_lone_agent_only_says_what_it_is_doing() {
        let rows = drawn(&lone_agent_track(&[]), (90, 24), "▾ Now", false);
        let doing = "    doing    turn 4 · bash · 2 tool calls: 2 bash";
        assert_eq!(
            below_the_rule(&rows, "verify")[..3],
            [AGENT_ROWS[0], doing, ""]
        );
    }

    #[test]
    fn a_waiting_phase_without_a_history_or_a_description_has_its_name_ahead() {
        let mut track = lone_agent_track(&[]);
        for phase in &mut track.phases {
            phase.usual = None;
        }
        let rows = drawn(&track, (90, 24), "▾ Now", false);
        let below = below_the_rule(&rows, "verify");
        assert!(below[3].starts_with(" ╶─ ahead  ──"), "{}", below[3]);
        assert_eq!(
            below[4..],
            [
                "    · ship    Writes the release note.",
                "    · fix",
                "    · report",
            ]
        );
    }

    /// The calls that don't run get what the table leaves.
    #[test]
    fn ahead_comes_before_the_rows_of_calls_that_do_not_run() {
        use serde_json::json;
        let document = "name: main
effects:
  - name: build
    type: dynamic
    flow: chain
    effects:
      - {name: fetch, type: tool, provider: shell, params: {command: ls}}
      - {name: lint, type: tool, provider: shell, params: {command: ls}}
      - {name: make, type: tool, provider: shell, params: {command: ls}}
      - {name: test, type: tool, provider: shell, params: {command: ls}}
  - {name: ship, type: tool, provider: shell, params: {command: ls}}
  - {name: fix, type: tool, provider: shell, params: {command: ls}}
";
        let step = |start: &str, end: Option<&str>| {
            json!({"value": null, "meta": {
                "created_at": start, "completed_at": end, "provider": "shell",
            }})
        };
        let [first, second, third] = [1, 2, 3].map(|s| format!("2026-01-01T17:49:0{s}Z"));
        let state = json!({"prime": {"meta": {"created_at": first}, "build": {
            "value": null, "meta": {"created_at": first, "completed_at": null},
            "fetch": step(&first, Some(&second)),
            "lint": step(&second, Some(&third)),
            "make": step(&third, None),
        }}});
        let track = track_at(document, &state, "2026-01-01T17:49:05Z");
        // The rule of the opened phase and what is above it.
        let above = 6;
        let table = ["", "ahead", "ship", "fix"];
        let counted = ["make", "+ 2 more done · 1 waiting"];
        let all = ["make", "lint", "fetch", "test"];
        for (rows_below, calls, ahead) in [
            (2, &counted[..], &table[..0]),
            // Too low for the table's rule and a row.
            (4, &all, &table[..0]),
            (5, &counted, &table[..3]),
            (6, &counted, &table),
            (7, &["make", "lint", "+ 1 more done · 1 waiting"], &table),
            (8, &all, &table),
        ] {
            let rows = drawn(&track, (60, above + rows_below), "▾ Now", false);
            let below = below_the_rule(&rows, "build");
            let wanted: Vec<&str> = calls.iter().chain(ahead).copied().collect();
            assert_eq!(below.len(), wanted.len(), "{rows_below} rows: {rows:#?}");
            for (row, wanted) in below.iter().zip(wanted) {
                assert!(row.contains(wanted), "{rows_below} rows: {rows:#?}");
            }
        }
    }

    /// The table gives up its rows from the end, then its rule, and only
    /// then does the agent.
    #[test]
    fn ahead_gives_up_its_rows_before_the_agent_does() {
        let track = lone_agent_track(&walk_transcript());
        let full = drawn(&track, (90, 24), "▾ Now", false);
        let full = below_the_rule(&full, "verify");
        // The rows above the agent's own.
        let above = 6;
        for (rows_below, shown) in [(10, 10), (9, 9), (8, 8), (7, 5), (5, 5), (4, 4), (1, 1)] {
            let rows = drawn(&track, (90, above + rows_below), "▾ Now", false);
            assert_eq!(
                below_the_rule(&rows, "verify"),
                full[..shown],
                "{rows_below} rows"
            );
        }
    }

    #[test]
    fn an_agent_whose_rows_are_in_the_pane_has_none_below_it() {
        let track = lone_agent_track(&walk_transcript());
        let rows = drawn(&track, (90, 24), "▾ Now", true);
        let below = below_the_rule(&rows, "verify");
        assert_eq!(below[..2], [AGENT_ROWS[0], ""]);
        assert!(below[2].contains("╶─ ahead"), "{below:?}");
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = chrono::FixedOffset::east_opt(0).unwrap();
        let pane = lone_agent_lines(track.lone_agent.as_ref().unwrap(), &zone, &theme);
        let pane: Vec<String> = pane.iter().map(|line| format!("    {line}")).collect();
        assert_eq!(pane, AGENT_ROWS[1..]);
    }

    /// `■ Start  ── · aaaa  ── · bbbb  ── · cccc  ── ■ End` is 46 cells,
    /// and the three phases alone 26.
    #[test]
    fn start_and_end_give_way_before_the_track_wraps() {
        let names = ["aaaa", "bbbb", "cccc"];
        assert_eq!(
            rows_at(&names, true, 46),
            [["Start", "aaaa", "bbbb", "cccc", "End"]]
        );
        assert_eq!(rows_at(&names, true, 45), [names]);
        assert_eq!(rows_at(&names, true, 26), [names]);
        assert_eq!(
            rows_at(&names, true, 25),
            [vec!["aaaa", "bbbb"], vec!["cccc"]]
        );
        assert_eq!(rows_at(&names, true, 6), [["aaaa"], ["bbbb"], ["cccc"]]);
    }

    #[test]
    fn a_level_inside_the_run_has_no_start_or_end() {
        assert_eq!(rows_at(&["aaaa", "bbbb"], false, 100), [["aaaa", "bbbb"]]);
    }

    /// Drawn, it ends in `⋯`.
    #[test]
    fn a_name_wider_than_the_pane_has_a_row_to_itself() {
        assert_eq!(
            rows_at(&["aaaa", "a_name_wider_than_the_pane", "bbbb"], true, 20),
            [["aaaa"], ["a_name_wider_than_the_pane"], ["bbbb"]]
        );
    }

    /// A run can end past a branch it didn't take, or fail half way:
    /// `End` is reached all the same.
    #[test]
    fn a_phase_that_never_ran_reads_not_run_once_the_run_has_ended() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let styles = Styles::new(&theme, theme.border);
        let mut track = track_of(&["fetch", "a_else"], true, false);
        track.phases[0].status = StatusKind::Done;
        let last_two = |track: &Track| {
            let mut row = track_rows(track, true, 80, &styles, &theme).remove(0);
            let end = row.pop().unwrap();
            (row.pop().unwrap(), end)
        };
        let (phase, end) = last_two(&track);
        assert_eq!(
            (phase.name.as_str(), phase.lines[0].as_str()),
            ("a_else", "")
        );
        assert_eq!(
            (phase.name_style, end.name_style),
            (styles.muted, styles.muted)
        );
        track.run_ended = true;
        let (phase, end) = last_two(&track);
        assert_eq!((phase.glyph, phase.lines[0].as_str()), ('·', "not run"));
        assert_eq!(
            (phase.name_style, phase.line_style),
            (styles.dim, styles.dim)
        );
        assert_eq!((end.name.as_str(), end.name_style), ("End", styles.text));
    }

    /// Right of a long breadcrumb `▾ Now` has no row of its own when
    /// the opened phase needs the height.
    #[test]
    fn now_beside_the_breadcrumb_ends_in_an_ellipsis_when_it_is_cut() {
        let mut track = track_of(&["aaaaaaaaaa", "bbbb"], false, false);
        track.phases[1].status = StatusKind::Running;
        track.opened = vec![opened("bbbb", 0, Vec::new())];
        let first = drawn(&track, (30, 5), "▾ Now 17:48:02", false).remove(0);
        assert_eq!(first, " run             ▾ Now 17:48⋯");
    }

    fn took_else(name: &str) -> Hanger {
        Hanger::Else {
            name: name.to_string(),
            times: vec![None],
        }
    }

    fn failed(name: &str, handled: bool) -> Hanger {
        Hanger::Failed {
            name: name.to_string(),
            handled,
            times: vec![None],
        }
    }

    fn routine(count: usize) -> Hanger {
        Hanger::Routine {
            times: vec![None; count],
        }
    }

    /// The rows below stations with these names and hangers.
    fn hanging(phases: &[(&str, &[Hanger])], width: usize) -> Vec<String> {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let styles = Styles::new(&theme, theme.border);
        let names: Vec<&str> = phases.iter().map(|(name, _)| *name).collect();
        let mut track = track_of(&names, false, false);
        for (phase, (_, hangers)) in track.phases.iter_mut().zip(phases) {
            phase.hangers = (*hangers).into();
        }
        track_rows(&track, true, width, &styles, &theme)
            .iter()
            .flat_map(|row| hanger_rows(row, width, &styles))
            .map(|spans| spans.into_iter().map(|(text, _)| text).collect())
            .collect()
    }

    /// A station whose name has six letters puts the next one 12 cells
    /// on, as many as `└ +1 routine` takes; one with seven leaves a
    /// blank between them.
    #[test]
    fn hangers_share_a_row_unless_they_would_touch() {
        let ran_then = [routine(1)];
        assert_eq!(
            hanging(&[("aaaaaa", &ran_then), ("bbbb", &ran_then)], 80),
            ["│           └ +1 routine", "└ +1 routine"]
        );
        assert_eq!(
            hanging(&[("aaaaaaa", &ran_then), ("bbbb", &ran_then)], 80),
            ["└ +1 routine └ +1 routine"]
        );
    }

    /// The bar of one further down is in the way of the next, which
    /// goes as high as it can all the same.
    #[test]
    fn a_hanger_further_down_keeps_a_bar_up_to_its_station() {
        let long = [took_else("a_long_name")];
        let ran_then = [routine(1)];
        assert_eq!(
            hanging(
                &[("aaaa", &ran_then), ("bbbb", &long), ("cccc", &ran_then)],
                80
            ),
            [
                "│         │         └ +1 routine",
                "│         └ ◆ a_long_name → else",
                "└ +1 routine",
            ]
        );
        assert_eq!(
            hanging(
                &[
                    ("aaaaaaaa", &ran_then),
                    ("bbbb", &long),
                    ("cccc", &ran_then)
                ],
                80
            ),
            [
                "└ +1 routine  │         └ +1 routine",
                "              └ ◆ a_long_name → else",
            ]
        );
    }

    /// None is left out for being too many for one row.
    #[test]
    fn hangers_too_wide_for_one_row_go_on_below() {
        let many = [failed("one", false), failed("two", true), took_else("gate")];
        assert_eq!(
            hanging(&[("aaaa", &[routine(2)]), ("bbbb", &many)], 40),
            [
                "│         └ ✗ one failed  ✗ two failed",
                "│           ◆ gate → else",
                "└ +2 routine",
            ]
        );
    }

    /// Each row of a wrapped track has its own below it.
    #[test]
    fn a_wrapped_track_hangs_them_below_their_own_row() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let mut track = track_of(&["aaaa", "bbbb"], false, true);
        track.phases[0].hangers = [took_else("x")].into();
        track.phases[1].hangers = [routine(1)].into();
        assert_eq!(
            drawn_rows(&track, 18, 20, &theme),
            [
                " run",
                " · aaaa",
                " not run",
                "",
                " └ ◆ x → else",
                " · bbbb",
                " not run",
                "",
                " └ +1 routine",
            ]
        );
    }

    /// The rows drawn of `track`, without the blank ones at the end.
    fn drawn_rows(track: &Track, width: u16, height: u16, theme: &Theme) -> Vec<String> {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        let zone = chrono::FixedOffset::east_opt(0).unwrap();
        terminal
            .draw(|f| {
                let crumb = vec![Span::raw(" run")];
                let (border, area) = (theme.border, f.area());
                draw_track(
                    f,
                    area,
                    track,
                    crumb,
                    Head::Stations { now: "▾ Now" },
                    0,
                    false,
                    border,
                    theme,
                    &zone,
                );
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let mut rows: Vec<String> = (0..height)
            .map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect())
            .map(|row: String| row.trim_end().to_string())
            .collect();
        while rows.last().is_some_and(String::is_empty) {
            rows.pop();
        }
        rows
    }

    /// A failure that was handled is in the warning colour, one that
    /// wasn't in the failure's own.
    #[test]
    fn a_failures_colour_says_whether_it_was_handled() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let styles = Styles::new(&theme, theme.border);
        let glyph = |hanger: Hanger| {
            let (text, style) = hanger_spans(&hanger, &styles, &theme).remove(0);
            (text, style.fg)
        };
        assert_eq!(
            glyph(failed("a", true)),
            ("✗ ".to_string(), Some(theme.warning))
        );
        assert_eq!(
            glyph(failed("a", false)),
            ("✗ ".to_string(), Some(theme.status_failed))
        );
        let warning = Hanger::Warning {
            message: "slow".to_string(),
            times: vec![None],
        };
        assert_eq!(glyph(warning), ("▲ ".to_string(), Some(theme.warning)));
    }

    #[test]
    fn every_row_scrolls_by_the_same_cells() {
        let line = |text: &str| vec![(text.to_string(), Style::default())];
        let below = vec![
            Below::Fixed(line("rule")),
            Below::Row(line("a 0123456789"), None),
            Below::Row(line("b 01234567890123456789"), None),
            Below::Row(line("c 0"), None),
        ];
        let (lines, max_scroll) = scroll_rows(below, 11, 10);
        assert_eq!(max_scroll, 12);
        let texts: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        assert_eq!(texts, ["rule", "9", "901234567⋯", ""]);
    }
}
