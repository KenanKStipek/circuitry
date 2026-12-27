//! Where a `use: {ref: ...}` is looked up -- `cli/library_sources.py`,
//! `cli/github_source.py` and `core/library_ref.py`, for what is on this
//! computer: Circuitry's own library ([`bundled`]), folders of the user's, and
//! what `cof library refresh` has fetched of a repository. electricity fetches
//! nothing itself.

use crate::CompileError;
use crate::bundled;
use crate::finding::Code;
use crate::library;
use crate::prompt_files::{document_path, in_its_folder, leads_into, path_is_inside, real_path_in};
use electricity_config::FetchedTree;
use electricity_config::config_trust::shell_quote;
use electricity_platform::run_place;
use electricity_value::pycompat::{is_py_printable, py_strip};
use electricity_value::{Dict, Value};
use std::cell::OnceCell;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

/// What a source is called when its configuration doesn't say.
const BUNDLED_NAME: &str = "curation";
const FOLDER_NAME: &str = "folder";
const DEFAULT_BRANCH: &str = "main";

/// One of a config's `library.sources`.
#[derive(Debug)]
enum Kind {
    /// The library that comes with Circuitry.
    Bundled,
    Folder(Folder),
    Github {
        repo: String,
        branch: String,
        /// What `cof library refresh` left in the cache, with what is in it.
        fetched: Option<(FetchedTree, Folder)>,
    },
}

#[derive(Debug)]
struct Source {
    name: String,
    kind: Kind,
}

/// `cli/library_sources.py::FolderSource`: every `.yml` and `.yaml` file in a
/// folder, those in its folders too.
#[derive(Debug)]
struct Folder {
    path: PathBuf,
    /// Name and place of each, once somebody asks. One can be a link that leads
    /// nowhere, or a folder.
    entries: OnceCell<Vec<(String, PathBuf)>>,
}

impl Folder {
    fn new(path: PathBuf) -> Self {
        Folder {
            path,
            entries: OnceCell::new(),
        }
    }

    fn manifest(&self) -> PathBuf {
        self.path.join("manifest.json")
    }

    /// The place for *name*: the first in the order of their paths that
    /// *is_there*. *hides*: which files aren't there for whoever asks, the
    /// manifest too.
    fn resolve(
        &self,
        name: &str,
        is_there: impl Fn(&Path) -> bool,
        hides: impl Fn(&Path) -> bool,
    ) -> Option<PathBuf> {
        let entries = self.entries.get_or_init(|| self.scan(&hides));
        let is_it = |(entry, file): &&(String, PathBuf)| {
            let stem = bundled::python_stem(file);
            bundled::name_matches(name, entry, &stem) && is_there(file) && !hides(file)
        };
        entries.iter().find(is_it).map(|(_, file)| file.clone())
    }

    fn scan(&self, hides: impl Fn(&Path) -> bool) -> Vec<(String, PathBuf)> {
        let mut files = Vec::new();
        files_in(&self.path, "", &mut files);
        files.sort();
        let names = match hides(&self.manifest()) {
            true => HashMap::new(),
            false => names_in(&self.manifest()),
        };
        let entry = |file: String| {
            let name = file
                .rsplit_once('.')
                .map_or(file.as_str(), |(name, _)| name);
            let given = names.get(&file).or_else(|| names.get(name)).cloned();
            let stem = || bundled::python_stem(Path::new(&file));
            let name = match given.flatten() {
                Some(given) => given,
                None if name.is_empty() => stem(),
                None => name.to_string(),
            };
            (
                name,
                self.path.join(crate::use_children::python_path(&file)),
            )
        };
        files.into_iter().map(entry).collect()
    }
}

/// Whether a file of that *name* is an orchestration. As for `Path.rglob`, the
/// letter case of its suffix is all the same on Windows.
fn is_orchestration(name: &str) -> bool {
    let suffix = name.rfind('.').map_or("", |dot| &name[dot..]);
    [".yml", ".yaml"].iter().any(|wanted| match cfg!(windows) {
        true => suffix.eq_ignore_ascii_case(wanted),
        false => suffix == *wanted,
    })
}

