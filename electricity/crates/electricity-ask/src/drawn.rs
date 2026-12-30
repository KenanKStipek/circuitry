//! A form that is drawn, and filled in key by key (`ask/drawn.py`).
//!
//! [`DrawnForm`] does no input and no output: a [`Key`] gives the next state, and
//! [`DrawnForm::lines`] says what it looks like, as spans of text with the *name* of a
//! style. So nothing here knows where it is drawn. `tests/ask/drawn.json` holds both
//! engines to the same lines.

mod look;

pub use look::{answered, name_of, put_off};

use crate::answers::{fields_of, given};
use crate::cells::{clusters, rows, width};
use crate::draft::{Draft, drafts_with, is_switch, look_at_drafts};
use crate::folder::small_int;
use crate::form::{Choice, Field, Kind, Slot};
use crate::plain::{has_lines, is_numbered, is_on, kind_of, known_text, label_of};
use crate::texts::{all_lines, as_text, get, json, one_line_as_it_is};
use crate::{PlaceKind, Places, joined};
use chrono::NaiveDate;
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Style {
    Plain,
    Accent,
    Rule,
    Key,
    Dim,
    Bold,
    Done,
    Error,
    Chosen,
    Field,
    /// The cell where one types.
    Caret,
}

pub type Span = (String, Style);
pub type Line = Vec<Span>;

/// A list with more options than this is filtered by typing, and shows some of them.
const MAX_NUMBERED: usize = 8;
/// Up to here, a number has its next one in both engines.
const EXACT: f64 = 9_007_199_254_740_992.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    Text(String),
    Paste(String),
    Enter,
    NewLine,
    Tab,
    BackTab,
    Esc,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    AltUp,
    AltDown,
    WordLeft,
    WordRight,
    Backspace,
    Delete,
    DeleteWord,
    DeleteLine,
    /// `ctrl+g`
    Editor,
}

/// What a key came to, beside another look of the form.
#[derive(Debug, Clone, PartialEq)]
pub enum Did {
    Something,
    Later,
    /// [`DrawnForm::text_to_edit`] is to be opened in an editor.
    Editor,
    Answer(Value),
}

/// What only the one who shows the form knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Clock {
    pub waited_s: u64,
    /// Of the countdown, if there is one.
    pub remaining_ms: Option<i64>,
    pub stands: bool,
    /// Whether nothing else of the run works. None if that isn't known.
    pub is_paused: Option<bool>,
}

/// Where somebody is in a field.
#[derive(Debug, Default)]
struct View {
    /// The options and the answers of one's own, as they stand in the list.
    places: Vec<usize>,
    at: usize,
    /// In characters, as a text of any kind can stand before it.
    caret: usize,
    filter: String,
    /// The paths that what is typed can go on to.
    paths: Vec<String>,
}

struct Reader {
    text: String,
    top: i64,
}

/// The form of a `question.json`, and what is filled in so far.
pub struct DrawnForm<'a> {
    form: Value,
    document: String,
    path: String,
    is_by_model: bool,
    title: String,
    details: String,
    is_single: bool,
    fields: Vec<Field>,
    places: Option<Box<dyn Places + 'a>>,
    today: NaiveDate,
    size: (i64, i64),
    drafts: Vec<Draft>,
    views: Vec<View>,
    /// Which fields each page has.
    pages: Vec<Vec<usize>>,
    has_review: bool,
    ctrl_c: String,
    /// The fields whose mistakes are shown, and the pages that were gone through.
    judged: BTreeSet<usize>,
    gone_through: BTreeSet<usize>,
    message: Option<String>,
    reader: Option<Reader>,
    scrolled: i64,
    /// The field that takes the keys, or None for the look at all answers.
    focus: Option<usize>,
    answer: Value,
    values: Dict,
    asked: Vec<usize>,
    wrong: BTreeMap<usize, String>,
    /// What is wrong with a field that isn't asked: its `when`.
    others: Vec<String>,
}

