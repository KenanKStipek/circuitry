//! A file of recorded forms.

use electricity_ask::{PlaceKind, Places};
use electricity_value::Value;

/// The forms, and the pretend disk that they were read with.
pub struct Corpus {
    pub forms: Vec<Value>,
    files: Vec<Value>,
    folders: Vec<Value>,
    home: Option<String>,
}

impl Corpus {
    pub fn of(whole: &Value) -> Corpus {
        let get = |key: &str| {
            whole
                .as_dict()
                .and_then(|whole| whole.get(&Value::from(key)))
        };
        let list = |key: &str| get(key).and_then(Value::as_list).unwrap_or(&[]).to_vec();
        Corpus {
            forms: list("forms"),
            files: list("files"),
            folders: list("folders"),
            home: get("home").and_then(Value::as_str).map(str::to_string),
        }
    }
}

impl Places for Corpus {
    fn kind(&self, path: &str) -> Option<PlaceKind> {
        let path = Value::from(path);
        if self.files.contains(&path) {
            return Some(PlaceKind::File);
        }
        self.folders.contains(&path).then_some(PlaceKind::Folder)
    }

    fn home(&self) -> Option<String> {
        self.home.clone()
    }

    fn inside(&self, folder: &str) -> Vec<(String, PlaceKind)> {
        let of = |all: &[Value], kind| {
            let names = all
                .iter()
                .filter_map(|path| path.as_str()?.strip_prefix(folder));
            let names = names.filter(|name| !name.contains('/'));
            let named: Vec<_> = names.map(|name| (name.to_string(), kind)).collect();
            named
        };
        let mut inside = of(&self.files, PlaceKind::File);
        inside.extend(of(&self.folders, PlaceKind::Folder));
        inside
    }
}
