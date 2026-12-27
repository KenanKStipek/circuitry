//! `inspect` (issue #1024) over the bundled documents and a set of broken
//! ones: `inspect/snapshots/`, one line for each thing it found. Rewrite them
//! with `WRITE_INSPECT_SNAPSHOTS=1 cargo test -p electricity-compiler --test
//! inspect` after a deliberate change, then review the diff.

use electricity_compiler::inspect::{Code, Format, Severity, Step, UnsupportedKind};
use electricity_compiler::{CheckOptions, InspectOptions, Inspection, check_report, inspect};
use electricity_yaml::Span;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

const CRATE: &str = env!("CARGO_MANIFEST_DIR");

fn yaml_files(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            yaml_files(&path, found);
        } else if path.extension().is_some_and(|ext| ext == "yml") {
            found.push(path);
        }
    }
}

/// Every bundled document and every broken one, with a name for each.
fn documents() -> Vec<(String, PathBuf)> {
    let mut found = Vec::new();
    for (prefix, folder) in [
        ("bundled", "../../../src/circuitry/curation"),
        ("broken", "tests/inspect/documents"),
    ] {
        let folder = Path::new(CRATE).join(folder);
        let mut files = Vec::new();
        yaml_files(&folder, &mut files);
        assert!(files.len() > 10, "{folder:?} has the documents");
        for path in files {
            let name = path.strip_prefix(&folder).unwrap().with_extension("");
            let name: Vec<_> = name.iter().map(|part| part.to_str().unwrap()).collect();
            found.push((format!("{prefix}-{}", name.join("-")), path));
        }
    }
    found.sort();
    found
}

/// As a reader of the file counts: from 1.
fn show(span: &Span) -> String {
    let (start, end) = (span.start, span.end);
    let start = format!("{}:{}", start.line + 1, start.column + 1);
    format!("{start}-{}:{}", end.line + 1, end.column + 1)
}

fn show_step(step: &Step, indent: usize, out: &mut String) {
    let pad = "  ".repeat(indent);
    let name = step.name.as_ref();
    let name = name.map_or("-".to_string(), |n| format!("{} {}", n.text, show(&n.span)));
    let alias = if step.alias { " alias" } else { "" };
    let path = &step.document_path;
    writeln!(
        out,
        "{pad}{} {name} [{path}] {}{alias}",
        step.kind,
        show(&step.span)
    )
    .unwrap();
    let pad = format!("{pad}    ");
    if let Some(path) = &step.state_path {
        writeln!(out, "{pad}state {path}").unwrap();
    }
    for field in &step.fields {
        let alias = if field.alias { " alias" } else { "" };
        let (key, value) = (show(&field.key), show(&field.value));
        writeln!(out, "{pad}field {} {key} = {value}{alias}", field.name).unwrap();
    }
    if let Some(condition) = &step.condition {
        let asked = condition
            .text
            .as_ref()
            .map(|t| format!("{:?} {}", t.text, show(&t.span)));
        let asked = asked.unwrap_or_default();
        let (field, mode) = (&condition.field, &condition.mode);
        writeln!(out, "{pad}{field} {mode} {asked}").unwrap();
    }
    for limit in &step.limits {
        writeln!(
            out,
            "{pad}limit {} {} {}",
            limit.name,
            limit.value,
            show(&limit.span)
        )
        .unwrap();
    }
    if let Some(used) = &step.uses {
        let at = show(&used.document.span);
        writeln!(out, "{pad}uses {:?} {:?} {at}", used.by, used.document.text).unwrap();
    }
    show_reads(&step.reads, &pad, out);
    for child in &step.steps {
        writeln!(out, "{pad}{:?}", child.branch).unwrap();
        show_step(child, indent + 3, out);
    }
}

fn show_reads(reads: &[electricity_compiler::inspect::Read], pad: &str, out: &mut String) {
    for read in reads {
        let step = read.step.as_deref().unwrap_or("-");
        let at = show(&read.span);
        writeln!(
            out,
            "{pad}reads {} {at} in {} -> {step}",
            read.path, read.document_path
        )
        .unwrap();
    }
}

