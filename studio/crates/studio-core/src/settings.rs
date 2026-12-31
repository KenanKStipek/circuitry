//! What the Studio remembers between starts: one file, `studio.json`, in the folder of
//! Circuitry's own config. It holds no keys.

use electricity_platform::paths::canonical;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{MAIN_SEPARATOR, Path, PathBuf};

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::models::NamedModel;
use crate::themes;

/// What the person chose in the page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(default)]
pub struct Settings {
    /// The theme's name, when the system's appearance isn't followed.
    pub theme: String,
    /// Follow the system's light and dark, with a theme for each.
    pub follow_system: bool,
    pub light_theme: String,
    pub dark_theme: String,
    /// Buttons act when the mouse button goes down, not when it comes up.
    pub press_on_mouse_down: bool,
    /// The sizes of each group of panes, in percent.
    pub panes: BTreeMap<String, Vec<u32>>,
    /// How many of the runs that the Studio started are kept, at least one.
    pub keep_runs: u32,
    /// What the Studio's own runs have where nothing nearer to the document names a model. Without
    /// it, what Circuitry's settings say.
    pub model: Option<NamedModel>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: themes::DEFAULT_DARK.to_string(),
            follow_system: false,
            light_theme: themes::DEFAULT_LIGHT.to_string(),
            dark_theme: themes::DEFAULT_DARK.to_string(),
            press_on_mouse_down: true,
            panes: BTreeMap::new(),
            keep_runs: 200,
            model: None,
        }
    }
}

/// The whole file. The folder and the engine aren't among the page's settings: only the system's own
/// dialogs can change them, so the page can't name a path.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Stored {
    #[serde(flatten)]
    settings: Settings,
    folder: Option<PathBuf>,
    /// The folders that were opened, the last one first.
    folders: Vec<PathBuf>,
    /// The documents that were opened, the last one first.
    documents: Vec<OpenedDocument>,
    /// The electricity to use instead of the one that is found.
    electricity: Option<PathBuf>,
}

/// A document that was opened, by its path in the folder that was open.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpenedDocument {
    pub folder: PathBuf,
    pub path: String,
}

/// So many of the folders that were opened are remembered, and so many of the documents.
const LATELY: usize = 8;

/// The settings file.
pub struct SettingsFile {
    path: PathBuf,
}

impl SettingsFile {
    /// `studio.json`, beside the `config.json` of the person with this home folder.
    pub fn in_home(home: &Path) -> Self {
        SettingsFile {
            path: electricity_config::global_config_path(home).with_file_name("studio.json"),
        }
    }

    pub fn settings(&self) -> Settings {
        self.read().settings
    }

    /// The folder that was opened last, if it is still there.
    pub fn folder(&self) -> Option<PathBuf> {
        self.read().folder.filter(|folder| folder.is_dir())
    }

    pub fn save_settings(&self, settings: Settings) -> Result<(), String> {
        self.write(&Stored {
            settings,
            ..self.read()
        })
    }

    /// The folders that were opened lately and are still there, the last one first.
    pub fn folders(&self) -> Vec<PathBuf> {
        let folders = self.read().folders.into_iter();
        folders.filter(|folder| folder.is_dir()).collect()
    }

    pub fn save_folder(&self, folder: &Path) -> Result<(), String> {
        let mut stored = self.read();
        stored.folders.retain(|known| known != folder);
        stored.folders.insert(0, folder.to_path_buf());
        stored.folders.truncate(LATELY);
        stored.folder = Some(folder.to_path_buf());
        self.write(&stored)
    }

    /// The documents that were opened lately and are still there, in one of `folders`. The last one is first.
    pub fn documents(&self) -> Vec<OpenedDocument> {
        let folders = self.folders();
        let documents = self.read().documents.into_iter();
        let is_there = |document: &OpenedDocument| {
            folders.contains(&document.folder) && document.folder.join(&document.path).is_file()
        };
        documents.filter(is_there).collect()
    }

    pub fn save_document(&self, folder: &Path, path: &str) -> Result<(), String> {
        let mut stored = self.read();
        let document = OpenedDocument {
            folder: folder.to_path_buf(),
            path: path.to_string(),
        };
        stored.documents.retain(|known| *known != document);
        stored.documents.insert(0, document);
        stored.documents.truncate(LATELY);
        self.write(&stored)
    }

    pub fn electricity(&self) -> Option<PathBuf> {
        self.read().electricity
    }

    pub fn save_electricity(&self, program: &Path) -> Result<(), String> {
        self.write(&Stored {
            electricity: Some(program.to_path_buf()),
            ..self.read()
        })
    }

