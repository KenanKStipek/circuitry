//! What a document from a library needs. Somebody else wrote it, so it has a yes of its own: the
//! one that `cof trust`, `cof run` and electricity share, for its bytes and those of all that it
//! uses. It is electricity's own functions that say here what electricity would refuse.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use electricity_compiler::Entry;
use electricity_compiler::bundled::{self, is_bundled};
use electricity_compiler::library::{approval_for, is_cached, library_root, limits_of, needed_by};
use electricity_compiler::use_children::iter_use_children;
use electricity_config::dotenv::dotenv_values;
use electricity_config::{resolve_config_for_run, trust_store_path};
use electricity_platform::environment::variable_name;
use electricity_platform::run_place::RunPlace;
use electricity_value::Value;
use serde_json::json;

use crate::engine::write_private;
use crate::run_reader::Computer;
use crate::settings::short_path;

/// One that needs more than a model, as it is now.
#[derive(Debug)]
pub struct LibraryDocument {
    /// What the document that uses it calls it: `utilities/summarize`.
    name: String,
    /// Where it is, or that it comes with Circuitry: a document can call its own libraries anything.
    place: String,
    needs: BTreeSet<String>,
    /// Somebody has said yes to it.
    is_allowed: bool,
    /// What a yes is recorded under. A run looks for the last one.
    digests: Vec<String>,
    /// It and what it uses, each with the name of its file; none for itself.
    pub documents: Vec<(String, Value)>,
}

/// Where a run in *started_in* is: with the environment that the Studio gives it, and what the
/// engines add from the person's own `.env`.
pub fn run_place(computer: &Computer, started_in: &Path) -> RunPlace {
    let home = &computer.places.home;
    let variables = computer.environment.0.iter();
    let mut variables: HashMap<String, String> = variables
        .filter_map(|(name, value)| {
            let name = variable_name(name.to_str()?.to_string());
            Some((name, value.to_str()?.to_string()))
        })
        .collect();
    let file = home.join(".config").join("circuitry").join(".env");
    if is_only_theirs(&file) {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        for (name, value) in dotenv_values(&text, &variables) {
            let name = variable_name(name);
            variables.entry(name).or_insert(value.unwrap_or_default());
        }
    }
    // The Studio's own folder stands for none, and a path from the run's folder leads nowhere then.
    let config = variables.get("CIRCUITRY_CONFIG").map(Path::new);
    if started_in == computer.places.studio_state && config.is_some_and(Path::is_relative) {
        variables.remove("CIRCUITRY_CONFIG");
    }
    RunPlace {
        working_dir: started_in.to_path_buf(),
        home: Some(home.clone()),
        variables,
    }
}

/// What `cof eject` calls the document at *path*, if that is one of a library: of one that was
/// fetched, only what `cof list` shows says it.
pub fn library_name(path: &Path, started_in: &Path, computer: &Computer) -> Option<String> {
    let own = |root: &Path| {
        let name = path.strip_prefix(root).ok()?.with_extension("");
        let parts = name.iter().map(|part| part.to_string_lossy());
        Some(parts.collect::<Vec<_>>().join("/"))
    };
    if is_bundled(path) {
        return own(&bundled::root());
    }
    // Where `cof` is installed, it has the same one on the disk.
    let is_installed = |root: &&Path| {
        root.ends_with("circuitry/curation")
            && root
                .components()
                .any(|it| it.as_os_str() == "site-packages")
    };
    if let Some(root) = path.ancestors().find(is_installed) {
        return own(root);
    }
    let place = run_place(computer, started_in);
    let (home, variables) = (place.home.clone(), place.variables.clone());
    let _place = place.enter();
    let config = resolve_config_for_run(None, started_in, home.as_deref(), &variables);
    let runtime = config.ok().and_then(|it| it.config.runtime);
    is_cached(path, runtime.as_ref()).then(|| "<its name in cof list>".to_string())
}

/// The engines don't read an `.env` that somebody else can write to.
#[cfg(unix)]
fn is_only_theirs(file: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: `getuid` has no preconditions and never fails.
    let own = unsafe { libc::getuid() };
    std::fs::metadata(file).is_ok_and(|file| file.uid() == own && file.mode() & 0o022 == 0)
}

#[cfg(not(unix))]
fn is_only_theirs(file: &Path) -> bool {
    file.is_file()
}

