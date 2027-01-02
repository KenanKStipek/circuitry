//! `RunRequest`/`RunResult`: the shapes `run_orchestration`
//! (issue #431's run-wiring steps 4-19) takes and returns, once it
//! replaces this crate's current preview-refusal [`crate::run_orchestration`].
//! Both types are this crate's final public shape for them;
//! neither is wired into anything yet.

use crate::from_step::StepRange;
use crate::paused_run::WaitingRun;
pub use electricity_compiler::DocumentText;
use electricity_config::run_limits::LimitKind;
use electricity_value::{CancellationToken, Dict, Value};
use std::path::PathBuf;

/// Everything `electricity <config.json> <doc> ...` parses off its
/// command line, bundled for `run_orchestration` the way `cli/app.py`
/// bundles its own `RunRequest` (issue #431's CLI section) -- one value
/// `electricity-cli`'s `main` builds once and passes through, rather
/// than every flag becoming its own function parameter.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunRequest {
    /// `None` for `electricity run` with no `--config` (issue #728) --
    /// this is the CLI flag's own raw value, not the config file
    /// discovery actually resolved (`--events`' own `run_start.config`
    /// mirrors `cli/runtime_shim.py::run`'s own `req.config_path.name
    /// if req.config_path is not None else None`, which is likewise
    /// the raw `--config` flag, never the resolved file). Always
    /// `Some` for the legacy `electricity <config.json> <doc>` form
    /// (its first positional).
    pub config_path: Option<PathBuf>,
    pub orchestration_path: PathBuf,
    /// `--as` (#1130): the text to run instead of the file at
    /// *orchestration_path*, which it stands for. That file isn't read, and
    /// needn't be there; its folder does.
    pub text: Option<DocumentText>,
    /// `-e key=value`, in command-line order ([`crate::parse_inputs`]'s
    /// own output).
    pub inputs: indexmap::IndexMap<String, String>,
    /// `--out <path>` -- `None` prints the state to stdout instead
    /// (issue #431's "CLI output" decision).
    pub out_path: Option<PathBuf>,
    /// `--pretty` -- sorted keys, 2-space indent, vs. plain insertion-
    /// order `json.dumps` (`core/saved_state.py::dumps_saved_state`).
    pub pretty: bool,
    pub live_state_path: Option<PathBuf>,
    pub events_path: Option<PathBuf>,
    /// `--profile <path>` (issue #495) -- an explicit path
    /// only (DESIGN §1, §6.11: no name discovery, no
    /// `--profile-from-state`).
    pub profile_path: Option<PathBuf>,
    /// `--allow-capabilities a,b` (issue #728), already split and
    /// trimmed -- threaded into `runtime_config["_capability_allow"]`
    /// (`electricity_config::allowlist::capability_allow`) exactly as
    /// `cof run`'s own `RunRequest.allow_capabilities` is. Has no
    /// observable effect on any document electricity runs today (that
    /// module's own doc comment) -- ported for parity with `cof run`,
    /// not because electricity's own capability-consent gate needs it
    /// yet.
    pub allow_capabilities: Vec<String>,
    /// `--adapter <name>` (issue #728) -- this run's default adapter,
    /// ranked above a loaded `--profile`/the orchestration's own
    /// `adapter:`/the config's `default_adapter`, exactly as `cof
    /// run`'s own `--adapter`/`RunRequest.adapter_override` ranks
    /// (`cli` tier, `cli/effective_settings.py::
    /// resolve_effective_settings`).
    pub adapter_override: Option<String>,
    /// `--model <name>` (issue #1178) -- this run's default model, ranked
    /// as `--adapter` is (`RunRequest.model_override`). A step that names
    /// its own model keeps it.
    pub model_override: Option<String>,
    /// `--label TEXT` (#752, `run` only) -- literal text, never
    /// rendered, that wins over the document's own top-level `name:`
    /// template. Cleaned the same way either way
    /// (`crate::label::clean_label`) before it reaches `--events`'
    /// `run_start` or `runtime.last_run.label`, exactly as `cof run`'s
    /// own `RunRequest.label_override` does. `None` for the legacy
    /// `electricity <config.json> <doc>` form, which has no `--label`
    /// of its own.
    pub label_override: Option<String>,
    /// Warnings from resolving this run's own config, before
    /// `RunRequest` even existed (issue #728's config-discovery
    /// branch: a discovered-but-skipped project config's one line,
    /// `electricity::config_error_for_run`'s own return value) --
    /// seeded into `RunResult.warnings` ahead of anything this run
    /// itself adds, exactly as `cli/runtime_shim.py::run`'s own
    /// `warnings.extend(cfg.resolution_warnings())` runs ahead of
    /// every other `warnings.extend` call there. Always empty for the
    /// legacy explicit-`<config.json>` form, which never discovers
    /// anything to warn about.
    pub config_warnings: Vec<String>,
    /// `true` for a CLI-driven run (`ToolCall::armed`'s own doc
    /// comment, `electricity_tools::ToolCall`) -- a run option on
    /// *this* struct, not a literal `run_orchestration` hard-codes,
    /// so an embedding caller that isn't
    /// `electricity-cli` can pass `false`. `electricity-cli`'s own
    /// `main` always passes `true`: this crate has no embedding
    /// caller of its own yet (M1-A).
    pub armed: bool,
    /// `--state <path>` (issue #727) -- the whole saved state this run
    /// seeds its store from (every top-level key, not just `input`),
    /// relinking a `last` alias the same way [`electricity_vm::
    /// hydrate_resumed_state`] does for any loaded JSON object. `None`
    /// seeds the ordinary way ([`state::seed_state`]'s own `-e`-only
    /// seed).
    pub state_path: Option<PathBuf>,
    /// `--resume` (issue #727) -- with [`RunRequest::state_path`], a
    /// named effect whose saved node already finished without error is
    /// skipped and reused; every effect-type container's own partial-
    /// continue rule (a loop's first unfinished pass, a conditional's
    /// saved branch, a `use` with `runtime.state.record_children`)
    /// follows from there. Ignored with no `state_path` (cof's own
    /// `--resume last`/`--resume <run-id>` modes are out of scope for
    /// issue #727 -- they need a persistence/stash lookup, and
    /// `runtime.persistence` itself stays refused on electricity).
    pub resume: bool,
    /// `--resume` with no explicit `--out` of its own (issue #727,
    /// DESIGN.md §6.8) -- the `--state` file itself, named by the CLI
    /// layer so this crate never has to re-derive it from `resume`/
    /// `state_path` alone. Ranked *below* a loaded `--profile`'s own
    /// `out:` and *above* writing nothing at all (`cli/effective_
    /// settings.py::resolve_effective_settings`'s own `cli > profile >
    /// resume source > default` order) -- [`RunRequest::out_path`]
    /// itself is the `cli` tier and always outranks this field.
    pub resume_default_out: Option<PathBuf>,
    /// `--force` (issue #727) -- with `resume`, continue even though
    /// *orchestration_path*'s own content changed since the saved run
    /// (`runtime.last_run.document_hash` mismatch) or it carries no
    /// recorded hash at all.
    pub force: bool,
    /// `--from`, `--set` and `--until` (#1106). The first two start from the
    /// state at [`RunRequest::state_path`]; `resume` is off then.
    pub steps: StepRange,
    /// `--max-time`, `--max-tokens` and `--max-cost` (#1170), by the keys of
    /// `runtime.limits`. The smallest of these, the document's and the config's
    /// counts.
    pub limits: Dict,
    /// `--answers`: what the questions of `ask` steps are answered with, by the
    /// paths of the steps ([`electricity_ask::Answers`]).
    pub answers: Option<Dict>,
    /// `--no-ask`: the other questions take their defaults, and a run with one
    /// that has none doesn't start. So it is for whoever can't ask a person.
    /// Without it, each takes a line of this process's stdin, and after the last
    /// one waits for a person.
    pub no_ask: bool,
    /// What repeats this run, as `last-run.json` has it, for the folder in which
    /// its questions wait ([`electricity_ask::folder`]).
    pub arguments: Option<Dict>,
    /// The run that has died while a question was open, and that this one goes on
    /// with: its state is at [`RunRequest::state_path`], and `resume` is set. Its
    /// folder is that of this run from right before the first step.
    pub goes_on_with: Option<WaitingRun>,
}

