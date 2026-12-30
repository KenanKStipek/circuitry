//! `tests/ask/drawn.json` and `golden/random_drawn.json`: what the drawn form looks
//! like after each key in `cof`, and that it looks the same here.
//! Made by `electricity/scripts/generate_drawn_ask_forms.py`; more of them in the file
//! that `ELECTRICITY_ASK_DRAWN` names.

use chrono::NaiveDate;
use electricity_ask::{Clock, Did, DrawnForm, Key, Line, Style, answered, check_answer, put_off};
use electricity_json::load_json;
use electricity_value::{Dict, Value};

mod support;
use support::Corpus;

fn at<'a>(entry: &'a Dict, key: &str) -> &'a Value {
    static NOTHING: Value = Value::None;
    entry.get(&Value::from(key)).unwrap_or(&NOTHING)
}

fn number(value: &Value) -> Option<i64> {
    electricity_json::dumps(value, electricity_json::WriteMode::COMPACT)
        .ok()?
        .parse()
        .ok()
}

fn name_of(style: Style) -> &'static str {
    match style {
        Style::Plain => "",
        Style::Accent => "accent",
        Style::Rule => "rule",
        Style::Key => "key",
        Style::Dim => "dim",
        Style::Bold => "bold",
        Style::Done => "done",
        Style::Error => "error",
        Style::Chosen => "chosen",
        Style::Field => "field",
        Style::Caret => "caret",
    }
}

fn key_of(written: &Value) -> Key {
    if let Some([name, text]) = written.as_list() {
        let text = text.as_str().expect("a text").to_string();
        return match name.as_str() {
            Some("paste") => Key::Paste(text),
            _ => Key::Text(text),
        };
    }
    match written.as_str().expect("the name of a key") {
        "enter" => Key::Enter,
        "newline" => Key::NewLine,
        "tab" => Key::Tab,
        "shift+tab" => Key::BackTab,
        "esc" => Key::Esc,
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "home" => Key::Home,
        "end" => Key::End,
        "page-up" => Key::PageUp,
        "page-down" => Key::PageDown,
        "alt+up" => Key::AltUp,
        "alt+down" => Key::AltDown,
        "word-left" => Key::WordLeft,
        "word-right" => Key::WordRight,
        "backspace" => Key::Backspace,
        "delete" => Key::Delete,
        "delete-word" => Key::DeleteWord,
        "delete-line" => Key::DeleteLine,
        "ctrl+g" => Key::Editor,
        other => panic!("an unknown key: {other}"),
    }
}

fn size_of(written: &Value) -> (u16, u16) {
    let sides: Vec<u16> = written
        .as_list()
        .expect("a size")
        .iter()
        .map(|side| number(side).expect("a number") as u16)
        .collect();
    (sides[0], sides[1])
}

fn clock_of(written: &Value) -> Clock {
    let [waited, remaining, stands, is_paused] = written.as_list().expect("a clock") else {
        panic!("four entries");
    };
    Clock {
        waited_s: number(waited).expect("seconds") as u64,
        remaining_ms: number(remaining),
        stands: stands.as_bool() == Some(true),
        is_paused: is_paused.as_bool(),
    }
}

fn line_of(written: &Value) -> Line {
    let style = |name: &str| {
        let all = [
            Style::Plain,
            Style::Accent,
            Style::Rule,
            Style::Key,
            Style::Dim,
            Style::Bold,
            Style::Done,
            Style::Error,
            Style::Chosen,
            Style::Field,
            Style::Caret,
        ];
        all.into_iter().find(|style| name_of(*style) == name)
    };
    let span = |span: &Value| {
        let [text, name] = span.as_list().expect("a span") else {
            panic!("a text and a style");
        };
        let name = name.as_str().expect("a style");
        (
            text.as_str().expect("a text").to_string(),
            style(name).expect("a known style"),
        )
    };
    let spans = written.as_list().expect("a line").iter();
    spans.map(span).collect()
}

