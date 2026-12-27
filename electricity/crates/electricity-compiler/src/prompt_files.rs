//! Ports `core/prompt_files.py` — reading a `{file: ...}`
//! prompt source at compile time: literal/relative paths with no
//! `{{ }}`, confinement to the nearest `circuitry.config.json`/
//! `config.json` (checked after following symlinks, non-strict
//! resolve, before the existence check), missing/not-a-regular-file/
//! over-1-MiB/not-UTF-8/unreadable errors, universal-newline
//! translation, and the refusal for [`crate::DocumentOrigin::Generated`].
//!
//! Called first from `compile::compile_document`, matching
//! `core/compiler.py::compile_orchestration`'s order: declared prompts
//! read before the composition checks ([`crate::compose`]) before any
//! effect compiles.
//!
//! Confinement is checked against `origin`'s own `confinement_root` —
//! this module never walks for the nearest `circuitry.config.json`/
//! `config.json` itself (that's [`crate::DocumentOrigin`]'s own job).
//!
//! # Known divergences
//!
//! - [`resolve_prompt_file`]'s "could not be read" message reports the
//!   OS error text verbatim after that prefix — `std::io::Error`'s own
//!   `Display`, never a byte-for-byte match for Python's
//!   `OSError.__str__` (Rust's `Permission denied (os error 13)` vs.
//!   Python's `[Errno 13] Permission denied: '<path>'`, say). Only the
//!   Circuitry-owned prefix in front of it is pinned exactly by a
//!   corpus case (`tests/golden_compose.rs`'s own
//!   `prompts_file_unreadable_matches_circuitrys_own_prefix`); the
//!   OS-specific suffix is compared by location only (DESIGN.md §1,
//!   §12).

use crate::finding::Code;
use crate::{CompileError, DocumentOrigin};
use electricity_bytecode::DispatchFile;
use electricity_config::strerror;
use electricity_value::Value;
use indexmap::IndexMap;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::{Component, Path, PathBuf};

/// A prompt file larger than this is rejected at compile time —
/// `core/prompt_files.py::MAX_PROMPT_FILE_BYTES`.
pub(crate) const MAX_PROMPT_FILE_BYTES: u64 = 1024 * 1024;

/// The top-level `prompts:` map, read into raw text with any `{file:
/// ...}` source already resolved -- `Program.prompts`.
pub(crate) fn compile_declared_prompts(
    document: &Value,
    origin: &DocumentOrigin,
) -> Result<IndexMap<String, String>, CompileError> {
    let raw = match dict_get(document, "prompts") {
        None | Some(Value::None) => return Ok(IndexMap::new()),
        Some(value) => value,
    };
    let Value::Dict(raw_dict) = raw else {
        return Err(CompileError::new(
            Code::WrongType,
            "prompts",
            "'prompts' must be a mapping of name to template.".to_string(),
        ));
    };

    let mut declared = IndexMap::new();
    for (key, value) in raw_dict {
        let name = match key {
            Value::Str(s) if is_declared_prompt_name_shape(s) => s.clone(),
            _ => {
                let message = format!(
                    "'prompts' key {} must be a valid name ([A-Za-z_][A-Za-z0-9_]*, no '.').",
                    key.py_repr()
                );
                let mistake = CompileError::new(Code::InvalidName, "prompts", message);
                return Err(match key {
                    Value::Str(key) => mistake.with_key(key),
                    _ => mistake,
                });
            }
        };
        let field = format!("prompts.{name}");
        let text = resolve_text_or_file(value, &field, origin)?;
        declared.insert(name, text);
    }
    Ok(declared)
}

/// A declared-prompt key: `^[A-Za-z_][A-Za-z0-9_]*$` -- `core/prompt_
/// compose.py`'s `_NAME_SHAPE` further allows dotted segments for a
/// `{{> name}}` *reference*, but `compile_declared_prompts` additionally
/// rejects any `.` in a *key*, so the two conditions together reduce to
/// this plain, dot-free shape.
///
/// A single trailing `\n` is accepted on the key itself (not `\r\n`,
/// not two or more) -- Python's own `$` (without `re.MULTILINE`)
/// matches at the end of the string *or* immediately before one
/// trailing newline there, so `_NAME_SHAPE.match("greeting\n")` still
/// succeeds. A key with an embedded `\n` anywhere else still fails,
/// since the character class after it excludes `\n` either way.
fn is_declared_prompt_name_shape(name: &str) -> bool {
    let candidate = name.strip_suffix('\n').unwrap_or(name);
    let mut chars = candidate.chars();
    match chars.next() {
        Some(c) if c == '_' || c.is_ascii_alphabetic() => {}
        _ => return false,
    }
    chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

fn dict_get<'a>(document: &'a Value, key: &str) -> Option<&'a Value> {
    document.as_dict()?.get(&Value::Str(key.to_string()))
}

/// A template/content field's text: *value* itself, or a `{file: ...}`'s
/// -- `core/prompt_files.py::resolve_text_or_file`.
///
/// Used both by [`compile_declared_prompts`] (every `prompts:` entry)
/// and -- once the compile step wires it in -- by a `prompt`/`yield` effect's own
/// `template`/`messages[].content`, the only other fields `{file: ...}`
/// is allowed on.
pub(crate) fn resolve_text_or_file(
    value: &Value,
    field: &str,
    origin: &DocumentOrigin,
) -> Result<String, CompileError> {
    if let Value::Str(s) = value {
        return Ok(s.clone());
    }
    if is_dispatch_file(value) {
        return Err(unusable(
            field,
            format!(
                "{field}: 'file: {{from: <state path>}}' reads a file when the effect \
             dispatches, and is only for a prompt effect's 'template' and \
             messages[].content."
            ),
        ));
    }
    if let Some(file_value) = file_shaped(value) {
        if matches!(origin, DocumentOrigin::Text) {
            return literal_path(file_value, field).map(|_| NOT_READ.to_string());
        }
        let Some((document_dir, confinement_root)) = origin.file_dirs() else {
            return Err(no_file_of_its_own(field));
        };
        return resolve_prompt_file(file_value, field, document_dir, confinement_root);
    }
    Err(unusable(
        field,
        format!("{field} must be a string or {{file: <path>}}."),
    ))
}