impl<'a> DrawnForm<'a> {
    /// *question* is what `question.json` has, and *size* the columns and the lines.
    pub fn new(
        question: &Dict,
        size: (u16, u16),
        today: NaiveDate,
        places: Option<Box<dyn Places + 'a>>,
    ) -> Self {
        let text = |given: &Dict, key: &str| {
            let text = get(given, key).and_then(Value::as_str);
            text.unwrap_or_default().to_string()
        };
        let form = get(question, "form").cloned().unwrap_or(Value::None);
        let (fields, is_single) = fields_of(&form);
        let form_texts = form.as_dict().cloned().unwrap_or_default();
        let drafts = drafts_with(&form, get(question, "filled_in"), places.as_deref());
        let views = fields.iter().zip(&drafts);
        let views = views
            .map(|(field, draft)| first_view(field, draft))
            .collect();
        let mut pages: Vec<Vec<usize>> = Vec::new();
        for (at, field) in fields.iter().enumerate() {
            match pages.last_mut() {
                Some(page) if page_of(&fields[at - 1]) == page_of(field) => page.push(at),
                _ => pages.push(vec![at]),
            }
        }
        let mut drawn = DrawnForm {
            document: text(question, "document"),
            path: text(question, "path"),
            is_by_model: get(question, "by_model").and_then(Value::as_bool) == Some(true),
            title: text(&form_texts, "title"),
            details: text(&form_texts, "details"),
            form,
            is_single,
            fields,
            places,
            today,
            size: (size.0.into(), size.1.into()),
            drafts,
            views,
            has_review: pages.len() > 1,
            ctrl_c: "Stop the Run".to_string(),
            pages,
            judged: BTreeSet::new(),
            gone_through: BTreeSet::new(),
            message: None,
            reader: None,
            scrolled: 0,
            focus: None,
            answer: Value::None,
            values: Dict::new(),
            asked: Vec::new(),
            wrong: BTreeMap::new(),
            others: Vec::new(),
        };
        drawn.look();
        drawn.focus = drawn.asked.first().copied();
        drawn
    }

    // What the terminal does.

    pub fn resize(&mut self, size: (u16, u16)) {
        self.size = (size.0.into(), size.1.into());
    }

    /// What `ctrl+c` is said to do, if it doesn't stop the run.
    pub fn ctrl_c_does(&mut self, verb: &str) {
        self.ctrl_c = verb.to_string();
    }

    /// What `ctrl+g` opens in an editor.
    pub fn text_to_edit(&self) -> &str {
        self.focus.map_or("", |at| &self.drafts[at].text)
    }

    pub fn edited(&mut self, text: &str) {
        if let Some(at) = self.focus {
            let text = all_lines(text).trim_end_matches('\n').to_string();
            self.views[at].caret = text.chars().count();
            self.drafts[at].text = text;
            self.message = None;
            self.look();
        }
    }

    /// No editor could be opened.
    pub fn not_edited(&mut self, why: &str) {
        self.message = Some(why.to_string());
    }

    /// The run hasn't taken the answer.
    pub fn refused(&mut self, why: &str) {
        self.message = Some(format!("The answer can't be taken: {why}"));
        self.reader = None;
        if self.has_review {
            self.focus = None;
        }
    }

    pub fn key(&mut self, key: &Key) -> Did {
        if let Some(reader) = &mut self.reader {
            if read_on(reader, key, self.size.1) {
                self.reader = None;
            }
            return Did::Something;
        }
        if *key == Key::Esc {
            return Did::Later;
        }
        let before = self.focus;
        let message = self.message.take().map(|it| (it, self.drafts.clone()));
        let did = match before {
            None => self.review_key(key),
            Some(at) => self.field_key(at, key),
        };
        self.look();
        if let Some((message, drafts)) = message {
            if self.message.is_none() && drafts == self.drafts {
                // Else it was about another answer.
                self.message = Some(message);
            }
        }
        if self.focus.is_some_and(|at| !self.asked.contains(&at)) {
            let end = before.map_or(self.fields.len(), |at| at + 1);
            let last = self.asked.iter().rev().find(|at| **at < end);
            self.focus = last.or(self.asked.first()).copied().or(self.focus);
        }
        if self.focus != before {
            self.scrolled = 0;
            if let Some(before) = before.filter(|at| !is_empty(&self.drafts[*at])) {
                self.judged.insert(before);
            }
        }
        did
    }

    // What is in it.

    fn look(&mut self) {
        let looked = look_at_drafts(&self.form, &self.drafts, self.places.as_deref());
        let fields = self.fields.iter().enumerate();
        let asked = fields.filter(|(_, field)| looked.asked.contains(&field.name));
        self.asked = asked.map(|(at, _)| at).collect();
        self.wrong.clear();
        self.others.clear();
        for problem in &looked.problems {
            let mut asked = self.asked.iter();
            match asked.find(|at| self.fields[**at].name == problem.at) {
                Some(at) => {
                    self.wrong.insert(*at, problem.message.clone());
                }
                None => self.others.push(problem.sentence("")),
            }
        }
        self.answer = looked.answer;
        self.values = looked.values;
    }