    /// The defaults stand in for a file that is missing or can't be read.
    fn read(&self) -> Stored {
        std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Writes a new file and puts it in the old one's place, so a crash leaves one of the two. A
    /// file that isn't the Studio's settings any more, after an edit by hand, is kept beside it.
    fn write(&self, stored: &Stored) -> Result<(), String> {
        let failed = |error: std::io::Error| format!("Can't save {}: {error}", self.path.display());
        let folder = self.path.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(folder).map_err(failed)?;
        if let Ok(old) = std::fs::read_to_string(&self.path)
            && serde_json::from_str::<Stored>(&old).is_err()
        {
            std::fs::rename(&self.path, self.path.with_extension("json.unreadable"))
                .map_err(failed)?;
        }
        let text = serde_json::to_string_pretty(stored).map_err(|error| error.to_string())?;
        let mut file = tempfile::NamedTempFile::new_in(folder).map_err(failed)?;
        file.write_all(text.as_bytes()).map_err(failed)?;
        file.write_all(b"\n").map_err(failed)?;
        file.persist(&self.path)
            .map_err(|error| failed(error.error))?;
        Ok(())
    }
}

/// A path as a person writes it: with `~` for the home folder, also in a path
/// whose links were followed, where that folder is behind one.
pub fn short_path(path: &Path, home: &Path) -> String {
    let within = |home: &Path| path.strip_prefix(home).map(Path::to_path_buf).ok();
    match within(home).or_else(|| within(&canonical(home).ok()?)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Some(rest) => Path::new("~").join(rest).display().to_string(),
        None => path.display().to_string(),
    }
}

/// What an engine said, with the paths in the project *root* as they are seen from there, and the
/// others of the person as `~/...`.
pub fn with_short_paths(text: &str, root: Option<&Path>, home: &Path) -> String {
    let mut text = text.to_string();
    let folders = root.map(|root| (root, String::new())).into_iter();
    for (folder, short) in folders.chain([(home, format!("~{MAIN_SEPARATOR}"))]) {
        for folder in [Some(folder.to_path_buf()), canonical(folder).ok()] {
            let Some(folder) = folder.filter(|folder| folder.parent().is_some()) else {
                continue;
            };
            // With the separator at its end.
            let folder = folder.join("").display().to_string();
            let mut parts = text.split(&folder);
            let mut shorter = parts.next().unwrap_or_default().to_string();
            for part in parts {
                // The same names can be further down in another path.
                let is_inside = |last: char| last.is_alphanumeric() || "/\\._-~".contains(last);
                shorter += match shorter.ends_with(is_inside) {
                    true => &folder,
                    false => &short,
                };
                shorter += part;
            }
            text = shorter;
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file() -> (tempfile::TempDir, SettingsFile) {
        let home = tempfile::tempdir().unwrap();
        let file = SettingsFile::in_home(home.path());
        (home, file)
    }

    #[test]
    fn a_sentence_has_no_longer_paths_than_it_needs() {
        let here = |text: &str| text.replace('/', std::path::MAIN_SEPARATOR_STR);
        let (root, home) = (here("/home/ada/flows"), here("/home/ada"));
        let short = |text: &str| with_short_paths(text, Some(Path::new(&root)), Path::new(&home));
        for (said, shown) in [
            (
                "use 'gate' -> /home/ada/flows/parts/a.yml: no",
                "use 'gate' -> parts/a.yml: no",
            ),
            (
                "'/home/ada/b.yml' and /home/ada/flows/c.yml",
                "'~/b.yml' and c.yml",
            ),
            // These are others.
            ("/mnt/home/ada/flows/a.yml", "/mnt/home/ada/flows/a.yml"),
            ("/home/ada/flowsheet/a.yml", "~/flowsheet/a.yml"),
            ("/etc/a.yml", "/etc/a.yml"),
        ] {
            assert_eq!(short(&here(said)), here(shown));
        }
        let nowhere = with_short_paths("/a.yml", Some(Path::new("/")), Path::new("/"));
        assert_eq!(nowhere, "/a.yml");
    }

    #[test]
    fn a_first_start_has_the_defaults_and_writes_nothing() {
        let (home, file) = file();
        assert_eq!(file.settings(), Settings::default());
        assert_eq!(file.folder(), None);
        assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
    }

    #[test]
    fn what_was_saved_is_there_at_the_next_start() {
        let (home, file) = file();
        let mut settings = Settings {
            theme: "nord".into(),
            press_on_mouse_down: false,
            ..Settings::default()
        };
        settings.panes.insert("settings".into(), vec![33, 22, 45]);
        file.save_settings(settings.clone()).unwrap();
        file.save_folder(home.path()).unwrap();
        let again = SettingsFile::in_home(home.path());
        assert_eq!(again.settings(), settings);
        assert_eq!(again.folder().as_deref(), Some(home.path()));
    }

    #[test]
    fn saving_settings_keeps_the_folder_and_the_engine() {
        let (home, file) = file();
        let program = home.path().join("electricity");
        file.save_folder(home.path()).unwrap();
        file.save_electricity(&program).unwrap();
        file.save_settings(Settings::default()).unwrap();
        assert_eq!(file.electricity(), Some(program));
        assert_eq!(file.folder().as_deref(), Some(home.path()));
    }

    #[test]
    fn the_folders_opened_lately_are_kept_with_the_last_one_first() {
        let (home, file) = file();
        let folder = |index: usize| home.path().join(index.to_string());
        for index in 0..=LATELY {
            std::fs::create_dir(folder(index)).unwrap();
            file.save_folder(&folder(index)).unwrap();
        }
        file.save_folder(&folder(3)).unwrap();
        std::fs::remove_dir(folder(5)).unwrap();
        let expected = [3, 8, 7, 6, 4, 2, 1].map(folder);
        assert_eq!(file.folders(), expected);
        assert_eq!(file.folder(), Some(folder(3)));
    }

    #[test]
    fn the_documents_opened_lately_are_those_that_are_still_there() {
        let (home, file) = file();
        let [one, other] = ["one", "other"].map(|name| home.path().join(name));
        for folder in [&one, &other] {
            std::fs::create_dir(folder).unwrap();
            file.save_folder(folder).unwrap();
        }
        std::fs::write(one.join("a.yml"), "").unwrap();
        std::fs::write(other.join("a.yml"), "").unwrap();
        file.save_document(&one, "a.yml").unwrap();
        file.save_document(&other, "a.yml").unwrap();
        file.save_document(&other, "gone.yml").unwrap();
        file.save_document(&one, "a.yml").unwrap();
        let folders = || file.documents().into_iter().map(|known| known.folder);
        assert_eq!(folders().collect::<Vec<_>>(), [one, other.clone()]);
        std::fs::remove_dir_all(home.path().join("one")).unwrap();
        assert_eq!(folders().collect::<Vec<_>>(), [other]);
    }

    #[test]
    fn a_folder_that_is_gone_is_not_opened_again() {
        let (home, file) = file();
        file.save_folder(&home.path().join("gone")).unwrap();
        assert_eq!(file.folder(), None);
    }

    #[test]
    fn a_setting_that_is_missing_has_its_default() {
        let (_home, file) = file();
        std::fs::create_dir_all(file.path.parent().unwrap()).unwrap();
        std::fs::write(&file.path, r#"{"theme": "nord"}"#).unwrap();
        let settings = file.settings();
        assert_eq!(settings.theme, "nord");
        assert!(settings.press_on_mouse_down);
    }

    #[test]
    fn a_file_that_cannot_be_read_is_kept_when_settings_are_saved() {
        let (_home, file) = file();
        std::fs::create_dir_all(file.path.parent().unwrap()).unwrap();
        std::fs::write(&file.path, "{ not json").unwrap();
        assert_eq!(file.settings(), Settings::default());
        file.save_settings(Settings::default()).unwrap();
        let kept = file.path.with_file_name("studio.json.unreadable");
        assert_eq!(std::fs::read_to_string(kept).unwrap(), "{ not json");
        assert_eq!(file.settings(), Settings::default());
    }

    #[test]
    fn a_path_in_the_home_folder_starts_with_a_tilde() {
        let home = Path::new("home");
        assert_eq!(short_path(home, home), "~");
        assert_eq!(
            short_path(&home.join("code"), home),
            Path::new("~").join("code").display().to_string()
        );
        assert_eq!(short_path(Path::new("elsewhere"), home), "elsewhere");
    }

    #[cfg(unix)]
    #[test]
    fn a_home_folder_behind_a_link_is_a_tilde_too() {
        let computer = tempfile::tempdir().unwrap();
        let real = computer.path().canonicalize().unwrap().join("disk");
        std::fs::create_dir(&real).unwrap();
        let home = computer.path().join("home");
        std::os::unix::fs::symlink(&real, &home).unwrap();
        assert_eq!(short_path(&home.join("code"), &home), "~/code");
        assert_eq!(short_path(&real.join("code"), &home), "~/code");
        assert_eq!(short_path(&real, &home), "~");
    }
}