/// `run_orchestration`'s own result -- success and failure both carry a
/// `state`, matching `cof run`'s own "`--out` is written on success *and*
/// failure" rule (issue #431's run-wiring step 20); `state` is `None`
/// only for a failure before any state exists at all (a config error,
/// step 1, or a bad `-e`, step 2 -- `cof run`'s own "A config error exits
/// 1 ... and writes no `--out`").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunResult {
    pub ok: bool,
    /// Where the caller writes the state (`electricity-cli`'s own `main`):
    /// `--out`, or else a loaded profile's own `out:` (issue #495), or else
    /// the file that a `--resume` took it from. `None` for a run that never
    /// began.
    pub out_path: Option<PathBuf>,
    /// The final saved state (`core/saved_state.py`'s own shape) --
    /// present whenever `--out`/stdout would have written one.
    pub state: Option<Value>,
    /// `None` on success; Circuitry's own exact failure text otherwise
    /// (a check failure, a run-time error, or the interrupt text --
    /// `Interrupted (Ctrl-C/SIGINT)`/`(SIGTERM)`/`(SIGHUP)`).
    pub error: Option<String>,
    /// `Warning: ...` lines (stderr, and the failure-JSON `warnings`
    /// field on stdout when stdout isn't a terminal).
    pub warnings: Vec<String>,
    /// The signal that ended the run, if any (SIGINT/SIGTERM/SIGHUP) --
    /// `--events`'s own `run_end.signal` and the process exit code
    /// (130/143/129) both come from this.
    pub signal: Option<Signal>,
    /// The limit of `runtime.limits` that stopped the run (#1170): exit code
    /// 124, and `--events`'s own `run_end.limit`. `None` if a signal came too.
    pub limit: Option<LimitKind>,
    /// `true` only for `--resume`'s own document-hash refusal (no
    /// recorded hash, or the document changed) -- `cli/app.py::
    /// _resolve_resume_state` raises that one entirely in the CLI layer,
    /// before `cof run`'s own `run()` is ever called, so it never reaches
    /// `_save_last_run` either (issue #760); every other refusal here,
    /// `fail!` included, happens *inside* the equivalent of `run()` on
    /// both engines and is stashed on both the same way.
    /// `electricity-cli`'s own `--last`/`--resume last` stash write
    /// checks this and skips, matching that -- a refused resume must
    /// never overwrite the stash it just read.
    pub resume_refused: bool,
    /// Whether the run got to its first step. If not, it was refused (a wrong option, a
    /// missing input, a failed preflight, a document that isn't valid), and `out_path` is
    /// `None`: what is saved there is of an earlier run.
    pub began: bool,
}

