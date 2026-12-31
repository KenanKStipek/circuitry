//! Tries: one step of a run once more, with another prompt or another model, and the question right
//! after it. Each is an ordinary run of the engine in a folder of its own with the run's. It is in
//! no list of runs, and goes when the person closes it, or with its run.

use super::*;
use crate::keep_prompt::{self, Prompt};
use crate::models::{Adapters, line_of};
use crate::run_detail::Shown;
use crate::run_folder::Tried;
use crate::run_view::{QuestionAfter, StepStatus};

/// So many can go at the same time.
const AT_ONCE: usize = 4;

/// A step of a run, with what a try of it starts from.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct TryStep {
    pub run: String,
    /// The row.
    pub step: String,
    /// `misty-spruce`
    pub run_name: String,
    pub document: String,
    /// `fix`, `pass 2`, `review`.
    pub names: Vec<String>,
    pub kind: String,
    /// Its place in the document, `effects[1].then[0].body[1]`.
    pub document_step: Option<String>,
    pub prompt: Option<TryPrompt>,
    /// Why there is no prompt to change, for a step that is one.
    pub no_prompt: Option<String>,
    pub inputs: Vec<TryInput>,
    pub as_it_ran: TryReply,
    /// Why it can't be tried at all.
    pub cannot: Option<String>,
}

/// A prompt as it is written, with its tags.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct TryPrompt {
    pub text: String,
    /// The file that it is in, as the document names it.
    pub file: Option<String>,
    /// The number of its first line there.
    pub line: u32,
}

/// A value that the step read, as it is in the run.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct TryInput {
    /// `prime.patch.value`
    pub reference: String,
    pub row: Option<String>,
    pub value: Option<Shown>,
    /// `1.2 kB`
    pub size: String,
}

/// What came of the step, in the run or in a try.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct TryReply {
    pub provider: Option<String>,
    pub model: Option<String>,
    /// `ollama / qwen4, on this Mac`
    pub line: Option<String>,
    /// `7.2s`, once it has ended.
    pub time: Option<String>,
    pub tokens: Option<String>,
    /// `$0` for a model on this computer.
    pub cost: Option<String>,
    /// The reply, or what a tool gave back.
    pub reply: Option<Shown>,
    /// It is still written, and this is what there is of its end.
    pub is_part: bool,
    pub question: Option<QuestionAfter>,
    pub error: Option<String>,
}