/// Every name of an orchestration in *folder*, by its path from there (*so_far*
/// is that of *folder* itself). A link to a folder, a junction too, isn't
/// followed. Any link of such a name is one of them, wherever it leads.
fn files_in(folder: &Path, so_far: &str, found: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        // (A name that is no text can't be asked for.)
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let path = format!("{so_far}{name}");
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            files_in(&entry.path(), &format!("{path}/"), found);
        } else if is_orchestration(&name) {
            found.push(path);
        }
    }
}

/// `FolderSource._load_manifest`: what the *manifest* of a folder calls its
/// files, by file and by name; `None` for one that it has no name for.
fn names_in(manifest: &Path) -> HashMap<String, Option<String>> {
    let read = || {
        if !manifest.is_file() {
            return None; // Reading a pipe would wait for ever.
        }
        let text = std::fs::read_to_string(manifest).ok()?;
        let manifest = electricity_json::loads(&text).ok()?;
        let manifest = manifest.as_dict()?;
        let list = given(manifest, "entries").or_else(|| given(manifest, "orchestrations"));
        Some(list?.as_list()?.to_vec())
    };
    let entries: Vec<Value> = read().unwrap_or_default();
    let mut names = HashMap::new();
    for entry in entries.iter().filter_map(Value::as_dict) {
        let text = |key| given(entry, key).map(Value::py_str);
        let name = text("name").filter(|name| !name.is_empty());
        if let Some(file) = text("file") {
            names.insert(file, name.clone());
        }
        if let Some(name) = name {
            names.entry(name.clone()).or_insert(Some(name));
        }
    }
    names
}

/// `dict.get(key)`, where that is something that Python takes for a yes.
fn given<'a>(dict: &'a Dict, key: &str) -> Option<&'a Value> {
    let value = dict.get(&Value::from(key))?;
    crate::state_ns::is_truthy(value).then_some(value)
}

/// `str(spec.get(key) or "").strip()`, `None` for no text.
fn text(spec: &Dict, key: &str) -> Option<String> {
    let value = given(spec, key)?.py_str();
    Some(py_strip(&value).to_string()).filter(|text| !text.is_empty())
}

/// `Path(text).name`.
fn last_segment(path: &Path) -> Option<String> {
    let last = path.components().next_back()?;
    let is_name = matches!(last, Component::Normal(_) | Component::ParentDir);
    is_name.then(|| last.as_os_str().to_string_lossy().into_owned())
}

impl Source {
    /// `cli/library_sources.py::_build_source`.
    fn from_spec(spec: &Dict, index: usize) -> Result<Source, String> {
        let kind = text(spec, "type").unwrap_or_default().to_lowercase();
        let home = run_place::home_dir();
        let expand = |path: &str| {
            let path = crate::use_children::python_path(path);
            electricity_config::expand_user(&path.to_string_lossy(), home.as_deref())
        };
        let at = format!("runtime.library.sources[{index}]");
        match kind.as_str() {
            "" => Err(format!("{at} is missing required field 'type'.")),
            "curation" => Ok(Source {
                name: given(spec, "name").map_or(BUNDLED_NAME.to_string(), Value::py_str),
                kind: Kind::Bundled,
            }),
            "folder" => {
                let Some(path) = text(spec, "path") else {
                    return Err(format!("{at} (folder) requires a 'path'."));
                };
                let path = expand(&path);
                let name = text(spec, "name").or_else(|| last_segment(&path));
                Ok(Source {
                    name: name.unwrap_or_else(|| FOLDER_NAME.to_string()),
                    kind: Kind::Folder(Folder::new(run_place::from_working_dir(&path))),
                })
            }
            "github" => {
                let repo = text(spec, "repo").unwrap_or_default();
                let repo = repo.trim_matches('/').to_string();
                if repo.is_empty() {
                    return Err(format!("{at} (github) requires a 'repo' as 'owner/name'."));
                }
                let parts: Vec<&str> = repo.split('/').collect();
                let [owner, own_name] = parts[..] else {
                    return Err(not_a_repo(&at, &repo));
                };
                if owner.is_empty() || own_name.is_empty() {
                    return Err(not_a_repo(&at, &repo));
                }
                let name = text(spec, "name").unwrap_or_else(|| own_name.to_string());
                let cache = given(spec, "cache_dir").map(|dir| expand(&dir.py_str()));
                let cache = cache.or_else(|| {
                    electricity_config::cache_root(&run_place::variables(), home.as_deref())
                });
                let dir = cache.map(|cache| {
                    let cache = run_place::from_working_dir(&cache);
                    cache.join(electricity_config::safe_dir_name(&name))
                });
                let fetched = dir
                    .and_then(|dir| electricity_config::fetched_tree(&dir))
                    .map(|tree| (tree.clone(), Folder::new(tree.folder)));
                Ok(Source {
                    name,
                    kind: Kind::Github {
                        repo,
                        branch: text(spec, "ref").unwrap_or_else(|| DEFAULT_BRANCH.to_string()),
                        fetched,
                    },
                })
            }
            _ => Err(format!(
                "Unknown library source type: {}. Supported types: curation, folder, github.",
                Value::Str(kind).py_repr()
            )),
        }
    }

