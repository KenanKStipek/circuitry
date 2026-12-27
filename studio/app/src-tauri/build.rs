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
    "recent_documents",
    "remember_document",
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
    "open_link",
    "page_ready",
    "engines",
    "choose_electricity",
    "start_run",
    "stop_run",
    "show_runs",
    "open_run",
    "close_run",
    "choose_run",
    "run_step",
    "run_values",
    "run_value",
    "run_image",
    "before_run",
    "dismiss_run",
    "run_document",
    "last_run",
];

fn main() {
    let manifest = tauri_build::AppManifest::new().commands(COMMANDS);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
        .expect("tauri-build");
}
