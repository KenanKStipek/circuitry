//! The questions of a run to a person, as its state and its events have them: which steps wait for
//! an answer, who gave the others, and how much of the time was only waiting. osi and Circuitry
//! Studio say the same because both ask here.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::asking_runs::OpenQuestion;
use crate::diff::parse_instant;
use crate::format::format_duration;
use crate::observe::duration_seconds;
use crate::render::Waits;

/// `meta.question` of a step that asks a person.
#[derive(Debug, Clone, Copy)]
pub struct StepQuestion<'a>(&'a Value);

impl<'a> StepQuestion<'a> {
    pub fn of(meta: &'a Value) -> Option<Self> {
        let question = meta.get("question")?;
        question.is_object().then_some(StepQuestion(question))
    }

    fn text(self, name: &str) -> Option<&'a str> {
        self.0.get(name)?.as_str()
    }

    /// `<run id>/1`. Not there if nobody had to wait for the answer.
    pub fn id(self) -> Option<&'a str> {
        self.text("id")
    }

    /// It waits for a person, if its step runs at all.
    pub fn is_open(self) -> bool {
        self.id().is_some() && self.answered_at().is_none()
    }

    /// False if it is from before a restart, and the run *run_id*, which goes on, hasn't asked it
    /// again. Nobody waits for its answer then.
    pub fn is_of(self, run_id: Option<&str>) -> bool {
        let its_run = self.id().and_then(|id| Some(id.rsplit_once('/')?.0));
        its_run
            .zip(run_id)
            .is_none_or(|(its_run, run_id)| its_run == run_id)
    }

    /// When it had its answer.
    pub fn answered_at(self) -> Option<&'a str> {
        self.text("answered_at")
    }

    pub fn asked_at(self) -> Option<&'a str> {
        self.text("asked_at")
    }

    /// Where the answer came from, once there is one: [`answered_from`] has the words.
    pub fn from(self) -> Option<&'a str> {
        // Without a time, it is one of `--answers` that the step couldn't take.
        self.0.get("waited_ms")?;
        self.text("from")
    }

    /// Nothing if nobody had to wait.
    pub fn waited_ms(self) -> Option<u64> {
        let waited = self.0.get("waited_ms")?.as_u64()?;
        (waited > 0).then_some(waited)
    }
}

/// The node of the step *path* in the state of a run.
pub fn node_at<'s>(state: &'s Value, path: &str) -> Option<&'s Value> {
    path.split('.').try_fold(state, |node, part| node.get(part))
}

/// The title of its form, or else its question.
pub fn title(meta: &Value) -> Option<String> {
    let params = meta.get("params_rendered")?;
    let text = |name: &str| params.get(name)?.as_str();
    let title = text("title").or_else(|| text("question"))?;
    Some(electricity_ask::one_line(title))
}

/// *from* is what `meta.question.from` has.
pub fn answered_from(from: &str) -> String {
    match from {
        "answers" => "from a file".to_string(),
        "stdin" => "over stdin".to_string(),
        "default" => "by its defaults".to_string(),
        "countdown" => "by its defaults, when the time was over".to_string(),
        "terminal" => "in the terminal".to_string(),
        "studio" => "in the Studio".to_string(),
        "osi" => "in osi".to_string(),
        "cof answer" => "with cof answer".to_string(),
        // The file can say anything.
        other => format!("from {}", electricity_ask::one_line(other)),
    }
}

/// `in the terminal after 3m12s`, once it has an answer.
pub fn answered_text(question: StepQuestion) -> Option<String> {
    Some(answered(question.from()?, question.waited_ms()))
}

pub fn answered(from: &str, waited_ms: Option<u64>) -> String {
    let from = answered_from(from);
    let after = waited_ms.filter(|ms| *ms > 0).map(|ms| ms as f64 / 1000.0);
    let after = after.map(|waited| format!(" after {}", format_duration(waited)));
    format!("{from}{}", after.unwrap_or_default())
}