    /// `_notice`: what to tell of a source that nothing was fetched for.
    fn notice(&self) -> Option<String> {
        let Kind::Github {
            repo,
            branch,
            fetched: None,
            ..
        } = &self.kind
        else {
            return None;
        };
        Some(format!(
            "Library source {} ({repo}@{branch}) has not been fetched yet — run `{}`.",
            Value::from(self.name.as_str()).py_repr(),
            refresh_command(&self.name)
        ))
    }

    /// The folder its entries are in, for a source that isn't fetched.
    fn root(&self) -> Option<PathBuf> {
        match &self.kind {
            Kind::Bundled => Some(bundled::root()),
            Kind::Folder(folder) => Some(folder.path.clone()),
            Kind::Github { .. } => None,
        }
    }
}

fn not_a_repo(at: &str, repo: &str) -> String {
    format!(
        "{at} (github) 'repo' must be 'owner/name'; got {}.",
        Value::from(repo).py_repr()
    )
}

/// `cli/library_sources.py::LibrarySourceError`: what [`Registry::from_runtime`]
/// says is wrong, as a problem of a check.
pub(crate) fn wrong_source(message: String) -> CompileError {
    CompileError::new(Code::InvalidConfig, "", message)
}

/// `core/library_ref.py::ResolvedRef`: what a name in the library leads to,
/// and all that is needed to run the same again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The name, as the document has it.
    pub reference: String,
    pub source: String,
    /// The file, by the name that the library has for it: one that is a link
    /// isn't followed.
    pub path: PathBuf,
    /// The commit that it is from, and the folder of that, where one was
    /// fetched.
    pub fetched: Option<FetchedTree>,
    /// The other sources that have an entry of that name.
    pub also_in: Vec<String>,
    /// Whether it is a link to a file that is in no library.
    pub leads_out: bool,
}

impl Entry {
    /// `ResolvedRef.is_outside`: whether a library's document that came in the
    /// folder *came_in* gets at one of the user's files by this: a link to one
    /// that is in no library, nor in that folder. `None` for the user's own
    /// document, which may.
    pub(crate) fn is_outside(&self, came_in: Option<&Path>) -> bool {
        let is_its_own = |root| leads_into(&in_its_folder(&self.path), root);
        self.leads_out && came_in.is_some_and(|root| !is_its_own(root))
    }

