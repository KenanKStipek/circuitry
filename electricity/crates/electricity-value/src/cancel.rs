//! `CancellationToken`: the first-signal-wins token tree DESIGN.md
//! §6.5/§6.9 describes -- a real, self-contained implementation, not a
//! stub: it has no `Program`/`Store` dependency, so there is nothing
//! here that can't be finished correctly on its own.
//!
//! A root token has no parent; [`CancellationToken::child`] makes a new
//! token whose [`CancellationToken::is_set`]/[`CancellationToken::signum`]
//! also see the parent's own cancellation (so a run-wide SIGINT cancels
//! every tree branch's token too), while its own
//! [`CancellationToken::request`] only ever sets *its own* flag, never
//! the parent's or a sibling's -- the asymmetry a tree needs: cancelling
//! a branch must not cancel the run, but cancelling the run must cancel
//! every branch.
//!
//! `Send + Sync` (PR #432): the
//! signal handler cancels a run from a dedicated signal-handling task or
//! thread, not from inside the single VM task that's blocked on a tool
//! call or a `finally:` -- the two must be able to share a token across
//! that boundary. Backed by `Arc`/`AtomicI32` rather than `Rc`/`Cell`
//! (which an earlier version of this file used, single-threaded only)
//! so a `Clone` stays cheap while the token itself is safely shared.
//!
//! That thread can get its turn late on a busy computer. So the signal's own
//! handler already calls [`CancellationToken::mark`], and everything that asks
//! the token sees the signal from then on (#1147). The thread's
//! [`CancellationToken::request`] wakes what waits, and tells a first signal
//! from a second one.
//!
//! A run with a limit (`runtime.limits`, #1170) has a child of that token,
//! [`CancellationToken::with_limit`], which is also set once the limit is
//! reached. Such a stop has no signal: [`CancellationToken::signum`] stays
//! `None`, and [`CancellationToken::limit_error`] says what the run ends with.

use std::fmt::Debug;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::Poll;
use std::time::Duration;
use tokio::sync::Notify;

/// What stops a run besides a signal: `electricity::run_limits::LimitWatch`.
pub trait RunLimit: Debug + Send + Sync {
    /// What the run ends with once a limit is reached, `None` before that.
    /// Looks at the clock itself.
    fn error(&self) -> Option<String>;
    /// The time that is left, `None` without a limit on the time.
    fn remaining(&self) -> Option<Duration>;
}

/// `0` means "unset" -- every real signal number (`SIGINT` 2, `SIGTERM`
/// 15, `SIGHUP` 1) is positive, so it can never collide with the sentinel.
const UNSET: i32 = 0;

const SIGHUP: i32 = 1;
const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;

/// The shortest that a wait for a limit takes: while the run waits for a person, the
/// time that is left doesn't change.
const SHORTEST_WAIT: Duration = Duration::from_millis(50);

/// What the first hangup has decided: nothing yet, that the run outlives it, or
/// that it stops the run.
const UNDECIDED: u8 = 0;
const OUTLIVED: u8 = 1;
const STOPS: u8 = 2;

#[derive(Debug)]
struct Inner {
    signum: AtomicI32,
    /// Whether somebody called [`CancellationToken::request`]: a `signum` alone
    /// can be from [`CancellationToken::mark`].
    requested: AtomicBool,
    limit: Option<Arc<dyn RunLimit>>,
    notify: Notify,
    /// How many questions wait for a person.
    questions: AtomicUsize,
    /// How many answers are written in an editor on the run's terminal.
    editors: AtomicUsize,
    /// See [`CancellationToken::outlives_hangup`].
    hangup: AtomicU8,
    /// How many questions are in `last_words`, for a signal's handler.
    outliving: AtomicUsize,
    /// What to say of each open question that outlives this process.
    last_words: Mutex<Vec<(usize, String)>>,
}

impl Inner {
    fn unset(limit: Option<Arc<dyn RunLimit>>) -> Arc<Self> {
        Arc::new(Inner {
            signum: AtomicI32::new(UNSET),
            requested: AtomicBool::new(false),
            limit,
            notify: Notify::new(),
            questions: AtomicUsize::new(0),
            editors: AtomicUsize::new(0),
            hangup: AtomicU8::new(UNDECIDED),
            outliving: AtomicUsize::new(0),
            last_words: Mutex::default(),
        })
    }

