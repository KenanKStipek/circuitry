//! Ports `core/prompt_compose.py::document_content_digest`
//! byte for byte -- the document bytes plus, for each referenced prompt
//! file, its relative-path label, its 8-byte length and its bytes
//! (#407's single algorithm).
//!
//! Called from `pipeline.rs`, which has the resolved path and
//! has already read the document's own bytes by the time it has a
//! compiled [`electricity_bytecode::Program`] to attach a
//! [`electricity_bytecode::DocumentInfo`] to -- `compile_document`
//! itself never sees raw bytes or the path as given (see
//! `electricity_bytecode::Program::document`'s doc comment).

use crate::CompileError;
use crate::compose::{CHILD_LISTS, dict_get, effects_or_steps, finally_list};
use crate::prompt_files::{
    MAX_PROMPT_FILE_BYTES, document_path, file_shaped, resolve_prompt_file_path,
};
use electricity_value::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

/// `document_content_digest(resolved_path, document, confinement_root)`
/// -- the document's bytes plus every `{file: ...}` prompt source it
/// references, hashed the way `core/prompt_compose.py` hashes them:
/// SHA-256 over *resolved_path*'s own bytes, then, for each referenced
/// prompt file, in ascending order of resolved absolute path (compared
/// component by component, matching Python's `Path` ordering), its
/// label, its byte length as 8 big-endian bytes, then its bytes.
///
/// A reference that a run would refuse ([`prompt_file_bytes`], or a path
/// outside *confinement_root*) is left out, and never keeps another file
/// from counting. An `Err` only where the document itself can't be read
/// (`cli/runtime_shim.py::run`'s own treatment: "the digest is `null`
/// if the document became unreadable between the earlier load and this
/// hash", DESIGN.md §6.10).
///
/// A document can read this digest, so it tells nothing of a file outside
/// *confinement_root*. What consent is recorded under is another one
/// ([`crate::library::approval_for`]).
pub fn document_content_digest(
    resolved_path: &Path,
    document: &Value,
    confinement_root: &Path,
) -> Result<String, CompileError> {
    // Shared with the actual compile step and the document loader (#405):
    // `crate::file_cache::read_cached` is the one on-disk read this
    // document's bytes get in the whole load/consent/compile cycle they
    // belong to, while a cache is active on this thread -- see its own doc
    // comment.
    let unreadable = |err: io::Error| {
        CompileError::other(format!("could not read {}: {err}", resolved_path.display()))
    };
    let document_bytes = crate::file_cache::read_cached(resolved_path).map_err(unreadable)?;
    Ok(content_digest_of(
        &document_bytes,
        resolved_path,
        document,
        confinement_root,
    ))
}

/// [`document_content_digest`] of the document at *path* whose text is
/// *document_bytes*.
pub(crate) fn content_digest_of(
    document_bytes: &[u8],
    path: &Path,
    document: &Value,
    confinement_root: &Path,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(document_bytes);

    let document_path = document_path(path);
    let document_dir = document_path.parent().unwrap_or(&document_path);
    let mut paths: BTreeSet<PathBuf> = BTreeSet::new();
    for (_, file_value) in referenced_files(document) {
        let root = Some(confinement_root);
        if let Ok((_, path)) = resolve_prompt_file_path(file_value, "file", document_dir, root) {
            paths.insert(path);
        }
    }
    for prompt_file in paths {
        let Some(data) = prompt_file_bytes(&prompt_file) else {
            continue;
        };
        hasher.update(relative_label(document_dir, &prompt_file).as_bytes());
        hasher.update((data.len() as u64).to_be_bytes());
        hasher.update(&data);
    }
    format!("{:x}", hasher.finalize())
}

/// `core/prompt_compose.py::iter_referenced_prompt_file_refs`: `(path, value)`
/// for every literal `{file: <path>}` that *document* names, *value* being
/// that path as [`resolve_prompt_file_path`] takes it.
pub(crate) fn referenced_files(document: &Value) -> impl Iterator<Item = (&str, &Value)> {
    let files = referenced_file_values(document).into_iter();
    files.filter_map(|value| {
        let file = file_shaped(value)?;
        Some((file.as_str()?, file))
    })
}

