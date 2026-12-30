//! A run that isn't there any more goes on: osi starts it again, and from then on it is osi's
//! own, as after `osi <document>`.

use super::*;
use oscilloscope_core::asking_runs::{AskingRun, TakesOver, engine_that_goes_on, takes_over};
use oscilloscope_core::engine::is_installed;

/// How long an engine may take until its run has begun. One that takes longer is shown all the same.
const BEGINS_WITHIN: Duration = Duration::from_secs(30);

/// The engine that goes on with a run.
pub struct GoesOn {
    child: SupervisedChild,
    stderr_rx: std::sync::mpsc::Receiver<String>,
    spec: RunSpec,
    engine: &'static str,
    works_in: PathBuf,
}

/// Starts the engine that *run* had, or `cof` if electricity isn't installed.
///
/// # Errors
///
/// Why the run hasn't begun. Its answers stay where they are.
pub fn start(run: &AskingRun) -> Result<GoesOn, String> {
    let choice = match engine_that_goes_on(run.engine.as_deref(), is_installed)? {
        "electricity" => EngineChoice::Electricity,
        _ => EngineChoice::Cof,
    };
    let engine = build_engine(choice, &mut None);
    let run_dir = unique_run_dir();
    let spec = RunSpec {
        orchestration: run.document.clone().unwrap_or_default(),
        config: run.config.clone(),
        sets: Vec::new(),
        run_dir: run_dir.clone(),
        label: run.label.clone(),
        profile: None,
        state: None,
    };
    create_run_dir(&run_dir, true).map_err(|err| format!("{}: {err}", run_dir.display()))?;
    keep_document(&spec.orchestration, &run_dir);
    let command = engine.go_on_command(&run.run_id, &spec);
    let spawned = SupervisedChild::spawn(command, &spec.stdout_path(), &spec.stderr_path());
    let begun = match spawned {
        Ok((mut child, stderr_rx)) => match has_begun(&mut child, &run.run_id, &spec) {
            true => Ok((child, stderr_rx)),
            false => Err(failure_reason_fallback(&run_dir, &RunModel::new())
                .unwrap_or_else(|| "it gave no reason".to_string())),
        },
        Err(err) => Err(format!("{}: {err}", engine.name())),
    };
    match begun {
        Ok((child, stderr_rx)) => Ok(GoesOn {
            child,
            stderr_rx,
            spec,
            engine: engine.name(),
            works_in: run.works_in.clone(),
        }),
        Err(why) => {
            let _ = std::fs::remove_dir_all(&run_dir);
            Err(electricity_ask::one_line(&why))
        }
    }
}

/// False if its engine has ended before it had taken the paused run over.
fn has_begun(child: &mut SupervisedChild, paused: &str, spec: &RunSpec) -> bool {
    let questions = electricity_ask::folder::questions_dir().ok();
    let live_state = spec.live_state_path();
    let has_ended = || !matches!(child.try_wait(), Ok(None));
    let questions = questions.as_deref();
    let taken = takes_over(questions, paused, &live_state, BEGINS_WITHIN, has_ended);
    if taken == TakesOver::No {
        // Also for what it has printed.
        let _ = child.wait();
    }
    taken != TakesOver::No
}

/// The Flow of the run, until osi quits. *event_rx* rests, and nothing else has the terminal.
pub fn show(
    run: GoesOn,
    event_rx: EventReader,
    no_animation: bool,
    theme_name: theme::ThemeChoice,
    no_history: bool,
) -> ExitCode {
    let GoesOn {
        child,
        stderr_rx,
        spec,
        engine,
        works_in,
    } = run;
    let run_dir = spec.run_dir.clone();
    let config = spec.config.as_ref();
    let history = history_io::HistoryHandle::for_run(
        history_io::resolve_history_dir(no_history),
        history_io::resolve_run_document_path(&spec.orchestration),
        config.map(|config| config.to_string_lossy().into_owned()),
        Some(run_dir.to_string_lossy().into_owned()),
    );
    let mut registry = registry_io::RegistryHandle::new(
        registry_io::resolve_runs_dir(),
        spec.config.as_deref(),
        Some(engine),
        format!("osi {}", env!("CARGO_PKG_VERSION")),
        &run_dir,
        &spec.events_path(),
        &spec.live_state_path(),
        false,
    );
    print_warnings(registry.take_warning());
    // Its state has the inputs.
    let plan = WatchPlan::start(
        Some(WatchPlanSource {
            plan_arg: None,
            discovered_document: Some(spec.orchestration.clone()),
            config: spec.config.clone(),
            set: Vec::new(),
            run_dir: run_dir.clone(),
            working_dir: Some(works_in),
        }),
        &spec.live_state_path(),
        &run_dir,
    );
    let document = spec.orchestration.to_string_lossy().into_owned();
    run_tui(
        child,
        stderr_rx,
        spec,
        plan,
        run_dir,
        true,
        document,
        engine.to_string(),
        SignalWatcher::new().ok(),
        no_animation,
        theme_name,
        &history,
        &mut registry,
        Some(event_rx),
        no_history,
    )
}
