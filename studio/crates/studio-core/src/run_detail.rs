//! What the page asks for when somebody opens a step or a value of a run. It can be large, so it
//! isn't in the view that is sent while the run goes.

use std::collections::BTreeMap;

use oscilloscope_core::data_store::{self, Body, GroupsByHand, Mark, StoreView, Tone};
use oscilloscope_core::format;
use oscilloscope_core::model;
use oscilloscope_core::observe::duration_seconds;
use oscilloscope_core::silence::ModelWait;
use serde::Serialize;
use serde_json::Value;
use specta::Type;

use crate::run_view::{Moment, ReadValue, StepRow, StepStatus};

/// All of one step.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct StepDetail {
    pub row: StepRow,
    /// `triage`, `fix`, `pass 2`, `patch`.
    pub names: Vec<String>,
    pub description: Option<String>,
    /// The adapter, or the tool.
    pub provider: Option<String>,
    pub model: Option<String>,
    /// `↑4.3k`
    pub sent: Option<String>,
    /// `(649 t cached)`, of what was sent.
    pub cached: Option<String>,
    /// `↓780`
    pub received: Option<String>,
    /// Why the model stopped, `end_turn`.
    pub finish: Option<String>,
    /// The prompt as it was sent.
    pub prompt: Option<String>,
    /// The reply, or the end of it while it is written.
    pub reply: Option<Shown>,
    /// The reply is still written, and this is what there is of its end.
    pub is_part: bool,
    pub wait: Option<Wait>,
    pub reads: Vec<ReadValue>,
    pub attempts: Vec<Attempt>,
    /// What a tool was given, as JSON.
    pub parameters: Option<String>,
    /// What a tool printed or gave back.
    pub output: Option<Shown>,
    /// The step in the state, as JSON.
    pub record: Option<String>,
}

/// The wait for a model that runs. There is something to say of it once it has lasted a while.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Wait {
    /// The model's last sign, in milliseconds after the run's start.
    pub since: u32,
    /// The reply comes piece by piece, so that silence says something.
    pub is_streamed: bool,
    /// What the silence can mean, and when the call ends by itself: a sentence each.
    pub about: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Attempt {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub succeeded: bool,
    pub error: Option<String>,
    pub tokens: Option<String>,
}

/// A value in full.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Shown {
    pub text: String,
    /// It is JSON, not a text.
    pub is_json: bool,
}

impl Shown {
    pub(crate) fn of(value: &Value) -> Option<Self> {
        match value {
            Value::Null => None,
            Value::String(text) => Some(Shown {
                text: text.clone(),
                is_json: false,
            }),
            _ => Some(Shown {
                text: pretty(value),
                is_json: true,
            }),
        }
    }
}

/// Everything the run has written, in the order of the document.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Values {
    /// How many there are.
    pub count: u32,
    /// `38.1 kB`, all together.
    pub size: String,
    pub rows: Vec<ValueRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct ValueRow {
    /// What [`Moment::value`] finds it by. A heading has none.
    pub id: Option<String>,
    pub depth: u32,
    pub name: String,
    pub sign: ValueSign,
    /// `13:10:05`, or `3s ago`.
    pub written: Option<String>,
    pub size: Option<String>,
    pub short: String,
    /// It has others in it.
    pub is_group: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum ValueSign {
    Stored,
    Running,
    Failed,
    Handled,
    Decision,
    Group,
    File,
}

/// One value.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct ValueDetail {
    pub id: String,
    /// `fix`, `pass 2`, `review`.
    pub names: Vec<String>,
    /// `prompt · claude_code · sonnet`
    pub by: Option<String>,
    pub written: Option<String>,
    /// `7.2s`
    pub took: Option<String>,
    pub failed: bool,
    /// `text · 1.2 kB`
    pub holds: String,
    /// What another step names it by, `{{prime.review.value}}`.
    pub reference: Option<String>,
    /// No template can name it, only an expression.
    pub only_in_expressions: bool,
    /// The step that a later one has to wait for.
    pub usable_after: Option<String>,
    pub value: Option<Shown>,
    /// The pictures that it names, as `run_image` counts them.
    pub images: Vec<String>,
    /// The step in the state, as JSON.
    pub record: Option<String>,
}