    /// `ResolvedRef.as_pin`: what the state has of it. *now* is the time, as
    /// text.
    pub fn as_pin(&self, now: String) -> Value {
        let fetched = |part: fn(&FetchedTree) -> String| {
            let tree = self.fetched.as_ref();
            tree.map_or(Value::None, |tree| Value::Str(part(tree)))
        };
        let pin = [
            ("ref", Value::from(self.reference.as_str())),
            ("source", Value::from(self.source.as_str())),
            ("path", Value::Str(self.path.display().to_string())),
            ("sha", fetched(|tree| tree.commit.clone())),
            (
                "cache_path",
                fetched(|tree| tree.folder.display().to_string()),
            ),
            ("resolved_at", Value::Str(now)),
        ];
        Value::Dict(pin.map(|(key, value)| (Value::from(key), value)).into())
    }
}

/// `cli/library_sources.py::LibraryRegistry`: the user's sources, in their
/// order. The first that has a name has it.
#[derive(Debug)]
pub struct Registry<'a> {
    sources: Vec<Source>,
    /// The `runtime:` block that they are from, for where the cache is.
    runtime: Option<&'a Value>,
    /// [`Registry::without_links_out`].
    no_links_out_of: Option<PathBuf>,
}

impl<'a> Registry<'a> {
    /// The sources that a run's *runtime* names, or only Circuitry's own
    /// library. An `Err` says what is wrong with one.
    pub fn from_runtime(runtime: Option<&'a Value>) -> Result<Self, String> {
        let library = runtime
            .and_then(Value::as_dict)
            .and_then(|runtime| runtime.get(&Value::from("library"))?.as_dict());
        let specs = library
            .and_then(|library| library.get(&Value::from("sources")))
            .filter(|sources| !sources.is_none());
        let sources = match specs {
            None => vec![Source {
                name: BUNDLED_NAME.to_string(),
                kind: Kind::Bundled,
            }],
            Some(specs) => {
                let specs = specs.as_list().filter(|specs| !specs.is_empty());
                let specs = specs
                    .ok_or("runtime.library.sources must be a non-empty list of source objects.")?;
                let read = |spec: &'a Value| {
                    spec.as_dict().ok_or_else(|| {
                        format!(
                            "runtime.library.sources entries must be objects; got {}.",
                            spec.type_name()
                        )
                    })
                };
                let specs: Vec<&Dict> = specs.iter().map(read).collect::<Result<_, _>>()?;
                let build = |(index, spec): (usize, &&Dict)| Source::from_spec(spec, index);
                specs
                    .iter()
                    .enumerate()
                    .map(build)
                    .collect::<Result<_, _>>()?
            }
        };
        Ok(Registry {
            sources,
            runtime,
            no_links_out_of: None,
        })
    }

    /// `LibraryRegistry.without_links_out`: these libraries for a document
    /// that came in the folder *came_in* and may not read the user's files. A
    /// link to one of those isn't there, whether it leads anywhere or not: or
    /// the document could tell which files the user has, by the entry that it
    /// gets. Nor is a manifest that is such a link, by the names that it gives.
    pub fn without_links_out(mut self, came_in: &Path) -> Self {
        self.no_links_out_of = Some(came_in.to_path_buf());
        self
    }

    /// The names of the sources, as a sentence has them.
    pub fn source_names(&self) -> String {
        let names: Vec<&str> = self.sources.iter().map(|s| s.name.as_str()).collect();
        names.join(", ")
    }

    /// The folders that the sources on this computer are in.
    pub(crate) fn roots(&self) -> Vec<PathBuf> {
        let roots = self.sources.iter().filter_map(Source::root);
        roots.map(|root| document_path(&root)).collect()
    }

    /// `LibraryRegistry.split_ref`: the source that *reference* names, if any,
    /// and the name in it.
    fn split<'r>(&self, reference: &'r str) -> (Option<&'r str>, &'r str) {
        match reference.split_once(':') {
            Some((source, name))
                if !name.is_empty() && self.sources.iter().any(|s| s.name == source) =>
            {
                (Some(source), name)
            }
            _ => (None, reference),
        }
    }

    /// `core/library_ref.py::resolve_ref`: what *reference* leads to; `None`
    /// when no source has it. An `Err` when that is because a repository was
    /// never fetched, with the command for it.
    pub fn resolve(&self, reference: &str) -> Result<Option<Entry>, String> {
        let (only, name) = self.split(reference);
        let first = only.and_then(|only| self.sources.iter().find(|s| s.name == only));
        if let Some((source, notice)) = first.and_then(|source| Some((source, source.notice()?))) {
            return Err(refresh_message(reference, &[(&source.name, notice)]));
        }
        let asked = || {
            let sources = self.sources.iter();
            sources.filter(|source| only.is_none_or(|only| source.name == only))
        };
        let mut found = asked().filter_map(|source| Some((source, self.find(source, name)?)));
        let Some((source, path)) = found.next() else {
            let notice = |source: &'_ Source| Some((source.name.clone(), source.notice()?));
            let unfetched: Vec<(String, String)> = asked().filter_map(notice).collect();
            if unfetched.is_empty() {
                return Ok(None);
            }
            let unfetched: Vec<(&str, String)> = unfetched
                .iter()
                .map(|(name, notice)| (name.as_str(), notice.clone()))
                .collect();
            return Err(refresh_message(reference, &unfetched));
        };
        let also_in = found.map(|(source, _)| source.name.clone()).collect();
        // (By its name: the first source of that name.)
        let of_that_name = self.sources.iter().find(|other| other.name == source.name);
        let fetched = match of_that_name.map(|source| &source.kind) {
            Some(Kind::Github {
                fetched: Some((tree, _)),
                ..
            }) => Some(tree.clone()),
            _ => None,
        };
        Ok(Some(Entry {
            reference: reference.to_string(),
            source: source.name.clone(),
            leads_out: self.leads_out(&path),
            path,
            fetched,
            also_in,
        }))
    }

    fn find(&self, source: &Source, name: &str) -> Option<PathBuf> {
        match &source.kind {
            Kind::Bundled => bundled::resolve(name),
            Kind::Folder(folder) => folder.resolve(name, Path::is_file, |file| {
                let came_in = self.no_links_out_of.as_deref();
                came_in.is_some_and(|came_in| self.is_the_users(file, came_in))
            }),
            Kind::Github { fetched, .. } => {
                fetched.as_ref()?.1.resolve(name, Path::is_file, |_| false)
            }
        }
    }

    /// `LibraryRegistry._is_the_users`: whether what a source has at *path* is a
    /// link to one of the user's files, for a document that came in the folder
    /// *came_in*. It says nothing of whether there is one.
    fn is_the_users(&self, path: &Path, came_in: &Path) -> bool {
        self.leads_out(path) && !leads_into(&in_its_folder(path), came_in)
    }

    /// `LibraryRegistry.leads_to_the_users`: whether the place that *reference*
    /// has in these libraries, for a document that came in the folder *came_in*,
    /// is a link to one of the user's files, or its name can come from such a one
    /// (a folder's `manifest.json`). What is at the end of the link, if anything,
    /// makes no difference.
    pub(crate) fn leads_to_the_users(&self, reference: &str, came_in: &Path) -> bool {
        let (only, name) = self.split(reference);
        let is_the_users = |path: &Path| self.is_the_users(path, came_in);
        for source in &self.sources {
            if only.is_some_and(|only| source.name != only) {
                continue;
            }
            let Kind::Folder(folder) = &source.kind else {
                match self.find(source, name) {
                    Some(_) => return false,
                    None => continue,
                }
            };
            if is_the_users(&folder.manifest()) {
                return true;
            }
            let is_there = |place: &Path| place.is_file() || is_the_users(place);
            if let Some(place) = folder.resolve(name, is_there, |_| false) {
                return is_the_users(&place);
            }
        }
        false
    }

    /// `LibraryRegistry.leads_out`: whether what a source has at *path* is a
    /// link to a file that is in none of the libraries. (What was fetched has
    /// no links.)
    fn leads_out(&self, path: &Path) -> bool {
        let roots = self.roots();
        let only_in: Vec<&Path> = roots.iter().map(PathBuf::as_path).collect();
        let Ok(file) = real_path_in(&in_its_folder(path), &only_in) else {
            return true;
        };
        let is_in_one = roots.iter().any(|root| path_is_inside(&file, root))
            || bundled::is_bundled(&file)
            || library::is_cached(&file, self.runtime);
        !is_in_one
    }
}