fn render(found: &Inspection) -> String {
    let mut out = String::new();
    let outline = &found.outline;
    if let Some(name) = &outline.name {
        writeln!(out, "name {:?} {}", name.text, show(&name.span)).unwrap();
    }
    if let Some(at) = outline.read_to {
        writeln!(out, "read to {}:{}", at.line + 1, at.column + 1).unwrap();
    }
    show_reads(&outline.reads, "", &mut out);
    for step in &outline.steps {
        show_step(step, 0, &mut out);
    }
    for input in &found.inputs {
        let kind = input.type_.as_deref().unwrap_or("-");
        let declared = if input.declared {
            "input"
        } else {
            "undeclared input"
        };
        let required = if input.required { " required" } else { "" };
        let default = if input.has_default {
            format!(" = {}", input.default)
        } else {
            String::new()
        };
        let at = show(&input.span);
        writeln!(
            out,
            "{declared} {} {kind}{required}{default} {at}",
            input.name
        )
        .unwrap();
    }
    for problem in &found.problems {
        let at = problem.span.as_ref().map_or("-".to_string(), show);
        let (code, severity) = (problem.code, problem.severity);
        let (path, message) = (&problem.document_path, &problem.message);
        writeln!(out, "{severity:?} {code:?} [{path}] {at} {message}").unwrap();
        if let Some(fix) = &problem.fix {
            writeln!(out, "  fix {} {:?}", show(&fix.span), fix.text).unwrap();
        }
    }
    for item in &found.unsupported {
        let at = item.span.as_ref().map_or("-".to_string(), show);
        // The release's own number would change the snapshot with every release.
        let message = item.message.replace(env!("CARGO_PKG_VERSION"), "<version>");
        let (kind, name, path) = (item.kind, &item.name, &item.document_path);
        writeln!(out, "unsupported {kind:?} {name:?} [{path}] {at} {message}").unwrap();
    }
    out
}

fn inspect_file(path: &Path) -> (String, Inspection) {
    let text = std::fs::read_to_string(path).unwrap();
    let options = InspectOptions {
        path: Some(path.file_name().unwrap().into()),
        ..InspectOptions::default()
    };
    let found = inspect(&text, &options);
    (text, found)
}

#[test]
fn every_document_has_the_outline_and_the_problems_of_its_snapshot() {
    let folder = Path::new(CRATE).join("tests/inspect/snapshots");
    let rewrite = std::env::var("WRITE_INSPECT_SNAPSHOTS").is_ok();
    let mut wrong = Vec::new();
    for (name, path) in documents() {
        let shown = render(&inspect_file(&path).1);
        let snapshot = folder.join(format!("{name}.txt"));
        if rewrite {
            std::fs::write(&snapshot, &shown).unwrap();
        } else if std::fs::read_to_string(&snapshot).ok().as_deref() != Some(&shown) {
            wrong.push(name);
        }
    }
    assert!(wrong.is_empty(), "these changed: {wrong:?}");
}

fn all_steps<'a>(steps: &'a [Step], found: &mut Vec<&'a Step>) {
    for step in steps {
        found.push(step);
        all_steps(&step.steps, found);
    }
}

#[test]
fn every_place_holds_what_it_says() {
    let mut reads_seen = 0;
    for (name, path) in documents() {
        let (text, found) = inspect_file(&path);
        let at = |span: &Span| &text[span.start.offset..span.end.offset];
        let mut steps = Vec::new();
        all_steps(&found.outline.steps, &mut steps);
        for step in steps {
            // A step used from elsewhere has the place where it is used.
            let own = step.fields.iter().filter(|field| !field.alias);
            for field in own.filter(|_| !step.alias) {
                assert_eq!(at(&field.key), field.name, "{name}");
                let inside = step.span.start <= field.key.start && field.value.end <= step.span.end;
                assert!(inside, "{name}: {} is outside its step", field.name);
            }
            if let Some(step_name) = step.name.as_ref().filter(|_| !step.alias) {
                assert_eq!(
                    at(&step_name.span).trim_matches(['"', '\'']),
                    step_name.text
                );
            }
            for read in &step.reads {
                let written = at(&read.span);
                if written.starts_with('*') {
                    continue;
                }
                let written = written.strip_prefix("state.").unwrap_or(written);
                let path = read.path.strip_prefix("prime.").unwrap_or(&read.path);
                assert!(
                    written == read.path || written == path,
                    "{name}: {} is written {written:?}",
                    read.path
                );
                reads_seen += 1;
            }
        }
    }
    assert!(reads_seen > 100, "{reads_seen}");
}

