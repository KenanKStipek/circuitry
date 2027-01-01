//! `plugins/capabilities.py`/`cli/document_consent.py`, read-only -- the
//! capability-tag table a tool provider name maps to
//! ([`capabilities_of`]), and the pieces [`crate`]'s one caller (the
//! `electricity` lib crate's own run wiring, which alone can walk a
//! document's `use` children -- see `allowlist.rs`'s own module doc on
//! why that walk can't live in this crate) needs to reproduce issue
//! #337's cache-path gate for issue #728: a document named by its own
//! path is never gated on capability consent (`DESIGN.md` §1/§14), with
//! one exception the reference carves out -- a path that resolves
//! inside the library cache directory (`github_source.py::
//! default_cache_root`) is naming the exact same fetched content a
//! library-name run would, so it is gated exactly as if it were one.
//!
//! electricity fetches nothing into that cache, but its config file is
//! `cof`'s, so [`is_cache_path`] looks where `LibraryRegistry.
//! is_cache_path` does: the shared cache root, and the cache directory of
//! every source in `runtime.library.sources` that sets its own.
//!
//! electricity never writes `trusted.json` -- [`consented_capabilities`]
//! is a read-only lookup of its `document_capabilities` section
//! (`cli/document_consent.py`'s own store key), and there is no
//! electricity-side path that calls `record_consent`/prompts a user.

use crate::allowlist::{effects_or_steps, type_of};
use crate::config_trust;
use crate::util::{get, is_truthy};
use electricity_platform::paths::{FileId, after_home, file_id, located};
use electricity_platform::run_place::from_working_dir;
use electricity_value::pycompat::{is_py_alnum, py_strip};
use electricity_value::{Dict, Value};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

pub const SHELL: &str = "shell";
pub const PYTHON_EVAL: &str = "python_eval";
pub const FS_WRITE: &str = "fs-write";
pub const FS_READ: &str = "fs-read";
pub const NETWORK: &str = "network";
pub const ENV: &str = "env";
pub const ASK: &str = "ask";

/// `plugins/capabilities.py::PLUGIN_CAPABILITIES`, name for name --
/// unlike `electricity_tools::registry`, this includes every tool
/// provider name the reference recognizes, not only the ones this
/// build of electricity can actually run: the gate below judges a
/// document's own `provider:` text the same way `cof run` would,
/// whether or not electricity happens to support dispatching it.
const PLUGIN_CAPABILITIES: &[(&str, &[&str])] = &[
    ("shell", &[SHELL]),
    ("python_eval", &[PYTHON_EVAL]),
    ("agent", &[SHELL, FS_WRITE, NETWORK]),
    ("docker", &[SHELL, NETWORK]),
    ("kubectl", &[SHELL, NETWORK]),
    ("gh", &[SHELL, NETWORK]),
    ("git", &[SHELL, NETWORK]),
    ("yt_dlp", &[SHELL, NETWORK]),
    ("ripgrep", &[SHELL]),
    ("pytest", &[SHELL]),
    ("awk", &[SHELL]),
    ("sed", &[SHELL]),
    ("pandoc", &[SHELL]),
    ("mediainfo", &[SHELL]),
    ("imagemagick", &[SHELL]),
    ("exiftool", &[SHELL]),
    ("7z", &[SHELL]),
    ("ping", &[SHELL, NETWORK]),
    ("traceroute", &[SHELL, NETWORK]),
    ("linter", &[SHELL]),
    ("ocr", &[SHELL]),
    ("gpg", &[SHELL]),
    ("diff_patch", &[SHELL]),
    ("pdf_render", &[SHELL]),
    ("ffmpeg", &[SHELL]),
    ("service", &[SHELL, NETWORK]),
    ("fs", &[FS_WRITE]),
    ("tar", &[FS_WRITE]),
    ("zip", &[FS_WRITE]),
    ("gzip", &[FS_WRITE]),
    ("vector_search", &[PYTHON_EVAL, FS_WRITE, NETWORK]),
    ("comfyui", &[NETWORK]),
    ("http", &[NETWORK]),
    ("email_smtp", &[NETWORK]),
    ("port_check", &[NETWORK]),
    ("dns", &[NETWORK]),
    ("whois", &[NETWORK]),
    ("rss", &[NETWORK]),
    ("wikipedia", &[NETWORK]),
    ("webhook", &[NETWORK]),
    ("web_fetch", &[NETWORK]),
    ("web_search", &[NETWORK]),
    ("weather", &[NETWORK]),
    ("s3", &[NETWORK]),
    ("surrealdb", &[NETWORK]),
    ("postgres", &[NETWORK]),
    ("sql", &[FS_WRITE, FS_READ, NETWORK]),
    ("systemone", &[NETWORK]),
    ("mcp", &[NETWORK]),
    ("linear", &[NETWORK]),
    ("slack", &[NETWORK]),
    ("discord", &[NETWORK]),
    ("github", &[NETWORK]),
    ("jira", &[NETWORK]),
    ("notion", &[NETWORK]),
    ("gcalendar", &[NETWORK]),
    ("gdrive", &[NETWORK, FS_WRITE]),
    ("playwright", &[NETWORK]),
    ("screenshot", &[NETWORK, FS_WRITE]),
    ("embed", &[NETWORK]),
    ("rerank", &[NETWORK]),
    ("pdf_extract", &[FS_READ]),
    ("env_vars", &[ENV]),
    ("ask", &[ASK]),
];