    fn page_of(&self, at: usize) -> usize {
        let page = self.pages.iter().position(|page| page.contains(&at));
        page.unwrap_or_default()
    }

    fn is_asked(&self, at: usize) -> bool {
        self.asked.contains(&at)
    }

    fn shown_pages(&self) -> Vec<usize> {
        let pages = self.pages.iter().enumerate();
        let shown = pages.filter(|(_, page)| page.iter().any(|at| self.is_asked(*at)));
        shown.map(|(number, _)| number).collect()
    }

    fn on_page(&self, at: usize) -> Vec<usize> {
        let page = self.pages[self.page_of(at)].iter().copied();
        page.filter(|at| self.is_asked(*at)).collect()
    }

    fn next(&self, at: usize) -> Option<usize> {
        self.asked.iter().copied().find(|each| *each > at)
    }

    fn before(&self, at: Option<usize>) -> Option<usize> {
        let mut asked = self.asked.iter().rev().copied();
        asked.find(|each| at.is_none_or(|at| *each < at))
    }

    /// If its options stand below each other.
    fn is_list(&self, at: usize) -> bool {
        self.fields[at].options.is_some() && !self.is_row_of_options(at)
    }

    fn is_row_of_options(&self, at: usize) -> bool {
        let field = &self.fields[at];
        let Some(options) = field.choices() else {
            return false;
        };
        if options.len() > MAX_NUMBERED || is_on(&field.other) || is_on(&field.order) {
            return false;
        }
        let says_more = |it: &Choice| it.description.is_some() || it.preview.is_some();
        if self.on_page(at).len() < 2 || options.iter().any(says_more) {
            return false;
        }
        let needed: i64 = options.iter().map(|it| width(label_of(it)) + 5).sum();
        needed - 3 <= self.size.0 - 4 - self.label_width(at)
    }

    fn is_filtered(&self, at: usize) -> bool {
        self.is_list(at) && options_of(&self.fields[at]).len() > MAX_NUMBERED
    }

    fn is_several(&self, at: usize) -> bool {
        kind_of(&self.fields[at]) == Kind::Array
    }

    /// The places of the options and of one's own answers as they are listed, and
    /// None for a new one.
    fn rows(&self, at: usize) -> Vec<Option<usize>> {
        let (field, draft, view) = (&self.fields[at], &self.drafts[at], &self.views[at]);
        let options = options_of(field);
        let looked_for = py_strip(&view.filter).to_lowercase();
        let fits = |place: &usize| {
            let Some(option) = options.get(*place) else {
                return true;
            };
            let has_it = |text: &str| text.to_lowercase().contains(&looked_for);
            looked_for.is_empty() || has_it(label_of(option)) || has_it(&text_of_value(option))
        };
        let shown = view.places.iter().copied().filter(fits).map(Some);
        let has_room = match self.is_several(at) {
            true => draft.own.iter().all(|own| !py_strip(own).is_empty()),
            false => draft.own.is_empty(),
        };
        let new = (is_on(&field.other) && has_room).then_some(None);
        shown.chain(new).collect()
    }

    /// If the cursor stands on an answer of one's own, its number.
    fn own_at(&self, at: usize) -> Option<usize> {
        if !self.is_list(at) {
            return None;
        }
        match at_cursor(&self.rows(at), &self.views[at])? {
            None => Some(self.drafts[at].own.len()),
            Some(place) => place.checked_sub(options_of(&self.fields[at]).len()),
        }
    }

    // The keys.

    fn review_key(&mut self, key: &Key) -> Did {
        match key {
            Key::Enter => return self.send(),
            Key::BackTab | Key::Left => self.focus = self.before(None),
            Key::Up => self.scrolled -= 1,
            Key::PageUp => self.scrolled -= 10,
            Key::Down => self.scrolled += 1,
            Key::PageDown => self.scrolled += 10,
            _ => {}
        }
        Did::Something
    }

