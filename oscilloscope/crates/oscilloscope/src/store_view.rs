//! Draws the Store (`design/tui-design.md` §2.4, issue #956) from
//! [`oscilloscope_core::data_store`]: what the run has stored as a
//! list, the selected entry beside it, or below it on a narrow screen.

use crate::theme::Theme;
use oscilloscope_core::data_store::{
    Body, DataStoreScreen, FRESH_S, JsonTone, Mark, SHELL_NOTE, Sections, SelectedEntry, StoreList,
    StoreRow, Tone, json_lines,
};
use oscilloscope_core::format::{ClockZone, format_bytes, format_clock_time, format_duration};
use oscilloscope_core::names::{display_width, pad_display_width, truncate_display_width};
use oscilloscope_core::observe::duration_seconds;
use oscilloscope_core::screens::TapeHead;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

/// From this width the selected entry stands beside the list.
const BESIDE_WIDTH: usize = 98;
/// From this width the list beside an entry has its `VALUE` column.
const VALUE_BESIDE_WIDTH: usize = 148;
/// The list's width without `VALUE`.
const NARROW_LIST: usize = 57;
/// The cells of `WRITTEN`, right-aligned.
const WRITTEN: usize = 8;
/// The cells `SIZE` takes after `WRITTEN`.
const SIZE: usize = 8;
/// The cells of a label (`By`, `Refer`) in the selected entry.
const LABEL: usize = 9;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Styles {
    text: Style,
    title: Style,
    muted: Style,
    dim: Style,
    border: Style,
    pane: Style,
    accent: Style,
    reference: Style,
    secondary: Style,
    warning: Style,
}

impl Styles {
    fn new(theme: &Theme) -> Self {
        let fg = |color| Style::default().fg(color);
        Styles {
            text: fg(theme.text),
            title: fg(theme.text).add_modifier(Modifier::BOLD),
            muted: fg(theme.fg_muted),
            dim: fg(theme.dim),
            border: fg(theme.border),
            pane: fg(theme.border_focused),
            accent: fg(theme.accent_primary).add_modifier(Modifier::BOLD),
            reference: fg(theme.accent_primary),
            secondary: fg(theme.accent_secondary).add_modifier(Modifier::BOLD),
            warning: fg(theme.warning),
        }
    }
}

type Spans = Vec<Span<'static>>;

fn width_of(spans: &[Span]) -> usize {
    spans.iter().map(|s| display_width(&s.content)).sum()
}

/// `spans` in `width` cells, cut with `⋯` right after the last word.
fn cut(mut spans: Spans, width: usize) -> Spans {
    if width_of(&spans) <= width {
        return spans;
    }
    let mut left = width.saturating_sub(1);
    let mut kept: Spans = Vec::new();
    for span in spans.drain(..) {
        let cells = display_width(&span.content);
        if cells <= left {
            left -= cells;
            kept.push(span);
            continue;
        }
        let mut part = truncate_display_width(&span.content, left + 1);
        if part.ends_with('⋯') {
            part.pop();
        }
        kept.push(Span::styled(part, span.style));
        break;
    }
    while let Some(last) = kept.pop() {
        let text = last.content.trim_end().to_string();
        if !text.is_empty() {
            kept.push(Span::styled(format!("{text}⋯"), last.style));
            break;
        }
    }
    kept
}

/// `spans` over `width` cells, filled with spaces.
fn padded(mut spans: Spans, width: usize) -> Spans {
    let used = width_of(&spans);
    if used < width {
        spans.push(Span::raw(" ".repeat(width - used)));
    }
    spans
}

/// `╶─ State · 21 values ────╴` between a blank cell on each side.
fn section_rule(title: Spans, width: usize, styles: &Styles) -> Line<'static> {
    let mut spans = vec![Span::styled(" ╶─ ", styles.pane)];
    spans.extend(cut(title, width.saturating_sub(7)));
    let used = width_of(&spans) + 3;
    spans.push(Span::styled(
        format!(" {}╴ ", "─".repeat(width.saturating_sub(used))),
        styles.pane,
    ));
    Line::from(spans)
}

/// Where the list's columns end: `WRITTEN`, and `VALUE`'s width when
/// it is shown.
struct Columns {
    width: usize,
    written: usize,
    value: Option<usize>,
}

impl Columns {
    fn new(width: usize) -> Self {
        let written = if width >= 100 { 56 } else { 48 };
        let from = written + SIZE + 2;
        Columns {
            width,
            written,
            value: (width >= from + 10).then(|| width - from),
        }
    }
}

