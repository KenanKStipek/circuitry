//! What a document will ask, as far as it is known before it runs
//! (`ask/questions.py`): a run that takes the defaults of its questions doesn't
//! start if one has none, and an answer for a step that isn't there is an error.

pub use crate::compile::ask::known_when_it_runs;
use crate::document_text::Entry;
use crate::library_sources::Registry;
use crate::use_children::{
    Kind, absorbs, dict_get, follow_use, is_truthy, load_child, parse_inline, start,
    trimmed_str_field, walk_effects,
};
use electricity_ask::{ANY_PASS, Answers, ReadOptions, did_you_mean, parts_after, read_form};
use electricity_bytecode::secrets::secret_ref;
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// How many questions a message names.
const NAMED_QUESTIONS: usize = 10;

/// The provider that a profile gives to the step at a path of the document.
pub type Providers<'a> = dyn Fn(&str) -> Option<String> + 'a;

#[derive(Debug, Clone)]
struct Question {
    /// The path of its step, with [`ANY_PASS`] for the passes of a loop.
    path: Vec<String>,
    /// Its fields that surely have no default.
    without_default: Vec<String>,
    is_single: bool,
    /// Whether an `on_error` takes its failure.
    is_absorbed: bool,
    /// How many parts of `path` a resumed run looks at: if a step there has
    /// finished, it doesn't ask again.
    reused_to: usize,
}

impl Question {
    fn shown(&self) -> String {
        let parts = self.path.iter().map(String::as_str);
        parts
            .filter(|part| *part != ANY_PASS)
            .collect::<Vec<_>>()
            .join(".")
    }

