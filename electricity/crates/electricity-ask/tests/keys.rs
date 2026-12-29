//! `tests/ask/keys.json`: what a terminal sends, as the keys of a form, the same as in `cof`.

use electricity_ask::{Key, Keys, Sent};
use electricity_json::load_json;
use electricity_value::Value;

fn name_of(sent: &Sent) -> String {
    let key = match sent {
        Sent::Pause => return "ctrl+z".to_string(),
        Sent::Background(color) => return format!("background {color}"),
        Sent::Key(key) => key,
    };
    let name = match key {
        Key::Text(text) => return format!("text {text}"),
        Key::Paste(text) => return format!("paste {text}"),
        Key::Enter => "enter",
        Key::NewLine => "newline",
        Key::Tab => "tab",
        Key::BackTab => "shift+tab",
        Key::Esc => "esc",
        Key::Up => "up",
        Key::Down => "down",
        Key::Left => "left",
        Key::Right => "right",
        Key::Home => "home",
        Key::End => "end",
        Key::PageUp => "page-up",
        Key::PageDown => "page-down",
        Key::AltUp => "alt+up",
        Key::AltDown => "alt+down",
        Key::WordLeft => "word-left",
        Key::WordRight => "word-right",
        Key::Backspace => "backspace",
        Key::Delete => "delete",
        Key::DeleteWord => "delete-word",
        Key::DeleteLine => "delete-line",
        Key::Editor => "ctrl+g",
    };
    name.to_string()
}

fn taken<'a>(pieces: impl Iterator<Item = &'a [u8]>) -> Vec<String> {
    let mut keys = Keys::default();
    let mut found: Vec<Sent> = pieces.flat_map(|piece| keys.take(piece)).collect();
    found.extend(keys.nothing_follows());
    found.iter().map(name_of).collect()
}

fn texts(value: &Value) -> Vec<String> {
    let texts = value.as_list().expect("a list").iter();
    texts
        .map(|it| it.as_str().expect("a text").to_string())
        .collect()
}

#[test]
fn keys_are_what_was_sent_at_once_or_byte_by_byte() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../tests/ask/keys.json");
    let cases = std::fs::read_to_string(path).expect("the corpus");
    let cases = load_json(&cases).expect("JSON");
    let cases = cases.as_list().expect("a list");
    assert!(cases.len() > 20);
    for case in cases {
        let case = case.as_dict().expect("a case");
        let get = |key: &str| case.get(&Value::from(key)).expect("a key of a case");
        let what = get("what").as_str().expect("a text");
        let (sent, keys) = (texts(get("sent")), texts(get("keys")));
        assert_eq!(taken(sent.iter().map(|it| it.as_bytes())), keys, "{what}");
        if what != "a paste without its marks" {
            assert_eq!(taken(sent.concat().as_bytes().chunks(1)), keys, "{what}");
        }
    }
}

#[test]
fn what_is_no_text_does_no_harm() {
    let sent: &[u8] = b"a\xff\xfeb";
    let expected = ["text a", "text \u{fffd}", "text \u{fffd}", "text b"];
    assert_eq!(taken([sent].into_iter()), expected);
}