/// The clock time of a write, or its age while it is fresh and the run
/// goes on (`now` is `None` once it has ended).
fn written_text(ts: &str, now: Option<&str>, zone: &dyn ClockZone) -> (String, bool) {
    match now
        .and_then(|now| duration_seconds(ts, now))
        .filter(|age| (0.0..FRESH_S).contains(age))
    {
        Some(age) => (format!("{} ago", format_duration(age)), true),
        None => (format_clock_time(ts, zone).unwrap_or_default(), false),
    }
}

fn list_row(
    row: &StoreRow,
    under_cursor: bool,
    columns: &Columns,
    styles: &Styles,
    selection: ratatui::style::Color,
    now: Option<&str>,
    zone: &dyn ClockZone,
) -> Line<'static> {
    let glyph_at = 3 + 2 * row.depth;
    let cursor = if under_cursor { " ❯" } else { "" };
    let mut spans = vec![Span::styled(
        pad_display_width(cursor, glyph_at),
        styles.accent,
    )];
    let (glyph, glyph_style) = match row.mark {
        Mark::Stored | Mark::File => (' ', styles.text),
        Mark::Running => ('●', styles.accent),
        Mark::Asks => ('?', styles.secondary),
        Mark::Failed { .. } => ('✗', styles.warning),
        Mark::Decision => ('◆', styles.secondary),
        Mark::Folded => ('▹', styles.dim),
        Mark::Opened => ('▾', styles.dim),
    };
    let name_style = match (row.mark, &row.path) {
        (Mark::Running, _) => styles.accent,
        (Mark::Asks, _) => styles.secondary,
        (_, None) => styles.dim,
        _ => styles.text,
    };
    if row.path.is_some() {
        spans.push(Span::styled(format!("{glyph} "), glyph_style));
    }
    let written = row.written.as_deref().map(|ts| written_text(ts, now, zone));
    let time = if written.is_some() { WRITTEN + 1 } else { 1 };
    let name_width = (columns.written - time).saturating_sub(width_of(&spans));
    spans.push(Span::styled(
        truncate_display_width(&row.name, name_width),
        name_style,
    ));
    let mut spans = padded(spans, columns.written - WRITTEN);
    if row.path.is_some() && width_of(&spans) == columns.written - WRITTEN {
        let (text, fresh) = written.unwrap_or_default();
        let style = if fresh { styles.accent } else { styles.dim };
        spans.push(Span::styled(format!("{text:>WRITTEN$}"), style));
    }
    let mut spans = padded(spans, columns.written);
    let size = match (row.size, row.mark) {
        (Some(size), _) => format_bytes(size),
        (None, Mark::Failed { .. } | Mark::File) => "—".to_string(),
        _ => String::new(),
    };
    spans.push(Span::styled(format!("{size:>SIZE$}"), styles.dim));
    if let Some(width) = columns.value {
        spans.push(Span::raw("  "));
        let value = row
            .value
            .iter()
            .map(|(tone, text)| {
                let style = match tone {
                    Tone::Value => styles.muted,
                    Tone::Quiet => styles.dim,
                    Tone::Running => styles.text,
                    Tone::Failed => styles.warning,
                };
                Span::styled(text.clone(), style)
            })
            .collect();
        spans.extend(cut(value, width - 1));
    }
    let mut spans = padded(cut(spans, columns.width - 1), columns.width - 1);
    if under_cursor {
        let color = selection;
        for (i, span) in spans.iter_mut().enumerate() {
            // The gutter before the cursor keeps the pane's own ground.
            if i > 0 {
                span.style = span.style.bg(color);
            }
        }
        spans[0] = Span::styled(
            spans[0].content.trim_start().to_string(),
            spans[0].style.bg(color),
        );
        spans.insert(0, Span::raw(" "));
    }
    Line::from(spans)
}

/// The first row on the screen: `top`, moved only as far as keeps the
/// cursor among the `height` rows shown.
fn window_top(top: usize, cursor: Option<usize>, rows: usize, height: usize) -> usize {
    let top = top.min(rows.saturating_sub(height));
    match cursor {
        Some(at) if at < top => at,
        Some(at) if at >= top + height => at + 1 - height,
        _ => top,
    }
}

/// The files and the calls out on one row, its first cells the
/// cursor's.
fn one_row_sections(
    screen: &DataStoreScreen,
    under_cursor: bool,
    width: usize,
    selection: ratatui::style::Color,
    s: &Styles,
) -> Line<'static> {
    let named = |count: usize, names: &str| match (count, names) {
        (0, _) => "none".to_string(),
        (_, "") => count.to_string(),
        _ => format!("{count} · {names}"),
    };
    let calls = named(calls_listed(screen), "");
    let head = |name: &str| Span::styled(name.to_string(), s.title);
    let after = format!("   Calls Out {calls}");
    let room = width.saturating_sub(4 + "Files ".len() + display_width(&after));
    let files = named(screen.files.len(), &screen.files.join(", "));
    let mut spans = vec![Span::styled(
        if under_cursor { "❯ " } else { "  " },
        s.accent,
    )];
    spans.push(head("Files "));
    spans.push(Span::styled(truncate_display_width(&files, room), s.muted));
    spans.push(Span::styled("   ", s.muted));
    spans.push(head("Calls Out "));
    spans.push(Span::styled(calls, s.muted));
    let mut spans = padded(cut(spans, width - 2), width - 2);
    if under_cursor {
        for span in &mut spans {
            span.style = span.style.bg(selection);
        }
    }
    spans.insert(0, Span::raw(" "));
    Line::from(spans)
}