    fn is_set(&self) -> bool {
        self.signum.load(Ordering::SeqCst) != UNSET || self.limit_error().is_some()
    }

    fn limit_error(&self) -> Option<String> {
        self.limit.as_ref()?.error()
    }

    fn words(&self) -> std::sync::MutexGuard<'_, Vec<(usize, String)>> {
        self.last_words
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn outlives_no_more(&self, words: &mut Vec<(usize, String)>, question: usize) {
        words.retain(|(other, _)| *other != question);
        self.outliving.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A cancellation flag, shareable across threads and tasks, with an
/// optional parent.
#[derive(Clone, Debug)]
pub struct CancellationToken {
    inner: Arc<Inner>,
    parent: Option<Arc<CancellationToken>>,
}

const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<CancellationToken>();
};

impl Default for CancellationToken {
    fn default() -> Self {
        Self::new()
    }
}

impl CancellationToken {
    /// A fresh, unset root token.
    pub fn new() -> Self {
        CancellationToken {
            inner: Inner::unset(None),
            parent: None,
        }
    }

    /// Requests cancellation with *signum*. Returns `true` exactly when
    /// this was the first `request` of *this token's own* (DESIGN's
    /// "first signal wins" rule, issue #431's `request(signum) -> first?`),
    /// whether or not a [`mark`](Self::mark) had set the flag before it
    /// -- a second call, with the same or a different signum, returns
    /// `false` and leaves the original signum in place. Setting an
    /// ancestor's flag separately (a run-wide SIGINT after a branch was
    /// already cancelled on its own) is a distinct, independent "first"
    /// for that ancestor's own token. Safe to call from any thread,
    /// including one that doesn't hold a Tokio runtime at all. A signal that isn't
    /// for the run ([`leaves_alone`](Self::leaves_alone)) requests nothing.
    pub fn request(&self, signum: i32) -> bool {
        if self.leaves_alone(signum) {
            return false;
        }
        self.set(signum);
        let first = !self.inner.requested.swap(true, Ordering::SeqCst);
        if first {
            self.inner.notify.notify_waiters();
        }
        first
    }

    /// The part of [`request`](Self::request) that a signal's handler may do:
    /// from here on [`is_set`](Self::is_set) and [`signum`](Self::signum) tell
    /// of *signum*, unless there was one before. It wakes nobody, and the
    /// `request` that follows for the same signal does. One that puts the run aside
    /// marks nothing: no `finally:` may begin then.
    pub fn mark(&self, signum: i32) {
        if !self.leaves_alone(signum) && !self.puts_aside(signum) {
            self.set(signum);
        }
    }

    fn set(&self, signum: i32) {
        let signal = &self.inner.signum;
        let _ = signal.compare_exchange(UNSET, signum, Ordering::SeqCst, Ordering::SeqCst);
    }

    /// While a question is open, until what this gives is dropped: whoever closes
    /// the terminal meanwhile can still answer it from another one, so a hangup
    /// doesn't stop the run. Under Windows it does: the system ends every program of
    /// a console that closes, and all that is left is the time to save the run.
    pub fn waiting_for_a_person(&self) -> WaitingForAPerson {
        let run = self.of_run();
        run.questions.fetch_add(1, Ordering::SeqCst);
        WaitingForAPerson { run }
    }

    /// While an editor has the run's terminal, until what this gives is dropped: a
    /// Ctrl-C there is for the editor, and doesn't stop the run.
    pub fn with_an_editor(&self) -> WithAnEditor {
        let run = self.of_run();
        run.editors.fetch_add(1, Ordering::SeqCst);
        WithAnEditor { run }
    }

    /// Around *open*, in which others begin to see a question that outlives this process,
    /// because the state of the run is saved beside it: until what this gives is dropped,
    /// the run can be put aside, and *last_words* say so then. A signal that comes during
    /// *open* waits on its own thread until the question is there. So *open* neither waits
    /// for anything, nor asks for this again.
    ///
    /// # Errors
    ///
    /// Those of *open*: there is no question then.
    pub fn opening_a_question<T, E>(
        &self,
        last_words: String,
        open: impl FnOnce() -> Result<T, E>,
    ) -> Result<(T, CanBePutAside), E> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let run = self.of_run();
        let question = NEXT.fetch_add(1, Ordering::SeqCst);
        let mut words = run.words();
        words.push((question, last_words));
        run.outliving.fetch_add(1, Ordering::SeqCst);
        let opened = open();
        if opened.is_err() {
            run.outlives_no_more(&mut words, question);
        }
        drop(words);
        Ok((opened?, CanBePutAside { run, question }))
    }