/// `_FROM_PATH_READERS`: tools that read a local file only when their
/// `from_path` says so.
const FROM_PATH_READERS: [&str; 4] = ["csv", "xml", "html_extract", "hash"];

/// `_PAGE_OPENERS`: tools that open what their `url` names: a web page, or a
/// local file (`file://`; a plain path for `rss`).
const PAGE_OPENERS: [&str; 3] = ["playwright", "screenshot", "rss"];

/// `_ANSWER_SETTINGS`: the keys of a prompt's `params:` that say how a model
/// answers. All of `params` goes to the provider as it is, so any other key
/// (`tools`, `messages`, `mcp_servers`, a web search switch) may have it
/// reach the network for the document. A setting missing here is only asked
/// about.
const ANSWER_SETTINGS: &[&str] = &[
    "add_generation_prompt",
    "add_special_tokens",
    "allowed_token_ids",
    "bad_words",
    "bad_words_ids",
    "best_of",
    "cache_control",
    "cache_prompt",
    "chat_template_kwargs",
    "continue_final_message",
    "decoder_input_details",
    "details",
    "do_sample",
    "draft_num_predict",
    "dry_allowed_length",
    "dry_base",
    "dry_multiplier",
    "dry_penalty_last_n",
    "dynatemp_exponent",
    "dynatemp_range",
    "early_stopping",
    "echo",
    "effort",
    "enable_thinking",
    "encoder_repetition_penalty",
    "epsilon_cutoff",
    "eta_cutoff",
    "f16_kv",
    "format",
    "frequency_penalty",
    "grammar",
    "guided_choice",
    "guided_grammar",
    "guided_json",
    "guided_regex",
    "id_slot",
    "ignore_eos",
    "include_reasoning",
    "include_stop_str_in_output",
    "json_schema",
    "keep_alive",
    "length_penalty",
    "logit_bias",
    "logprobs",
    "low_vram",
    "main_gpu",
    "max_completion_tokens",
    "max_new_tokens",
    "max_output_tokens",
    "max_tokens",
    "metadata",
    "min_keep",
    "min_new_tokens",
    "min_p",
    "min_tokens",
    "mirostat",
    "mirostat_eta",
    "mirostat_mode",
    "mirostat_tau",
    "model",
    "models",
    "n",
    "n_discard",
    "n_keep",
    "n_predict",
    "n_probs",
    "no_repeat_ngram_size",
    "num_batch",
    "num_beams",
    "num_ctx",
    "num_gpu",
    "num_keep",
    "num_predict",
    "num_thread",
    "numa",
    "output_config",
    "penalize_newline",
    "penalize_nl",
    "prediction",
    "presence_penalty",
    "prompt_cache_key",
    "prompt_cache_retention",
    "provider",
    "random_seed",
    "raw",
    "reasoning",
    "reasoning_budget",
    "reasoning_effort",
    "reasoning_format",
    "repeat_last_n",
    "repeat_penalty",
    "repetition_penalty",
    "response_format",
    "return_full_text",
    "route",
    "safe_prompt",
    "safety_settings",
    "samplers",
    "seed",
    "service_tier",
    "skip_special_tokens",
    "spaces_between_special_tokens",
    "stop",
    "stop_sequences",
    "stop_token_ids",
    "store",
    "stream",
    "stream_options",
    "structured_outputs",
    "suffix",
    "system",
    "t_max_predict_ms",
    "temperature",
    "template",
    "tfs_z",
    "think",
    "thinking",
    "thinking_budget",
    "top_a",
    "top_k",
    "top_logprobs",
    "top_n_tokens",
    "top_p",
    "transforms",
    "truncate",
    "truncate_prompt_tokens",
    "typical",
    "typical_p",
    "use_beam_search",
    "use_mlock",
    "use_mmap",
    "user",
    "verbosity",
    "vocab_only",
    "watermark",
    "xtc_probability",
    "xtc_threshold",
];

/// `_METASCHEMAS`: JSON Schema's own addresses.
const METASCHEMAS: [&str; 2] = ["http://json-schema.org/", "https://json-schema.org/"];