/// `core/prompt_compose.py::prompt_file_bytes`: *path*'s bytes, or `None`
/// where a run would refuse it as a prompt file: missing, not a regular
/// file, unreadable or too large.
pub(crate) fn prompt_file_bytes(path: &Path) -> Option<Vec<u8>> {
    if crate::bundled::file_size(path).ok()?? > MAX_PROMPT_FILE_BYTES {
        return None;
    }
    crate::file_cache::read_cached(path).ok()
}

/// `core/resume.py::_legacy_document_sha256` -- the pre-#407
/// `document_hash` algorithm a state file from before that change
/// recorded: *resolved_path*'s own bytes, then every referenced prompt
/// file's own bytes (sorted by resolved path, leaving out one that fails
/// to read) -- no per-file label or length
/// prefix. `--resume`'s own hash-mismatch check falls back to this when
/// the current algorithm doesn't match a saved state's recorded hash,
/// so a state file an older release wrote still resumes without
/// `--force`. COMPATIBILITY FALLBACK ONLY, same as the Python function
/// this ports -- remove both together.
///
/// Reads through [`crate::file_cache::read_cached`], same as
/// [`document_content_digest`]: this fallback runs in the same
/// load/digest cycle, on the same cache, so it never reads a byte this
/// cycle's digest or compile step didn't already read.
pub fn legacy_document_sha256(
    resolved_path: &Path,
    document: &Value,
    confinement_root: &Path,
) -> io::Result<String> {
    let document_bytes = crate::file_cache::read_cached(resolved_path)?;
    Ok(legacy_sha256_of(
        &document_bytes,
        resolved_path,
        document,
        confinement_root,
    ))
}

/// [`legacy_document_sha256`] of the document at *path* whose text is
/// *document_bytes*.
pub(crate) fn legacy_sha256_of(
    document_bytes: &[u8],
    path: &Path,
    document: &Value,
    confinement_root: &Path,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(document_bytes);

    if let Some(document_dir) = document_path(path).parent() {
        let mut paths: BTreeSet<PathBuf> = BTreeSet::new();
        for value in referenced_file_values(document) {
            let Some(file_value) = file_shaped(value) else {
                continue;
            };
            if let Ok((_, resolved)) =
                resolve_prompt_file_path(file_value, "file", document_dir, Some(confinement_root))
            {
                paths.insert(resolved);
            }
        }
        for prompt_file in paths {
            if !crate::bundled::is_file(&prompt_file) {
                continue; // Reading a pipe would wait for ever.
            }
            // A file that fails to read is skipped, not fatal --
            // `_legacy_document_sha256`'s own per-file `except
            // OSError: continue`.
            if let Ok(data) = crate::file_cache::read_cached(&prompt_file) {
                hasher.update(&data);
            }
        }
    }
    format!("{:x}", hasher.finalize())
}

/// Every value that could be a `{file: ...}` prompt source: the
/// top-level `prompts:` map's own values, and, walked the same way
/// [`crate::compose::all_effect_names`] walks the document, each
/// effect's `template` and `messages[].content` -- `core/prompt_
/// compose.py::referenced_prompt_file_paths`'s own two scans. Params/
/// `use` inputs are deliberately excluded: Circuitry's own digest
/// doesn't hash those either (only `template`/`messages[].content` --
/// and a declared prompt -- may be `{file: ...}`-shaped at all; #396
/// §3).
///
/// Walks with an explicit stack rather than recursion, so a document as
/// deep as [`electricity_value::MAX_DEPTH`] allows can't overflow the
/// stack here either.
fn referenced_file_values(document: &Value) -> Vec<&Value> {
    let mut found = Vec::new();
    if let Some(Value::Dict(prompts)) = dict_get(document, "prompts") {
        found.extend(prompts.values());
    }

    let mut pending: Vec<&Value> = Vec::new();
    pending.extend(effects_or_steps(document).iter());
    pending.extend(finally_list(document).iter());

    while let Some(effect) = pending.pop() {
        let Some(dict) = effect.as_dict() else {
            continue;
        };
        if let Some(value) = dict_get(effect, "template") {
            found.push(value);
        }
        if let Some(Value::List(messages)) = dict_get(effect, "messages") {
            for message in messages {
                if let Some(content) = dict_get(message, "content") {
                    found.push(content);
                }
            }
        }
        for field in CHILD_LISTS {
            if let Some(Value::List(items)) = dict.get(&Value::Str(field.to_string())) {
                pending.extend(items.iter());
            }
        }
    }
    found
}