/// What stands for a prompt file's text in a document whose files aren't
/// read ([`DocumentOrigin::Text`]).
const NOT_READ: &str = "(the text of a file)";

/// The error for a prompt file named at *field*.
fn unusable(field: &str, message: String) -> CompileError {
    CompileError::new(Code::PromptFile, "", message).in_step(field)
}

fn no_file_of_its_own(field: &str) -> CompileError {
    unusable(
        field,
        format!(
            "{field}: 'file:' cannot be used here — this document has no \
         file of its own (it was generated at run time, or has no \
         path: stdin, an SDK string, a 'use: inline' child)."
        ),
    )
}

/// The path a `{file: <path_str>}` names, once it is a literal relative one.
fn literal_path(file_value: &Value, field: &str) -> Result<String, CompileError> {
    let path_str = match file_value {
        Value::Str(s) if !electricity_value::pycompat::py_strip(s).is_empty() => s.clone(),
        _ => {
            return Err(unusable(
                field,
                format!("{field}: 'file' must be a non-empty string path."),
            ));
        }
    };
    if path_str.contains("{{") || path_str.contains("}}") {
        return Err(unusable(
            field,
            format!(
                "{field}: 'file' must be a literal path — it cannot contain a \
             template tag: {}.",
                repr_str(&path_str)
            ),
        ));
    }
    let raw = Path::new(&path_str);
    if raw.is_absolute() {
        return Err(unusable(
            field,
            format!(
                "{field}: 'file' must be a relative path, got absolute path {}.",
                repr_str(&path_str)
            ),
        ));
    }
    Ok(path_str)
}

/// The resolved, confined filesystem path a `{file: <path_str>}` names,
/// plus *path_str* itself (every caller needs it again for a later
/// error message) -- `core/prompt_files.py::resolve_prompt_file_path`.
/// `None` for *confinement_root* leaves out whether it is inside: for naming
/// the file, never for reading it into a run.
pub(crate) fn resolve_prompt_file_path(
    file_value: &Value,
    field: &str,
    document_dir: &Path,
    confinement_root: Option<&Path>,
) -> Result<(String, PathBuf), CompileError> {
    let path_str = literal_path(file_value, field)?;
    let candidate = document_dir.join(&path_str);
    let unresolved = |err: NotFollowed| {
        unusable(
            field,
            format!(
                "{field}: could not resolve 'file' {}: {err}",
                repr_str(&path_str)
            ),
        )
    };
    let root = confinement_root.map(real_path).transpose();
    let root = root.map_err(unresolved)?;
    let resolved = followed_in(root.as_deref(), &candidate).map_err(unresolved)?;
    if let Some(root) = root.filter(|root| !path_is_inside(&resolved, root)) {
        return Err(unusable(
            field,
            format!(
                "{field}: 'file' {} resolves outside the project ({}) — 'file:' \
             paths must stay inside it.",
                repr_str(&path_str),
                root.display()
            ),
        ));
    }
    Ok((path_str, resolved))
}

/// Reads and returns the text of a `{file: <path_str>}` prompt source --
/// `core/prompt_files.py::resolve_prompt_file`.
fn resolve_prompt_file(
    file_value: &Value,
    field: &str,
    document_dir: &Path,
    confinement_root: &Path,
) -> Result<String, CompileError> {
    let (path_str, resolved) =
        resolve_prompt_file_path(file_value, field, document_dir, Some(confinement_root))?;

    if !resolved.exists() {
        return Err(unusable(
            field,
            format!("{field}: 'file' {} does not exist.", repr_str(&path_str)),
        ));
    }
    if !resolved.is_file() {
        return Err(unusable(
            field,
            format!(
                "{field}: 'file' {} is not a regular file.",
                repr_str(&path_str)
            ),
        ));
    }

    let metadata = std::fs::metadata(&resolved).map_err(|err| {
        unusable(
            field,
            format!(
                "{field}: 'file' {} could not be read: {err}",
                repr_str(&path_str)
            ),
        )
    })?;
    let size = metadata.len();
    if size > MAX_PROMPT_FILE_BYTES {
        return Err(unusable(
            field,
            format!(
                "{field}: 'file' {} is {size} bytes, over the {MAX_PROMPT_FILE_BYTES}-byte \
             limit for a prompt file.",
                repr_str(&path_str)
            ),
        ));
    }

    // Shared with the consent/resume digest (#405): this is the only
    // on-disk read this file gets in the whole load/consent/compile cycle
    // it belongs to -- `crate::file_cache::read_cached`'s own doc comment.
    let bytes = crate::file_cache::read_cached(&resolved).map_err(|err| {
        unusable(
            field,
            format!(
                "{field}: 'file' {} could not be read: {err}",
                repr_str(&path_str)
            ),
        )
    })?;

    // The bytes actually used, not just the metadata check above: a cache
    // hit's bytes came from an earlier read (the digest walk's own, say)
    // that never checked this limit at all -- `core/prompt_files.py::
    // resolve_prompt_file`'s own second check.
    let len = bytes.len() as u64;
    if len > MAX_PROMPT_FILE_BYTES {
        return Err(unusable(
            field,
            format!(
                "{field}: 'file' {} is {len} bytes, over the {MAX_PROMPT_FILE_BYTES}-byte \
             limit for a prompt file.",
                repr_str(&path_str)
            ),
        ));
    }

    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => text.to_string(),
        Err(_) => {
            return Err(unusable(
                field,
                format!(
                    "{field}: 'file' {} is not valid UTF-8: {}",
                    repr_str(&path_str),
                    describe_utf8_error(&bytes)
                ),
            ));
        }
    };
    Ok(universal_newlines(&text))
}

