//! Draws the Flow's track and the running phase below it
//! (`design/tui-design.md` §2.3, issue #941) from
//! [`oscilloscope_core::track`].

use crate::theme::Theme;
use crate::tui::{tape_glyph, tape_glyph_style};
use oscilloscope_core::format::{format_duration, format_tokens};
use oscilloscope_core::names::{display_width, pad_display_width, truncate_display_width};
use oscilloscope_core::rail::{Detail, EdgeStyle, Headline, Station, edge_style};
use oscilloscope_core::render::RowKind;
use oscilloscope_core::track::{Doing, OpenRow, Opened, Shown, Track, fit_rows, rows_wanted};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

/// The cells a row's time takes, right-aligned after its name.
const TIME_WIDTH: usize = 8;
const JOIN: &str = "── ";

pub(crate) struct Styles {
    pub text: Style,
    pub muted: Style,
    pub dim: Style,
    pub border: Style,
    pub accent: Style,
    pub secondary: Style,
}

impl Styles {
    pub fn new(theme: &Theme, border: ratatui::style::Color) -> Self {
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

/// The track's rows of stations, each no wider than `width`; `Start` and
/// `End` stand on it only where `edges` says so and there is room.
fn track_rows(
    track: &Track,
    edges: bool,
    width: usize,
    styles: &Styles,
    theme: &Theme,
) -> Vec<Vec<Stop>> {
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
    }
    let total = |stops: &[Stop]| {
        stops.iter().map(|s| s.width + 1).sum::<usize>() + 3 * stops.len().saturating_sub(1)
    };
    if let Some((start, end)) = track.edges.as_ref().filter(|_| edges) {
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

pub(crate) fn doing_spans(row: &OpenRow, styles: &Styles, theme: &Theme) -> Spans {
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
            let (kind_style, dot, text) = match edge_style(row.status) {
                EdgeStyle::Live => (styles.accent, styles.dim, styles.text),
                EdgeStyle::Past => (styles.muted, styles.dim, styles.muted),
                EdgeStyle::Ahead => (styles.muted, styles.muted, styles.muted),
            };
            out.push((kind.to_string(), kind_style));
            if !parts.is_empty() {
                out.push((" · ".to_string(), dot));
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

/// What the pane tells the keys: how far the rows below the rule can
/// scroll sideways, and what they can select.
pub struct Drawn {
    pub max_scroll: usize,
    /// The stations drawn, `Start` among them unless it gave way. `End`
    /// is never one to select.
    pub stations: Vec<String>,
    /// The lanes and calls that have a row, from the top.
    pub rows: Vec<String>,
}

/// The opened phases, each a rule and its rows, in `left` rows.
fn opened_rows(
    track: &Track,
    mut left: usize,
    name_end: usize,
    notch: Option<usize>,
    width: usize,
    styles: &Styles,
    theme: &Theme,
) -> Vec<Below> {
    let mut below = Vec::new();
    let phases = track.opened.len();
    for (i, opened) in track.opened.iter().enumerate() {
        let later: usize = phases - i - 1;
        let room = (left / (later + 1)).max(1);
        if left == 0 {
            break;
        }
        let notch = notch.filter(|_| i == 0);
        below.push(Below::Rule(rule(opened, notch, width, styles)));
        let shown = fit_rows(&opened.rows, room - 1);
        left = left.saturating_sub(1 + shown.len());
        for row in shown {
            below.push(match row.what {
                Shown::Row(r) => Below::Row(
                    row_spans(&row.joint, r, name_end, styles, theme),
                    Some(r.path.clone()),
                ),
                Shown::More(text) => {
                    Below::Row(vec![(row.joint, styles.border), (text, styles.muted)], None)
                }
            });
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
        for line in station_lines(row) {
            lines.push(window(line, 0, width + 1));
        }
    }
    let notch = rows.last().and_then(|row| {
        let at = row.iter().position(|s| s.running)?;
        Some(starts(row)[at])
    });
    let below = opened_rows(track, opened, name_end, notch, width, styles, theme);
    lines.extend(scroll_rows(below, 0, width).0);
    lines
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
    let rows = track_rows(track, true, width, &styles, theme);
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
    // Now shares the breadcrumb's row when a row of its own would
    // cost a running call its own, and only right of the breadcrumb.
    let own_now_row = running
        .is_some_and(|(row, x)| row > 0 || head + 1 + wanted <= height || crumb_width + 2 > x + 1);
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
    }
    let name_end = if area.width >= 185 { 46 } else { 40 };
    let notch = running
        .filter(|(row, _)| *row + 1 == rows.len())
        .map(|(_, x)| x);
    let left = height.saturating_sub(lines.len());
    let below = opened_rows(track, left, name_end, notch, width, &styles, theme);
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeName;
    use oscilloscope_core::model::StatusKind;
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