/// How many calls out the list has rows for.
fn calls_listed(screen: &DataStoreScreen) -> usize {
    screen.lists.first().map_or(0, |list| {
        list.rows
            .len()
            .saturating_sub(list.state_rows + list.file_rows)
    })
}

/// The files and the calls out, each under its heading. `row` draws the
/// list's row at an index.
fn sections_apart(
    screen: &DataStoreScreen,
    list: &StoreList,
    width: usize,
    ended: bool,
    s: &Styles,
    row: &dyn Fn(usize) -> Line<'static>,
) -> Vec<Line<'static>> {
    let quiet = |text: &str| Line::from(Span::styled(format!("     {text}"), s.dim));
    let rule = |name: &str, count: usize| {
        let count = match count {
            0 => "none".to_string(),
            n => n.to_string(),
        };
        let title = vec![
            Span::styled(name.to_string(), s.title),
            Span::styled(format!(" · {count}"), s.muted),
        ];
        section_rule(title, width, s)
    };
    let calls_at = list.state_rows + list.file_rows;
    let calls = list.rows.len() - calls_at;
    let mut lines = vec![rule("Files", list.file_rows)];
    if list.file_rows == 0 {
        lines.push(quiet(match screen.files_in_all {
            0 => "no write or edit by an agent found",
            _ => "no file matches the search",
        }));
    }
    lines.extend((list.state_rows..calls_at).map(row));
    lines.push(quiet(SHELL_NOTE));
    lines.push(rule("Calls Out", calls));
    lines.extend((calls_at..list.rows.len()).map(row));
    if calls == 0 {
        lines.push(quiet(
            match (screen.calls_out, screen.plan_calls_out, ended) {
                (0, false, _) => "the plan has no HTTP, database or service step",
                (0, true, false) => "no step has called out yet",
                (0, true, true) => "no step called out",
                _ => "no call matches the search",
            },
        ));
    }
    lines
}

/// A reference over lines of `first` and then `rest` cells, broken at
/// its dots, so that no part of it is lost.
fn reference_lines(reference: &str, first: usize, rest: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for (i, part) in reference.split('.').enumerate() {
        let part = if i == 0 {
            part.to_string()
        } else {
            format!(".{part}")
        };
        let width = if lines.len() == 1 { first } else { rest };
        let last = lines.last_mut().expect("one line at least");
        if !last.is_empty() && display_width(last) + display_width(&part) > width {
            lines.push(part);
        } else {
            last.push_str(&part);
        }
    }
    lines
        .iter()
        .enumerate()
        .flat_map(|(i, line)| {
            let own = if i == 0 { first } else { rest };
            // Only a part longer than its line is broken elsewhere.
            let fits = display_width(line) <= own;
            wrap_text(line, if fits { own } else { first.min(rest) })
        })
        .collect()
}

/// `text` over lines of `width` cells, broken at spaces; a word longer
/// than a line is broken where the line ends.
fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    for line in text.replace('\t', "    ").lines() {
        let mut rest = line.trim_end();
        loop {
            let (mut used, mut end, mut space) = (0, rest.len(), None);
            for (at, ch) in rest.char_indices() {
                if ch == ' ' && !rest[..at].trim().is_empty() {
                    space = Some(at);
                }
                used += display_width(ch.encode_utf8(&mut [0; 4]));
                if used > width {
                    end = at.max(rest.chars().next().map_or(0, char::len_utf8));
                    break;
                }
            }
            if end == rest.len() {
                out.push(rest.to_string());
                break;
            }
            let end = space.unwrap_or(end);
            out.push(rest[..end].trim_end().to_string());
            rest = rest[end..].trim_start();
        }
    }
    out
}

/// The selected value's lines as last laid out. The screen is drawn ten
/// times a second while a run goes on, and a value can be megabytes.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct ValueLines {
    of: Option<ValueKey>,
    lines: Vec<Spans>,
}

#[derive(Debug, Clone, PartialEq)]
struct ValueKey {
    path: String,
    failed: bool,
    body: Body,
    width: usize,
    styles: Styles,
}