/// `plugins/capabilities.py::capabilities_of`: an unrecognized or
/// untagged name needs none -- the empty set, never an error.
pub fn capabilities_of(plugin_name: &str) -> BTreeSet<String> {
    // As the registry reads a name before it builds the plugin: what builds
    // `shell` has to count as `shell`.
    let normalized = py_strip(plugin_name).to_lowercase();
    PLUGIN_CAPABILITIES
        .iter()
        .find(|(name, _)| *name == normalized)
        .map(|(_, caps)| caps.iter().map(|c| c.to_string()).collect())
        .unwrap_or_default()
}

/// `plugins/base.py::_as_bool`: a string is a no when it reads as one.
fn says_yes(value: Option<&Value>) -> bool {
    match value.and_then(Value::as_str) {
        Some(text) => !matches!(
            py_strip(text).to_lowercase().as_str(),
            "false" | "0" | "no" | "off" | "n" | ""
        ),
        None => is_truthy(value),
    }
}

/// When a tool's params are looked at ([`tool_capabilities`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Params {
    /// As the document has them, before a template renders.
    Written,
    /// The same, and `params_json` can still set any of them.
    Overlaid,
    /// What the tool is about to run with: a `{{` in it is only text.
    Final,
}

/// `_reads_a_file`: whether this use of tool *name* reads a local file that
/// its tags don't tell of.
fn reads_a_file(name: &str, params: &Dict, stage: Params) -> bool {
    let overlaid = stage == Params::Overlaid;
    let templated = |text: &str| stage != Params::Final && text.contains("{{");
    let web = |url: &str| {
        let url = py_strip(url).to_lowercase();
        url.starts_with("http://") || url.starts_with("https://")
    };
    if FROM_PATH_READERS.contains(&name) {
        return overlaid || says_yes(get(params, "from_path"));
    }
    if name == "s3" {
        if overlaid {
            return true;
        }
        let puts = match get(params, "mode").filter(|mode| is_truthy(Some(mode))) {
            None => false,
            Some(Value::Str(mode)) => templated(mode) || mode.to_lowercase() == "put",
            Some(_) => true,
        };
        return puts && get(params, "path").is_some_and(|path| !path.is_none());
    }
    if name == "comfyui" {
        return overlaid || is_truthy(get(params, "reference_image"));
    }
    // What a template renders to is checked when the tool runs: asking for
    // this up front would ask it of every page a user names.
    PAGE_OPENERS.contains(&name)
        && get(params, "url")
            .and_then(Value::as_str)
            .is_some_and(|url| !templated(url) && !web(url))
}

/// `_loads_a_folder`: whether this use of tool *name* loads a model from a
/// local folder, which can bring Python along.
fn loads_a_folder(name: &str, params: &Dict, stage: Params) -> bool {
    let model = get(params, "model").filter(|model| is_truthy(Some(model)));
    let Some(model) = model.filter(|_| name == "embed" || name == "rerank") else {
        return false;
    };
    let model = model.py_str();
    if stage != Params::Final && model.contains("{{") {
        return false;
    }
    // (A model's name is `name` or `owner/name`. Only for one of those is it
    // looked at what is here, or a document could ask about any file.)
    let word = |part: &str| {
        let starts = |c: char| c.is_ascii_alphanumeric() || c == '_';
        part.starts_with(starts) && part.chars().all(|c| starts(c) || matches!(c, '.' | '-'))
    };
    let (owner, name) = model.split_once('/').unwrap_or(("_", &model));
    !(word(owner) && word(name)) || from_working_dir(Path::new(&model)).exists()
}

/// `plugins/capabilities.py::written_params`: what a `tool` effect gives its
/// tool, as written: its `params`, and the `model` beside them where they have
/// none.
fn written_params(effect: &Dict) -> Dict {
    let model = get(effect, "model").map(|model| (Value::from("model"), model.clone()));
    let mut params: Dict = model.into_iter().collect();
    params.extend(
        get(effect, "params")
            .and_then(Value::as_dict)
            .cloned()
            .unwrap_or_default(),
    );
    params
}

/// `plugins/sql/__init__.py::capabilities`: what a step with `sql` needs, by its
/// kind. Each kind that isn't a file is a server.
fn sql_capabilities(params: &Dict, stage: Params) -> BTreeSet<String> {
    let templated = |value: Option<&Value>| match value {
        Some(Value::Dict(_)) => true,
        Some(Value::Str(text)) => stage != Params::Final && text.contains("{{"),
        _ => false,
    };
    let kind = get(params, "kind").filter(|_| stage != Params::Overlaid);
    let kind = kind.filter(|kind| !templated(Some(kind)));
    let kind = kind.and_then(Value::as_str);
    let kind = kind.map(|kind| py_strip(kind).to_lowercase());
    let read_only = get(params, "read_only");
    let needs: &[&str] = match kind.as_deref() {
        Some("sqlite") if !templated(read_only) && says_yes(read_only) => &[FS_READ],
        Some("sqlite") => &[FS_READ, FS_WRITE],
        Some("postgres" | "mysql" | "mssql" | "clickhouse") => &[NETWORK],
        // `duckdb`, and one that isn't known: all that any of them needs.
        _ => &[FS_READ, FS_WRITE, NETWORK],
    };
    needs.iter().map(|need| need.to_string()).collect()
}

