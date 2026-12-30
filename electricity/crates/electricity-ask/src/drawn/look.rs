//! What a [`DrawnForm`] looks like.

use super::{
    Clock, DrawnForm, Line, MAX_NUMBERED, Reader, Span, Style, at_cursor, exact, known_value,
    options_of, page_of, row_of, split_at_char,
};
use crate::answers::NEEDS_AN_ANSWER;
use crate::cells::{clusters, cut, cut_before, first_in, last_in, rows, width, wrapped};
use crate::default_answer;
use crate::draft::is_switch;
use crate::folder::small_int;
use crate::form::Field;
use crate::plain::{
    is_nothing, is_numbered, is_on, kind_of, known_text, label_of, question_of, shown_value,
    whole_answer,
};
use crate::texts::{get, json, one_line, one_line_as_it_is};
use chrono::{Datelike, NaiveDate};
use electricity_value::Value;
use electricity_value::pycompat::py_strip;
use std::ops::Range;

const MAX_BOX: i64 = 100;
/// How many lines a box for a text begins with.
const FIRST_LINES: usize = 4;
/// The lines above the form that a long text before it leaves, beside those that the
/// terminal keeps for the run anyway.
const LEFT_FREE: i64 = 2;
const SMALLEST: (i64, i64) = (30, 10);
const SLIDER: i64 = 12;
const WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

fn span(text: impl Into<String>, style: Style) -> Span {
    (text.into(), style)
}

fn plain(text: impl Into<String>) -> Span {
    span(text, Style::Plain)
}

fn dim(text: impl Into<String>) -> Span {
    span(text, Style::Dim)
}

fn spaces(count: i64) -> String {
    " ".repeat(usize::try_from(count).unwrap_or(0))
}

fn count(len: usize) -> i64 {
    i64::try_from(len).unwrap_or(i64::MAX)
}

/// The lines of a field, and the first and the last of them that have to be seen while
/// it takes the keys.
pub(super) type FieldLines = (Vec<Line>, Range<i64>);

#[derive(Default)]
struct Body {
    lines: Vec<Line>,
    /// The first and the last line that have to be seen.
    seen: Range<i64>,
}