impl ValueLines {
    fn of(&mut self, entry: &SelectedEntry, width: usize, styles: &Styles) -> &[Spans] {
        let is_same = self.of.as_ref().is_some_and(|of| {
            (of.width, of.failed, &of.styles) == (width, entry.failed, styles)
                && of.path == entry.path
                && of.body == entry.body
        });
        if !is_same {
            self.lines = body_lines(entry, width, styles);
            self.of = Some(ValueKey {
                path: entry.path.clone(),
                failed: entry.failed,
                body: entry.body.clone(),
                width,
                styles: *styles,
            });
        }
        &self.lines
    }
}

/// The value, whole, over lines of `width` cells.
fn body_lines(entry: &SelectedEntry, width: usize, styles: &Styles) -> Vec<Spans> {
    match &entry.body {
        Body::Nothing => Vec::new(),
        Body::Call { request, reply } => call_lines(entry, request, reply, width, styles),
        Body::Text(text) => {
            let style = if entry.failed {
                styles.warning
            } else {
                styles.text
            };
            wrap_text(text, width)
                .into_iter()
                .map(|line| vec![Span::styled(line, style)])
                .collect()
        }
        Body::Json(value) => json_lines(value, width)
            .into_iter()
            .flat_map(|line| {
                let spans = line.into_iter().map(|(tone, text)| {
                    let style = match tone {
                        JsonTone::Key => styles.reference,
                        JsonTone::Value => styles.text,
                        JsonTone::Punctuation => styles.dim,
                    };
                    Span::styled(text, style)
                });
                broken(spans.collect(), width)
            })
            .collect(),
    }
}

/// What a call out sent, then what came back.
fn call_lines(
    entry: &SelectedEntry,
    request: &serde_json::Value,
    reply: &Body,
    width: usize,
    styles: &Styles,
) -> Vec<Spans> {
    let part = |body: Body, failed: bool| {
        let entry = SelectedEntry {
            body,
            failed,
            ..entry.clone()
        };
        body_lines(&entry, width, styles)
    };
    let mut lines = match request {
        serde_json::Value::Null => vec![vec![Span::styled("not recorded", styles.dim)]],
        request => part(Body::Json(request.clone()), false),
    };
    let reply = part(reply.clone(), entry.failed);
    if !reply.is_empty() {
        let name = if entry.failed { "Error" } else { "Reply" };
        lines.push(Vec::new());
        lines.push(vec![Span::styled(name, styles.title)]);
        lines.extend(reply);
    }
    lines
}

/// One line of JSON over as many lines as it needs, each as far in as
/// the first.
fn broken(spans: Spans, width: usize) -> Vec<Spans> {
    if width_of(&spans) <= width {
        return vec![spans];
    }
    let lead = spans
        .first()
        .map_or(0, |s| s.content.len() - s.content.trim_start().len())
        .min(width / 2);
    let (mut lines, mut line, mut used) = (Vec::new(), Vec::new(), 0);
    for span in spans {
        let mut part = String::new();
        for ch in span.content.chars() {
            let cells = display_width(ch.encode_utf8(&mut [0; 4]));
            if used + cells > width {
                line.push(Span::styled(std::mem::take(&mut part), span.style));
                lines.push(std::mem::replace(
                    &mut line,
                    vec![Span::raw(" ".repeat(lead))],
                ));
                used = lead;
            }
            part.push(ch);
            used += cells;
        }
        line.push(Span::styled(part, span.style));
    }
    lines.push(line);
    lines
}

/// The lines about the selected entry, above its value.
fn entry_lines(
    entry: &SelectedEntry,
    width: usize,
    styles: &Styles,
    now: Option<&str>,
    zone: &dyn ClockZone,
) -> Vec<Line<'static>> {
    let room = width.saturating_sub(2);
    let line = |label: &str, spans: Spans| {
        let mut all = vec![
            Span::raw(" "),
            Span::styled(pad_display_width(label, LABEL), styles.dim),
        ];
        all.extend(spans);
        Line::from(cut(all, width - 1))
    };
    let mut lines = vec![path_line(&entry.names, room, styles), Line::default()];
    if let Some(by) = &entry.by {
        lines.push(line("By", vec![Span::styled(by.clone(), styles.text)]));
    }
    if let Some(ts) = &entry.written {
        let clock = format_clock_time(ts, zone).unwrap_or_default();
        let mut spans = vec![Span::styled(clock, styles.text)];
        let (age, fresh) = written_text(ts, now, zone);
        if fresh {
            spans.push(Span::styled(format!(" · {age}"), styles.accent));
        }
        if let Some(took) = entry.took_s {
            let took = format!(" · took {}", format_duration(took));
            spans.push(Span::styled(took, styles.muted));
        }
        lines.push(line(if entry.failed { "Failed" } else { "Written" }, spans));
    }
    let style = if entry.failed {
        styles.warning
    } else {
        styles.text
    };
    lines.push(line(
        "Holds",
        vec![Span::styled(entry.holds.clone(), style)],
    ));
    if let Some(reference) = &entry.reference {
        let room = width.saturating_sub(3 + LABEL);
        for (i, part) in reference_lines(reference, room, room)
            .into_iter()
            .enumerate()
        {
            let label = if i == 0 { "Refer" } else { "" };
            lines.push(line(label, vec![Span::styled(part, styles.reference)]));
        }
    }
    let when = entry
        .usable_after
        .as_ref()
        .map(|phase| format!("a later step can use it once {phase} has finished"));
    let how = entry.only_in_expressions.then(|| {
        "a template can't name it; this expression works in if:, while: and expect:".to_string()
    });
    for text in how.into_iter().chain(when) {
        for part in wrap_text(&text, room.saturating_sub(LABEL)) {
            lines.push(line("", vec![Span::styled(part, styles.dim)]));
        }
    }
    lines.push(Line::default());
    lines
}

