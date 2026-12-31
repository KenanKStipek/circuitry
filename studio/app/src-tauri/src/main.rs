//! Circuitry Studio's shell: a window around the page, and `studio-core` as commands for it.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod attention;
mod commands;
mod menu;
mod runs;
mod window;

use std::process::ExitCode;

use studio_core::own_electricity::{self, Desk};
use studio_core::places::Places;
use studio_core::settings::SettingsFile;
use studio_core::shell;
use tauri::Manager;
use tauri_specta::{Builder, collect_commands, collect_events};

/// What the page can call and hear. `src/core/bindings.ts` is made from this.
fn page_interface() -> Builder<tauri::Wry> {
    Builder::<tauri::Wry>::new()
        .commands(collect_commands![
            commands::themes,
            commands::settings,
            commands::save_settings,
            commands::app_info,
            commands::choose_folder,
            commands::open_last_folder,
            commands::recent_folders,
            commands::open_recent_folder,
            commands::recent_documents,
            commands::remember_document,
            commands::look,
            commands::read_file,
            commands::write_file,
            commands::create_document,
            commands::document_examples,
            commands::vocabulary,
            commands::check_document,
            commands::inspect,
            commands::set_menu,
            commands::set_unsaved,
            commands::leave,
            commands::open_link,
            commands::page_ready,
            commands::look_at_themes,
            commands::draw_theme,
            commands::create_theme,
            commands::save_theme,
            commands::rename_theme,
            commands::delete_theme,
            runs::engines,
            runs::choose_electricity,
            runs::look_for_electricity,
            runs::replace_electricity,
            runs::start_run,
            runs::stop_run,
            runs::going_runs,
            runs::going_tries,
            runs::show_runs,
            runs::open_run,
            runs::close_run,
            runs::choose_run,
            runs::run_step,
            runs::run_values,
            runs::run_value,
            runs::run_image,
            runs::before_run,
            runs::dismiss_run,
            runs::run_document,
            runs::last_run,
            runs::unsaved_used,
            runs::before_go_on,
            runs::go_on,
            runs::earlier_line,
            runs::try_step_of,
            runs::models,
            runs::agent_models,
            runs::run_model,
            runs::choose_model,
            runs::before_try,
            runs::try_step,
            runs::tries,
            runs::stop_try,
            runs::close_try,
            runs::keep,
            runs::questions,
            runs::question,
            runs::write_answer,
            runs::put_off,
            runs::answer,
            runs::what_became_of,
            runs::go_on_with,
            runs::forget_run,
            runs::choose_path,
            runs::preview_form,
        ])
        .events(collect_events![
            menu::MenuChosen,
            runs::RunNews,
            window::LeaveAsked
        ])
}