impl DrawnForm<'_> {
    // What it looks like.

    /// At most as many as the size has, none wider than it.
    pub fn lines(&mut self, clock: &Clock) -> Vec<Line> {
        let (wide, high) = self.size;
        if wide < SMALLEST.0 || high < SMALLEST.1 {
            let said = cut("? Waits for You: make this window larger", wide);
            let too_small = std::iter::once(vec![span(said, Style::Accent)]);
            return too_small.take(high.clamp(0, 1) as usize).collect();
        }
        let rule = vec![span("─".repeat(wide as usize), Style::Rule)];
        let mut drawn = vec![rule.clone(), self.bar()];
        if self.is_by_model {
            drawn.push(vec![dim(" A model wrote this question.")]);
        }
        let at = self.focus.filter(|_| self.reader.is_none());
        let fields = at.map_or(Vec::new(), |at| self.fields_of_page(at));
        let has_more = at.is_some_and(|at| self.more_to_read(at, &fields).is_some());
        let mut foot = vec![rule, self.status(clock)];
        foot.extend(self.keys(has_more));
        let room = high - count(drawn.len()) - count(foot.len()) - 2;
        let body = match &self.reader {
            Some(reader) => self.read(reader),
            None => self.body(room, fields),
        };
        let above = self.scroll(&body, room);
        let below = count(body.lines.len()) - above - room;
        drawn.push(match above > 0 {
            true => vec![dim(format!(" ↑ {}", lines_more(above)))],
            false => Vec::new(),
        });
        let shown = body.lines.into_iter().skip(above.max(0) as usize);
        drawn.extend(shown.take(room.max(0) as usize));
        drawn.push(match below > 0 {
            true => vec![dim(format!(" ↓ {}", lines_more(below)))],
            false => Vec::new(),
        });
        drawn.extend(foot);
        drawn.into_iter().map(|line| cleaned(line, wide)).collect()
    }

    fn scroll(&mut self, body: &Body, room: i64) -> i64 {
        let most = (count(body.lines.len()) - room).max(0);
        if let Some(reader) = &mut self.reader {
            reader.top = reader.top.max(0).min(most);
            return reader.top;
        }
        let (first, last) = (body.seen.start, body.seen.end);
        if self.focus.is_none() {
            self.scrolled = self.scrolled.min(0).max(-most);
            return most + self.scrolled;
        }
        let top = (last - room + 1).max(0);
        let shows_both = top <= first || last - first >= room;
        most.min(if shows_both { top } else { first })
    }

    fn bar(&self) -> Line {
        let (parts, passes) = parts_of(&self.path);
        let mut place = vec![one_line(&self.document)];
        place.extend(parts);
        let mut place = place.join(" › ");
        match passes.as_slice() {
            [] => {}
            [pass] => place.push_str(&format!(" · pass {pass}")),
            _ => place.push_str(&format!(" · passes {}", passes.join(", "))),
        }
        let mut line = vec![plain(" ")];
        if self.has_review {
            line.extend(self.tabs());
        }
        let most = self.size.0 - 1 - width_of(&line);
        let shown = match most > 12 {
            true => cut_before(&place, most - 2),
            false => String::new(),
        };
        line.push(plain(spaces(most - width(&shown))));
        line.push(dim(shown));
        line
    }

    fn tabs(&self) -> Line {
        let pages = self.shown_pages();
        let current = self.focus.map(|at| self.page_of(at));
        let tab = |number: &usize| {
            let page = &self.pages[*number];
            let name = page_of(&self.fields[page[0]]).unwrap_or("Questions");
            let is_wrong = page.iter().any(|at| self.wrong.contains_key(at));
            let is_done = self.gone_through.contains(number) && !is_wrong;
            let mark = if is_done { "■" } else { "□" };
            let style = match is_done {
                _ if Some(*number) == current => Style::Chosen,
                true => Style::Done,
                false => Style::Dim,
            };
            span(format!(" {mark} {} ", cut(name, 24)), style)
        };
        let mut tabs: Line = pages.iter().map(tab).collect();
        tabs.push(match current {
            None => span(" ✓ Submit ", Style::Chosen),
            Some(_) => plain(" ✓ Submit "),
        });
        if width_of(&tabs) + count(tabs.len()) + 4 > self.size.0 - 14 {
            let at = current.and_then(|current| pages.iter().position(|it| *it == current));
            let at = at.unwrap_or(pages.len());
            let said = dim(format!("{} of {}", at + 1, tabs.len()));
            tabs = vec![tabs.swap_remove(at), said];
        }
        let mut line = vec![dim("← ")];
        line.extend(tabs.into_iter().flat_map(|tab| [tab, plain(" ")]));
        line.push(dim("→"));
        line
    }

    fn status(&self, clock: &Clock) -> Line {
        let mut line = vec![
            span(" ? Waits for You", Style::Accent),
            dim(" · "),
            plain(waited(clock.waited_s)),
        ];
        let mut said: Vec<Line> = Vec::new();
        if let Some(is_paused) = clock.is_paused {
            said.push(vec![dim(match is_paused {
                true => "the run is paused",
                false => "other steps go on",
            })]);
        }
        match clock.remaining_ms {
            Some(_) if clock.stands => {
                said.push(vec![dim("the countdown stands still while you are here")]);
                let needed: i64 = said.iter().map(|each| width_of(each)).sum();
                if said.len() > 1 && width_of(&line) + 6 + needed > self.size.0 {
                    said.remove(0);
                }
            }
            Some(ms) => {
                let mut goes_on = match default_answer(&self.form, self.places.as_deref()) {
                    Ok(value) => vec![
                        dim("goes on with "),
                        plain(cut(&self.shown_default(&value), 24)),
                        dim(" in "),
                    ],
                    Err(_) => vec![dim("this step fails in ")],
                };
                goes_on.push(span(left(ms), Style::Accent));
                said = vec![goes_on, vec![dim("any key stops the clock")]];
            }
            None => {}
        }
        let counts = clock.remaining_ms.is_some_and(|ms| ms != 0) && !clock.stands;
        for each in said {
            let between = match line.len() == 3 || counts {
                true => plain("   "),
                false => dim(" · "),
            };
            if width_of(&line) + width(&between.0) + width_of(&each) > self.size.0 {
                break;
            }
            line.push(between);
            line.extend(each);
        }
        line
    }

    fn shown_default(&self, value: &Value) -> String {
        if self.is_single {
            return self
                .fields
                .first()
                .map_or(String::new(), |it| shown_value(it, value));
        }
        let values = value.as_dict().cloned().unwrap_or_default();
        let given = self.fields.iter().filter_map(|field| {
            let value = get(&values, &field.name).filter(|value| !is_nothing(value))?;
            Some((field, value))
        });
        match given.collect::<Vec<_>>().as_slice() {
            [(field, value)] => shown_value(field, value),
            _ => "the defaults".to_string(),
        }
    }

    fn keys(&self, has_more: bool) -> Vec<Line> {
        let mut lines = vec![vec![plain(" ")]];
        let mut used = 1;
        for (key, verb) in self.hints(has_more) {
            let each = [span(key, Style::Key), plain(format!(" {verb}"))];
            let needed = width_of(&each);
            if used > 1 && used + 2 + needed > self.size.0 {
                lines.push(vec![plain(" ")]);
                used = 1;
            }
            if let Some(line) = lines.last_mut() {
                if used > 1 {
                    line.push(plain("  "));
                    used += 2;
                }
                line.extend(each);
                used += needed;
            }
        }
        lines
    }

    /// The keys that do something now. *has_more* if a text isn't shown to its end.
    fn hints(&self, has_more: bool) -> Vec<(&'static str, &str)> {
        let stop = ("ctrl+c", self.ctrl_c.as_str());
        let later = ("esc", "Later");
        if self.reader.is_some() {
            let scroll = ("↑↓", "Scroll");
            return vec![scroll, ("space", "Next Part"), ("v", "Back"), stop];
        }
        let back = ("shift+tab", "Back");
        let Some(at) = self.focus else {
            return match self.asked.is_empty() {
                true => vec![("enter", "Go On"), later, stop],
                false => vec![("enter", "Submit"), back, later, stop],
            };
        };
        let (field, page) = (&self.fields[at], self.on_page(at));
        let several = self.is_several(at);
        let mut hints = Vec::new();
        let following = self.next(at);
        let is_last = following.is_none_or(|following| !page.contains(&following));
        let is_list = self.is_list(at);
        let format = known_text(field.format.as_ref());
        if is_list {
            let is_own = self.own_at(at).is_some();
            if several {
                hints.push(("↑↓", "Move"));
                hints.extend((!is_own).then_some(("space", "Tick")));
                hints.extend(is_on(&field.order).then_some(("alt+↑↓", "Reorder")));
            } else {
                hints.extend([("enter", "Choose"), ("↑↓", "Move")]);
            }
            if self.is_filtered(at) && !is_own {
                hints.push(("a–z", "Filter"));
            }
        } else if field.options.is_some() {
            match several {
                true => hints.extend([("←→", "Move"), ("space", "Tick")]),
                false => hints.push(("←→", "Change")),
            }
        } else if is_switch(field) {
            hints.push(("space", "Change"));
        } else if kind_of(field).is_numeric() {
            hints.push(("←→", "Change"));
        }
        if !is_list || several {
            hints.push((
                "enter",
                match (is_last, self.has_review) {
                    (true, false) => "Submit",
                    (true, true) => "Next Page",
                    (false, true) if !is_list => "Next Page",
                    (false, _) => "Next Field",
                },
            ));
        }
        if matches!(format, Some("file" | "folder")) {
            hints.push(("tab", "Complete"));
        } else if following.is_some() || self.has_review {
            hints.push(("tab", if is_last { "Next Page" } else { "Next Field" }));
        }
        hints.extend(self.before(Some(at)).map(|_| back));
        if has_more {
            hints.push((self.read_key(at), "Read All"));
        }
        hints.extend([later, stop]);
        hints
    }

    /// The key that opens the whole of a long text.
    fn read_key(&self, at: usize) -> &'static str {
        if self.takes_text(at) { "pgdn" } else { "v" }
    }

    // The page.

    fn read(&self, reader: &Reader) -> Body {
        let lines = wrapped(&reader.text, self.size.0 - 4).into_iter();
        Body {
            lines: lines.map(|line| vec![dim(" │ "), plain(line)]).collect(),
            seen: 0..0,
        }
    }

    /// The text that isn't shown to its end: that of the option at the cursor, else
    /// that above the form.
    pub(super) fn more_to_read(&self, at: usize, fields: &[FieldLines]) -> Option<&str> {
        let needs = |text: &str, wide: i64| count(wrapped(text, wide).len());
        let preview = self.preview(at);
        let preview = preview.filter(|text| needs(text, self.preview_width()) > self.most_quoted());
        preview.or_else(|| {
            let details = self.details(at);
            details.filter(|text| needs(text, self.size.0 - 4) > self.most_of_details(fields))
        })
    }

    pub(super) fn fields_of_page(&self, at: usize) -> Vec<FieldLines> {
        let page = self.on_page(at).into_iter();
        page.map(|each| self.field_lines(each)).collect()
    }

    /// All the lines that the rest of the form doesn't need.
    fn most_of_details(&self, fields: &[FieldLines]) -> i64 {
        // With the key that shows all of it, as that can take a line of its own.
        let around = 6 + i64::from(self.is_by_model) + count(self.keys(true).len());
        let fields: usize = fields.iter().map(|(lines, _)| lines.len() + 1).sum();
        let needed = count(self.above_details().len() + fields);
        self.most_quoted()
            .max(self.size.1 - LEFT_FREE - around - needed)
    }

    /// What stands on the first page.
    fn details(&self, at: usize) -> Option<&str> {
        let is_first = self.shown_pages().first() == Some(&self.page_of(at));
        let text = self.details.trim_matches('\n');
        (is_first && !text.is_empty()).then_some(text)
    }

    /// Of the option at the cursor.
    fn preview(&self, at: usize) -> Option<&str> {
        if !self.is_list(at) || self.own_at(at).is_some() {
            return None;
        }
        let place = at_cursor(&self.rows(at), &self.views[at])??;
        let preview = &options_of(&self.fields[at]).get(place)?.preview;
        let preview = known_text(preview.as_ref())?.trim_matches('\n');
        (!preview.is_empty()).then_some(preview)
    }

    fn preview_width(&self) -> i64 {
        let wide = self.size.0;
        match self.is_preview_beside() {
            true => wide - wide / 2 - 4,
            false => wide - 8,
        }
    }

    fn is_preview_beside(&self) -> bool {
        self.size.0 >= 90
    }

    fn most_quoted(&self) -> i64 {
        (self.size.1 / 4).max(3)
    }

    /// *text* with a line at its side, in at most *most* lines.
    fn quoted(&self, text: &str, wide: i64, most: i64, hint: &str, before: &str) -> Vec<Line> {
        let mut shown = wrapped(text, wide);
        let all = count(shown.len());
        if all > most {
            shown.truncate((most - 1) as usize);
        }
        let more = all - count(shown.len());
        let shown = shown.into_iter();
        let mut lines: Vec<Line> = shown.map(|line| vec![dim(before), plain(line)]).collect();
        if more > 0 {
            let said = dim(format!("{before}⋯ {}   ", lines_more(more)));
            lines.push(vec![said, span(hint, Style::Key), plain(" read all")]);
        }
        lines
    }

    /// What is wrong, and the title.
    fn above_details(&self) -> Vec<Line> {
        let mut lines = Vec::new();
        let mut add = |text: &str, style| {
            let text = wrapped(text, self.size.0 - 2).into_iter();
            lines.extend(text.map(|line| vec![span(format!(" {line}"), style)]));
            lines.push(Vec::new());
        };
        if let Some(message) = &self.message {
            add(message, Style::Error);
        }
        let page = self.focus.map(|at| self.page_of(at));
        if page.is_some() && self.shown_pages().first().copied() == page {
            let is_said =
                self.is_single && self.fields.first().map(question_of) == Some(&self.title);
            if !is_said {
                add(&self.title, Style::Bold);
            }
        }
        lines
    }

    /// *fields* are those of the page.
    fn body(&self, room: i64, fields: Vec<FieldLines>) -> Body {
        let mut body = Body {
            lines: self.above_details(),
            seen: 0..0,
        };
        let Some(at) = self.focus else {
            self.add_review(&mut body);
            return body;
        };
        if let Some(details) = self.details(at) {
            let (wide, hint) = (self.size.0 - 4, self.read_key(at));
            let most = self.most_of_details(&fields);
            let details = self.quoted(details, wide, most, hint, " │ ");
            body.lines.extend(details);
            body.lines.push(Vec::new());
        }
        let page = self.on_page(at);
        let needed: usize = fields.iter().map(|(lines, _)| lines.len() + 1).sum();
        let has_gaps = count(body.lines.len() + needed) - 1 <= room;
        for (each, (lines, seen)) in page.iter().zip(fields) {
            let is_first = *each == page[0];
            if !is_first && has_gaps {
                body.lines.push(Vec::new());
            }
            if *each == at {
                let start = count(body.lines.len());
                let last = start + seen.end;
                let first = if is_first && last < room {
                    0
                } else {
                    start + seen.start
                };
                body.seen = first..last;
            }
            body.lines.extend(lines);
        }
        body
    }

    fn add_review(&self, body: &mut Body) {
        if self.asked.is_empty() {
            let nothing = " Nothing has to be answered here.";
            body.lines.push(vec![plain(nothing)]);
        } else {
            let head = vec![span(" Your answers", Style::Bold)];
            body.lines.extend([head, Vec::new()]);
        }
        let most = self.size.0 * 2 / 5;
        let label = |at: &usize| cut(question_of(&self.fields[*at]), most);
        let labels: Vec<String> = self.asked.iter().map(label).collect();
        let widest = labels.iter().map(|label| width(label)).max();
        let column = widest.unwrap_or(0) + 3;
        let room = self.size.0 - 4 - column;
        for (at, label) in self.asked.iter().zip(labels) {
            let gap = spaces(column - width(&label));
            let field = &self.fields[*at];
            let value = match self.wrong.get(at) {
                Some(why) => span(cut(&said_of(why), room), Style::Error),
                None => plain(cut(&shown_value(field, self.value_of(field)), room)),
            };
            body.lines
                .push(vec![plain("   "), dim(label), plain(gap), value]);
        }
        let goes_on = dim("   the run goes on with this");
        let submit = vec![span(" ❯ Submit", Style::Accent), goes_on];
        body.lines.extend([Vec::new(), submit]);
    }

    fn value_of(&self, field: &Field) -> &Value {
        static NOTHING: Value = Value::None;
        get(&self.values, &field.name).unwrap_or(&NOTHING)
    }

    /// Of the fields of a page whose value stands beside their question.
    pub(super) fn label_width(&self, at: usize) -> i64 {
        let most = self.size.0 * 2 / 5;
        let page = self.on_page(at);
        let widths = page.iter().map(|at| width(question_of(&self.fields[*at])));
        widths.filter(|each| *each <= most).fold(12, i64::max) + 3
    }

    pub(super) fn box_width(&self) -> i64 {
        (self.size.0 - 5).min(MAX_BOX)
    }

    fn field_lines(&self, at: usize) -> FieldLines {
        let (field, wide) = (&self.fields[at], self.size.0);
        let has_keys = Some(at) == self.focus;
        let is_list = self.is_list(at);
        let mut question = wrapped(question_of(field), wide - 16);
        let (mut lines, mut seen) = if is_list && (has_keys || !self.is_filtered(at)) {
            self.list_lines(at)
        } else if self.is_box(at) {
            self.box_lines(at)
        } else {
            let (label, column) = (question_of(field), self.label_width(at));
            if width(label) <= column - 3 {
                question.clear();
                let mut line = marked(label, has_keys);
                line.push(plain(spaces(column - width(label))));
                line.extend(self.value_line(at, wide - 4 - column));
                (vec![line], 0..0)
            } else {
                let mut line = vec![plain("   ")];
                line.extend(self.value_line(at, wide - 4));
                (vec![line], -count(question.len())..0)
            }
        };
        let mut head: Vec<Line> = Vec::new();
        for text in &question {
            head.push(match (is_list, head.is_empty()) {
                (true, _) => vec![span(format!(" {text}"), Style::Bold)],
                (false, true) => marked(text, has_keys),
                (false, false) => {
                    let style = if has_keys {
                        Style::Accent
                    } else {
                        Style::Plain
                    };
                    vec![plain("   "), span(text, style)]
                }
            });
        }
        if let Some(last) = head.last_mut() {
            if is_on(&field.required) && field.default.is_none() && self.fields.len() > 1 {
                last.push(dim(" (required)"));
            }
            if is_list && self.on_page(at).len() == 1 {
                head.push(Vec::new());
            }
        }
        if let Some(why) = self.wrong.get(&at).filter(|_| self.judged.contains(&at)) {
            let is_at_end = seen.end == count(lines.len()) - 1;
            let why = wrapped(&said_of(why), wide - 4).into_iter();
            let mut why: Vec<Line> = why
                .map(|line| vec![span(format!("   {line}"), Style::Error)])
                .collect();
            let is_one = why.len() == 1;
            lines.append(&mut why);
            if has_keys && is_at_end && is_one {
                seen.end = count(lines.len()) - 1;
            }
        }
        let paths = &self.views[at].paths;
        if !paths.is_empty() {
            let shown = cut(&paths.join("  "), wide - 4);
            lines.push(vec![dim(format!("   {shown}"))]);
        }
        let above = count(head.len());
        let first = if seen.start <= 0 {
            0
        } else {
            above + seen.start
        };
        head.append(&mut lines);
        (head, first..above + seen.end)
    }

    fn value_line(&self, at: usize, room: i64) -> Line {
        let (field, draft, view) = (&self.fields[at], &self.drafts[at], &self.views[at]);
        let has_keys = Some(at) == self.focus;
        if self.is_list(at) {
            let value = self.value_of(field);
            let shown = match is_nothing(value) {
                true => "–".to_string(),
                false => shown_value(field, value),
            };
            return vec![plain(cut(&shown, room))];
        }
        if field.options.is_some() {
            return self.options_line(at);
        }
        if is_switch(field) {
            return vec![match draft.yes {
                Some(true) => span(" on ", Style::Chosen),
                Some(false) => span(" off ", Style::Field),
                None => span(" – ", Style::Field),
            }];
        }
        if kind_of(field).is_numeric() {
            return self.number_line(at, room);
        }
        let format = known_text(field.format.as_ref());
        let wide = match format {
            Some("date" | "time" | "date-time") => 20,
            _ => room.min(MAX_BOX),
        };
        let mut line = typed_line(&draft.text, view.caret, wide, has_keys);
        if matches!(format, Some("date" | "date-time")) {
            let note = about_date(py_strip(&draft.text), self.today);
            line.extend(note.map(|note| dim(format!("  {note}"))));
        }
        line
    }

    fn options_line(&self, at: usize) -> Line {
        let (draft, view) = (&self.drafts[at], &self.views[at]);
        let (several, has_keys) = (self.is_several(at), Some(at) == self.focus);
        let mut line = Vec::new();
        for (place, option) in options_of(&self.fields[at]).iter().enumerate() {
            let is_chosen = draft.chosen.contains(&place);
            let mark = match (several, is_chosen) {
                (true, true) => "■ ",
                (true, false) => "□ ",
                (false, true) => "● ",
                (false, false) => "○ ",
            };
            let is_here = has_keys && place == view.at && (several || is_chosen);
            let style = match is_chosen {
                _ if is_here => Style::Accent,
                true => Style::Plain,
                false => Style::Dim,
            };
            if place > 0 {
                line.push(plain("   "));
            }
            line.push(span(mark, on_or_dim(is_chosen)));
            line.push(span(label_of(option), style));
        }
        line
    }

    fn number_line(&self, at: usize, room: i64) -> Line {
        let (field, draft, view) = (&self.fields[at], &self.drafts[at], &self.views[at]);
        let mut line = vec![dim("‹ ")];
        if Some(at) == self.focus {
            let wide = (width(&draft.text) + 3).max(8).min(room - 4);
            line.extend(typed_line(&draft.text, view.caret, wide, true));
        } else {
            let shown = cut(&draft.text, room - 4);
            let style = match draft.text.is_empty() {
                true => Style::Dim,
                false => Style::Bold,
            };
            line.push(match shown.is_empty() {
                true => span("–", style),
                false => span(shown, style),
            });
        }
        line.push(dim(" ›"));
        let (low, high) = (known_value(&field.min), known_value(&field.max));
        let said = match (low.map(json), high.map(json)) {
            (None, None) => String::new(),
            (Some(low), None) => format!("at least {low}"),
            (None, Some(high)) => format!("at most {high}"),
            (Some(low), Some(high)) => format!("{low} to {high}"),
        };
        if !said.is_empty() && width_of(&line) + 2 + width(&said) <= room {
            line.push(dim(format!("  {said}")));
        }
        let filled = filled(self.value_of(field), low, high);
        if let Some(filled) = filled.filter(|_| width_of(&line) + 3 + SLIDER <= room) {
            let (on, off) = (filled as usize, (SLIDER - filled) as usize);
            line.push(plain("   "));
            line.push(span("▰".repeat(on), Style::Accent));
            line.push(dim("▱".repeat(off)));
        }
        line
    }

    fn box_lines(&self, at: usize) -> (Vec<Line>, Range<i64>) {
        let (field, draft, view) = (&self.fields[at], &self.drafts[at], &self.views[at]);
        let has_keys = Some(at) == self.focus;
        let wide = self.box_width();
        let found = rows(&draft.text, wide - 2);
        let lines = known_value(&field.lines).and_then(small_int);
        let most = lines.unwrap_or(3).min((self.size.1 / 3).max(3)) as usize;
        // One more than there is, so that it is seen that there can be more.
        let high = most.min(FIRST_LINES.max(found.len() + 1));
        let row = if has_keys {
            row_of(&found, view.caret)
        } else {
            0
        };
        let most = found.len().saturating_sub(high);
        let top = row.saturating_sub(high / 2).min(most);
        let mut rest = draft.text.chars();
        let mut read = 0;
        let mut lines: Vec<Line> = Vec::new();
        for number in top..top + high {
            let mut line = vec![plain("   ")];
            let Some(range) = found.get(number) else {
                line.push(span(spaces(wide), Style::Field));
                lines.push(line);
                continue;
            };
            if range.start > read {
                rest.nth(range.start - read - 1);
            }
            read = range.end;
            let text: String = rest.by_ref().take(range.len()).collect();
            let text = text.replace('\t', " ");
            let mut shown = match has_keys && number == row {
                false => vec![span(format!(" {text}"), Style::Field)],
                true => {
                    let (before, after) = split_at_char(&text, view.caret - range.start);
                    let at_caret = clusters(after).first().copied().unwrap_or("");
                    vec![
                        span(format!(" {before}"), Style::Field),
                        span(
                            if at_caret.is_empty() { " " } else { at_caret },
                            Style::Caret,
                        ),
                        span(&after[at_caret.len()..], Style::Field),
                    ]
                }
            };
            cut_spaces(&mut shown, wide);
            let rest = spaces(wide - width_of(&shown));
            line.extend(shown);
            line.push(span(rest, Style::Field));
            lines.push(line);
        }
        if has_keys {
            let mut hint = vec![
                plain("   "),
                span("ctrl+j", Style::Key),
                dim(" new line   "),
                span("ctrl+g", Style::Key),
                dim(" opens your editor"),
            ];
            if found.len() > high {
                hint.push(dim(format!("   line {} of {}", row + 1, found.len())));
            } else if self.is_several(at) {
                hint.push(dim("   one on each line"));
            }
            lines.push(hint);
        }
        let last = count(lines.len()) - 1;
        (lines, 0..last)
    }

    fn list_lines(&self, at: usize) -> (Vec<Line>, Range<i64>) {
        let (field, draft, view) = (&self.fields[at], &self.drafts[at], &self.views[at]);
        let (options, several) = (options_of(field), self.is_several(at));
        let (has_keys, is_filtered) = (Some(at) == self.focus, self.is_filtered(at));
        let listed = self.rows(at);
        let cursor = view.at.min(listed.len().saturating_sub(1));
        let preview = self.preview(at).filter(|_| has_keys);
        let is_beside = preview.is_some() && self.is_preview_beside();
        let room = if is_beside {
            self.size.0 / 2
        } else {
            self.size.0
        };
        let mut lines: Vec<Line> = Vec::new();
        let (mut top, mut end) = (0, listed.len());
        if is_filtered {
            let end_of_filter = view.filter.chars().count();
            let is_option = |place: &&Option<usize>| place.is_some_and(|at| at < options.len());
            let fitting = listed.iter().filter(is_option).count();
            let mut line = vec![plain("   ")];
            line.extend(typed_line(&view.filter, end_of_filter, 30, true));
            line.push(dim(format!("  {fitting} of {}", options.len())));
            lines.push(line);
            let most = listed.len().saturating_sub(MAX_NUMBERED);
            top = cursor.saturating_sub(MAX_NUMBERED / 2).min(most);
            end = end.min(top + MAX_NUMBERED);
        }
        let numbered = !is_filtered && is_numbered(field);
        let mut seen = 0..0;
        for (number, place) in listed.iter().enumerate().take(end).skip(top) {
            let is_here = has_keys && number == cursor;
            let is_chosen = place.is_some_and(|place| draft.chosen.contains(&place));
            let before = match numbered {
                true => format!("{}. ", number + 1),
                false => String::new(),
            };
            let mark = match (several, is_chosen) {
                (false, _) => "",
                (true, true) => "■ ",
                (true, false) => "□ ",
            };
            let is_accent = if several { is_here } else { is_chosen };
            let style = if is_accent {
                Style::Accent
            } else {
                Style::Plain
            };
            let indent = 3 + width(&before) + width(mark);
            let wide = room - 1 - indent;
            let mut line = vec![
                span(if is_here { " ❯ " } else { "   " }, Style::Accent),
                span(before, if is_accent { Style::Accent } else { Style::Dim }),
                span(mark, on_or_dim(is_chosen)),
            ];
            let begins = count(lines.len());
            if let Some(option) = place.and_then(|place| options.get(place)) {
                let mut label = wrapped(label_of(option), wide).into_iter();
                line.push(span(label.next().unwrap_or_default(), style));
                lines.push(line);
                let below = |text: String, style| vec![plain(spaces(indent)), span(text, style)];
                lines.extend(label.map(|more| below(more, style)));
                if let Some(about) = known_text(option.description.as_ref()) {
                    let about = wrapped(about, wide).into_iter();
                    lines.extend(about.map(|more| below(more, Style::Dim)));
                }
            } else {
                let own = place.map_or("", |place| &draft.own[place - options.len()]);
                match (is_here, own.is_empty()) {
                    (true, true) => {
                        line.extend([span(" ", Style::Caret), dim("Type something.")]);
                    }
                    (true, false) => line.extend(typed_line(own, view.caret, wide, true)),
                    (false, true) => line.push(span("Type something.", style)),
                    (false, false) => line.push(span(cut(own, wide), style)),
                }
                lines.push(line);
            }
            if is_here {
                seen = (if number > top { begins } else { 0 })..count(lines.len()) - 1;
            }
        }
        if is_filtered && listed.len() > end - top {
            let more = listed.len() - (end - top);
            lines.push(vec![dim(format!("   ⋯ {more} more"))]);
        }
        if listed.is_empty() {
            lines.push(vec![dim("   None of them has that in it.")]);
        }
        if let Some(preview) = preview {
            let (wide, hint) = (self.preview_width(), self.read_key(at));
            let quoted = self.quoted(preview, wide, self.most_quoted(), hint, "│ ");
            if is_beside {
                for (number, each) in quoted.into_iter().enumerate() {
                    if number == lines.len() {
                        lines.push(Vec::new());
                    }
                    let gap = spaces(room - width_of(&lines[number]));
                    lines[number].push(plain(gap));
                    lines[number].extend(each);
                }
            } else {
                let begins = (seen.end + 1) as usize;
                seen.end += count(quoted.len());
                let quoted = quoted.into_iter().map(|each| {
                    let indent = std::iter::once(plain("     "));
                    indent.chain(each).collect()
                });
                lines.splice(begins..begins, quoted);
            }
        }
        (lines, seen)
    }
}