/// FNV-1a of what is drawn, as the script has it.
fn number_of(lines: &[Line]) -> String {
    let mut found: u64 = 0xcbf2_9ce4_8422_2325;
    let lines: Vec<String> = lines
        .iter()
        .map(|line| {
            let spans = line
                .iter()
                .map(|(text, style)| format!("{}\u{1e}{text}", name_of(*style)));
            spans.collect::<Vec<_>>().join("\u{1f}")
        })
        .collect();
    for byte in lines.join("\n").bytes() {
        found = (found ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
    }
    format!("{found:016x}")
}

/// Every line of a look, with what changed since the last one.
fn is_the_look(shown: &[Line], before: &mut Vec<Line>, recorded: &Dict) -> Result<(), String> {
    if let Some(look) = at(recorded, "look").as_str() {
        return match number_of(shown) == look {
            true => Ok(()),
            false => Err(as_text(shown)),
        };
    }
    before.resize(
        number(at(recorded, "count")).expect("a count") as usize,
        Vec::new(),
    );
    for (place, line) in at(recorded, "new").as_dict().expect("lines") {
        let place: usize = place.as_str().expect("a place").parse().expect("a number");
        before[place] = line_of(line);
    }
    match before == shown {
        true => Ok(()),
        false => Err(format!("{}\n--- cof:\n{}", as_text(shown), as_text(before))),
    }
}

fn as_text(lines: &[Line]) -> String {
    let line = |line: &Line| {
        let spans = line.iter().map(|(text, style)| match name_of(*style) {
            "" => text.clone(),
            name => format!("<{name}>{text}</>"),
        });
        spans.collect::<String>()
    };
    lines.iter().map(line).collect::<Vec<_>>().join("\n")
}

fn draw(entry: &Dict, corpus: &Corpus, today: NaiveDate) -> Result<(), String> {
    let question = at(entry, "question").as_dict().expect("a question");
    let form = at(question, "form");
    let path = at(question, "path").as_str().expect("a path");
    let mut drawn = DrawnForm::new(
        question,
        size_of(at(entry, "size")),
        today,
        Some(Box::new(corpus)),
    );
    let mut clock = clock_of(at(entry, "clock"));
    let mut before = Vec::new();
    let first = at(entry, "first").as_dict().expect("a look");
    is_the_look(&drawn.lines(&clock), &mut before, first)
        .map_err(|it| format!("at first:\n{it}"))?;
    for (number, step) in at(entry, "steps")
        .as_list()
        .expect("steps")
        .iter()
        .enumerate()
    {
        let step = step.as_dict().expect("a step");
        let mut did = Did::Something;
        for (what, given) in step {
            match what.as_str() {
                Some("key") => did = drawn.key(&key_of(given)),
                Some("clock") => clock = clock_of(given),
                Some("size") => drawn.resize(size_of(given)),
                Some("edited") => drawn.edited(given.as_str().expect("a text")),
                Some("ctrl_c") => drawn.ctrl_c_does(given.as_str().expect("a text")),
                Some("not_edited") => drawn.not_edited(given.as_str().expect("a text")),
                Some("refused") => drawn.refused(given.as_str().expect("a text")),
                _ => {}
            }
        }
        let name = match &did {
            Did::Something => "something",
            Did::Later => "later",
            Did::Editor => "editor",
            Did::Answer(_) => "answer",
        };
        let said = format!("step {number}, {:?}", step.iter().next());
        if at(step, "did").as_str() != Some(name) {
            return Err(format!("{said}: {did:?}"));
        }
        if let Did::Answer(answer) = &did {
            if answer != at(step, "answer") {
                return Err(format!("{said}: {did:?}"));
            }
            let value = check_answer(form, answer, Some(corpus)).map_err(|it| format!("{it:?}"))?;
            let line = answered(path, form, &value, Some("osi"), 60);
            if line != line_of(at(entry, "said")) {
                return Err(format!("{said}: {}", as_text(&[line])));
            }
            break;
        }
        is_the_look(&drawn.lines(&clock), &mut before, step)
            .map_err(|it| format!("{said}:\n{it}"))?;
    }
    let line = put_off(path, Some("cof answer 1f0c2a9b"), true);
    match line == line_of(at(entry, "put_off")) {
        true => Ok(()),
        false => Err(as_text(&[line])),
    }
}

fn compare(path: &str, at_least: usize) {
    let text = std::fs::read_to_string(path).expect("the forms");
    let whole = load_json(&text).expect("JSON");
    let corpus = Corpus::of(&whole);
    let today = at(whole.as_dict().expect("a mapping"), "today");
    let today = today.as_str().expect("a day").parse().expect("a day");
    assert!(corpus.forms.len() >= at_least);
    let mut differ = Vec::new();
    for (number, entry) in corpus.forms.iter().enumerate() {
        let entry = entry.as_dict().expect("an entry");
        if let Err(why) = draw(entry, &corpus, today) {
            let params = format!("{:?}", at(entry, "params"));
            let params: String = params.chars().take(600).collect();
            differ.push(format!("{number}: {params}\n{why}"));
        }
    }
    let shown = differ[..differ.len().min(3)].join("\n\n");
    assert!(differ.is_empty(), "{} differ:\n{shown}", differ.len());
}

#[test]
fn draws_each_form_as_cof_does() {
    let here = env!("CARGO_MANIFEST_DIR");
    compare(&format!("{here}/../../../tests/ask/drawn.json"), 30);
}

#[test]
fn draws_random_keys_in_random_forms_as_cof_does() {
    let here = env!("CARGO_MANIFEST_DIR");
    compare(&format!("{here}/tests/golden/random_drawn.json"), 300);
    if let Ok(more) = std::env::var("ELECTRICITY_ASK_DRAWN") {
        compare(&more, 1);
    }
}

#[test]
fn a_text_can_be_of_any_length() {
    let form = r#"{"path": "prime.go", "document": "d.yml", "by_model": false, "form":
        {"title": "?", "single": true, "fields": [{"name": "value", "question": "?", "type": "string", "required": true}]}}"#;
    let form = load_json(form).expect("JSON");
    let today = NaiveDate::from_ymd_opt(2026, 12, 28).expect("a day");
    let mut drawn = DrawnForm::new(form.as_dict().expect("a form"), (80, 22), today, None);
    // Only texts that are shown are cut, with a line that says so.
    let long = "wörd ".repeat(50_000);
    assert_eq!(drawn.key(&Key::Paste(long.clone())), Did::Something);
    assert_eq!(drawn.key(&Key::Text("x".to_string())), Did::Something);
    let shown = as_text(&drawn.lines(&Clock::default()));
    assert!(shown.contains("wörd x"), "{shown}");
    assert_eq!(drawn.text_to_edit(), format!("{long}x"));
    drawn.edited(&format!("{long}\x1b[2J{long}y\n"));
    assert_eq!(
        drawn.key(&Key::Enter),
        Did::Answer(Value::from(format!("{long}[2J{long}y")))
    );
}
