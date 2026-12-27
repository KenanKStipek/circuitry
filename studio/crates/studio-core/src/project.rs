//! The open folder: which files of it belong to Circuitry, and what changed on the disk. Opening one
//! only reads.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use electricity_value::Value;
use electricity_yaml::{Node, compose_json_with_positions, compose_with_positions};
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::examples;
use crate::files::{self, FileText, Version, Written};

/// A folder with more in it (a home folder, say) is shown as far as that.
const MOST_LOOKED_AT: usize = 20_000;
const MOST_SHOWN: usize = 3_000;
/// A longer YAML or JSON file is data.
const MOST_DOCUMENT_BYTES: u64 = 1_000_000;

const PROMPT_SUFFIXES: [&str; 8] = [
    "md", "markdown", "txt", "prompt", "mustache", "tmpl", "j2", "jinja",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct Folder {
    /// The last part of its path.
    pub name: String,
    /// The branch, when it is in a Git repository.
    pub branch: Option<String>,
    /// By path, as they are listed: the files of a folder before the folders in it.
    pub files: Vec<ProjectFile>,
    /// There is more in the folder than is looked at.
    pub cut: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct ProjectFile {
    /// Its path in the folder, with `/` on every system: what the page calls it by.
    pub path: String,
    pub kind: FileKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    /// It has `effects`.
    Document,
    /// Text that a document names with `file:`, or that is in a folder `prompts`.
    Prompt,
    /// Any other YAML or JSON in a folder `tests`.
    Test,
}

/// A file that is open in the page, as it was read or written last.
#[derive(Debug, Clone, Deserialize, Type)]
pub struct OpenFile {
    pub path: String,
    pub version: Version,
}

/// What is different from what the page knows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct Look {
    /// The folder, if what is shown of it changed.
    pub folder: Option<Folder>,
    /// Whether what is in one of the folder's files changed, open or not: a document may use it.
    pub contents_changed: bool,
    pub changed: Vec<ChangedFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct ChangedFile {
    pub path: String,
    /// What is in it now. Nothing if it is gone, or isn't text any more.
    pub now: Option<FileText>,
}

pub struct Project {
    root: PathBuf,
    folder: Folder,
    /// What was found in each YAML and JSON file, so that only a changed one is read again.
    known: HashMap<String, Known>,
    /// Of the files that are shown.
    stamps: Vec<Option<Stamp>>,
}

/// When a file was written last, and how long it is: with another one it is read again.
type Stamp = (Option<SystemTime>, u64);

fn stamp(path: &Path) -> Option<Stamp> {
    let about = std::fs::metadata(path).ok()?;
    Some((about.modified().ok(), about.len()))
}

fn stamps(root: &Path, folder: &Folder) -> Vec<Option<Stamp>> {
    let files = folder.files.iter();
    files.map(|file| stamp(&root.join(&file.path))).collect()
}

#[derive(Clone)]
struct Known {
    stamp: Stamp,
    is_document: bool,
    /// The files that it names with `file:`, by their path in the folder.
    prompts: BTreeSet<String>,
}

impl Project {
    pub fn open(root: &Path) -> Result<Project, String> {
        std::fs::read_dir(root)
            .map_err(|error| format!("Can’t open the folder {}: {error}", root.display()))?;
        let mut known = HashMap::new();
        let folder = list(root, &mut known);
        Ok(Project {
            stamps: stamps(root, &folder),
            folder,
            root: root.to_path_buf(),
            known,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn folder(&self) -> &Folder {
        &self.folder
    }

    /// Looks at the disk again. The page asks once a second while its window has the focus.
    pub fn look(&mut self, open: &[OpenFile]) -> Look {
        let folder = list(&self.root, &mut self.known);
        let stamps = stamps(&self.root, &folder);
        let is_new = folder != self.folder;
        let contents_changed = stamps != self.stamps;
        self.folder = folder;
        self.stamps = stamps;
        let changed = open.iter().filter_map(|file| {
            let now = files::read(&self.root, &file.path).ok().flatten();
            let same = now.as_ref().is_some_and(|now| now.version == file.version);
            (!same).then(|| ChangedFile {
                path: file.path.clone(),
                now,
            })
        });
        Look {
            changed: changed.collect(),
            contents_changed,
            folder: is_new.then(|| self.folder.clone()),
        }
    }

    /// One of the files that are shown.
    pub fn read(&self, name: &str) -> Result<FileText, String> {
        if !self.shows(name) {
            return Err(format!("{name} isn’t in the list of files"));
        }
        files::read(&self.root, name)?.ok_or_else(|| format!("{name} is gone"))
    }

    /// Only over what was read before, or where there was nothing: see [`files::write`].
    pub fn write(&self, name: &str, text: &str, seen: Option<&Version>) -> Result<Written, String> {
        if !self.shows(name) && !is_ours(name) {
            return Err(format!("{name} isn’t a document or a prompt"));
        }
        files::write(&self.root, name, text, seen)
    }

    /// Makes a new document, empty or from one of the library's examples, and answers with its path.
    pub fn create(&self, name: &str, example: Option<&str>) -> Result<String, String> {
        let text = match example {
            Some(example) => {
                examples::text(example).ok_or_else(|| format!("There is no example “{example}”"))?
            }
            None => examples::EMPTY,
        };
        let name = match suffix(name).as_deref() {
            Some("yml" | "yaml") => name.to_string(),
            _ => format!("{name}.yml"),
        };
        match files::write(&self.root, &name, text, None)? {
            Written::Saved { .. } => Ok(name),
            Written::Changed { .. } => Err(format!("There is a file {name} already")),
        }
    }

    fn shows(&self, name: &str) -> bool {
        self.folder.files.iter().any(|file| file.path == name)
    }
}

fn suffix(name: &str) -> Option<String> {
    Some(Path::new(name).extension()?.to_str()?.to_lowercase())
}

fn is_yaml_or_json(name: &str) -> bool {
    matches!(suffix(name).as_deref(), Some("yml" | "yaml" | "json"))
}

fn is_prompt_text(name: &str) -> bool {
    suffix(name).is_some_and(|suffix| PROMPT_SUFFIXES.contains(&suffix.as_str()))
}

/// Whether a file with this name can be one that the Studio writes.
fn is_ours(name: &str) -> bool {
    is_yaml_or_json(name) || is_prompt_text(name)
}

fn is_in_folder(name: &str, folder: &str) -> bool {
    let (folders, _) = name.rsplit_once('/').unwrap_or_default();
    folders.split('/').any(|part| part == folder)
}

fn list(root: &Path, known: &mut HashMap<String, Known>) -> Folder {
    let mut looked_at = 0;
    let mut cut = false;
    let mut names = Vec::new();
    // What is near the top is found first, should there be too much.
    let mut folders = VecDeque::from([String::new()]);
    'all: while let Some(folder) = folders.pop_front() {
        // A folder that can't be read has nothing to show.
        let Ok(entries) = std::fs::read_dir(root.join(&folder)) else {
            continue;
        };
        for entry in entries.flatten() {
            looked_at += 1;
            if looked_at > MOST_LOOKED_AT {
                cut = true;
                break 'all;
            }
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let path = match folder.as_str() {
                "" => name.clone(),
                folder => format!("{folder}/{name}"),
            };
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if files::is_left_out(&name) {
                continue;
            }
            // Links to folders aren't followed: they can go round in circles.
            if kind.is_dir() {
                folders.push_back(path);
            } else if is_ours(&path) && (kind.is_file() || root.join(&path).is_file()) {
                names.push(path);
            }
        }
    }

    let found: HashMap<String, Known> = names
        .iter()
        .filter(|name| is_yaml_or_json(name))
        .filter_map(|name| Some((name.clone(), examined(root, name, known.get(name))?)))
        .collect();
    let named: BTreeSet<&str> = found
        .values()
        .flat_map(|file| file.prompts.iter().map(String::as_str))
        .collect();
    let kind_of = |name: &str| {
        let is_document = found.get(name).is_some_and(|file| file.is_document);
        if is_document {
            Some(FileKind::Document)
        } else if is_prompt_text(name) && (named.contains(name) || is_in_folder(name, "prompts")) {
            Some(FileKind::Prompt)
        } else if is_yaml_or_json(name) && is_in_folder(name, "tests") {
            Some(FileKind::Test)
        } else {
            None
        }
    };
    let mut shown: BTreeMap<_, _> = names
        .iter()
        .filter_map(|name| Some((order(name), (name.clone(), kind_of(name)?))))
        .collect();
    while shown.len() > MOST_SHOWN {
        cut = true;
        shown.pop_last();
    }
    let files = shown
        .into_values()
        .map(|(path, kind)| ProjectFile { path, kind });
    *known = found.clone();
    Folder {
        name: root.file_name().map_or_else(
            || root.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        ),
        branch: branch(root),
        files: files.collect(),
        cut,
    }
}

/// Folder by folder, a folder's own files before the folders in it, without regard to case.
fn order(name: &str) -> (Vec<(bool, String)>, String) {
    let last = name.split('/').count() - 1;
    let parts = name.split('/').enumerate();
    let parts = parts.map(|(at, part)| (at < last, part.to_lowercase()));
    (parts.collect(), name.to_string())
}

/// What is in a YAML or JSON file, read again only if it changed.
fn examined(root: &Path, name: &str, before: Option<&Known>) -> Option<Known> {
    let path = root.join(name);
    let stamp = stamp(&path)?;
    if let Some(before) = before.filter(|before| before.stamp == stamp) {
        return Some(before.clone());
    }
    let mut file = Known {
        stamp,
        is_document: false,
        prompts: BTreeSet::new(),
    };
    if stamp.1 > MOST_DOCUMENT_BYTES {
        return Some(file);
    }
    // A link out of the folder isn't read.
    let text = files::read(root, name)
        .ok()
        .flatten()
        .map(|file| file.text)
        .filter(|text| text.contains("effects"));
    let Some(text) = text else {
        return Some(file);
    };
    let document = match suffix(name).as_deref() {
        Some("json") => compose_json_with_positions(&text),
        _ => compose_with_positions(&text),
    };
    let Some(top) = document.root.as_deref() else {
        return Some(file);
    };
    // Of a text with a mistake there is as much as could be read, and `effects` may come after it.
    let has_effects = top
        .pairs()
        .iter()
        .any(|(key, _)| key.text() == Some("effects"));
    let begins = || text.lines().any(|line| line.starts_with("effects:"));
    file.is_document = has_effects || (document.error.is_some() && begins());
    if file.is_document {
        let (folder, _) = name.rsplit_once('/').unwrap_or_default();
        file.prompts = files_named_in(top)
            .iter()
            .filter_map(|named| path_in_folder(folder, named))
            .collect();
    }
    Some(file)
}

/// Every text that is written after a key `file`. What an alias stands for is found where it is.
fn files_named_in(top: &Node) -> Vec<&str> {
    let mut found = Vec::new();
    let mut nodes = vec![top];
    while let Some(node) = nodes.pop() {
        if node.is_alias() {
            continue;
        }
        for (key, value) in node.pairs() {
            if key.text() == Some("file") {
                found.extend(value.text());
            }
            nodes.push(value);
        }
        nodes.extend(node.items().iter().map(|item| &**item));
    }
    found
}

/// `../shared/a.md` named in a document in `flows` is `shared/a.md`. Nothing for a path that leads
/// out of the open folder.
pub(crate) fn path_in_folder(folder: &str, named: &str) -> Option<String> {
    let mut parts: Vec<&str> = folder.split('/').filter(|part| !part.is_empty()).collect();
    for part in Path::new(named).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::Normal(part) => parts.push(part.to_str()?),
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

/// The branch that the folder's repository is on. Nothing between branches.
fn branch(root: &Path) -> Option<String> {
    let git = root
        .ancestors()
        .map(|folder| folder.join(".git"))
        .find(|git| git.exists())?;
    // In another worktree, and in a submodule, `.git` is a file that says where it is.
    let git = match std::fs::read_to_string(&git) {
        Ok(text) => git
            .parent()?
            .join(text.strip_prefix("gitdir:")?.trim_ascii()),
        Err(_) => git,
    };
    let head = std::fs::read_to_string(git.join("HEAD")).ok()?;
    Some(head.trim().strip_prefix("ref: refs/heads/")?.to_string())
}

/// The `runtime:` of a config.
pub type Runtime = Value;

/// The `runtime:` of the config that a run of the folder's documents would have. A config file that
/// can't be read is told about when a document runs; here it is as if it weren't there.
pub fn config_runtime(root: &Path, home: &Path) -> Option<Runtime> {
    let environment = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    electricity_config::resolve_config_for_run(None, root, Some(home), &environment)
        .ok()?
        .config
        .runtime
}

#[cfg(test)]
mod tests {
    use super::*;
    use FileKind::{Document, Prompt, Test};

    const DOCUMENT: &str = "effects:\n- {type: yield, name: a, value: 1}\n";

    fn folder(files: &[(&str, &str)]) -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let path = folder.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        folder
    }

    fn shown(folder: &Folder) -> Vec<(&str, FileKind)> {
        let files = folder.files.iter();
        files.map(|file| (file.path.as_str(), file.kind)).collect()
    }

    #[test]
    fn a_folder_has_its_documents_prompts_and_tests() {
        let with_prompts = "effects:\n\
             - {type: prompt, name: a, template: {file: ../texts/tone.md}}\n\
             - {type: prompt, name: b, template: {file: '../../out.md'}}\n";
        let folder = folder(&[
            ("triage.yml", DOCUMENT),
            ("Issue.yaml", DOCUMENT),
            ("as-json.json", r#"{"effects": []}"#),
            ("broken.yml", "name: \"x\neffects:\n- type: prompt\n"),
            ("flows/deep.yml", with_prompts),
            ("texts/tone.md", ""),
            ("texts/other.md", ""),
            ("prompts/a.txt", ""),
            ("prompts/picture.png", ""),
            ("tests/answers.json", "{}"),
            ("README.md", ""),
            ("package.json", r#"{"side-effects": []}"#),
            (".github/workflows/ci.yml", DOCUMENT),
            ("node_modules/x/a.yml", DOCUMENT),
            (".venv/a.yml", DOCUMENT),
            ("target/a.yml", DOCUMENT),
            (".git/HEAD", "ref: refs/heads/fix/one\n"),
        ]);
        let project = Project::open(folder.path()).unwrap();
        let expected = [
            ("as-json.json", Document),
            ("broken.yml", Document),
            ("Issue.yaml", Document),
            ("triage.yml", Document),
            ("flows/deep.yml", Document),
            ("prompts/a.txt", Prompt),
            ("tests/answers.json", Test),
            ("texts/tone.md", Prompt),
        ];
        assert_eq!(shown(project.folder()), expected);
        assert_eq!(project.folder().branch.as_deref(), Some("fix/one"));
        assert!(!project.folder().cut);
    }

    #[test]
    fn a_change_on_the_disk_shows_up_once() {
        let folder = folder(&[("a.yml", DOCUMENT), ("b.yml", "just: data\n")]);
        let mut project = Project::open(folder.path()).unwrap();
        let read = project.read("a.yml").unwrap();
        let open = |version: &Version| {
            [OpenFile {
                path: "a.yml".into(),
                version: version.clone(),
            }]
        };
        let nothing = Look {
            folder: None,
            contents_changed: false,
            changed: vec![],
        };
        assert_eq!(project.look(&open(&read.version)), nothing);

        std::fs::write(folder.path().join("a.yml"), format!("{DOCUMENT}# more\n")).unwrap();
        std::fs::write(
            folder.path().join("b.yml"),
            format!("just: data\n{DOCUMENT}"),
        )
        .unwrap();
        let look = project.look(&open(&read.version));
        assert_eq!(
            shown(&look.folder.unwrap()),
            [("a.yml", Document), ("b.yml", Document)]
        );
        let now = look.changed[0].now.clone().unwrap();
        assert!(now.text.ends_with("# more\n"));
        assert_eq!(project.look(&open(&now.version)), nothing);

        std::fs::remove_file(folder.path().join("a.yml")).unwrap();
        let look = project.look(&open(&now.version));
        assert_eq!(look.changed[0].now, None);
        assert_eq!(shown(&look.folder.unwrap()), [("b.yml", Document)]);
    }

    /// A document that uses it is then checked again.
    #[test]
    fn a_change_in_a_file_that_is_not_open_is_told_once() {
        let folder = folder(&[("a.yml", DOCUMENT), ("prompts/a.md", "Hello")]);
        let mut project = Project::open(folder.path()).unwrap();
        for (name, text) in [
            ("a.yml", format!("{DOCUMENT}# more\n")),
            ("prompts/a.md", "Hello there".to_string()),
        ] {
            std::fs::write(folder.path().join(name), text).unwrap();
            let look = project.look(&[]);
            assert_eq!((look.folder, look.changed.len()), (None, 0));
            assert!(look.contents_changed, "{name}");
            assert!(!project.look(&[]).contents_changed, "{name}");
        }
    }

    #[test]
    fn only_what_is_shown_can_be_read_and_only_our_files_written() {
        let folder = folder(&[("a.yml", DOCUMENT), ("notes.md", ""), ("run.sh", "")]);
        let project = Project::open(folder.path()).unwrap();
        assert!(project.read("notes.md").is_err());
        assert!(project.write("run.sh", "", None).is_err());
        assert!(project.write("tool.py", "", None).is_err());
        assert!(project.write("prompts/new.md", "", None).is_ok());
    }

    #[test]
    fn a_new_document_is_right_and_takes_nobodys_place() {
        let folder = folder(&[]);
        let mut project = Project::open(folder.path()).unwrap();
        assert_eq!(project.create("first", None).unwrap(), "first.yml");
        assert_eq!(
            project
                .create("flows/loop.yaml", Some("learn/loop"))
                .unwrap(),
            "flows/loop.yaml"
        );
        assert_eq!(
            project.create("first.yml", None).unwrap_err(),
            "There is a file first.yml already"
        );
        assert!(project.create("x", Some("learn/none")).is_err());
        assert!(project.create("../x", None).is_err());
        let look = project.look(&[]);
        assert_eq!(
            shown(&look.folder.unwrap()),
            [("first.yml", Document), ("flows/loop.yaml", Document)]
        );
        assert_eq!(project.read("first.yml").unwrap().text, examples::EMPTY);
    }

    #[test]
    fn a_folder_with_too_much_in_it_is_shown_as_far_as_that() {
        let folder = folder(&[]);
        for index in 0..=MOST_SHOWN {
            std::fs::write(folder.path().join(format!("{index}.yml")), "effects: []").unwrap();
        }
        let project = Project::open(folder.path()).unwrap();
        assert!(project.folder().cut);
        assert_eq!(project.folder().files.len(), MOST_SHOWN);
    }

    #[test]
    fn a_folder_that_is_gone_can_not_be_opened() {
        let folder = folder(&[]);
        assert!(Project::open(&folder.path().join("gone")).is_err());
    }

    /// `file:` in what billions of aliases stand for.
    #[test]
    fn a_document_that_grows_without_end_is_listed() {
        let mut text = String::from("a0: &a0 {file: prompts/a.md}\n");
        for level in 1..40 {
            let ten = format!("*a{}, ", level - 1).repeat(10);
            text += &format!("a{level}: &a{level} [{ten}]\n");
        }
        text += "effects: [*a39]\n";
        let folder = folder(&[("a.yml", &text)]);
        let project = Project::open(folder.path()).unwrap();
        assert_eq!(shown(project.folder()), [("a.yml", Document)]);
    }

    #[test]
    fn the_config_of_the_folder_and_of_the_person_count() {
        let home = folder(&[(
            ".config/circuitry/config.json",
            r#"{"runtime": {"concurrency_groups": {"gpu": 1}}}"#,
        )]);
        let folder = folder(&[]);
        let runtime = config_runtime(folder.path(), home.path()).unwrap();
        assert!(format!("{runtime:?}").contains("gpu"));
    }
}