fn marked(text: &str, has_keys: bool) -> Line {
    match has_keys {
        true => vec![span(" ❯ ", Style::Accent), span(text, Style::Accent)],
        false => vec![plain("   "), plain(text)],
    }
}

fn on_or_dim(is_on: bool) -> Style {
    if is_on { Style::Accent } else { Style::Dim }
}

/// The one way to a terminal: without its control characters, and no wider than it.
fn cleaned(line: Line, mut wide: i64) -> Line {
    let mut cleaned = Vec::new();
    for (text, style) in line {
        let shown = cut(&one_line_as_it_is(&text), wide);
        wide -= width(&shown);
        if !shown.is_empty() && wide >= 0 {
            cleaned.push((shown, style));
        }
    }
    cleaned
}

fn width_of(line: &[Span]) -> i64 {
    line.iter().map(|(text, _)| width(text)).sum()
}

fn lines_more(count: i64) -> String {
    match count {
        1 => "1 more line".to_string(),
        count => format!("{count} more lines"),
    }
}

fn said_of(why: &str) -> String {
    match why {
        NEEDS_AN_ANSWER => "This needs an answer.".to_string(),
        why => format!("That can't be taken: {why}"),
    }
}

/// Spaces at the end of a line may stand out of its box.
fn cut_spaces(shown: &mut Line, wide: i64) {
    let over = width_of(shown) - wide;
    if over <= 0 {
        return;
    }
    if let Some((last, _)) = shown.last_mut() {
        let kept = last.chars().count().saturating_sub(over as usize);
        *last = last.chars().take(kept).collect();
        if last.is_empty() && width_of(shown) > wide {
            let first = &mut shown[0].0;
            *first = first.chars().take((wide - 1).max(0) as usize).collect();
        }
    }
}