/// Windows gives a program with a window no console, not even the one it was started from. Output
/// that is redirected already has somewhere to go.
#[cfg(windows)]
fn use_the_terminal() {
    use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_UNKNOWN, GetFileType};
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
    };
    // SAFETY: the three take and give plain values, and a handle that isn't one is of an unknown
    // type. Attaching fails when there is no console, and then nothing is lost.
    unsafe {
        if GetFileType(GetStdHandle(STD_OUTPUT_HANDLE)) == FILE_TYPE_UNKNOWN {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

/// What the installer on Windows asks for, without a window: that the Studio's electricity is put in
/// place, or taken away again. It never replaces one that somebody else put there.
fn electricity_only(install: bool) -> Result<(), String> {
    let home = std::env::home_dir().ok_or("Can't find your home folder")?;
    let environment = shell::environment(shell::TIME_LIMIT);
    let places = Places::new(&home, |name| environment.get(name));
    if !install {
        return own_electricity::remove(&places);
    }
    let chosen = SettingsFile::in_home(&home).electricity();
    let report = Desk {
        places: &places,
        environment: &environment,
        chosen: chosen.as_deref(),
        brought: runs::brought().as_deref(),
    }
    .look(|| shell::of_a_new_terminal(shell::TIME_LIMIT));
    runs::print(report)
}

fn main() -> ExitCode {
    let has = |flag: &str| std::env::args().skip(1).any(|arg| arg == flag);
    if has("--version") {
        #[cfg(windows)]
        use_the_terminal();
        println!("circuitry-studio {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    if let Some(install) = has("--install-electricity")
        .then_some(true)
        .or_else(|| has("--remove-electricity").then_some(false))
    {
        return match electricity_only(install) {
            Ok(()) => ExitCode::SUCCESS,
            Err(problem) => {
                eprintln!("{problem}");
                ExitCode::FAILURE
            }
        };
    }
    let smoke = has("--smoke");

    let interface = page_interface();
    let mut app = tauri::Builder::default();
    if smoke {
        window::give_up_when_the_page_never_comes();
    } else {
        // A second start brings the first one's window to the front. First, as the plugin asks.
        app = app
            .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
                window::bring_to_front(app);
            }))
            // `window::open` restores the window itself, once it has its colour.
            .plugin(
                tauri_plugin_window_state::Builder::default()
                    .skip_initial_state("main")
                    .build(),
            );
    }
    app.invoke_handler(interface.invoke_handler())
        .on_menu_event(|app, event| menu::chosen(app, event.id().as_ref()))
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event
                && window::asks_the_page(window.app_handle())
            {
                api.prevent_close();
            }
        })
        .setup(move |app| {
            interface.mount_events(app)?;
            let studio = commands::Studio::new(smoke)?;
            app.manage(runs::StudioRuns::new(studio.home()));
            app.manage(studio);
            window::open(app, smoke)?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("Circuitry Studio can't start");
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use specta_typescript::Typescript;

    #[test]
    fn only_web_addresses_are_opened() {
        use super::commands::is_web_address;
        for url in ["https://circuitry.dev", "HTTP://a.example/b?c=d&e#f"] {
            assert!(is_web_address(url), "{url}");
        }
        for url in [
            "file:///etc/passwd",
            "https:///etc/passwd",
            "javascript:alert(1)",
            "https://",
            "https://a.example/\" & calc",
            "https://a.example/\nb",
            "ö",
        ] {
            assert!(!is_web_address(url), "{url}");
        }
    }

    /// The page's types for the shell are generated and committed. After a change here:
    /// `UPDATE_BINDINGS=1 cargo test -p circuitry-studio`.
    #[test]
    fn the_pages_bindings_are_current() {
        let committed = concat!(env!("CARGO_MANIFEST_DIR"), "/../src/core/bindings.ts");
        let folder = tempfile::tempdir().unwrap();
        let now = folder.path().join("bindings.ts");
        super::page_interface()
            .export(Typescript::default(), &now)
            .unwrap();
        let now = std::fs::read_to_string(now).unwrap();
        if std::env::var_os("UPDATE_BINDINGS").is_some() {
            std::fs::write(committed, &now).unwrap();
        }
        let committed = std::fs::read_to_string(committed).unwrap_or_default();
        assert_eq!(committed.replace("\r\n", "\n"), now);
    }

    /// The app refuses a command without a permission, and the page's own tests don't meet that:
    /// they have a stand-in for the app. The build fails for a permission that `build.rs` has no
    /// command for, so this holds for its list too.
    #[test]
    fn the_page_may_use_every_command() {
        let bindings = include_str!("../../src/core/bindings.ts");
        let calls = bindings.split("__TAURI_INVOKE<").skip(1);
        let name = |call: &'static str| call.split_once(">(\"")?.1.split_once('"');
        let commands: Vec<&str> = calls.map(|call| name(call).expect("a name").0).collect();
        assert!(commands.contains(&"going_runs"), "{commands:?}");
        let allowed = include_str!("../capabilities/main.json");
        let refused = commands.into_iter().filter(|command| {
            let permission = format!("\"allow-{}\"", command.replace('_', "-"));
            !allowed.contains(&permission)
        });
        assert_eq!(refused.collect::<Vec<_>>(), Vec::<&str>::new());
    }
}
