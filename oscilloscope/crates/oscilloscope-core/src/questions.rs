//! The questions of a run to a person, as its state and its events have them: which steps wait for
//! an answer, who gave the others, and how much of the time was only waiting. osi and Circuitry
//! Studio say the same because both ask here.

use std::collections::BTreeSet;

use serde_json::Value;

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
        self.id().is_some() && self.0.get("answered_at").is_none_or(Value::is_null)
    }

    pub fn asked_at(self) -> Option<&'a str> {
        self.text("asked_at")
    }

    /// Where the answer came from, once there is one: [`answered_from`] has the words.
    pub fn from(self) -> Option<&'a str> {
        self.text("from")
    }

    /// Nothing if nobody had to wait.
    pub fn waited_ms(self) -> Option<u64> {
        let waited = self.0.get("waited_ms")?.as_u64()?;
        (waited > 0).then_some(waited)
    }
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

/// From, and to if it is over: milliseconds after the start of the run.
pub type Span = (u64, Option<u64>);

/// When a question was open, and when something worked: each with the path of its step.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AskedAndWorked {
    pub asked: Vec<(String, Span)>,
    /// Only what steps do themselves, not what is around others.
    pub worked: Vec<(String, Span)>,
}

impl AskedAndWorked {
    /// The time in which a question of the whole run was open and nothing else ran.
    pub fn paused(&self) -> Paused {
        self.paused_where(|_| true)
    }

    /// The same for the step *path* and what is in it, whatever ran beside it.
    pub fn paused_in(&self, path: &str) -> Paused {
        self.paused_where(|other| {
            let rest = other.strip_prefix(path);
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        })
    }

    fn paused_where(&self, is_in: impl Fn(&str) -> bool) -> Paused {
        let spans = |steps: &[(String, Span)]| -> Vec<Span> {
            let steps = steps.iter().filter(|(path, _)| is_in(path));
            steps.map(|(_, span)| *span).collect()
        };
        let asked = spans(&self.asked);
        match asked.is_empty() {
            true => Paused::default(),
            false => only_asked(asked, spans(&self.worked)),
        }
    }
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
    fn where_an_answer_came_from_is_said_in_words() {
        assert_eq!(answered_from("terminal"), "in the terminal");
        assert_eq!(answered_from("my\nscript"), "from my script");
    }
}