    fn field_key(&mut self, at: usize, key: &Key) -> Did {
        if *key != Key::Tab {
            self.views[at].paths.clear();
        }
        if *key == Key::PageDown || (is_text(key, "v") && !self.takes_text(at)) {
            let fields = self.fields_of_page(at);
            let text = self.more_to_read(at, &fields).map(str::to_string);
            self.reader = text.map(|text| Reader { text, top: 0 });
            return Did::Something;
        }
        match key {
            Key::Tab => {
                if !self.complete(at) {
                    let following = self.next(at);
                    if following.is_some() || self.has_review {
                        self.leave_page(at, following);
                    }
                }
            }
            Key::BackTab => self.focus = self.before(Some(at)).or(Some(at)),
            Key::Enter => return self.enter(at),
            Key::Editor if self.is_box(at) => return Did::Editor,
            Key::Editor => {}
            key if self.change(at, key) => {}
            Key::Up => self.go(at, self.before(Some(at))),
            Key::Down => self.go(at, self.next(at)),
            Key::Left if self.is_list(at) => self.turn_page(at, false),
            Key::Right if self.is_list(at) => self.turn_page(at, true),
            _ => {}
        }
        Did::Something
    }

    fn go(&mut self, at: usize, to: Option<usize>) {
        if to.is_some_and(|to| self.page_of(to) == self.page_of(at)) {
            self.focus = to;
        }
    }

    fn turn_page(&mut self, at: usize, is_forward: bool) {
        let pages = self.shown_pages();
        let current = pages.iter().position(|page| *page == self.page_of(at));
        let current = current.unwrap_or_default();
        let to = match is_forward {
            true => current + 1,
            false => match current.checked_sub(1) {
                Some(to) => to,
                None => return,
            },
        };
        if let Some(page) = pages.get(to) {
            let mut page = self.pages[*page].iter().copied();
            let first = page.find(|at| self.is_asked(*at));
            self.leave_page(at, first);
        } else if self.has_review {
            self.leave_page(at, None);
        }
    }

    fn leave_page(&mut self, at: usize, to: Option<usize>) {
        let page = self.page_of(at);
        if to.is_none_or(|to| self.page_of(to) > page) {
            self.gone_through.insert(page);
        }
        self.focus = to;
    }

    fn enter(&mut self, at: usize) -> Did {
        let is_list = self.is_list(at);
        if is_list && !self.is_several(at) {
            self.choose(at);
            self.look();
        }
        let page = self.on_page(at);
        let following = self.next(at);
        let is_here = following.is_some_and(|following| page.contains(&following));
        if is_here && (is_list || !self.has_review) {
            self.focus = following;
            return Did::Something;
        }
        if let Some(wrong) = page.iter().find(|at| self.wrong.contains_key(*at)) {
            self.focus = Some(*wrong);
            self.judged.extend(page);
            return Did::Something;
        }
        if !self.has_review {
            return self.send();
        }
        let to = page.last().and_then(|last| self.next(*last));
        self.leave_page(at, to);
        Did::Something
    }

    fn send(&mut self) -> Did {
        if let Some(first) = self.wrong.keys().next() {
            self.focus = Some(*first);
            self.judged.extend(self.wrong.keys());
        } else if !self.others.is_empty() {
            let why = joined(self.others.clone());
            self.message = Some(format!("The answer can't be taken: {why}"));
        } else {
            return Did::Answer(self.answer.clone());
        }
        Did::Something
    }

    /// What the cursor stands on is the answer to a field with one.
    fn choose(&mut self, at: usize) {
        if let Some(place) = at_cursor(&self.rows(at), &self.views[at]) {
            let place = place.unwrap_or_else(|| self.new_own(at));
            self.drafts[at].chosen = vec![place];
        }
    }

    fn new_own(&mut self, at: usize) -> usize {
        let draft = &mut self.drafts[at];
        draft.own.push(String::new());
        let place = options_of(&self.fields[at]).len() + draft.own.len() - 1;
        self.views[at].places.push(place);
        self.views[at].caret = 0;
        place
    }

    fn tick(&mut self, at: usize, place: usize) {
        let (draft, view) = (&mut self.drafts[at], &self.views[at]);
        let was = draft.chosen.clone();
        let is_ticked = |each: &usize| was.contains(each) != (*each == place);
        draft.chosen = view.places.iter().copied().filter(is_ticked).collect();
    }

    /// If letters go into what is typed there.
    fn takes_text(&self, at: usize) -> bool {
        let field = &self.fields[at];
        if field.options.is_none() {
            return !is_switch(field);
        }
        self.is_filtered(at) || self.own_at(at).is_some()
    }