/// *text* in a box of one line, as far to the left as the *caret* needs.
fn typed_line(text: &str, caret: usize, room: i64, has_keys: bool) -> Line {
    if !has_keys {
        return vec![match text.is_empty() {
            true => dim("–"),
            false => plain(cut(text, room)),
        }];
    }
    let (before, after) = split_at_char(text, caret);
    let at_caret = clusters(after).first().copied().unwrap_or("");
    let behind = &after[at_caret.len()..];
    let at_caret = if at_caret.is_empty() { " " } else { at_caret };
    let most = room - 2 - width(at_caret).max(1);
    let before = last_in(before, most);
    let left = most - width(before);
    let behind = first_in(behind, left);
    let filled = spaces(left - width(behind) + 1);
    vec![
        span(format!(" {before}"), Style::Field),
        span(at_caret, Style::Caret),
        span(format!("{behind}{filled}"), Style::Field),
    ]
}

/// The steps in *path* without the document, and the passes that they are in.
fn parts_of(path: &str) -> (Vec<String>, Vec<String>) {
    let (mut parts, mut passes) = (Vec::new(), Vec::new());
    for part in path.split('.').skip(1) {
        let number = part.strip_prefix("iter_");
        let number = number.filter(|number| number.bytes().all(|byte| byte.is_ascii_digit()));
        match number.and_then(|number| number.parse::<u64>().ok()) {
            Some(number) => passes.push((number + 1).to_string()),
            None => parts.push(one_line(part)),
        }
    }
    (parts, passes)
}