/// `plugins/capabilities.py::tool_capabilities`: what one use of tool
/// *plugin_name* needs -- its tags, `fs-read` when its *params* have it read a
/// local file, and `python_eval` when they have it load a model from a local
/// folder. What can't be known counts as a yes, but for a page's or a model's
/// templated name: that is looked at when the tool runs.
pub fn tool_capabilities(
    plugin_name: &str,
    params: Option<&Dict>,
    stage: Params,
) -> BTreeSet<String> {
    let name = py_strip(plugin_name).to_lowercase();
    let mut needed = capabilities_of(&name);
    let none = Dict::new();
    let params = params.unwrap_or(&none);
    if name == "sql" {
        return sql_capabilities(params, stage);
    }
    if reads_a_file(&name, params, stage) {
        needed.insert(FS_READ.to_string());
    }
    if loads_a_folder(&name, params, stage) {
        needed.insert(PYTHON_EVAL.to_string());
    }
    needed
}

/// `plugins/capabilities.py::image_capabilities`: what showing a model the
/// image at *reference* needs -- `network` for a URL, since whoever runs
/// the model fetches it and the URL can carry anything the document knows,
/// `fs-read` for a local path, both for a template that could be either.
pub fn image_capabilities(reference: &str) -> BTreeSet<String> {
    let reference = py_strip(reference);
    let needs: &[&str] = if reference.is_empty() {
        &[]
    } else if reference.starts_with("http://") || reference.starts_with("https://") {
        &[NETWORK]
    } else if reference.starts_with("{{") {
        &[FS_READ, NETWORK]
    } else {
        &[FS_READ]
    };
    needs.iter().map(|need| need.to_string()).collect()
}

/// `_names_a_server`: whether any text in *value* holds an address other
/// than JSON Schema's own.
fn names_a_server(value: &Value) -> bool {
    match value {
        Value::Str(text) => METASCHEMAS
            .iter()
            .fold(text.clone(), |text, known| text.replace(known, ""))
            .contains("://"),
        Value::List(items) => items.iter().any(names_a_server),
        Value::Dict(dict) => dict
            .iter()
            .any(|(key, item)| names_a_server(key) || names_a_server(item)),
        _ => false,
    }
}

/// `plugins/capabilities.py::model_capabilities`: what the models a document
/// names need -- `network` for the address of a server, which some models of
/// `cof`'s litellm adapter are and which is then sent the prompt, and `env`,
/// as litellm can send the user's key along. electricity has no litellm, and
/// asks the same.
pub(crate) fn model_capabilities(names: &[Option<&Value>]) -> BTreeSet<String> {
    let mut needed = BTreeSet::new();
    if names.iter().flatten().any(|name| names_a_server(name)) {
        needed.extend([NETWORK, ENV].map(String::from));
    }
    needed
}

/// `plugins/capabilities.py::prompt_capabilities`: what a `prompt` effect,
/// as written, has whoever runs the model do -- look at its images, and
/// whatever its `params` ask for beyond how to answer, or name by an address.
/// A plain prompt needs nothing. The compiler keeps this with the prompt
/// (`PromptOp::needs`), and it is checked again when the prompt runs.
pub fn prompt_capabilities(effect: &Dict) -> BTreeSet<String> {
    let mut needed = model_capabilities(&[
        get(effect, "model"),
        get(effect, "provider"),
        get(effect, "provider_fallbacks"),
    ]);
    let assets = get(effect, "assets").and_then(Value::as_list);
    for asset in assets.unwrap_or(&[]).iter().filter_map(Value::as_dict) {
        // Any other kind is never read or sent.
        let is_image = get(asset, "kind").and_then(Value::as_str) == Some("image");
        if let Some(reference) = get(asset, "ref").and_then(Value::as_str) {
            if is_image {
                needed.extend(image_capabilities(reference));
            }
        }
    }
    if let Some(params @ Value::Dict(settings)) = get(effect, "params") {
        let says_how_to_answer = |key: &Value| {
            key.as_str()
                .is_some_and(|key| ANSWER_SETTINGS.contains(&key))
        };
        let asks_for_more = settings
            .iter()
            .any(|(key, value)| !value.is_none() && !says_how_to_answer(key));
        if asks_for_more || names_a_server(params) {
            needed.insert(NETWORK.to_string());
        }
    }
    needed
}