#[test]
fn the_problems_are_what_a_check_of_the_file_says() {
    for (name, path) in documents() {
        let text = std::fs::read_to_string(&path).unwrap();
        let options = InspectOptions {
            path: Some(path.clone()),
            read_files: true,
            ..InspectOptions::default()
        };
        let found = inspect(&text, &options);
        let report = check_report(&path, &CheckOptions::default());
        let said = |severity: Severity| -> Vec<String> {
            let problems = found.problems.iter().filter(|p| p.severity == severity);
            problems.map(|p| p.message.clone()).collect()
        };
        let errors = said(Severity::Error);
        assert_eq!(errors, report.errors, "{name}");
        assert_eq!(said(Severity::Warning), report.warnings, "{name}");
    }
}

const PLACES: &str = "# A comment\r\n\
name: \"Größe\"\t# after\r\n\
interface:\r\n\
\x20 inputs:\r\n\
\x20   topic: {type: string, required: true, default: ü}\r\n\
shared: &retry {retries: {max: 2}, on_error: skip}\r\n\
effects:\r\n\
\r\n\
\x20 # The first step\r\n\
\x20 - type: prompt\r\n\
\x20   name: 'größe'\r\n\
\x20   <<: *retry\r\n\
\x20   template: |\r\n\
\x20     Über {{input.topic}},\r\n\
\r\n\
\x20       und {{{ input.extra }}}\t{{#input.list}}{{name}}{{/input.list}}\r\n\
\x20 - {type: loop, name: poll, max_iterations: 5, while: {mode: cel, expr: \"state.prime.look.value\\\r\n\
\x20     == 'ä' || size(state.iter) > 0\"}, body: [\r\n\
\x20     {type: yield, name: look, template: \"é\\u00e9 {{prime.größe.value}} {{look.value}}\"}]}\r\n\
\x20 - &again {type: yield, name: last, template: \"{{prime.poll.last.look.value}}\"}\r\n\
finally:\r\n\
\x20 - *again\r\n";

#[test]
fn comments_anchors_block_texts_and_windows_line_endings_keep_their_places() {
    let found = inspect(PLACES, &InspectOptions::default());
    let at = |span: &Span| &PLACES[span.start.offset..span.end.offset];
    let steps = &found.outline.steps;

    let first = &steps[0];
    assert_eq!((first.span.start.line, first.span.start.column), (9, 4));
    assert_eq!(first.state_path.as_deref(), Some("prime.größe"));
    let reads: Vec<(&str, &str)> = first
        .reads
        .iter()
        .map(|read| (read.path.as_str(), at(&read.span)))
        .collect();
    // `name` is the section's own item's: no path of the state.
    let expected = ["input.topic", "input.extra", "input.list"];
    assert_eq!(reads, expected.map(|path| (path, path)));
    assert_eq!(first.reads[0].span.start.line, 13);
    assert_eq!(first.reads[0].span.start.column, 13);
    assert_eq!(first.reads[1].span.start.line, 15);
    let merged = first
        .fields
        .iter()
        .find(|field| field.name == "on_error")
        .unwrap();
    assert!(merged.alias);
    assert_eq!(at(&merged.value), "<<: *retry");

    let poll = &steps[1];
    assert_eq!(poll.limits[0].value, 5);
    assert_eq!(at(&poll.limits[0].span), "5");
    let look = &poll.steps[0];
    assert_eq!(look.document_path, "effects[1].body[0]");
    assert_eq!(look.state_path.as_deref(), Some("prime.poll.iter_<N>.look"));
    // The `while` of a loop reads the pass that just ended.
    assert_eq!(poll.reads[0].path, "prime.look.value");
    assert_eq!(at(&poll.reads[0].span), "state.prime.look.value");
    assert_eq!(poll.reads[0].step.as_deref(), Some("effects[1].body[0]"));
    assert_eq!(poll.reads[1].path, "iter");
    assert_eq!(poll.reads[1].step.as_deref(), Some("effects[1]"));
    assert_eq!(at(&look.reads[0].span), "prime.größe.value");
    assert_eq!(look.reads[0].step.as_deref(), Some("effects[0]"));
    assert_eq!(look.reads[1].step.as_deref(), Some("effects[1].body[0]"));

    // The third step is used again, and shown where it is used.
    let again = &steps[3];
    assert_eq!(again.document_path, "finally[0]");
    assert!(again.alias && !steps[2].alias);
    assert_eq!(at(&again.span), "*again");
    assert_eq!(at(&again.reads[0].span), "*again");
    assert_eq!(
        steps[2].reads[0].step.as_deref(),
        Some("effects[1].body[0]")
    );

    let inputs: Vec<(&str, bool, &str)> = found
        .inputs
        .iter()
        .map(|input| (input.name.as_str(), input.declared, at(&input.span)))
        .collect();
    assert_eq!(
        inputs,
        [
            ("topic", true, "topic"),
            ("extra", false, "input.extra"),
            ("list", false, "input.list"),
        ]
    );
    assert_eq!(found.inputs[0].default, "ü");
}