/// `core/prompt_files.py::is_dispatch_file`: the `{file: {from: ...}, ...}`
/// shape, valid or not.
pub fn is_dispatch_file(value: &Value) -> bool {
    let Value::Dict(dict) = value else {
        return false;
    };
    matches!(
        dict.get(&Value::Str("file".to_string())),
        Some(Value::Dict(_))
    )
}

/// `within: {from: input.<name>}`'s path: one non-empty name under `input`,
/// holding no `.`, whitespace, `{` or `}` -- `_WITHIN_INPUT_PATH`.
pub(crate) fn is_within_input_path(path: &str) -> bool {
    let Some(name) = path.strip_prefix("input.") else {
        return false;
    };
    !name.is_empty()
        && !name.chars().any(|c| {
            c == '.' || c == '{' || c == '}' || electricity_value::pycompat::is_py_whitespace(c)
        })
}

/// `core/prompt_files.py::compile_dispatch_file`: checks a `{file: {from:
/// <path>}, within: <dir>}` and compiles it. *trusted* is true for a
/// document run by path: only then can a literal `within` leave the
/// project.
pub(crate) fn compile_dispatch_file(
    dict: &electricity_value::Dict,
    field: &str,
    effect_path: &str,
    loop_names: &std::collections::BTreeSet<String>,
    origin: &DocumentOrigin,
) -> Result<DispatchFile, CompileError> {
    if matches!(origin, DocumentOrigin::Generated) {
        return Err(no_file_of_its_own(field));
    }
    let key = |name: &str| Value::Str(name.to_string());
    let Some(within_raw) = dict.get(&key("within")) else {
        return Err(unusable(
            field,
            format!(
                "{field}: 'within' is required with 'file: {{from: <path>}}' — the \
             directory the file must stay inside."
            ),
        ));
    };
    let mut extra: Vec<String> = dict
        .keys()
        .filter(|k| **k != key("file") && **k != key("within"))
        .map(Value::py_str)
        .collect();
    if !extra.is_empty() {
        extra.sort();
        let listed: Vec<String> = extra.iter().map(|k| repr_str(k)).collect();
        return Err(unusable(
            field,
            format!(
                "{field}: 'file: {{from: <path>}}' takes only 'file' and 'within'; got [{}].",
                listed.join(", ")
            ),
        ));
    }

    let Some(Value::Dict(file_ref)) = dict.get(&key("file")) else {
        unreachable!("is_dispatch_file already checked 'file' is a mapping");
    };
    let from_value = file_ref.get(&key("from"));
    let path_from = match from_value {
        Some(Value::Str(from))
            if file_ref.len() == 1 && !electricity_value::pycompat::py_strip(from).is_empty() =>
        {
            electricity_value::pycompat::py_strip(from).to_string()
        }
        _ => {
            return Err(unusable(
                field,
                format!(
                    "{field}: 'file' must be a path, or {{from: <state path>}}; got {}.",
                    Value::Dict(file_ref.clone()).py_repr()
                ),
            ));
        }
    };
    crate::state_ns::validate_reference_path(
        &path_from,
        &format!("Prompt {field} file"),
        effect_path,
        loop_names,
    )
    .map_err(|err| err.in_field("file.from").in_step(field))?;

    let mut within: Option<String> = None;
    let mut within_from: Option<String> = None;
    match within_raw {
        Value::Str(text) => {
            if text.contains("{{") || text.contains("}}") {
                return Err(unusable(
                    field,
                    format!(
                        "{field}: 'within' must be a literal path — it cannot contain a \
                     template tag: {}.",
                        repr_str(text)
                    ),
                ));
            }
            if electricity_value::pycompat::py_strip(text).is_empty()
                || !Path::new(text).is_absolute()
            {
                return Err(unusable(
                    field,
                    format!(
                        "{field}: 'within' must be an absolute path, or {{from: input.<name>}}; \
                     got {}.",
                        repr_str(text)
                    ),
                ));
            }
            within = Some(text.clone());
        }
        Value::Dict(within_ref)
            if within_ref.len() == 1
                && matches!(
                    within_ref.get(&key("from")),
                    Some(Value::Str(from)) if is_within_input_path(electricity_value::pycompat::py_strip(from))
                ) =>
        {
            if let Some(Value::Str(from)) = within_ref.get(&key("from")) {
                within_from = Some(electricity_value::pycompat::py_strip(from).to_string());
            }
        }
        other => {
            return Err(unusable(
                field,
                format!(
                    "{field}: 'within' must be an absolute path, or {{from: input.<name>}} — \
                 never an effect's output; got {}.",
                    other.py_repr()
                ),
            ));
        }
    }

    let confine_to = match origin {
        DocumentOrigin::LimitedFile {
            confinement_root, ..
        } => Some(confinement_root.display().to_string()),
        _ => None,
    };
    if let (Some(within), Some(root)) = (&within, &confine_to) {
        let unresolved = |err: NotFollowed| {
            unusable(
                field,
                format!(
                    "{field}: could not resolve 'within' {}: {err}",
                    repr_str(within)
                ),
            )
        };
        let resolved_root = real_path(Path::new(root)).map_err(unresolved)?;
        let resolved_within =
            followed_in(Some(&resolved_root), Path::new(within)).map_err(unresolved)?;
        if !path_is_inside(&resolved_within, &resolved_root) {
            return Err(unusable(
                field,
                format!(
                    "{field}: 'within' {} resolves outside the project ({}) — a limited \
                 document's 'within' must stay inside it.",
                    repr_str(within),
                    resolved_root.display()
                ),
            ));
        }
    }
    Ok(DispatchFile {
        path_from,
        within,
        within_from,
        confine_to,
    })
}

/// What [`read_dispatch_file`] read: the text and its
/// `meta.template_files` record's own fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchFileRead {
    pub text: String,
    pub path: String,
    pub sha256: String,
    pub chars: usize,
    /// The resolved `within` directory (`core/prompt_files.py::
    /// DispatchFileText.within`) -- the `agent` tool's own
    /// `meta.params_rendered.prompt` record needs it; a `template`/
    /// message `file` has no equivalent field, so this is unused there.
    pub within: String,
}