impl Moment<'_> {
    pub fn detail(&self, id: &str) -> Option<StepDetail> {
        let row = self.rows.iter().find(|row| row.path == id)?;
        let row = self.step(row);
        let node = self.flat.get(id);
        let nothing = Value::Null;
        let meta = node.map_or(&nothing, |node| node.meta);
        let text = |name: &str| meta.get(name).and_then(Value::as_str).map(str::to_string);
        let is_tool = meta.get("provider").is_some();
        let live = node.and_then(|node| node.prompt_live.as_ref());
        let now = model::prompt_live_figures(node, id, &self.reader.model, "");
        let plan = &self.reader.plan;
        let (sent, received) = model::node_tokens_if_reported(meta);
        let estimate = now.as_ref();
        let sent_now = estimate.and_then(|now| now.tokens_sent_or_estimate());
        let received_now = estimate.and_then(|now| now.tokens_received_or_estimate());
        let sent = sent.or(sent_now.map(|(tokens, _)| tokens));
        let received = received.or(received_now.map(|(tokens, _)| tokens));
        let (cached, _) = model::node_cached_tokens(meta);
        let part = live.and_then(|live| live.text_tail.clone());
        let is_part = part.is_some();
        let part = part.map(|text| Shown {
            text,
            is_json: false,
        });
        let value = node.and_then(|node| Shown::of(node.value));
        let document = &self.reader.document;
        let step = document.step(id, self.state());
        let reads = step.map(|step| document.reads(step, None, id, self.state()));
        let reads = reads.unwrap_or_default().into_iter();
        let wait = node.filter(|_| row.status == StepStatus::Running);
        let wait = wait.and_then(ModelWait::of).and_then(|wait| {
            Some(Wait {
                since: self.after_start(&wait.since.to_rfc3339())?,
                is_streamed: wait.is_streamed,
                about: wait.about,
            })
        });
        let attempts = meta.get("fallback_attempts").and_then(Value::as_array);
        Some(StepDetail {
            names: self.names_to(id),
            description: plan.description(id),
            provider: text("provider")
                .or_else(|| text("adapter"))
                .or_else(|| live.map(|live| live.adapter.clone())),
            model: text("model").or_else(|| plan.prompt_model_or_provider(id)),
            sent: sent.map(|sent| format!("↑{}", format::format_tokens_arrow(sent))),
            cached: format::format_cached_suffix(cached),
            received: received.map(|got| format!("↓{}", format::format_tokens_arrow(got))),
            finish: text("finish_reason"),
            prompt: model::prompt_sent_or_placeholder(meta),
            reply: match is_tool || !matches!(row.kind.as_str(), "prompt" | "effect") {
                true => None,
                false => part.or_else(|| value.clone()),
            },
            is_part,
            wait,
            reads: reads.map(|read| self.read_value(read)).collect(),
            attempts: attempts.into_iter().flatten().map(attempt).collect(),
            parameters: meta.get("params").map(pretty),
            output: is_tool.then_some(value).flatten(),
            record: node.map(|_| self.record(id)),
            row,
        })
    }

    /// The step in the state without the steps in it, as JSON.
    fn record(&self, id: &str) -> String {
        let node = self.flat.get(id);
        let node = node.map(|node| serde_json::json!({"value": node.value, "meta": node.meta}));
        pretty(&node.unwrap_or(Value::Null))
    }

    fn store(&self, view: StoreView<'_>, now: &str) -> data_store::DataStoreScreen {
        // osi folds its groups to fit a terminal. The page folds them itself.
        let paths = self
            .flat
            .keys()
            .chain(self.all_rows.iter().map(|row| &row.path));
        let mut open: GroupsByHand = paths.map(|path| (path.clone(), true)).collect();
        open.insert("input".to_string(), true);
        data_store::build_data_store(
            &self.all_rows,
            &self.header,
            &self.flat,
            &self.reader.plan,
            &self.reader.model,
            self.reader.state.as_ref(),
            now,
            &BTreeMap::new(),
            StoreView {
                by_hand: Some(&open),
                ..view
            },
        )
    }

    /// All of them, or those that have the text *search* in their name or anywhere in their value.
    pub fn values(&self, search: Option<&str>, now: &str) -> Values {
        let view = StoreView {
            search,
            ..StoreView::default()
        };
        let store = self.store(view, now);
        let list = store.lists.into_iter().next();
        let rows = list.map(|list| list.rows).unwrap_or_default().into_iter();
        let rows = rows.map(|row| ValueRow {
            is_group: row.open.is_some(),
            depth: row.depth as u32,
            sign: match row.mark {
                Mark::Stored => ValueSign::Stored,
                Mark::Running | Mark::Asks => ValueSign::Running,
                Mark::Failed { handled: true } => ValueSign::Handled,
                Mark::Failed { handled: false } => ValueSign::Failed,
                Mark::Decision => ValueSign::Decision,
                Mark::Folded | Mark::Opened => ValueSign::Group,
                Mark::File => ValueSign::File,
            },
            written: row.written.map(|at| self.clock_of(&at)),
            size: row.size.map(format::format_bytes),
            short: texts(&row.value),
            name: row.name,
            id: row.path,
        });
        Values {
            count: store.values as u32,
            size: format::format_bytes(store.size),
            rows: rows.collect(),
        }
    }

    pub fn value(&self, id: &str, now: &str) -> Option<ValueDetail> {
        let view = StoreView {
            selected: Some(id),
            ..StoreView::default()
        };
        let store = self.store(view, now);
        let entry = store.selected.filter(|entry| entry.path == id)?;
        let times = self.flat.get(id);
        let times =
            times.and_then(|node| Some((node.created_at.as_ref()?, node.completed_at.as_ref()?)));
        // The time of a step has the wait for a person in it, here and in its row.
        let whole = times.and_then(|(from, to)| duration_seconds(from, to));
        let whole = whole.or_else(|| self.reader.model.event_duration_s(id));
        Some(ValueDetail {
            names: entry.names,
            by: entry.by,
            written: entry.written.map(|at| self.clock_of(&at)),
            took: entry
                .took_s
                .map(|took| format::format_duration(whole.unwrap_or(took))),
            failed: entry.failed,
            holds: entry.holds,
            reference: entry.reference,
            only_in_expressions: entry.only_in_expressions,
            usable_after: entry.usable_after,
            value: match entry.body {
                Body::Nothing => None,
                Body::Text(text) => Some(Shown {
                    text,
                    is_json: false,
                }),
                Body::Json(value) => Shown::of(&value),
                Body::Call { reply, .. } => match *reply {
                    Body::Text(text) => Some(Shown {
                        text,
                        is_json: false,
                    }),
                    Body::Json(value) => Shown::of(&value),
                    _ => None,
                },
            },
            images: self
                .images(id)
                .into_iter()
                .map(|image| image.name)
                .collect(),
            record: self.flat.contains_key(id).then(|| self.record(id)),
            id: entry.path,
        })
    }

    fn clock_of(&self, at: &str) -> String {
        let clock = self.after_start(at).and_then(|at| self.clock(at));
        clock.unwrap_or_else(|| at.to_string())
    }
}

fn attempt(attempt: &Value) -> Attempt {
    let text = |name: &str| {
        attempt
            .get(name)
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let (sent, received) = model::node_tokens(attempt);
    Attempt {
        provider: text("adapter").or_else(|| text("provider")),
        model: text("model"),
        succeeded: text("status").as_deref() == Some("succeeded"),
        error: text("error"),
        tokens: (sent + received > 0).then(|| format::format_tokens(sent + received)),
    }
}

fn texts(parts: &[(Tone, String)]) -> String {
    let parts: Vec<&str> = parts.iter().map(|(_, text)| text.as_str()).collect();
    parts.join(" ")
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}
