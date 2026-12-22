//! Draws the Flow's track and the running phase below it
//! (`design/tui-design.md` §2.3, issue #941) from
//! [`oscilloscope_core::track`].

use crate::theme::Theme;
use crate::tui::{tape_glyph, tape_glyph_style};
use oscilloscope_core::format::{format_duration, format_tokens};
use oscilloscope_core::hangers::Hanger;
use oscilloscope_core::model::StatusKind;
use oscilloscope_core::names::{display_width, pad_display_width, truncate_display_width};
use oscilloscope_core::rail::{Detail, EdgeStyle, Headline, Station, edge_style};
use oscilloscope_core::render::RowKind;
use oscilloscope_core::track::{
    Doing, OpenRow, Opened, Shown, Track, fit_rows, rows_wanted, running_rows_fit,
};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

/// The cells a row's time takes, right-aligned after its name.
pub(crate) const TIME_WIDTH: usize = 8;
const JOIN: &str = "── ";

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

/// The track's rows of stations, each no wider than `width`.
fn track_rows(track: &Track, width: usize, styles: &Styles, theme: &Theme) -> Vec<Vec<Stop>> {
    let mut stops: Vec<Stop> = track
        .phases
        .iter()
        .map(|phase| {
            let time = phase.time_s.map(format_duration).unwrap_or_default();
            let tokens = phase.tokens.map(format_tokens).unwrap_or_default();
            let glyph = tape_glyph(RowKind::Unknown, phase.status);
            let base = stop(glyph, &phase.name, [time, tokens]);
            match edge_style(phase.status) {
                EdgeStyle::Past => Stop {
                    join: styles.muted,
                    glyph_style: tape_glyph_style(RowKind::Unknown, phase.status, theme),
                    name_style: styles.text,
                    line_style: styles.muted,
                    ..base
                },
                EdgeStyle::Live => Stop {
                    join: styles.accent,
                    glyph_style: styles.accent,
                    name_style: styles.accent,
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
            .map(|h| hanger_spans(h, styles, theme))
            .collect();
    }
    let total = |stops: &[Stop]| {
        stops.iter().map(|s| s.width + 1).sum::<usize>() + 3 * stops.len().saturating_sub(1)
    };
    if let Some((start, end)) = &track.edges {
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

fn station_lines(row: &[Stop]) -> [Spans; 3] {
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
            out[line + 1].push((pad_display_width(text, s.width + 1), s.line_style));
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

fn rule(opened: &Opened, notch: Option<usize>, width: usize, styles: &Styles) -> Spans {
    let mut out: Spans = vec![
        ("╶─ ".to_string(), styles.border),
        (format!("{}  ", opened.name), styles.accent),
    ];
    let mut text = String::new();
    if let Some((kind, section)) = &opened.section {
        if *kind == RowKind::Loop {
            text.push_str("⟳ ");
        }
        text.push_str(section);
        text.push_str(" · ");
    }
    text.push_str(&format!("{} running ", opened.running_calls));
    out.push((text, styles.muted));
    let used: usize = out.iter().map(|(t, _)| display_width(t)).sum();
    let end = width.saturating_sub(1);
    match notch.filter(|&x| x >= used && x < end) {
        Some(x) => {
            out.push(("─".repeat(x - used), styles.border));
            out.push(("┴".to_string(), styles.accent));
            out.push(("─".repeat(end - x - 1), styles.border));
        }
        None => out.push(("─".repeat(end.saturating_sub(used)), styles.border)),
    }
    out.push(("╴".to_string(), styles.border));
    out
}

fn doing_spans(row: &OpenRow, styles: &Styles, theme: &Theme) -> Spans {
    let mut out = Spans::new();
    match &row.doing {
        Doing::Section(text) => {
            out.push(("⟳ ".to_string(), styles.secondary));
            out.push((text.clone(), styles.muted));
        }
        Doing::Steps(steps) => {
            for (i, step) in steps.iter().enumerate() {
                let edge = edge_style(step.status);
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
                    EdgeStyle::Live => (styles.accent, styles.accent),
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
            let live = edge_style(row.status) == EdgeStyle::Live;
            let (kind_style, text) = if live {
                (styles.accent, styles.text)
            } else {
                (styles.muted, styles.muted)
            };
            out.push((kind.to_string(), kind_style));
            if !parts.is_empty() {
                out.push((" · ".to_string(), styles.dim));
                out.push((parts.join(" · "), text));
            }
        }
    }
    out
}

fn row_spans(joint: &str, row: &OpenRow, name_end: usize, styles: &Styles, theme: &Theme) -> Spans {
    let edge = edge_style(row.status);
    let call = matches!(row.doing, Doing::Call(..));
    let glyph_kind = match &row.doing {
        Doing::Section(text) if text.starts_with("pass ") => RowKind::Loop,
        _ => RowKind::Unknown,
    };
    let (glyph_style, name_style, time_style) = match edge {
        EdgeStyle::Live if call => (styles.accent, styles.text, styles.text),
        EdgeStyle::Live => (styles.accent, styles.accent, styles.text),
        EdgeStyle::Past => (
            tape_glyph_style(glyph_kind, row.status, theme),
            styles.text,
            styles.muted,
        ),
        EdgeStyle::Ahead => (styles.dim, styles.muted, styles.muted),
    };
    let room = name_end.saturating_sub(display_width(joint) + 2);
    let name = if display_width(&row.name) > room {
        let kept = truncate_display_width(&row.name, room.saturating_sub(1));
        format!("{}⋯", kept.trim_end_matches(['⋯', '…']))
    } else {
        row.name.clone()
    };
    let time = row.time_s.map(format_duration).unwrap_or_default();
    let mut out = vec![
        (joint.to_string(), styles.border),
        (
            format!("{} ", tape_glyph(glyph_kind, row.status)),
            glyph_style,
        ),
        (pad_display_width(&name, room), name_style),
        (format!("{time:>TIME_WIDTH$}  "), time_style),
    ];
    out.extend(doing_spans(row, styles, theme));
    out
}

/// A line below the track. Only a phase's rows scroll sideways; one
/// that stands for a lane or a call has its path.
enum Below {
    Rule(Spans),
    Row(Spans, Option<String>),
}

/// The lines moved `scroll` cells, with how far they can move. Every row
/// moves the same, however long its own text, so the columns stay in line.
fn scroll_rows(below: Vec<Below>, scroll: usize, width: usize) -> (Vec<Line<'static>>, usize) {
    let max_scroll = below
        .iter()
        .map(|line| match line {
            Below::Rule(_) => 0,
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
            Below::Rule(spans) => window(spans, 0, width),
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

/// The breadcrumb, `▾ Now`, the track and the opened phase, in `area`.
#[allow(clippy::too_many_arguments)]
pub fn draw_track(
    frame: &mut ratatui::Frame,
    area: Rect,
    track: &Track,
    breadcrumb: Vec<Span<'static>>,
    now_text: &str,
    scroll: usize,
    border: ratatui::style::Color,
    theme: &Theme,
) -> Drawn {
    let styles = Styles::new(theme, border);
    let width = (area.width as usize).saturating_sub(2);
    let height = area.height as usize;
    let rows = track_rows(track, width, &styles, theme);
    let running = rows.iter().enumerate().find_map(|(i, row)| {
        let at = row.iter().position(|s| s.running)?;
        Some((i, starts(row)[at]))
    });
    let wanted: usize = track
        .opened
        .iter()
        .map(|o| 1 + rows_wanted(&o.rows))
        .sum::<usize>();
    let crumb_width: usize = breadcrumb.iter().map(|s| display_width(&s.content)).sum();
    let head = 1 + 3 * rows.len();
    let mut hangers: Vec<Vec<Spans>> = rows
        .iter()
        .map(|row| hanger_rows(row, width, &styles))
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
    let indent = |line: Line<'static>| {
        let mut spans = vec![Span::raw(" ")];
        spans.extend(line.spans);
        Line::from(spans)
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
        for line in station_lines(row) {
            // The last station's own padding never counts as text.
            lines.push(indent(window(line, 0, width + 1)));
        }
        for line in std::mem::take(&mut hangers[i]) {
            lines.push(indent(window(line, 0, width)));
        }
    }
    let name_end = if area.width >= 185 { 46 } else { 40 };
    let mut below: Vec<Below> = Vec::new();
    let mut left = height.saturating_sub(lines.len());
    let phases = track.opened.len();
    for (i, opened) in track.opened.iter().enumerate() {
        let room = opened_room(left, phases - i);
        let notch = running
            .filter(|(row, _)| i == 0 && *row + 1 == rows.len())
            .map(|(_, x)| x);
        if left == 0 {
            break;
        }
        below.push(Below::Rule(rule(opened, notch, width, &styles)));
        let shown = fit_rows(&opened.rows, room - 1);
        left = left.saturating_sub(1 + shown.len());
        for row in shown {
            below.push(match row.what {
                Shown::Row(r) => Below::Row(
                    row_spans(&row.joint, r, name_end, &styles, theme),
                    Some(r.path.clone()),
                ),
                Shown::More(text) => {
                    Below::Row(vec![(row.joint, styles.border), (text, styles.muted)], None)
                }
            });
        }
    }
    let rows = below
        .iter()
        .take(height.saturating_sub(lines.len()))
        .filter_map(|line| match line {
            Below::Row(_, path) => path.clone(),
            Below::Rule(_) => None,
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
        track_rows(&track, width, &Styles::new(&theme, theme.border), &theme)
            .into_iter()
            .map(|row| row.into_iter().map(|s| s.name).collect())
            .collect()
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
                    hangers: [].into(),
                })
                .collect(),
            opened: Vec::new(),
        }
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
            let mut row = track_rows(track, 80, &styles, &theme).remove(0);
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
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let mut track = track_of(&["aaaaaaaaaa", "bbbb"], false, false);
        track.phases[1].status = StatusKind::Running;
        track.opened = vec![Opened {
            phase: "bbbb".to_string(),
            name: "bbbb".to_string(),
            section: None,
            running_calls: 0,
            rows: Vec::new(),
        }];
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(30, 5)).unwrap();
        terminal
            .draw(|f| {
                draw_track(
                    f,
                    f.area(),
                    &track,
                    vec![Span::raw(" run")],
                    "▾ Now 17:48:02",
                    0,
                    theme.border,
                    &theme,
                );
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let first: String = (0..30).map(|x| buffer[(x, 0)].symbol()).collect();
        assert_eq!(first, " run             ▾ Now 17:48⋯ ");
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
        track_rows(&track, width, &styles, &theme)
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
            drawn(&track, 18, 20, &theme),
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
    fn drawn(track: &Track, width: u16, height: u16, theme: &Theme) -> Vec<String> {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                let crumb = vec![Span::raw(" run")];
                draw_track(f, f.area(), track, crumb, "▾ Now", 0, theme.border, theme);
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
            Below::Rule(line("rule")),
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