/// `core/prompt_files.py::read_dispatch_file`, with the two state values
/// already resolved by the caller (*raw_path* from `source.path_from`,
/// *within_value* from `source.within_from`, `None` when absent): reads the
/// file the way the effect's dispatch does, verbatim -- bytes decoded as
/// UTF-8, no newline translation. Every error is the full message,
/// `"<effect_label>: <field>: <problem>"`.
pub fn read_dispatch_file(
    source: &DispatchFile,
    raw_path: Option<&Value>,
    within_value: Option<&Value>,
    field: &str,
    effect_label: &str,
) -> Result<DispatchFileRead, String> {
    let fail = |problem: String| format!("{effect_label}: {field}: {problem}");

    let raw_path_str = match raw_path {
        Some(Value::Str(text)) if !electricity_value::pycompat::py_strip(text).is_empty() => {
            text.as_str()
        }
        other => {
            return Err(fail(format!(
                "'file: {{from: {}}}' resolved to {}; expected a file path string.",
                source.path_from,
                other
                    .map(Value::py_repr)
                    .unwrap_or_else(|| "None".to_string())
            )));
        }
    };

    let (within_resolved_value, within_label) = match &source.within {
        Some(literal) => (Some(Value::Str(literal.clone())), repr_str(literal)),
        None => (
            within_value.cloned(),
            format!(
                "{{from: {}}}",
                source.within_from.as_deref().unwrap_or_default()
            ),
        ),
    };
    let within_str = match &within_resolved_value {
        Some(Value::Str(text)) if Path::new(text).is_absolute() => text.as_str(),
        other => {
            return Err(fail(format!(
                "'within' {within_label} resolved to {}; expected an absolute directory path.",
                other
                    .as_ref()
                    .map(Value::py_repr)
                    .unwrap_or_else(|| "None".to_string())
            )));
        }
    };
    if within_str.contains('\0') {
        return Err(fail(format!(
            "could not resolve 'within' {}: embedded null byte",
            repr_str(within_str)
        )));
    }
    let project = source.confine_to.as_deref().map(Path::new).map(real_path);
    let project = project
        .transpose()
        .map_err(|err| fail(format!("could not resolve the project directory: {err}")))?;
    let within_dir = followed_in(project.as_deref(), Path::new(within_str)).map_err(|err| {
        fail(format!(
            "could not resolve 'within' {}: {err}",
            repr_str(within_str)
        ))
    })?;
    if let Some(project) = project.filter(|project| !path_is_inside(&within_dir, project)) {
        return Err(fail(format!(
            "'within' {} resolves outside the project ({}) — a limited document's \
             'within' must stay inside it.",
            repr_str(within_str),
            project.display()
        )));
    }

    if raw_path_str.contains('\0') {
        return Err(fail(format!(
            "could not resolve file {}: embedded null byte",
            repr_str(raw_path_str)
        )));
    }
    let candidate = Path::new(raw_path_str);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        within_dir.join(candidate)
    };
    let resolved = followed_in(Some(&within_dir), &joined).map_err(|err| {
        fail(format!(
            "could not resolve file {}: {err}",
            repr_str(raw_path_str)
        ))
    })?;
    if !path_is_inside(&resolved, &within_dir) {
        return Err(fail(format!(
            "file {} resolves outside 'within' ({}).",
            repr_str(raw_path_str),
            within_dir.display()
        )));
    }

    if !resolved.exists() {
        return Err(fail(format!(
            "file {} does not exist.",
            repr_str(raw_path_str)
        )));
    }
    if !resolved.is_file() {
        return Err(fail(format!(
            "file {} is not a regular file.",
            repr_str(raw_path_str)
        )));
    }
    let read_error = |err: io::Error| {
        fail(format!(
            "file {} could not be read: {err}",
            repr_str(raw_path_str)
        ))
    };
    let mut bytes = Vec::new();
    {
        use std::io::Read;
        let file = std::fs::File::open(&resolved).map_err(read_error)?;
        file.take(MAX_PROMPT_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(read_error)?;
    }
    if bytes.len() as u64 > MAX_PROMPT_FILE_BYTES {
        return Err(fail(format!(
            "file {} is over the {MAX_PROMPT_FILE_BYTES}-byte limit for a prompt file.",
            repr_str(raw_path_str)
        )));
    }
    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => text.to_string(),
        Err(_) => {
            return Err(fail(format!(
                "file {} is not valid UTF-8: {}",
                repr_str(raw_path_str),
                describe_utf8_error(&bytes)
            )));
        }
    };
    Ok(DispatchFileRead {
        chars: text.chars().count(),
        sha256: format!("{:x}", Sha256::digest(&bytes)),
        path: resolved.display().to_string(),
        within: within_dir.display().to_string(),
        text,
    })
}

/// Python `repr()` of a plain string -- every `{path_str!r}` in
/// `core/prompt_files.py`'s own messages.
fn repr_str(s: &str) -> String {
    Value::Str(s.to_string()).py_repr()
}

/// *value* if it is shaped exactly `{file: ...}` (one key, named
/// `"file"`) -- the same shape test [`resolve_text_or_file`] and
/// `core/prompt_compose.py`'s own `resolve()`/`_resolve_file_field_text`
/// helpers use, factored out for [`crate::digest`]'s best-effort
/// prompt-file scan, which (like those two) does not care *why* a value
/// isn't `{file: ...}`-shaped, only whether it is.
pub(crate) fn file_shaped(value: &Value) -> Option<&Value> {
    let Value::Dict(dict) = value else {
        return None;
    };
    let file_key = Value::Str("file".to_string());
    if dict.len() == 1 {
        dict.get(&file_key)
    } else {
        None
    }
}