    fn is_box(&self, at: usize) -> bool {
        let field = &self.fields[at];
        (self.is_several(at) && field.options.is_none()) || has_lines(field)
    }

    /// False if the field has nothing to do with *key*.
    fn change(&mut self, at: usize, key: &Key) -> bool {
        if self.is_list(at) {
            return self.change_list(at, key);
        }
        if self.fields[at].options.is_some() {
            return self.change_row(at, key);
        }
        let is_box = self.is_box(at);
        let (field, draft, view) = (&self.fields[at], &mut self.drafts[at], &mut self.views[at]);
        let is_sideways = matches!(key, Key::Left | Key::Right);
        if is_switch(field) {
            let changes = is_sideways || is_text(key, " ");
            if changes {
                draft.yes = Some(draft.yes != Some(true));
            }
            return changes;
        }
        if kind_of(field).is_numeric() && is_sideways {
            draft.text = next_number(field, &draft.text, if *key == Key::Left { -1 } else { 1 });
            view.caret = draft.text.chars().count();
            return true;
        }
        if is_box && matches!(key, Key::Up | Key::Down) {
            return self.move_in_box(at, *key == Key::Down);
        }
        match edit(&draft.text, view.caret, key, is_box) {
            Some(edited) => {
                (draft.text, view.caret) = edited;
                true
            }
            None => false,
        }
    }

    fn change_row(&mut self, at: usize, key: &Key) -> bool {
        let several = self.is_several(at);
        if !matches!(key, Key::Left | Key::Right) {
            let ticks = several && is_text(key, " ");
            if ticks {
                self.tick(at, self.views[at].at);
            }
            return ticks;
        }
        let last = options_of(&self.fields[at]).len().saturating_sub(1);
        let (draft, view) = (&mut self.drafts[at], &mut self.views[at]);
        if several || !draft.chosen.is_empty() {
            view.at = match key {
                Key::Right => last.min(view.at + 1),
                _ => view.at.saturating_sub(1),
            };
        }
        if !several {
            draft.chosen = vec![view.at];
        }
        true
    }

    fn change_list(&mut self, at: usize, key: &Key) -> bool {
        let (listed, several) = (self.rows(at), self.is_several(at));
        let cursor = self.views[at].at.min(listed.len().saturating_sub(1));
        self.views[at].at = cursor;
        let moved = |is_down: bool| match is_down {
            true => Some(cursor + 1).filter(|to| *to < listed.len()),
            false => cursor.checked_sub(1),
        };
        match key {
            Key::Up | Key::Down => {
                let to = moved(*key == Key::Down);
                if let Some(to) = to {
                    self.move_to(at, to);
                }
                return to.is_some();
            }
            Key::AltUp | Key::AltDown if is_on(&self.fields[at].order) => {
                if let Some(to) = moved(*key == Key::AltDown) {
                    self.reorder(at, listed[cursor], listed[to], to);
                }
                return true;
            }
            _ => {}
        }
        if let Some(own) = self.own_at(at) {
            return self.type_own(at, own, key);
        }
        if several && is_text(key, " ") {
            if let Some(place) = listed.get(cursor) {
                self.tick(at, place.unwrap_or_default());
                // The next one is looked for in all of them.
                self.views[at].filter.clear();
                let row = self.rows(at).iter().position(|row| row == place);
                self.views[at].at = row.unwrap_or_default();
            }
            return true;
        }
        if self.is_filtered(at) {
            let view = &mut self.views[at];
            let end = view.filter.chars().count();
            let is_a_move = matches!(
                key,
                Key::Left | Key::Right | Key::Home | Key::End | Key::WordLeft | Key::WordRight
            );
            return match edit(&view.filter, end, key, false).filter(|_| !is_a_move) {
                Some((filter, _)) => {
                    view.filter = filter;
                    self.go_to_first(at);
                    true
                }
                None => false,
            };
        }
        let Some(number) = number_key(key).filter(|_| is_numbered(&self.fields[at])) else {
            return false;
        };
        if let Some(place) = listed.get(number - 1) {
            self.move_to(at, number - 1);
            if self.own_at(at).is_none() {
                match several {
                    true => self.tick(at, place.unwrap_or_default()),
                    // Sending it takes a key of its own.
                    false => drop(self.enter(at)),
                }
            }
        }
        true
    }