/// *prompt_file*'s path, relative to *document_dir*, `/`-separated --
/// `Path(os.path.relpath(prompt_file, document_dir)).as_posix()`.
/// Location-independent: it never depends on where the project sits on
/// disk, a leading `../` included (both paths are already absolute and
/// resolved, so this is a plain common-prefix-then-remainder
/// computation, never touching the filesystem again).
pub(crate) fn relative_label(document_dir: &Path, prompt_file: &Path) -> String {
    let from: Vec<_> = document_dir.components().collect();
    let to: Vec<_> = prompt_file.components().collect();
    let common = from
        .iter()
        .zip(to.iter())
        .take_while(|(a, b)| a == b)
        .count();

    let mut parts: Vec<String> = Vec::new();
    parts.extend(std::iter::repeat_n("..".to_string(), from.len() - common));
    parts.extend(
        to[common..]
            .iter()
            .map(|c| c.as_os_str().to_string_lossy().into_owned()),
    );

    if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_value::Dict;
    use std::fs;
    use std::ops::Deref;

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
            "electricity-digest-test-{tag}-{}-{:?}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap()
        ));
        fs::create_dir_all(&root).unwrap();
        TempDir(electricity_platform::paths::canonical(&root).unwrap())
    }

    fn file_value_dict(path: &str) -> Value {
        let mut dict = Dict::new();
        dict.insert(Value::Str("file".to_string()), Value::Str(path.to_string()));
        Value::Dict(dict)
    }

    #[test]
    fn digest_of_a_document_with_no_prompt_files_is_just_the_document_bytes() {
        let dir = temp_dir("no-files");
        let doc_path = dir.join("doc.yml");
        fs::write(&doc_path, "effects: []\n").unwrap();
        let document = Value::Dict(Dict::new());

        let digest = document_content_digest(&doc_path, &document, &dir).unwrap();

        let mut expected = Sha256::new();
        expected.update(b"effects: []\n");
        assert_eq!(digest, format!("{:x}", expected.finalize()));
    }

    /// Nobody waits for what it says.
    #[cfg(unix)]
    #[test]
    fn a_prompt_file_that_is_a_pipe_is_left_out() {
        let dir = temp_dir("pipe");
        let doc_path = dir.join("doc.yml");
        fs::write(&doc_path, "x").unwrap();
        let mut made = std::process::Command::new("mkfifo");
        assert!(made.arg(dir.join("voice.md")).status().unwrap().success());
        let mut prompts = Dict::new();
        prompts.insert(Value::from("voice"), file_value_dict("voice.md"));
        let mut document = Dict::new();
        document.insert(Value::from("prompts"), Value::Dict(prompts));
        let document = Value::Dict(document);
        let of_the_document = format!("{:x}", Sha256::digest(b"x"));
        let digest = legacy_document_sha256(&doc_path, &document, &dir).unwrap();
        assert_eq!(digest, of_the_document);
        let digest = document_content_digest(&doc_path, &document, &dir).unwrap();
        assert_eq!(digest, of_the_document);
    }

    #[test]
    fn digest_changes_when_a_referenced_prompt_file_changes() {
        let dir = temp_dir("prompt-file-changes");
        let doc_path = dir.join("doc.yml");
        fs::write(&doc_path, "prompts:\n  voice: {file: voice.md}\n").unwrap();
        fs::write(dir.join("voice.md"), "be nice").unwrap();

        let mut prompts = Dict::new();
        prompts.insert(Value::Str("voice".to_string()), file_value_dict("voice.md"));
        let mut document = Dict::new();
        document.insert(Value::Str("prompts".to_string()), Value::Dict(prompts));
        let document = Value::Dict(document);

        let before = document_content_digest(&doc_path, &document, &dir).unwrap();
        fs::write(dir.join("voice.md"), "be mean").unwrap();
        let after = document_content_digest(&doc_path, &document, &dir).unwrap();

        assert_ne!(before, after);
    }

    #[test]
    fn digest_is_independent_of_where_the_project_sits_on_disk() {
        let dir_a = temp_dir("relocate-a");
        let dir_b = temp_dir("relocate-b");
        for dir in [&dir_a, &dir_b] {
            fs::write(dir.join("doc.yml"), "prompts:\n  voice: {file: voice.md}\n").unwrap();
            fs::write(dir.join("voice.md"), "be nice").unwrap();
        }

        let mut prompts = Dict::new();
        prompts.insert(Value::Str("voice".to_string()), file_value_dict("voice.md"));
        let mut document = Dict::new();
        document.insert(Value::Str("prompts".to_string()), Value::Dict(prompts));
        let document = Value::Dict(document);

        let digest_a = document_content_digest(&dir_a.join("doc.yml"), &document, &dir_a).unwrap();
        let digest_b = document_content_digest(&dir_b.join("doc.yml"), &document, &dir_b).unwrap();
        assert_eq!(digest_a, digest_b);
    }

    #[test]
    fn digest_includes_a_prompt_file_outside_the_documents_own_directory() {
        let project = temp_dir("dotdot-project");
        fs::create_dir(project.join("docs")).unwrap();
        let doc_path = project.join("docs/doc.yml");
        fs::write(&doc_path, "prompts:\n  voice: {file: ../shared/voice.md}\n").unwrap();
        fs::create_dir(project.join("shared")).unwrap();
        fs::write(project.join("shared/voice.md"), "shared voice").unwrap();

        let mut prompts = Dict::new();
        prompts.insert(
            Value::Str("voice".to_string()),
            file_value_dict("../shared/voice.md"),
        );
        let mut document = Dict::new();
        document.insert(Value::Str("prompts".to_string()), Value::Dict(prompts));
        let document = Value::Dict(document);

        let with_file = document_content_digest(&doc_path, &document, &project).unwrap();
        let without_file =
            document_content_digest(&doc_path, &Value::Dict(Dict::new()), &project).unwrap();
        assert_ne!(with_file, without_file);
    }

    #[test]
    fn unreadable_document_is_an_error() {
        let dir = temp_dir("unreadable-doc");
        let doc_path = dir.join("missing.yml");
        let document = Value::Dict(Dict::new());
        assert!(document_content_digest(&doc_path, &document, &dir).is_err());
    }

    #[test]
    fn relative_label_handles_a_parent_directory_reference() {
        let document_dir = Path::new("/a/b/docs");
        let prompt_file = Path::new("/a/b/shared/voice.md");
        assert_eq!(
            relative_label(document_dir, prompt_file),
            "../shared/voice.md"
        );
    }

    #[test]
    fn relative_label_handles_a_sibling_file() {
        let document_dir = Path::new("/a/b");
        let prompt_file = Path::new("/a/b/voice.md");
        assert_eq!(relative_label(document_dir, prompt_file), "voice.md");
    }

    /// Cross-checked by hand against `core.prompt_compose.
    /// document_content_digest` on the same tree (a document under
    /// `docs/`, a `{file: ../shared/voice.md}` declared prompt): both
    /// produced `59877614ff1e02817ecb5507898af22dbaca7f5ab5ceb5f1f3658f824adc01d5`.
    /// `tests/golden_compose.rs`'s own `every_case_digest_matches_
    /// circuitry` test now covers this same shape (and every other
    /// corpus case) directly against this crate's public
    /// [`document_content_digest`], independent of whether
    /// `compile_document` itself can reach it yet; this test keeps the
    /// exact bytes pinned at the unit level too.
    #[test]
    fn matches_circuitrys_own_digest_for_a_parent_directory_prompt_file() {
        let dir = temp_dir("matches-circuitry");
        fs::create_dir(dir.join("docs")).unwrap();
        fs::create_dir(dir.join("shared")).unwrap();
        let doc_path = dir.join("docs/doc.yml");
        fs::write(&doc_path, "prompts:\n  voice: {file: ../shared/voice.md}\n").unwrap();
        fs::write(dir.join("shared/voice.md"), "shared voice").unwrap();

        let mut prompts = Dict::new();
        prompts.insert(
            Value::Str("voice".to_string()),
            file_value_dict("../shared/voice.md"),
        );
        let mut document = Dict::new();
        document.insert(Value::Str("prompts".to_string()), Value::Dict(prompts));
        let document = Value::Dict(document);

        let digest = document_content_digest(&doc_path, &document, &dir).unwrap();
        assert_eq!(
            digest,
            "59877614ff1e02817ecb5507898af22dbaca7f5ab5ceb5f1f3658f824adc01d5"
        );
    }
}