/// `cli/library_sources.py::refresh_command`: the command that fetches source
/// *name*, to copy into a shell. The name can be anybody's text: a document
/// brings sources of its own. One with a character that would not show as
/// itself (a line break, a terminal's escape sequence) is written in `$'...'`,
/// on one line.
fn refresh_command(name: &str) -> String {
    if name.chars().all(is_py_printable) {
        return format!("cof library refresh {}", shell_quote(name));
    }
    let mut quoted = String::new();
    for c in name.chars() {
        match c {
            '\\' | '\'' => quoted.extend(['\\', c]),
            c if is_py_printable(c) => quoted.push(c),
            c => {
                let bytes = c.to_string().into_bytes();
                quoted.extend(bytes.iter().map(|byte| format!("\\{byte:03o}")));
            }
        }
    }
    format!("cof library refresh $'{quoted}'")
}

/// `core/library_ref.py::_refresh_message`.
fn refresh_message(reference: &str, unfetched: &[(&str, String)]) -> String {
    let commands = unfetched
        .iter()
        .map(|(name, _)| format!("`{}`", refresh_command(name)));
    let notices = unfetched.iter().map(|(_, notice)| notice.as_str());
    format!(
        "use ref {} cannot be resolved: {} Run {} before this orchestration runs.",
        Value::from(reference).py_repr(),
        notices.collect::<Vec<_>>().join(" "),
        commands.collect::<Vec<_>>().join(" "),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use electricity_platform::test_support::{symlink, with_slashes};

    /// A folder with *files*, gone at the end.
    struct Folders(PathBuf);

    impl Folders {
        fn with(test: &str, files: &[(&str, &str)]) -> Self {
            let name = format!("electricity-library-sources-{test}-{}", std::process::id());
            let root = document_path(&std::env::temp_dir()).join(name);
            let _ = std::fs::remove_dir_all(&root);
            for (file, text) in files {
                let file = root.join(file);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, text).unwrap();
            }
            Folders(root)
        }

        /// The `runtime:` block whose sources are *specs*, with `ROOT` for this
        /// folder.
        fn runtime(&self, specs: &str) -> Value {
            let specs = specs.replace("ROOT", &self.0.display().to_string());
            electricity_yaml::load_yaml(&format!("library: {{sources: [{specs}]}}")).unwrap()
        }

        /// What *reference* leads to: its source, the file from this folder and
        /// the other sources that have one.
        fn found(&self, runtime: &Value, reference: &str) -> Option<(String, String, Vec<String>)> {
            let registry = Registry::from_runtime(Some(runtime)).unwrap();
            let entry = registry.resolve(reference).unwrap()?;
            let file = entry.path.strip_prefix(&self.0).unwrap_or(&entry.path);
            let file = with_slashes(&file.display().to_string());
            Some((entry.source, file, entry.also_in))
        }
    }

    impl Drop for Folders {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn at(source: &str, file: &str, also_in: &[&str]) -> Option<(String, String, Vec<String>)> {
        let also_in = also_in.iter().map(|name| name.to_string()).collect();
        Some((source.to_string(), file.to_string(), also_in))
    }

    #[test]
    fn the_first_source_with_a_name_has_it() {
        let folders = Folders::with(
            "order",
            &[
                ("one/both.yml", ""),
                ("two/both.yaml", ""),
                ("two/deep/my_part.yml", ""),
                ("two/critique.yml", ""),
                ("two/notes.md", ""),
            ],
        );
        let runtime = folders.runtime(
            "{type: folder, path: ROOT/one}, {type: Folder, path: ROOT/two, name: other}, \
             {type: curation}",
        );
        let found = |reference| folders.found(&runtime, reference);
        assert_eq!(found("both"), at("one", "one/both.yml", &["other"]));
        assert_eq!(found("other:both"), at("other", "two/both.yaml", &[]));
        for name in ["deep/my_part", "my_part", "my-part", "other:my-part"] {
            assert_eq!(
                found(name),
                at("other", "two/deep/my_part.yml", &[]),
                "{name}"
            );
        }
        let critique = at("other", "two/critique.yml", &["curation"]);
        assert_eq!(found("critique"), critique);
        let bundled = "/(circuitry)/curation/utilities/critique.yml";
        assert_eq!(found("curation:critique"), at("curation", bundled, &[]));
        for name in [
            "one:my_part",
            "nobody:both",
            "notes",
            "notes.md",
            "Both",
            "",
        ] {
            assert_eq!(found(name), None, "{name}");
        }
    }

    /// Nobody waits for what it says.
    #[cfg(unix)]
    #[test]
    fn a_manifest_that_is_a_pipe_gives_no_names() {
        let folders = Folders::with("pipe", &[("s/a.yml", "")]);
        let mut made = std::process::Command::new("mkfifo");
        let pipe = folders.0.join("s/manifest.json");
        assert!(made.arg(pipe).status().unwrap().success());
        let runtime = folders.runtime("{type: folder, path: ROOT/s}");
        assert_eq!(folders.found(&runtime, "a"), at("s", "s/a.yml", &[]));
    }

    #[test]
    fn a_manifest_names_its_folders_files() {
        let manifest = r#"{"entries": [
            {"file": "a.yml", "name": "fancy/name"}, {"name": "b"}, {"file": "gone.yml", "name": "gone"}
        ]}"#;
        let folders = Folders::with(
            "manifest",
            &[
                ("s/a.yml", ""),
                ("s/b.yml", ""),
                ("s/manifest.json", manifest),
            ],
        );
        let runtime = folders.runtime("{type: folder, path: ROOT/s}");
        for (name, file) in [
            ("fancy/name", "s/a.yml"),
            ("name", "s/a.yml"),
            ("a", "s/a.yml"),
        ] {
            assert_eq!(folders.found(&runtime, name), at("s", file, &[]), "{name}");
        }
        assert_eq!(folders.found(&runtime, "b"), at("s", "s/b.yml", &[]));
        assert_eq!(folders.found(&runtime, "gone"), None);
    }

    #[test]
    fn a_suffix_in_capitals_is_one_on_windows() {
        let folders = Folders::with("suffix", &[("s/a.YML", ""), ("s/b.Yaml", "")]);
        let runtime = folders.runtime("{type: folder, path: ROOT/s}");
        for (name, file) in [("a", "s/a.YML"), ("b", "s/b.Yaml")] {
            let expected = at("s", file, &[]).filter(|_| cfg!(windows));
            assert_eq!(folders.found(&runtime, name), expected, "{name}");
        }
    }

    /// (`cof` goes into it: Python takes a junction for a folder.)
    #[cfg(windows)]
    #[test]
    fn what_is_behind_a_junction_is_not_in_the_library() {
        let folders = Folders::with("junction", &[("s/a.yml", ""), ("t/b.yml", "")]);
        let link = folders.0.join("s").join("link");
        electricity_platform::test_support::junction(&folders.0.join("t"), &link);
        assert!(link.join("b.yml").is_file());
        let runtime = folders.runtime("{type: folder, path: ROOT/s}");
        assert_eq!(folders.found(&runtime, "a"), at("s", "s/a.yml", &[]));
        assert_eq!(folders.found(&runtime, "b"), None);
    }

    /// An entry says which commit it is from by the name of its source, and a
    /// name that two have means the first.
    #[test]
    fn a_repository_is_what_was_fetched_of_it() {
        let folders = Folders::with(
            "fetched",
            &[
                ("cache/hub/index.json", r#"{"sha": "abc"}"#),
                ("cache/hub/abc/part.yml", ""),
                ("cache/hub/old/before.yml", ""),
            ],
        );
        let hub = "{type: github, repo: owner/hub, cache_dir: ROOT/cache}";
        let never = "{type: github, repo: owner/never, ref: v2, cache_dir: ROOT/cache}";
        let runtime = folders.runtime(&format!("{hub}, {never}"));
        let registry = Registry::from_runtime(Some(&runtime)).unwrap();
        let entry = registry.resolve("part").unwrap().unwrap();
        assert_eq!(entry.path, folders.0.join("cache/hub/abc/part.yml"));
        assert_eq!(entry.fetched.unwrap().commit, "abc");
        let refused = "use ref 'before' cannot be resolved: Library source 'never' (owner/never@v2) \
                       has not been fetched yet — run `cof library refresh never`. Run `cof library \
                       refresh never` before this orchestration runs.";
        assert_eq!(registry.resolve("before").unwrap_err(), refused);
        assert_eq!(registry.resolve("hub:before"), Ok(None));
    }

    #[test]
    fn a_link_out_of_the_library_is_known_and_can_be_hidden() {
        let folders = Folders::with(
            "links",
            &[("mine.yml", ""), ("s/real.yml", ""), ("t/a.yml", "")],
        );
        for (link, to) in [
            ("a", "../mine.yml"),
            ("gone", "../gone.yml"),
            ("own", "real.yml"),
        ] {
            symlink(Path::new(to), &folders.0.join(format!("s/{link}.yml")));
        }
        let runtime = folders.runtime("{type: folder, path: ROOT/s}, {type: folder, path: ROOT/t}");
        let registry = || Registry::from_runtime(Some(&runtime)).unwrap();
        let entry = |registry: &Registry, name: &str| registry.resolve(name).unwrap();
        let out = entry(&registry(), "a").unwrap();
        assert!(out.leads_out && out.source == "s");
        assert!(out.is_outside(Some(&folders.0.join("t"))));
        assert!(!out.is_outside(None), "the user's own document may");
        assert!(!entry(&registry(), "own").unwrap().leads_out);
        // To a document that may not read the user's files, it isn't there.
        let limited = registry().without_links_out(&folders.0.join("t"));
        assert_eq!(entry(&limited, "a").unwrap().source, "t");
        assert_eq!(entry(&limited, "s:a"), None);
        assert_eq!(entry(&limited, "s:gone"), None);
        assert!(entry(&limited, "own").is_some());
        // It is asked about, wherever it leads; what goes before it isn't.
        let came_in = folders.0.join("t");
        let asks = |name: &str| registry().leads_to_the_users(name, &came_in);
        for name in ["a", "s:a", "s:gone", "gone"] {
            assert!(asks(name), "{name}");
        }
        for name in ["t:a", "own", "real", "nothing", "s:nothing"] {
            assert!(!asks(name), "{name}");
        }
        assert!(!registry().leads_to_the_users("s:a", &folders.0));
    }

    #[test]
    fn a_manifest_that_is_a_link_out_of_the_library_is_the_users() {
        let folders = Folders::with("linked-manifest", &[("s/part.yml", ""), ("t/a.yml", "")]);
        symlink(
            Path::new("../names.json"),
            &folders.0.join("s/manifest.json"),
        );
        let runtime = folders.runtime("{type: folder, path: ROOT/s}, {type: folder, path: ROOT/t}");
        let registry = || Registry::from_runtime(Some(&runtime)).unwrap();
        let came_in = folders.0.join("t");
        for is_there in [false, true] {
            if is_there {
                let names = r#"{"entries": [{"file": "part.yml", "name": "fancy"}]}"#;
                std::fs::write(folders.0.join("names.json"), names).unwrap();
            }
            assert_eq!(registry().resolve("fancy").unwrap().is_some(), is_there);
            let limited = registry().without_links_out(&came_in);
            assert_eq!(limited.resolve("fancy"), Ok(None));
            for (name, asks) in [("fancy", true), ("part", true), ("a", true), ("t:a", false)] {
                assert_eq!(
                    registry().leads_to_the_users(name, &came_in),
                    asks,
                    "{name}"
                );
            }
        }
    }
}
