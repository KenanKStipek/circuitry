//! The model that a run of the Studio has, and where that comes from. A run is told of it in two
//! ways, and only here is it said which: what was chosen for the document is on the command line,
//! before everything else, and the Studio's own default is in the environment, where nothing nearer
//! to the document names one. What counts then is asked of the code that a run asks, too.

use std::path::Path;

use electricity_bytecode::PERMANENTLY_REFUSED_ADAPTERS;
use electricity_compiler::library::is_cached;
use electricity_config::{
    ConfigForRun, ConfigLayer, effective_settings_with_profile, persistence_enabled,
    recorder_kinds, resolve_config_for_run,
};
use electricity_platform::run_place::RunPlace;
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};
use serde::Serialize;
use specta::Type;

use crate::library_consent::run_place;
use crate::models::{Adapters, NamedModel, without_thinking};
use crate::run_reader::Computer;

/// What names a run's model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum ModelFrom {
    /// Somebody chose it in the Studio for this document.
    Choice,
    Document,
    /// The settings in the folder that is open.
    Folder,
    /// `CIRCUITRY_MODEL`
    Environment,
    /// The Studio's own default.
    Studio,
    /// The person's settings for all of Circuitry.
    Settings,
    /// `complexity.routing`: each prompt has the one for its size.
    Bands,
    /// Nobody chose one, so it is the usual one of the adapter.
    Usual,
}

/// The model of a run, for the steps that don't name one.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct RunModel {
    /// The adapter as the settings name it, `claude_code`.
    pub provider: Option<String>,
    /// All of the model's name, with the level of thinking in it. None where the adapter chooses.
    pub model: Option<String>,
    /// The same without that level.
    pub name: Option<String>,
    /// `Claude Code`
    pub through: String,
    /// How much it thinks, `high`, if somebody said it.
    pub thinking: Option<String>,
    /// Its adapter takes such a level.
    pub takes_thinking: bool,
    pub from: ModelFrom,
    /// It runs on this computer.
    pub is_here: bool,
    /// Where the prompts go, if all runs of the document were on this computer so far:
    /// `Its prompts go to Anthropic, through pi`.
    pub leaves: Option<String>,
    /// So many steps name a model of their own, which they keep.
    pub own_steps: u32,
}

impl RunModel {
    /// Whether it is *model* for each step that names none.
    pub fn is(&self, model: &NamedModel) -> bool {
        self.from != ModelFrom::Bands
            && self.provider.as_deref() == Some(&*model.provider)
            && self.model.as_deref().unwrap_or_default() == model.model
    }
}

