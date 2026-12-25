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
//! electricity runs nothing from a library source by name, but its config
//! file is `cof`'s, so [`is_cache_path`] looks where `LibraryRegistry.
//! is_cache_path` does: the shared cache root, and the cache directory of
//! every source in `runtime.library.sources` that sets its own.
//!
//! electricity never writes `trusted.json` -- [`consented_capabilities`]
//! is a read-only lookup of its `document_capabilities` section
//! (`cli/document_consent.py`'s own store key), and there is no
//! electricity-side path that calls `record_consent`/prompts a user.

use crate::config_trust;
use crate::util::{get, is_truthy};
use electricity_value::pycompat::py_strip;
use electricity_value::{Dict, Value};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

pub const SHELL: &str = "shell";
pub const PYTHON_EVAL: &str = "python_eval";
pub const FS_WRITE: &str = "fs-write";
pub const FS_READ: &str = "fs-read";
pub const NETWORK: &str = "network";
pub const ENV: &str = "env";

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
    ("vector_search", &[FS_WRITE]),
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
];

/// `_FROM_PATH_READERS`: tools that read a local file only when their
/// `from_path` says so.
const FROM_PATH_READERS: [&str; 4] = ["csv", "xml", "html_extract", "hash"];

/// `_PAGE_OPENERS`: tools that open a web page, or a local file named as
/// `file://`.
const PAGE_OPENERS: [&str; 2] = ["playwright", "screenshot"];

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

/// `_reads_a_file`: whether this use of tool *name* reads a local file that
/// its tags don't tell of. *overlaid*: `params_json` can set any param.
fn reads_a_file(name: &str, params: &Dict, overlaid: bool) -> bool {
    let templated = |text: &str| text.contains("{{");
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
    // What a template renders to is checked when the tool runs: asking for
    // this up front would ask it of every page a user names.
    PAGE_OPENERS.contains(&name)
        && get(params, "url")
            .and_then(Value::as_str)
            .is_some_and(|url| !templated(url) && !web(url))
}

