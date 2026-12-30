//! Why a paused run can't go on, in the words of `cof answer`
//! (`electricity/scripts/generate_paused_runs.py`).

use electricity::paused_run::{WaitingRun, why_not};
use electricity_value::{Dict, Value};
use std::path::Path;

fn entry<'a>(of: &'a Dict, key: &str) -> &'a Value {
    of.get(&Value::from(key)).unwrap()
}

#[test]
fn it_says_why_a_run_cannot_go_on_as_cof_does() {
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/paused_runs.json");
    let cases = electricity_json::loads(&std::fs::read_to_string(golden).unwrap()).unwrap();
    let cases = cases.as_list().unwrap();
    assert!(cases.len() > 5);
    let base = std::env::temp_dir().join("e-paused-");
    let around = electricity_platform::private_files::temp_dir(&base).unwrap();
    let around = around.canonicalize().unwrap();
    for (at, case) in cases.iter().enumerate() {
        let case = case.as_dict().unwrap();
        let work = around.join(at.to_string());
        if let Some(files) = entry(case, "files").as_dict() {
            std::fs::create_dir(&work).unwrap();
            for (name, text) in files.iter() {
                let file = work.join(name.as_str().unwrap());
                std::fs::write(file, text.as_str().unwrap()).unwrap();
            }
        }
        let folder = work.to_string_lossy().into_owned();
        let mut data = entry(case, "run").as_dict().unwrap().clone();
        data.insert(Value::from("cwd"), Value::from(folder.as_str()));
        let run = WaitingRun {
            folder: work,
            data,
            questions: Vec::new(),
            is_paused: true,
        };
        let why = entry(case, "why_not").as_str();
        let why = why.map(|why| {
            let why = why.replace("<work>/", &format!("{folder}{}", std::path::MAIN_SEPARATOR));
            why.replace("<work>", &folder)
        });
        assert_eq!(
            why_not(&run).map(|why| why.to_string()),
            why,
            "{:?}",
            entry(case, "case")
        );
    }
    std::fs::remove_dir_all(around).unwrap();
}