    /// Whether *signum* ends this process, and not the run: the computer shuts down
    /// while a question is open that can be answered later (#1052). Under Windows a
    /// console that closes ends it, too.
    fn puts_aside(&self, signum: i32) -> bool {
        (signum == SIGTERM || (cfg!(windows) && signum == SIGHUP))
            && self.inner.outliving.load(Ordering::SeqCst) > 0
            && self.inner.signum.load(Ordering::SeqCst) == UNSET
    }

    /// Whether a step's program with this *exit_code* can have been ended by a computer
    /// that shuts down. That ends every program, and one can get its signal before this
    /// process does. Then its step was cut off, and hasn't failed: a run that goes on
    /// begins it again. So whoever asks this waits a moment for the signal that puts the
    /// run aside (`core/cancellation.py::CancellationToken.wait_for_shutdown`).
    pub fn may_be_shutdown(&self, exit_code: i32) -> bool {
        const SIGKILL: i32 = 9;
        let of_shell = exit_code - 128;
        let ended_by = if exit_code < 0 { -exit_code } else { of_shell };
        let run = CancellationToken {
            inner: self.of_run(),
            parent: None,
        };
        matches!(ended_by, SIGKILL | SIGTERM) && run.puts_aside(SIGTERM)
    }

    /// If *signum* puts the run aside, *end* has to end this process, and gets what
    /// there is to say. Meanwhile no question closes: whoever wants to waits here for
    /// the end. Returns if the signal is one for the run.
    pub fn put_aside(&self, signum: i32, end: impl FnOnce(&str)) {
        let last_words = self.inner.words();
        if self.puts_aside(signum) && !last_words.is_empty() {
            end(&last_words
                .iter()
                .map(|(_, it)| it.as_str())
                .collect::<String>());
        }
    }

    fn of_run(&self) -> Arc<Inner> {
        let mut root = self;
        while let Some(parent) = &root.parent {
            root = parent;
        }
        Arc::clone(&root.inner)
    }

    /// Whether *signum* changes nothing for the run: a hangup that it outlives, or a
    /// Ctrl-C while an editor has the terminal, which sends it to every program in
    /// front. Once the run is being stopped, it is a second signal, as always.
    pub fn leaves_alone(&self, signum: i32) -> bool {
        match signum {
            SIGHUP => self.outlives_hangup(),
            SIGINT => {
                let has_editor = self.inner.editors.load(Ordering::SeqCst) > 0;
                has_editor && self.inner.signum.load(Ordering::SeqCst) == UNSET
            }
            _ => false,
        }
    }

    /// Whether a hangup leaves the run alone, which the first one decides. A
    /// terminal closes once, but can tell so twice, and two threads act on each
    /// time: the question can have its answer in between.
    fn outlives_hangup(&self) -> bool {
        let is_open = cfg!(unix) && self.inner.questions.load(Ordering::SeqCst) > 0;
        let decision = if is_open { OUTLIVED } else { STOPS };
        let (hangup, order) = (&self.inner.hangup, Ordering::SeqCst);
        let earlier = hangup.compare_exchange(UNDECIDED, decision, order, order);
        earlier.map_or_else(|earlier| earlier == OUTLIVED, |_| is_open)
    }

    /// `true` once this token or any ancestor has been [`request`]ed, or its
    /// run has reached a limit.
    pub fn is_set(&self) -> bool {
        self.inner.is_set() || self.parent.as_ref().is_some_and(|parent| parent.is_set())
    }

    /// The first signal this token (or, failing that, the nearest
    /// cancelled ancestor) was [`request`]ed with.
    pub fn signum(&self) -> Option<i32> {
        let own = self.inner.signum.load(Ordering::SeqCst);
        if own != UNSET {
            return Some(own);
        }
        self.parent.as_ref().and_then(|parent| parent.signum())
    }

