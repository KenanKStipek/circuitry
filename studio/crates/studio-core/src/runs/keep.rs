//! Keeps what was tried: the texts of the open folder with the new prompt in them, or the new model.
//! Nothing is written. The page puts them into its editors, where they can be undone and saved.

use super::*;
use crate::files;
use crate::keep_prompt::{self, Prompt};
use crate::library_consent::library_name;

/// A file as it is in the page's editor, which can be newer than the one on the disk.
#[derive(Debug, Clone, PartialEq, Deserialize, Type)]
pub struct OpenText {
    /// Its path in the open folder.
    pub path: String,
    pub text: String,
}

/// What the files are once a prompt or a model is kept. Only the prompt or the model is different.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct Keep {
    /// Empty when they already say it.
    pub files: Vec<KeptFile>,
    /// What isn't as it was when the step ran. Somebody has to say yes to it first.
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct KeptFile {
    /// Its path in the open folder.
    pub path: String,
    /// The whole new text of the editor.
    pub text: String,
}

/// The files of the open folder, as the page has them.
struct Texts<'a> {
    folder: &'a Path,
    open: &'a [OpenText],
}

impl Texts<'_> {
    /// The path in the open folder of the file at *path*, and its text.
    fn of(&self, path: &Path) -> Result<(String, String), String> {
        let shown = folder_and_name(path).1;
        let elsewhere = || format!("{shown} isn't in the open folder. Open the folder it is in");
        let name = files::name_in(self.folder, path).ok_or_else(elsewhere)?;
        if let Some(open) = self.open.iter().find(|open| open.path == name) {
            return Ok((name, open.text.clone()));
        }
        let there = files::read(self.folder, &name)?;
        let there = there.ok_or_else(|| format!("{name} isn't there any more"))?;
        Ok((name, there.text))
    }
}

impl Runs {
    /// The files of the open *folder* with what was tried *with* at *step*, a row of *run*.
    pub fn keep(
        &self,
        run: &str,
        step: &str,
        with: &TryWith,
        folder: &Path,
        open: &[OpenText],
    ) -> Result<Keep, String> {
        let (earlier, started_in) = self.earlier(run)?;
        let document = &earlier.document;
        let texts = Texts { folder, open };
        if let Some(name) = library_name(document, &started_in, &self.computer) {
            return Err(format!(
                "This document is from a library, so it can't be changed here. \
                 `cof eject {name}` makes a copy of your own"
            ));
        }
        let (name, mut text) = texts.of(document)?;
        let was = earlier.place_in_the_document(step);
        let was = was.ok_or_else(|| earlier.why_not_in_the_document(step))?;
        let place = earlier.place_in(&text, step).ok_or_else(|| {
            let step = crate::earlier::in_words(step);
            format!("{name} doesn't have the step {step} any more")
        })?;
        let old = text.clone();
        let mut keep = Keep {
            files: Vec::new(),
            notes: Vec::new(),
        };
        if let Some(prompt) = &with.prompt {
            // An editor's lines end with `\n`, and the file keeps its own ends when it is saved.
            let prompt = prompt.replace("\r\n", "\n");
            let ran = keep_prompt::prompt_of(&earlier.text, document, &was)?;
            let now = keep_prompt::prompt_of(&text, document, &place)?;
            let is_same = match (&ran, &now) {
                (Prompt::Text { text: ran, .. }, Prompt::Text { text: now, .. }) => {
                    ran.replace("\r\n", "\n") == *now || *now == prompt
                }
                (Prompt::File { file: ran, .. }, Prompt::File { file: now, .. }) => ran == now,
                _ => false,
            };
            if !is_same {
                let step = crate::earlier::in_words(step);
                keep.notes.push(format!(
                    "The prompt of {step} in {name} has changed since this run. Yours takes its \
                     place"
                ));
            }
            match now {
                Prompt::Text { text: now, .. } if now == prompt => {}
                Prompt::Text { place, .. } => {
                    let edit = keep_prompt::put(&text, document, &place, &prompt)?;
                    text = keep_prompt::applied(&text, &edit);
                }
                Prompt::File { file, .. } => {
                    let (path, there) = texts.of(&document.with_file_name(&file))?;
                    if there != prompt {
                        // All of the file goes, whatever somebody has written there since.
                        let saved = files::read(folder, &path)?;
                        let is_saved = saved.is_some_and(|saved| saved.text == there);
                        let why = if !is_saved {
                            Some("has changes that aren't saved".to_string())
                        } else if earlier.has_changed_files(&started_in, &self.computer) {
                            // The run has one checksum for all of them.
                            Some(format!(
                                "can have changed since this run: a file with a prompt of {name} has"
                            ))
                        } else {
                            None
                        };
                        if let Some(why) = why.filter(|_| is_same) {
                            keep.notes
                                .push(format!("{path} {why}. Yours takes the place of all of it"));
                        }
                        keep.files.push(KeptFile { path, text: prompt });
                    }
                }
                Prompt::FileOfTheRun => {
                    return Err(
                        "The run finds the file of this prompt itself, so there is no \
                                place here to keep it"
                            .to_string(),
                    );
                }
            }
        }
        if let Some(NamedModel { provider, model }) = &with.model {
            for (key, value) in [("provider", provider), ("model", model)] {
                let edit = keep_prompt::set_key(&text, document, &place, key, value)?;
                text = keep_prompt::applied(&text, &edit);
            }
        }
        if text != old {
            keep.files.insert(0, KeptFile { path: name, text });
        }
        Ok(keep)
    }
}