/// The entry's path by name, or as many of its last three parts as
/// fit; its own name stands out.
fn path_line(names: &[String], width: usize, styles: &Styles) -> Line<'static> {
    let Some((name, within)) = names.split_last() else {
        return Line::default();
    };
    let text = |from: usize| -> String {
        let lead = if from > 0 { "⋯ › " } else { "" };
        let within: String = within[from..].iter().map(|n| format!("{n} › ")).collect();
        format!("{lead}{within}")
    };
    let shortest = within.len().saturating_sub(2);
    let within = std::iter::once(0)
        .chain(shortest..=within.len())
        .map(text)
        .find(|text| display_width(text) + display_width(name) <= width)
        .unwrap_or_default();
    let name = truncate_display_width(name, width);
    Line::from(vec![
        Span::styled(format!(" {within}"), styles.muted),
        Span::styled(name, styles.title),
    ])
}

/// The value's lines in `area`, from `scroll` on when the keys are in
/// the value; what is left is counted on the last row. Returns the
/// furthest `scroll` there is.
fn draw_body(
    frame: &mut Frame,
    area: Rect,
    lines: &[Spans],
    scroll: Option<usize>,
    styles: &Styles,
) -> usize {
    let height = area.height as usize;
    if height == 0 {
        return 0;
    }
    let total = lines.len();
    let max = if total > height {
        total + 1 - height
    } else {
        0
    };
    let from = scroll.unwrap_or(0).min(max);
    let left = total - from;
    let shown = if left > height { height - 1 } else { left };
    let mut out: Vec<Line> = lines[from..from + shown]
        .iter()
        .map(|spans| {
            let mut line = vec![Span::raw(" ")];
            line.extend(spans.iter().cloned());
            Line::from(line)
        })
        .collect();
    if left > shown {
        let keys = if scroll.is_some() {
            "↓"
        } else {
            "tab, then ↓"
        };
        let more = left - shown;
        let noun = if more == 1 { "line" } else { "lines" };
        out.push(Line::from(Span::styled(
            format!(" + {more} more {noun} · {keys}"),
            styles.dim,
        )));
    }
    frame.render_widget(Paragraph::new(out), area);
    max
}

/// What the keys need to know of the screen as drawn.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Drawn {
    pub list_top: usize,
    pub list_height: usize,
    /// Which of the screen's lists was drawn.
    pub fold: usize,
    pub value_height: usize,
    /// `None` when the entry has no value to go into.
    pub value_max_scroll: Option<usize>,
}