    /// Two entries of an ordered list, of which *one* has the cursor, change places.
    fn reorder(&mut self, at: usize, one: Option<usize>, other: Option<usize>, to: usize) {
        let (draft, view) = (&mut self.drafts[at], &mut self.views[at]);
        let place_of = |place: Option<usize>| view.places.iter().position(|it| Some(*it) == place);
        if let (Some(one), Some(other)) = (place_of(one), place_of(other)) {
            view.places.swap(one, other);
            let places = view.places.iter().copied();
            draft.chosen = places.filter(|it| draft.chosen.contains(it)).collect();
            view.at = to;
        }
    }

    /// *key* in the answer of one's own with the number *own*, which may be a new one.
    fn type_own(&mut self, at: usize, own: usize, key: &Key) -> bool {
        let written = self.drafts[at].own.get(own).cloned();
        let is_new = written.is_none();
        let caret = if is_new { 0 } else { self.views[at].caret };
        let edited = edit(&written.unwrap_or_default(), caret, key, false);
        let Some((text, caret)) = edited.filter(|(text, _)| !is_new || !text.is_empty()) else {
            return false;
        };
        if is_new {
            let place = self.new_own(at);
            match self.is_several(at) {
                true => self.tick(at, place),
                false => self.drafts[at].chosen = vec![place],
            }
        }
        self.drafts[at].own[own] = text;
        self.views[at].caret = caret;
        true
    }

    /// To the first option that fits the filter.
    fn go_to_first(&mut self, at: usize) {
        let (listed, count) = (self.rows(at), options_of(&self.fields[at]).len());
        let mut places = listed.iter();
        match places.position(|place| place.is_some_and(|place| place < count)) {
            Some(first) => self.move_to(at, first),
            None if !listed.is_empty() => self.make_filter_own(at),
            None => {}
        }
    }

    /// No option has it in it, so all of it is an answer of one's own, and the whole
    /// list is there again.
    fn make_filter_own(&mut self, at: usize) {
        let (several, count) = (self.is_several(at), options_of(&self.fields[at]).len());
        // A field with one answer has one of one's own.
        let mut own = self.drafts[at].own.iter();
        let free = own.position(|text| !several || py_strip(text).is_empty());
        let place = free.map_or_else(|| self.new_own(at), |own| count + own);
        let filter = std::mem::take(&mut self.views[at].filter);
        self.views[at].caret = filter.chars().count();
        self.drafts[at].own[place - count] = filter;
        if !several {
            self.drafts[at].chosen = vec![place];
        } else if !self.drafts[at].chosen.contains(&place) {
            self.tick(at, place);
        }
        let row = self.rows(at).iter().position(|row| *row == Some(place));
        self.views[at].at = row.unwrap_or_default();
    }

    fn move_to(&mut self, at: usize, to: usize) {
        self.views[at].at = to;
        if let Some(own) = self.own_at(at) {
            let own = self.drafts[at].own.get(own);
            self.views[at].caret = own.map_or(0, |own| own.chars().count());
        }
        if !self.is_several(at) {
            let place = self.rows(at).get(to).copied().flatten();
            self.drafts[at].chosen = place.into_iter().collect();
        }
    }

    fn move_in_box(&mut self, at: usize, is_down: bool) -> bool {
        let wide = self.box_width() - 2;
        let (text, view) = (&self.drafts[at].text, &mut self.views[at]);
        let found = rows(text, wide);
        let row = row_of(&found, view.caret);
        let to = match is_down {
            true => Some(row + 1),
            false => row.checked_sub(1),
        };
        let Some((to, target)) = to.and_then(|to| Some((to, found.get(to)?))) else {
            return false;
        };
        let part = |range: Range<usize>| {
            let part = text.chars().skip(range.start).take(range.len());
            part.collect::<String>()
        };
        let column = width(&part(found[row].start..view.caret));
        let goes_on = found.get(to + 1).is_some_and(|it| it.start == target.end);
        view.caret = target.start;
        let mut used = 0;
        for cluster in clusters(&part(target.clone())) {
            used += width(cluster);
            let after = view.caret + cluster.chars().count();
            if used > column || (after == target.end && goes_on) {
                break;
            }
            view.caret = after;
        }
        true
    }