/// What a run is started with, and what it has then.
#[derive(Debug, Clone, PartialEq)]
pub struct ForRun {
    /// For `--adapter` and `--model`.
    pub chosen: Option<NamedModel>,
    /// For the engine's environment.
    pub variables: Vec<(&'static str, String)>,
    pub shown: RunModel,
    /// Its prompts go somewhere else, said as in [`RunModel::leaves`].
    pub goes_to: Option<String>,
    /// All of its `runtime:`, from the settings and from the document.
    pub runtime: Option<Value>,
    /// It has a `runtime.persistence` that is on, which electricity refuses.
    pub persists: bool,
    /// It has a `runtime.record_to` with something in it, which electricity refuses.
    pub records: bool,
    /// It has recorders in the old list, which electricity refuses, too.
    pub has_plugins: bool,
    /// Its adapter, by its own name, if electricity never has that one.
    pub refused_adapter: Option<String>,
}

/// What a run of *document*, which is at *path*, is started with in *started_in*. *chosen* is what
/// somebody chose for it, or what a try has, where an empty name leaves the model to the adapter.
/// *default* is the Studio's own model.
pub fn for_run(
    (document, path): (&Value, &Path),
    started_in: &Path,
    computer: &Computer,
    chosen: Option<&NamedModel>,
    default: Option<&NamedModel>,
) -> Result<ForRun, String> {
    let mut place = run_place(computer, started_in);
    let resolve = |place: &RunPlace| {
        // The run finds a relative `CIRCUITRY_CONFIG` from its own folder.
        let _place = place.clone().enter();
        let (home, variables) = (place.home.as_deref(), &place.variables);
        let config = resolve_config_for_run(None, started_in, home, variables);
        config.map_err(|error| error.0)
    };
    let mut config = resolve(&place)?;
    let default = default.filter(|_| chosen.is_none() && !is_named(document, &config));
    let variables: Vec<(&str, String)> = default
        .map(|NamedModel { provider, model }| {
            vec![
                ("CIRCUITRY_ADAPTER", provider.clone()),
                ("CIRCUITRY_MODEL", model.clone()),
            ]
        })
        .unwrap_or_default();
    if !variables.is_empty() {
        let own = variables.iter().cloned();
        let own = own.map(|(name, value)| (name.to_string(), value));
        place.variables.extend(own);
        config = resolve(&place)?;
    }
    let _place = place.enter();
    let ConfigForRun {
        config, model_from, ..
    } = config;
    let settings = effective_settings_with_profile(
        &config,
        document,
        None,
        None,
        electricity_config::RunOptions {
            adapter: chosen.map(|it| &*it.provider),
            model: chosen.map(|it| &*it.model).filter(|it| !it.is_empty()),
            limits: None,
        },
        !is_cached(path, config.runtime.as_ref()),
    );
    let settings = settings.map_err(|error| error.0)?;
    let adapters = Adapters::new(&config, settings.runtime.as_ref());
    let provider = settings.adapter.unwrap_or_default();
    let from = match settings.sources["model"].as_str() {
        "cli" => ModelFrom::Choice,
        "orchestration" => ModelFrom::Document,
        "router" => ModelFrom::Bands,
        "default" => ModelFrom::Usual,
        _ if settings.unchosen_model.is_some() => {
            match adapters.setting(&provider, "default_model") {
                Some(_) => ModelFrom::Settings,
                None => ModelFrom::Usual,
            }
        }
        _ => match model_from {
            ConfigLayer::BuiltIn => ModelFrom::Usual,
            ConfigLayer::File => ModelFrom::Settings,
            ConfigLayer::Project => ModelFrom::Folder,
            ConfigLayer::Environment if variables.is_empty() => ModelFrom::Environment,
            ConfigLayer::Environment => ModelFrom::Studio,
        },
    };
    let model = settings.model.filter(|model| !model.is_empty());
    let takes_thinking = adapters.target(&provider) == "pi";
    let (name, thinking) = match model.as_deref() {
        Some(model) if takes_thinking => without_thinking(model),
        model => (model.unwrap_or_default(), None),
    };
    let thinking = thinking.or_else(|| {
        let setting = adapters.setting(&provider, "thinking");
        setting.filter(|_| takes_thinking)
    });
    let is_here = adapters.is_here(&provider, name);
    let own_name = |name: &str| py_strip(name).to_lowercase();
    let target = own_name(adapters.target(&own_name(&provider)));
    let is_refused = PERMANENTLY_REFUSED_ADAPTERS.contains(&&*target);
    Ok(ForRun {
        persists: persistence_enabled(settings.runtime.as_ref()),
        records: recorder_kinds(settings.runtime.as_ref()).is_some(),
        has_plugins: !settings.plugins.is_empty(),
        refused_adapter: is_refused.then_some(target),
        runtime: settings.runtime,
        chosen: chosen.cloned(),
        variables,
        goes_to: (!is_here).then(|| adapters.goes_to(&provider, name)),
        shown: RunModel {
            through: adapters.word(&provider),
            name: model.is_some().then(|| name.to_string()),
            thinking: thinking.map(str::to_string),
            provider: Some(provider).filter(|provider| !provider.is_empty()),
            model,
            takes_thinking,
            from,
            is_here,
            leaves: None,
            own_steps: 0,
        },
    })
}

/// Whether anything that is nearer to *document* than the Studio's own default names a model or an
/// adapter. One of the two is enough: they belong together.
fn is_named(document: &Value, config: &ConfigForRun) -> bool {
    let is_nearer = |layer| matches!(layer, ConfigLayer::Project | ConfigLayer::Environment);
    let has = |name: &str| {
        let document = document.as_dict();
        let value = document.and_then(|document| document.get(&Value::from(name)));
        value.is_some_and(|value| !value.is_none())
    };
    is_nearer(config.model_from) || is_nearer(config.adapter_from) || has("model") || has("adapter")
}

/// What all of Circuitry's runs have, the Studio's aside: what one gets without a choice.
pub fn in_general(computer: &Computer) -> Result<RunModel, String> {
    let nothing = Value::Dict(Dict::new());
    // It has no settings of its own, and stands for no folder at all.
    let nowhere = &computer.places.studio_state;
    let run = for_run(
        (&nothing, &nowhere.join("none.yml")),
        nowhere,
        computer,
        None,
        None,
    );
    run.map(|run| run.shown)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::places::Places;
    use crate::shell::Environment;

    fn named(name: &str) -> NamedModel {
        let (provider, model) = name.split_once(' ').unwrap();
        NamedModel {
            provider: provider.to_string(),
            model: model.to_string(),
        }
    }

    /// A home folder with general settings, and a folder with some of its own that are trusted.
    fn told(
        document: &str,
        general: serde_json::Value,
        folder: Option<serde_json::Value>,
        variables: &[(&str, &str)],
        chosen: Option<&str>,
        default: Option<&str>,
    ) -> ForRun {
        let home = tempfile::tempdir().unwrap();
        let settings = electricity_config::global_config_path(home.path());
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        std::fs::write(settings, general.to_string()).unwrap();
        let project = home.path().join("project");
        std::fs::create_dir(&project).unwrap();
        if let Some(own) = folder {
            std::fs::write(project.join("circuitry.config.json"), own.to_string()).unwrap();
        }
        let trust = [("CIRCUITRY_TRUST_PROJECT_CONFIG", "1")];
        let variables = variables.iter().chain(&trust);
        let variables = variables.map(|(name, value)| (name.into(), value.into()));
        let computer = Computer {
            places: Places::new(home.path(), |_| None),
            environment: Environment(variables.collect()),
        };
        let document = electricity_yaml::load_yaml_last_key_wins(document).unwrap();
        let (chosen, default) = (chosen.map(named), default.map(named));
        for_run(
            (&document, &project.join("a.yml")),
            &project,
            &computer,
            chosen.as_ref(),
            default.as_ref(),
        )
        .unwrap()
    }

    #[test]
    fn the_studios_default_counts_only_where_nothing_nearer_names_a_model_or_an_adapter() {
        let general = json!({"default_adapter": "ollama", "default_model": "general"});
        let studio = Some("pi anthropic/studio:low");
        let nothing = "effects: []";
        let is = |run: &ForRun, model: &str, from: ModelFrom| {
            assert_eq!(run.shown.model.as_deref(), Some(model), "{run:?}");
            assert_eq!(run.shown.from, from, "{run:?}");
            assert_eq!(!run.variables.is_empty(), from == ModelFrom::Studio);
        };
        let run = told(nothing, general.clone(), None, &[], None, None);
        is(&run, "general", ModelFrom::Settings);
        let run = told(nothing, general.clone(), None, &[], None, studio);
        is(&run, "anthropic/studio:low", ModelFrom::Studio);
        assert_eq!(run.shown.provider.as_deref(), Some("pi"));
        assert_eq!(run.shown.name.as_deref(), Some("anthropic/studio"));
        assert_eq!(run.shown.thinking.as_deref(), Some("low"));
        assert_eq!(
            run.goes_to.as_deref(),
            Some("Its prompts go to Anthropic, through pi")
        );

        let own = json!({"default_model": "folders"});
        let run = told(nothing, general.clone(), Some(own), &[], None, studio);
        is(&run, "folders", ModelFrom::Folder);
        assert_eq!(run.shown.provider.as_deref(), Some("ollama"));
        // Only the adapter: with the Studio's model that would be a pair that nobody has.
        let own = json!({"default_adapter": "lmstudio"});
        let run = told(nothing, general.clone(), Some(own), &[], None, studio);
        is(&run, "general", ModelFrom::Settings);
        assert_eq!(run.shown.provider.as_deref(), Some("lmstudio"));

        let variable = [("CIRCUITRY_MODEL", "mine")];
        let run = told(nothing, general.clone(), None, &variable, None, studio);
        is(&run, "mine", ModelFrom::Environment);
        let variable = [("CIRCUITRY_ADAPTER", "lmstudio")];
        let run = told(nothing, general.clone(), None, &variable, None, studio);
        assert!(run.variables.is_empty(), "{run:?}");

        let document = "{model: documents, effects: []}";
        let run = told(document, general.clone(), None, &[], None, studio);
        is(&run, "documents", ModelFrom::Document);
        let document = "{adapter: lmstudio, effects: []}";
        let run = told(document, general.clone(), None, &[], None, studio);
        is(&run, "general", ModelFrom::Settings);
    }

    #[test]
    fn what_was_chosen_for_the_document_counts_before_everything() {
        let own = json!({"default_adapter": "lmstudio", "default_model": "folders"});
        let general = json!({"runtime": {"adapters": {"pi": {"thinking": "high"}}}});
        let document = "{adapter: ollama, model: documents, effects: []}";
        let variables = [("CIRCUITRY_MODEL", "mine")];
        let of = |chosen: &str| {
            let (general, own) = (general.clone(), Some(own.clone()));
            told(
                document,
                general,
                own,
                &variables,
                Some(chosen),
                Some("ollama studio"),
            )
        };
        let run = of("pi openai/gpt-6");
        assert_eq!(run.shown.from, ModelFrom::Choice);
        assert_eq!(run.shown.model.as_deref(), Some("openai/gpt-6"));
        assert_eq!(run.chosen, Some(named("pi openai/gpt-6")));
        assert_eq!(run.shown.thinking.as_deref(), Some("high"));
        // The level behind the name is the one that both engines take.
        assert_eq!(
            of("pi openai/gpt-6:off").shown.thinking.as_deref(),
            Some("off")
        );
        // Not the Studio's own default, which is of another adapter.
        let general = json!({"default_adapter": "ollama"});
        let studio = Some("ollama studio");
        let run = told(
            "effects: []",
            general,
            None,
            &[],
            Some("claude_code "),
            studio,
        );
        assert_eq!((run.shown.model, run.shown.from), (None, ModelFrom::Usual));
        assert_eq!(run.shown.provider.as_deref(), Some("claude_code"));
        let run = of("ollama qwen4:8b");
        assert!(run.shown.is_here && run.goes_to.is_none() && !run.shown.takes_thinking);
    }

    #[test]
    fn a_model_that_nobody_chose_is_the_usual_one_of_its_adapter() {
        let of = |general, document| told(document, general, None, &[], None, None).shown;
        let run = of(json!({}), "effects: []");
        assert_eq!((run.from, run.is_here), (ModelFrom::Usual, true));
        let run = of(json!({"default_adapter": "claude_code"}), "effects: []");
        assert_eq!((run.model, run.from), (None, ModelFrom::Usual));
        assert_eq!(run.through, "Claude Code");
        let runtime = json!({"adapters": {"pi": {"default_model": "a/b"}}});
        let general = json!({"default_adapter": "pi", "runtime": runtime});
        let run = of(general, "effects: []");
        assert_eq!(
            (run.model.as_deref(), run.from),
            (Some("a/b"), ModelFrom::Settings)
        );
        let bands = "runtime: {complexity: {scoring: {enabled: true}, routing: {enabled: true, bands: \
                     [{max: 0.5, model: small}, {model: large}]}}}\neffects: []";
        assert_eq!(of(json!({}), bands).from, ModelFrom::Bands);
    }
}