/// The list and the selected entry, in all of `area` but its last row
/// for the rule under them.
#[allow(clippy::too_many_arguments)]
pub fn draw_store_view(
    frame: &mut Frame,
    area: Rect,
    screen: &DataStoreScreen,
    list_top: usize,
    value_scroll: Option<usize>,
    value_lines: &mut ValueLines,
    now: &str,
    zone: &dyn ClockZone,
    theme: &Theme,
) -> Drawn {
    let styles = Styles::new(theme);
    let ended = matches!(
        screen.head,
        TapeHead::Ended { .. } | TapeHead::Failed { .. }
    );
    let now = (!ended).then_some(now);
    let width = area.width as usize;
    let beside = width >= BESIDE_WIDTH;
    let list_width = match width {
        w if w >= VALUE_BESIDE_WIDTH => w - 1 - (w - 1) * 46 / 100,
        _ if beside => NARROW_LIST,
        w => w,
    };
    let columns = Columns::new(list_width);
    let height = area.height.saturating_sub(1) as usize;
    let entry = screen.selected.as_ref();
    let rule_y = area.y + height as u16;
    let mut rule = "─".repeat(width);
    if beside {
        rule = format!(
            "{}┴{}",
            "─".repeat(list_width),
            "─".repeat(width - list_width - 1)
        );
    }
    frame
        .buffer_mut()
        .set_string(area.x, rule_y, rule, styles.border);

    // The entry below the list: its name, its reference and a quarter
    // of the rows for its value.
    let reference = entry.and_then(|e| e.reference.as_deref()).unwrap_or("");
    let reference = match reference {
        "" => Vec::new(),
        text => reference_lines(text, width - 2, width - 2),
    };
    let below = match (beside, entry) {
        (false, Some(_)) => 1 + reference.len() + (height.saturating_sub(4) / 4).max(1),
        _ => 0,
    };

    let mut lines: Vec<Line> = Vec::new();
    if beside {
        let mut title = vec![Span::styled("State", styles.title)];
        let values = if screen.values == 1 {
            "value"
        } else {
            "values"
        };
        title.push(Span::styled(
            format!(
                " · {} {values} · {}",
                screen.values,
                format_bytes(screen.size)
            ),
            styles.muted,
        ));
        lines.push(section_rule(title, list_width, &styles));
    }
    let list_room = height.saturating_sub(below + lines.len() + 1);
    // Files and calls out with their headings and notes.
    let apart = |list: &StoreList| {
        let own = list.rows.len() - list.state_rows;
        let calls = own - list.file_rows;
        own + 3 + usize::from(list.file_rows == 0) + usize::from(calls == 0)
    };
    let fits = |list: &StoreList| match list.sections {
        Sections::Apart => beside && list.state_rows + apart(list) < list_room,
        _ => list.state_rows < list_room,
    };
    let last = screen.lists.len() - 1;
    let fold = screen.lists.iter().position(fits).unwrap_or(last);
    let list = &screen.lists[fold];
    let selection = theme.selection_bg;
    let row = |i: usize| {
        let under_cursor = list.cursor == Some(i);
        let row = &list.rows[i];
        list_row(row, under_cursor, &columns, &styles, selection, now, zone)
    };
    let lower = match list.sections {
        Sections::Apart => sections_apart(screen, list, list_width, ended, &styles, &row),
        Sections::OneRow => {
            let under_cursor = list.cursor == Some(list.state_rows);
            vec![one_row_sections(
                screen,
                under_cursor,
                list_width,
                selection,
                &styles,
            )]
        }
        Sections::Opened => Vec::new(),
    };
    let scrolled = match list.sections {
        Sections::Opened => list.rows.len(),
        _ => list.state_rows,
    };
    let list_height = list_room.saturating_sub(lower.len());
    let cursor = list.cursor.filter(|at| *at < scrolled);
    let top = window_top(list_top, cursor, scrolled, list_height);
    let after = scrolled.saturating_sub(top + list_height);
    let mut hidden = String::new();
    if let Some(search) = &screen.search {
        let found = match list.rows.is_empty() || screen.selected.is_none() {
            true => "nothing has",
            false => "with",
        };
        hidden.push_str(&format!(" · {found} \"{search}\""));
    }
    for (count, side) in [(top, "above"), (after, "below")] {
        if count > 0 {
            hidden.push_str(&format!(" · {count} {side}"));
        }
    }
    let key_width = columns.written - WRITTEN;
    let mut head = format!(
        "{}{:>WRITTEN$}{:>SIZE$}",
        pad_display_width(
            &truncate_display_width(&format!("     KEY{hidden}"), key_width - 1),
            key_width
        ),
        "WRITTEN",
        "SIZE"
    );
    if columns.value.is_some() {
        head.push_str("  VALUE");
    }
    lines.push(Line::from(Span::styled(head, styles.dim)));
    lines.extend((top..scrolled.min(top + list_height)).map(row));
    let lower_at = height.saturating_sub(below + lower.len());
    lines.resize(lower_at, Line::default());
    lines.extend(lower);
    frame.render_widget(
        Paragraph::new(lines),
        Rect {
            width: list_width as u16,
            height: height as u16,
            ..area
        },
    );

    let mut drawn = Drawn {
        list_top: top,
        list_height,
        fold,
        value_height: 0,
        value_max_scroll: None,
    };
    let (x, pane_width) = if beside {
        (list_width + 1, width - list_width - 1)
    } else {
        (0, width)
    };
    if beside {
        for y in area.y..rule_y {
            frame
                .buffer_mut()
                .set_string(area.x + list_width as u16, y, "│", styles.pane);
        }
    }
    let Some(entry) = screen.entry(list) else {
        return drawn;
    };
    let body = value_lines.of(entry, pane_width.saturating_sub(2), &styles);
    let in_value = |name: String| {
        let style = if value_scroll.is_some() {
            styles.accent
        } else {
            styles.title
        };
        section_rule(vec![Span::styled(name, style)], pane_width, &styles)
    };
    let mut about = if beside {
        entry_lines(entry, pane_width, &styles, now, zone)
    } else {
        let names = &entry.names[entry.names.len().saturating_sub(2)..];
        let mut lines = vec![in_value(names.join(" › "))];
        // The row for several entries has none: `reference` is that
        // of the first of them.
        let own = reference.into_iter().filter(|_| entry.reference.is_some());
        lines.extend(
            own.map(|part| Line::from(vec![Span::raw(" "), Span::styled(part, styles.reference)])),
        );
        lines
    };
    if beside && !body.is_empty() {
        let name = match (&entry.body, entry.failed) {
            (Body::Call { .. }, _) => "Request",
            (_, true) => "Error",
            _ => "Value",
        };
        about.push(in_value(name.to_string()));
    }
    let top = if beside {
        0
    } else {
        height.saturating_sub(below)
    };
    let about_height = about.len().min(height - top);
    let rect = |y: usize, height: usize| Rect {
        x: area.x + x as u16,
        y: area.y + y as u16,
        width: pane_width as u16,
        height: height as u16,
    };
    frame.render_widget(Paragraph::new(about), rect(top, about_height));
    let value_top = top + about_height;
    drawn.value_height = height - value_top;
    let has_value = !body.is_empty();
    let value_area = rect(value_top, drawn.value_height);
    let max = draw_body(frame, value_area, body, value_scroll, &styles);
    drawn.value_max_scroll = has_value.then_some(max);
    drawn
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_breaks_at_its_dots_and_keeps_every_part() {
        let reference = "{{prime.build.repos.iter_0.plan_files.value}}";
        assert_eq!(reference_lines(reference, 50, 60), [reference]);
        assert_eq!(
            reference_lines(reference, 24, 30),
            ["{{prime.build.repos", ".iter_0.plan_files.value}}"]
        );
        let narrow = reference_lines(reference, 8, 8);
        assert!(narrow.iter().all(|line| display_width(line) <= 8));
        assert_eq!(narrow.concat(), reference);
    }

    #[test]
    fn text_wraps_at_spaces_and_breaks_a_word_longer_than_a_line() {
        assert_eq!(
            wrap_text("a plan for it\n\n  - one item here", 9),
            ["a plan", "for it", "", "  - one", "item here"]
        );
        assert_eq!(wrap_text("abcdefgh ij", 5), ["abcde", "fgh", "ij"]);
        assert_eq!(wrap_text("計画計画", 5), ["計画", "計画"]);
    }

    #[test]
    fn the_list_scrolls_only_as_far_as_the_cursor_needs() {
        for (top, cursor, expected) in [(0, 4, 0), (0, 5, 1), (3, 1, 1), (3, 5, 3), (18, 19, 15)] {
            assert_eq!(
                window_top(top, Some(cursor), 20, 5),
                expected,
                "{top} with the cursor on {cursor}"
            );
        }
        assert_eq!(window_top(9, None, 3, 5), 0);
    }

    #[test]
    fn a_value_is_laid_out_again_only_when_something_it_depends_on_changes() {
        let theme = |name| Styles::new(&Theme::for_name(name));
        let dark = theme(crate::theme::ThemeName::CatppuccinMocha);
        let terminal = theme(crate::theme::ThemeName::Terminal);
        let entry = |path: &str, text: &str, failed| SelectedEntry {
            path: path.to_string(),
            names: Vec::new(),
            by: None,
            written: None,
            took_s: None,
            failed,
            holds: String::new(),
            reference: None,
            only_in_expressions: false,
            usable_after: None,
            body: Body::Text(text.to_string()),
        };
        let mut kept = ValueLines::default();
        let first = entry("prime.a", "one two", false);
        let at = kept.of(&first, 5, &dark).as_ptr();
        assert_eq!(kept.of(&first.clone(), 5, &dark).as_ptr(), at);
        for (entry, width, styles) in [
            (entry("prime.a", "one two", false), 9, dark),
            (entry("prime.a", "one two three", false), 9, dark),
            (entry("prime.b", "one two three", false), 9, dark),
            (entry("prime.b", "one two three", true), 9, dark),
            (entry("prime.b", "one two three", true), 9, terminal),
        ] {
            let lines = kept.of(&entry, width, &styles).to_vec();
            assert_eq!(lines, body_lines(&entry, width, &styles));
        }
    }

    #[test]
    fn an_expression_says_where_it_works() {
        let entry = SelectedEntry {
            path: "input.a.b".to_string(),
            names: vec!["input".to_string(), "a.b".to_string()],
            by: None,
            written: None,
            took_s: None,
            failed: false,
            holds: String::new(),
            reference: Some(r#"state.input["a.b"]"#.to_string()),
            only_in_expressions: true,
            usable_after: None,
            body: Body::Nothing,
        };
        let styles = Styles::new(&Theme::for_name(crate::theme::ThemeName::Terminal));
        let utc = chrono::FixedOffset::east_opt(0).unwrap();
        let text = |entry: &SelectedEntry| -> String {
            let lines = entry_lines(entry, 60, &styles, None, &utc);
            let words = lines.iter().map(|line| line.to_string());
            one_space(&words.collect::<Vec<_>>().join(" "))
        };
        let says = "a template can't name it; this expression works in if:, while: and expect:";
        assert!(text(&entry).contains(says), "{}", text(&entry));
        let named = SelectedEntry {
            only_in_expressions: false,
            ..entry
        };
        assert!(!text(&named).contains("template"));
    }

    fn one_space(text: &str) -> String {
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// A running Store of two stored values, with the cursor on the row
    /// that stands for both, in 80 cells by `height`.
    fn two_values_on_one_row(height: u16) -> String {
        use oscilloscope_core::{data_store, model, plan, render};
        use ratatui::{Terminal, backend::TestBackend};
        let time = "2026-01-01T00:00:01Z";
        let value = serde_json::json!({
            "value": "a value",
            "meta": {"created_at": time, "completed_at": time, "provider": "shell"},
        });
        let running = serde_json::json!({"created_at": time, "completed_at": null});
        let state = serde_json::json!({"prime": {
            "value": null,
            "meta": running,
            "a": value,
            "b": value,
            "c": {"value": null, "meta": running},
        }});
        let plan = plan::PlanTree::empty();
        let mut run = model::RunModel::new();
        let now = "2026-01-01T00:00:30Z";
        let process = model::ProcessState::Running;
        let rendered = render::build(
            "do.yml",
            "cof",
            &plan,
            &mut run,
            Some(&state),
            process,
            29.0,
            now,
            &[],
        );
        let screen = data_store::build_data_store(
            &rendered.unfolded_rows,
            &rendered.header,
            &model::flatten_state(&state),
            &plan,
            &run,
            Some(&state),
            now,
            &Default::default(),
            data_store::StoreView {
                selected: Some("prime.a+"),
                ..Default::default()
            },
        );
        let theme = Theme::for_name(crate::theme::ThemeName::Terminal);
        let utc = chrono::FixedOffset::east_opt(0).unwrap();
        let mut terminal = Terminal::new(TestBackend::new(80, height)).unwrap();
        terminal
            .draw(|f| {
                let mut lines = ValueLines::default();
                let area = f.area();
                draw_store_view(f, area, &screen, 0, None, &mut lines, now, &utc, &theme);
            })
            .unwrap();
        terminal.backend().to_string()
    }

    #[test]
    fn finished_phases_are_one_row_only_where_the_list_has_no_room_for_each() {
        let roomy = two_values_on_one_row(12);
        assert!(!roomy.contains("2 finished phases"), "{roomy}");
        assert!(roomy.contains("Files none   Calls Out none"), "{roomy}");
        assert!(roomy.contains("{{prime.a.value}}"), "{roomy}");
        let short = two_values_on_one_row(8);
        assert!(short.contains("❯ ▹ 2 finished phases"), "{short}");
        assert!(!short.contains("{{"), "no one value to refer to:\n{short}");
    }

    /// The body of ten lines in five rows, scrolled by `scroll`.
    fn body(scroll: Option<usize>) -> (String, usize) {
        use ratatui::{Terminal, backend::TestBackend};
        let styles = Styles::new(&Theme::for_name(crate::theme::ThemeName::Terminal));
        let lines: Vec<Spans> = (0..10)
            .map(|i| vec![Span::raw(format!("line {i}"))])
            .collect();
        let mut terminal = Terminal::new(TestBackend::new(40, 5)).unwrap();
        let mut max = 0;
        terminal
            .draw(|f| max = draw_body(f, f.area(), &lines, scroll, &styles))
            .unwrap();
        (terminal.backend().to_string(), max)
    }

    #[test]
    fn a_value_longer_than_its_pane_counts_the_lines_left() {
        let (text, max) = body(None);
        assert_eq!(max, 6);
        assert!(
            text.contains("line 3") && !text.contains("line 4"),
            "{text}"
        );
        assert!(text.contains("+ 6 more lines · tab, then ↓"), "{text}");
        let (text, _) = body(Some(4));
        assert!(text.contains("+ 2 more lines · ↓"), "{text}");
        let (text, _) = body(Some(99));
        assert!(text.contains("line 9") && !text.contains("more"), "{text}");
    }
}