impl RunResult {
    /// This result once nothing asks *token* any more: a signal that came after
    /// the last step, while the run's files were being written, still makes it an
    /// interrupted one. What the files say of the run's steps is true all the same.
    pub fn after_a_late_signal(mut self, token: &CancellationToken) -> Self {
        if let (true, Some(signal)) = (self.ok, crate::signal_from_token(token)) {
            self.ok = false;
            self.error = Some(signal.interrupt_text().to_string());
            self.signal = Some(signal);
        }
        self
    }
}

/// The three signals `cof run`/`electricity` treat specially (DESIGN
/// §6.5/§6.9, issue #431's Signals section).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Sigint,
    Sigterm,
    Sighup,
}

impl Signal {
    /// The process exit code `cof run`/`electricity` use for a run this
    /// signal ended (issue #431's run-wiring step 21).
    pub fn exit_code(self) -> i32 {
        match self {
            Signal::Sigint => 130,
            Signal::Sigterm => 143,
            Signal::Sighup => 129,
        }
    }

    /// `RunResult.error`'s own interrupt text.
    pub fn interrupt_text(self) -> &'static str {
        match self {
            Signal::Sigint => "Interrupted (Ctrl-C/SIGINT)",
            Signal::Sigterm => "Interrupted (SIGTERM)",
            Signal::Sighup => "Interrupted (SIGHUP)",
        }
    }

    /// `--events`'s own `run_end.signal` string (`cli/events.py`'s own
    /// `"SIGTERM"`/`"SIGHUP"`/`"SIGINT"`).
    pub fn events_name(self) -> &'static str {
        match self {
            Signal::Sigint => "SIGINT",
            Signal::Sigterm => "SIGTERM",
            Signal::Sighup => "SIGHUP",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_signal_ends_a_success_and_nothing_else() {
        let result = |ok: bool| RunResult {
            ok,
            out_path: None,
            state: Some(Value::None),
            error: (!ok).then(|| "it failed".to_string()),
            warnings: Vec::new(),
            signal: None,
            limit: None,
            resume_refused: false,
            began: true,
        };
        let token = CancellationToken::new();
        assert!(result(true).after_a_late_signal(&token).ok);

        token.mark(15);
        let late = result(true).after_a_late_signal(&token);
        assert_eq!((late.ok, late.signal), (false, Some(Signal::Sigterm)));
        assert_eq!(late.error.as_deref(), Some("Interrupted (SIGTERM)"));
        assert!(late.state.is_some());

        let failed = result(false).after_a_late_signal(&token);
        assert_eq!(failed.error.as_deref(), Some("it failed"));
        assert_eq!(failed.signal, None);
    }

    #[test]
    fn each_signal_has_its_own_exit_code() {
        assert_eq!(Signal::Sigint.exit_code(), 130);
        assert_eq!(Signal::Sigterm.exit_code(), 143);
        assert_eq!(Signal::Sighup.exit_code(), 129);
    }

    #[test]
    fn each_signal_has_its_own_interrupt_text() {
        assert_eq!(
            Signal::Sigint.interrupt_text(),
            "Interrupted (Ctrl-C/SIGINT)"
        );
        assert_eq!(Signal::Sigterm.interrupt_text(), "Interrupted (SIGTERM)");
        assert_eq!(Signal::Sighup.interrupt_text(), "Interrupted (SIGHUP)");
    }
}