/// `core/prompt_files.py::path_is_inside`: *path* is *root* itself or lies
/// under it; both already resolved.
pub(crate) fn path_is_inside(path: &Path, root: &Path) -> bool {
    path == root || path.starts_with(root)
}

/// `\r\n` and a lone `\r` both become `\n` -- Python's universal-newline
/// text-mode translation (`Path.read_text`'s default), applied in two
/// passes so a run like `\r\r\n` (a lone-CR line ending immediately
/// followed by a CRLF one) still produces two line breaks, not one.
fn universal_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// [`real_path`] didn't get to the end. What `so_far` leads to isn't known, so
/// nothing is opened because of where that is.
#[derive(Debug)]
pub struct NotFollowed {
    pub so_far: PathBuf,
    pub why: io::Error,
}

impl fmt::Display for NotFollowed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&strerror(&self.why))
    }
}

/// As many links as one path may lead through. (Linux follows as many, macOS 32.)
const MAX_LINKS: usize = 40;

/// `core/prompt_files.py::real_path`: where *path* leads, with every link in it
/// followed, whether there is anything or not -- `fs::canonicalize` needs all of
/// it to exist. To check where a file is, and then to open that.
pub fn real_path(path: &Path) -> Result<PathBuf, NotFollowed> {
    follow(path, None)
}

/// `core/prompt_files.py::leads_into`: whether *path*, followed to its end, is
/// in the folder *root*, which is already resolved, and doesn't get there
/// through another one.
pub fn leads_into(path: &Path, root: &Path) -> bool {
    follow(path, Some(root)).is_ok_and(|real| path_is_inside(&real, root))
}

/// [`real_path`]. *only_in*: the folder that a path somebody else wrote may
/// lead into. It stops at a `..` out of any other, unless that is above it:
/// `../there/../lib/x.yml` is a file only where `there` is a folder, so what is
/// found by it would tell.
fn follow(path: &Path, only_in: Option<&Path>) -> Result<PathBuf, NotFollowed> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        let here = std::env::current_dir().map_err(|why| NotFollowed {
            so_far: path.to_path_buf(),
            why,
        })?;
        here.join(path)
    };

    let mut queue: VecDeque<OsString> = VecDeque::new();
    push_components(&absolute, &mut queue);

    let mut resolved = PathBuf::from("/");
    let mut links = 0;

    let is_around =
        |folder: &Path, root: &Path| path_is_inside(folder, root) || path_is_inside(root, folder);

    while let Some(part) = queue.pop_front() {
        if part == ".." {
            if only_in.is_some_and(|root| !is_around(&resolved, root)) {
                resolved.push(part);
                resolved.extend(queue);
                return Err(NotFollowed {
                    so_far: resolved,
                    why: io::Error::other("it leads through another folder"),
                });
            }
            resolved.pop();
            continue;
        }
        let here = resolved.join(&part);
        let found = std::fs::symlink_metadata(&here);
        if !found.is_ok_and(|meta| meta.file_type().is_symlink()) {
            resolved = here; // It is no link, or isn't there.
            continue;
        }
        links += 1;
        let target = if links > MAX_LINKS {
            Err(io::Error::other("Too many levels of symbolic links"))
        } else {
            std::fs::read_link(&here)
        };
        let target = match target {
            Ok(target) => target,
            Err(why) => {
                // (`join` of nothing would leave a `/` at the end.)
                let mut so_far = here;
                so_far.extend(queue);
                return Err(NotFollowed { so_far, why });
            }
        };
        if target.is_absolute() {
            resolved = PathBuf::from("/");
        }
        let mut target_queue: VecDeque<OsString> = VecDeque::new();
        push_components(&target, &mut target_queue);
        target_queue.append(&mut queue);
        queue = target_queue;
    }
    Ok(resolved)
}

/// [`real_path`], or as far as that got: to compare, not to open.
pub fn followed(path: &Path) -> PathBuf {
    real_path(path).unwrap_or_else(|stopped| stopped.so_far)
}

/// `core/prompt_files.py::document_path`: where the document at *path* is,
/// links followed, or as far as that goes.
pub fn document_path(path: &Path) -> PathBuf {
    electricity_config::located(path).unwrap_or_else(|_| followed(path))
}

/// [`real_path`] of *path*, which has to be inside *root*. One that has left it
/// when a link can't be followed comes back as it is then, so that a path to a
/// file of the user's gets the same answer whether that is a link or not.
fn followed_in(root: Option<&Path>, path: &Path) -> Result<PathBuf, NotFollowed> {
    real_path(path).or_else(|stopped| match root {
        Some(root) if !path_is_inside(&stopped.so_far, root) => Ok(stopped.so_far),
        _ => Err(stopped),
    })
}

fn push_components(path: &Path, queue: &mut VecDeque<OsString>) {
    for component in path.components() {
        match component {
            Component::Normal(part) => queue.push_back(part.to_os_string()),
            Component::ParentDir => queue.push_back(OsString::from("..")),
            Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
        }
    }
}

/// Why *bytes* is not valid UTF-8, formatted exactly like CPython's
/// `UnicodeDecodeError.__str__` (`'utf-8' codec can't decode byte 0xXX
/// in position N: <reason>` for a single bad byte, or `can't decode
/// bytes in position N-M: <reason>` when one or more otherwise-valid
/// continuation bytes were already read before the failure) -- the
/// exact table CPython's own UTF-8 decoder uses: a lead byte in
/// `0x80..=0xC1`/`0xF5..=0xFF` is invalid outright ("invalid start
/// byte"); `0xE0`/`0xED`/`0xF0`/`0xF4` narrow their *first* continuation
/// byte's valid range to exclude overlong encodings, surrogates, and
/// codepoints past `U+10FFFF`; every other continuation byte must fall
/// in `0x80..=0xBF`.
fn describe_utf8_error(bytes: &[u8]) -> String {
    let (start, consumed, reason) =
        find_utf8_error(bytes).expect("describe_utf8_error called on valid UTF-8");
    if consumed == 1 {
        format!(
            "'utf-8' codec can't decode byte 0x{:02x} in position {start}: {reason}",
            bytes[start]
        )
    } else {
        format!(
            "'utf-8' codec can't decode bytes in position {start}-{}: {reason}",
            start + consumed - 1
        )
    }
}

