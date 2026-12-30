//! Which model the runs of a document have, and what there is to choose from.

use electricity_value::Value;

use super::*;
use crate::models::{AGENT_TIME_LIMIT, Adapters, ModelList, used_in};
use crate::run_model::{self, RunModel};

/// What the next run of a document has, once a model was chosen for it.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct ChosenModel {
    pub model: RunModel,
    /// Why electricity can't run it, as in `BeforeRun`: with another model goes another adapter.
    pub unsupported: Vec<OnlyInCof>,
}

impl Runs {
    /// What a run of *document* in *started_in* is started with, and what the page says of it. *ran*
    /// is what a try has instead of what was chosen for the document.
    pub(super) fn model_for(
        &self,
        document: &Path,
        needed: &Needed,
        started_in: &Path,
        ran: Option<&NamedModel>,
    ) -> Result<ForRun, String> {
        let default = self.shared.state().settings.settings().model;
        let places = &self.computer.places;
        let chosen = before_run::chosen_model(places, document);
        let of = |chosen| {
            run_model::for_run(
                (needed.document.as_ref().unwrap_or(&Value::None), document),
                started_in,
                &self.computer,
                chosen,
                default.as_ref(),
            )
        };
        let mut run = of(chosen.as_ref())?;
        // Not every engine takes a model for a run: it is told only of one that it wouldn't have.
        if let Some(ran) = ran.filter(|ran| !run.shown.is(ran)) {
            run = of(Some(ran))?;
        }
        run.shown.own_steps = needed.own_steps;
        if needed.asks_the_model && run.goes_to.is_some() {
            let stayed = self.stayed_here(document, started_in);
            run.shown.leaves = run.goes_to.clone().filter(|_| stayed);
        }
        Ok(run)
    }

    /// Whether the prompts of *document* were never sent anywhere else, as far as anybody knows.
    pub(super) fn stayed_here(&self, document: &Path, started_in: &Path) -> bool {
        let was_here = before_run::was_always_here(&self.computer.places, document);
        let was_here = was_here.or_else(|| self.latest_was_here(document, started_in));
        was_here == Some(true)
    }

    /// Of a document that ran before the Studio remembered it: whether every model of its latest run
    /// was on this computer.
    fn latest_was_here(&self, document: &Path, started_in: &Path) -> Option<bool> {
        let mut runs = RunFolder::all(&self.computer.places).into_iter().rev();
        let run = runs.find(|run| run.note.document == document)?;
        let state = std::fs::read(run.files().state).ok()?;
        let state = serde_json::from_slice(&state).ok()?;
        let adapters = Adapters::of(started_in, &self.computer).ok()?;
        let mut models = Vec::new();
        used_in(&state, &mut models);
        let mut all = models.iter();
        (!models.is_empty()).then(|| all.all(|(provider, model)| adapters.is_here(provider, model)))
    }

    /// The model that a run of *document* would have now.
    pub fn run_model(&self, document: &Path, folder: Option<&Path>) -> Result<RunModel, String> {
        let document = read_whole(document)?.0;
        let started_in = starts_in(&document, folder);
        let needed = Needed::of(&document, &started_in, &self.computer)?;
        Ok(self.model_for(&document, &needed, &started_in, None)?.shown)
    }

    /// From now on the runs of *document* have *model*, and without one what the settings say.
    /// Answers with what a run would have.
    pub fn choose_model(
        &self,
        document: &Path,
        folder: Option<&Path>,
        model: Option<NamedModel>,
    ) -> Result<ChosenModel, String> {
        let (document, text) = read_whole(document)?;
        let model = model.map(|it| NamedModel {
            provider: it.provider.trim().to_string(),
            model: it.model.trim().to_string(),
        });
        if model
            .as_ref()
            .is_some_and(|it| it.provider.is_empty() || it.model.is_empty())
        {
            return Err("A model needs a name and an adapter".to_string());
        }
        before_run::choose_model(&self.computer.places, &document, model)?;
        let started_in = starts_in(&document, folder);
        let needed = Needed::of(&document, &started_in, &self.computer)?;
        let run = self.model_for(&document, &needed, &started_in, None)?;
        let inspection = inspected(&document, &text, &run);
        Ok(ChosenModel {
            unsupported: OnlyInCof::of_run(&inspection, &needed, &run),
            model: run.shown,
        })
    }

    /// The models to choose from for a try in *run*. It takes a moment: Ollama is asked.
    pub fn models_of_run(&self, run: &str) -> Result<ModelList, String> {
        let (earlier, started_in) = self.earlier(run)?;
        self.models_in(&started_in, Some(&earlier.state), None)
    }

    /// The same for the runs of *document*, or, without one, for the Studio's own default.
    pub fn models(
        &self,
        document: Option<&Path>,
        folder: Option<&Path>,
    ) -> Result<ModelList, String> {
        let Some(document) = document else {
            let otherwise = run_model::in_general(&self.computer)?;
            let started_in = folder.unwrap_or(&self.computer.places.studio_state);
            return self.models_in(started_in, None, Some(otherwise));
        };
        let document = read_whole(document)?.0;
        let started_in = starts_in(&document, folder);
        let needed = Needed::of(&document, &started_in, &self.computer)?;
        let default = self.shared.state().settings.settings().model;
        let otherwise = run_model::for_run(
            (needed.document.as_ref().unwrap_or(&Value::None), &document),
            &started_in,
            &self.computer,
            None,
            default.as_ref(),
        )?;
        self.models_in(&started_in, None, Some(otherwise.shown))
    }

    fn models_in(
        &self,
        started_in: &Path,
        state: Option<&serde_json::Value>,
        otherwise: Option<RunModel>,
    ) -> Result<ModelList, String> {
        let adapters = Adapters::of(started_in, &self.computer)?;
        Ok(ModelList {
            groups: adapters.choices(state),
            adapters: adapters.to_type_for(&self.computer, started_in),
            otherwise,
        })
    }

    /// What the coding agents on this computer have. They are asked once, which takes some seconds,
    /// or *again*.
    pub fn agent_models(&self, again: bool) -> Result<Vec<ModelGroup>, String> {
        let held = self.agent_models.lock();
        let mut known = held.unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = known.as_ref().filter(|_| !again) {
            return Ok(known.clone());
        }
        let nowhere = &self.computer.places.studio_state;
        let found =
            Adapters::of(nowhere, &self.computer)?.of_agents(&self.computer, AGENT_TIME_LIMIT);
        *known = Some(found.clone());
        Ok(found)
    }
}