impl LibraryDocument {
    /// The *document* at *path*, if it needs anything. *is_root*: it is the one that is run, and not
    /// used by another one.
    pub fn of(
        name: &str,
        (path, home): (&Path, &Path),
        document: &Value,
        runtime: Option<&Value>,
        is_root: bool,
    ) -> Result<Option<Self>, String> {
        let needs = needed_by(path, document, runtime);
        if needs.is_empty() {
            return Ok(None);
        }
        let approval = approval_for(path, document, runtime).map_err(|error| error.to_string())?;
        let mut digests = vec![approval.digest];
        if is_root {
            digests.push(approval.as_root);
        }
        let digest = &digests[digests.len() - 1];
        let (files, nothing) = (approval.files, BTreeSet::new());
        let limits = limits_of(name, path, digest, files, &needs, runtime, &nothing);
        let came_in = library_root(path, runtime);
        let used = iter_use_children(
            document,
            Some(Entry::File(path)),
            Some(&came_in),
            runtime,
            true,
        );
        let used = used.into_iter().map(|child| {
            let file = child.path.as_deref().map(file_name);
            (file.unwrap_or(child.label), child.document)
        });
        Ok(Some(LibraryDocument {
            name: name.to_string(),
            place: match is_bundled(path) {
                true => "comes with Circuitry".to_string(),
                false => short_path(path, home),
            },
            is_allowed: limits.is_ok(),
            documents: [(String::new(), document.clone())]
                .into_iter()
                .chain(used)
                .collect(),
            needs,
            digests,
        }))
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn place(&self) -> &str {
        &self.place
    }

    pub fn is_allowed(&self) -> bool {
        self.is_allowed
    }

    pub fn needs(&self) -> &BTreeSet<String> {
        &self.needs
    }

    /// The question about it. It is another one as soon as the document, something that it uses or
    /// what it needs is.
    pub fn key(&self) -> String {
        let digest = &self.digests[self.digests.len() - 1];
        format!("library:{digest}:{}", self.words())
    }

    /// `utilities/summarize · network, shell`
    pub fn words(&self) -> String {
        let needs: Vec<&str> = self.needs.iter().map(String::as_str).collect();
        format!("{} · {}", self.name, needs.join(", "))
    }

    /// Records a yes where `cof trust` does (`cli/document_consent.py::_record_yes`).
    pub fn allow(&self, home: &Path) -> Result<(), String> {
        let store = trust_store_path(home);
        let failed = |why: String| format!("Can't note the answer in {}: {why}", store.display());
        let mut all = match std::fs::read(&store) {
            Ok(text) => serde_json::from_slice(&text).map_err(|error| failed(error.to_string()))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => json!({}),
            Err(error) => return Err(failed(error.to_string())),
        };
        let Some(sections) = all.as_object_mut() else {
            return Err(failed("it holds no JSON object".to_string()));
        };
        sections.entry("version").or_insert(json!(1));
        let documents = sections.entry("document_capabilities").or_insert(json!({}));
        if !documents.is_object() {
            *documents = json!({});
        }
        let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S+00:00");
        for digest in &self.digests {
            let known = documents[digest]["capabilities"].as_array();
            let known = known.into_iter().flatten().filter_map(|word| word.as_str());
            let mut words: BTreeSet<String> = known.map(str::to_string).collect();
            words.extend(self.needs.iter().cloned());
            documents[digest] = json!({"capabilities": words, "consented_at": now.to_string()});
        }
        write_private(&store, &all).map_err(|error| failed(error.to_string()))
    }
}

/// The name of the file at *path*.
pub fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::places::Places;
    use crate::shell::Environment;

    #[test]
    fn a_run_has_the_environment_of_the_shell_and_of_the_persons_own_file() {
        let home = tempfile::tempdir().unwrap();
        let shell = [("CIRCUITRY_CACHE_DIR", "of the shell"), ("BASE", "base")];
        let shell = shell.map(|(name, value)| (name.into(), value.into()));
        let computer = Computer {
            places: Places::new(home.path(), |_| None),
            environment: Environment(shell.into()),
        };
        let folder = home.path().join(".config/circuitry");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join(".env");
        std::fs::write(
            &file,
            "CIRCUITRY_CACHE_DIR=of the file\nCIRCUITRY_CONFIG=${BASE}/c\n",
        )
        .unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o600))
            .unwrap();
        let place = run_place(&computer, home.path());
        assert_eq!(place.variables["CIRCUITRY_CACHE_DIR"], "of the shell");
        assert_eq!(place.variables["CIRCUITRY_CONFIG"], "base/c");
        // In no folder there is no such file, and the general settings can be read all the same.
        let nowhere = run_place(&computer, &computer.places.studio_state);
        assert!(!nowhere.variables.contains_key("CIRCUITRY_CONFIG"));
        #[cfg(unix)]
        {
            std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o666))
                .unwrap();
            let place = run_place(&computer, home.path());
            assert!(!place.variables.contains_key("CIRCUITRY_CONFIG"));
        }
    }

    #[test]
    fn a_yes_leaves_what_else_is_in_the_record() {
        let home = tempfile::tempdir().unwrap();
        let store = trust_store_path(home.path());
        let document = |needs: &[&str]| LibraryDocument {
            name: "a".to_string(),
            place: "~/a.yml".to_string(),
            is_allowed: false,
            needs: needs.iter().map(|need| need.to_string()).collect(),
            digests: vec!["one".to_string(), "two".to_string()],
            documents: Vec::new(),
        };
        document(&["shell"]).allow(home.path()).unwrap();
        let read = || -> serde_json::Value {
            serde_json::from_slice(&std::fs::read(&store).unwrap()).unwrap()
        };
        assert_eq!(read()["version"], 1);
        let mut all = read();
        all["trusted"] = json!({"config.json": {"sha256": "x"}});
        std::fs::write(&store, all.to_string()).unwrap();
        document(&["network"]).allow(home.path()).unwrap();
        let all = read();
        assert_eq!(all["trusted"]["config.json"]["sha256"], "x");
        for digest in ["one", "two"] {
            let words = &all["document_capabilities"][digest]["capabilities"];
            assert_eq!(*words, json!(["network", "shell"]));
        }
        // One that can't be read is never written over.
        std::fs::write(&store, "{").unwrap();
        assert!(document(&["shell"]).allow(home.path()).is_err());
        assert_eq!(std::fs::read(&store).unwrap(), b"{");
    }
}