fn waited(seconds: u64) -> String {
    let (minutes, hours, days) = (seconds / 60, seconds / 3600, seconds / 86400);
    match (days, hours, minutes) {
        (0, 0, 0) => format!("{seconds}s"),
        (0, 0, _) => format!("{minutes}m{:02}s", seconds % 60),
        (0, _, _) => format!("{hours}h{:02}m", minutes % 60),
        _ => format!("{days}d{:02}h", hours % 24),
    }
}

fn left(ms: i64) -> String {
    let seconds = ms.div_euclid(1000) + i64::from(ms.rem_euclid(1000) > 0);
    let (days, hours) = (seconds / 86400, seconds / 3600 % 24);
    let clock = format!("{:02}:{:02}", seconds / 60 % 60, seconds % 60);
    match (days, hours) {
        (0, 0) => clock,
        (0, hours) => format!("{hours}:{clock}"),
        _ => format!("{days}d {hours:02}:{clock}"),
    }
}

/// How much of the slider is behind *value*.
fn filled(value: &Value, low: Option<&Value>, high: Option<&Value>) -> Option<i64> {
    let (low, high) = (exact(low?)?, exact(high?)?);
    if low >= high {
        return None;
    }
    let share = exact(value).map_or(0.0, |value| (value - low) / (high - low));
    Some(((share * SLIDER as f64 + 0.5) as i64).clamp(0, SLIDER))
}

