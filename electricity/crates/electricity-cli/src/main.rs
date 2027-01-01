//! `electricity` — the CLI binary. `Action::Run` drives
//! `electricity::run_orchestration` (issue #431's run-wiring steps 1-19)
//! on a current-thread Tokio runtime, arming SIGINT/SIGTERM/SIGHUP
//! cancellation for the run alone (issue #431's Signals section),
//! writes `--out` on success *and* failure, and follows `cof`'s own
//! non-TTY stdout contract (issue #431's "CLI output" decision).
//! `--version`/`--help` succeed; `--dump-ir` runs the document check
//! alone and prints the result as JSON -- it never runs anything, and
//! so never refuses unsupported content either.
//!
//! Every flag issue #431's own usage line lists parses, in any position,
//! before or after the two positionals (`<config.json> <orchestration.yml>`)
//! -- `--out`/`--pretty`/`--live-state`/`--events` included. A value-taking
//! long flag also accepts `--flag=value`, not just `--flag value`
//! (`cof`'s own Click parser accepts both; PR
//! #432) -- `=` on a boolean flag (`--pretty=true`) is a usage
//! error, never silently accepted or ignored. An unknown flag is a usage
//! error (exit 2): issue #431 tightens this from the pre-#431
//! preview CLI, which let a trailing unknown flag fall through to the
//! (always-refusing) run path instead. `--profile <path>` (issue #495)
//! is passed straight through to `RunRequest::profile_path` --
//! an explicit path only, never discovered by name (DESIGN §1, §6.11).
//! A loaded profile's own `out:` (`RunResult::out_path`) is written only
//! when no `--out` was given.
//!
//! `electricity run <orchestration.yml> ...` (issue #728) is a second,
//! cof-named-option entry into `Action::Run` alongside the legacy
//! two-positional form above: `run` must be the very first token, and
//! everything after it parses with the same flag table (plus `--config`,
//! `--allow-capabilities`, `--adapter`, `--model`, `--quiet`, none of which the
//! legacy form's own positional-config shape has room for). No
//! `--dump-ir` under `run` -- it has no `cof run` equivalent, and stays
//! reachable through the legacy form only. A missing orchestration
//! positional under `run` is `Action::MissingOrchestration` (exit 1,
//! cof's own text on stdout) only when `--last` is also absent, not
//! `Action::UsageError` (exit 2): cof's own positional is `Optional[str]`
//! precisely so `--last` (issue #760) can stand in for it, so Click never
//! raises a usage error for its absence either.

use std::io::{IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use electricity::CancellationToken;
use electricity::from_step::{StepRange, remembered_set, source_file_error};
use electricity::paused_run::{
    WaitingRun, arguments_of, check_document_of, check_variables_of, find_paused, state_file_of,
    work_in_its_folder,
};
use electricity::run::{DocumentText, RunRequest, RunResult, Signal};
use electricity_config::LastRun;
use signals::{SIGHUP, SIGINT, SIGTERM, Signals};

mod signals;
mod user_env;

const USAGE_PREAMBLE: &str = "\
Usage: electricity <config.json> <orchestration.yml> [-e key=value]... [--out state.json]
                    [--pretty] [--live-state state.json] [--events events.jsonl]
                    [--profile <path>]
       electricity <config.json> <orchestration.yml> --dump-ir [-e key=value]...
       electricity run [orchestration.yml] [-e key=value]... [--config config.json]
                    [--out state.json] [--live-state state.json] [--events events.jsonl]
                    [--allow-capabilities cap,cap] [--adapter name] [--model name]
                    [--label TEXT] [--quiet] [--pretty] [--profile <path>]
                    [--state state.json] [--resume MODE] [--force]
                    [--from PATH] [--set PATH.value=VALUE]... [--until PATH] [--last]
                    [--as PATH] [--answers FILE] [--no-ask]
       electricity man [run] [--roff]

electricity is a preview: it runs tool/dynamic/if/finally/loop/use/yield/prompt/reflector documents
only (persistence and runtime plugins are refused with a
preview marker; use `cof run` for those). A prompt effect's model is
reached for real through a document's `adapter:` or a prompt's
`provider:`, including `ollama`, the OpenAI-compatible family, `openai`,
`anthropic`, `replicate`, `watsonx`, `cyberdiner`, `claude_code`, `pi`, and
the `scripted` adapter; `litellm` has no electricity builder and is
refused permanently.

`electricity run <doc>` accepts the same options `cof run` does, with the
same config discovery (`--config` optional: CIRCUITRY_CONFIG, then a
trusted project config in the working directory, then the global config)
and the same meaning for --allow-capabilities/--adapter/--model/--quiet. The
legacy `electricity <config.json> <doc>` form (config always explicit,
never discovered) keeps working as an alias; --profile/--pretty/--dump-ir
are electricity-only additions, available under either form.

`electricity man [run]` shows the electricity(1) or electricity-run(1)
man page through `man` on a terminal, or prints its roff when piped or
given --roff.";

/// *scope*'s own plain-text annotation for the combined `--help` listing
/// (issue #764) -- a man page never needs this (`render_options_section`
/// already filters by scope), but `--help` lists every flag together, so
/// a `run`-only or legacy-only one says so.
fn scope_note(scope: Scope) -> &'static str {
    match scope {
        Scope::Both => "",
        Scope::Legacy => " Legacy form only.",
        Scope::Run => " `run` only.",
    }
}

/// Word-wraps a `--help` OPTIONS row the way the old hand-written
/// `Options:` block did: *header* (flags, plus `<metavar>` if any) at
/// column 2, its help text starting at column `COL` -- on the same line
/// if *header* is short enough, its own line otherwise.
fn render_help_row(header: &str, body: &str) -> String {
    const COL: usize = 22;
    const WIDTH: usize = 78;
    let mut out = String::new();
    let header_len = header.chars().count();
    if header_len + 2 <= COL {
        out.push_str(header);
        out.push_str(&" ".repeat(COL - header_len));
    } else {
        out.push_str(header);
        out.push('\n');
        out.push_str(&" ".repeat(COL));
    }
    let wrapped = wrap_width(body, WIDTH - COL);
    let mut lines = wrapped.lines();
    if let Some(first) = lines.next() {
        out.push_str(first);
    }
    for line in lines {
        out.push('\n');
        out.push_str(&" ".repeat(COL));
        out.push_str(line);
    }
    out.push('\n');
    out
}

/// [`OPTION_TABLE`] rendered as `--help`'s own combined `Options:`
/// listing (issue #764) -- both forms' flags together, each annotated
/// with [`scope_note`] when it isn't `Scope::Both` -- so `--help` and
/// `electricity man`'s own OPTIONS section can never disagree about
/// what a flag does: there is only the one table behind both.
fn render_help_options() -> String {
    let mut out = String::new();
    for row in OPTION_TABLE {
        let header = match row.metavar {
            Some(metavar) => format!("  {} <{metavar}>", row.flags),
            None => format!("  {}", row.flags),
        };
        let body = format!("{}{}", row.help, scope_note(row.scope));
        out.push_str(&render_help_row(&header, &body));
    }
    out
}

/// The full `--help`/usage-error text (issue #764): [`USAGE_PREAMBLE`]'s
/// own usage lines and description, followed by an `Options:` block
/// generated from [`OPTION_TABLE`] -- never a second, hand-written copy
/// of the same options that could quietly drift from the man page's own
/// OPTIONS section.
fn usage() -> String {
    format!("{}\n\nOptions:\n{}", USAGE_PREAMBLE, render_help_options())
}

/// A successfully parsed run request -- every flag [`USAGE`] lists that
/// isn't `--dump-ir`/`--version`/`--help`, from either
/// `electricity run <doc> ...` or the legacy `electricity <config.json>
/// <doc> ...` form. `config` is always `Some` for the legacy form (its
/// first positional); for `run`, `None` means `--config` was omitted and
/// [`run_action`] must discover it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct RunArgs {
    config: Option<String>,
    orchestration: String,
    inputs: Vec<String>,
    out: Option<String>,
    pretty: bool,
    live_state: Option<String>,
    events: Option<String>,
    /// `--profile <path>` (issue #495): an explicit path
    /// only, passed through to `RunRequest::profile_path`.
    profile: Option<String>,
    /// `--allow-capabilities a,b` (issue #728, `run` only) -- raw text,
    /// split on `,` and trimmed in [`run_action`].
    allow_capabilities: Option<String>,
    /// `--adapter <name>` (issue #728, `run` only).
    adapter: Option<String>,
    /// `--model <name>` (issue #1178).
    model: Option<String>,
    /// `--label TEXT` (#752, `run` only) -- literal text, never
    /// rendered, that wins over the document's own top-level `name:`.
    label: Option<String>,
    /// `--max-time`, `--max-tokens` and `--max-cost`, by the keys of
    /// `runtime.limits` and in their order.
    limits: electricity_value::Dict,
    /// `--quiet` (issue #728) -- with `--out`, a run that succeeds prints
    /// nothing ([`print_stdout_contract`]).
    quiet: bool,
    /// `--state <path>`/`-s` (issue #727, `run` only) -- the saved
    /// state this run resumes from (every top-level key, not just
    /// `input`), named explicitly.
    state: Option<String>,
    /// `--resume` (issue #727, `run` only) -- any value engages
    /// `--state`'s own resume skip logic (`cof run`'s own `last`/a
    /// run-id mode needs a persistence/stash lookup this engine never
    /// builds, so it is out of scope here); absent with `--state`
    /// given, the state file still seeds the run, just without the
    /// skip-and-continue behaviour.
    resume: Option<String>,
    /// `--as PATH` (`run` only): the document that the text of *orchestration*
    /// stands for.
    as_path: Option<String>,
    /// `--from`, `--set` and `--until` (`run` only).
    steps: StepRange,
    /// `--answers` and `--no-ask` (`run` only).
    answers: Option<String>,
    no_ask: bool,
    /// `--force` (issue #727, `run` only).
    force: bool,
    /// `--last` (issue #760, `run` only) -- replay the most recently
    /// stashed run's own arguments (`run_action`'s own `if run_args.last`
    /// block). What says how the run is shown and saved counts beside it;
    /// anything else is refused (`options_refused_beside_last`), exactly
    /// as in `cof run`.
    last: bool,
    /// Whether this came from `electricity run <doc> ...` rather than
    /// the legacy `electricity <config.json> <doc> ...` form -- the one
    /// thing [`run_action`]'s own later usage-error site (a malformed
    /// `-e` entry) needs to pick [`print_run_usage_error`]'s plain
    /// frame over the legacy form's `USAGE` text, matching which of
    /// `cof run`'s own two argument shapes produced the same error.
    via_run: bool,
}

// `RunArgs` has grown past clippy's own size heuristic (issue #727's
// three new fields) -- a CLI parses exactly one command line per
// process and discards `Action` immediately after, so boxing the
// large variant to shrink every other one would only add an
// allocation with no actual memory-pressure benefit.
#[allow(clippy::large_enum_variant)]
enum Action {
    Version,
    Help,
    Run(RunArgs),
    /// `electricity run` with no orchestration positional and no
    /// `--last` either (issue #760) -- `cof run`'s own
    /// missing-orchestration check, which is not a usage error there
    /// either (the positional is `Optional[str]`, to support `--last`),
    /// so this is a distinct exit-1 outcome from
    /// [`Action::UsageError`]'s exit 2.
    MissingOrchestration,
    DumpIr(String, String, Vec<String>),
    UsageError(String),
    /// A usage error under `electricity run` specifically (issue #728)
    /// -- rendered in [`print_run_usage_error`]'s own plain frame
    /// (`Usage:`/`Try ... --help`/blank line/`Error: <message>`), not
    /// [`UsageError`]'s own legacy-form text, since `cof run`'s real
    /// errors arrive in a differently-shaped frame (a Rich panel with
    /// its own program name, close-match suggestions and width-
    /// dependent wrapping -- DESIGN.md's own row) that this plain
    /// frame approximates rather than reproduces byte for byte.
    RunUsageError(String),
    /// `electricity man [run] [--roff]` (issue #764): shows the named
    /// page (legacy form, or `run`) through `man` on a terminal,
    /// prints its roff when piped or given `--roff`.
    Man {
        page: ManPage,
        roff: bool,
    },
    /// `electricity man <anything else>` -- exit 2, listing the pages
    /// `electricity man` actually has.
    ManUsageError(String),
    /// Hidden, generator-only: `electricity --dump-option-table`
    /// prints [`OPTION_TABLE`] as tab-separated lines, so
    /// `scripts/generate-man-pages.py` builds the OPTIONS section of
    /// `electricity(1)`/`electricity-run(1)` from the same table
    /// `USAGE`'s own Options list is checked against (see
    /// `option_table_names_match_usage_flags` below) -- never shown
    /// in `--help`.
    DumpOptionTable,
}

/// The two electricity pages `electricity man` knows (issue #764).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ManPage {
    Electricity,
    ElectricityRun,
}

/// `OPTION_TABLE`'s own *scope*: which of electricity's two forms an
/// option applies to -- the same split [`KNOWN_FLAGS`] (legacy) and
/// [`RUN_FLAGS`] (`run`) already make.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    Legacy,
    Run,
    Both,
}

/// One row of electricity's own option table (issue #764) -- the
/// structured source `electricity man`'s OPTIONS sections are built
/// from. Kept in sync with [`USAGE`]'s own hand-wrapped Options list by
/// `option_table_names_match_usage_flags` (a test, not a shared
/// renderer: `USAGE`'s column alignment predates this table and the
/// two are not literally the same string), and with
/// [`KNOWN_FLAGS`]/[`RUN_FLAGS`] by `option_table_covers_every_known_flag`.
struct OptionRow {
    flags: &'static str,
    metavar: Option<&'static str>,
    scope: Scope,
    help: &'static str,
}

const OPTION_TABLE: &[OptionRow] = &[
    OptionRow {
        flags: "-V, --version",
        metavar: None,
        scope: Scope::Legacy,
        help: "Print the version and exit.",
    },
    OptionRow {
        flags: "-h",
        metavar: None,
        scope: Scope::Legacy,
        help: "Print this message and exit; use the long --help under run.",
    },
    OptionRow {
        flags: "--help",
        metavar: None,
        scope: Scope::Both,
        help: "Print this message and exit.",
    },
    OptionRow {
        flags: "-e",
        metavar: Some("key=value"),
        scope: Scope::Both,
        help: "Pass an orchestration input, checked against its declared interface.inputs. \
               Repeatable; a later -e for the same key wins.",
    },
    OptionRow {
        flags: "--config, -c",
        metavar: Some("path"),
        scope: Scope::Run,
        help: "Path to config JSON, or CIRCUITRY_CONFIG, or the same discovery cof run uses. \
               The legacy form's first positional is this value, always explicit; --config/-c \
               is rejected there as redundant.",
    },
    OptionRow {
        flags: "--out, -o",
        metavar: Some("path"),
        scope: Scope::Both,
        help: "Write the final state to <path> instead of stdout. The -o alias is run only.",
    },
    OptionRow {
        flags: "--pretty",
        metavar: None,
        scope: Scope::Both,
        help: "Sort state keys and indent by 2 spaces in the final state, whether printed \
               to stdout or written to --out.",
    },
    OptionRow {
        flags: "--live-state",
        metavar: Some("path"),
        scope: Scope::Both,
        help: "Mirror the running state to <path> as it changes.",
    },
    OptionRow {
        flags: "--events",
        metavar: Some("path"),
        scope: Scope::Both,
        help: "Write a JSONL event stream to <path>.",
    },
    OptionRow {
        flags: "--allow-capabilities",
        metavar: Some("cap,cap"),
        scope: Scope::Both,
        help: "Comma-separated capabilities to pre-approve for this run.",
    },
    OptionRow {
        flags: "--adapter",
        metavar: Some("name"),
        scope: Scope::Both,
        help: "This run's default adapter, beating a loaded --profile, the orchestration \
               and the config.",
    },
    OptionRow {
        flags: "--model",
        metavar: Some("name"),
        scope: Scope::Both,
        help: "Model to use for this run. Beats CIRCUITRY_MODEL, --profile, and the \
               orchestration.",
    },
    OptionRow {
        flags: "--label",
        metavar: Some("text"),
        scope: Scope::Run,
        help: "Literal text for this run's label, beating the document's top-level \
               name: template. Never rendered. Cleaned the same way either way: \
               whitespace collapsed to one space, control characters and escape \
               sequences dropped, trimmed, cut at 64 characters; empty after cleaning \
               means no label.",
    },
    OptionRow {
        flags: "--max-time",
        metavar: Some("duration"),
        scope: Scope::Run,
        help: "Stop the run once it has worked this long, as 90s, 30m or 1h30m. The \
               smallest of this, the document's and the config's runtime.limits counts; \
               so for --max-tokens and --max-cost.",
    },
    OptionRow {
        flags: "--max-tokens",
        metavar: Some("n"),
        scope: Scope::Run,
        help: "Stop the run once its models have used this many tokens, sent and received.",
    },
    OptionRow {
        flags: "--max-cost",
        metavar: Some("dollars"),
        scope: Scope::Run,
        help: "Stop the run once it has cost this many US dollars, as far as its steps \
               report a cost.",
    },
    OptionRow {
        flags: "--quiet",
        metavar: None,
        scope: Scope::Both,
        help: "Suppress non-essential output: with --out, a run that succeeds prints nothing.",
    },
    OptionRow {
        flags: "--profile",
        metavar: Some("path"),
        scope: Scope::Both,
        help: "Load a profile (adapter/model/inputs/persistence overrides, routing pins \
               and provider denials) from an explicit path -- no name discovery.",
    },
    OptionRow {
        flags: "--dump-ir",
        metavar: None,
        scope: Scope::Legacy,
        help: "Print the compiled IR as JSON and exit. Unstable: a debugging aid that can \
               change in any release.",
    },
    OptionRow {
        flags: "--state, -s",
        metavar: Some("path"),
        scope: Scope::Run,
        help: "Resume from this saved state file -- every top-level key it carries, not \
               just input. A named effect whose saved node already finished without error \
               is skipped and reused only when --resume is also given; named alone, \
               --state still seeds the whole run from the file, with no skip.",
    },
    OptionRow {
        flags: "--resume",
        metavar: Some("mode"),
        scope: Scope::Run,
        help: "'last' resumes from the most recent run's own --out, through the same \
               --last stash cof run keeps. Any other value, given with --state <file>, skips \
               a named effect whose saved node already finished without error. The id of a run \
               that waited for an answer when it died, or the beginning of it, goes on with \
               that run. Refuses a document \
               that changed since the saved run unless --force.",
    },
    OptionRow {
        flags: "--as",
        metavar: Some("path"),
        scope: Scope::Run,
        help: "Run the text of the file as if it stood in the document at this path: relative \
               paths and names are those of that document. It isn't read or changed, and \
               needn't be there; its folder does.",
    },
    OptionRow {
        flags: "--from",
        metavar: Some("path"),
        scope: Scope::Run,
        help: "Start from this step of an earlier run (as in prime.fix.iter_1.review): \
               everything before it is reused as recorded, it and what comes after it runs. \
               Needs --state <file>, --resume last or --last, whose file isn't changed.",
    },
    OptionRow {
        flags: "--set",
        metavar: Some("path.value=value"),
        scope: Scope::Run,
        help: "Give a step of an earlier run this value (or =@file, what is in the file). The \
               run goes on after it, or starts at --from. Repeatable with --from.",
    },
    OptionRow {
        flags: "--until",
        metavar: Some("path"),
        scope: Scope::Run,
        help: "End the run after this step, and after the question that comes right after it. \
               That is a success. --resume goes on from there by its own rules, and can run \
               some finished steps again: see 'From a step, and up to a step' in the \
               orchestration reference.",
    },
    OptionRow {
        flags: "--answers",
        metavar: Some("file"),
        scope: Scope::Run,
        help: "Answers to the questions of 'ask' steps, as YAML or JSON: the path of a step \
               and its answer (prime.approve: publish). A list has one answer for each time \
               that the question is asked.",
    },
    OptionRow {
        flags: "--no-ask",
        metavar: None,
        scope: Scope::Run,
        help: "Ask nobody: the questions of 'ask' steps take their defaults. The run doesn't \
               start if one has neither a default nor an answer in --answers.",
    },
    OptionRow {
        flags: "--force",
        metavar: None,
        scope: Scope::Run,
        help: "With --resume, --from or --set, continue even though the orchestration's content changed \
               since the saved run (or it carries no recorded digest at all).",
    },
    OptionRow {
        flags: "--last",
        metavar: None,
        scope: Scope::Run,
        help: "Replay the most recent run's own arguments from the stash cof run --last \
               uses (same file, keys and redaction). The options that say how the run is \
               shown and saved count beside it, for this run and the next --last: --out, \
               --pretty, --live-state, --events, --label, --quiet. So do --from and --set, \
               which start from the last run's --out, and --until. So does \
               --allow-capabilities, for this run only. Any other option is an error, and \
               so is an orchestration.",
    },
];

