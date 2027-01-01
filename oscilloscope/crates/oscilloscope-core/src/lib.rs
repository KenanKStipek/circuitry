//! oscilloscope-core: the engine- and terminal-independent half of `osi`
//! (see `../../DESIGN.md`, especially §6.1's module map). It holds no
//! terminal code, so a GUI front end can reuse it unchanged once one
//! exists.
//!
//! Milestone O-1 (issue #424) fills in the core itself: the plan join,
//! the live-state/events observers, status inference, log-line
//! diffing, engine commands and process supervision. The terminal UI
//! (`ratatui`) lands in O-2, in the `oscilloscope` binary crate only.

pub mod asking_runs;
pub mod biggest_calls;
pub mod cannot_go_on;
pub mod changes;
pub mod clock;
mod command_line;
pub mod config_discovery;
pub mod data_store;
pub mod diff;
pub mod discovery;
pub mod engine;
pub mod flow;
pub mod fold;
pub mod format;
pub mod hangers;
pub mod history;
pub mod icon;
pub mod layout;
pub mod level;
pub mod model;
pub mod multi;
pub mod names;
pub mod observe;
mod pass_name;
pub mod phase;
pub mod plan;
pub mod questions;
pub mod rail;
pub mod record;
pub mod refused;
pub mod registry;
pub mod render;
pub mod runs;
pub mod screens;
pub(crate) mod sightings;
pub mod silence;
pub mod spending;
pub mod spending_chart;
pub mod spending_screen;
pub mod step_name;
pub mod summary;
pub mod supervise;
pub mod system;
pub mod text_of_run;
pub mod theme;
pub mod timeline;
pub mod track;
pub mod transcript;
pub mod user_env;