    /// Whether a signal has come. Where a step's own failure may stand beside
    /// a limit that is reached, this is what counts and not [`is_set`]: the
    /// next step asks for the limit, and without one the run's work is done.
    pub fn is_signalled(&self) -> bool {
        self.signum().is_some()
    }

    /// Whether the next step of a list doesn't begin. *done* says that the run has
    /// come to the step that it ends after (`--until`): no limit counts then.
    pub fn stops_before_next(&self, done: bool) -> bool {
        self.is_signalled() || (!done && self.is_set())
    }

    /// What the run says that its limit has stopped, or `None`: no limit is
    /// reached, or a signal came as well, which is what the run then ends with.
    pub fn limit_error(&self) -> Option<String> {
        if self.is_signalled() {
            return None;
        }
        self.inner
            .limit_error()
            .or_else(|| self.parent.as_ref().and_then(|parent| parent.limit_error()))
    }

    /// Wakes what waits after a step has taken the run to a limit. (For the
    /// time, [`cancelled`](Self::cancelled) has a timer.)
    pub fn wake(&self) {
        self.inner.notify.notify_waiters();
    }

    /// A [`child`](Self::child) for a run that *limit* stops as well.
    pub fn with_limit(&self, limit: Arc<dyn RunLimit>) -> CancellationToken {
        self.child_with(Some(limit))
    }

    /// A new, independently-cancellable child token whose own
    /// [`is_set`]/[`signum`] also see *self*'s cancellation.
    pub fn child(&self) -> CancellationToken {
        self.child_with(None)
    }

    fn child_with(&self, limit: Option<Arc<dyn RunLimit>>) -> CancellationToken {
        CancellationToken {
            inner: Inner::unset(limit),
            parent: Some(Arc::new(self.clone())),
        }
    }

    /// Resolves once this token or any ancestor is [`request`]ed --
    /// never misses a `request()` that already happened before this
    /// call started (checked, then listened for, then re-checked: the
    /// standard `tokio::sync::Notify` idiom for a level-triggered flag,
    /// not an edge-triggered event a notification before `.await` could
    /// lose), including one from a different thread than the one
    /// awaiting this future. A VM loop selects on this future beside
    /// whatever it's actually waiting on (a tool call, a tree branch) to
    /// react to cancellation promptly instead of polling [`is_set`] in a
    /// loop. A [`mark`](Self::mark) alone doesn't wake it, but every poll sees
    /// it: listed first in a `biased` select, it wins over a timer that is due.
    pub fn cancelled(&self) -> impl Future<Output = ()> + Send + '_ {
        self.cancelled_boxed()
    }

    fn cancelled_boxed(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            match &self.parent {
                Some(parent) => {
                    tokio::select! {
                        () = self.wait_own() => {}
                        () = parent.cancelled_boxed() => {}
                    }
                }
                None => self.wait_own().await,
            }
        })
    }

    /// Resolves once *this token's own* flag (not an ancestor's) is set, or
    /// its limit is reached.
    async fn wait_own(&self) {
        loop {
            if self.inner.is_set() {
                return;
            }
            // Registered *before* the re-check below: a `request()`
            // landing between the check above and this line still wakes
            // `notified`, since `Notify::notify_waiters` only has to
            // reach futures already created (not yet polled is fine) by
            // the time it runs.
            let notified = self.inner.notify.notified();
            if self.inner.is_set() {
                return;
            }
            tokio::pin!(notified);
            let left = self
                .inner
                .limit
                .as_ref()
                .and_then(|limit| limit.remaining());
            let mut time_is_over =
                left.map(|left| Box::pin(tokio::time::sleep(left.max(SHORTEST_WAIT))));
            std::future::poll_fn(|cx| {
                if self.inner.is_set() {
                    return Poll::Ready(());
                }
                if let Some(timer) = &mut time_is_over {
                    if timer.as_mut().poll(cx).is_ready() {
                        return Poll::Ready(());
                    }
                }
                notified.as_mut().poll(cx)
            })
            .await;
        }
    }
}

/// A question is open: [`CancellationToken::waiting_for_a_person`].
#[derive(Debug)]
pub struct WaitingForAPerson {
    run: Arc<Inner>,
}