/// The first invalid byte sequence in *bytes*: its start index, how many
/// leading bytes of that sequence (the lead byte plus any valid
/// continuation bytes already read) were consumed before the failure,
/// and why. `None` when *bytes* is entirely valid UTF-8.
fn find_utf8_error(bytes: &[u8]) -> Option<(usize, usize, &'static str)> {
    let mut i = 0;
    while i < bytes.len() {
        let lead = bytes[i];
        if lead < 0x80 {
            i += 1;
            continue;
        }
        let Some((total_len, min1, max1)) = utf8_lead_shape(lead) else {
            return Some((i, 1, "invalid start byte"));
        };
        // `seq_idx` doubles as the already-validated byte count (lead
        // plus every continuation byte validated so far) when a check
        // below fails at it: at `seq_idx == 1` only the lead byte has
        // been read, matching the single-byte "byte 0xXX" message form.
        for seq_idx in 1..total_len {
            let Some(&cont) = bytes.get(i + seq_idx) else {
                return Some((i, seq_idx, "unexpected end of data"));
            };
            let (lo, hi) = if seq_idx == 1 {
                (min1, max1)
            } else {
                (0x80, 0xBF)
            };
            if cont < lo || cont > hi {
                return Some((i, seq_idx, "invalid continuation byte"));
            }
        }
        i += total_len;
    }
    None
}