/// `cli/allowlist.py::document_capabilities`: every capability
/// *document*'s own text needs -- those of its tools, as each is used, of
/// its `mode: decision` conditions, of what its prompts have whoever runs
/// the model do, and of the tools an `allow_tools:` lets steps written at
/// run time use. Each `use` child is asked about on its own.
pub fn required_capabilities(document: &Value) -> BTreeSet<String> {
    let mut needed = BTreeSet::new();
    if let Some(document) = document.as_dict() {
        needed.extend(model_capabilities(&[
            get(document, "model"),
            get(document, "adapter"),
            get(document, "runtime")
                .and_then(Value::as_dict)
                .and_then(|runtime| get(runtime, "complexity")),
        ]));
        add_effects(effects_or_steps(document), &mut needed);
        add_effects(get(document, "finally"), &mut needed);
    }
    needed
}

fn add_effects(effects: Option<&Value>, needed: &mut BTreeSet<String>) {
    for effect in effects.and_then(Value::as_list).unwrap_or(&[]) {
        if let Some(effect) = effect.as_dict() {
            add_effect(effect, needed);
        }
    }
}

fn add_effect(effect: &Dict, needed: &mut BTreeSet<String>) {
    let list = |key: &str| get(effect, key).and_then(Value::as_list).unwrap_or(&[]);
    let effect_type = type_of(effect);
    match effect_type.as_str() {
        "tool" => {
            if let Some(provider) = get(effect, "provider").and_then(Value::as_str) {
                let overlaid = get(effect, "params_json").is_some_and(|json| !json.is_none());
                needed.extend(tool_capabilities(
                    provider,
                    Some(&written_params(effect)),
                    if overlaid {
                        Params::Overlaid
                    } else {
                        Params::Written
                    },
                ));
            }
        }
        "prompt" => needed.extend(prompt_capabilities(effect)),
        "if" | "conditional" | "loop" => {
            if let Some(tool) = electricity_bytecode::condition_tool(effect) {
                needed.extend(capabilities_of(tool));
            }
        }
        "reflector" | "use" => {
            for tool in list("allow_tools").iter().filter_map(Value::as_str) {
                needed.extend(capabilities_of(tool));
            }
        }
        _ => {}
    }
    match effect_type.as_str() {
        "dynamic" => {
            add_effects(effects_or_steps(effect), needed);
            add_effects(get(effect, "finally"), needed);
        }
        "if" | "conditional" => {
            add_effects(get(effect, "then"), needed);
            add_effects(get(effect, "else"), needed);
        }
        "loop" => add_effects(get(effect, "body"), needed),
        "reflector" => add_effects(effects_or_steps(effect), needed),
        _ => {}
    }
}

/// `Path(raw).expanduser()`, for a `~` of the user's own.
pub fn expand_user(raw: &str, home: Option<&Path>) -> PathBuf {
    match (after_home(raw), home) {
        (Some(""), Some(home)) => home.to_path_buf(),
        (Some(rest), Some(home)) => home.join(rest.trim_start_matches(std::path::is_separator)),
        _ => PathBuf::from(raw),
    }
}

/// `github_source.py::default_cache_root`: `~/.cache/circuitry/library`,
/// honouring `XDG_CACHE_HOME`; `CIRCUITRY_CACHE_DIR` overrides both.
/// `None` only when no override is set and *home* is unresolvable (no
/// `HOME`/no home directory at all) -- the one case the reference
/// itself cannot hit, since `Path.home()` raises there rather than
/// returning `None` (a process in that state has already failed
/// earlier, resolving the global config path).
pub fn cache_root(env: &HashMap<String, String>, home: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = env.get("CIRCUITRY_CACHE_DIR").filter(|v| !v.is_empty()) {
        return Some(expand_user(dir, home));
    }
    let base = match env.get("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => expand_user(dir, home),
        None => home?.join(".cache"),
    };
    Some(base.join("circuitry").join("library"))
}

/// One `github` source of a config's `library.sources`.
struct GithubSource {
    /// Its name as a folder.
    folder: String,
    /// Whether every Python has that name for the folder: they don't all know
    /// the same letters outside ASCII.
    is_sure: bool,
    /// The `cache_dir` it sets itself; [`cache_root`] when it has none.
    cache_dir: Option<PathBuf>,
}