/// [`OPTION_TABLE`] as tab-separated lines (`scope\tflags\tmetavar\thelp`,
/// metavar empty when there isn't one) -- `--dump-option-table`'s own
/// output, and `scripts/generate-man-pages.py`'s only electricity-
/// specific parsing.
fn dump_option_table() -> String {
    let mut out = String::new();
    for row in OPTION_TABLE {
        let scope = match row.scope {
            Scope::Legacy => "legacy",
            Scope::Run => "run",
            Scope::Both => "both",
        };
        out.push_str(scope);
        out.push('\t');
        out.push_str(row.flags);
        out.push('\t');
        out.push_str(row.metavar.unwrap_or(""));
        out.push('\t');
        out.push_str(row.help);
        out.push('\n');
    }
    out
}

/// The hand-written portion of [`USAGE`]'s own text -- everything
/// between the usage lines and `Options:` -- reused verbatim as both
/// pages' own DESCRIPTION (issue #764): it already describes what
/// electricity runs/refuses and how `run`'s config discovery works,
/// so repeating it by hand in a second place could only drift from
/// `--help`'s own copy.
fn usage_description() -> &'static str {
    let (_first_paragraph, rest) = USAGE_PREAMBLE
        .split_once("\n\n")
        .expect("USAGE_PREAMBLE's usage lines are followed by a blank line");
    rest.trim_end()
}

