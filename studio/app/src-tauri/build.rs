/// The app's commands. Naming them here makes each one need a permission, which only
/// `capabilities/main.json` gives, and only to the main window.
const COMMANDS: &[&str] = &[
    "themes",
    "settings",
    "save_settings",
    "app_info",
    "choose_folder",
    "open_last_folder",
    "recent_folders",
    "open_recent_folder",
    "look",
    "read_file",
    "write_file",
    "create_document",
    "document_examples",
    "vocabulary",
    "check_document",
    "inspect",
    "set_menu",
    "set_unsaved",
    "leave",
    "page_ready",
    "look_at_themes",
    "draw_theme",
    "create_theme",
    "save_theme",
    "rename_theme",
    "delete_theme",
    "engines",
    "choose_electricity",
    "look_for_electricity",
    "replace_electricity",
    "start_run",
    "stop_run",
    "show_runs",
    "open_run",
    "close_run",
    "choose_run",
    "run_step",
    "run_values",
    "run_value",
];

fn main() {
    let manifest = tauri_build::AppManifest::new().commands(COMMANDS);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
        .expect("tauri-build");
}