/// `plugins/capabilities.py::tool_capabilities`: what one use of tool
/// *plugin_name* needs -- its tags, and `fs-read` when its *params* have it
/// read a local file. *params* are the document's own, before a template
/// renders, or a dispatch's final ones; *overlaid* says that `params_json`
/// can still change them. What can't be known counts as a yes.
pub fn tool_capabilities(
    plugin_name: &str,
    params: Option<&Dict>,
    overlaid: bool,
) -> BTreeSet<String> {
    let name = py_strip(plugin_name).to_lowercase();
    let mut needed = capabilities_of(&name);
    if reads_a_file(&name, params.unwrap_or(&Dict::new()), overlaid) {
        needed.insert(FS_READ.to_string());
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

/// `cli/allowlist.py::document_capabilities`: every capability
/// *document*'s own text needs -- those of its tools, as each is used, of
/// its `mode: decision` conditions, of the images its prompts show a model,
/// and of the tools an `allow_tools:` lets steps written at run time use.
/// Each `use` child is asked about on its own.
pub fn required_capabilities(document: &Value) -> BTreeSet<String> {
    let mut needed = BTreeSet::new();
    if let Some(document) = document.as_dict() {
        add_effects(either(document, "effects", "steps"), &mut needed);
        add_effects(get(document, "finally"), &mut needed);
    }
    needed
}

/// `dict.get(first) or dict.get(second)`.
fn either<'a>(dict: &'a Dict, first: &str, second: &str) -> Option<&'a Value> {
    get(dict, first)
        .filter(|value| is_truthy(Some(value)))
        .or_else(|| get(dict, second))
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
    let effect_type = get(effect, "type").and_then(Value::as_str).unwrap_or("");
    match effect_type {
        "tool" => {
            if let Some(provider) = get(effect, "provider").and_then(Value::as_str) {
                needed.extend(tool_capabilities(
                    provider,
                    get(effect, "params").and_then(Value::as_dict),
                    get(effect, "params_json").is_some_and(|json| !json.is_none()),
                ));
            }
        }
        "prompt" => {
            for asset in list("assets").iter().filter_map(Value::as_dict) {
                if let Some(reference) = get(asset, "ref").and_then(Value::as_str) {
                    needed.extend(image_capabilities(reference));
                }
            }
        }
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
    match effect_type {
        "dynamic" => {
            add_effects(either(effect, "effects", "steps"), needed);
            add_effects(get(effect, "finally"), needed);
        }
        "if" | "conditional" => {
            add_effects(get(effect, "then"), needed);
            add_effects(get(effect, "else"), needed);
        }
        "loop" => add_effects(get(effect, "body"), needed),
        "reflector" => add_effects(either(effect, "effects", "steps"), needed),
        _ => {}
    }
}

fn expand_user(raw: &str, home: Option<&Path>) -> PathBuf {
    match raw.strip_prefix('~') {
        Some("") => home
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(raw)),
        Some(rest) if rest.starts_with('/') => home
            .map(|h| h.join(rest.trim_start_matches('/')))
            .unwrap_or_else(|| PathBuf::from(raw)),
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

#[cfg(unix)]
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    a.file_type() == b.file_type() && a.len() == b.len()
}

/// `github_source.py::GitHubSource.cache_dir`, for the sources in
/// *runtime*'s `library.sources` that set a `cache_dir` of their own; every
/// other one is under [`cache_root`]. A malformed source has none.
fn source_cache_dirs(runtime: Option<&Value>, home: Option<&Path>) -> Vec<PathBuf> {
    let sources = runtime
        .and_then(Value::as_dict)
        .and_then(|runtime| get(runtime, "library")?.as_dict())
        .and_then(|library| get(library, "sources")?.as_list());
    let dir = |source: &Value| {
        let source = source.as_dict()?;
        let text = |key: &str| {
            let value = get(source, key).filter(|value| is_truthy(Some(value)))?;
            Some(py_strip(&value.py_str()).to_string()).filter(|text| !text.is_empty())
        };
        if text("type")?.to_lowercase() != "github" {
            return None;
        }
        let root = get(source, "cache_dir").filter(|value| is_truthy(Some(value)))?;
        let root = expand_user(&root.py_str(), home);
        let repo = text("repo")?;
        let name = text("name").or_else(|| {
            let (_, name) = repo.trim_matches('/').split_once('/')?;
            Some(name.to_string())
        })?;
        // Python and Rust don't agree on every letter outside ASCII. A name
        // spelled the wrong way would make a downloaded document the user's
        // own, so for such a source all of `cache_dir` is cache.
        Some(match name.is_ascii() {
            true => root.join(safe_dir_name(&name)),
            false => root,
        })
    };
    sources.unwrap_or(&[]).iter().filter_map(dir).collect()
}

/// `github_source.py::_safe_dir_name`, for a name in ASCII.
fn safe_dir_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '-' | '_' | '.' => c,
            c if c.is_ascii_alphanumeric() => c,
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
/// Compares directory *identity* (`dev`/`ino`), not path strings, for the
/// same reason the reference does: a case-altered or firmlinked path to
/// the exact same cache directory must not skip the gate on a
/// case-insensitive filesystem.
pub fn is_cache_path(
    path: &Path,
    env: &HashMap<String, String>,
    home: Option<&Path>,
    runtime: Option<&Value>,
) -> bool {
    let Ok(resolved) = path.canonicalize() else {
        return false;
    };
    let mut ancestor_stats = Vec::new();
    let mut current = Some(resolved.as_path());
    while let Some(p) = current {
        if let Ok(meta) = std::fs::metadata(p) {
            ancestor_stats.push(meta);
        }
        current = p.parent();
    }
    if ancestor_stats.is_empty() {
        return false;
    }
    source_cache_dirs(runtime, home)
        .into_iter()
        .chain(cache_root(env, home))
        .filter_map(|cache_dir| std::fs::metadata(cache_dir).ok())
        .any(|cache| ancestor_stats.iter().any(|dir| same_file(dir, &cache)))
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

/// `cli/document_consent.py::refusal_message`.
pub fn refusal_message(label: &str, missing: &BTreeSet<String>) -> String {
    let names = |between: &str| missing.iter().cloned().collect::<Vec<_>>().join(between);
    format!(
        "'{label}' needs capabilities nobody has consented to: {}. Run `cof trust {}` to \
         review and approve it, or pass `--allow-capabilities {}` for a scripted/CI run.",
        names(", "),
        config_trust::shell_quote(label),
        names(","),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let message = refusal_message("/x/doc.yml", &missing);
        assert_eq!(
            message,
            "'/x/doc.yml' needs capabilities nobody has consented to: shell. Run \
             `cof trust /x/doc.yml` to review and approve it, or pass `--allow-capabilities \
             shell` for a scripted/CI run."
        );
    }
}