/// [`USAGE_PREAMBLE`]'s own usage-lines paragraph (issue #764) -- every
/// form `electricity` accepts, reused verbatim as `electricity(1)`'s own
/// SYNOPSIS. Every line drops the same 7 leading characters (`"Usage: "`'s
/// own width) that the first line's prefix occupies, so the continuation
/// lines -- originally aligned under where `electricity` starts on line
/// one -- stay aligned once that prefix is gone, instead of sitting 7
/// columns too far right.
fn usage_synopsis() -> String {
    let block = USAGE_PREAMBLE
        .split("\n\n")
        .next()
        .expect("USAGE_PREAMBLE starts with its usage lines");
    block
        .lines()
        .map(|line| line.get("Usage: ".len()..).unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Just the `electricity run ...` lines of [`usage_synopsis`] (issue
/// #764) -- `electricity-run(1)`'s own SYNOPSIS, a subset of the same
/// text rather than a second copy of it.
fn run_usage_synopsis() -> String {
    usage_synopsis()
        .lines()
        .skip_while(|line| !line.trim_start().starts_with("electricity run"))
        .take_while(|line| !line.trim_start().starts_with("electricity man"))
        .map(|line| line.trim_start().to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Word-wraps *text* to at most *width* columns (issue #764): roff
/// fills text itself when rendered, but `mandoc -Tlint`/`groff -ww`
/// also lint the *source* file's own line lengths, so every rendered
/// body needs wrapping before it reaches the page, not just the
/// terminal.
fn wrap_width(text: &str, width: usize) -> String {
    let mut out = String::new();
    let mut line_len = 0usize;
    for word in text.split_whitespace() {
        let word_len = word.chars().count();
        if line_len == 0 {
            out.push_str(word);
            line_len = word_len;
        } else if line_len + 1 + word_len > width {
            out.push('\n');
            out.push_str(word);
            line_len = word_len;
        } else {
            out.push(' ');
            out.push_str(word);
            line_len += 1 + word_len;
        }
    }
    out
}

/// Guards every line [`wrap_width`] produced against starting with a
/// roff request mid-paragraph: `\&` is a zero-width roff escape that
/// neutralizes a leading `.`/`'` without changing how the line prints.
/// Man-page rendering only -- a plain `--help` listing is never roff.
fn guard_wrapped_lines(wrapped: &str) -> String {
    wrapped
        .lines()
        .map(|line| {
            if line.starts_with('.') || line.starts_with('\'') {
                format!("\\&{line}")
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Wraps each `\n\n`-separated paragraph of *text* independently
/// (issue #764), rejoining them with `.PP` -- `-man`'s own paragraph
/// break, since a blank input line alone is not one.
fn wrap_paragraphs(text: &str, width: usize) -> String {
    text.split("\n\n")
        .map(|p| guard_wrapped_lines(&wrap_width(p, width)))
        .collect::<Vec<_>>()
        .join("\n.PP\n")
}

/// Turns a markdown code span (`` `foo` ``) into roff bold (`\fBfoo\fR`)
/// (issue #764) -- [`USAGE_PREAMBLE`]'s own prose uses backticks for an
/// option/path/adapter name; on a man page a literal backtick would
/// otherwise render as itself instead of as emphasis.
fn code_spans_to_bold(text: &str) -> String {
    let mut out = String::new();
    let mut in_code = false;
    for part in text.split('`') {
        if in_code {
            out.push_str("\\fB");
            out.push_str(part);
            out.push_str("\\fR");
        } else {
            out.push_str(part);
        }
        in_code = !in_code;
    }
    out
}

const MAN_WIDTH: usize = 78;

/// A fixed `.TH` date (issue #764): never the build date, so
/// `electricity man`'s output -- and `man/man1/electricity*.1` --
/// don't change on every build. Bumped only when a page's own content
/// changes enough to want a newer date shown.
const MAN_PAGE_DATE: &str = "2026-11-13";

/// Renders [`OPTION_TABLE`] as a `.TP`-tagged OPTIONS section (issue
/// #764), keeping only the rows *scope_ok* allows -- `electricity(1)`
/// wants legacy-or-both; `electricity-run(1)` wants run-or-both.
/// Escapes a roff-unsafe non-ASCII character (issue #764): plain `groff
/// -man -Tutf8` (no `-k`/preconv) reads raw UTF-8 bytes as invalid
/// input, so an em dash or similar needs roff's own escape (`\(em`, or
/// `\[uXXXX]` for anything without a named glyph) instead of the literal
/// character. Man-page rendering only -- `--help`'s own plain-text
/// listing keeps the literal character for a real terminal.
fn escape_non_ascii(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if ch == '\u{2014}' {
            out.push_str("\\(em");
        } else if (ch as u32) > 127 {
            out.push_str(&format!("\\[u{:04X}]", ch as u32));
        } else {
            out.push(ch);
        }
    }
    out
}

fn render_options_section(scope_ok: fn(Scope) -> bool) -> String {
    let mut out = String::new();
    for row in OPTION_TABLE {
        if !scope_ok(row.scope) {
            continue;
        }
        out.push_str(".TP\n.B ");
        out.push_str(row.flags);
        out.push('\n');
        let body = match row.metavar {
            Some(metavar) => format!("\\fI{metavar}\\fR {}", row.help),
            None => row.help.to_string(),
        };
        out.push_str(&guard_wrapped_lines(&wrap_width(
            &escape_non_ascii(&body),
            MAN_WIDTH,
        )));
        out.push('\n');
    }
    out
}

/// Renders a `.TP` section from (heading, body) rows (issue #764):
/// *bold_heading* picks `.B` (a flag/exit code/env var) over `.I` (a
/// file path).
fn render_tp_section(rows: &[(&str, &str)], bold_heading: bool) -> String {
    let macro_ = if bold_heading { ".B" } else { ".I" };
    let mut out = String::new();
    for (heading, body) in rows {
        out.push_str(".TP\n");
        out.push_str(macro_);
        out.push(' ');
        out.push_str(heading);
        out.push('\n');
        out.push_str(&guard_wrapped_lines(&wrap_width(
            &escape_non_ascii(body),
            MAN_WIDTH,
        )));
        out.push('\n');
    }
    out
}

const ELECTRICITY_EXAMPLES: &[(&str, &str)] = &[
    (
        "electricity config.json orchestration.yml -e name=world --pretty",
        "Runs a document directly, with one input, and a sorted/indented final \
         state on stdout.",
    ),
    (
        "electricity run orchestration.yml --out state.json",
        "Runs a document through the same config discovery and options cof run \
         uses, writing the final state to a file instead of stdout.",
    ),
    (
        "echo publish | electricity run orchestration.yml",
        "Answers the question of an 'ask' step: each line of stdin is the answer to \
         the next one.",
    ),
    (
        "electricity run orchestration.yml --state state.json --resume continue",
        "Resumes a previous run from its saved state, skipping any named effect \
         that already finished without error.",
    ),
    (
        "electricity run orchestration.yml --state state.json --from prime.draft --until prime.draft",
        "Runs one step of a previous run again, with everything before it as it was \
         recorded.",
    ),
    (
        "electricity run changed.yml --as orchestration.yml",
        "Tries a changed text without touching the document: its relative paths lead \
         from the document's folder.",
    ),
];

const ELECTRICITY_ENVIRONMENT: &[(&str, &str)] = &[
    (
        "CIRCUITRY_CONFIG",
        "An explicit config JSON path, for electricity run's discovery (same as \
         --config; when set, replaces the global config and any project config \
         entirely, rather than layering on top of them). The legacy form's first \
         positional is always explicit and never consults this variable.",
    ),
    (
        "CIRCUITRY_MODEL",
        "Overrides the resolved config's default_model.",
    ),
    (
        "CIRCUITRY_ADAPTER",
        "Overrides the resolved config's default_adapter.",
    ),
    (
        "CIRCUITRY_ADAPTER_URL",
        "Overrides the resolved default adapter's base_url.",
    ),
    (
        "CIRCUITRY_COMFYUI_URL",
        "Overrides the comfyui plugin's base_url.",
    ),
    (
        "CIRCUITRY_SYSTEMONE_URL",
        "Overrides the systemone plugin's base_url.",
    ),
    (
        "CIRCUITRY_ENABLED_ADAPTERS",
        "Comma-separated allowlist, narrowing (never widening) the resolved \
         config's enabled_adapters.",
    ),
    (
        "CIRCUITRY_ENABLED_PLUGINS",
        "Comma-separated allowlist, narrowing (never widening) the resolved \
         config's enabled_plugins.",
    ),
    (
        "CIRCUITRY_ENABLED_TOOLS",
        "Comma-separated allowlist, narrowing (never widening) the resolved \
         config's enabled_tools.",
    ),
    (
        "CIRCUITRY_ENVIRONMENT",
        "Overrides the resolved config's environment (dev, prod, or test).",
    ),
    (
        "CIRCUITRY_TRUST_PROJECT_CONFIG",
        "Trusts a project config in the current directory without running cof \
         trust first.",
    ),
];

const ELECTRICITY_FILES: &[(&str, &str)] = &[
    (
        "~/.config/circuitry/config.json",
        "The global config, applied first; a trusted project config layers on \
         top of it.",
    ),
    (
        "~/.config/circuitry/.env",
        "Private environment variables, loaded before config resolution (the \
         same file cof setup writes).",
    ),
    (
        "~/.config/circuitry/trusted.json",
        "Project configs trusted by cof trust; electricity run's discovery \
         consults it the same way cof run does.",
    ),
    (
        "./circuitry.config.json, ./config.json",
        "A project config in the working directory, layered on top of the \
         global config once trusted.",
    ),
];

const ELECTRICITY_EXIT_STATUS: &[(&str, &str)] = &[
    ("0", "Success."),
    (
        "1",
        "The run failed, the orchestration was not found, or the config could \
         not be read.",
    ),
    (
        "2",
        "A usage error -- an unrecognized option, a missing required argument, \
         or an unknown electricity man page.",
    ),
    (
        "124",
        "The run reached a limit on its time, tokens or cost, and was stopped.",
    ),
    ("129", "The run was interrupted by SIGHUP."),
    ("130", "The run was interrupted by SIGINT (Ctrl-C)."),
    ("143", "The run was interrupted by SIGTERM."),
];

const ELECTRICITY_SEE_ALSO: &str = r".BR electricity (1),
.BR electricity\-run (1),
.BR cof (1),
.BR cof\-run (1),
.BR osi (1)
";

/// Assembles a full roff man page (issue #764) from [`USAGE`]'s own
/// text (NAME/SYNOPSIS/DESCRIPTION) and [`OPTION_TABLE`] (OPTIONS),
/// plus the hand-written sections above -- the same content
/// `scripts/generate-man-pages.py` writes to `man/man1/electricity.1`/
/// `electricity-run.1`, computed here directly so `electricity man`
/// can never show a page the generator wouldn't also produce.
fn build_man_page(page: ManPage) -> String {
    let version = env!("CARGO_PKG_VERSION");
    let (title, name_line, synopsis, options) = match page {
        ManPage::Electricity => (
            "ELECTRICITY",
            "electricity \\- run a Circuitry orchestration directly, without cof (preview)",
            usage_synopsis(),
            render_options_section(|s| matches!(s, Scope::Legacy | Scope::Both)),
        ),
        ManPage::ElectricityRun => (
            "ELECTRICITY-RUN",
            "electricity-run \\- run a Circuitry orchestration the way cof run does (preview)",
            run_usage_synopsis(),
            render_options_section(|s| matches!(s, Scope::Run | Scope::Both)),
        ),
    };
    format!(
        ".TH {title} 1 \"{date}\" \"electricity {version}\" \"User Commands\"\n\
         .SH NAME\n{name_line}\n\
         .SH SYNOPSIS\n.nf\n{synopsis}\n.fi\n\
         .SH DESCRIPTION\n{description}\n\
         .SH OPTIONS\n{options}\
         .SH EXAMPLES\n{examples}\
         .SH ENVIRONMENT\n{environment}\
         .SH FILES\n{files}\
         .SH EXIT STATUS\n{exit_status}\
         .SH SEE ALSO\n{see_also}",
        date = MAN_PAGE_DATE,
        description = wrap_paragraphs(
            &code_spans_to_bold(&escape_non_ascii(usage_description())),
            MAN_WIDTH
        ),
        examples = render_tp_section(ELECTRICITY_EXAMPLES, true),
        environment = render_tp_section(ELECTRICITY_ENVIRONMENT, true),
        files = render_tp_section(ELECTRICITY_FILES, false),
        exit_status = render_tp_section(ELECTRICITY_EXIT_STATUS, true),
        see_also = ELECTRICITY_SEE_ALSO,
    )
}

/// `electricity man [run] [--roff]` (issue #764) -- *args* is
/// everything after the literal `man` token.
fn classify_man(args: &[String]) -> Action {
    let mut roff = false;
    let mut page = ManPage::Electricity;
    let mut saw_page = false;
    for arg in args {
        match arg.as_str() {
            "--roff" => roff = true,
            "run" if !saw_page => {
                page = ManPage::ElectricityRun;
                saw_page = true;
            }
            other => {
                return Action::ManUsageError(format!("no such page: {other}"));
            }
        }
    }
    Action::Man { page, roff }
}

/// Shows *page* through `man` on a terminal (`--roff` and false
/// otherwise); prints its roff when piped, or when `--roff` is given
/// (issue #764). The roff is written to a temporary file and removed
/// afterwards -- `man <path>` works on both macOS and Linux, unlike a
/// hidden `man --roff` path into a pager.
/// Creates *name*'s own temp roff file with an unpredictable name,
/// atomically (`create_new`) so a symlink planted ahead of time at a
/// guessed path can't be written through -- unlike a plain
/// `{name}.{pid}.1` path, a process id is not a secret.
fn create_temp_man_file(name: &str, text: &str) -> std::io::Result<std::path::PathBuf> {
    use std::io::Write as _;
    let dir = std::env::temp_dir();
    for attempt in 0..100u32 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let unique = nanos ^ u128::from(std::process::id()) ^ u128::from(attempt);
        let path = dir.join(format!("{name}.{unique:x}.1"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                file.write_all(text.as_bytes())?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "could not create a temp man file",
    ))
}

fn show_man_page(page: ManPage, roff: bool) -> ExitCode {
    let name = match page {
        ManPage::Electricity => "electricity",
        ManPage::ElectricityRun => "electricity-run",
    };
    let text = build_man_page(page);
    let text = text.as_str();
    if roff || !std::io::stdout().is_terminal() {
        print!("{text}");
        return ExitCode::SUCCESS;
    }
    let path = match create_temp_man_file(name, text) {
        Ok(path) => path,
        Err(_) => {
            print!("{text}");
            return ExitCode::SUCCESS;
        }
    };
    let status = std::process::Command::new("man").arg(&path).status();
    let _ = std::fs::remove_file(&path);
    match status {
        Ok(s) if s.success() => ExitCode::SUCCESS,
        Ok(s) => ExitCode::from(s.code().unwrap_or(1) as u8),
        Err(_) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
    }
}

/// One recognized flag's own arity -- whether [`parse_flags`] consumes a
/// following value for it. `KNOWN_FLAGS` is this parser's single source
/// of truth for "is this token a flag at all", so a new flag only has to
/// be added here (and to the consuming match in [`parse_flags`]) to be
/// recognized in every position.
enum Arity {
    Boolean,
    Value,
}

const KNOWN_FLAGS: &[(&str, Arity)] = &[
    ("-V", Arity::Boolean),
    ("--version", Arity::Boolean),
    ("-h", Arity::Boolean),
    ("--help", Arity::Boolean),
    ("--dump-ir", Arity::Boolean),
    ("--pretty", Arity::Boolean),
    ("--quiet", Arity::Boolean),
    ("-e", Arity::Value),
    ("--out", Arity::Value),
    ("--live-state", Arity::Value),
    ("--events", Arity::Value),
    ("--profile", Arity::Value),
    ("--config", Arity::Value),
    ("--allow-capabilities", Arity::Value),
    ("--adapter", Arity::Value),
    ("--model", Arity::Value),
];

/// `electricity run <doc> ...`'s own flag table (issue #728) --
/// deliberately a *different* table from [`KNOWN_FLAGS`], not that one
/// filtered: `-V`/`--version`/`-h` have no `cof run` equivalent at all
/// (`cof run --version`/`-V`/`-h` are themselves unrecognized options,
/// unlike the bare `cof --version`/`-h` on the group), so under `run`
/// they must fail the exact same way an unknown flag does, not be
/// recognized as a boolean that happens to go unused -- [`classify`]'s
/// own `run` branch relies on that (an unrecognized `-V` is caught by
/// [`parse_flags`] before it could ever win over a usage error
/// elsewhere on the line, cof's own behavior -- see that branch's doc
/// comment). `--help` (long form only, no `-h`) is included: `cof run
/// --help` does succeed. `-c`/`-o` are `cof run`'s own short aliases
/// for `--config`/`--out`.
const RUN_FLAGS: &[(&str, Arity)] = &[
    ("--help", Arity::Boolean),
    ("--dump-ir", Arity::Boolean),
    ("--pretty", Arity::Boolean),
    ("--quiet", Arity::Boolean),
    ("-e", Arity::Value),
    ("--out", Arity::Value),
    ("-o", Arity::Value),
    ("--live-state", Arity::Value),
    ("--events", Arity::Value),
    ("--profile", Arity::Value),
    ("--config", Arity::Value),
    ("-c", Arity::Value),
    ("--allow-capabilities", Arity::Value),
    ("--adapter", Arity::Value),
    ("--model", Arity::Value),
    ("--label", Arity::Value),
    ("--max-time", Arity::Value),
    ("--max-tokens", Arity::Value),
    ("--max-cost", Arity::Value),
    ("--state", Arity::Value),
    ("-s", Arity::Value),
    ("--resume", Arity::Value),
    ("--as", Arity::Value),
    ("--from", Arity::Value),
    ("--set", Arity::Value),
    ("--until", Arity::Value),
    ("--answers", Arity::Value),
    ("--no-ask", Arity::Boolean),
    ("--force", Arity::Boolean),
    ("--last", Arity::Boolean),
];

/// `PathBuf` -> `String` for a stash field (issue #760): the stash
/// itself stores every path as a plain JSON string (`str(path)`,
/// `cli/app.py::_save_last_run`'s own shape), so a path read back out
/// of one is always re-stringified before landing in a [`RunArgs`]
/// field, which holds the *unparsed* CLI value either way.
fn path_to_string(path: PathBuf) -> String {
    path.to_string_lossy().into_owned()
}

/// `cli/app.py::_join_resolved_names`'s own English list join -- `["a"]`
/// joins as `"a"`, `["a", "b"]` as `"a and b"`, `["a", "b", "c"]` as
/// `"a, b and c"` (no Oxford comma, matching the reference's own
/// `' and '.join(...)` for exactly two names).
fn join_resolved_names(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [only] => only.to_string(),
        _ => {
            let (last, rest) = names.split_last().expect("checked non-empty above");
            format!("{} and {last}", rest.join(", "))
        }
    }
}

/// `str(pathlib.Path(s))`'s own normalisation for a POSIX path string --
/// drop a `.` component, collapse repeated `/`, and drop a trailing `/`
/// (verified directly: `Path('./a//b/')` stringifies to `'a/b'`). Never
/// resolves `..` or touches the filesystem; a lone `//` prefix is kept
/// (POSIX's own implementation-defined two-slash root, `Path('//a')` ->
/// `'//a'`). `cof run` gets this for free the moment a CLI path flag is
/// typed `Path` (Typer's own conversion, before `_save_last_run`/
/// `_resolve_resume_state` ever see it); `electricity run`'s own flags
/// stay plain `String`s, so a path headed for the stash or the
/// `--resume last` orchestration comparison is normalised here instead
/// (issue #760) -- otherwise `./doc.yml` and `doc.yml` stash and compare
/// as different orchestrations when `cof run` would treat them the same.
fn normalize_path_str(raw: &str) -> String {
    let written = electricity_platform::paths::written_by_python(raw);
    let has_two = raw.starts_with("//") && !raw.starts_with("///");
    match has_two && std::path::MAIN_SEPARATOR == '/' {
        true => format!("/{written}"),
        false => written,
    }
}

fn opt_text(value: Option<&String>) -> electricity_value::Value {
    use electricity_value::Value;
    value.map_or(Value::None, |text| Value::from(text.as_str()))
}

/// The steps that a run begins at and ends after, for `--last`, which may run
/// in another folder than *cwd*.
fn insert_steps(args: &mut electricity_value::Dict, steps: &StepRange, cwd: &Path) {
    use electricity_value::Value;
    let set = electricity_config::redacted_set_pairs(&remembered_set(&steps.set, cwd));
    let set = match set.is_empty() {
        true => Value::None,
        false => Value::List(set.into_iter().map(Value::Str).collect()),
    };
    args.insert(Value::from("from"), opt_text(steps.from.as_ref()));
    args.insert(Value::from("set"), set);
    args.insert(Value::from("until"), opt_text(steps.until.as_ref()));
}

/// `cli/app.py::_save_last_run`'s own dict literal, in the exact same
/// key order (issue #760) -- a stash either engine wrote must read back
/// the same in the other, and `electricity-config::last_run::LastRun`'s
/// own accessors are keyed by name, not position, so this is purely for
/// a byte-for-byte-readable file, not a functional requirement. Every
/// key `cof run` writes that electricity's own CLI has no flag for
/// (`print_state`/`dry_run`/`verbose`/`tail`/`skip_preflight`/
/// `profile_from_state`/`model`/`explain_routing`/`decompose_out`/
/// `scoring`/`routing`/`decompose`/`split`) is written as the value an
/// invocation that never passed the reference's own equivalent flag
/// would stash -- `false`/`null` either way; `json_out` is the one
/// exception (see *piped*'s own call-site comment below). `trust_document`
/// is always `true` and `remote_library_source` always `false`:
/// electricity's own positional orchestration argument is always a
/// literal path, never a library name (this module's own earlier doc
/// comment).
fn last_run_stash_args(
    run_args: &RunArgs,
    resume_default_out_path: Option<&Path>,
    piped: bool,
    cwd: Option<&Path>,
) -> electricity_value::Dict {
    use electricity_value::{Dict, Value};

    fn opt_path_str(value: Option<&String>) -> Value {
        match value {
            Some(s) => Value::Str(normalize_path_str(s)),
            None => Value::None,
        }
    }

    let mut args = Dict::new();
    args.insert(
        Value::Str("orchestration".to_string()),
        Value::Str(normalize_path_str(&run_args.orchestration)),
    );
    args.insert(Value::from("as"), opt_path_str(run_args.as_path.as_ref()));
    args.insert(
        Value::Str("cwd".to_string()),
        // `None` when the working directory couldn't be read (removed
        // during the run) -- `cli/app.py::_current_cwd_or_none`'s own
        // fallback, so a run whose cwd vanished mid-run still leaves a
        // stash instead of failing after `--out` is already written.
        match cwd {
            Some(path) => Value::Str(path_to_string(path.to_path_buf())),
            None => Value::None,
        },
    );
    args.insert(
        Value::Str("config".to_string()),
        opt_path_str(run_args.config.as_ref()),
    );
    args.insert(
        Value::Str("state".to_string()),
        opt_path_str(run_args.state.as_ref()),
    );
    insert_steps(&mut args, &run_args.steps, cwd.unwrap_or(Path::new("")));
    // `cof run --resume <run-id>` keeps the run here; electricity has none.
    args.insert(Value::from("from_run"), Value::None);
    let out_value = run_args
        .out
        .clone()
        .or_else(|| resume_default_out_path.map(|p| path_to_string(p.to_path_buf())));
    args.insert(
        Value::Str("out".to_string()),
        opt_path_str(out_value.as_ref()),
    );
    args.insert(
        Value::Str("pretty".to_string()),
        Value::Bool(run_args.pretty),
    );
    args.insert(Value::Str("print_state".to_string()), Value::Bool(false));
    args.insert(Value::Str("dry_run".to_string()), Value::Bool(false));
    // `cli/app.py::run_cmd`'s own auto-pipe detection (`if not sys.
    // stdout.isatty(): json_out = True; quiet = True`, run ahead of
    // everything else and unconditional on any flag) -- electricity has
    // no `--tail` of its own for that check's `and not tail` half to
    // ever matter, and no `--json` flag either, so *piped* alone decides
    // both fields here the way it decides both of cof's.
    args.insert(Value::Str("json_out".to_string()), Value::Bool(piped));
    args.insert(
        Value::Str("quiet".to_string()),
        Value::Bool(run_args.quiet || piped),
    );
    args.insert(Value::Str("verbose".to_string()), Value::Bool(false));
    args.insert(
        Value::Str("live_state".to_string()),
        opt_path_str(run_args.live_state.as_ref()),
    );
    args.insert(
        Value::Str("events".to_string()),
        opt_path_str(run_args.events.as_ref()),
    );
    args.insert(
        Value::Str("env_vars".to_string()),
        // `None` with no `-e` at all, matching Typer's own multi-option
        // default -- `cli/redaction.py::redact_env_pairs(None)` returns
        // `None` too, so `cof run` with no `-e` stashes `null`, never `[]`.
        if run_args.inputs.is_empty() {
            Value::None
        } else {
            Value::List(
                electricity_config::redacted_env_pairs(&run_args.inputs)
                    .into_iter()
                    .map(Value::Str)
                    .collect(),
            )
        },
    );
    args.insert(
        Value::Str("label".to_string()),
        opt_text(run_args.label.as_ref()),
    );
    args.insert(Value::Str("tail".to_string()), Value::Bool(false));
    args.insert(Value::Str("skip_preflight".to_string()), Value::Bool(false));
    let answers = run_args.answers.as_deref().map(|file| {
        let file = normalize_path_str(file);
        path_to_string(cwd.map_or_else(|| PathBuf::from(&file), |cwd| cwd.join(&file)))
    });
    args.insert(Value::from("answers"), opt_text(answers.as_ref()));
    args.insert(Value::from("no_ask"), Value::Bool(run_args.no_ask));
    args.insert(
        Value::Str("profile".to_string()),
        opt_text(run_args.profile.as_ref()),
    );
    args.insert(Value::Str("profile_from_state".to_string()), Value::None);
    args.insert(
        Value::Str("adapter".to_string()),
        opt_text(run_args.adapter.as_ref()),
    );
    args.insert(
        Value::Str("model".to_string()),
        opt_text(run_args.model.as_ref()),
    );
    args.insert(
        Value::Str("explain_routing".to_string()),
        Value::Bool(false),
    );
    args.insert(Value::Str("decompose_out".to_string()), Value::None);
    args.insert(Value::Str("scoring".to_string()), Value::None);
    args.insert(Value::Str("routing".to_string()), Value::None);
    args.insert(Value::Str("decompose".to_string()), Value::None);
    args.insert(Value::Str("split".to_string()), Value::None);
    args.insert(Value::Str("trust_document".to_string()), Value::Bool(true));
    args.insert(
        Value::Str("remote_library_source".to_string()),
        Value::Bool(false),
    );
    if !run_args.limits.is_empty() {
        args.insert(Value::from("limits"), Value::Dict(run_args.limits.clone()));
    }
    args
}

fn flag_arity<'a>(flags: &'a [(&'static str, Arity)], flag: &str) -> Option<&'a Arity> {
    flags
        .iter()
        .find(|(name, _)| *name == flag)
        .map(|(_, arity)| arity)
}

/// Every flag and positional in *args*, in one pass -- a token starting
/// with `-` that isn't exactly `-` (tolerated as a plain positional, the
/// conventional stdin/stdout placeholder, never a flag) and isn't in
/// *flags* ([`KNOWN_FLAGS`] for the legacy form, [`RUN_FLAGS`] under
/// `run`) is an `Err` naming it, worded `No such option: <flag>` --
/// `cof run`'s own Click-layer core text for the same case (issue
/// #728), minus the usage/help-hint lines and rich decorative panel
/// around it, which [`classify`]'s own `run` branch -- the only caller
/// this text is actually compared against -- renders itself (USAGE's
/// own electricity-cli DESIGN.md row). A value-taking flag with no
/// following argument is also an `Err` (this preview's own usage
/// error; cof's own Click-layer "Option '...' requires an argument."
/// is third-party CLI framework text, not Circuitry's own, so not
/// matched word for word).
struct ParsedFlags {
    version: bool,
    help: bool,
    dump_ir: bool,
    pretty: bool,
    quiet: bool,
    inputs: Vec<String>,
    out: Option<String>,
    live_state: Option<String>,
    events: Option<String>,
    profile: Option<String>,
    config: Option<String>,
    allow_capabilities: Option<String>,
    adapter: Option<String>,
    model: Option<String>,
    label: Option<String>,
    limits: electricity_value::Dict,
    state: Option<String>,
    resume: Option<String>,
    as_path: Option<String>,
    steps: StepRange,
    answers: Option<String>,
    no_ask: bool,
    force: bool,
    last: bool,
    positionals: Vec<String>,
}

fn parse_flags(
    args: &[String],
    flags: &'static [(&'static str, Arity)],
) -> Result<ParsedFlags, String> {
    let mut parsed = ParsedFlags {
        version: false,
        help: false,
        dump_ir: false,
        pretty: false,
        quiet: false,
        inputs: Vec::new(),
        out: None,
        live_state: None,
        events: None,
        profile: None,
        config: None,
        allow_capabilities: None,
        adapter: None,
        model: None,
        label: None,
        limits: electricity_value::Dict::new(),
        state: None,
        resume: None,
        as_path: None,
        steps: StepRange::default(),
        answers: None,
        no_ask: false,
        force: false,
        last: false,
        positionals: Vec::new(),
    };
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "-" {
            parsed.positionals.push(arg.to_string());
            i += 1;
            continue;
        }
        // `--name=value` (a long flag only -- getopt/Click's own
        // convention never extends this to a short flag like `-e`,
        // which instead always takes its value as a separate token):
        // split *once*, so a value that itself contains `=` (`--out
        // =a=b`, however unlikely) stays whole.
        let (flag_name, inline_value): (&str, Option<&str>) = if arg.starts_with("--") {
            match arg.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (arg, None),
            }
        } else {
            (arg, None)
        };
        let Some(arity) = flag_arity(flags, flag_name) else {
            if arg.starts_with('-') {
                return Err(format!("No such option: {arg}"));
            }
            parsed.positionals.push(arg.to_string());
            i += 1;
            continue;
        };
        match arity {
            Arity::Boolean => {
                if inline_value.is_some() {
                    return Err(format!("{flag_name} does not take a value"));
                }
                match flag_name {
                    "-V" | "--version" => parsed.version = true,
                    "-h" | "--help" => parsed.help = true,
                    "--dump-ir" => parsed.dump_ir = true,
                    "--pretty" => parsed.pretty = true,
                    "--quiet" => parsed.quiet = true,
                    "--force" => parsed.force = true,
                    "--no-ask" => parsed.no_ask = true,
                    "--last" => parsed.last = true,
                    _ => unreachable!("every Arity::Boolean flag is handled above"),
                }
                i += 1;
            }
            Arity::Value => {
                let value = match inline_value {
                    Some(value) => value.to_string(),
                    None => args
                        .get(i + 1)
                        .ok_or_else(|| format!("{flag_name} requires an argument"))?
                        .clone(),
                };
                match flag_name {
                    "-e" => parsed.inputs.push(value),
                    "--out" | "-o" => parsed.out = Some(value),
                    "--live-state" => parsed.live_state = Some(value),
                    "--events" => parsed.events = Some(value),
                    "--profile" => parsed.profile = Some(value),
                    "--config" | "-c" => parsed.config = Some(value),
                    "--allow-capabilities" => parsed.allow_capabilities = Some(value),
                    "--adapter" => parsed.adapter = Some(value),
                    "--model" => parsed.model = Some(value),
                    "--label" => parsed.label = Some(value),
                    "--max-time" => {
                        parsed.limits.insert(
                            electricity_value::Value::from("time"),
                            electricity_value::Value::from(value),
                        );
                    }
                    "--max-tokens" => {
                        parsed.limits.insert(
                            electricity_value::Value::from("tokens"),
                            limit_number(flag_name, &value)?,
                        );
                    }
                    "--max-cost" => {
                        parsed.limits.insert(
                            electricity_value::Value::from("cost_usd"),
                            limit_number(flag_name, &value)?,
                        );
                    }
                    "--state" | "-s" => parsed.state = Some(value),
                    "--resume" => parsed.resume = Some(value),
                    "--as" => parsed.as_path = Some(value),
                    "--from" => parsed.steps.from = Some(value),
                    "--set" => parsed.steps.set.push(value),
                    "--until" => parsed.steps.until = Some(value),
                    "--answers" => parsed.answers = Some(value),
                    _ => unreachable!("every Arity::Value flag is handled above"),
                }
                i += if inline_value.is_some() { 1 } else { 2 };
            }
        }
    }
    Ok(parsed)
}

fn classify(args: &[String]) -> Action {
    // `electricity run <doc> ...` (issue #728): `run` must be the very
    // first token -- cof's own `run` is likewise the first word after
    // `cof`, never reachable after a flag -- so a config file actually
    // named `run` (no extension) stays reachable through the legacy
    // two-positional form below, just not as that form's *first*
    // argument. Routed *before* the legacy form's own `-V`/`--version`/
    // `-h`/`--help` pre-check below: unlike the legacy form (and unlike
    // the top-level `cof` group's own eager `--version`), `cof run`
    // itself has no `-V`/`--version`/`-h` of its own at all -- each is
    // itself an unrecognized option there -- and even `cof run --help`
    // loses to an unknown option anywhere else on the same line (cof's
    // own option parser raises on the first one it can't place while
    // scanning the whole line, before any eager callback, `--help`'s
    // included, ever runs), so `run`'s own flags are parsed with
    // [`RUN_FLAGS`] in full -- never short-circuited early -- before
    // `--help` is honoured.
    if args.first().map(String::as_str) == Some("run") {
        return classify_run(&args[1..]);
    }

    // `electricity man [run] [--roff]` (issue #764), same reserved-
    // first-token dispatch as `run` above.
    if args.first().map(String::as_str) == Some("man") {
        return classify_man(&args[1..]);
    }

    // Hidden, generator-only (issue #764): never documented in --help,
    // only ever invoked by `scripts/generate-man-pages.py`.
    if args == ["--dump-option-table".to_string()] {
        return Action::DumpOptionTable;
    }

    // `-V`/`--version` and `-h`/`--help` win over everything, including a
    // usage error elsewhere in the same command line -- checked directly
    // against the raw tokens, before flag validation, so `electricity
    // --bogus --version` still prints the version (pre-#431 behavior,
    // preserved).
    if args.iter().any(|a| a == "--version" || a == "-V") {
        return Action::Version;
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        return Action::Help;
    }

    let parsed = match parse_flags(args, KNOWN_FLAGS) {
        Ok(parsed) => parsed,
        Err(message) => return Action::UsageError(message),
    };
    // `parse_flags` only ever sets `parsed.version`/`.help` via the exact
    // same tokens already handled above, so this is unreachable in
    // practice; kept for defense-in-depth if a future flag reuses them.
    if parsed.version {
        return Action::Version;
    }
    if parsed.help {
        return Action::Help;
    }

    // `--config` is `run`-only (issue #728's own config-discovery
    // seam): the legacy form's first positional already *is* the
    // config path, always explicit, so a second `--config` on the same
    // line is ambiguous rather than silently ignored -- USAGE's own
    // `` `run` only'' label for this flag is enforced here, not just
    // documented.
    if parsed.config.is_some() {
        return Action::UsageError(
            "--config is `run` only; the legacy form's first positional is the config path"
                .to_string(),
        );
    }

    if parsed.dump_ir {
        return match (parsed.positionals.first(), parsed.positionals.get(1)) {
            (Some(config), Some(orchestration)) => {
                Action::DumpIr(config.clone(), orchestration.clone(), parsed.inputs)
            }
            _ => Action::UsageError(
                "--dump-ir requires <config.json> <orchestration.yml>".to_string(),
            ),
        };
    }

    match (parsed.positionals.first(), parsed.positionals.get(1)) {
        (Some(config), Some(orchestration)) => Action::Run(RunArgs {
            config: Some(config.clone()),
            orchestration: orchestration.clone(),
            inputs: parsed.inputs,
            out: parsed.out,
            pretty: parsed.pretty,
            live_state: parsed.live_state,
            events: parsed.events,
            profile: parsed.profile,
            allow_capabilities: parsed.allow_capabilities,
            adapter: parsed.adapter,
            model: parsed.model,
            label: None,
            limits: electricity_value::Dict::new(),
            quiet: parsed.quiet,
            state: None,
            resume: None,
            as_path: None,
            steps: StepRange::default(),
            answers: None,
            // Only `run` can ask.
            no_ask: true,
            force: false,
            last: false,
            via_run: false,
        }),
        _ => Action::UsageError("no config file or orchestration given".to_string()),
    }
}

/// `electricity run <doc> ...` (issue #728), *args* being everything
/// after the literal `run` token -- [`RUN_FLAGS`], never [`KNOWN_FLAGS`]
/// ([`classify`]'s own doc comment on why `-V`/`--version`/`-h` are
/// excluded). Every usage error this returns is
/// [`Action::RunUsageError`], not [`Action::UsageError`] -- rendered in
/// `cof run`'s own plain-frame shape, not the legacy form's.
fn classify_run(args: &[String]) -> Action {
    let parsed = match parse_flags(args, RUN_FLAGS) {
        Ok(parsed) => parsed,
        Err(message) => return Action::RunUsageError(message),
    };
    if parsed.help {
        return Action::Help;
    }
    if parsed.dump_ir {
        return Action::RunUsageError(
            "--dump-ir is not available under `electricity run`; use `electricity \
             <config.json> <orchestration.yml> --dump-ir` instead"
                .to_string(),
        );
    }
    match parsed.positionals.as_slice() {
        // `cof run`'s own positional is `Optional[str]` precisely so
        // `--last` can stand in for it (issue #760) -- a bare `electricity
        // run --last` is `Action::Run` with an empty `orchestration`,
        // overwritten from the stash inside `run_action` before anything
        // reads it; only an *absent* `--last` still reaches
        // `MissingOrchestration`. A paused run that `--resume` names has one, too.
        [] if !parsed.last && parsed.resume.is_none() => Action::MissingOrchestration,
        [] => Action::Run(RunArgs {
            config: parsed.config,
            orchestration: String::new(),
            inputs: parsed.inputs,
            out: parsed.out,
            pretty: parsed.pretty,
            live_state: parsed.live_state,
            events: parsed.events,
            profile: parsed.profile,
            allow_capabilities: parsed.allow_capabilities,
            adapter: parsed.adapter,
            model: parsed.model,
            label: parsed.label,
            limits: in_order(&parsed.limits),
            quiet: parsed.quiet,
            state: parsed.state,
            resume: parsed.resume,
            as_path: parsed.as_path,
            steps: parsed.steps,
            answers: parsed.answers,
            no_ask: parsed.no_ask,
            force: parsed.force,
            last: parsed.last,
            via_run: true,
        }),
        [orchestration] => Action::Run(RunArgs {
            config: parsed.config,
            orchestration: orchestration.clone(),
            inputs: parsed.inputs,
            out: parsed.out,
            pretty: parsed.pretty,
            live_state: parsed.live_state,
            events: parsed.events,
            profile: parsed.profile,
            allow_capabilities: parsed.allow_capabilities,
            adapter: parsed.adapter,
            model: parsed.model,
            label: parsed.label,
            limits: in_order(&parsed.limits),
            quiet: parsed.quiet,
            state: parsed.state,
            resume: parsed.resume,
            as_path: parsed.as_path,
            steps: parsed.steps,
            answers: parsed.answers,
            no_ask: parsed.no_ask,
            force: parsed.force,
            last: parsed.last,
            via_run: true,
        }),
        // `click.exceptions.UsageError`'s own literal template keeps
        // `(s)` regardless of how many extras there are (Click 8.5's
        // `"Got unexpected extra argument{s} ({args})"`, `s="(s)"`
        // either way) -- every extra beyond the one orchestration
        // positional is named, space-joined, matching `cof run a.yml
        // b.yml` naming only `b.yml` (the first positional is consumed
        // as *orchestration*, same as cof's own single `[orchestration]`
        // argument).
        [_, extra, more @ ..] => {
            let mut extras = vec![extra.as_str()];
            extras.extend(more.iter().map(String::as_str));
            Action::RunUsageError(format!(
                "Got unexpected extra argument(s) ({})",
                extras.join(" ")
            ))
        }
    }
}

/// A dedicated OS thread, with its own minimal Tokio runtime, watching
/// SIGINT/SIGTERM/SIGHUP from the moment it's installed (PR #441) --
/// installed *before* config load, so this stays
/// responsive even while the main thread is deep in synchronous work
/// (config/document load, every pre-execution check) with no `await`
/// point of its own for a signal to be noticed at.
///
/// A signal is in the token before this thread has its turn, which can take
/// milliseconds on a busy computer: [`Signals::watch`] has the signal's own
/// handler mark it there, so nothing new starts meanwhile (#1147). The thread is
/// for what already runs or waits, and for the second signal.
///
/// The first SIGINT/SIGTERM/SIGHUP calls [`CancellationToken::request`];
/// a second SIGINT/SIGTERM exits the whole process immediately with its
/// own conventional code (no `--out`, no `run_end` -- issue #431's
/// Signals section). SIGHUP is never treated as that second signal, and
/// is never even watched for at all when it already is ignored
/// ([`signals`]) -- both rules live in
/// [`CancellationToken::request`]'s own "first signal wins" semantics
/// (any later call, same or different signum, returns `false`) plus
/// this function's own `continue` on a not-first SIGHUP, so a SIGHUP
/// arriving after an earlier signal already cancelled the run --
/// including one arriving after `execute_root` returns, while `--out`
/// is still being written -- is ignored the same way, with no separate
/// "are we past `--out` yet" check needed.
struct SignalGuard {
    stop: std::sync::Arc<tokio::sync::Notify>,
    thread: Option<std::thread::JoinHandle<Signals>>,
}

impl SignalGuard {
    /// Ends the watch: from here on, a signal ends this process as it ends any
    /// other ([`Signals::give_back`]), and each one from before is in the token.
    /// So the run's files must be written by now. Does nothing the second time.
    fn disarm(&mut self) {
        let Some(thread) = self.thread.take() else {
            return;
        };
        self.stop.notify_one();
        if let Ok(signals) = thread.join() {
            signals.give_back();
        }
    }
}

fn arm_signals(token: CancellationToken) -> SignalGuard {
    let stop = std::sync::Arc::new(tokio::sync::Notify::new());
    let stop_for_thread = stop.clone();
    // A rendezvous, not just a fire-and-forget spawn: the real
    // `sigaction` calls below only happen once the new thread's own
    // runtime schedules this async block, which the OS is free to
    // delay arbitrarily under load -- without waiting for `ready` here,
    // a signal arriving in that window would still hit the OS's
    // default (process-killing) disposition even though this function
    // had already returned, telling its caller the run was safe to
    // start. Confirmed by a real race on a loaded machine (PR #441): a SIGINT sent as little as a
    // few hundred milliseconds after a plain, unguarded `spawn` could
    // still arrive before the handler was installed.
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();
    let thread = std::thread::Builder::new()
        .name("electricity-signals".to_string())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("could not start the signal-handling thread's own runtime");
            runtime.block_on(async move {
                let mut signals = Signals::watch(&token);
                // Every handler is in place now -- safe to let
                // `arm_signals` return.
                let _ = ready_tx.send(());
                if held_back_by_a_test() {
                    stop_for_thread.notified().await;
                    return signals;
                }
                loop {
                    let signum = tokio::select! {
                        _ = stop_for_thread.notified() => return signals,
                        signum = signals.next() => signum,
                    };
                    if token.leaves_alone(signum) {
                        // It isn't for the run, so it is no first signal either.
                        continue;
                    }
                    token.put_aside(signum, |last_words| {
                        electricity::kill_every_process();
                        electricity::put_terminal_back();
                        write_stderr(last_words);
                        std::process::exit(Signal::Sigterm.exit_code());
                    });
                    let first = token.request(signum);
                    if !first {
                        if signum == SIGHUP {
                            // Never a second signal (issue #431's Signals
                            // section) -- a closed terminal can deliver SIGHUP
                            // twice in quick succession, and the second must
                            // not race whichever signal actually cancelled this
                            // run to `std::process::exit`.
                            continue;
                        }
                        // A genuine second signal: everything the run has
                        // started ends with it, also what is just starting
                        // (#796, #1083).
                        electricity::kill_every_process();
                        std::process::exit(match signum {
                            SIGINT => Signal::Sigint.exit_code(),
                            SIGTERM => Signal::Sigterm.exit_code(),
                            _ => unreachable!("only SIGINT/SIGTERM reach this branch"),
                        });
                    }
                }
            })
        })
        .expect("could not start the signal-handling thread");
    ready_rx
        .recv()
        .expect("the signal-handling thread's own ready signal");
    SignalGuard {
        stop,
        thread: Some(thread),
    }
}

/// Whether the signal thread never gets its turn, for a test of what a run does
/// until then.
fn held_back_by_a_test() -> bool {
    cfg!(feature = "test-tools") && std::env::var_os("ELECTRICITY_TEST_HOLD_SIGNALS").is_some()
}

/// Writes *text* to stdout, ignoring any error -- `print!`/`println!`
/// panic on a write error (a closed terminal after SIGHUP, a closed
/// pipe downstream), which would report this run's own exit code as
/// 101 instead of whichever one its own result earned. DESIGN.md §6.5:
/// a stdout/stderr write failure "never stops cleanup, `--out` or the
/// exit code" -- this is the one place that promise is kept, since
/// every other caller in this file goes through here rather than the
/// panicking macros directly.
///
/// A terminal gets [`electricity::without_controls`] of it, as from cof: some
/// of the text is a document's own. For a program it is data, and as it is.
fn write_stdout(text: &str) {
    let mut out = std::io::stdout().lock();
    let _ = match out.is_terminal() {
        true => out.write_all(electricity::without_controls(text).as_bytes()),
        false => out.write_all(text.as_bytes()),
    };
}

/// [`write_stdout`]'s own stderr counterpart, which only carries words for a
/// reader.
fn write_stderr(text: &str) {
    let text = electricity::without_controls(text);
    let _ = std::io::stderr().lock().write_all(text.as_bytes());
}

/// `cli/logging_setup.py::configure_cli_logging`'s own stderr handler --
/// WARNING and above (`cof run`'s default, never-`--verbose` level:
/// electricity has no `--verbose` flag of its own) formatted as
/// `{levelname}: {message}`, the same `logging.Formatter` the
/// reference's own CLI installs -- written straight through
/// [`write_stderr`], which never buffers across calls, so this is
/// flushed per line the same way Python's own StreamHandler is. Every
/// `log::warn!` this binary's own library dependencies call
/// (electricity-cel's absent-path warning; electricity-vm's
/// dynamic/conditional on_error degradation warnings;
/// electricity-config's "Unknown environment" warning; electricity's
/// own --live-state/--events mid-run write failures) reaches stderr
/// through this one sink (issue #442) -- a no-op until this is
/// installed, same as the reference's own NullHandler default for an
/// embedding caller that never calls configure_cli_logging. Filtered
/// to this workspace's own crates (`enabled`'s own `target`-prefix
/// check): `cli/logging_setup.py`'s own handler sits on Circuitry's
/// own `"circuitry"` logger alone, never the root logger, so a
/// dependency that happens to log doesn't reach `cof run`'s stderr
/// either -- `log`'s `target` defaults to the logging call site's own
/// module path, which for every crate in this workspace starts with
/// `electricity` (hyphens become underscores in a Rust module path),
/// so this is the narrowest prefix that admits all of them and
/// nothing outside this workspace.
struct StderrWarnLogger;

impl log::Log for StderrWarnLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Warn && metadata.target().starts_with("electricity")
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        // `Warn` is the only level any of this binary's own
        // dependencies ever actually emit today (`enabled` above
        // already excludes Info/Debug/Trace) -- Error is handled for
        // forward compatibility with a future log::error! site,
        // matching Python's own logging.WARNING-level threshold
        // admitting both.
        let levelname = match record.level() {
            log::Level::Error => "ERROR",
            log::Level::Warn => "WARNING",
            log::Level::Info => "INFO",
            log::Level::Debug | log::Level::Trace => "DEBUG",
        };
        electricity::others_write();
        write_stderr(&format!("{levelname}: {}\n", record.args()));
    }

    fn flush(&self) {}
}

static WARN_LOGGER: StderrWarnLogger = StderrWarnLogger;

/// Installs [`StderrWarnLogger`] as the `log` crate's global logger, at
/// WARNING and above -- called once, at the very start of [`main`],
/// before any config/document loading that could emit one of these
/// warnings runs.
fn install_warning_logger() {
    let _ = log::set_logger(&WARN_LOGGER);
    log::set_max_level(log::LevelFilter::Warn);
}

/// #471, belt and braces: `user_env::load_user_env`
/// already checks a key/value before ever calling `std::env::set_var`
/// (the one call in this binary's startup path that could panic with
/// a `.env` value in its own message, `failed to set environment
/// variable {key:?} to {value:?}`), so this should never actually
/// fire for that reason -- but a panic anywhere else on the startup
/// path, before `main` has done anything else, would otherwise print
/// through Rust's default hook, which includes the panic's own
/// payload verbatim. Installed first, before even
/// [`install_warning_logger`], so nothing between process start and
/// here can panic through the default hook instead. The payload is
/// never inspected, let alone printed, downcast to `&str` or not --
/// only the location, which is this binary's own source, never a
/// `.env` value.
fn install_secret_safe_panic_hook() {
    std::panic::set_hook(Box::new(|info| match info.location() {
        Some(location) => write_stderr(&format!("electricity panicked at {location}\n")),
        None => write_stderr("electricity panicked\n"),
    }));
}

/// `electricity`'s own non-TTY stdout contract (issue #431's "CLI
/// output" decision, "Same as `cof` when stdout is not a terminal"):
/// success with `--out` prints `{"ok": true, ...}` (#1113), or nothing when
/// this command line has `--quiet`; success without
/// `--out` prints the state JSON; a failure prints `{"ok": false, ...}` regardless of
/// `--out`. `--pretty` governs only the success-without-`--out` case --
/// `--out`'s own file is `electricity::out::write_out`'s job, not this
/// function's. A config error ([`run_action`]'s own early exit) never
/// reaches this function at all -- Circuitry's own `CircuitryGroup.
/// invoke` catches a `ConfigError` *around* the whole CLI command,
/// before `run()`'s own JSON-output logic is ever reached, so a config
/// error prints nothing on stdout, not even the failure payload.
///
/// Returns `Err` when a successful run's own state can't be serialized
/// for stdout (issue #512) -- a value `json_safe_
/// default`/`dumps_default_str` still can't encode (a non-string dict
/// key, ...), distinct from the `Date`/`DateTime`/`Bytes` fallback both
/// engines already handle. Nothing is written to stdout in that case;
/// the caller reports it on stderr and exits nonzero instead, the same
/// as `cof run --json` crashing uncaught on the same document rather
/// than printing a placeholder and exiting 0.
fn print_stdout_contract(
    result: &RunResult,
    out_path: Option<&Path>,
    pretty: bool,
    quiet: bool,
) -> Result<(), String> {
    if !result.ok {
        // `state_out` names *out_path* only when a file was actually
        // written there -- a refusal (or any other `state: None`
        // failure) leaves `--out` unwritten even when `--out` was given
        // (PR #441), so this is `None` whenever
        // `result.state` is, regardless of what the caller asked for.
        let state_out = out_path.filter(|_| result.state.is_some());
        write_stdout(&electricity::out::result_payload(
            Some(result.error.as_deref().unwrap_or("")),
            &result.warnings,
            state_out,
        ));
        return Ok(());
    }
    if out_path.is_some() {
        if !quiet {
            write_stdout(&electricity::out::result_payload(
                None,
                &result.warnings,
                out_path,
            ));
        }
    } else if let Some(state) = &result.state {
        let rendered = electricity::out::render_state_for_stdout(state, pretty)
            .map_err(|err| err.to_string())?;
        write_stdout(&rendered);
        write_stdout("\n");
    }
    Ok(())
}

/// `Warning: ...` lines, and nothing else -- issue #431's "CLI output"
/// decision's own stderr contract (PR #441): a
/// run failure's own error already went out on stdout, inside the
/// `{"ok": false, ...}` payload [`print_stdout_contract`] just wrote --
/// `cli/app.py::run`'s own non-TTY failure path (`json_out`) prints
/// nothing on stderr beyond `_print_run_warnings`'s own `Warning:`
/// lines, never a second `Error:` line too. A bare `Error: <text>` on
/// stderr stays reserved for the two checks that fail *before* `run()`
/// is ever reached at all -- a config error and a missing orchestration
/// (`run_action`'s own early-exit branches, both of which `return`
/// before this function is ever called) -- exactly where Circuitry's
/// own `CircuitryGroup.invoke`/CLI-layer checks report them, on stdout
/// or plain stderr text, never through this JSON-failure path at all.
///
/// `result.warnings` only ever holds this run's own `--events`/
/// `--live-state` write-failure warnings -- the mid-run `WARNING: ...`
/// lines Circuitry's own Python `logging` module emits
/// (`core/dynamic.py`'s/`core/conditional.py`'s own `on_error: skip`/
/// `continue` degradation, a `finally:` that fails after the body
/// already did, `core/tool.py`'s own invalid-timeout warning, ...) take
/// a different path to stderr: each site logs through `log::warn!` at
/// the point it happens (not collected into `RunResult.warnings` at
/// all), and [`StderrWarnLogger`] -- installed once, in [`main`],
/// before this function or [`run_orchestration_with_config`] ever runs
/// -- is what actually writes each one, as `WARNING: <text>`, the
/// moment it is logged (issue #442's "Warning lines on stderr" item).
/// `tests/warnings.rs` and `tests/conformance` both compare those
/// lines against a real `cof run`'s own stderr.
///
/// *said* are those that were printed before the first step.
fn print_stderr_contract(result: &RunResult, said: &[String]) {
    for warning in &result.warnings {
        if !said.contains(warning) {
            print_warning(warning);
        }
    }
}

fn print_warning(warning: &str) {
    write_stderr(&format!("Warning: {warning}\n"));
}

/// The exit code of a run that one of its limits stopped, as `timeout` has it.
const LIMIT_EXIT_CODE: u8 = 124;

/// The process exit code for *result* (issue #431's run-wiring step
/// 21): 0 on success; a signal's own conventional code when one ended
/// the run; 124 for a limit of the run (#1170); 1 for every other failure.
fn exit_code_for(result: &RunResult) -> ExitCode {
    if result.ok {
        return ExitCode::SUCCESS;
    }
    match result.signal {
        Some(signal) => ExitCode::from(signal.exit_code() as u8),
        None if result.limit.is_some() => ExitCode::from(LIMIT_EXIT_CODE),
        None => ExitCode::from(1),
    }
}

/// `cof run`'s own usage-error frame, plain: `Usage:`, `Try ... --help`,
/// a blank line, then `Error: <message>` -- `UsageError.show`'s own
/// shape minus two things DESIGN.md's own row says this build does not
/// reproduce: the invoking program's own name (`cof`'s own argv[0] --
/// `cof`, or `python -m circuitry.cli.app` under the test harness,
/// never fixed across environments either), and the Rich panel
/// (`typer`'s own `rich_markup_mode="rich"`) real `cof run` wraps
/// `Error: ...` in instead of a plain line -- a box whose own width
/// depends on the terminal/`COLUMNS`, so even two real `cof run`
/// invocations don't always render it identically, and a close-match
/// suggestion list (`Possible options: ...`) this hand-written parser
/// does not attempt. *message* is compared against the corresponding
/// substring of `cof run`'s own panel contents, not this whole frame.
fn print_run_usage_error(message: &str) {
    write_stderr(&format!(
        "Usage: electricity run [OPTIONS] [orchestration]\n\
         Try 'electricity run --help' for help.\n\
         \n\
         Error: {message}\n"
    ));
}

/// `--allow-capabilities a,b` -> `["a", "b"]` -- `cli/app.py::
/// _parse_allow_capabilities`'s own split/trim/drop-empty, minus its
/// `frozenset` dedup -- done instead by
/// `electricity_config::allowlist::capability_allow`, which both sorts
/// and deduplicates before this ever reaches `_capability_allow`/the
/// capability-consent gate, the same two-step split `cli/app.py` and
/// `cli/runtime_shim.py::run` make between them.
fn parse_allow_capabilities(value: Option<&str>) -> Vec<String> {
    let Some(value) = value else {
        return Vec::new();
    };
    value
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// What `--last` doesn't take: each of these would make it another run
/// (`cli/app.py::_refuse_beside_last`, in the order of `cof run`'s options).
fn options_refused_beside_last(run_args: &RunArgs) -> Vec<&str> {
    let mut refused = Vec::new();
    if !run_args.orchestration.is_empty() {
        refused.push(run_args.orchestration.as_str());
    }
    for (given, flag) in [
        (run_args.config.is_some(), "--config"),
        (run_args.state.is_some(), "--state"),
        (!run_args.inputs.is_empty(), "-e"),
        (run_args.as_path.is_some(), "--as"),
        (run_args.force, "--force"),
        (run_args.answers.is_some(), "--answers"),
        (run_args.no_ask, "--no-ask"),
        (run_args.profile.is_some(), "--profile"),
        (run_args.adapter.is_some(), "--adapter"),
        (run_args.model.is_some(), "--model"),
    ] {
        if given {
            refused.push(flag);
        }
    }
    refused
}

/// The value of `--max-tokens` or `--max-cost`, or `typer`'s own words for one
/// that isn't a number. What a number has to be is said with the document's and
/// the config's.
fn limit_number(flag: &str, text: &str) -> Result<electricity_value::Value, String> {
    use electricity_value::Value;
    let digits = without_digit_separators(text.trim());
    let (number, kind) = match flag {
        "--max-tokens" => (digits.parse::<i64>().ok().map(Value::from), "integer"),
        _ => (digits.parse::<f64>().ok().map(Value::from), "number"),
    };
    let article = if kind == "integer" { "an" } else { "a" };
    number.ok_or_else(|| {
        format!(
            "Invalid value for '{flag}': Input should be a valid {kind}, unable to parse \
             string as {article} {kind}"
        )
    })
}

/// *text* without each `_` between two digits, as in `200_000`.
fn without_digit_separators(text: &str) -> String {
    let characters: Vec<char> = text.chars().collect();
    let is_digit = |index: usize| characters.get(index).is_some_and(char::is_ascii_digit);
    let is_separator = |index: usize| {
        characters[index] == '_' && index > 0 && is_digit(index - 1) && is_digit(index + 1)
    };
    let kept = (0..characters.len()).filter(|index| !is_separator(*index));
    kept.map(|index| characters[index]).collect()
}

/// *limits* in the order of `runtime.limits`, which their errors have, too.
fn in_order(limits: &electricity_value::Dict) -> electricity_value::Dict {
    let keys = ["time", "tokens", "cost_usd"].map(electricity_value::Value::from);
    let each = keys.into_iter();
    each.filter_map(|key| limits.get(&key).cloned().map(|value| (key, value)))
        .collect()
}

/// The options that count beside `--last`, by their keys in the stash: what
/// the next `--last` and `--resume last` have to find there. Not
/// `--allow-capabilities`, which approves one run.
fn changed_beside_last(run_args: &RunArgs) -> Vec<(&'static str, electricity_value::Value)> {
    use electricity_value::Value;
    let mut changed = Vec::new();
    for (key, path) in [
        ("out", &run_args.out),
        ("live_state", &run_args.live_state),
        ("events", &run_args.events),
    ] {
        if let Some(path) = path {
            changed.push((key, Value::Str(normalize_path_str(path))));
        }
    }
    if let Some(label) = &run_args.label {
        changed.push(("label", Value::Str(label.clone())));
    }
    if run_args.pretty {
        changed.push(("pretty", Value::Bool(true)));
    }
    if run_args.quiet {
        changed.push(("quiet", Value::Bool(true)));
    }
    changed
}

const MISSING_ORCHESTRATION: &str =
    "Error: Missing orchestration. Use --last or provide a path/name.\n";

/// The options that a paused run doesn't take when it goes on
/// (`cli/app.py::_refuse_beside_a_paused_run`).
fn options_refused_beside_a_paused_run(run_args: &RunArgs) -> Vec<&str> {
    let is_named = !run_args.orchestration.is_empty();
    let mut refused = options_refused_beside_last(run_args);
    refused.drain(..usize::from(is_named));
    refused.retain(|flag| *flag != "--force");
    if run_args.steps.until.is_some() {
        refused.push("--until");
    }
    for (key, flag) in [
        ("time", "--max-time"),
        ("tokens", "--max-tokens"),
        ("cost_usd", "--max-cost"),
    ] {
        if run_args
            .limits
            .contains_key(&electricity_value::Value::from(key))
        {
            refused.push(flag);
        }
    }
    refused
}

/// The paused run that `--resume` names, and what repeats it. From here on this process
/// works in the folder of that run.
fn begin_paused_run(run_args: &mut RunArgs) -> Result<Option<(WaitingRun, LastRun)>, String> {
    let named = run_args.resume.as_deref().filter(|id| *id != "last");
    let Some(id) = named.filter(|_| run_args.state.is_none() && !run_args.steps.starts_at_a_step())
    else {
        return Ok(None);
    };
    let Some(paused) = find_paused(id)? else {
        return Ok(None);
    };
    let refused = options_refused_beside_a_paused_run(run_args);
    if !refused.is_empty() {
        return Err(format!(
            "A run that waited goes on with its own inputs and settings, so --resume can't \
             be combined with {} here.",
            refused.join(", ")
        ));
    }
    let arguments = arguments_of(&paused)?;
    check_document_of(&paused, &run_args.orchestration)?;
    check_variables_of(&paused)?;
    if let Some(setting) = arguments.unreplayable_setting() {
        return Err(format!(
            "That run used {setting}, which electricity doesn't have \u{2014} run `cof run \
             --resume {id}` instead."
        ));
    }
    let files = [
        &mut run_args.out,
        &mut run_args.live_state,
        &mut run_args.events,
    ];
    for path in files.into_iter().flatten() {
        if let Ok(absolute) = std::path::absolute(&*path) {
            *path = path_to_string(absolute);
        }
    }
    work_in_its_folder(&paused)?;
    Ok(Some((paused, arguments)))
}

fn run_action(mut run_args: RunArgs) -> ExitCode {
    // `cof run`'s own very first check in `run_cmd`, before anything
    // else -- including config/orchestration resolution, both of which
    // `--last`'s own stash load below needs to run first (issue #760).
    if run_args.resume.is_some() && run_args.last {
        write_stdout("Error: --resume and --last are mutually exclusive.\n");
        return ExitCode::from(1);
    }
    // Not the last run's: a run into a pipe is always stashed as a quiet one.
    let silent_success = run_args.quiet;
    let mut last_stash_update: Option<electricity_value::Dict> = None;
    let mut is_a_changed_replay = false;
    let mut repeats_a_refused_one = false;
    if run_args.last {
        let refused = options_refused_beside_last(&run_args);
        if !refused.is_empty() {
            write_stdout(&format!(
                "Error: --last repeats the last run with its own document, inputs and \
                 settings, so it can't be combined with {}. Run the document itself with \
                 what you want to change.\n",
                refused.join(", ")
            ));
            return ExitCode::from(1);
        }
    }

    // `--last` (issue #760): replay the most recent stashed run's own
    // arguments, the same file/keys `cof run` reads
    // (`cli/last_run.py::read_last_run`) -- before config/orchestration
    // resolution, since the stash itself names both (`cli/app.py::
    // run_cmd`'s own `if last:` block runs first, at ~:1124).
    let mut goes_on_with = None;
    let mut arguments_of_paused = None;
    match begin_paused_run(&mut run_args) {
        Ok(None) if !run_args.last && run_args.orchestration.is_empty() => {
            let id = run_args.resume.as_deref().unwrap_or_default();
            write_stdout(&match (id, &run_args.state) {
                ("last", _) | (_, Some(_)) => MISSING_ORCHESTRATION.to_string(),
                _ => format!(
                    "Error: No run waits for an answer with the id '{id}'. To resume another \
                     one, name its orchestration, too.\n"
                ),
            });
            return ExitCode::from(1);
        }
        Ok(None) => {}
        Ok(Some((paused, arguments))) => {
            goes_on_with = Some(paused);
            arguments_of_paused = Some(arguments);
        }
        Err(message) => {
            write_stdout(&format!("Error: {message}\n"));
            return ExitCode::from(1);
        }
    }
    if run_args.last || arguments_of_paused.is_some() {
        let home = std::env::home_dir();
        let stash = arguments_of_paused.or_else(|| {
            home.as_deref()
                .map(electricity_config::last_run_path)
                .and_then(|path| electricity_config::read_last_run(&path))
                .and_then(|stash| match run_args.steps.starts_at_a_step() {
                    // They start from what a run has saved, so it is one that began.
                    true => stash.begun(),
                    false => {
                        repeats_a_refused_one = stash.never_began();
                        Some(stash.command())
                    }
                })
        });
        let stash = match stash {
            Some(stash) => stash,
            None => {
                // `cof run --last` with no stash at all raises a bare
                // `typer.BadParameter` that nothing in `run_cmd` catches --
                // Click's own top-level handler renders it as a usage
                // error (exit 2), not the exit-1 `console.print`-plus-
                // `typer.Exit` shape every *other* refusal in this
                // function uses (confirmed directly against a real
                // `cof run --last`).
                print_run_usage_error(
                    "Invalid value: No previous run found. Run an orchestration first.",
                );
                return ExitCode::from(2);
            }
        };
        if !stash.ok() {
            // `cof run --last`'s own `_load_last_run` now reads the stash
            // through the same total `read_last_run` this does (issue
            // #776), so a present-but-unreadable/malformed stash raises
            // `typer.BadParameter(stash.error)` -- Click's usage-error exit
            // 2, the same one "no previous run" above uses, rendered as
            // "Invalid value: <message>" -- never a traceback.
            print_run_usage_error(&format!("Invalid value: {}", stash.error));
            return ExitCode::from(2);
        }
        if stash.orchestration().is_empty() {
            // `cof run --last`'s own `_load_last_run` raises the same
            // `typer.BadParameter` for a stash that parses as a JSON
            // object but carries no `orchestration` key -- never the
            // bare `KeyError` the reference used to crash on reading it
            // (issue #776).
            print_run_usage_error(&format!(
                "Invalid value: {} does not name an orchestration.",
                stash.path.display(),
            ));
            return ExitCode::from(2);
        }
        // `--from` and `--set` start from what the last run saved, with its
        // inputs. Its file stays as it is, so this run has none of its own unless
        // `--out` names one.
        let from_the_last = run_args.steps.starts_at_a_step();
        let has_steps = run_args.steps != StepRange::default();
        if from_the_last && stash.out_path().is_none() {
            write_stdout(
                "Error: The last run did not use --out, so it saved no state to start from.\n",
            );
            return ExitCode::from(1);
        }
        if from_the_last {
            run_args.state = stash.out_path().map(path_to_string);
        } else {
            run_args.state = stash.state_path().map(path_to_string);
            run_args.inputs = stash.env_pairs();
            run_args.steps.from = stash.from_step();
            run_args.steps.set = stash.set_pairs();
            run_args.steps.until = run_args.steps.until.take().or_else(|| stash.until_step());
        }
        for (flag, pairs) in [("-e", &run_args.inputs), ("--set", &run_args.steps.set)] {
            if electricity_config::has_redacted_secrets(pairs) {
                write_stdout(&format!(
                    "Error: previous run included redacted secrets in {flag} values.\n"
                ));
                write_stdout(&format!(
                    "Re-run explicitly with the secret supplied via env var or config file \
                     (recommended), or via {flag} for this invocation.\n"
                ));
                return ExitCode::from(1);
            }
        }
        // A stash either engine wrote must read back the same -- except
        // for a setting `cof run` has a flag for and electricity's own
        // CLI doesn't (`--dry-run`, `--skip-preflight`,
        // `--profile-from-state`, `--scoring`/`--routing`/`--decompose`/
        // `--split`, `--decompose-out`, a service profile), or a run
        // `cof run`'s own library-name resolution produced (a bare
        // library name, or `cof run-library`'s remote source) that
        // electricity's own positional orchestration argument -- always a
        // literal path -- has no equivalent for. Replaying any of those
        // silently would drop the setting the original run actually used,
        // so this refuses instead of guessing.
        if let Some(setting) = stash.unreplayable_setting() {
            write_stdout(&format!(
                "Error: the last run used {setting}, which electricity's --last cannot \
                 replay \u{2014} run `cof run --last` instead.\n",
            ));
            return ExitCode::from(1);
        }
        // `cof run`'s own `if last:` block overwrites every one of these
        // from the stash, unless this invocation has an option that
        // counts beside `--last`.
        run_args.orchestration = stash.orchestration();
        run_args.as_path = stash.as_path().map(path_to_string);
        run_args.config = stash.config_path().map(path_to_string);
        // Resolve a relative stashed `orchestration`/`config`/`state`
        // against the working directory *that run* ran from, not this
        // invocation's own cwd (issue #776) -- a stash with no `cwd` key
        // (written before this field existed) is left exactly as given,
        // same as before.
        if let Some(cwd) = stash.cwd() {
            let base = PathBuf::from(&cwd);
            // Replaying from the same directory needs no explicit
            // resolution: a relative path already resolves against
            // today's cwd on its own, the same as a stash with no `cwd`
            // key at all.
            let same_cwd = std::env::current_dir().ok().as_deref() == Some(base.as_path());
            if !same_cwd {
                let mut resolved_names: Vec<&str> = Vec::new();
                if !run_args.orchestration.is_empty()
                    && !Path::new(&run_args.orchestration).is_absolute()
                {
                    run_args.orchestration = path_to_string(base.join(&run_args.orchestration));
                    resolved_names.push("orchestration");
                }
                if let Some(as_path) = run_args.as_path.clone() {
                    if !Path::new(&as_path).is_absolute() {
                        run_args.as_path = Some(path_to_string(base.join(&as_path)));
                        resolved_names.push("as");
                    }
                }
                if let Some(cfg) = run_args.config.clone() {
                    if !Path::new(&cfg).is_absolute() {
                        run_args.config = Some(path_to_string(base.join(&cfg)));
                        resolved_names.push("config");
                    }
                }
                if let Some(state) = run_args.state.clone() {
                    if !Path::new(&state).is_absolute() {
                        run_args.state = Some(path_to_string(base.join(&state)));
                        resolved_names.push("state");
                    }
                }
                if !resolved_names.is_empty() {
                    write_stderr(&format!(
                        "Resolved {} against {} (the last run's working directory).\n",
                        join_resolved_names(&resolved_names),
                        base.display(),
                    ));
                }
            }
        }
        let mut limits = stash.limits();
        limits.extend(run_args.limits.clone());
        let limits = in_order(&limits);
        let mut changed = changed_beside_last(&run_args);
        if !run_args.limits.is_empty() {
            changed.push(("limits", electricity_value::Value::Dict(limits.clone())));
        }
        is_a_changed_replay = has_steps || !changed.is_empty();
        if is_a_changed_replay || repeats_a_refused_one {
            use electricity_value::Value;
            let mut args = stash.args.clone();
            for (key, path) in [
                ("orchestration", Some(&run_args.orchestration)),
                ("as", run_args.as_path.as_ref()),
                ("config", run_args.config.as_ref()),
                ("state", run_args.state.as_ref()),
            ] {
                if let Some(path) = path {
                    args.insert(Value::Str(key.to_string()), Value::Str(path.clone()));
                }
            }
            if from_the_last {
                let out = run_args.out.as_deref().map(normalize_path_str);
                args.insert(Value::from("out"), out.map_or(Value::None, Value::Str));
                args.insert(Value::from("env_vars"), Value::None);
                args.insert(Value::from("from_run"), Value::None);
            }
            if let Ok(cwd) = std::env::current_dir() {
                insert_steps(&mut args, &run_args.steps, &cwd);
                args.insert(
                    Value::Str("cwd".to_string()),
                    Value::Str(cwd.display().to_string()),
                );
            }
            for (key, value) in changed {
                args.insert(Value::Str(key.to_string()), value);
            }
            last_stash_update = Some(args);
        }
        if run_args.out.is_none() && !from_the_last {
            run_args.out = stash.out_path().map(path_to_string);
        }
        run_args.pretty |= stash.pretty();
        if run_args.live_state.is_none() {
            run_args.live_state = stash.live_state_path().map(path_to_string);
        }
        if run_args.events.is_none() {
            run_args.events = stash.events_path().map(path_to_string);
        }
        if run_args.label.is_none() {
            run_args.label = stash.label();
        }
        run_args.limits = limits;
        run_args.quiet |= stash.quiet();
        // `--allow-capabilities` stays this invocation's own: it approves one
        // run, and what a library child does may have changed since the last.
        run_args.profile = stash.profile();
        run_args.adapter = stash.adapter();
        run_args.model = stash.model();
        run_args.answers = stash.answers();
        run_args.no_ask = stash.no_ask();
    }

    let answers = match run_args
        .answers
        .as_deref()
        .map(electricity::read_answers)
        .transpose()
    {
        Ok(answers) => answers,
        Err(message) => {
            write_stdout(&format!("Error: --answers: {message}\n"));
            return ExitCode::from(1);
        }
    };

    // Armed *before* config load (issue
    // #431's own step 1), on a dedicated OS thread with its own Tokio
    // runtime -- responsive to a signal even while this thread is deep
    // in the synchronous config/document load and every pre-execution
    // check that follows, none of which ever awaits anything of its
    // own. Disarmed only once `--out` has actually been written, below.
    let token = CancellationToken::new();
    let mut signal_guard = arm_signals(token.clone());

    // Step 1 of issue #431's run-wiring table: a config error exits 1
    // with Circuitry's own text, on stderr alone -- Circuitry's
    // `CircuitryGroup.invoke` catches a `ConfigError` *around* the
    // whole CLI command, before `run()`'s own JSON-output logic is
    // ever reached, so unlike every other failure this prints no
    // stdout payload at all, `--out` or not (PR #441).
    // `config_error_for_run` resolves config exactly once for this
    // whole invocation, at `cof run`'s own point in its resolution
    // order (`cli/app.py` resolves config at ~:1127, before the
    // missing-orchestration/bad-`-e` checks below) -- so logging stays
    // on here: a resolve-time warning (electricity-config's own
    // "Unknown environment ...", issue #442) must print even when one
    // of those checks then ends the run early, exactly as it would for
    // `cof run`. The resolved config is threaded through to
    // `run_orchestration_with_config` below rather than resolved a
    // second time, so that warning never fires twice. `run_args.config`
    // is `None` for `electricity run` without `--config` (issue #728):
    // `config_error_for_run` then discovers it (`CIRCUITRY_CONFIG`, a
    // trusted project config in *cwd*, the global config), the same
    // branch the legacy two-positional form -- always `Some` -- never
    // takes.
    let explicit_config_path = run_args.config.as_ref().map(PathBuf::from);
    let cwd_for_stash = std::env::current_dir().ok();
    let cwd = cwd_for_stash.clone().unwrap_or_else(|| PathBuf::from("."));
    let (cfg, config_warnings) =
        match electricity::config_error_for_run(explicit_config_path.as_deref(), &cwd) {
            Ok(resolved) => resolved,
            Err(message) => {
                signal_guard.disarm();
                write_stderr(&format!("Error: {message}\n"));
                return ExitCode::from(1);
            }
        };

    // `cof`'s own "Orchestration not found" check (`_resolve_orchestration`)
    // happens in the CLI layer *before* `-e` is ever parsed
    // (`cli/app.py` resolves the document at ~:1150, `_parse_env_vars`
    // only at ~:1270) -- checked here, before step 2 below, for the
    // same reason (PR #441: `-e badtext` plus a
    // missing document must still exit 1, not 2). Unlike the config-
    // error check above, `cof` prints this one on *stdout*
    // (`console.print`, not `err_console.print` -- `app.py:1156`), so
    // this does too; electricity's own positional orchestration
    // argument is always a literal path (no library-name resolution,
    // unlike `cof run <name>`), so this is a plain existence check. The
    // accompanying `Tip: run cof list ...` line cof also prints is left
    // out on purpose: electricity has no `list` subcommand of its own
    // for it to name.
    let mut orchestration_path = PathBuf::from(&run_args.orchestration);
    let mut text = None;
    if let Some(as_path) = &run_args.as_path {
        let as_path = PathBuf::from(as_path);
        match DocumentText::read(&orchestration_path, &as_path, cfg.runtime.as_ref()) {
            Ok(read) => text = Some(read),
            Err(message) => {
                signal_guard.disarm();
                write_stdout(&format!("Error: {message}\n"));
                return ExitCode::from(1);
            }
        }
        orchestration_path = as_path;
    } else if !orchestration_path.is_file() {
        signal_guard.disarm();
        // `cli/app.py::run_cmd`'s own `_print_run_warnings(cfg.
        // resolution_warnings())`, right before its own `Tip: ...` line
        // (electricity's own note just above on why that line itself
        // isn't printed): a skipped project config's warning must still
        // reach stderr here, not only on a run that gets far enough to
        // reach `print_stderr_contract`'s own copy of the same text.
        for warning in &config_warnings {
            write_stderr(&format!("Warning: {warning}\n"));
        }
        write_stdout(&format!(
            "Error: Orchestration not found: {}\n",
            run_args.orchestration
        ));
        return ExitCode::from(1);
    }

    // Step 2: `electricity::parse_inputs`'s own malformed-`-e` text,
    // Circuitry's own `BadParameter` message word for word (issue
    // #429): `parse_flags` only checks that `-e` has *some* value,
    // saying nothing about whether that value itself contains `=` -- a
    // value with no `=` (`-e badtext`) reaches this, `cli/app.py::
    // _parse_env_vars`'s own check proper.
    let inputs = match electricity::parse_inputs(&run_args.inputs) {
        Ok(inputs) => inputs,
        Err(message) => {
            signal_guard.disarm();
            if run_args.via_run {
                // `click.BadParameter`'s own `Invalid value: <message>`
                // prefix (`cof run`'s own panel contents for the same
                // malformed `-e` entry) -- `message` itself already
                // matches `_parse_env_vars`'s own text word for word.
                print_run_usage_error(&format!("Invalid value: {message}"));
            } else {
                let usage = usage();
                write_stderr(&format!("electricity: {message}\n{usage}\n"));
            }
            return ExitCode::from(2);
        }
    };

    // Only the literal flag -- DESIGN.md §6.8's own "--resume with no
    // explicit --out writes back to the file it resumed from" default
    // ranks *below* a loaded `--profile`'s own `out:` (`cli/
    // effective_settings.py::resolve_effective_settings`'s own `cli >
    // profile > resume source > default` order), so it is passed to
    // `RunRequest::resume_default_out` instead and applied inside
    // `electricity` (lib)'s own effective-settings resolution, at that
    // tier, not folded into this CLI-level `out_path` (which ranks
    // above a profile unconditionally).
    let out_path = run_args.out.clone().map(PathBuf::from);

    // `--resume` (issue #727, extended by #760): `--state <file>` names
    // the saved state to resume from directly; `--resume last` resolves
    // it through the same `--last` stash `--last` itself reads
    // (`cli/last_run.py::read_last_run`) -- the prior run's own `--out`.
    // A bare run-id (`cof run`'s own `runtime.persistence` lookup) stays
    // refused. Every refusal below fails the same way `cof run`'s own
    // `_resolve_resume_state` does for all three sources -- a pre-run
    // `typer.BadParameter` the caller re-raises as `typer.Exit(code=1)`,
    // writing no state at all (DESIGN.md §6.9's own exit-code table) --
    // through the ordinary `RunResult`/`exit_code_for` path, exit 1,
    // never `ExitCode::from(2)`.
    let mut resume_state_path = run_args.state.clone().map(PathBuf::from);
    let mut resume_default_out_path: Option<PathBuf> = None;
    let starts_at_a_step = run_args.steps.starts_at_a_step();
    if starts_at_a_step && run_args.state.is_none() && run_args.resume.is_none() {
        signal_guard.disarm();
        write_stdout(
            "Error: --from and --set start from an earlier run. Name its state with --state \
             <file>, --resume last, --resume <run-id> or --last.\n",
        );
        return ExitCode::from(1);
    }
    if run_args.resume.is_some() {
        let refusal = if let Some(paused) = &goes_on_with {
            resume_state_path = Some(state_file_of(paused));
            None
        } else if run_args.state.is_some() {
            resume_default_out_path = run_args.state.clone().map(PathBuf::from);
            None
        } else if run_args.resume.as_deref() == Some("last") {
            let home = std::env::home_dir();
            let stash = home
                .as_deref()
                .map(electricity_config::last_run_path)
                .and_then(|path| electricity_config::read_last_run(&path))
                .and_then(electricity_config::LastRun::begun);
            match &stash {
                None => Some("No previous run found \u{2014} nothing to resume from.".to_string()),
                Some(stash) if !stash.ok() => {
                    Some(format!("{} Nothing to resume from.", stash.error))
                }
                Some(stash) => {
                    let stashed_orchestration = stash.document();
                    let normalized_orchestration = normalize_path_str(
                        run_args.as_path.as_ref().unwrap_or(&run_args.orchestration),
                    );
                    if stashed_orchestration != normalized_orchestration {
                        Some(format!(
                            "The last run was '{stashed_orchestration}', not {} \u{2014} run \
                             that orchestration again, or pass --state <file> to resume a \
                             specific saved state instead of 'last'.",
                            normalized_orchestration
                        ))
                    } else {
                        match stash.out_path() {
                            None => Some(
                                "The last run did not use --out, so it saved no state to \
                                 resume from."
                                    .to_string(),
                            ),
                            Some(stash_out_path) if !stash_out_path.exists() => Some(format!(
                                "The last run's --out file is gone: state file not found: {}",
                                stash_out_path.display()
                            )),
                            Some(stash_out_path) => {
                                resume_state_path = Some(stash_out_path.clone());
                                resume_default_out_path = Some(stash_out_path);
                                None
                            }
                        }
                    }
                }
            }
        } else {
            // `cof run --resume <run-id>` needs the orchestration's own
            // `runtime.persistence` backend, which stays refused on
            // electricity.
            Some(
                "No run with this id waits for an answer, and to resume another one by its \
                 id needs this orchestration's runtime.persistence backend, which stays \
                 refused on electricity -- pass --state <file> naming a saved state \
                 directly, or --resume last, instead."
                    .to_string(),
            )
        };
        if let Some(message) = refusal {
            signal_guard.disarm();
            let result = RunResult {
                ok: false,
                out_path: None,
                state: None,
                error: Some(message),
                warnings: config_warnings.clone(),
                signal: None,
                limit: None,
                resume_refused: true,
                began: false,
            };
            if let Err(err) = print_stdout_contract(&result, None, run_args.pretty, silent_success)
            {
                print_stderr_contract(&result, &[]);
                write_stderr(&format!(
                    "electricity: could not serialize run state: {err}\n"
                ));
                return ExitCode::from(1);
            }
            print_stderr_contract(&result, &[]);
            return exit_code_for(&result);
        }
    }

    if starts_at_a_step {
        // The earlier run's file is never where this one is saved without being
        // asked, and `--last` starts from it once more.
        resume_default_out_path = None;
        run_args.state = resume_state_path.clone().map(path_to_string);
        let live_state = run_args.live_state.as_deref().map(Path::new);
        let written = [("--out", out_path.as_deref()), ("--live-state", live_state)];
        let problem = written
            .into_iter()
            .find_map(|(what, path)| source_file_error(resume_state_path.as_deref(), what, path));
        if let Some(problem) = problem {
            signal_guard.disarm();
            write_stdout(&format!("Error: {problem}\n"));
            return ExitCode::from(1);
        }
    }
    let mut arguments = last_stash_update.unwrap_or_else(|| {
        last_run_stash_args(
            &run_args,
            resume_default_out_path.as_deref(),
            !std::io::stdout().is_terminal(),
            cwd_for_stash.as_deref(),
        )
    });
    let first = goes_on_with.as_ref().and_then(|run| {
        run.data
            .get(&electricity_value::Value::from("arguments"))?
            .as_dict()
    });
    if let Some(first) = first {
        // `--last` repeats all of it, from its own start.
        for key in ["env_vars", "state"].map(electricity_value::Value::from) {
            let of_first = first.get(&key).cloned();
            arguments.insert(key, of_first.unwrap_or(electricity_value::Value::None));
        }
    }
    let req = RunRequest {
        config_path: explicit_config_path,
        orchestration_path,
        text,
        inputs,
        out_path: out_path.clone(),
        pretty: run_args.pretty,
        live_state_path: run_args.live_state.clone().map(PathBuf::from),
        events_path: run_args.events.clone().map(PathBuf::from),
        profile_path: run_args.profile.clone().map(PathBuf::from),
        allow_capabilities: parse_allow_capabilities(run_args.allow_capabilities.as_deref()),
        config_warnings,
        adapter_override: run_args.adapter.clone(),
        model_override: run_args.model.clone(),
        label_override: run_args.label.clone(),
        limits: run_args.limits.clone(),
        armed: true,
        state_path: resume_state_path,
        resume: run_args.resume.is_some() && !starts_at_a_step,
        resume_default_out: resume_default_out_path.clone(),
        force: run_args.force,
        steps: run_args.steps.clone(),
        answers,
        no_ask: run_args.no_ask,
        arguments: Some(arguments.clone()),
        goes_on_with,
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("could not start the electricity async runtime");
    let said = std::cell::RefCell::new(Vec::new());
    let say_at_once = |warning: &str| {
        print_warning(warning);
        said.borrow_mut().push(warning.to_string());
    };
    let result = runtime.block_on(electricity::run_orchestration_with_config(
        cfg,
        &req,
        &token,
        &say_at_once,
    ));
    let said = said.into_inner();
    // Issue #721's own follow-up: a `service` teardown or stop a
    // cancelled run's own `select!` dropped mid-flight keeps running
    // on a task spawned off that drop, tracked for exactly this join --
    // on the same runtime the run itself used, so its own reactor
    // (timers, the state directory's lock) keeps driving it forward.
    // A no-op whenever nothing is outstanding, which is every run that
    // never touches the `service` tool, or finishes without being cut
    // short mid-signal.
    runtime.block_on(electricity::join_pending_teardowns());
    // To drop the runtime would wait for what still runs on its blocking threads,
    // and nothing ends the lookup of a host name before a name server answers. The
    // others there only look something up for `service`, too.
    runtime.shutdown_background();
    // Here, and not only in `main`: a signal must not cut it short.
    write_leftover_export_once();

    // `None` for a run that never began, so that the file keeps what an earlier
    // one saved.
    let effective_out_path = result.out_path.clone();

    if let Some(path) = &effective_out_path {
        if let Some(state) = &result.state {
            if let Err(err) = electricity::out::write_out(path, state, run_args.pretty) {
                signal_guard.disarm();
                write_stderr(&format!(
                    "electricity: could not write --out {}: {err}\n",
                    path.display()
                ));
                return ExitCode::from(1);
            }
        }
    }

    // Stash for `--last`/`--resume last` (issue #760) -- success or
    // failure, same as `cof run`'s own `_save_last_run` (`cli/app.py`'s
    // own comment: "a failed run must leave a stash too, or `--resume
    // last` would have no record to find its --out through"), skipped
    // only when this run itself replayed one via `--last` (`cli/app.py`'s
    // own guard) -- a plain replay must never overwrite the stash it
    // just read, unless it repeats a command that was refused and begins
    // now, or has an option that counts beside `--last`, which makes it
    // another run to repeat -- or when `result.resume_refused`: `cli/app.py::
    // _resolve_resume_state`'s own document-hash refusal raises entirely
    // in the CLI layer, before `cof run`'s own `run()` (and so
    // `_save_last_run`) is ever reached, so a refused resume must leave
    // the stash exactly as it found it too. Best-effort:
    // `electricity_config::write_last_run` already swallows a write
    // failure silently, exactly as the reference does.
    let begins_at_last = repeats_a_refused_one && result.began;
    if is_a_changed_replay || begins_at_last || (!run_args.last && !result.resume_refused) {
        if let Some(home) = std::env::home_dir() {
            electricity_config::write_last_run(
                &electricity_config::last_run_path(&home),
                arguments,
                result.began,
            );
        }
    }

    // The files are written. A state can be longer than what a pipe holds, and
    // nobody has to read it: from here on a signal ends this process. The summary
    // of a run is short, and somebody waits for it, so it is still written whole.
    if result.ok && effective_out_path.is_none() {
        signal_guard.disarm();
    }
    let result = result.after_a_late_signal(&token);

    if let Err(err) = print_stdout_contract(
        &result,
        effective_out_path.as_deref(),
        run_args.pretty,
        silent_success,
    ) {
        print_stderr_contract(&result, &said);
        write_stderr(&format!(
            "electricity: could not serialize run state: {err}\n"
        ));
        return ExitCode::from(1);
    }
    print_stderr_contract(&result, &said);
    signal_guard.disarm();
    // One that came with the summary, which can already say that the run finished.
    exit_code_for(&result.after_a_late_signal(&token))
}

/// The leftover-replies export (`main`'s own comment), unless it is written.
fn write_leftover_export_once() {
    static WRITTEN: std::sync::Once = std::sync::Once::new();
    WRITTEN.call_once(electricity::write_leftover_export);
}

/// Issue #478's own exit-path wiring: no document can make a
/// `scripted` adapter load until `prompt` support lands, so `tests/
/// leftover_export.rs` has no other way to exercise
/// `electricity::write_leftover_export`'s own real call site end to
/// end. When `test-tools` is enabled (never in a plain build) and
/// `ELECTRICITY_TEST_SCRIPTED_REGISTER_REPLIES_FILE` names a replies
/// file, this builds a real `scripted` adapter over it and calls
/// `check()` -- the same lazy-load-then-register path `generate()`
/// takes (`ScriptedAdapter::ensure_loaded`), registering a full,
/// untouched instance for the leftover-replies export before anything
/// else in this process runs. A malformed replies file, or one this
/// process can't read, is silently skipped -- this hook exists only to
/// drive the export's own wiring, never to make the run itself fail on
/// a test fixture's own mistake.
#[cfg(feature = "test-tools")]
fn register_test_only_scripted_adapter() {
    const VAR: &str = "ELECTRICITY_TEST_SCRIPTED_REGISTER_REPLIES_FILE";
    let Some(replies_file) = std::env::var_os(VAR) else {
        return;
    };
    let mut cfg = electricity_value::Dict::new();
    cfg.insert(
        electricity_value::Value::Str("replies_file".to_string()),
        electricity_value::Value::Str(replies_file.to_string_lossy().into_owned()),
    );
    let Ok(adapter) = electricity_adapters::scripted::build_scripted(
        "scripted",
        &electricity_value::Value::Dict(cfg),
    ) else {
        return;
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a tiny current-thread runtime for this test-only check() call");
    runtime.block_on(adapter.check());
}

#[cfg(not(feature = "test-tools"))]
fn register_test_only_scripted_adapter() {}

fn main() -> ExitCode {
    install_secret_safe_panic_hook();
    install_warning_logger();
    register_test_only_scripted_adapter();
    // `args_os` + lossy conversion instead of `args()`, which panics on a
    // non-UTF-8 argument.
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let action = classify(&args);
    // Issue #468: `cof`'s own root callback (`cli/app.py::_root`) loads
    // the user's private `.env` for every subcommand, *before* that
    // subcommand's own argument parsing can fail with a usage error --
    // Click has already run the group callback by the time a
    // subcommand's own missing/invalid argument raises (#471).
    // The one exception is `-V`/`-h`: `_root`'s `--version`
    // callback is `is_eager=True`, short-circuiting before `_root`'s
    // own body -- `cof --version` never loads the file or prints its
    // warnings, so neither does this. Loading here, once, before
    // `Action` is even matched on, also replaces the two separate
    // `user_env::load_user_env()` calls `run_action`/`Action::DumpIr`
    // used to make themselves -- still before the signal-handling
    // thread or the Tokio runtime [`run_action`] goes on to create,
    // the one place in this binary's lifetime mutating the process
    // environment from a single thread is always sound.
    if !matches!(
        action,
        Action::Version | Action::Help | Action::Man { .. } | Action::DumpOptionTable
    ) {
        user_env::load_user_env();
    }
    let exit_code = match action {
        Action::Version => {
            write_stdout(&format!("{}\n", electricity::version_string()));
            ExitCode::SUCCESS
        }
        Action::Help => {
            let usage = usage();
            write_stdout(&format!("{usage}\n"));
            ExitCode::SUCCESS
        }
        Action::Run(run_args) => run_action(run_args),
        // `cli/app.py::run_cmd`'s own check (issue #728): "Error:
        // Missing orchestration. Use --last or provide a path/name.",
        // on stdout (`console.print`, not `err_console.print`), exit
        // 1 -- not a usage error (exit 2), since cof's own positional
        // is `Optional[str]` precisely to let `--last` stand in for
        // it. electricity has no `--last` of its own (#727's own
        // scope) and omits cof's accompanying `cof list` tip, same as
        // the legacy form's own "Orchestration not found" message
        // does, for the same reason.
        Action::MissingOrchestration => {
            write_stdout(MISSING_ORCHESTRATION);
            ExitCode::from(1)
        }
        Action::DumpIr(config_path, orchestration_path, raw_inputs) => {
            match electricity::parse_inputs(&raw_inputs) {
                Ok(inputs) => match electricity::dump_ir(
                    Path::new(&config_path),
                    Path::new(&orchestration_path),
                    &inputs,
                ) {
                    Ok(json) => {
                        write_stdout(&format!("{json}\n"));
                        ExitCode::SUCCESS
                    }
                    Err(message) => {
                        write_stderr(&format!("{message}\n"));
                        ExitCode::from(1)
                    }
                },
                Err(message) => {
                    let usage = usage();
                    write_stderr(&format!("electricity: {message}\n{usage}\n"));
                    ExitCode::from(2)
                }
            }
        }
        Action::UsageError(message) => {
            let usage = usage();
            write_stderr(&format!("electricity: {message}\n{usage}\n"));
            ExitCode::from(2)
        }
        Action::RunUsageError(message) => {
            print_run_usage_error(&message);
            ExitCode::from(2)
        }
        Action::Man { page, roff } => show_man_page(page, roff),
        Action::ManUsageError(message) => {
            write_stderr(&format!(
                "electricity man: {message}\nPages: electricity, run\n"
            ));
            ExitCode::from(2)
        }
        Action::DumpOptionTable => {
            write_stdout(&dump_option_table());
            ExitCode::SUCCESS
        }
    };
    // The leftover-replies export (electricity/docs/spec/scripted-
    // replies.md §7, issue #478): Circuitry's own `atexit` hook runs
    // on every normal interpreter exit -- 0, 1, 2, and the *first*
    // signal's own handled exit (`cli/interrupts.py`'s cooperative
    // cancellation, which still reaches `sys.exit`) -- but never on a
    // *second* SIGINT/SIGTERM's `os._exit`, which skips `atexit`
    // entirely. The same set is covered here: every path through `main`
    // ends up at this call (including every signal exit `run_action`
    // itself returns for, via `exit_code_for`), which does nothing if
    // `run_action` has written the export already, while a second
    // signal's own hard exit (`arm_signals`'s own `std::process::exit`
    // call) never reaches this function at all.
    write_leftover_export_once();
    exit_code
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use log::Log;

    /// A console that closes: its handlers run until the system ends the process,
    /// and the run has to end before that.
    #[cfg(windows)]
    #[test]
    fn a_run_ends_while_a_console_handler_still_runs() {
        use electricity_platform::test_support::{
            CONSOLE_HANDLER_RUNS, in_a_console_of_its_own, while_a_console_handler_runs,
        };
        if !in_a_console_of_its_own("unit_tests::a_run_ends_while_a_console_handler_still_runs") {
            return;
        }
        let mut guard = arm_signals(CancellationToken::new());
        let took = while_a_console_handler_runs(|| guard.disarm());
        assert!(took < CONSOLE_HANDLER_RUNS / 2, "{took:?}");
    }

    fn warn_metadata(target: &str) -> log::Metadata<'_> {
        log::Metadata::builder()
            .level(log::Level::Warn)
            .target(target)
            .build()
    }

    #[test]
    fn the_warning_logger_admits_this_workspaces_own_crate_targets() {
        for target in [
            "electricity_vm::exec::dynamic",
            "electricity_config::config",
            "electricity",
        ] {
            assert!(
                StderrWarnLogger.enabled(&warn_metadata(target)),
                "{target} should be admitted"
            );
        }
    }

    #[test]
    fn the_warning_logger_ignores_a_record_from_outside_this_workspace() {
        assert!(!StderrWarnLogger.enabled(&warn_metadata("some_other_crate")));
    }

    #[test]
    fn version_flag_wins_over_everything() {
        assert!(matches!(
            classify(&["--version".to_string(), "bogus".to_string()]),
            Action::Version
        ));
    }

    #[test]
    fn version_flag_wins_even_over_an_unknown_flag() {
        assert!(matches!(
            classify(&["--bogus".to_string(), "--version".to_string()]),
            Action::Version
        ));
    }

    #[test]
    fn help_flag_is_recognized() {
        assert!(matches!(classify(&["--help".to_string()]), Action::Help));
        assert!(matches!(classify(&["-h".to_string()]), Action::Help));
    }

    /// Ties `USAGE`'s own "runs ... documents only" / "refused" lists
    /// to `Supported::current()`'s own flags, so flipping one
    /// (`loop_`/`use_` already did) can't leave this text stale --
    /// each name in the mapping below must appear in exactly one of the
    /// two lists, matching whichever side its own flag says.
    #[test]
    fn usage_text_matches_supported_current_for_every_gated_effect_type() {
        let supported_list = USAGE_PREAMBLE
            .split("it runs ")
            .nth(1)
            .expect("USAGE_PREAMBLE names what it runs")
            .split(" documents")
            .next()
            .expect("USAGE_PREAMBLE's own \"documents only\" phrase")
            .split('/')
            .collect::<Vec<_>>();
        let refused_list = USAGE_PREAMBLE
            .split('(')
            .nth(1)
            .expect("USAGE_PREAMBLE names what it refuses, parenthesized")
            .split(',')
            .next()
            .expect("USAGE's own refused-list prefix, before the first comma")
            .split('/')
            .collect::<Vec<_>>();

        let supported = electricity_bytecode::Supported::current(&[]);
        let gated: [(&str, bool); 5] = [
            ("prompt", supported.prompt),
            ("loop", supported.loop_),
            ("use", supported.use_),
            ("yield", supported.yield_),
            ("reflector", supported.reflector),
        ];
        for (name, is_supported) in gated {
            if is_supported {
                assert!(
                    supported_list.contains(&name),
                    "{name} is supported (Supported::current) but missing from USAGE's own \
                     \"runs ... documents only\" list: {supported_list:?}"
                );
                assert!(
                    !refused_list.contains(&name),
                    "{name} is supported (Supported::current) but still named in USAGE's own \
                     refused list: {refused_list:?}"
                );
            } else {
                assert!(
                    refused_list.contains(&name),
                    "{name} is refused (Supported::current) but missing from USAGE's own \
                     refused list: {refused_list:?}"
                );
                assert!(
                    !supported_list.contains(&name),
                    "{name} is refused (Supported::current) but still named in USAGE's own \
                     \"runs ... documents only\" list: {supported_list:?}"
                );
            }
        }
    }

    #[test]
    fn no_args_is_a_usage_error() {
        assert!(matches!(classify(&[]), Action::UsageError(_)));
    }

    #[test]
    fn unknown_flag_is_a_usage_error() {
        assert!(matches!(
            classify(&["--bogus".to_string()]),
            Action::UsageError(_)
        ));
    }

    #[test]
    fn unknown_flag_after_the_positionals_is_also_a_usage_error() {
        // Issue #431 tightens this from the pre-#431 preview
        // CLI, which let a trailing unknown flag fall through to the
        // (always-refusing) run path instead.
        assert!(matches!(
            classify(&[
                "config.json".to_string(),
                "orchestration.yml".to_string(),
                "--bogus".to_string(),
            ]),
            Action::UsageError(_)
        ));
    }

    #[test]
    fn positional_args_are_a_run_request() {
        assert!(matches!(
            classify(&["config.json".to_string(), "orchestration.yml".to_string()]),
            Action::Run(_)
        ));
    }

    #[test]
    fn known_run_flag_in_first_position_is_a_run_request() {
        assert!(matches!(
            classify(&[
                "-e".to_string(),
                "k=v".to_string(),
                "config.json".to_string(),
                "orchestration.yml".to_string()
            ]),
            Action::Run(_)
        ));
        assert!(matches!(
            classify(&[
                "--profile".to_string(),
                "p".to_string(),
                "config.json".to_string(),
                "orchestration.yml".to_string()
            ]),
            Action::Run(_)
        ));
    }

    #[test]
    fn every_new_run_flag_parses_in_any_position() {
        match classify(&[
            "--out".to_string(),
            "state.json".to_string(),
            "config.json".to_string(),
            "orchestration.yml".to_string(),
            "--pretty".to_string(),
            "--live-state".to_string(),
            "live.json".to_string(),
            "--events".to_string(),
            "events.jsonl".to_string(),
        ]) {
            Action::Run(run_args) => {
                assert_eq!(run_args.config.as_deref(), Some("config.json"));
                assert_eq!(run_args.orchestration, "orchestration.yml");
                assert_eq!(run_args.out.as_deref(), Some("state.json"));
                assert!(run_args.pretty);
                assert_eq!(run_args.live_state.as_deref(), Some("live.json"));
                assert_eq!(run_args.events.as_deref(), Some("events.jsonl"));
            }
            _ => panic!("expected Run"),
        }
    }

    #[test]
    fn a_value_flag_with_no_following_argument_is_a_usage_error() {
        for flag in ["--out", "--live-state", "--events", "--profile"] {
            assert!(
                matches!(
                    classify(&[
                        "config.json".to_string(),
                        "orchestration.yml".to_string(),
                        flag.to_string(),
                    ]),
                    Action::UsageError(_)
                ),
                "{flag} with no value should be a usage error"
            );
        }
    }

    #[test]
    fn dump_ir_flag_selects_the_first_two_positionals_as_config_and_orchestration() {
        match classify(&[
            "config.json".to_string(),
            "orchestration.yml".to_string(),
            "--dump-ir".to_string(),
        ]) {
            Action::DumpIr(config, orchestration, _) => {
                assert_eq!(config, "config.json");
                assert_eq!(orchestration, "orchestration.yml");
            }
            _ => panic!("expected DumpIr"),
        }
    }

    #[test]
    fn dump_ir_flag_recognized_in_first_position_too() {
        assert!(matches!(
            classify(&[
                "--dump-ir".to_string(),
                "config.json".to_string(),
                "orchestration.yml".to_string(),
            ]),
            Action::DumpIr(_, _, _)
        ));
    }

    #[test]
    fn dump_ir_with_no_positionals_is_a_usage_error() {
        assert!(matches!(
            classify(&["--dump-ir".to_string()]),
            Action::UsageError(_)
        ));
    }

    #[test]
    fn dump_ir_picks_the_first_two_positionals_not_the_last() {
        match classify(&[
            "config.json".to_string(),
            "orchestration.yml".to_string(),
            "extra.yml".to_string(),
            "--dump-ir".to_string(),
        ]) {
            Action::DumpIr(config, orchestration, _) => {
                assert_eq!(config, "config.json");
                assert_eq!(orchestration, "orchestration.yml");
            }
            _ => panic!("expected DumpIr"),
        }
    }

    #[test]
    fn bare_dash_not_in_first_position_is_still_a_run_request() {
        assert!(matches!(
            classify(&[
                "config.json".to_string(),
                "orchestration.yml".to_string(),
                "-".to_string(),
            ]),
            Action::Run(_)
        ));
    }

    #[test]
    fn e_values_are_collected_in_order_for_a_run_request() {
        match classify(&[
            "config.json".to_string(),
            "orchestration.yml".to_string(),
            "-e".to_string(),
            "name=World".to_string(),
        ]) {
            Action::Run(run_args) => assert_eq!(run_args.inputs, vec!["name=World".to_string()]),
            _ => panic!("expected Run"),
        }
    }

    #[test]
    fn e_values_are_collected_for_a_dump_ir_request_too() {
        match classify(&[
            "config.json".to_string(),
            "orchestration.yml".to_string(),
            "--dump-ir".to_string(),
            "-e".to_string(),
            "name=World".to_string(),
        ]) {
            Action::DumpIr(_, _, inputs) => assert_eq!(inputs, vec!["name=World".to_string()]),
            _ => panic!("expected DumpIr"),
        }
    }

    #[test]
    fn trailing_e_with_no_value_is_a_usage_error() {
        assert!(matches!(
            classify(&[
                "config.json".to_string(),
                "orchestration.yml".to_string(),
                "-e".to_string(),
            ]),
            Action::UsageError(_)
        ));
    }

    #[test]
    fn osis_own_invocation_shape_still_parses() {
        // oscilloscope's `ElectricityEngine` (`oscilloscope/crates/
        // oscilloscope-core/src/engine.rs`) passes `<config> <doc> -e
        // k=v... --out <dir>/state.json` -- issue #431's CLI section:
        // "That must keep working."
        match classify(&[
            "config.json".to_string(),
            "doc.yml".to_string(),
            "-e".to_string(),
            "name=World".to_string(),
            "--out".to_string(),
            "run-dir/state.json".to_string(),
        ]) {
            Action::Run(run_args) => {
                assert_eq!(run_args.out.as_deref(), Some("run-dir/state.json"));
                assert_eq!(run_args.inputs, vec!["name=World".to_string()]);
            }
            _ => panic!("expected Run"),
        }
    }

    #[test]
    fn every_long_value_flag_accepts_the_equals_form() {
        match classify(&[
            "config.json".to_string(),
            "orchestration.yml".to_string(),
            "--out=state.json".to_string(),
            "--live-state=live.json".to_string(),
            "--events=events.jsonl".to_string(),
            "--profile=p.json".to_string(),
        ]) {
            Action::Run(run_args) => {
                assert_eq!(run_args.out.as_deref(), Some("state.json"));
                assert_eq!(run_args.live_state.as_deref(), Some("live.json"));
                assert_eq!(run_args.events.as_deref(), Some("events.jsonl"));
                assert_eq!(run_args.profile.as_deref(), Some("p.json"));
            }
            _ => panic!("expected Run"),
        }
    }

    #[test]
    fn the_equals_form_works_before_the_positionals_too() {
        match classify(&[
            "--out=state.json".to_string(),
            "config.json".to_string(),
            "orchestration.yml".to_string(),
        ]) {
            Action::Run(run_args) => assert_eq!(run_args.out.as_deref(), Some("state.json")),
            _ => panic!("expected Run"),
        }
    }

    #[test]
    fn a_value_containing_an_equals_sign_is_kept_whole() {
        match classify(&[
            "config.json".to_string(),
            "orchestration.yml".to_string(),
            "--out=a=b.json".to_string(),
        ]) {
            Action::Run(run_args) => assert_eq!(run_args.out.as_deref(), Some("a=b.json")),
            _ => panic!("expected Run"),
        }
    }

    #[test]
    fn a_boolean_flag_with_an_equals_value_is_a_usage_error() {
        assert!(matches!(
            classify(&[
                "config.json".to_string(),
                "orchestration.yml".to_string(),
                "--pretty=true".to_string(),
            ]),
            Action::UsageError(_)
        ));
        assert!(matches!(
            classify(&[
                "config.json".to_string(),
                "orchestration.yml".to_string(),
                "--dump-ir=1".to_string(),
            ]),
            Action::UsageError(_)
        ));
    }

    #[test]
    fn an_unknown_flag_with_an_equals_value_is_still_a_usage_error() {
        assert!(matches!(
            classify(&[
                "config.json".to_string(),
                "orchestration.yml".to_string(),
                "--bogus=1".to_string(),
            ]),
            Action::UsageError(_)
        ));
    }

    #[test]
    fn osis_own_invocation_shape_still_parses_with_the_equals_form() {
        match classify(&[
            "config.json".to_string(),
            "doc.yml".to_string(),
            "-e".to_string(),
            "name=World".to_string(),
            "--out=run-dir/state.json".to_string(),
        ]) {
            Action::Run(run_args) => {
                assert_eq!(run_args.out.as_deref(), Some("run-dir/state.json"));
            }
            _ => panic!("expected Run"),
        }
    }

    #[test]
    fn run_subcommand_with_a_single_positional_is_a_run_request_with_no_config() {
        match classify(&["run".to_string(), "doc.yml".to_string()]) {
            Action::Run(run_args) => {
                assert_eq!(run_args.orchestration, "doc.yml");
                assert_eq!(run_args.config, None);
            }
            _ => panic!("expected Run"),
        }
    }

    #[test]
    fn run_subcommand_parses_every_new_flag() {
        match classify(&[
            "run".to_string(),
            "doc.yml".to_string(),
            "--config".to_string(),
            "config.json".to_string(),
            "--out".to_string(),
            "state.json".to_string(),
            "--live-state".to_string(),
            "live.json".to_string(),
            "--events".to_string(),
            "events.jsonl".to_string(),
            "--allow-capabilities".to_string(),
            "shell,network".to_string(),
            "--adapter".to_string(),
            "claude_code".to_string(),
            "--model".to_string(),
            "opus".to_string(),
            "--quiet".to_string(),
            "-e".to_string(),
            "name=World".to_string(),
        ]) {
            Action::Run(run_args) => {
                assert_eq!(run_args.orchestration, "doc.yml");
                assert_eq!(run_args.config.as_deref(), Some("config.json"));
                assert_eq!(run_args.out.as_deref(), Some("state.json"));
                assert_eq!(run_args.live_state.as_deref(), Some("live.json"));
                assert_eq!(run_args.events.as_deref(), Some("events.jsonl"));
                assert_eq!(
                    run_args.allow_capabilities.as_deref(),
                    Some("shell,network")
                );
                assert_eq!(run_args.adapter.as_deref(), Some("claude_code"));
                assert_eq!(run_args.model.as_deref(), Some("opus"));
                assert!(run_args.quiet);
                assert_eq!(run_args.inputs, vec!["name=World".to_string()]);
            }
            _ => panic!("expected Run"),
        }
    }

    #[test]
    fn run_subcommand_with_no_positional_is_missing_orchestration_not_a_usage_error() {
        assert!(matches!(
            classify(&[
                "run".to_string(),
                "--config".to_string(),
                "c.json".to_string()
            ]),
            Action::MissingOrchestration
        ));
        assert!(matches!(
            classify(&["run".to_string()]),
            Action::MissingOrchestration
        ));
    }

    #[test]
    fn run_subcommand_last_flag_with_no_positional_is_a_run_request() {
        match classify(&["run".to_string(), "--last".to_string()]) {
            Action::Run(run_args) => {
                assert!(run_args.last);
                assert_eq!(run_args.orchestration, "");
            }
            _ => panic!("expected Run"),
        }
    }

    #[test]
    fn run_subcommand_last_flag_with_a_positional_still_sets_last() {
        // `run_action` refuses it, as `cof run bogus.yml --last` does.
        match classify(&[
            "run".to_string(),
            "bogus.yml".to_string(),
            "--last".to_string(),
        ]) {
            Action::Run(run_args) => {
                assert!(run_args.last);
                assert_eq!(run_args.orchestration, "bogus.yml");
            }
            _ => panic!("expected Run"),
        }
    }

    #[test]
    fn run_subcommand_without_last_and_no_positional_is_still_missing_orchestration() {
        assert!(matches!(
            classify(&["run".to_string()]),
            Action::MissingOrchestration
        ));
    }

    #[test]
    fn run_subcommand_with_two_positionals_is_a_usage_error() {
        assert!(matches!(
            classify(&["run".to_string(), "a.yml".to_string(), "b.yml".to_string()]),
            Action::RunUsageError(_)
        ));
    }

    #[test]
    fn run_subcommand_extra_argument_names_every_extra_cofs_own_way() {
        match classify(&[
            "run".to_string(),
            "a.yml".to_string(),
            "b.yml".to_string(),
            "c.yml".to_string(),
        ]) {
            Action::RunUsageError(message) => {
                assert_eq!(message, "Got unexpected extra argument(s) (b.yml c.yml)");
            }
            _ => panic!("expected RunUsageError"),
        }
    }

    #[test]
    fn run_subcommand_rejects_dump_ir() {
        assert!(matches!(
            classify(&[
                "run".to_string(),
                "doc.yml".to_string(),
                "--dump-ir".to_string()
            ]),
            Action::RunUsageError(_)
        ));
    }

    #[test]
    fn run_subcommand_unknown_flag_is_a_usage_error() {
        match classify(&[
            "run".to_string(),
            "doc.yml".to_string(),
            "--bogus".to_string(),
        ]) {
            Action::RunUsageError(message) => assert_eq!(message, "No such option: --bogus"),
            _ => panic!("expected RunUsageError"),
        }
    }

    /// `cof run` has no `-V`/`--version`/`-h` of its own at all --
    /// each is itself an unrecognized option there (issue #728),
    /// unlike the legacy form and the top-level group, where
    /// `-V`/`-h` still win over everything ([`version_flag_wins_over_
    /// everything`]/[`help_flag_is_recognized`] above, unchanged).
    /// `--help` (long form) still works under `run`.
    #[test]
    fn run_subcommand_has_no_short_version_or_help_flags_of_its_own() {
        for flag in ["-V", "--version", "-h"] {
            match classify(&["run".to_string(), flag.to_string()]) {
                Action::RunUsageError(message) => {
                    assert_eq!(message, format!("No such option: {flag}"))
                }
                _ => panic!("expected RunUsageError for {flag}"),
            }
        }
        assert!(matches!(
            classify(&["run".to_string(), "--help".to_string()]),
            Action::Help
        ));
    }

    /// An unknown option under `run` wins over `--help`, wherever it
    /// falls on the line -- `cof run`'s own option parser raises on
    /// the first unrecognized token while scanning the whole line,
    /// before any eager callback (`--help`'s included) ever runs.
    #[test]
    fn run_subcommand_unknown_option_wins_over_help_in_either_order() {
        assert!(matches!(
            classify(&[
                "run".to_string(),
                "--bogus".to_string(),
                "--help".to_string()
            ]),
            Action::RunUsageError(_)
        ));
        assert!(matches!(
            classify(&[
                "run".to_string(),
                "--help".to_string(),
                "--bogus".to_string()
            ]),
            Action::RunUsageError(_)
        ));
    }

    #[test]
    fn run_subcommand_accepts_the_short_config_and_out_aliases() {
        match classify(&[
            "run".to_string(),
            "doc.yml".to_string(),
            "-c".to_string(),
            "config.json".to_string(),
            "-o".to_string(),
            "state.json".to_string(),
        ]) {
            Action::Run(run_args) => {
                assert_eq!(run_args.config.as_deref(), Some("config.json"));
                assert_eq!(run_args.out.as_deref(), Some("state.json"));
            }
            _ => panic!("expected Run"),
        }
    }

    /// Every flag [`KNOWN_FLAGS`]/[`RUN_FLAGS`] recognizes is actually
    /// named in [`usage`]'s own Options list -- unlike `tests/cli.rs`'s
    /// own `--help`-output assertion (an external, binary-level check,
    /// kept as a second line of defense), this is tied directly to the
    /// parser's own source of truth, so a new flag added to either
    /// table without updating [`OPTION_TABLE`] fails this immediately.
    #[test]
    fn usage_text_names_every_known_and_run_flag() {
        let text = usage();
        for (flag, _) in KNOWN_FLAGS.iter().chain(RUN_FLAGS.iter()) {
            assert!(text.contains(flag), "usage() never mentions {flag}");
        }
    }

    /// [`OPTION_TABLE`] (`electricity man`'s own structured OPTIONS
    /// source, issue #764) names every flag [`usage`]'s own Options
    /// list does, so the two can't quietly disagree about what
    /// electricity accepts -- true by construction now that both are
    /// rendered from the same table, but kept as a regression guard.
    #[test]
    fn option_table_names_match_usage_flags() {
        let text = usage();
        for row in OPTION_TABLE {
            for flag in row.flags.split(", ") {
                assert!(
                    text.contains(flag),
                    "OPTION_TABLE names {flag} but usage() does not"
                );
            }
        }
    }

    /// Every flag [`KNOWN_FLAGS`]/[`RUN_FLAGS`] recognizes appears in
    /// [`OPTION_TABLE`] too (issue #764) -- a flag added to one
    /// without the other fails this immediately, the same guarantee
    /// `usage_text_names_every_known_and_run_flag` gives `USAGE`.
    #[test]
    fn option_table_covers_every_known_flag() {
        let table_flags: Vec<&str> = OPTION_TABLE
            .iter()
            .flat_map(|row| row.flags.split(", "))
            .collect();
        for (flag, _) in KNOWN_FLAGS.iter().chain(RUN_FLAGS.iter()) {
            assert!(
                table_flags.contains(flag),
                "OPTION_TABLE never mentions {flag}"
            );
        }
    }

    #[test]
    fn man_with_no_page_shows_electricity() {
        assert!(matches!(
            classify_man(&[]),
            Action::Man {
                page: ManPage::Electricity,
                roff: false
            }
        ));
    }

    #[test]
    fn man_run_shows_electricity_run() {
        assert!(matches!(
            classify_man(&["run".to_string()]),
            Action::Man {
                page: ManPage::ElectricityRun,
                roff: false
            }
        ));
    }

    #[test]
    fn man_roff_flag_is_recognized_either_order() {
        assert!(matches!(
            classify_man(&["--roff".to_string()]),
            Action::Man { roff: true, .. }
        ));
        assert!(matches!(
            classify_man(&["run".to_string(), "--roff".to_string()]),
            Action::Man {
                page: ManPage::ElectricityRun,
                roff: true
            }
        ));
    }

    #[test]
    fn man_unknown_page_is_a_usage_error() {
        assert!(matches!(
            classify_man(&["bogus".to_string()]),
            Action::ManUsageError(_)
        ));
    }

    #[test]
    fn dump_option_table_names_every_flag_and_scope() {
        let dumped = dump_option_table();
        for row in OPTION_TABLE {
            assert!(dumped.contains(row.flags), "dump missing {}", row.flags);
        }
        assert!(dumped.lines().count() == OPTION_TABLE.len());
        for line in dumped.lines() {
            let mut fields = line.split('\t');
            let scope = fields.next().unwrap();
            assert!(matches!(scope, "legacy" | "run" | "both"));
        }
    }

    /// `man/man1/electricity.1`/`electricity-run.1` (issue #764) are
    /// committed snapshots of exactly what [`build_man_page`] computes
    /// -- the same guarantee `scripts/generate-man-pages.py --check`
    /// gives from the Python side, run here too since `cargo test` is
    /// the gate every electricity change already needs green.
    #[test]
    fn committed_man_pages_match_build_man_page() {
        let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../man/man1")
            .canonicalize()
            .expect("man/man1 exists at the repo root");
        for (page, filename) in [
            (ManPage::Electricity, "electricity.1"),
            (ManPage::ElectricityRun, "electricity-run.1"),
        ] {
            let committed = std::fs::read_to_string(repo_root.join(filename))
                .unwrap_or_else(|e| panic!("reading man/man1/{filename}: {e}"));
            assert_eq!(
                committed,
                build_man_page(page),
                "man/man1/{filename} is stale -- run scripts/generate-man-pages.py"
            );
        }
    }

    /// Help text is documentation too (issue #764): no issue numbers or
    /// design-doc section references, in either page or in `--help`
    /// itself.
    #[test]
    fn pages_and_help_cite_no_issue_numbers_or_design_docs() {
        let digit_re = |text: &str| {
            text.split('#')
                .skip(1)
                .any(|rest| rest.chars().next().is_some_and(|c| c.is_ascii_digit()))
        };
        for text in [
            usage(),
            build_man_page(ManPage::Electricity),
            build_man_page(ManPage::ElectricityRun),
        ] {
            assert!(!digit_re(&text), "cites an issue number: {text}");
            assert!(!text.contains("DESIGN.md"), "cites a design doc: {text}");
        }
    }

    /// No literal backtick reaches a page (issue #764): a markdown code
    /// span is turned into roff bold instead.
    #[test]
    fn pages_have_no_literal_backtick() {
        for text in [
            build_man_page(ManPage::Electricity),
            build_man_page(ManPage::ElectricityRun),
        ] {
            assert!(!text.contains('`'), "page has a literal backtick: {text}");
        }
    }
}
