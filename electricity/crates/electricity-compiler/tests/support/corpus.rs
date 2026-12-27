//! Rebuilds one golden case's `files` map (`reference::Case`) into a
//! fresh temporary directory -- the Rust-side counterpart of
//! `_compiler_corpus.py`'s `_materialize`, so a golden test runs
//! against the exact same tree the Python side ran `validate`/`run`
//! against.

use super::reference::FileContent;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// A temporary directory holding one case's materialized files, removed
/// when dropped.
pub struct TempCase {
    pub root: PathBuf,
}

impl TempCase {
    pub fn entry_path(&self, entry: &str) -> PathBuf {
        self.root.join(entry)
    }
}

impl Drop for TempCase {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Materializes *files* into a fresh temporary directory unique to this
/// process and *tag* (so two tests running concurrently never collide).
///
/// The returned root is canonicalized (resolving
/// any symlink in the temp directory's own path, e.g. macOS's `/tmp` ->
/// `/private/tmp`) -- the same resolved form `_compiler_corpus.py`
/// records (`Path(tmp).resolve()`), so [`super::reference::normalize`]
/// strips the same string on both sides.
pub fn materialize(tag: &str, files: &BTreeMap<String, FileContent>) -> TempCase {
    let root = std::env::temp_dir().join(format!(
        "electricity-compiler-golden-{tag}-{}-{}",
        std::process::id(),
        unique_suffix()
    ));
    fs::create_dir_all(&root).expect("create temp case root");
    let root = electricity_platform::paths::canonical(&root).expect("canonicalize temp case root");

    // Symlinks after every plain/binary file, same ordering rule as the
    // Python side: a symlink's target may be a file this same case
    // writes.
    let mut symlinks: Vec<(PathBuf, String)> = Vec::new();
    for (relpath, content) in files {
        let dest = root.join(relpath);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).expect("create parent dir");
        }
        match content {
            FileContent::Text(text) => {
                fs::write(&dest, text).expect("write text file");
            }
            FileContent::BytesHex { bytes_hex, mode } => {
                let bytes = decode_hex(bytes_hex);
                fs::write(&dest, bytes).expect("write binary file");
                if let Some(mode) = mode {
                    apply_mode(&dest, mode);
                }
            }
            FileContent::Repeat { repeat, count } => {
                fs::write(&dest, repeat.repeat(*count)).expect("write repeated-content file");
            }
            FileContent::Symlink { symlink } => {
                symlinks.push((dest, symlink.clone()));
            }
        }
    }
    for (dest, target) in symlinks {
        make_symlink(&target, &dest);
    }

    TempCase { root }
}

fn make_symlink(target: &str, dest: &Path) {
    electricity_platform::test_support::symlink(Path::new(target), dest);
}

/// *mode* (an octal permission string, e.g. `"000"`) applied to *dest*
/// -- the Rust-side counterpart of `_compiler_corpus.py::_materialize`'s
/// own `dest.chmod(int(content["mode"], 8))`. Unix-only, same as
/// [`make_symlink`]'s own permission-bit dependence; a case carrying a
/// `mode` is skipped on Windows by the test itself, not here.
#[cfg(unix)]
fn apply_mode(dest: &Path, mode: &str) {
    use std::os::unix::fs::PermissionsExt;
    let bits = u32::from_str_radix(mode, 8).expect("valid octal mode string");
    fs::set_permissions(dest, fs::Permissions::from_mode(bits)).expect("chmod temp file");
}

#[cfg(windows)]
fn apply_mode(_dest: &Path, _mode: &str) {}

/// Whether a file of the case has a `within: /srv/...`, which is no whole path
/// on Windows.
#[allow(dead_code)] // Not every test file asks.
pub fn has_a_unix_path(files: &BTreeMap<String, FileContent>) -> bool {
    files
        .values()
        .any(|content| matches!(content, FileContent::Text(text) if text.contains("within: /srv")))
}

fn decode_hex(hex: &str) -> Vec<u8> {
    assert!(hex.len() % 2 == 0, "odd-length hex string: {hex:?}");
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("valid hex byte"))
        .collect()
}

fn unique_suffix() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    COUNTER.fetch_add(1, Ordering::Relaxed)
}
