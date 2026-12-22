use oscilloscope_core::{history::*, model::*, plan::*};
use std::path::Path;
fn main() {
    let f = Path::new("design/fixtures/lanes");
    let program = compile(&f.join("change.yml"), None, &indexmap::IndexMap::new()).expect("compiles");
    let plan = PlanTree::from_program(&program);
    let mut records = Vec::new();
    for n in 1..=10 {
        let text = std::fs::read_to_string(f.join(format!("hist/run-h{n}/state.live.json"))).unwrap();
        let state: serde_json::Value = serde_json::from_str(&text).unwrap();
        let mut model = RunModel::new();
        model.observe(&state, &plan, ProcessState::exited(false));
        let r = build_record("change.yml", None, None, Some("cof"), &state, &model, &plan).expect("record");
        println!("h{n} {:?} {:.1}s steps {}", r.outcome, r.wall_s, r.steps.len());
        records.push(r);
    }
    let stats = compute_stats(&records, records[0].document_hash.as_deref());
    println!("{} {:?}", stats.same_hash_ok_count, stats.whole_run);
    for (k, s) in &stats.per_step {
        println!("{k} n={} p50={:?} p10={:?} p90={:?} tok={:?}", s.count, s.busy_p50_s, s.busy_p10_s, s.busy_p90_s, s.tokens_p50);
    }
}