    /// Go on with the path that is typed. False if there is nothing to add.
    fn complete(&mut self, at: usize) -> bool {
        let format = known_text(self.fields[at].format.as_ref());
        let takes_files = format == Some("file");
        let Some(places) = self
            .places
            .as_deref()
            .filter(|_| takes_files || format == Some("folder"))
        else {
            return false;
        };
        let (draft, view) = (&mut self.drafts[at], &mut self.views[at]);
        if !view.paths.is_empty() {
            return false;
        }
        let begins = draft.text.rfind('/').map_or(0, |at| at + 1);
        let (folder, begun) = draft.text.split_at(begins);
        let looked_in = match folder.strip_prefix("~/") {
            Some(rest) => {
                let home = places.home().unwrap_or_else(|| "~".to_string());
                format!("{}/{rest}", home.trim_end_matches('/'))
            }
            None => folder.to_string(),
        };
        let fits = |(name, kind): (String, PlaceKind)| {
            let is_folder = kind == PlaceKind::Folder;
            let fits = name.starts_with(begun)
                && (is_folder || takes_files)
                && (begun.starts_with('.') || !name.starts_with('.'));
            fits.then(|| if is_folder { name + "/" } else { name })
        };
        let inside = places.inside(&looked_in).into_iter();
        let mut fits: Vec<String> = inside.filter_map(fits).collect();
        fits.sort();
        let common = common_start(&fits).to_string();
        let is_longer = common.len() > begun.len();
        if is_longer {
            draft.text = format!("{folder}{common}");
            view.caret = draft.text.chars().count();
        }
        if fits.len() > 1 {
            view.paths = fits;
        }
        is_longer || !view.paths.is_empty()
    }
}

fn options_of(field: &Field) -> &[Choice] {
    field.choices().unwrap_or(&[])
}

fn text_of_value(option: &Choice) -> String {
    option.value.known().map(as_text).unwrap_or_default()
}

fn page_of(field: &Field) -> Option<&str> {
    known_text(field.page.as_ref())
}

fn known_value(slot: &Option<Slot<Value>>) -> Option<&Value> {
    slot.as_ref()?.known()
}

/// What the cursor stands on; None if the list is empty.
fn at_cursor(listed: &[Option<usize>], view: &View) -> Option<Option<usize>> {
    listed
        .get(view.at.min(listed.len().saturating_sub(1)))
        .copied()
}

fn is_text(key: &Key, text: &str) -> bool {
    matches!(key, Key::Text(typed) if typed == text)
}

/// 1 to 9.
fn number_key(key: &Key) -> Option<usize> {
    match key {
        Key::Text(typed) if typed.len() == 1 => typed.parse().ok().filter(|number| *number > 0),
        _ => None,
    }
}

/// True if whoever reads is done with it.
fn read_on(reader: &mut Reader, key: &Key, high: i64) -> bool {
    let page = (high - 7).max(1);
    match key {
        Key::Up => reader.top -= 1,
        Key::Down => reader.top += 1,
        Key::PageUp => reader.top -= page,
        Key::PageDown => reader.top += page,
        Key::Home => reader.top = 0,
        // The last page is found when it is drawn.
        Key::End => reader.top = i64::from(i32::MAX),
        key if is_text(key, " ") => reader.top += page,
        Key::Esc | Key::Enter => return true,
        key => return is_text(key, "v") || is_text(key, "q"),
    }
    false
}

fn first_view(field: &Field, draft: &Draft) -> View {
    let mut view = View {
        caret: draft.text.chars().count(),
        ..View::default()
    };
    let Some(options) = field.choices() else {
        return view;
    };
    let mut places: Vec<usize> = Vec::new();
    if is_on(&field.order) {
        places.extend(&draft.chosen);
    }
    let all = 0..options.len() + draft.own.len();
    let others: Vec<usize> = all.filter(|place| !places.contains(place)).collect();
    places.extend(others);
    if kind_of(field) != Kind::Array {
        if let Some(chosen) = draft.chosen.first() {
            let at = places.iter().position(|place| place == chosen);
            view.at = at.unwrap_or_default();
            if let Some(own) = draft.own.first() {
                view.caret = own.chars().count();
            }
        }
    }
    view.places = places;
    view
}

fn is_empty(draft: &Draft) -> bool {
    py_strip(&draft.text).is_empty() && draft.chosen.is_empty() && draft.yes.is_none()
}

/// The one of the *rows* in which the *caret* stands.
fn row_of(rows: &[Range<usize>], caret: usize) -> usize {
    let row = rows.iter().rposition(|row| row.start <= caret);
    row.unwrap_or_default()
}