/// `github_source.py::GitHubSource`, for each such source in *runtime*'s
/// `library.sources`. A malformed one is left out.
fn github_sources(runtime: Option<&Value>, home: Option<&Path>) -> Vec<GithubSource> {
    let sources = runtime
        .and_then(Value::as_dict)
        .and_then(|runtime| get(runtime, "library")?.as_dict())
        .and_then(|library| get(library, "sources")?.as_list());
    let read = |source: &Value| {
        let source = source.as_dict()?;
        let text = |key: &str| {
            let value = get(source, key).filter(|value| is_truthy(Some(value)))?;
            Some(py_strip(&value.py_str()).to_string()).filter(|text| !text.is_empty())
        };
        if text("type")?.to_lowercase() != "github" {
            return None;
        }
        let cache_dir = get(source, "cache_dir")
            .filter(|value| is_truthy(Some(value)))
            .map(|dir| expand_user(&dir.py_str(), home));
        let repo = text("repo")?;
        let name = text("name").or_else(|| {
            let (_, name) = repo.trim_matches('/').split_once('/')?;
            Some(name.to_string())
        })?;
        Some(GithubSource {
            folder: safe_dir_name(&name),
            is_sure: name.is_ascii(),
            cache_dir,
        })
    };
    sources.unwrap_or(&[]).iter().filter_map(read).collect()
}

/// `github_source.py::GitHubSource.cache_dir`, for the sources in *runtime*
/// that set a `cache_dir` of their own; every other one is under
/// [`cache_root`].
fn source_cache_dirs(runtime: Option<&Value>, home: Option<&Path>) -> Vec<PathBuf> {
    // A name spelled the wrong way would make a downloaded document the
    // user's own, so where it isn't sure all of `cache_dir` is cache.
    let dir = |source: GithubSource| {
        let root = source.cache_dir?;
        Some(match source.is_sure {
            true => root.join(source.folder),
            false => root,
        })
    };
    github_sources(runtime, home)
        .into_iter()
        .filter_map(dir)
        .collect()
}

/// `library_sources.py::LibraryRegistry.cached_tree_root`: the folder that
/// *path* was fetched in, one source's files at one commit. `None` when no
/// source in *runtime* holds it: then only its own folder is known to be the
/// library's.
pub fn cached_tree_root(
    path: &Path,
    env: &HashMap<String, String>,
    home: Option<&Path>,
    runtime: Option<&Value>,
) -> Option<PathBuf> {
    let resolved = located(path).ok()?;
    let shared = cache_root(env, home);
    let tree = |source: GithubSource| {
        let dir = from_working_dir(&source.cache_dir.or(shared.clone())?).join(source.folder);
        located(&fetched_tree(&dir)?.folder).ok()
    };
    github_sources(runtime, home)
        .into_iter()
        .filter_map(tree)
        .find(|tree| resolved.starts_with(tree))
}

/// What `cof library refresh` last fetched of one repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedTree {
    pub commit: String,
    pub folder: PathBuf,
}

/// `github_source.py::GitHubSource.entries_dir`: the tree in a source's own
/// folder of the cache, at the commit that the index there names. `None` when
/// nothing was fetched.
pub fn fetched_tree(source_dir: &Path) -> Option<FetchedTree> {
    let index = std::fs::read_to_string(source_dir.join("index.json")).ok()?;
    let index = electricity_json::loads(&index).ok()?;
    let commit = get(index.as_dict()?, "sha").filter(|sha| is_truthy(Some(sha)))?;
    let commit = commit.py_str();
    let folder = source_dir.join(&commit);
    folder.is_dir().then_some(FetchedTree { commit, folder })
}

/// `github_source.py::_safe_dir_name`: the folder in the cache for a source's
/// *name*.
pub fn safe_dir_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '-' | '_' | '.' => c,
            c if is_py_alnum(c) => c,
            _ => '_',
        })
        .collect();
    match cleaned.trim_matches('.') {
        "" => "source".to_string(),
        name => name.to_string(),
    }
}

/// `library_sources.py::LibraryRegistry.is_cache_path`: whether *path*,
/// resolved (symlinks followed), lies inside [`cache_root`] or the cache
/// directory of a source in *runtime*, the config's own `runtime:` block.
/// Compares directory *identity* ([`FileId`]), not path strings, for the
/// same reason the reference does: a case-altered or firmlinked path to
/// the exact same cache directory must not skip the gate on a
/// case-insensitive filesystem.
pub fn is_cache_path(
    path: &Path,
    env: &HashMap<String, String>,
    home: Option<&Path>,
    runtime: Option<&Value>,
) -> bool {
    let Ok(resolved) = located(path) else {
        return false;
    };
    let ancestors: Vec<FileId> = resolved.ancestors().filter_map(file_id).collect();
    let holds_it = |cache_dir: PathBuf| {
        let cache_dir = from_working_dir(&cache_dir);
        file_id(&cache_dir).is_some_and(|cache| ancestors.contains(&cache))
            // Its name says the same, where a file system gives no such ids.
            || located(&cache_dir).is_ok_and(|cache| resolved.starts_with(cache))
    };
    source_cache_dirs(runtime, home)
        .into_iter()
        .chain(cache_root(env, home))
        .any(holds_it)
}