#[test]
fn a_name_means_the_nearest_step_that_has_it() {
    let text = "\
effects:
  - {type: yield, name: a, template: x}
  - type: dynamic
    name: box
    effects:
      - {type: yield, name: a, template: x}
      - {type: yield, name: b, template: \"{{a.value}} {{prime.a.value}} {{prime.box.a.value}}\"}
      - type: if
        if: {mode: cel, expr: 'true'}
        then:
          - {type: yield, name: c, template: x}
          - {type: yield, name: d, template: \"{{prime.c.value}} {{> box.a}} {{nobody.value}}\"}
        else:
          - {type: yield, name: e, template: \"{{prime.c.value}} {{c.value}}\"}
  - type: loop
    name: out
    each: {in: prime.box.b.value, as: row}
    body:
      - type: loop
        each: {in: row.cells, as: cell}
        body:
          - {type: yield, name: f, template: \"{{row.x}} {{cell}} {{iter}}\"}
          - {type: tool, name: g, provider: json, params: {operation: parse, text: {from: prime.f.value}}}
interface:
  outputs:
    whole: prime.out.last.g.value
    one: {path: prime.box.c.value}
";
    let found = inspect(text, &InspectOptions::default());
    let mut steps = Vec::new();
    all_steps(&found.outline.steps, &mut steps);
    let reads = |name: &str| -> Vec<(String, Option<String>)> {
        let is_it = |step: &&&Step| step.name.as_ref().is_some_and(|n| n.text == name);
        let step = steps.iter().rfind(is_it).unwrap();
        let reads = step.reads.iter();
        reads
            .map(|read| (read.path.clone(), read.step.clone()))
            .collect()
    };
    let to = |path: &str, step: &str| (path.to_string(), Some(step.to_string()));
    let inner = "effects[1].effects[0]";
    assert_eq!(
        reads("b"),
        [
            to("a.value", inner),
            to("prime.a.value", "effects[0]"),
            to("prime.box.a.value", inner),
        ]
    );
    let c = "effects[1].effects[2].then[0]";
    assert_eq!(
        reads("d"),
        [to("prime.c.value", c), to("prime.box.a", inner)]
    );
    // Another branch's step is not there; by a bare name, the `if` having
    // none, it is one of the box's own.
    assert_eq!(
        reads("e"),
        [("prime.c.value".to_string(), None), to("c.value", c)]
    );
    assert_eq!(
        reads("out"),
        [to("prime.box.b.value", "effects[1].effects[1]")]
    );
    assert_eq!(
        reads("f"),
        [
            to("row.x", "effects[2]"),
            to("cell", "effects[2].body[0]"),
            to("iter", "effects[2].body[0]"),
        ]
    );
    let f = "effects[2].body[0].body[0]";
    assert_eq!(reads("g"), [to("prime.f.value", f)]);
    let outputs: Vec<_> = found
        .outline
        .reads
        .iter()
        .map(|r| r.step.as_deref())
        .collect();
    assert_eq!(outputs, [Some("effects[2].body[0].body[1]"), Some(c)]);
}

#[test]
fn nothing_is_read_from_the_disk_unless_it_is_allowed() {
    let folder = std::env::temp_dir().join(format!("electricity-inspect-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let text = "\
prompts:
  tone: {file: tone.md}
effects:
  - {type: prompt, name: a, template: {file: missing.md}}
  - {type: use, name: b, path: self.yml}
";
    let path = folder.join("self.yml");
    std::fs::write(&path, text).unwrap();
    let mut options = InspectOptions {
        path: Some(path),
        ..InspectOptions::default()
    };
    assert_eq!(inspect(text, &options).problems, []);
    let absolute = text.replace("missing.md", "/missing.md");
    let problems = inspect(&absolute, &options).problems;
    assert!(problems[0].message.contains("must be a relative path"));
    assert_eq!(problems[0].document_path, "effects[0].template");

    options.read_files = true;
    let problems = inspect(text, &options).problems;
    assert!(problems[0].message.contains("'tone.md' does not exist"));
    std::fs::remove_dir_all(&folder).unwrap();
}

/// (`tests/core/test_problems.py` has `cof`'s own.)
#[test]
fn a_library_that_is_wrong_is_a_mistake_in_the_settings() {
    let path = Path::new(CRATE).join("tests/inspect/documents/broken-warnings.yml");
    let runtime = electricity_yaml::load_yaml("library: {sources: [{type: nope}]}").unwrap();
    let options = InspectOptions {
        path: Some(path),
        read_files: true,
        config_runtime: Some(runtime),
        ..InspectOptions::default()
    };
    let text = "effects:\n  - {type: use, name: a, ref: utilities/critique}\n";
    let problems = inspect(text, &options).problems;
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert_eq!(problems[0].code, Code::InvalidConfig);
    assert!(
        problems[0]
            .message
            .starts_with("Unknown library source type")
    );
}

#[test]
fn json_and_toon_texts() {
    let json = r#"{"effects": [{"type": "yield", "name": "a", "template": "{{input.x}}"}]}"#;
    let options = |format| InspectOptions {
        format,
        ..InspectOptions::default()
    };
    let found = inspect(json, &options(Format::Json));
    assert_eq!(found.problems, []);
    assert_eq!(found.outline.steps[0].reads[0].span.start.offset, 59);
    let found = inspect(&json.replace(": [", ":: ["), &options(Format::Json));
    assert_eq!(found.problems[0].span.unwrap().start.column, 11);

    let found = inspect("effects[1]:", &options(Format::Toon));
    assert_eq!(found.unsupported[0].kind, UnsupportedKind::Format);
}

/// YAML has no tab after a colon.
#[test]
fn a_json_text_with_tabs_has_all_its_steps() {
    let text = "{\t\"name\":\t\"a\",\n\t\"effects\":\t[\n\t\t{\"type\":\t\"yield\", \"name\":\t\"b\", \"template\":\t\"x\"}]}";
    let options = InspectOptions {
        format: Format::Json,
        ..InspectOptions::default()
    };
    let found = inspect(text, &options);
    assert_eq!(found.problems, []);
    assert_eq!(found.outline.read_to, None);
    assert_eq!(found.outline.steps[0].fields.len(), 3);
}

/// `json.dumps` writes an emoji as two escapes that YAML refuses.
#[test]
fn a_json_text_with_escaped_emoji_has_all_its_steps() {
    let text = r#"{"name": "\ud83d\ude00", "interface": {"inputs": {"x": {"default": 1e5}}}, "effects": [
  {"type": "yield", "name": "a", "template": "\\ud83d \ud83d\ude00 {{input.x}}"},
  {"type": "tool", "name": "b", "provider": "web_fetch", "params": {"url": "{{prime.a.value}}"}}]}"#;
    let options = InspectOptions {
        format: Format::Json,
        ..InspectOptions::default()
    };
    let found = inspect(text, &options);
    let at = |span: &Span| &text[span.start.offset..span.end.offset];
    assert_eq!(found.problems, []);
    assert_eq!(found.outline.read_to, None);
    let name = found.outline.name.unwrap();
    assert_eq!(
        (name.text.as_str(), at(&name.span)),
        ("😀", r#""\ud83d\ude00""#)
    );
    let [first, second] = &found.outline.steps[..] else {
        panic!("{:?}", found.outline.steps);
    };
    assert_eq!(at(&first.reads[0].span), "input.x");
    assert_eq!(at(&second.reads[0].span), "prime.a.value");
    assert_eq!(second.reads[0].step.as_deref(), Some("effects[0]"));
    assert_eq!(found.inputs[0].default, 1e5);
    let refused = &found.unsupported[0];
    assert_eq!(refused.document_path, "effects[1].provider");
    assert_eq!(at(&refused.span.unwrap()), "\"web_fetch\"");
}

#[test]
fn only_a_text_that_is_no_yaml_has_a_syntax_error() {
    let levels = (0..2000).map(|level| format!("{}a:\n", " ".repeat(level)));
    let deep: String = levels.collect();
    for (text, code) in [
        ("a: [1", Code::YamlSyntax),
        ("a: b: c", Code::YamlSyntax),
        ("a: !nobody x", Code::Other),
        ("a: 1\na: 2", Code::DuplicateKey),
        ("--- {a: 1}\n--- {b: 2}\n", Code::YamlSyntax),
        (&deep, Code::Other),
    ] {
        let problems = inspect(text, &InspectOptions::default()).problems;
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert_eq!(problems[0].code, code, "{}", problems[0].message);
    }
}

#[test]
fn a_limit_is_the_number_a_run_reads() {
    let text = "\
effects:
  - {type: loop, name: a, max_iterations: 1_000, timeout_ms: 0x10, body: []}
  - {type: loop, name: b, max_iterations: '5', timeout_ms: 1.5, body: []}
";
    let found = inspect(text, &InspectOptions::default());
    let limits = |step: usize| -> Vec<i64> {
        let limits = found.outline.steps[step].limits.iter();
        limits.map(|limit| limit.value).collect()
    };
    assert_eq!(limits(0), [1000, 16]);
    assert!(limits(1).is_empty());
}

/// A few lines of aliases that stand for billions of steps.
#[test]
fn a_text_that_grows_without_end_is_given_up_on() {
    let mut text = String::from("a0: &a0 {type: loop, name: x, body: []}\n");
    for level in 1..40 {
        let inner = format!("*a{}, ", level - 1).repeat(10);
        text += &format!("a{level}: &a{level} {{type: loop, name: x, body: [{inner}]}}\n");
    }
    text += "effects: [*a39]\n";
    let mut merges = String::from("m0: &m0 {k: v}\n");
    for level in 1..40 {
        let inner = format!("*m{}, ", level - 1).repeat(10);
        merges += &format!("m{level}: &m{level} {{<<: [{inner}], k{level}: v}}\n");
    }
    merges += "effects: [{type: yield, name: y, <<: *m39}]\n";
    for text in [text, merges] {
        let started = Instant::now();
        assert_eq!(inspect(&text, &InspectOptions::default()).problems.len(), 1);
        assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
    }
}

/// The document an editor asks about with every key: a thousand lines.
fn long_document() -> String {
    let mut text =
        String::from("name: Long\ninterface:\n  inputs:\n    topic: {type: string}\neffects:\n");
    for index in 0..61 {
        text += &format!(
            "  - type: loop
    name: poll_{index}
    max_iterations: 5
    while:
      mode: cel
      expr: \"!has(state.prime.look.value) || state.prime.look.value != 'done {index}'\"
    body:
      - type: tool
        name: fetch
        provider: http
        params: {{url: \"https://example.com/{{{{input.topic}}}}\", method: GET}}
      - type: prompt
        name: look
        template: |
          Read {{{{{{prime.fetch.value}}}}}} about {{{{input.topic}}}}.
          Say done when it is.\n"
        );
    }
    text
}

#[test]
fn a_thousand_lines_are_quick() {
    let text = long_document();
    assert!((980..1020).contains(&text.lines().count()));
    let options = InspectOptions::default();
    let timed = |text: &str| {
        let started = Instant::now();
        std::hint::black_box(inspect(text, &options));
        started.elapsed()
    };
    let first = timed(&text);
    let quickest = (0..5).map(|_| timed(&text)).min().unwrap();
    println!(
        "{} lines: {first:?}, then {quickest:?}",
        text.lines().count()
    );
    // 10 ms are promised for an optimized build. Five times that, and ten
    // times what a debug build takes, leave room for a busy machine; the
    // workflow runs this test in both.
    assert_eq!(inspect(&text, &options).problems, []);
    let limit = if cfg!(debug_assertions) { 300 } else { 50 };
    assert!(quickest.as_millis() < limit, "{quickest:?}");
}

/// The page that describes the JSON shows what `inspect` returns.
#[test]
fn the_documented_example_is_what_it_returns() {
    let page = std::fs::read_to_string(Path::new(CRATE).join("../../docs/inspect.md")).unwrap();
    let block = |language: &str| {
        let (_, rest) = page.split_once(&format!("```{language}\n")).unwrap();
        rest.split_once("```").unwrap().0
    };
    let found = inspect(block("yaml"), &InspectOptions::default());
    let found = serde_json::to_string(&found).unwrap();
    let found = found.replace(env!("CARGO_PKG_VERSION"), "<version>");
    let found: serde_json::Value = serde_json::from_str(&found).unwrap();
    let shown: serde_json::Value = serde_json::from_str(block("json")).unwrap();
    assert_eq!(found, shown);
}