    fn named(&self) -> String {
        match self.is_single {
            true => self.shown(),
            false => format!("{} ({})", self.shown(), self.without_default.join(", ")),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Questions {
    asked: Vec<Question>,
    /// The steps whose own steps are only known when they run.
    unknown: Vec<Vec<String>>,
    /// If a plan that is written during the run may ask.
    plans_may_ask: bool,
    /// If a document is used that is only known when the run gets there.
    pub has_unseen: bool,
    /// The secrets that the headers of its `http` steps name.
    secrets: BTreeSet<String>,
    /// The providers of its tool steps.
    tools: BTreeSet<String>,
}

impl Questions {
    /// One whose steps are only known when it runs.
    fn not_known() -> Self {
        Questions {
            unknown: vec![Vec::new()],
            has_unseen: true,
            ..Questions::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.asked.is_empty() && !self.plans_may_ask
    }

    fn add(&mut self, used: Questions, at: &At) {
        let below = |rest: Vec<String>| [at.path.as_slice(), &rest].concat();
        self.plans_may_ask |= used.plans_may_ask;
        self.has_unseen |= used.has_unseen;
        self.secrets.extend(used.secrets);
        self.tools.extend(used.tools);
        self.unknown.extend(used.unknown.into_iter().map(below));
        self.asked
            .extend(used.asked.into_iter().map(|each| Question {
                path: below(each.path),
                is_absorbed: at.is_absorbed || each.is_absorbed,
                reused_to: at.reused_to.unwrap_or(at.path.len() + each.reused_to),
                ..each
            }));
    }
}

/// Where a list of steps is in its document.
#[derive(Debug, Clone, Default)]
struct At {
    path: Vec<String>,
    /// The path that a profile has for it: without passes, and without `inner`.
    address: Vec<String>,
    is_absorbed: bool,
    /// `reused_to` of all questions in it. None: that of each is its own path.
    reused_to: Option<usize>,
}

impl At {
    fn below(&self, part: &str) -> Self {
        let mut below = self.clone();
        below.path.push(part.to_string());
        below
    }

    /// For steps that a resumed run runs again, unless what they are in has finished.
    fn runs_again(self) -> Self {
        At {
            reused_to: self.reused_to.or(Some(self.path.len())),
            ..self
        }
    }
}

/// What *document* and those that it uses ask. *providers* gives the provider
/// that a profile gives to the step at a path there; *entry*, *came_in* and
/// *runtime* as in [`crate::use_children::iter_use_file_children`].
pub fn questions_of(
    document: &Value,
    root_name: &str,
    entry: Option<Entry<'_>>,
    came_in: Option<&Path>,
    runtime: Option<&Value>,
    providers: &Providers<'_>,
) -> Result<Questions, String> {
    let mut walk = Walk {
        registry: Registry::from_runtime(runtime)?,
        runtime,
        read: HashMap::new(),
    };
    let (folder, came_in) = start(entry, came_in, runtime);
    let place = Place {
        folder: folder.as_deref(),
        came_in: came_in.as_deref(),
        providers: Some(providers),
    };
    let mut found = Questions::default();
    let own = walk.document(document, place);
    found.add(own, &At::default().below(root_name));
    Ok(found)
}

#[derive(Clone, Copy)]
struct Place<'a> {
    folder: Option<&'a Path>,
    came_in: Option<&'a Path>,
    /// Only for the run's own document.
    providers: Option<&'a Providers<'a>>,
}

struct Walk<'a> {
    registry: Registry<'a>,
    runtime: Option<&'a Value>,
    /// What each file asks, by it and the folder it came in, from its own root.
    read: HashMap<(PathBuf, Option<PathBuf>), Questions>,
}

impl Walk<'_> {
    fn document(&mut self, document: &Value, place: Place<'_>) -> Questions {
        let mut found = Questions::default();
        let at = At::default();
        self.effects(steps_of(document), &at, place, &mut found);
        let cleanup = dict_get(document, "finally");
        self.effects(cleanup, &at.runs_again(), place, &mut found);
        found
    }

    fn effects(
        &mut self,
        effects: Option<&Value>,
        at: &At,
        place: Place<'_>,
        found: &mut Questions,
    ) {
        let Some(Value::List(effects)) = effects else {
            return;
        };
        for value in effects {
            let Some(effect) = value.as_dict() else {
                continue;
            };
            let text = |field| trimmed_str_field(effect, field).unwrap_or_default();
            let (kind, name) = (text("type").to_lowercase(), text("name"));
            let mut own = at.clone();
            if !name.is_empty() {
                own = own.below(name);
                own.address.push(name.to_string());
            }
            let on_error = text("on_error").to_lowercase();
            own.is_absorbed |= absorbs(&kind, &on_error)
                || (kind == "tool" && matches!(on_error.as_str(), "skip" | "continue"));
            found.plans_may_ask |= lets_a_plan_ask(effect);
            match kind.as_str() {
                "tool" => {
                    let given = place
                        .providers
                        .and_then(|given| given(&own.address.join(".")));
                    let provider = given.unwrap_or_else(|| text("provider").to_string());
                    let provider = py_strip(&provider).to_lowercase();
                    if provider == "http" {
                        found.secrets.extend(named_in_headers(effect));
                    }
                    found.tools.insert(provider.clone());
                    if is_ask(&provider) {
                        found.asked.push(question(effect, own));
                    }
                }
                "reflector" => {
                    found.unknown.push(own.path.clone());
                    // Its own steps run before each plan.
                    let inner = own.runs_again().below("inner");
                    self.effects(steps_of(value), &inner, place, found);
                }
                "use" => {
                    let used = self.used(effect, place);
                    found.add(used, &own);
                }
                _ => {
                    if kind == "loop" && !name.is_empty() {
                        own = own.below(ANY_PASS);
                    }
                    self.effects(steps_of(value), &own, place, found);
                    for field in ["then", "else", "body"] {
                        self.effects(dict_get(value, field), &own, place, found);
                    }
                    let cleanup = dict_get(value, "finally");
                    self.effects(cleanup, &own.runs_again(), place, found);
                }
            }
        }
    }

    fn used(&mut self, effect: &Dict, place: Place<'_>) -> Questions {
        let text = |field| trimmed_str_field(effect, field).filter(|text| !text.is_empty());
        if let Some(inline) = text("inline") {
            let place = Place {
                providers: None,
                ..place
            };
            let mut found = match parse_inline(inline) {
                Some(child) => self.document(&child, place),
                None => Questions::not_known(),
            };
            if inline.contains("{{") {
                found.unknown.push(Vec::new());
                found.has_unseen = true;
            }
            return found;
        }
        let mut named = ["ref", "path", "orchestration"].into_iter();
        let named = named.find_map(|field| Some((Kind::of(field), text(field)?.to_string())));
        let Some(named) = named.filter(|(_, value)| !value.contains("{{")) else {
            return Questions::not_known();
        };
        let registry = Some(&self.registry);
        let Some(next) = follow_use(&named, place.folder, place.came_in, registry, self.runtime)
        else {
            return Questions::not_known();
        };
        let key = (next.file.path, next.came_in);
        if let Some(known) = self.read.get(&key) {
            return known.clone();
        }
        // A `use` that leads back to it is the run's own error.
        self.read.insert(key.clone(), Questions::not_known());
        let place = Place {
            folder: key.0.parent(),
            came_in: key.1.as_deref(),
            providers: None,
        };
        let found = self.document(&load_child(&next.file.named), place);
        self.read.insert(key, found.clone());
        found
    }
}

/// The names of the secrets in `params.headers` of *effect*.
fn named_in_headers(effect: &Dict) -> Vec<String> {
    let params = effect.get(&Value::from("params"));
    let headers = params.and_then(|params| dict_get(params, "headers")?.as_dict());
    let values = headers.into_iter().flat_map(|headers| headers.values());
    values
        .filter_map(|value| Some(secret_ref(value)?.name))
        .collect()
}

/// The environment variables from which the secrets come that the documents of *questions*
/// need. Where a step isn't known before it runs, it can need each of `runtime.secrets`.
pub fn variables_for_secrets(questions: &Questions, runtime: Option<&Value>) -> BTreeSet<String> {
    let entries = |key: &str| {
        let entries = runtime.and_then(|runtime| dict_get(runtime, key)?.as_dict());
        entries.into_iter().flat_map(|entries| entries.iter())
    };
    let of_tools = entries("plugins")
        .filter(|(tool, _)| {
            tool.as_str()
                .is_some_and(|tool| questions.tools.contains(tool))
        })
        .filter_map(|(_, settings)| dict_get(settings, "env")?.as_dict())
        .flat_map(|env| env.values())
        .filter_map(|value| Some(secret_ref(value)?.name));
    let needed: BTreeSet<String> = of_tools.chain(questions.secrets.iter().cloned()).collect();
    let is_needed = |name: &Value| {
        !questions.unknown.is_empty() || name.as_str().is_some_and(|name| needed.contains(name))
    };
    entries("secrets")
        .filter(|(name, _)| is_needed(name))
        .filter_map(|(_, secret)| Some(dict_get(secret, "env")?.as_str()?.to_string()))
        .collect()
}

/// If *document* asks something, or lets a plan do it, those that it uses left
/// aside.
pub fn asks_itself(document: &Value) -> bool {
    let asks = |step: &&Dict| {
        trimmed_str_field(step, "provider").is_some_and(is_ask) || lets_a_plan_ask(step)
    };
    let mut steps = Vec::new();
    for own in [steps_of(document), dict_get(document, "finally")] {
        own.into_iter()
            .for_each(|own| walk_effects(own, &mut steps));
    }
    steps.iter().any(asks)
}

pub(crate) fn is_ask(provider: &str) -> bool {
    py_strip(provider).to_lowercase() == "ask"
}

fn lets_a_plan_ask(effect: &Dict) -> bool {
    let allowed = effect.get(&Value::from("allow_tools"));
    let mut allowed = allowed.and_then(Value::as_list).unwrap_or(&[]).iter();
    allowed.any(|tool| tool.as_str().is_some_and(is_ask))
}

fn steps_of(document: &Value) -> Option<&Value> {
    let effects = dict_get(document, "effects").filter(|effects| is_truthy(effects));
    effects.or_else(|| dict_get(document, "steps"))
}

fn question(effect: &Dict, at: At) -> Question {
    let get = |key: &str| effect.get(&Value::from(key));
    let empty = Dict::new();
    let params = get("params").and_then(Value::as_dict).unwrap_or(&empty);
    let options = ReadOptions {
        step: at.path.last().map(String::as_str).unwrap_or_default(),
        is_open: &known_when_it_runs,
        more_to_come: get("params_json").is_some_and(|value| !value.is_none()),
        places: None,
    };
    Question {
        without_default: read_form(params, &options).without_default,
        is_single: !params.contains_key(&Value::from("fields")),
        is_absorbed: at.is_absorbed,
        reused_to: at.reused_to.unwrap_or(at.path.len()),
        path: at.path,
    }
}

fn parts(path: &[String]) -> Vec<&str> {
    path.iter().map(String::as_str).collect()
}

/// *names* without those that were there before.
fn each_once(names: impl Iterator<Item = String>) -> Vec<String> {
    let names: indexmap::IndexSet<String> = names.collect();
    names.into_iter().collect()
}

/// Why one of the paths of *answers* can't be that of a question, or None.
pub fn unknown_answer(questions: &Questions, answers: &Answers) -> Option<String> {
    let is_known = |key: &str| {
        let below = |path: &[String]| parts_after(key, &parts(path));
        let mut asked = questions.asked.iter();
        let mut unknown = questions.unknown.iter();
        asked.any(|it| below(&it.path).is_some_and(|left| left.is_empty()))
            || unknown.any(|path| below(path).is_some_and(|left| !left.is_empty()))
    };
    let key = answers.paths().find(|key| !is_known(key))?;
    let names = each_once(questions.asked.iter().map(Question::shown));
    let (mut hint, _) = did_you_mean(key, names.iter().map(String::as_str));
    if hint.is_empty() && !names.is_empty() {
        let named = names.iter().take(NAMED_QUESTIONS);
        let named: Vec<&str> = named.map(String::as_str).collect();
        hint = format!(" There are: {}", named.join(", "));
        hint += &match names.len().saturating_sub(NAMED_QUESTIONS) {
            0 => ".".to_string(),
            more => format!(" and {more} more."),
        };
    }
    Some(format!(
        "--answers: No step asks a question at {key}.{hint}"
    ))
}

/// The questions that have neither an answer nor a default.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct WithoutAnswer {
    /// Why the run can't start.
    pub error: Option<String>,
    /// About those whose failure an `on_error` takes.
    pub warning: Option<String>,
}

/// Those that a resumed run has answered before (*is_finished*, by the paths of
/// steps and of the groups around them) aren't asked again. The document itself
/// always runs.
pub fn without_answer(
    questions: &Questions,
    answers: &Answers,
    is_finished: &dyn Fn(&[&str]) -> bool,
) -> WithoutAnswer {
    let named = |absorbed: bool| {
        let lacking = questions.asked.iter().filter(|it| {
            let path = parts(&it.path);
            !it.without_default.is_empty()
                && it.is_absorbed == absorbed
                && !answers.has(&path)
                && !(2..=it.reused_to).any(|end| is_finished(&path[..end]))
        });
        let names = each_once(lacking.map(Question::named));
        (!names.is_empty()).then(|| {
            format!(
                "Nobody is asked in this run, and these questions have no default: {}.",
                names.join(", ")
            )
        })
    };
    WithoutAnswer {
        error: named(false)
            .map(|said| format!("{said} Give each a 'default', or an answer with --answers.")),
        warning: named(true).map(|said| format!("{said} Their steps fail, and the run goes on.")),
    }
}
