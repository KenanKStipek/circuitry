//! The page's tests and `pnpm dev` show forms without this crate, from a copy of what it answers.
//! `UPDATE_RECORDED=1 cargo test -p studio-core` writes it again.

use std::path::Path;

use electricity_ask::{ReadOptions, read_form};
use electricity_value::{Dict, Value};
use serde::Serialize;
use studio_core::answer_form::{FieldDraft, Form, LookedAt, first_draft, look_at};

#[derive(Serialize)]
struct Recorded {
    name: String,
    form: Form,
    /// The defaults, and what is said of them.
    draft: Vec<FieldDraft>,
    looked: LookedAt,
    /// The `when` of each field. The page never sees it: only what stands in for the core reads it.
    when: Vec<Option<String>>,
}

fn recorded(name: &str, params: &Dict) -> Recorded {
    let options = ReadOptions {
        step: name,
        is_open: &|_| false,
        more_to_come: false,
        places: None,
    };
    let reading = read_form(params, &options);
    assert_eq!(reading.problems, [], "{name}");
    let form = reading.form.unwrap().data;
    let draft = first_draft(&form);
    let get = |field: &Value, key: &str| field.as_dict()?.get(&Value::from(key)).cloned();
    let fields = get(&form, "fields").unwrap();
    let when = |field: &Value| Some(get(field, "when")?.as_str()?.to_string());
    Recorded {
        name: name.to_string(),
        looked: look_at(&form, &draft, None).0,
        draft,
        when: fields.as_list().unwrap().iter().map(when).collect(),
        form: Form::of(&form),
    }
}

#[test]
fn the_pages_recorded_forms_are_current() {
    let forms = include_str!("forms/forms.yaml");
    let forms = electricity_yaml::load_yaml(forms).unwrap();
    let forms = forms.as_dict().unwrap().iter();
    let forms = forms.map(|(name, params)| {
        let recorded = recorded(name.as_str().unwrap(), params.as_dict().unwrap());
        serde_json::to_string(&recorded).unwrap()
    });
    let now = format!("[\n{}\n]\n", forms.collect::<Vec<_>>().join(",\n"));
    let path = Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = path.join("../../app/src/core/recorded-forms.json");
    if std::env::var_os("UPDATE_RECORDED").is_some() {
        std::fs::write(&path, &now).unwrap();
    }
    let committed = std::fs::read_to_string(path).unwrap_or_default();
    assert_eq!(committed.replace("\r\n", "\n"), now);
}