/// Where the step *path* is, in words: `notes › pass 1 › approve`.
pub fn place(path: &str) -> String {
    let path = path.strip_prefix("prime.").unwrap_or(path);
    let words = path.split('.').map(|part| {
        let pass = part.strip_prefix("iter_");
        match pass.and_then(|pass| pass.parse::<u64>().ok()) {
            Some(pass) => format!("pass {}", pass.saturating_add(1)),
            None => electricity_ask::one_line(part),
        }
    });
    words.collect::<Vec<_>>().join(" › ")
}

/// What to type in a terminal to answer the run *run_id*.
pub fn answer_command(run_id: &str) -> String {
    let id: String = electricity_ask::one_line(run_id).chars().take(8).collect();
    format!("cof answer {id}")
}

/// The question of one step, for the panes that show the step.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SelectedQuestion {
    pub form: Option<OpenQuestion>,
    /// How long it has waited, as long as it has no answer.
    pub waits_s: Option<f64>,
    /// `in the terminal after 3m12s`
    pub answered: Option<String>,
    /// What to type to answer it, as long as it waits.
    pub command: Option<String>,
}

impl SelectedQuestion {
    pub fn new(path: &str, meta: &Value, waits: &Waits, run_id: Option<&str>) -> Option<Self> {
        let question = StepQuestion::of(meta)?;
        let open = waits.of(path);
        let form = open.and_then(|open| open.form.clone());
        Some(SelectedQuestion {
            form: form.or_else(|| OpenQuestion::in_state(path, meta)),
            waits_s: open.map(|open| open.waited_s),
            answered: answered_text(question),
            command: open.and(run_id).map(answer_command),
        })
    }

    /// For a pane with a column of names.
    pub fn fields(&self) -> Vec<(&'static str, String)> {
        let asks = if self.answered.is_some() {
            "Asked"
        } else {
            "Asks"
        };
        let form = self.form.as_ref();
        let waits = self.waits_s.is_some();
        let fields = [
            (asks, form.map(OpenQuestion::says)),
            ("Author", form.and_then(OpenQuestion::author)),
            (
                "Options",
                form.and_then(OpenQuestion::choices).filter(|_| waits),
            ),
            ("Answer", self.command.clone()),
            ("Answered", self.answered.clone()),
        ];
        let fields = fields.into_iter();
        fields
            .filter_map(|(name, text)| Some((name, text?)))
            .collect()
    }

    /// The same in few rows.
    pub fn sentences(&self) -> Vec<String> {
        let form = self.form.as_ref();
        let waits = self.waits_s.map(|waited| {
            let command = self.command.iter().map(|command| format!(" · {command}"));
            let waited = format!("waits for you {}", format_duration(waited));
            command.fold(waited, |text, more| text + &more)
        });
        let answered = self.answered.as_ref();
        let lines = [
            form.map(OpenQuestion::says),
            form.and_then(OpenQuestion::author),
            form.and_then(OpenQuestion::choices)
                .filter(|_| waits.is_some()),
            waits,
            answered.map(|answered| format!("answered {answered}")),
        ];
        lines.into_iter().flatten().collect()
    }
}

/// A step that hasn't ended.
#[derive(Debug, Clone, Copy)]
pub struct StepNow<'a> {
    pub path: &'a str,
    /// It waits for a person.
    pub asks: bool,
}

/// The steps of *going* that do something: neither those that ask, nor what is only around others
/// that haven't ended.
pub fn working<'a>(going: &[StepNow<'a>]) -> BTreeSet<&'a str> {
    let paths: BTreeSet<&str> = going.iter().map(|step| step.path).collect();
    let is_around = |path: &str| {
        let inside = format!("{path}.");
        let after = paths.range(inside.as_str()..).next();
        after.is_some_and(|path| path.starts_with(&inside))
    };
    let works = going.iter().filter(|step| !step.asks);
    let works = works.filter(|step| !is_around(step.path));
    works.map(|step| step.path).collect()
}