/// `cli/document_consent.py::_read_entries`, narrowed to one digest's
/// own entry -- `trusted.json`'s `document_capabilities` section, read
/// only, never written.
pub fn consented_capabilities(digest: &str, store_path: &Path) -> Option<BTreeSet<String>> {
    let text = std::fs::read_to_string(store_path).ok()?;
    let raw = electricity_json::loads(&text).ok()?;
    let dict = raw.as_dict()?;
    let section = dict
        .get(&Value::Str("document_capabilities".to_string()))?
        .as_dict()?;
    let entry = section.get(&Value::Str(digest.to_string()))?.as_dict()?;
    let caps = entry
        .get(&Value::Str("capabilities".to_string()))?
        .as_list()?;
    Some(
        caps.iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
    )
}

/// `cli/document_consent.py::refusal_message`. *option* is what gives it to this run alone
/// ([`allow_option`]).
pub fn refusal_message(label: &str, missing: &BTreeSet<String>, option: &str) -> String {
    format!(
        "'{label}' needs capabilities nobody has consented to: {}. Run `cof trust {}` to \
         review and approve it, or {option}.",
        names_of(missing.iter(), ", "),
        config_trust::shell_quote(label),
    )
}

/// The end of [`refusal_message`]. *goes_on* is what goes on with a run that was put aside,
/// which was *given* something just now that it still needs.
pub fn allow_option(
    missing: &BTreeSet<String>,
    given: &BTreeSet<String>,
    goes_on: Option<&str>,
) -> String {
    match goes_on {
        None => format!(
            "pass `--allow-capabilities {}` for a scripted/CI run",
            names_of(missing.iter(), ",")
        ),
        Some(command) => format!(
            "go on with `{command} --allow-capabilities {}`",
            names_of(missing.union(given), ",")
        ),
    }
}