/// For a valid UTF-8 lead byte: `(total sequence length, first
/// continuation byte's min, first continuation byte's max)` -- `None`
/// for a byte that can never lead a sequence (`0x80..=0xC1`, a stray
/// continuation byte or an overlong 2-byte lead; `0xF5..=0xFF`, past the
/// max codepoint).
fn utf8_lead_shape(lead: u8) -> Option<(usize, u8, u8)> {
    match lead {
        0xC2..=0xDF => Some((2, 0x80, 0xBF)),
        0xE0 => Some((3, 0xA0, 0xBF)),
        0xE1..=0xEC => Some((3, 0x80, 0xBF)),
        0xED => Some((3, 0x80, 0x9F)),
        0xEE..=0xEF => Some((3, 0x80, 0xBF)),
        0xF0 => Some((4, 0x90, 0xBF)),
        0xF1..=0xF3 => Some((4, 0x80, 0xBF)),
        0xF4 => Some((4, 0x80, 0x8F)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_value::Dict;
    use std::fs;
    use std::ops::Deref;
    use std::os::unix::fs::symlink;

    fn origin_at(dir: &Path) -> DocumentOrigin {
        DocumentOrigin::File {
            document_dir: dir.to_path_buf(),
            confinement_root: dir.to_path_buf(),
        }
    }

    /// A temporary directory removed when dropped, so a test's own
    /// scratch tree doesn't outlive it on disk.
    struct TempDir(PathBuf);

    impl Deref for TempDir {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn temp_dir(tag: &str) -> TempDir {
        let root = std::env::temp_dir().join(format!(
            "electricity-prompt-files-test-{tag}-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        fs::create_dir_all(&root).unwrap();
        TempDir(fs::canonicalize(&root).unwrap())
    }

    fn prompts_document(entries: Vec<(&str, Value)>) -> Value {
        let mut dict = Dict::new();
        let mut prompts = Dict::new();
        for (k, v) in entries {
            prompts.insert(Value::Str(k.to_string()), v);
        }
        dict.insert(Value::Str("prompts".to_string()), Value::Dict(prompts));
        Value::Dict(dict)
    }

    fn file_value(path: &str) -> Value {
        let mut dict = Dict::new();
        dict.insert(Value::Str("file".to_string()), Value::Str(path.to_string()));
        Value::Dict(dict)
    }

    #[test]
    fn document_with_no_prompts_key_passes_through() {
        let document = Value::Dict(Dict::new());
        let dir = temp_dir("no-prompts");
        let result = compile_declared_prompts(&document, &origin_at(&dir));
        assert_eq!(result, Ok(IndexMap::new()));
    }

    #[test]
    fn null_prompts_key_passes_through() {
        let mut dict = Dict::new();
        dict.insert(Value::Str("prompts".to_string()), Value::None);
        let dir = temp_dir("null-prompts");
        let result = compile_declared_prompts(&Value::Dict(dict), &origin_at(&dir));
        assert_eq!(result, Ok(IndexMap::new()));
    }

    #[test]
    fn non_mapping_prompts_is_rejected() {
        let mut dict = Dict::new();
        dict.insert(
            Value::Str("prompts".to_string()),
            Value::Str("x".to_string()),
        );
        let dir = temp_dir("non-mapping-prompts");
        let err = compile_declared_prompts(&Value::Dict(dict), &origin_at(&dir)).unwrap_err();
        assert_eq!(err.0, "'prompts' must be a mapping of name to template.");
    }

    #[test]
    fn inline_text_prompt_passes_through_unchanged() {
        let document = prompts_document(vec![("greeting", Value::Str("hi there".to_string()))]);
        let dir = temp_dir("inline-text");
        let result = compile_declared_prompts(&document, &origin_at(&dir)).unwrap();
        assert_eq!(result.get("greeting").unwrap(), "hi there");
    }

    #[test]
    fn dotted_prompt_name_is_rejected() {
        let document = prompts_document(vec![("a.b", Value::Str("x".to_string()))]);
        let dir = temp_dir("dotted-name");
        let err = compile_declared_prompts(&document, &origin_at(&dir)).unwrap_err();
        assert_eq!(
            err.0,
            "'prompts' key 'a.b' must be a valid name ([A-Za-z_][A-Za-z0-9_]*, no '.')."
        );
    }

    #[test]
    fn a_single_trailing_newline_in_a_prompt_key_is_accepted() {
        // Python's own `$` (no `re.MULTILINE`) matches just before one
        // trailing newline too, so `_NAME_SHAPE.match("greeting\n")`
        // still succeeds -- this port must accept the same key.
        let document = prompts_document(vec![("greeting\n", Value::Str("hi".to_string()))]);
        let dir = temp_dir("trailing-newline-key");
        let result = compile_declared_prompts(&document, &origin_at(&dir)).unwrap();
        assert_eq!(result.get("greeting\n").unwrap(), "hi");
    }

    #[test]
    fn two_trailing_newlines_in_a_prompt_key_are_rejected() {
        let document = prompts_document(vec![("greeting\n\n", Value::Str("hi".to_string()))]);
        let dir = temp_dir("double-trailing-newline-key");
        let err = compile_declared_prompts(&document, &origin_at(&dir)).unwrap_err();
        assert_eq!(
            err.0,
            "'prompts' key 'greeting\\n\\n' must be a valid name ([A-Za-z_][A-Za-z0-9_]*, no '.')."
        );
    }

    #[test]
    fn non_string_prompt_key_is_rejected() {
        let mut prompts = Dict::new();
        prompts.insert(Value::Int(5.into()), Value::Str("x".to_string()));
        let mut dict = Dict::new();
        dict.insert(Value::Str("prompts".to_string()), Value::Dict(prompts));
        let dir = temp_dir("non-string-key");
        let err = compile_declared_prompts(&Value::Dict(dict), &origin_at(&dir)).unwrap_err();
        assert_eq!(
            err.0,
            "'prompts' key 5 must be a valid name ([A-Za-z_][A-Za-z0-9_]*, no '.')."
        );
    }

    #[test]
    fn file_prompt_reads_and_translates_newlines() {
        let dir = temp_dir("file-newlines");
        fs::write(dir.join("voice.md"), "line one\r\nline two\rline three").unwrap();
        let document = prompts_document(vec![("voice", file_value("voice.md"))]);
        let result = compile_declared_prompts(&document, &origin_at(&dir)).unwrap();
        assert_eq!(
            result.get("voice").unwrap(),
            "line one\nline two\nline three"
        );
    }

    #[test]
    fn missing_file_is_an_error() {
        let dir = temp_dir("missing-file");
        let document = prompts_document(vec![("voice", file_value("nope.md"))]);
        let err = compile_declared_prompts(&document, &origin_at(&dir)).unwrap_err();
        assert_eq!(err.0, "prompts.voice: 'file' 'nope.md' does not exist.");
    }

    #[test]
    fn directory_as_file_is_not_a_regular_file() {
        let dir = temp_dir("dir-as-file");
        fs::create_dir(dir.join("sub")).unwrap();
        let document = prompts_document(vec![("voice", file_value("sub"))]);
        let err = compile_declared_prompts(&document, &origin_at(&dir)).unwrap_err();
        assert_eq!(err.0, "prompts.voice: 'file' 'sub' is not a regular file.");
    }

    #[test]
    fn oversized_file_is_rejected() {
        let dir = temp_dir("oversized");
        fs::write(
            dir.join("big.md"),
            vec![b'x'; (MAX_PROMPT_FILE_BYTES + 1) as usize],
        )
        .unwrap();
        let document = prompts_document(vec![("voice", file_value("big.md"))]);
        let err = compile_declared_prompts(&document, &origin_at(&dir)).unwrap_err();
        assert_eq!(
            err.0,
            format!(
                "prompts.voice: 'file' 'big.md' is {} bytes, over the {MAX_PROMPT_FILE_BYTES}-byte \
                 limit for a prompt file.",
                MAX_PROMPT_FILE_BYTES + 1
            )
        );
    }

    #[test]
    fn non_utf8_file_reports_cpythons_message() {
        let dir = temp_dir("non-utf8");
        fs::write(dir.join("bad.md"), [b'a', b'b', b'c', 0xff, b'd']).unwrap();
        let document = prompts_document(vec![("voice", file_value("bad.md"))]);
        let err = compile_declared_prompts(&document, &origin_at(&dir)).unwrap_err();
        assert_eq!(
            err.0,
            "prompts.voice: 'file' 'bad.md' is not valid UTF-8: 'utf-8' codec can't \
             decode byte 0xff in position 3: invalid start byte"
        );
    }

    #[test]
    fn absolute_file_path_is_rejected() {
        let dir = temp_dir("absolute-path");
        let document = prompts_document(vec![("voice", file_value("/etc/passwd"))]);
        let err = compile_declared_prompts(&document, &origin_at(&dir)).unwrap_err();
        assert_eq!(
            err.0,
            "prompts.voice: 'file' must be a relative path, got absolute path '/etc/passwd'."
        );
    }

    #[test]
    fn template_tag_in_path_is_rejected() {
        let dir = temp_dir("template-tag");
        let document = prompts_document(vec![("voice", file_value("{{input.name}}.md"))]);
        let err = compile_declared_prompts(&document, &origin_at(&dir)).unwrap_err();
        assert_eq!(
            err.0,
            "prompts.voice: 'file' must be a literal path — it cannot contain a \
             template tag: '{{input.name}}.md'."
        );
    }

    #[test]
    fn symlink_escaping_the_project_is_rejected() {
        let project = temp_dir("symlink-project");
        let outside = temp_dir("symlink-outside");
        fs::write(outside.join("secret.md"), "shh").unwrap();
        symlink(outside.join("secret.md"), project.join("link.md")).unwrap();
        let document = prompts_document(vec![("voice", file_value("link.md"))]);
        let err = compile_declared_prompts(&document, &origin_at(&project)).unwrap_err();
        assert!(
            err.0.contains("resolves outside the project"),
            "unexpected error: {}",
            err.0
        );
    }

    #[test]
    fn symlink_staying_inside_the_project_is_allowed() {
        let project = temp_dir("symlink-inside");
        fs::create_dir(project.join("sub")).unwrap();
        fs::write(project.join("sub/real.md"), "hi").unwrap();
        symlink(project.join("sub/real.md"), project.join("link.md")).unwrap();
        let document = prompts_document(vec![("voice", file_value("link.md"))]);
        let result = compile_declared_prompts(&document, &origin_at(&project)).unwrap();
        assert_eq!(result.get("voice").unwrap(), "hi");
    }

    #[test]
    fn file_on_a_generated_document_is_refused() {
        let document = prompts_document(vec![("voice", file_value("voice.md"))]);
        let err = compile_declared_prompts(&document, &DocumentOrigin::Generated).unwrap_err();
        assert!(
            err.0.contains("has no file of its own"),
            "unexpected error: {}",
            err.0
        );
    }

    #[test]
    fn non_string_file_value_is_rejected() {
        let mut file_dict = Dict::new();
        file_dict.insert(Value::Str("file".to_string()), Value::Int(5.into()));
        let document = prompts_document(vec![("voice", Value::Dict(file_dict))]);
        let dir = temp_dir("non-string-file-value");
        let err = compile_declared_prompts(&document, &origin_at(&dir)).unwrap_err();
        assert_eq!(
            err.0,
            "prompts.voice: 'file' must be a non-empty string path."
        );
    }

    #[test]
    fn non_string_non_file_value_is_rejected() {
        let document = prompts_document(vec![("voice", Value::Int(5.into()))]);
        let dir = temp_dir("non-string-non-file-value");
        let err = compile_declared_prompts(&document, &origin_at(&dir)).unwrap_err();
        assert_eq!(err.0, "prompts.voice must be a string or {file: <path>}.");
    }

    #[test]
    fn real_path_leaves_a_missing_trailing_component_literal() {
        let dir = temp_dir("real-path-missing");
        let resolved = real_path(&dir.join("does/not/exist.md")).unwrap();
        assert_eq!(resolved, dir.join("does/not/exist.md"));
    }

    #[test]
    fn real_path_normalizes_dot_dot() {
        let dir = temp_dir("real-path-dotdot");
        fs::create_dir(dir.join("sub")).unwrap();
        let resolved = real_path(&dir.join("sub/../sub/x.md")).unwrap();
        assert_eq!(resolved, dir.join("sub/x.md"));
    }

    #[cfg(unix)]
    #[test]
    fn real_path_stops_where_links_go_in_a_circle() {
        let dir = temp_dir("real-path-circle");
        std::os::unix::fs::symlink("circle", dir.join("circle")).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", dir.join("link")).unwrap();
        for name in ["circle", "circle/../link", "circle/x"] {
            let stopped = real_path(&dir.join(name)).unwrap_err();
            assert_eq!(stopped.to_string(), "Too many levels of symbolic links");
            assert_eq!(stopped.so_far.as_os_str(), dir.join(name).as_os_str());
            assert_eq!(followed(&dir.join(name)), dir.join(name));
        }
    }

    /// `core/prompt_files.py::_followed_in`: a path that has left the folder
    /// gets one answer, whether what is there is a link or not.
    #[cfg(unix)]
    #[test]
    fn followed_in_does_not_tell_what_is_outside() {
        let dir = temp_dir("followed-in");
        let (inside, outside) = (dir.join("inside"), dir.join("outside"));
        fs::create_dir(&inside).unwrap();
        for link in 1..MAX_LINKS {
            let next = format!("l{}", link + 1);
            std::os::unix::fs::symlink(next, inside.join(format!("l{link}"))).unwrap();
        }
        std::os::unix::fs::symlink(&outside, inside.join(format!("l{MAX_LINKS}"))).unwrap();
        let first = inside.join("l1");
        assert_eq!(followed_in(Some(&inside), &first).unwrap(), outside);
        std::os::unix::fs::symlink("elsewhere", &outside).unwrap();
        assert_eq!(followed_in(Some(&inside), &first).unwrap(), outside);
        assert!(followed_in(None, &first).is_err());
        assert!(followed_in(Some(&dir), &first).is_err());
    }

    /// Through another folder, the system follows a path only where that one
    /// is there: such a path doesn't lead into its own.
    #[cfg(unix)]
    #[test]
    fn leads_into_goes_through_no_other_folder() {
        let dir = temp_dir("leads-into");
        let own = dir.join("own");
        fs::create_dir(&own).unwrap();
        std::os::unix::fs::symlink("../other/../own/a", own.join("back")).unwrap();
        for path in ["a", "a/../b", "../own/a", "a/b/../../../own"] {
            assert!(leads_into(&own.join(path), &own), "{path}");
        }
        for path in ["../other/../own/a", "back", "../../a"] {
            assert!(!leads_into(&own.join(path), &own), "{path}");
        }
        assert_eq!(real_path(&own.join("back")).unwrap(), own.join("a"));
    }

    /// macOS opens what is behind a link that it lets nobody read.
    #[cfg(target_os = "macos")]
    #[test]
    fn real_path_stops_at_a_link_that_cannot_be_read() {
        let dir = temp_dir("real-path-closed");
        let link = dir.join("link");
        fs::write(dir.join("file"), "x").unwrap();
        std::os::unix::fs::symlink("file", &link).unwrap();
        let mut chmod = std::process::Command::new("/bin/chmod");
        assert!(
            chmod
                .args(["-h", "000"])
                .arg(&link)
                .status()
                .unwrap()
                .success()
        );
        assert_eq!(fs::read_to_string(&link).unwrap(), "x");
        let stopped = real_path(&link).unwrap_err();
        assert_eq!(stopped.to_string(), "Permission denied");
        assert_eq!(stopped.so_far, link);
    }

    #[test]
    fn universal_newlines_handles_mixed_line_endings() {
        assert_eq!(universal_newlines("a\r\nb\rc\nd"), "a\nb\nc\nd");
        assert_eq!(universal_newlines("a\r\r\nb"), "a\n\nb");
    }
}