/// A question that somebody had to wait for.
#[derive(Debug, Clone, PartialEq)]
pub struct Asked {
    /// The step that asks. A step without a name has the path of what it is in.
    pub path: String,
    /// The `id` of the step's `start`, if an event says it.
    pub start: Option<i64>,
    pub asked_at: String,
    /// When it had its answer, or its step ended without one.
    pub over_at: Option<String>,
}

/// From, and to if it is over: milliseconds, all since the same moment.
pub type Span = (u64, Option<u64>);

/// When a question was open, and when something worked: each with the path of its step.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AskedAndWorked {
    pub asked: Vec<(String, Span)>,
    /// Only what steps do themselves, not what is around others.
    pub worked: Vec<(String, Span)>,
}

impl AskedAndWorked {
    pub fn new(asked: Vec<(String, Span)>, mut worked: Vec<(String, Span)>) -> Self {
        // What is around others and goes on alone, such as a loop that decides about its next pass,
        // has worked only since the last step in it ended.
        for at in 0..worked.len() {
            let (path, (from, None)) = &worked[at] else {
                continue;
            };
            let inside = asked.iter().chain(&worked);
            let inside = inside.filter(|(other, _)| other != path && is_in(other, path));
            let last = inside.filter_map(|(_, (_, to))| *to).max();
            let from = last.map_or(*from, |last| last.max(*from));
            worked[at].1.0 = from;
        }
        AskedAndWorked { asked, worked }
    }

    /// The time in which a question of the whole run was open and nothing else ran.
    pub fn paused(&self) -> Paused {
        self.paused_where(|_| true)
    }

    /// The same for the step *path* and what is in it, whatever ran beside it.
    pub fn paused_in(&self, path: &str) -> Paused {
        self.paused_where(|other| is_in(other, path))
    }

    /// How long each phase in which somebody was asked has only waited for a person, as far as that
    /// is over.
    pub fn phases_waited_ms(&self) -> BTreeMap<&str, u64> {
        let phases = self.asked.iter().map(|(path, _)| {
            let end = path.match_indices('.').nth(1);
            end.map_or(path.as_str(), |(end, _)| &path[..end])
        });
        let phases: BTreeSet<&str> = phases.collect();
        let waited = phases.into_iter();
        let waited = waited.map(|phase| (phase, self.paused_in(phase).before_ms()));
        waited.collect()
    }

    /// The seconds from *from* to *to* in which the step *path* did something: without the time in
    /// which it only waited for a person.
    pub fn worked_s(&self, path: &str, from: &str, to: &str) -> Option<f64> {
        let took = duration_seconds(from, to)?;
        if self.asked.is_empty() {
            return Some(took);
        }
        let between = epoch_ms(from).zip(epoch_ms(to));
        let paused = between.map_or(0, |(from, to)| self.paused_in(path).between(from, to));
        Some((took - paused as f64 / 1000.0).max(0.0))
    }

    fn paused_where(&self, counts: impl Fn(&str) -> bool) -> Paused {
        let spans = |steps: &[(String, Span)]| -> Vec<Span> {
            let steps = steps.iter().filter(|(path, _)| counts(path));
            steps.map(|(_, span)| *span).collect()
        };
        let asked = spans(&self.asked);
        match asked.is_empty() {
            true => Paused::default(),
            false => only_asked(asked, spans(&self.worked)),
        }
    }
}

/// Whether *path* is that of the step *around*, or of one in it.
pub fn is_in(path: &str, around: &str) -> bool {
    let rest = path.strip_prefix(around);
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

/// The milliseconds since 1970 of a moment in a run's files.
pub fn epoch_ms(at: &str) -> Option<u64> {
    parse_instant(at)?.timestamp_millis().try_into().ok()
}

/// The spans in which a question was open and nothing else ran, one after the other.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Paused {
    pub spans: Vec<Span>,
}

impl Paused {
    /// Milliseconds that are over.
    pub fn before_ms(&self) -> u64 {
        let over = self
            .spans
            .iter()
            .filter_map(|(from, to)| Some((*to)? - from));
        over.sum()
    }