fn names_of<'a>(names: impl Iterator<Item = &'a String>, between: &str) -> String {
    names.cloned().collect::<Vec<_>>().join(between)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same steps as in `tests/plugins/test_sql.py`.
    #[test]
    fn what_a_step_with_sql_needs_goes_by_its_kind() {
        let all = [FS_READ, FS_WRITE, NETWORK].as_slice();
        let yaml = |text: &str| electricity_yaml::load_yaml(text).unwrap();
        for (params, needs) in [
            ("{kind: postgres, read_only: true}", [NETWORK].as_slice()),
            ("{kind: MySQL}", &[NETWORK]),
            ("{kind: mssql}", &[NETWORK]),
            ("{kind: clickhouse}", &[NETWORK]),
            ("{kind: sqlite}", &[FS_READ, FS_WRITE]),
            ("{kind: sqlite, read_only: 'true'}", &[FS_READ]),
            (
                "{kind: sqlite, read_only: '{{input.ro}}'}",
                &[FS_READ, FS_WRITE],
            ),
            ("{kind: duckdb, read_only: true}", all),
            ("{kind: '{{input.kind}}'}", all),
            ("{kind: {from: input.kind}}", all),
            ("{}", all),
        ] {
            let params = yaml(params);
            let needed = |stage| tool_capabilities("sql", params.as_dict(), stage);
            let set = |needs: &[&str]| needs.iter().map(|it| it.to_string()).collect();
            assert_eq!(needed(Params::Written), set(needs), "{params:?}");
            assert_eq!(needed(Params::Overlaid), set(all), "{params:?}");
        }
    }

    #[test]
    fn capabilities_of_is_empty_for_an_untagged_plugin() {
        assert!(capabilities_of("json").is_empty());
        assert!(capabilities_of("unknown-plugin").is_empty());
    }

    #[test]
    fn capabilities_of_normalizes_case_and_whitespace() {
        assert_eq!(
            capabilities_of(" Shell "),
            BTreeSet::from([SHELL.to_string()])
        );
    }

    #[test]
    fn a_model_beside_a_tools_params_counts_like_one_in_them() {
        for (effect, needs) in [
            (r#""model": "./m""#, vec![NETWORK, PYTHON_EVAL]),
            (
                r#""model": "./m", "params": {}"#,
                vec![NETWORK, PYTHON_EVAL],
            ),
            (
                r#""model": "a/b", "params": {"model": "./m"}"#,
                vec![NETWORK, PYTHON_EVAL],
            ),
            // The tool never sees the one beside them here.
            (
                r#""model": "./m", "params": {"model": "a/b"}"#,
                vec![NETWORK],
            ),
            (r#""model": "a/b", "params": "{{x}}""#, vec![NETWORK]),
        ] {
            let text =
                format!(r#"{{"effects": [{{"type": "tool", "provider": "embed", {effect}}}]}}"#);
            let document = electricity_json::loads(&text).unwrap();
            let needs = needs.into_iter().map(String::from).collect();
            assert_eq!(required_capabilities(&document), needs, "{effect}");
        }
    }

    /// Python's `strip` takes `\x1c` to `\x1f` off too, and so does the
    /// registry before it builds a plugin (issue #1003).
    #[test]
    fn a_name_that_builds_a_plugin_has_that_plugins_capabilities() {
        for name in ["shell\u{1c}", "\u{1f}Shell", "\u{1d} shell\t\u{1e}"] {
            assert_eq!(capabilities_of(name), capabilities_of("shell"), "{name:?}");
        }
        let document = electricity_json::loads(
            r#"{"effects": [{"type": "tool", "name": "t", "provider": "shell\u001c"}]}"#,
        )
        .unwrap();
        assert_eq!(required_capabilities(&document), capabilities_of("shell"));
    }

    #[test]
    fn a_library_sources_own_cache_directory_is_one() {
        let root = std::env::temp_dir().join(format!(
            "electricity-library-source-cache-{}",
            std::process::id()
        ));
        let file = |path: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
            path
        };
        let named = file("own/my_hub/abc/doc.yml");
        let unnamed = file("own/repo/abc/doc.yml");
        let beside = file("own/notes/doc.yml");
        let not_ascii = file("other/हिन_दी/abc/doc.yml");
        let json_text = |path: &str| format!("{:?}", root.join(path).display().to_string());
        let runtime = electricity_json::loads(&format!(
            r#"{{"library": {{"sources": [
                {{"type": "curation"}},
                {{"type": " GitHub ", "repo": "owner/repo", "cache_dir": {own}}},
                {{"type": "github", "repo": "owner/other", "name": "my hub", "cache_dir": {own}}},
                {{"type": "github", "cache_dir": {own}}},
                {{"type": "github", "repo": "owner/h", "name": "हिन्दी", "cache_dir": {other}}},
                {{"type": "folder", "name": "notes", "path": {own}, "cache_dir": {own}}}
            ]}}}}"#,
            own = json_text("own"),
            other = json_text("other"),
        ))
        .unwrap();
        let env = HashMap::from([(
            "CIRCUITRY_CACHE_DIR".to_string(),
            root.join("shared").display().to_string(),
        )]);
        let inside = |path: &Path| is_cache_path(path, &env, None, Some(&runtime));
        assert!(inside(&named));
        assert!(inside(&unnamed));
        assert!(inside(&not_ascii));
        assert!(!inside(&beside), "no source keeps its files there");
        assert!(!is_cache_path(&named, &env, None, None));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_sources_name_stays_one_directory() {
        for (name, dir) in [
            ("my hub", "my_hub"),
            ("../../etc", "_.._etc"),
            ("..", "source"),
            ("a.b-c_d", "a.b-c_d"),
        ] {
            assert_eq!(safe_dir_name(name), dir);
        }
    }

    #[test]
    fn capabilities_of_can_carry_more_than_one_tag() {
        assert_eq!(
            capabilities_of("agent"),
            BTreeSet::from([SHELL.to_string(), FS_WRITE.to_string(), NETWORK.to_string()])
        );
    }

    #[test]
    fn cache_root_honors_the_override_env_var() {
        let mut env = HashMap::new();
        env.insert(
            "CIRCUITRY_CACHE_DIR".to_string(),
            "/custom/cache".to_string(),
        );
        assert_eq!(
            cache_root(&env, Some(Path::new("/home/x"))),
            Some(PathBuf::from("/custom/cache"))
        );
    }

    #[test]
    fn cache_root_falls_back_to_home_dot_cache() {
        let env = HashMap::new();
        assert_eq!(
            cache_root(&env, Some(Path::new("/home/x"))),
            Some(PathBuf::from("/home/x/.cache/circuitry/library"))
        );
    }

    #[test]
    fn is_cache_path_is_false_with_no_cache_root_resolvable() {
        let env = HashMap::new();
        assert!(!is_cache_path(Path::new("/tmp"), &env, None, None));
    }

    #[test]
    fn refusal_message_matches_the_references_own_wording() {
        let missing = BTreeSet::from([SHELL.to_string()]);
        let message = refusal_message(
            "/x/doc.yml",
            &missing,
            &allow_option(&missing, &BTreeSet::new(), None),
        );
        assert_eq!(
            message,
            "'/x/doc.yml' needs capabilities nobody has consented to: shell. Run \
             `cof trust /x/doc.yml` to review and approve it, or pass `--allow-capabilities \
             shell` for a scripted/CI run."
        );
    }
}