impl Drop for WaitingForAPerson {
    fn drop(&mut self) {
        self.run.questions.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A question outlives this process: [`CancellationToken::opening_a_question`].
#[derive(Debug)]
pub struct CanBePutAside {
    run: Arc<Inner>,
    question: usize,
}

impl Drop for CanBePutAside {
    fn drop(&mut self) {
        self.run
            .outlives_no_more(&mut self.run.words(), self.question);
    }
}

/// An editor has the terminal: [`CancellationToken::with_an_editor`].
#[derive(Debug)]
pub struct WithAnEditor {
    run: Arc<Inner>,
}

impl Drop for WithAnEditor {
    fn drop(&mut self) {
        self.run.editors.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_shutdown_puts_a_run_aside_only_while_a_question_can_wait() {
        let run = CancellationToken::new();
        let said = |run: &CancellationToken| {
            let mut said = None;
            run.put_aside(SIGTERM, |words| said = Some(words.to_string()));
            said
        };
        let opens = |run: &CancellationToken, last_words: &str| {
            let opened = run.opening_a_question(last_words.to_string(), || Ok::<_, ()>(()));
            opened.unwrap().1
        };
        let first = opens(&run.child(), "a");
        let second = opens(&run, "b");
        run.mark(SIGTERM);
        assert!(!run.is_set());
        assert_eq!(said(&run).as_deref(), Some("ab"));
        // The answers come before the thread that acts on the signal has its turn.
        drop((first, second));
        assert_eq!(said(&run), None);
        assert!(run.request(SIGTERM) && run.is_set());
        // While it is being stopped, a question of its `finally:` changes nothing.
        let _late = opens(&run, "c");
        assert_eq!(said(&run), None);
        assert!(!run.request(SIGTERM));
    }

    /// Whoever sees a question finds a run that can be put aside, and what is said then is
    /// true.
    #[test]
    fn a_shutdown_while_a_question_opens_waits_until_it_is_there() {
        let run = CancellationToken::new();
        let is_there = AtomicBool::new(false);
        let ended_with = std::thread::scope(|scope| {
            let (begins, has_begun) = std::sync::mpsc::channel();
            let signals = scope.spawn({
                let (run, is_there) = (&run, &is_there);
                move || {
                    has_begun.recv().unwrap();
                    let mut found = None;
                    run.put_aside(SIGTERM, |words| {
                        found = Some((words.to_string(), is_there.load(Ordering::SeqCst)));
                    });
                    found
                }
            });
            let opened = run.opening_a_question("a".to_string(), || {
                run.mark(SIGTERM);
                begins.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(50));
                is_there.store(true, Ordering::SeqCst);
                Ok::<_, ()>(())
            });
            assert!(!run.is_set());
            (signals.join().unwrap(), opened.is_ok())
        });
        assert_eq!(ended_with, (Some(("a".to_string(), true)), true));
    }

    #[test]
    fn a_shutdown_stops_a_run_whose_question_could_not_be_opened() {
        let run = CancellationToken::new();
        let opened = run.opening_a_question("a".to_string(), || {
            run.mark(SIGTERM);
            Err::<(), _>("the disk is full")
        });
        assert_eq!(opened.unwrap_err(), "the disk is full");
        run.put_aside(SIGTERM, |_| panic!("there is no question"));
        assert!(run.request(SIGTERM));
    }

    #[test]
    fn an_interrupt_ends_a_run_that_could_be_put_aside() {
        let run = CancellationToken::new();
        let _open = run.opening_a_question("a".to_string(), || Ok::<_, ()>(()));
        run.mark(SIGINT);
        assert_eq!(run.signum(), Some(SIGINT));
    }

    #[cfg(unix)]
    #[test]
    fn a_run_outlives_the_hangup_that_comes_while_a_question_is_open() {
        const SIGTERM: i32 = 15;
        let run = CancellationToken::new();
        let open = run.child().waiting_for_a_person();
        run.mark(SIGHUP);
        // The answer comes before the thread that acts on the signal has its turn.
        drop(open);
        assert!(!run.request(SIGHUP));
        // The terminal says it once more.
        run.mark(SIGHUP);
        assert!(!run.request(SIGHUP) && !run.is_set());
        assert!(run.request(SIGTERM));
        assert_eq!(run.signum(), Some(SIGTERM));
    }

    #[test]
    fn a_hangup_before_or_after_a_question_stops_the_run() {
        let before = CancellationToken::new();
        before.mark(SIGHUP);
        let _open = before.waiting_for_a_person();
        assert!(before.request(SIGHUP));
        let after = CancellationToken::new();
        drop(after.waiting_for_a_person());
        assert!(after.request(SIGHUP));
        assert_eq!(after.signum(), Some(SIGHUP));
    }

    #[test]
    fn an_interrupt_is_for_the_editor_while_there_is_one() {
        const SIGTERM: i32 = 15;
        let run = CancellationToken::new();
        let editor = run.child().with_an_editor();
        run.mark(SIGINT);
        assert!(!run.request(SIGINT) && !run.is_set());
        // Any other signal stops the run, and an interrupt is the second one then.
        run.mark(SIGTERM);
        assert!(!run.leaves_alone(SIGINT));
        assert!(run.request(SIGTERM) && !run.request(SIGINT));
        drop(editor);

        let run = CancellationToken::new();
        drop(run.with_an_editor());
        assert!(run.request(SIGINT));
    }

    #[test]
    fn a_fresh_token_is_not_set() {
        let token = CancellationToken::new();
        assert!(!token.is_set());
        assert_eq!(token.signum(), None);
    }

    #[test]
    fn the_first_request_wins() {
        let token = CancellationToken::new();
        assert!(token.request(2));
        assert!(!token.request(15));
        assert_eq!(token.signum(), Some(2));
        assert!(token.is_set());
    }

    #[test]
    fn a_childs_own_cancellation_does_not_reach_the_parent() {
        let parent = CancellationToken::new();
        let child = parent.child();
        assert!(child.request(2));
        assert!(child.is_set());
        assert!(!parent.is_set());
    }

    #[test]
    fn a_parents_cancellation_is_visible_to_every_child() {
        let parent = CancellationToken::new();
        let child = parent.child();
        let grandchild = child.child();
        assert!(parent.request(15));
        assert!(child.is_set());
        assert!(grandchild.is_set());
        assert_eq!(grandchild.signum(), Some(15));
    }

    #[test]
    fn a_token_cancelled_from_another_thread_is_seen_on_this_one() {
        let token = CancellationToken::new();
        let moved = token.clone();
        let handle = std::thread::spawn(move || {
            moved.request(2);
        });
        handle.join().unwrap();
        assert!(token.is_set());
        assert_eq!(token.signum(), Some(2));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cancelled_does_not_miss_a_request_already_made_before_the_await_started() {
        let token = CancellationToken::new();
        token.request(2);
        // If this were edge-triggered (a plain `Notify::notified()` with
        // no "already set?" check), a request with no one yet awaiting
        // `cancelled()` would be lost and this would hang; the timeout
        // turns that hang into a failing test instead of a wedged suite.
        tokio::time::timeout(Duration::from_millis(200), token.cancelled())
            .await
            .expect("cancelled() must resolve immediately for an already-cancelled token");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cancelled_wakes_up_on_a_request_from_a_real_os_thread() {
        let token = CancellationToken::new();
        let waiter = token.clone();
        let awaited = tokio::spawn(async move { waiter.cancelled().await });

        let requester = token.clone();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            requester.request(2);
        });

        tokio::time::timeout(Duration::from_secs(30), awaited)
            .await
            .expect("cancelled() must wake once another thread calls request()")
            .unwrap();
        thread.join().unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_childs_cancelled_wakes_when_only_the_parent_is_requested() {
        let parent = CancellationToken::new();
        let child = parent.child();
        let waiter = child.clone();
        let awaited = tokio::spawn(async move { waiter.cancelled().await });

        let requester = parent.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            requester.request(15);
        });

        tokio::time::timeout(Duration::from_secs(30), awaited)
            .await
            .expect("a child's cancelled() must wake when its parent is requested")
            .unwrap();
    }

    #[test]
    fn a_mark_is_seen_at_once_by_the_token_and_its_children() {
        let token = CancellationToken::new();
        let child = token.child();
        token.mark(15);
        assert!(token.is_set() && child.is_set());
        assert_eq!(child.signum(), Some(15));
        token.mark(2);
        assert_eq!(token.signum(), Some(15));
    }

    /// The handler and the thread both tell of the one signal.
    #[test]
    fn a_signal_that_was_marked_counts_once() {
        let token = CancellationToken::new();
        token.mark(15);
        assert!(token.request(15));
        token.mark(15);
        assert!(!token.request(15));
    }

    #[tokio::test]
    async fn a_mark_wins_over_a_timer_that_is_due() {
        let token = CancellationToken::new();
        let child = token.child();
        let marker = token.clone();
        let mark = async move {
            tokio::time::sleep(Duration::from_millis(5)).await;
            marker.mark(2);
            std::future::pending::<()>().await;
        };
        let cancelled = async {
            tokio::select! {
                biased;
                () = child.cancelled() => true,
                () = tokio::time::sleep(Duration::from_millis(10)) => false,
            }
        };
        // In this order: both timers can be due at once, and the mark comes first then.
        tokio::select! {
            biased;
            () = mark => unreachable!(),
            cancelled = cancelled => assert!(cancelled),
        }
    }

    #[tokio::test]
    async fn a_request_after_a_mark_wakes_what_waits() {
        let token = CancellationToken::new();
        let waiting = token.clone();
        let waiter = tokio::spawn(async move { waiting.cancelled().await });
        tokio::task::yield_now().await;
        token.mark(2);
        assert!(token.request(2));
        waiter.await.unwrap();
    }

    /// A limit that the test itself reaches.
    #[derive(Debug, Default)]
    struct TestLimit {
        reached: AtomicBool,
        remaining: Option<Duration>,
    }

    impl RunLimit for TestLimit {
        fn error(&self) -> Option<String> {
            let is_reached = self.reached.load(Ordering::SeqCst);
            is_reached.then(|| "over".to_string())
        }

        fn remaining(&self) -> Option<Duration> {
            self.remaining
        }
    }

    #[test]
    fn a_limit_stops_its_own_run_and_everything_in_it() {
        let limit = Arc::new(TestLimit::default());
        let process = CancellationToken::new();
        let run = process.with_limit(limit.clone());
        let branch = run.child();
        assert!(!branch.is_set() && branch.limit_error().is_none());
        limit.reached.store(true, Ordering::SeqCst);
        assert!(branch.is_set() && !branch.is_signalled());
        assert_eq!(branch.limit_error().as_deref(), Some("over"));
        assert!(branch.stops_before_next(false) && !branch.stops_before_next(true));
        assert!(!process.is_set());
    }

    #[test]
    fn a_signal_after_the_limit_is_what_counts() {
        let limit = Arc::new(TestLimit::default());
        limit.reached.store(true, Ordering::SeqCst);
        let process = CancellationToken::new();
        let run = process.with_limit(limit);
        assert!(process.request(15));
        assert_eq!((run.signum(), run.limit_error()), (Some(15), None));
        assert!(run.stops_before_next(true));
    }

    /// The branch waits for a tool, and another step takes the run to its limit.
    #[tokio::test]
    async fn a_limit_that_a_step_reaches_wakes_what_waits() {
        let limit = Arc::new(TestLimit::default());
        let run = CancellationToken::new().with_limit(limit.clone());
        let branch = run.child();
        let waiter = tokio::spawn(async move { branch.cancelled().await });
        tokio::task::yield_now().await;
        assert!(!waiter.is_finished());
        limit.reached.store(true, Ordering::SeqCst);
        run.wake();
        tokio::time::timeout(Duration::from_secs(30), waiter)
            .await
            .expect("wake() must wake a child's cancelled()")
            .unwrap();
    }

    /// Nobody wakes it: `cancelled()` has a timer of its own.
    #[tokio::test]
    async fn a_limit_on_the_time_wakes_what_waits() {
        #[derive(Debug)]
        struct Until(std::time::Instant);
        impl RunLimit for Until {
            fn error(&self) -> Option<String> {
                (self.remaining() == Some(Duration::ZERO)).then(String::new)
            }
            fn remaining(&self) -> Option<Duration> {
                Some(self.0.saturating_duration_since(std::time::Instant::now()))
            }
        }
        let ends = std::time::Instant::now() + Duration::from_millis(20);
        let run = CancellationToken::new().with_limit(Arc::new(Until(ends)));
        let branch = run.child();
        tokio::time::timeout(Duration::from_secs(30), branch.cancelled())
            .await
            .expect("cancelled() must resolve when the time is over");
        assert!(branch.is_set());
    }
}