    /// Since when it is so now.
    pub fn since(&self) -> Option<u64> {
        let (from, to) = self.spans.last()?;
        to.is_none().then_some(*from)
    }

    /// The milliseconds of it between *from* and *to*.
    pub fn between(&self, from: u64, to: u64) -> u64 {
        let within = self.spans.iter().map(|(begins, ends)| {
            let ends = ends.unwrap_or(u64::MAX).min(to);
            ends.saturating_sub((*begins).max(from))
        });
        within.sum()
    }
}

/// The time of a run, or of a step, in seconds since the run's start: it stands still while it
/// only waits for a person.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OwnTime {
    /// From and to, by the clock. The last can have no end.
    pauses: Vec<(f64, f64)>,
}

/// A wait that a run's own time has no room for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Wait {
    /// When it began, in the run's own time.
    pub at_s: f64,
    pub waited_s: f64,
}

impl OwnTime {
    pub fn new(paused: &Paused, run_start_ts: &str) -> Self {
        let Some(start) = parse_instant(run_start_ts).map(|at| at.timestamp_micros()) else {
            return OwnTime::default();
        };
        let since_start = |ms: u64| (ms as f64 * 1000.0 - start as f64) / 1e6;
        let spans = paused.spans.iter();
        let pauses = spans.map(|(from, to)| (since_start(*from), to.map_or(f64::MAX, since_start)));
        OwnTime {
            pauses: pauses.collect(),
        }
    }

    /// What it shows at *clock_s* after the run's start.
    pub fn at(&self, clock_s: f64) -> f64 {
        let pauses = self.pauses.iter();
        let paused = pauses.map(|(from, to)| (to.min(clock_s) - from).max(0.0));
        clock_s - paused.sum::<f64>()
    }

    /// The parts of *from* to *to*, by the clock, in which it went on.
    pub fn going(&self, from: f64, to: f64) -> Vec<(f64, f64)> {
        let mut parts = Vec::new();
        let mut at = from;
        for (begins, ends) in &self.pauses {
            if *ends <= at || *begins >= to {
                continue;
            }
            parts.push((at, begins.max(at)));
            at = *ends;
        }
        if at <= to {
            parts.push((at, to));
        }
        parts
    }

    /// The waits before *until*, by the clock.
    pub fn waits(&self, until: f64) -> Vec<Wait> {
        let begun = self.pauses.iter().filter(|(from, _)| *from < until);
        let waits = begun.map(|(from, to)| Wait {
            at_s: self.at(*from),
            waited_s: to.min(until) - from,
        });
        waits.collect()
    }
}

/// The time since a run's start by the clock, *own_s* into its own time.
pub fn by_the_clock(waits: &[Wait], own_s: f64) -> f64 {
    let before = waits.iter().filter(|wait| wait.at_s <= own_s);
    own_s + before.map(|wait| wait.waited_s).sum::<f64>()
}

