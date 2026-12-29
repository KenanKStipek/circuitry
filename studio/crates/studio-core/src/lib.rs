//! Circuitry Studio without its window: what the app knows and does, tested by itself. The Tauri
//! shell (`app/src-tauri`) turns it into commands for the page.

pub mod answer_form;
mod before_run;
pub mod changes;
mod cleaned_up;
pub mod document;
mod earlier;
pub mod engine;
pub mod examples;
pub mod files;
pub mod form_preview;
pub mod keep_prompt;
mod library_consent;
pub mod models;
pub mod own_electricity;
pub mod places;
pub mod project;
pub mod questions;
pub mod run_detail;
mod run_document;
mod run_folder;
mod run_images;
pub mod run_list;
pub mod run_model;
pub mod run_question;
pub mod run_reader;
pub mod run_view;
mod run_watch;
pub mod runs;
pub mod settings;
pub mod shell;
pub mod themes;
mod tool_vocabulary;
mod trash;
pub mod vocabulary;