/// `Wednesday, in 2 days`
fn about_date(text: &str, today: NaiveDate) -> Option<String> {
    let day = text.get(..10)?.as_bytes();
    let is_digit = |at: usize| day[at].is_ascii_digit();
    let has_digits = [0, 1, 2, 3, 5, 6, 8, 9].into_iter().all(is_digit);
    if !has_digits || day[4] != b'-' || day[7] != b'-' {
        return None;
    }
    let part = |range: Range<usize>| text[range].parse::<u32>().ok();
    let year = part(0..4).filter(|year| *year > 0)?;
    let found = NaiveDate::from_ymd_opt(year as i32, part(5..7)?, part(8..10)?)?;
    let near = match (found - today).num_days() {
        0 => "today".to_string(),
        1 => "tomorrow".to_string(),
        -1 => "yesterday".to_string(),
        days if days > 0 => format!("in {days} days"),
        days => format!("{} days ago", -days),
    };
    let weekday = WEEKDAYS[found.weekday().num_days_from_monday() as usize];
    Some(format!("{weekday}, {near}"))
}

/// The step at *path*, as one knows it.
pub fn name_of(path: &str) -> String {
    let last = parts_of(path).0.pop();
    last.unwrap_or_else(|| one_line(path))
}

/// The line that stays of a question: what it came to, and *source* if that isn't this
/// terminal.
pub fn answered(path: &str, form: &Value, value: &Value, source: Option<&str>, wide: u16) -> Line {
    let mut line = vec![
        span("? ", Style::Accent),
        span(name_of(path), Style::Bold),
        dim(" → "),
    ];
    let end = source.map(|source| dim(format!("  from {source}")));
    let end: Line = end.into_iter().collect();
    let room = i64::from(wide) - width_of(&line) - width_of(&end);
    let shown = one_line(&whole_answer(form, value));
    line.push(plain(cut(&shown, room.max(10))));
    line.extend(end);
    line
}

/// The line of a question that was put off. *how* says where else it can be answered,
/// and *is_next* if enter shows it again.
pub fn put_off(path: &str, how: Option<&str>, is_next: bool) -> Line {
    let mut line = vec![
        span("? ", Style::Accent),
        span(name_of(path), Style::Bold),
        plain(" waits for you"),
    ];
    if is_next {
        line.extend([plain("   "), span("enter", Style::Key), plain(" Answer")]);
    }
    line.extend(how.map(|how| dim(format!("   {how}"))));
    line
}