/// What is different in a try. What isn't there is as it ran, the model too: what somebody has chosen
/// for the document since is for its runs.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Type)]
pub struct TryWith {
    pub prompt: Option<String>,
    pub model: Option<NamedModel>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum TryStatus {
    /// Nothing has come yet. On one graphics card the models take turns.
    Waits,
    Runs,
    /// Asked to stop.
    Stopping,
    Done,
    Failed,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct TryView {
    pub id: String,
    pub run: String,
    pub step: String,
    /// As it was tried.
    pub prompt: Option<String>,
    pub status: TryStatus,
    /// `waits`, `thinking`, `writing`, `deciding`, while it goes.
    pub doing: Option<String>,
    /// As ISO 8601: when the step began, for a clock while it goes.
    pub started: Option<String>,
    pub came: TryReply,
}

/// A try that goes.
pub(super) struct Trying {
    pub(super) own: Own,
    run: Watched,
    /// What the page has.
    sent: Option<TryView>,
}

impl Trying {
    pub(super) fn new(own: Own, computer: &Arc<Computer>) -> Self {
        Trying {
            run: Watched::new(Source::of_folder(&own.folder), computer),
            own,
            sent: None,
        }
    }

    /// Reads what is new. Whether there is something to tell.
    fn look(&mut self, zone: &dyn ClockZone) -> Option<TryView> {
        let is_there = self.own.process.is_there();
        if is_there {
            self.own.insist();
        } else {
            self.own.is_over = true;
            self.own.folder.note.ended_at = Some(now_rfc3339());
            let _ = self.own.folder.save();
        }
        if self.own.folder.note.is_closed() {
            if self.own.is_over {
                let _ = std::fs::remove_dir_all(&self.own.folder.path);
            }
            return None;
        }
        let Own {
            process, folder, ..
        } = &mut self.own;
        self.run.read(Some((process, &folder.note)));
        // It ended between the two looks: the next one tells it, with its end noted.
        let is_new = self.own.is_over || self.run.status.is_going();
        let view = is_new.then(|| view_of(&mut self.run, zone))??;
        if self.sent.as_ref() == Some(&view) {
            return None;
        }
        self.sent = Some(view.clone());
        Some(view)
    }
}

impl State {
    pub(super) fn look_after_tries(&mut self) -> Vec<News> {
        let zone = &*self.zone;
        let tries = self.tries.iter_mut();
        let news: Vec<News> = tries
            .filter_map(|it| it.look(zone))
            .map(|view| News::Try(Box::new(view)))
            .collect();
        self.tries.retain(|it| !it.own.is_over);
        news
    }
}

/// What a try has to show, by its files.
fn view_of(run: &mut Watched, zone: &dyn ClockZone) -> Option<TryView> {
    let tried = run.source.note.as_ref()?.tried.clone()?;
    let (known, now, status) = (run.known(None), now_rfc3339(), run.status);
    let moment = run.moment(&known, zone, &now);
    let head = moment.head();
    let row = moment.detail(&tried.step).map(|step| step.row);
    let mut came = reply_of(&moment, &tried.step, tried.is_here);
    let step_status = row.as_ref().map(|row| row.status);
    // What goes before it in the same group can run too, and its start is told first.
    let has_begun = step_status.is_some_and(|it| it != StepStatus::Waiting);
    let has_failed = matches!(
        step_status,
        Some(StepStatus::Failed | StepStatus::Handled | StepStatus::Cancelled)
    );
    let is_asked = came.question.as_ref();
    let is_asked = is_asked.is_some_and(|question| question.answer.is_none());
    let doing = row.as_ref().and_then(|row| match row.ended {
        // The step is done, and its question is what still goes.
        Some(_) => is_asked.then(|| "deciding".to_string()),
        None => row.line.clone(),
    });
    let has_more = || came.reply.is_some() || doing.is_some();
    let status = match status {
        RunStatus::Stopping => TryStatus::Stopping,
        _ if status.is_going() && has_begun && has_more() => TryStatus::Runs,
        _ if status.is_going() => TryStatus::Waits,
        RunStatus::Stopped => TryStatus::Stopped,
        // The step can fail and the run go on: a try is about the step.
        RunStatus::Ended if has_begun && !has_failed => TryStatus::Done,
        _ => TryStatus::Failed,
    };
    if status == TryStatus::Failed {
        came.error = came.error.or(head.error.clone());
        let nothing = || "The engine is gone, and nothing came of the step".to_string();
        came.error.get_or_insert_with(nothing);
    }
    came.provider = came.provider.or(tried.provider);
    came.model = came.model.or(tried.model);
    came.line = line_of(
        came.provider.as_deref(),
        came.model.as_deref(),
        tried.is_here,
    );
    let started = row.and_then(|row| row.started).filter(|_| has_begun);
    let started = started
        .zip(head.started.as_deref())
        .and_then(|(after, start)| {
            let start = oscilloscope_core::diff::parse_instant(start)?;
            Some((start + chrono::Duration::milliseconds(after.into())).to_rfc3339())
        });
    Some(TryView {
        id: head.id,
        run: tried.run,
        step: tried.step,
        prompt: tried.prompt,
        doing: match status {
            TryStatus::Waits => Some("waits".to_string()),
            TryStatus::Runs => doing.or(Some("running".to_string())),
            _ => None,
        },
        status,
        started: started.or(head.started),
        came,
    })
}

fn reply_of(moment: &Moment<'_>, step: &str, is_here: bool) -> TryReply {
    let detail = moment.detail(step);
    let provider = detail.as_ref().and_then(|it| it.provider.clone());
    let model = detail.as_ref().and_then(|it| it.model.clone());
    let row = detail.as_ref().map(|it| &it.row);
    let has_ended = row.is_some_and(|row| row.ended.is_some());
    let tokens = row.and_then(|row| row.tokens.clone());
    let nothing = (is_here && tokens.is_some()).then(|| "$0".to_string());
    TryReply {
        line: line_of(provider.as_deref(), model.as_deref(), is_here),
        provider,
        model,
        time: row.and_then(|row| row.time.clone()),
        cost: row.and_then(|row| row.cost.clone()).or(nothing),
        tokens,
        error: row.and_then(|row| row.error.clone()),
        is_part: detail.as_ref().is_some_and(|it| it.is_part),
        question: moment.question_after(step).map(|mut question| {
            // What is there of the time before isn't an answer to this reply.
            if !has_ended {
                question.forget_the_answer();
            }
            question
        }),
        reply: detail.and_then(|it| it.reply.or(it.output)),
    }
}

/// The documents of a library aren't the person's to change, but a try has a text of its own.
impl Earlier {
    fn prompt(&self, place: &str) -> Result<TryPrompt, String> {
        match keep_prompt::prompt_of(&self.text, &self.document, place)? {
            Prompt::Text { place, text } => Ok(TryPrompt {
                line: keep_prompt::line_of(&self.text, &self.document, &place).unwrap_or(1),
                text,
                file: None,
            }),
            Prompt::File { file, .. } => {
                let path = self.document.with_file_name(&file);
                let text = std::fs::read_to_string(path);
                Ok(TryPrompt {
                    text: text.map_err(|error| format!("Can't read {file}: {error}"))?,
                    file: Some(file),
                    line: 1,
                })
            }
            Prompt::FileOfTheRun => Err(
                "The run finds the file of this prompt itself, so there is no text to change \
                     here"
                    .to_string(),
            ),
        }
    }

    /// The model for whatever names none in a try of *step*, whose document is *text*: the step has
    /// what it had, and so has the question after it, where one model can be both.
    pub(super) fn model_that_ran(&self, step: &str, text: &str) -> Option<NamedModel> {
        let named = |node: &serde_json::Value| {
            let of = |name: &str| node.get(name)?.as_str().map(str::to_string);
            Some(NamedModel {
                provider: of("adapter").filter(|adapter| !adapter.is_empty())?,
                // Without a name the adapter has chosen, as it does again.
                model: of("model").unwrap_or_default(),
            })
        };
        let of_run = self.state.pointer("/runtime/effective_settings");
        let of_run = of_run.filter(|settings| {
            // By the size of each prompt: that isn't one model.
            let from = settings.pointer("/sources/model");
            from.and_then(serde_json::Value::as_str) != Some("router")
        });
        let of_run = of_run.and_then(named);
        let of_step = self.node(step).and_then(|node| named(node.get("meta")?));
        let Some(of_step) = of_step else {
            return of_run;
        };
        let place = self.place_in_the_document(step);
        let own = place.map(|place| keep_prompt::own_model(text, &self.document, &place));
        let (own_provider, own_model) = own.unwrap_or_default();
        if own_provider.is_some() && own_model.is_some() {
            return of_run;
        }
        // The steps of a run that went on in another one can have had another model than that run.
        let fits = |run: &NamedModel| {
            own_provider.as_ref().unwrap_or(&run.provider) == &of_step.provider
                && (own_model.is_some() || run.model == of_step.model)
        };
        of_run.filter(fits).or(Some(of_step))
    }

    /// The text that a try of *step* runs.
    pub(super) fn text_to_try(&self, step: &str, with: &TryWith) -> Result<String, String> {
        if *with == TryWith::default() {
            return Ok(self.text.clone());
        }
        let place = self.place_in_the_document(step);
        let place = place.ok_or_else(|| self.why_not_in_the_document(step))?;
        let document = &self.document;
        let mut text = self.text.clone();
        let now = self.prompt(&place);
        if let Some(prompt) = &with.prompt
            && now?.text != *prompt
        {
            let at = match keep_prompt::prompt_of(&text, document, &place)? {
                Prompt::Text { place, .. } | Prompt::File { place, .. } => place,
                Prompt::FileOfTheRun => return Err("This prompt can't be changed".to_string()),
            };
            let edit = keep_prompt::put(&text, document, &at, prompt)?;
            text = keep_prompt::applied(&text, &edit);
        }
        if let Some(NamedModel { provider, model }) = &with.model {
            for (name, value) in [("provider", provider), ("model", model)] {
                let edit = keep_prompt::set_key(&text, document, &place, name, value)?;
                text = keep_prompt::applied(&text, &edit);
            }
        }
        Ok(text)
    }
}

impl Runs {
    fn source(&self, run: &str) -> Result<Source, String> {
        let source = self.shared.state().find(run);
        source.ok_or("This run isn't there any more".to_string())
    }

    /// What there is to try at *step*, a row of *run*. Nothing is run.
    pub fn try_step_of(&self, run: &str, step: &str) -> Result<TryStep, String> {
        let source = self.source(run)?;
        let earlier = Earlier::of(&source.files);
        let started_in = source.files.started_in.clone();
        let mut watched = Watched::new(source, &self.computer);
        watched.read(None);
        let (known, now) = (watched.known(None), now_rfc3339());
        let moment = watched.moment(&known, &LocalZone, &now);
        let detail = moment
            .detail(step)
            .ok_or("The run doesn't have this step")?;
        let head = moment.head();
        let is_prompt = detail.row.kind == "prompt";
        let (mut document_step, mut prompt, mut no_prompt) = (None, None, None);
        let mut is_here = false;
        if let Ok(earlier) = &earlier {
            document_step = earlier.place_in_the_document(step);
            let written = match &document_step {
                Some(place) => earlier.prompt(place),
                None => Err(earlier.why_not_in_the_document(step)),
            };
            match written {
                _ if !is_prompt => {}
                Ok(written) => prompt = Some(written),
                Err(why) => no_prompt = Some(why),
            }
            let started_in = starts_in(&earlier.document, started_in.as_deref());
            let adapters = Adapters::of(&started_in, &self.computer);
            let provider = detail.provider.as_ref().filter(|_| is_prompt);
            let model = detail.model.as_deref().unwrap_or_default();
            is_here = provider.is_some_and(|it| adapters.is_ok_and(|all| all.is_here(it, model)));
        }
        let state = moment.state();
        let document = &moment.reader.document;
        let of_the_step = document.step(step, state);
        let reads = of_the_step.map(|it| document.reads(it, None, step, state));
        let inputs = reads.unwrap_or_default().into_iter().map(|read| TryInput {
            size: crate::run_view::size_of(read.value),
            value: Shown::of(read.value),
            reference: read.reference.to_string(),
            row: read.step,
        });
        Ok(TryStep {
            run: run.to_string(),
            step: step.to_string(),
            run_name: head.name,
            document: head.document,
            names: detail.names,
            kind: detail.row.kind,
            document_step,
            prompt,
            no_prompt,
            inputs: inputs.collect(),
            as_it_ran: reply_of(&moment, step, is_here),
            cannot: earlier.err(),
        })
    }

    /// What there is to say and to ask before *step*, a row of *run*, is tried. Nothing is run.
    pub fn before_try(&self, run: &str, step: &str, with: &TryWith) -> Result<BeforeStart, String> {
        let (earlier, started_in) = self.earlier(run)?;
        let text = earlier.text_to_try(step, with)?;
        let begins = Beginning {
            step,
            value: None,
            is_try: true,
        };
        let mut before = self.before_start(&earlier, Some(&text), begins, &started_in)?;
        let place = earlier.place_in_the_document(step);
        let own = place.map(|place| keep_prompt::own_model(&text, &earlier.document, &place));
        // The step has a model of its own, so its prompt goes where that one is.
        if let Some((provider, Some(model))) = own {
            let shown = &mut before.run.model;
            let provider = provider.or_else(|| shown.provider.clone());
            let provider = provider.unwrap_or_default();
            let started_in = starts_in(&earlier.document, Some(&started_in));
            let adapters = Adapters::of(&started_in, &self.computer)?;
            let leaves = !adapters.is_here(&provider, &model)
                && self.stayed_here(&earlier.document, &started_in);
            shown.leaves = leaves.then(|| adapters.goes_to(&provider, &model));
        }
        Ok(before)
    }

    /// Tries *step*, a row of *run*, whose files stay as they are. Answers with the try's id.
    pub fn try_step(
        &self,
        run: &str,
        step: &str,
        with: &TryWith,
        options: &RunOptions,
    ) -> Result<String, String> {
        // Held until this one is among those that go, so that two at once aren't one too many.
        let _held = self.trying.lock().unwrap_or_else(PoisonError::into_inner);
        if self.shared.state().tries.len() >= AT_ONCE {
            return Err("Four tries go already. Stop one, or wait for its end".to_string());
        }
        let source = self.source(run)?;
        let (earlier, started_in) = self.earlier(run)?;
        let text = earlier.text_to_try(step, with)?;
        let ran = |name: &str| {
            let node = earlier.node(step)?.pointer("/meta")?;
            Some(node.get(name)?.as_str()?.to_string())
        };
        let place = earlier.place_in_the_document(step);
        let (own_provider, own_model) = match &place {
            Some(place) => keep_prompt::own_model(&text, &earlier.document, place),
            None => (None, None),
        };
        // Until the try says it itself.
        let (provider, model) = match own_model.or(ran("model")) {
            Some(model) => (own_provider.or(ran("adapter")), Some(model)),
            None => (None, None),
        };
        let adapters = Adapters::of(&started_in, &self.computer)?;
        let written = place.and_then(|place| earlier.prompt(&place).ok());
        let files = &source.files;
        let state = [&files.state, &files.live_state].into_iter();
        let tried = Tried {
            run: run.to_string(),
            state: state
                .clone()
                .find(|it| it.exists())
                .unwrap_or(&files.state)
                .clone(),
            step: step.to_string(),
            prompt: with.prompt.clone().or(written.map(|it| it.text)),
            is_here: provider.as_ref().is_some_and(|provider| {
                adapters.is_here(provider, model.as_deref().unwrap_or_default())
            }),
            is_closed: false,
            provider,
            model,
        };
        let begins = Beginning {
            step,
            value: None,
            is_try: true,
        };
        let document = earlier.document.clone();
        let from = Some((&earlier, begins));
        let tried = Some((&*text, &tried));
        self.begin(&document, Some(&started_in), &[], options, from, tried)
    }

    /// The tries of *run* that nobody has closed, the first one first.
    pub fn tries(&self, run: &str) -> Vec<TryView> {
        let state = self.shared.state();
        let folders = RunFolder::tries(&self.computer.places).into_iter();
        let is_of_it = |it: &RunFolder| it.note.tried.as_ref().is_some_and(|it| it.run == run);
        let folders = folders.filter(|it| is_of_it(it) && !it.note.is_closed());
        let views = folders.filter_map(|folder| {
            let mut run = Watched::new(Source::of_folder(&folder), &self.computer);
            run.read(None);
            view_of(&mut run, &*state.zone)
        });
        views.collect()
    }

    /// The tries that go and that nobody has closed.
    pub fn going_tries(&self) -> Vec<String> {
        let mut state = self.shared.state();
        let tries = state.tries.iter_mut().map(|it| &mut it.own);
        let tries = tries.filter(|own| !own.folder.note.is_closed());
        let going = tries.filter_map(|own| own.process.is_there().then(|| own.folder.name()));
        going.collect()
    }

    /// Asks a try to stop. Asked a second time, it ends at once.
    pub fn stop_try(&self, id: &str) -> Result<(), String> {
        let mut state = self.shared.state();
        let mut tries = state.tries.iter_mut();
        let it = tries.find(|it| it.own.folder.name() == id);
        let told = it.ok_or("This try has ended")?.own.ask_to_stop();
        drop(state);
        self.shared.wake.notify_all();
        told
    }

    /// Deletes a try. One that goes is stopped first.
    pub fn close_try(&self, id: &str) -> Result<(), String> {
        let mut state = self.shared.state();
        let mut tries = state.tries.iter_mut();
        if let Some(it) = tries.find(|it| it.own.folder.name() == id) {
            // Noted in its folder too, for the next Studio, if this one ends before the engine.
            if let Some(tried) = &mut it.own.folder.note.tried {
                tried.is_closed = true;
            }
            let _ = it.own.folder.save();
            let _ = it.own.ask_to_stop();
            drop(state);
            self.shared.wake.notify_all();
            return Ok(());
        }
        let mut folders = RunFolder::tries(&self.computer.places).into_iter();
        let folder = folders.find(|it| it.name() == id);
        let folder = folder.ok_or("This try isn't there any more")?;
        let removed = std::fs::remove_dir_all(&folder.path);
        removed.map_err(|error| format!("Can't delete the try: {error}"))
    }

    /// The whole reply of the try *id*, for a run that goes on in *run* after *step*.
    pub(super) fn reply_of_try(&self, id: &str, run: &str, step: &str) -> Result<String, String> {
        let mut folders = RunFolder::tries(&self.computer.places).into_iter();
        let folder = folders.find(|it| it.name() == id);
        let folder = folder.ok_or("This try isn't there any more")?;
        let tried = folder.note.tried.as_ref();
        if tried.is_none_or(|it| it.run != run || it.step != step) {
            return Err("This try is of another step".to_string());
        }
        let nothing = || "This try has no reply to go on with".to_string();
        if folder.note.ended_at.is_none() {
            return Err("This try hasn't ended".to_string());
        }
        let state = std::fs::read(folder.files().state).map_err(|_| nothing())?;
        let state: serde_json::Value = serde_json::from_slice(&state).map_err(|_| nothing())?;
        crate::earlier::value_in(&state, step).ok_or_else(nothing)
    }
}