/// The time that *asked* covers and *worked* doesn't.
fn only_asked(mut asked: Vec<Span>, mut worked: Vec<Span>) -> Paused {
    const NOW: u64 = u64::MAX;
    asked.sort_unstable();
    worked.sort_unstable();
    let mut spans: Vec<Span> = Vec::new();
    let mut take = |from: u64, to: u64| {
        if from >= to {
            return;
        }
        let to = (to != NOW).then_some(to);
        match spans.last_mut() {
            Some(last) if last.1 == Some(from) => last.1 = to,
            _ => spans.push((from, to)),
        }
    };
    let mut at = 0;
    for (from, to) in asked {
        let to = to.unwrap_or(NOW);
        at = at.max(from);
        for (begins, ends) in &worked {
            let ends = ends.unwrap_or(NOW);
            if ends <= at {
                continue;
            }
            if *begins >= to {
                break;
            }
            take(at, *begins);
            at = ends;
        }
        take(at, to);
        at = at.max(to);
    }
    Paused { spans }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn paused(spans: &[Span]) -> Paused {
        Paused {
            spans: spans.to_vec(),
        }
    }

    #[test]
    fn only_the_time_in_which_nothing_else_ran_counts_as_waiting() {
        let of = |asked: &[Span], worked: &[Span]| only_asked(asked.to_vec(), worked.to_vec());
        let over = |from, to| (from, Some(to));
        assert_eq!(of(&[], &[over(0, 9)]), paused(&[]));
        assert_eq!(of(&[over(10, 30)], &[over(0, 10)]), paused(&[over(10, 30)]));
        // Another branch worked at the beginning, and one in the middle.
        let worked = [over(5, 12), over(15, 18), over(16, 17)];
        let waited = of(&[over(10, 30)], &worked);
        assert_eq!(waited, paused(&[over(12, 15), over(18, 30)]));
        assert_eq!((waited.before_ms(), waited.since()), (15, None));
        assert_eq!(waited.between(0, 20), 5);
        assert_eq!(waited.between(13, 14), 1);
        // Two questions at once wait once.
        let two = [over(10, 30), over(20, 40)];
        assert_eq!(of(&two, &[over(0, 10)]), paused(&[over(10, 40)]));
        let waits = of(&[over(10, 20), (25, None)], &[]);
        assert_eq!((waits.before_ms(), waits.since()), (10, Some(25)));
        assert_eq!(waits.between(0, 100), 85);
        assert_eq!(of(&[(10, None)], &[over(5, 14)]), paused(&[(14, None)]));
        assert_eq!(of(&[(10, None)], &[(20, None)]), paused(&[over(10, 20)]));
        let since = paused(&[over(10, 20), (25, None)]);
        assert_eq!(of(&[(10, None)], &[over(20, 25)]), since);
    }

    #[test]
    fn a_runs_own_time_stands_while_it_waits() {
        let start = "1970-01-01T00:00:01.000Z";
        let own = OwnTime::new(&paused(&[(11_000, Some(71_000)), (91_000, None)]), start);
        for (clock_s, shown) in [(5.0, 5.0), (10.0, 10.0), (40.0, 10.0), (75.0, 15.0)] {
            assert_eq!(own.at(clock_s), shown);
        }
        assert_eq!(own.at(500.0), 30.0);
        assert_eq!(own.going(5.0, 75.0), [(5.0, 10.0), (70.0, 75.0)]);
        assert_eq!(own.going(20.0, 50.0), [(20.0, 20.0)]);
        assert_eq!(own.going(80.0, 85.0), [(80.0, 85.0)]);
        let waits = own.waits(100.0);
        let wait = |at_s, waited_s| Wait { at_s, waited_s };
        assert_eq!(waits, [wait(10.0, 60.0), wait(30.0, 10.0)]);
        assert_eq!(by_the_clock(&waits, 15.0), 75.0);
        assert_eq!(by_the_clock(&waits, 30.0), 100.0);
        assert_eq!(OwnTime::default().at(3.5), 3.5);
    }

    #[test]
    fn a_group_has_only_waited_when_nothing_in_it_worked() {
        let both = AskedAndWorked {
            asked: vec![("prime.ship.ok".to_string(), (10, Some(70)))],
            worked: vec![
                ("prime.ship.draft".to_string(), (0, Some(10))),
                ("prime.shipping".to_string(), (0, Some(40))),
            ],
        };
        assert_eq!(both.paused().before_ms(), 30);
        assert_eq!(both.paused_in("prime.ship").before_ms(), 60);
        assert_eq!(both.paused_in("prime.ship.ok").before_ms(), 60);
        assert_eq!(both.paused_in("prime.shipping").before_ms(), 0);
    }

    #[test]
    fn what_goes_on_around_a_question_that_is_over_did_not_work_all_the_time() {
        let step = |path: &str, span| (path.to_string(), span);
        let asked = vec![step("prime.rounds.iter_0.ok", (10, Some(70)))];
        let draft = step("prime.rounds.iter_0.draft", (0, Some(10)));
        let worked = vec![draft, step("prime.rounds", (0, None))];
        let both = AskedAndWorked::new(asked, worked);
        assert_eq!(both.paused(), paused(&[(10, Some(70))]));
    }

    #[test]
    fn what_is_only_around_a_question_does_not_work() {
        let step = |path, asks| StepNow { path, asks };
        let mut going = vec![
            step("prime", false),
            step("prime.ship", false),
            step("prime.ship.ok", true),
        ];
        assert!(working(&going).is_empty());
        going.push(step("prime.ship-notes", false));
        assert_eq!(Vec::from_iter(working(&going)), ["prime.ship-notes"]);
    }

    #[test]
    fn a_question_is_open_until_it_has_an_answer() {
        let of = |question: Value| json!({"question": question});
        let open = of(json!({"id": "r/1", "asked_at": "t"}));
        assert!(StepQuestion::of(&open).unwrap().is_open());
        let over = json!({"id": "r/1", "answered_at": "t", "from": "osi", "waited_ms": 7});
        let over = of(over);
        let over = StepQuestion::of(&over).unwrap();
        assert!(!over.is_open());
        assert_eq!((over.from(), over.waited_ms()), (Some("osi"), Some(7)));
        // Nobody was asked.
        let default = of(json!({"from": "default", "waited_ms": 0}));
        let default = StepQuestion::of(&default).unwrap();
        assert_eq!((default.is_open(), default.waited_ms()), (false, None));
        assert!(StepQuestion::of(&of(Value::Null)).is_none());
    }

    #[test]
    fn a_question_is_the_runs_own_once_that_has_asked_it() {
        let of = |id: &str, run_id| {
            let meta = json!({"question": {"id": id, "asked_at": "t"}});
            StepQuestion::of(&meta).unwrap().is_of(run_id)
        };
        assert!(of("run-2/1", Some("run-2")) && !of("run-1/1", Some("run-2")));
        // Nobody knows better.
        assert!(of("run-1/1", None) && of("odd", Some("run-2")));
    }

    #[test]
    fn where_an_answer_came_from_is_said_in_words() {
        assert_eq!(answered_from("terminal"), "in the terminal");
        assert_eq!(answered_from("my\nscript"), "from my script");
    }

    #[test]
    fn the_question_of_a_model_says_so_before_its_options() {
        let form = OpenQuestion {
            question: "Delete it?".to_string(),
            options: vec!["Yes".to_string(), "No".to_string()],
            fields: 1,
            document: "plan.yml".to_string(),
            by_model: true,
            ..Default::default()
        };
        let asks = SelectedQuestion {
            form: Some(form),
            waits_s: Some(200.0),
            answered: None,
            command: Some(answer_command("1a2b3c4d-5e6f")),
        };
        let author = "a model wrote this question, in plan.yml";
        let wanted = [
            "Delete it?",
            author,
            "1 Yes   2 No",
            "waits for you 3m20s · cof answer 1a2b3c4d",
        ];
        assert_eq!(asks.sentences(), wanted);
        assert_eq!(asks.fields()[1], ("Author", author.to_string()));
    }

    #[test]
    fn an_answered_question_has_where_its_answer_came_from() {
        let meta = json!({
            "params_rendered": {"question": "Delete it?", "options": ["yes", "no"]},
            "question": {"id": "1a2b3c4d-5e6f/1", "asked_at": "t", "answered_at": "t",
                "from": "cof answer", "waited_ms": 200_000}
        });
        let waits = Waits::default();
        let answered = SelectedQuestion::new("prime.go", &meta, &waits, Some("1a2b3c4d-5e6f"));
        let answered = answered.unwrap();
        let wanted = ["Delete it?", "answered with cof answer after 3m20s"];
        assert_eq!(answered.sentences(), wanted);
        let names = answered.fields().into_iter().map(|(name, _)| name);
        assert_eq!(Vec::from_iter(names), ["Asked", "Answered"]);
    }
}