/// *text* before and after its first *at* characters.
fn split_at_char(text: &str, at: usize) -> (&str, &str) {
    let at = text.char_indices().nth(at).map_or(text.len(), |(at, _)| at);
    text.split_at(at)
}

fn exact(value: &Value) -> Option<f64> {
    let number = match value {
        Value::Int(_) => small_int(value)? as f64,
        Value::Float(number) => *number,
        _ => return None,
    };
    (number.abs() <= EXACT).then_some(number)
}

fn next_number(field: &Field, text: &str, by: i64) -> String {
    let (low, high) = (known_value(&field.min), known_value(&field.max));
    if py_strip(text).is_empty() {
        let start = low.or(high).cloned();
        return json(&start.unwrap_or(Value::from(0_i64)));
    }
    let free = Field {
        min: None,
        max: None,
        ..field.clone()
    };
    let value = given(&free, &Value::from(text), None).ok();
    let next = value.filter(|value| exact(value).is_some());
    let next = next.and_then(|value| match value {
        Value::Float(number) => Some(Value::Float(number + by as f64)),
        value => Some(Value::from(small_int(&value)? + by)),
    });
    let Some(mut value) = next else {
        return text.to_string();
    };
    if let Some(low) = low.filter(|low| value.py_lt(low).unwrap_or(false)) {
        value = low.clone();
    }
    if let Some(high) = high.filter(|high| value.py_gt(high).unwrap_or(false)) {
        value = high.clone();
    }
    json(&value)
}

/// What the sorted *names* have in common.
fn common_start(names: &[String]) -> &str {
    let (Some(first), Some(last)) = (names.first(), names.last()) else {
        return "";
    };
    let differs = first.char_indices().zip(last.chars());
    let differs = differs
        .into_iter()
        .find(|((_, one), other)| one != other)
        .map(|((at, _), _)| at);
    &first[..differs.unwrap_or(first.len().min(last.len()))]
}

/// *text* and the *caret* after *key*, or None if it isn't one for a text.
fn edit(text: &str, caret: usize, key: &Key, has_lines: bool) -> Option<(String, usize)> {
    let (before, after) = split_at_char(text, caret);
    let new = match key {
        Key::NewLine if has_lines => Some("\n".to_string()),
        Key::Text(new) | Key::Paste(new) => {
            let new = all_lines(&new.replace("\r\n", "\n").replace('\r', "\n"));
            Some(match has_lines {
                true => new,
                false => one_line_as_it_is(&new),
            })
        }
        _ => None,
    };
    if let Some(new) = new {
        let caret = caret + new.chars().count();
        return Some((format!("{before}{new}{after}"), caret));
    }
    let chars = |text: &str| text.chars().count();
    let last_cluster = || clusters(before).last().map_or(0, |last| last.len());
    let next_cluster = || clusters(after).first().map_or(0, |first| first.len());
    let word_before = || word(clusters(before).into_iter().rev());
    let line_start = before.rfind('\n').map_or(0, |at| at + 1);
    let to = match key {
        Key::Left => caret - chars(&before[before.len() - last_cluster()..]),
        Key::Right => caret + chars(&after[..next_cluster()]),
        Key::Home => caret - chars(&before[line_start..]),
        Key::End => caret + chars(&after[..after.find('\n').unwrap_or(after.len())]),
        Key::WordLeft => caret - chars(&before[before.len() - word_before()..]),
        Key::WordRight => caret + chars(&after[..word(clusters(after).into_iter())]),
        Key::Delete => return Some((format!("{before}{}", &after[next_cluster()..]), caret)),
        Key::Backspace | Key::DeleteWord | Key::DeleteLine => {
            let start = match key {
                Key::Backspace => before.len() - last_cluster(),
                Key::DeleteWord => before.len() - word_before(),
                _ => line_start,
            };
            let kept = &before[..start];
            return Some((format!("{kept}{after}"), chars(kept)));
        }
        _ => return None,
    };
    Some((text.to_string(), to))
}

/// The length of the next word, and of the spaces before it.
fn word<'a>(parts: impl Iterator<Item = &'a str>) -> usize {
    let (mut length, mut is_in_word) = (0, false);
    for part in parts {
        let is_space = matches!(part, " " | "\n" | "\t");
        if is_space && is_in_word {
            break;
        }
        is_in_word |= !is_space;
        length += part.len();
    }
    length
}
