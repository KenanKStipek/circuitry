//! `App`: the TUI's own navigation/dialog state and key handling
//! (DESIGN.md §6.3's key table, issue #434). Pure and
//! terminal-independent beyond `crossterm::event::KeyEvent` itself —
//! every test here builds its own `Row`s and feeds in key events
//! directly, with no real terminal involved.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use oscilloscope_core::render::{FullValueField, Row, StateRow};
use oscilloscope_core::screens::Screen;
use std::collections::HashMap;

/// The Signal chart's own data columns are always a few narrower
/// than the terminal (its own border and the token axis's gutter);
/// shared by [`App::signal_step_window_ms`] and the binary's own
/// `signal_fit_column_ms`, which both need the same estimate of how
/// many columns a given terminal width actually draws, deliberately
/// generous so the real pane is never narrower than either guesses.
const SIGNAL_GUTTER_ESTIMATE: u16 = 14;

/// `terminal_width`'s own data columns, once the gutter above is
/// subtracted -- never zero, so a caller dividing by this never
/// panics on a pane too narrow to have drawn at all.
pub(crate) fn signal_data_width(terminal_width: u16) -> u64 {
    terminal_width.saturating_sub(SIGNAL_GUTTER_ESTIMATE).max(1) as u64
}

/// DESIGN.md §6.3's `tab` cycle, issue #527: `Tree` → `Details` →
/// `State` → `Tree`. The treemap and token bar have no pane of their
/// own to focus — neither scrolls or takes a selection independent of
/// the orchestration pane's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Tree,
    Details,
    State,
}

/// Issue #738: a free-running counter for which page of a screen's
/// own Help overlay is on display -- `←`/`→` move it without
/// knowing yet how many pages the current screen, at its current
/// size, actually split its own Keys and Key rows onto; the draw
/// side (`help_page_index`) wraps it into range once it knows. `0`
/// is the default, since the Key (the §3.7 glyph/line/colour
/// legend) is the content `?` is for and always comes first.
pub type HelpPage = i64;

#[derive(Debug, Clone, PartialEq)]
pub enum Dialog {
    None,
    /// `c`, or `q` while the engine is still running (§6.3: "`q` ...
    /// asks if a run is going") — `quit_after` tells `y` which of the
    /// two this confirm is actually for, since both land here.
    ConfirmCancel {
        quit_after: bool,
    },
    Help,
    FullValue(FullValueField),
    /// `/`'s own text entry, before it becomes the applied
    /// `App::filter`.
    FilterInput(String),
}

/// What the main loop should do after a key, beyond the `App` state
/// `handle_key` already updated in place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Nothing this key does needs the main loop's own attention.
    None,
    /// Forward a cancelling signal to the engine (`c`, or a confirmed
    /// `q` while it's running) — the same thing Ctrl-C already does,
    /// so the main loop reuses its own `forward`/`signal_count` path.
    Cancel,
    /// Leave the TUI now: `q` with nothing running, or `q` confirmed
    /// to cancel while `osi watch`'s own `quit_after` has nothing to
    /// wait on cancelling at all (watch owns no engine to cancel —
    /// `q` there always just detaches, §6.3).
    Quit,
    /// Ctrl-C, checked before any dialog and
    /// never merely dismissing one: the main loop forwards SIGINT at
    /// once with no confirm while something's running (a second
    /// Ctrl-C starts the same 10s kill deadline a real repeated
    /// SIGINT would), quits immediately with nothing running, and in
    /// `osi watch` always just detaches — the same three cases a real
    /// forwarded SIGINT already covers in plain mode.
    CtrlC,
    /// `t` (issue #535): cycle to the next colour theme, wrapping.
    CycleTheme,
    /// `esc` on a run opened from the Select screen (issue #698,
    /// §2.5: "`esc` from the run comes back here") -- never fires
    /// unless `App::opened_from_select` is set, so a plain `osi
    /// <doc>`/`osi watch` run's own `esc` (already unbound at this
    /// level) is unaffected.
    BackToSelect,
    /// `y` on the Store: this reference to the terminal's clipboard.
    Copy(String),
}

/// A move up or down a list or a text.
enum Move {
    By(isize),
    First,
    Last,
}

/// The `esc` crossterm read as part of *key*, taken back out of it
/// (issue #984). A terminal sends the same bytes for `esc` followed by
/// a key as for Alt and that key, so the two typed quickly, or read
/// late by a busy osi, arrive as one Alt+key. osi binds no Alt key, so
/// such a key is always `esc` and then the key itself. Only the keys a
/// terminal sends that way count: an Alt+arrow has a sequence of its
/// own, with no `esc` typed.
pub fn take_esc_read_with(key: &mut KeyEvent) -> Option<KeyEvent> {
    let sent_after_esc = matches!(
        key.code,
        KeyCode::Char(_) | KeyCode::Enter | KeyCode::Tab | KeyCode::Backspace
    );
    if !sent_after_esc || !key.modifiers.contains(KeyModifiers::ALT) {
        return None;
    }
    key.modifiers.remove(KeyModifiers::ALT);
    Some(KeyEvent::from(KeyCode::Esc))
}

fn vertical_move(code: KeyCode, page: isize) -> Option<Move> {
    Some(match code {
        KeyCode::Up | KeyCode::Char('k') => Move::By(-1),
        KeyCode::Down | KeyCode::Char('j') => Move::By(1),
        KeyCode::PageUp => Move::By(-page),
        KeyCode::PageDown => Move::By(page),
        KeyCode::Home | KeyCode::Char('g') => Move::First,
        KeyCode::End | KeyCode::Char('G') => Move::Last,
        _ => return None,
    })
}

/// How long the status line says what `y` copied.
const COPIED_SHOWN: std::time::Duration = std::time::Duration::from_secs(3);

/// How long one warning holds the status line.
const WARNING_SHOWN: std::time::Duration = std::time::Duration::from_secs(10);

/// What `/` on the Store has asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct StoreSearch {
    pub text: String,
    /// The groups opened or folded while it lasts, whose own state
    /// comes back when it ends.
    pub groups: oscilloscope_core::data_store::GroupsByHand,
}

impl StoreSearch {
    fn new(text: String) -> Self {
        StoreSearch {
            text,
            groups: Default::default(),
        }
    }
}

/// What each running agent's transcript said, with the file's length
/// when it was read.
pub type RunningTranscripts = HashMap<
    String,
    (
        u64,
        std::rc::Rc<oscilloscope_core::transcript::TranscriptView>,
    ),
>;

/// The TUI's whole navigation/dialog state (DESIGN.md §6.3). `running`
/// is the caller's own signal of whether the engine osi started (or,
/// for `osi watch`, the watched run) is still going — it decides
/// whether `q` asks first at all.
#[derive(Debug, Clone, PartialEq)]
pub struct App {
    pub selected_path: Option<String>,
    /// The state pane's own selection (DESIGN.md §6.3, issue #527):
    /// deliberately independent of `selected_path` — "selecting an
    /// entry there does not move the orchestration selection".
    pub state_selected_path: Option<String>,
    pub collapsed: std::collections::HashSet<String>,
    /// The state pane's own collapsed set (issue #535) — deliberately
    /// independent of `collapsed` (the orchestration pane's own),
    /// same as `state_selected_path` is independent of `selected_path`.
    pub state_collapsed: std::collections::HashSet<String>,
    pub pane: Pane,
    pub follow: bool,
    pub errors_only: bool,
    pub filter: Option<String>,
    pub dialog: Dialog,
    /// Issue #738: which page the Help overlay currently open (or
    /// last open) shows -- reset to [`HelpPage::default`] every time
    /// `?` opens it, so a screen never reopens on whichever page a
    /// previous screen's own Help was left on.
    pub help_page: HelpPage,
    /// `osi watch`'s own flavour of quitting (§6.3): `q` never needs a
    /// confirm there, since watch owns no engine of its own to cancel
    /// — it only ever detaches.
    pub is_watch: bool,
    /// Set when this run was attached from the Select screen (issue
    /// #698): `esc` then returns there (`Action::BackToSelect`)
    /// instead of doing nothing, the one difference from a plain
    /// `osi watch`'s own key handling.
    pub opened_from_select: bool,
    /// Why this run has no plan (issue #933), when its document
    /// couldn't be compiled: the status line says so (DESIGN.md
    /// §6.3h). `None` with a plan, or with no document at all.
    pub plan_notice: Option<String>,
    /// Permission and similar warnings raised while the TUI is up
    /// (issue #940), oldest first: each has the status line for
    /// [`WARNING_SHOWN`], ahead of [`Self::plan_notice`].
    warnings: std::collections::VecDeque<String>,
    /// When the front of `warnings` was first shown.
    warning_since: Option<std::time::Instant>,
    /// The reference `y` last copied on the Store, and when.
    copied: Option<(String, std::time::Instant)>,
    /// The groups of the Store opened or folded by hand.
    pub store_groups: oscilloscope_core::data_store::GroupsByHand,
    pub store_search: Option<StoreSearch>,
    /// What has been read of the run's transcripts, for the Store's Files.
    pub store_transcripts: crate::transcript_files::TranscriptFiles,
    /// The first row of the Store's list on the screen.
    pub store_list_top: usize,
    /// The first line of the Store's value on the screen while the
    /// keys are in it; `None` while they are in the list.
    pub store_value_scroll: Option<usize>,
    pub store_value_lines: crate::store_view::ValueLines,
    /// The Store as it was last drawn.
    pub store_drawn: crate::store_view::Drawn,
    /// Set when `q` was confirmed while the engine was still running
    /// (§6.3): the main loop sends the same cancelling signal `c`
    /// would, same as always, but also remembers to leave on its own
    /// once the run actually ends, rather than making the user press
    /// `q` a second time after it does.
    pub quit_when_finished: bool,
    /// The top-of-viewport index into the orchestration pane's own
    /// visible rows, and the state pane's own scroll position, and
    /// the details pane's own top line (issue #527's own scrolling
    /// acceptance criteria). `tui::draw` is the only thing that ever
    /// mutates these — it both clamps them to whatever it just drew
    /// and keeps the current selection in view, which needs the real
    /// rendered height no key handler here ever has.
    pub tree_scroll: usize,
    pub state_scroll: usize,
    pub details_scroll: usize,
    /// The interior height `tui::draw` last rendered each of these
    /// three panes into — `PgUp`/`PgDn`'s own page size, one frame
    /// stale at worst (a resize is also what invalidates it, and a
    /// resize always triggers a redraw before the next key anyway).
    pub tree_viewport: usize,
    pub state_viewport: usize,
    pub details_viewport: usize,
    /// Folding on/off (DESIGN.md, issue #613): on by default. `z`
    /// toggles it to show the full, unfolded tree.
    pub fold_enabled: bool,
    /// Quick-steps groups (keyed by their own representative path,
    /// `oscilloscope_core::fold`'s first-step convention) the user
    /// asked ⏎ to expand in place on the Tape -- the existing
    /// collapse key (`←`) removes a path from here, folding that
    /// group again. The Signal shares this set rather than keeping
    /// one of its own: it folds the very same rows the Tape already
    /// did (`render::build_folded`), so a group open on one reads
    /// open on the other.
    pub tape_expanded_quick_steps: std::collections::BTreeSet<String>,
    /// Which screen is on display (issue #626, #632, #650): `0`-`3`
    /// all switch here now. Selection, follow, folding, filters and
    /// collapsed rows
    /// all live outside this field, so switching screens never
    /// touches them.
    pub screen: Screen,
    /// Which of the two independent selections (`selected_path`,
    /// `state_selected_path`) the details pane shows (#610): whichever
    /// one last actually changed, not whatever `pane` happens to be
    /// right now. `Tab`'s own cycle (`Tree` → `Details` → `State` →
    /// `Tree`) passes through `Details` with neither of the other two
    /// focused, so a selection made in the state pane must still be
    /// what `Details` (and its own scrolling, which only `Pane::
    /// Details` focus allows) shows once the user tabs there --
    /// `pane == Pane::State` is only true while that pane itself has
    /// focus, never while scrolling its own selection's details.
    pub details_source: Pane,
    /// The rail's own horizontal scroll (issue #691, DESIGN.md
    /// §2.3's follow rule): a character offset from the run's own
    /// start, clamped to the rail's real width only at draw time
    /// (`tui::draw_flow`), the only place that knows it. `←→` move
    /// it and turn `follow` off; `tui::draw_flow` turns `follow` back
    /// on once a manual scroll lands Now back in view, the same way
    /// the Tape's own selection rule already does for a row.
    pub flow_scroll: usize,
    /// The Flow shows its timeline in place of the stations (`t`).
    pub flow_timeline: bool,
    /// Set by the `←→` Flow key handlers alongside turning `follow`
    /// off, consumed by `tui::flow_resolve_scroll` on the very next
    /// draw: that draw may land `follow` back on if it finds Now back
    /// in view, but only that one -- a later redraw with no new `←→`
    /// press (a clock tick, `↑↓` or `f` turning follow off again)
    /// must never flip it back on just because Now already happens to
    /// sit in the current view.
    pub flow_manual_scroll: bool,
    /// Set by `flow_select_lane` (`↑↓` on the Flow) alongside its own
    /// land-back check, so the same land-back rule is checked again
    /// on every later redraw, not only the keypress that armed it --
    /// a loop's own "the running pass" is a moving target, so the
    /// pass `↑↓` landed on can start running again several passes
    /// later with no further key pressed at all. Cleared by every
    /// other way of turning `follow` off on the Flow (`enter`, `esc`,
    /// `[`/`]`, `←→` selecting a station): the land-back rule is for
    /// `↑↓` alone, so landing on the same row by one of those never
    /// turns `follow` back on by itself.
    pub flow_land_back_armed: bool,
    /// The rail's own unfolded, unfiltered rows (`render::RenderState::
    /// unfolded_rows`), refreshed on every rebuild: the Flow screen's
    /// own ↑↓ keys read this, never `handle_key`'s own `rows`
    /// (the Tree pane's folded, filter-applied list) -- a pass folding
    /// absorbs into a breadcrumb, or whose body is a single nested
    /// container with no `RowKind::Pass` row of its own, is still on
    /// the rail and must still be reachable.
    pub flow_rows: Vec<Row>,
    /// The Flow's level, as drawn: the run's own while following,
    /// or -- with follow off -- the level a manual `enter`/`esc` last
    /// left it at, which nothing redraws away on its own. `None` only
    /// before the first draw.
    pub flow_level: Option<String>,
    pub flow_transcripts: RunningTranscripts,
    /// Issue #863: `enter`'s own target, `oscilloscope_core::level::
    /// enter_level`'s output against the currently selected station
    /// or opened row -- `None` on a step, a decision or a parallel
    /// section's own host, where `enter` falls through to the plain
    /// full-screen toggle instead. `tui::draw_flow`'s own lifecycle,
    /// the same as `flow_phase_stations`.
    pub flow_enter_target: Option<String>,
    /// `↑↓`'s own list: the path of every lane and call that has a row
    /// below the track (`flow_track::Drawn::rows`), the same lifecycle as
    /// `flow_phase_stations`.
    pub flow_opened_rows: Vec<String>,
    /// The row following selects (`track::followed_row`), at the run's
    /// own level of a running run; `None` anywhere else.
    pub flow_followed_row: Option<String>,
    /// The call that stands for it on the timeline, as drawn
    /// (`flow_track::Drawn::followed`).
    pub flow_followed_call: Option<String>,
    /// `esc`'s own target, `oscilloscope_core::level::exit_level`'s
    /// output against the rail's current level -- the level that
    /// holds it, and the station or lane to select there; `None` at
    /// the run's own level, where `esc` falls through to whatever it
    /// already does on the Flow screen with nothing to exit.
    pub flow_exit_target: Option<(String, String)>,
    /// `[`'s own target (issue #863): `oscilloscope_core::level::
    /// adjacent_pass`'s output against the rail's current level,
    /// `None` off a level that isn't a sequential loop's own pass,
    /// or at the very first pass there is no further out to.
    pub flow_pass_prev: Option<String>,
    /// `]`'s own counterpart.
    pub flow_pass_next: Option<String>,
    /// The level's own phases in plan order, as drawn
    /// (`flow_track::Drawn::stations`), refreshed on every
    /// rebuild -- `←→` steps through this list with follow off or
    /// the run ended; `tui::draw_flow` is the only thing that ever
    /// rebuilds it, the same lifecycle `flow_rows` already has.
    pub flow_phase_stations: Vec<String>,
    /// The Signal screen's own scrub cursor (issue #688, §4: `←→`),
    /// a column index from the trace's own start -- `None` means
    /// following Now, the default; any scrub turns follow off, `n`
    /// restores it. `tui::draw` is the only thing that turns a
    /// column into an actual time or screen position.
    pub signal_cursor_col: Option<usize>,
    /// The Signal screen's own zoom (§3.5/§4: `+`/`-`, 50 ms to 1
    /// min per column, 100 the frame's own default) -- the value
    /// actually drawn while [`App::signal_fit_to_run`] is set is
    /// computed fresh every draw from the run's own length, never
    /// read back into this field.
    pub signal_column_ms: u64,
    /// Issue #862's own coarsest zoom: the whole run fits the
    /// detail's own width. [`Self::signal_zoom_out`] reaches it
    /// once the window as last drawn can no longer show the run's
    /// own start and end together; [`Self::signal_zoom_in`] from
    /// here returns to the coarsest fixed step whose own window is
    /// still smaller than the run (`SIGNAL_ZOOM_LEVELS_MS`).
    pub signal_fit_to_run: bool,
    /// The run's own length so far, in milliseconds, cached from the
    /// latest draw (issue #862's whole-run zoom rule) -- `signal_
    /// zoom_in`/`signal_zoom_out` read this, never a value they
    /// compute themselves, since only the draw side ever sees the
    /// run's own header. Defaults to `u64::MAX` ("unknown, assume
    /// long") so a test that drives zoom with no real run behind it
    /// steps through every fixed level in order, the same as before
    /// this field existed.
    pub signal_run_elapsed_ms: u64,
    /// The terminal's own width, cached the same way and for the
    /// same reason as `signal_run_elapsed_ms`, which it is always
    /// read alongside to turn a zoom step into the window (in
    /// milliseconds) it would actually hold.
    pub signal_terminal_width: u16,
    /// The latest redraw's own Now column, cached the same way
    /// `tree_viewport` is, so `signal_scrub`'s own clamp (never past
    /// Now) has something to read.
    pub signal_now_col: Option<usize>,
    /// The latest redraw's own resolved cursor column (`SignalScreen::
    /// cursor_col`, issue #704 rule 2: `signal_cursor_col.or(selection_
    /// col).or(now_col)`) -- wherever the trace actually drew its own
    /// cursor, whether from a live scrub, the shared selection's own
    /// column, or Now with neither. `signal_scrub`'s own first press
    /// seeds from this, never from `signal_now_col` directly, or it
    /// would jump the cursor to Now instead of moving it one column
    /// from wherever it is already drawn.
    pub signal_drawn_col: Option<usize>,
    /// The latest redraw's own trace window start (#734): `signal_drawn_col` can be a column the window no
    /// longer shows at all (a stale selection from long before the
    /// window last scrolled) -- `signal_scrub`'s own first press
    /// seeds from `signal_drawn_col` only when it is still at or
    /// past this, falling back to Now otherwise, never jumping the
    /// cursor back to a column that is off screen.
    pub signal_window_start: Option<usize>,
    /// Whether the latest redraw's own Signal screen has a step
    /// under its cursor at all, cached the same way `signal_now_col`
    /// is -- `enter` on Signal only opens one when this is true, so
    /// it can never toggle `tape_fullscreen_step` on with nothing
    /// for the full-screen view to show yet, only to spring open
    /// once a step finally appears.
    pub signal_has_step: bool,
    /// The Flow screen's own analogue of `signal_has_step`: whether
    /// the latest redraw's own rail has anything selected at all
    /// (a pass, a plain station, or a decision) -- `enter` on Flow
    /// only toggles the fullscreen pane while this is true, for the
    /// same reason.
    pub flow_has_selection: bool,
    /// The Tape's own previews toggle (issue #678, §4's `p`): off
    /// until pressed.
    pub tape_previews_on: bool,
    /// The phases whose steps `enter` opened on the Tape.
    pub tape_opened: std::collections::HashSet<String>,
    /// The phases on the Tape with steps to open.
    pub tape_phases: std::collections::HashSet<String>,
    /// The rows the Tape's list last drew, top to bottom.
    pub tape_row_paths: Vec<String>,
    /// The row following selects on the Tape.
    pub tape_followed_row: Option<String>,
    /// The Tape's own token column toggle (§4's `t`): fixed-scale
    /// bars by default, the deviation-from-usual view once set.
    pub tape_tokens_view: bool,
    /// ⏎ on the Tape (§4): the selected row's own step, full-screen.
    pub tape_fullscreen_step: bool,
    /// `m` (issue #704 rule 4): the selected step's own Meta section
    /// unfolds -- folded by default, on every screen, not per-screen
    /// state (there is only one selection to unfold Meta for).
    pub step_meta_unfolded: bool,
    /// Issue #704 rule 1: set once, the instant the run ends --
    /// guards [`Self::tape_select_run_end_once`] so the jump to the
    /// run's own default row only ever happens that one time, never
    /// again overriding wherever the user has since moved to.
    pub tape_run_end_fired: bool,
    /// Issue #704 rule 1: the exact path `tape_select_run_end_once`
    /// moved the selection to the instant the run ended -- the
    /// detail pane shows the run summary for as long as `selected_
    /// path` is still this (drawing-time comparison, `tui::draw_tape_
    /// detail`'s own `ended_row_selected`), never a separate sticky
    /// flag: the selection can move away through any screen or key
    /// (the Signal, the Flow, `[`/`]` in the full-screen step, not
    /// only the Tape's own `move_tree_selection`/`jump`), and summary
    /// mode must end the moment it does, from every one of them.
    /// Moving back onto this exact row re-enters summary mode just
    /// as readily, the same way any other selection shows its own
    /// details whenever the cursor lands back on it.
    pub tape_run_end_target: Option<String>,
    /// Issue #704 rule 4's own "enter on a pass opens it": the
    /// latest full-screen step draw's own Loop section, one `(line
    /// index, pass path)` pair per pass (`tui::loop_pass_line_
    /// paths`'s own output) -- empty whenever the open step's own
    /// detail isn't a loop's at all. One frame stale at worst, the
    /// same lifecycle `flow_phase_stations` already has.
    pub loop_pass_line_paths: Vec<(usize, String)>,
    /// The first row the record drew when its phase rows alone don't
    /// fit: with follow off the list stays there, moving only as far as
    /// the selected row needs. Set by the draw.
    pub tape_list_start: Option<isize>,
    /// Issue #716: the detail pane's own bottom scroll offset as of
    /// the last draw -- compared against `details_scroll` at the
    /// start of every `tui::draw_tape_detail` call, before its own
    /// clamp runs, to tell a live step's growing content whether to
    /// follow the bottom (the comparison still reads `>=` once a
    /// manual `↑`/`k` has since moved `details_scroll` strictly
    /// below it) or leave the scroll where the user left it.
    /// `usize::MAX` right after a fresh selection (`Self::
    /// select_tree_path`'s own reset, alongside `details_scroll`'s
    /// own `0`) so that reset never itself reads as "already at the
    /// bottom" and springs the fresh pane open scrolled down.
    pub tape_detail_bottom: usize,
    /// Issue #716: whether `tui::draw_tape`'s last draw actually drew
    /// the detail pane (the split view, >=100 columns) -- `Tab` is a
    /// no-op while this is false, since a pane the screen never
    /// draws has nothing to focus or scroll.
    pub tape_detail_visible: bool,
    /// What the Tape's detail pane showed when it was last drawn, and
    /// whether its keys scrolled it then: a change of either opens it
    /// afresh.
    pub tape_detail_drawn: Option<(Option<String>, bool)>,
    pub tape_detail_lines: Option<crate::tui::TapeDetailLines>,
    /// How many times the event loop has built the Tape, so what a draw
    /// keeps lasts until the next one. At 0 no draw keeps anything.
    pub tape_build: u64,
}

impl App {
    pub fn new(is_watch: bool) -> Self {
        App {
            selected_path: None,
            state_selected_path: None,
            collapsed: std::collections::HashSet::new(),
            state_collapsed: std::collections::HashSet::new(),
            pane: Pane::Tree,
            // Issue #527: "follow is on when the TUI starts".
            follow: true,
            errors_only: false,
            filter: None,
            dialog: Dialog::None,
            help_page: HelpPage::default(),
            is_watch,
            opened_from_select: false,
            plan_notice: None,
            warnings: Default::default(),
            warning_since: None,
            copied: None,
            store_groups: Default::default(),
            store_search: None,
            store_transcripts: Default::default(),
            store_list_top: 0,
            store_value_scroll: None,
            store_value_lines: Default::default(),
            store_drawn: Default::default(),
            quit_when_finished: false,
            tree_scroll: 0,
            state_scroll: 0,
            details_scroll: 0,
            tree_viewport: 0,
            state_viewport: 0,
            details_viewport: 0,
            fold_enabled: true,
            tape_expanded_quick_steps: std::collections::BTreeSet::new(),
            details_source: Pane::Tree,
            screen: Screen::default(),
            flow_scroll: 0,
            flow_timeline: false,
            flow_manual_scroll: false,
            flow_land_back_armed: false,
            flow_rows: Vec::new(),
            flow_level: None,
            flow_transcripts: Default::default(),
            flow_enter_target: None,
            flow_exit_target: None,
            flow_pass_prev: None,
            flow_pass_next: None,
            flow_phase_stations: Vec::new(),
            flow_opened_rows: Vec::new(),
            flow_followed_row: None,
            flow_followed_call: None,
            signal_cursor_col: None,
            signal_drawn_col: None,
            signal_window_start: None,
            signal_column_ms: 100,
            signal_fit_to_run: false,
            signal_run_elapsed_ms: u64::MAX,
            signal_terminal_width: 0,
            signal_now_col: None,
            signal_has_step: false,
            flow_has_selection: false,
            tape_previews_on: false,
            tape_opened: Default::default(),
            tape_phases: Default::default(),
            tape_row_paths: Vec::new(),
            tape_followed_row: None,
            tape_tokens_view: false,
            tape_fullscreen_step: false,
            tape_run_end_fired: false,
            tape_run_end_target: None,
            loop_pass_line_paths: Vec::new(),
            step_meta_unfolded: false,
            tape_list_start: None,
            tape_detail_bottom: usize::MAX,
            tape_detail_visible: true,
            tape_detail_drawn: None,
            tape_detail_lines: None,
            tape_build: 0,
        }
    }

    /// Issue #704 rule 1: the instant a run ends, the Tape's own
    /// selection moves to `default_target` (the run's own handled
    /// failure, when it has one, else whatever row the caller
    /// otherwise considers worth landing on) and the detail pane
    /// starts showing the run summary rather than that row's own
    /// detail -- exactly once, since a later manual move away from
    /// summary mode must never be pulled back (`running` stays
    /// `false` forever after, but `tape_run_end_fired` already stops
    /// this from firing again). `tape_run_end_target` records exactly
    /// which path that was, so summary mode can later be read off
    /// the live selection instead of a separate flag.
    pub fn tape_select_run_end_once(&mut self, running: bool, default_target: Option<String>) {
        if !running && !self.tape_run_end_fired {
            let target = default_target.or_else(|| self.selected_path.clone());
            if let Some(target) = target.clone() {
                self.select_tree_path_keeping_details(Some(target));
            }
            self.tape_run_end_fired = true;
            self.tape_run_end_target = target;
        }
    }

    /// Queues `warning` (as stderr would read it) for the status line.
    pub fn warn(&mut self, warning: &str) {
        let text = warning.strip_prefix("osi: ").unwrap_or(warning);
        self.warnings.push_back(text.to_string());
    }

    /// Starts and ends the time each queued warning is shown for --
    /// true when the status line changed.
    pub fn advance_warnings(&mut self, now: std::time::Instant) -> bool {
        let copied_over = self
            .copied
            .as_ref()
            .is_some_and(|(_, since)| now.saturating_duration_since(*since) >= COPIED_SHOWN);
        if copied_over {
            self.copied = None;
        }
        let changed = match self.warning_since {
            None if self.warnings.is_empty() => false,
            None => {
                self.warning_since = Some(now);
                true
            }
            Some(since) if now.duration_since(since) >= WARNING_SHOWN => {
                self.warnings.pop_front();
                self.warning_since = (!self.warnings.is_empty()).then_some(now);
                true
            }
            Some(_) => false,
        };
        changed || copied_over
    }

    /// Has the Store's status line say that `reference` was copied.
    pub fn say_copied(&mut self, reference: String) {
        self.copied = Some((reference, std::time::Instant::now()));
    }

    pub fn copied_reference(&self) -> Option<&str> {
        self.copied.as_ref().map(|(text, _)| text.as_str())
    }

    /// What the status line of every screen says in place of its own
    /// text: a warning, else why this run has no plan.
    pub fn status_notice(&self) -> Option<&str> {
        self.warnings
            .front()
            .map(String::as_str)
            .or(self.plan_notice.as_deref())
    }

    /// A new run started in the directory this watch is on (issue
    /// #870): the selection returns to following Now, on whichever
    /// screen the user already has open (`screen` itself is untouched
    /// -- DESIGN.md's own "what stays" rule). `tape_run_end_fired`/
    /// `tape_run_end_target` are the previous run's own one-shot
    /// jump-to-end state (`Self::tape_select_run_end_once`) -- left
    /// set, the new run's own end would never fire it at all.
    /// `plan_notice` is about the previous run's own plan (issue
    /// #933).
    pub fn reset_for_new_run(&mut self) {
        self.plan_notice = None;
        self.store_groups.clear();
        self.store_search = None;
        self.store_transcripts = Default::default();
        self.store_list_top = 0;
        self.store_value_scroll = None;
        self.follow = true;
        self.selected_path = None;
        self.tape_run_end_fired = false;
        self.tape_run_end_target = None;
        self.signal_cursor_col = None;
        self.flow_scroll = 0;
        self.flow_manual_scroll = false;
        self.flow_land_back_armed = false;
    }

    /// §3.5/§4's own zoom levels, 50 ms to 1 min per column -- `+`
    /// steps toward the front (finer, more columns), `-` toward the
    /// back. Either one can also cross into or out of [`App::
    /// signal_fit_to_run`] without stopping at every step in
    /// between: `-` does nothing once the window as last drawn
    /// already holds the whole run, its own start and its own end
    /// together (there is nothing further out to see); short of
    /// that, `-` goes to fit the moment the *next* coarser step
    /// would already hold more than the run, rather than walking
    /// every remaining step first only to squeeze the run into a
    /// corner of each; `+` from fit lands on the coarsest step
    /// whose own window is still smaller than the run (issue #862).
    const SIGNAL_ZOOM_LEVELS_MS: [u64; 10] = [
        50, 100, 200, 500, 1_000, 2_000, 5_000, 10_000, 30_000, 60_000,
    ];

    /// A column width's own window, in milliseconds, at the latest
    /// draw's own cached terminal width -- what [`Self::
    /// signal_zoom_in`]/[`Self::signal_zoom_out`] compare against
    /// [`Self::signal_run_elapsed_ms`] to decide whether a step
    /// still fits short of the whole run.
    fn signal_step_window_ms(&self, column_ms: u64) -> u64 {
        column_ms.saturating_mul(signal_data_width(self.signal_terminal_width))
    }

    /// Whether the window the latest draw actually showed holds the
    /// run from its own start to its own end: not merely whether a
    /// window this wide could hold the run's whole length, but
    /// whether it actually did, at the column the window was drawn
    /// around. [`crate::tui::trace_window_start`]'s own live window
    /// keeps that column three quarters of the way across, so a run
    /// longer than a quarter of the window's own width can still
    /// have its start scrolled off even though its whole length
    /// would fit a window starting at column 0. A window scrubbed
    /// away from Now far enough that Now itself is off the other
    /// edge doesn't hold the whole run either.
    fn signal_window_holds_whole_run(&self) -> bool {
        let data_width = signal_data_width(self.signal_terminal_width) as usize;
        let now_col = (self.signal_run_elapsed_ms / self.signal_column_ms.max(1)) as usize;
        let focus_col = self.signal_cursor_col.unwrap_or(now_col);
        let window_start = crate::tui::trace_window_start(focus_col, data_width);
        window_start == 0 && window_start + data_width > now_col
    }

    pub fn signal_zoom_in(&mut self) {
        if self.signal_fit_to_run {
            // `+` from fit lands on the coarsest fixed step whose
            // own window is still smaller than the run so far --
            // never unconditionally the array's own coarsest entry,
            // which a long enough run would just bounce straight
            // back out of on the very next `-` (issue #862).
            let idx = Self::SIGNAL_ZOOM_LEVELS_MS
                .iter()
                .rposition(|&ms| self.signal_step_window_ms(ms) < self.signal_run_elapsed_ms)
                .unwrap_or(0);
            self.signal_fit_to_run = false;
            self.signal_column_ms = Self::SIGNAL_ZOOM_LEVELS_MS[idx];
            self.signal_cursor_col = None;
            return;
        }
        let idx = Self::SIGNAL_ZOOM_LEVELS_MS
            .iter()
            .position(|&v| v == self.signal_column_ms)
            .unwrap_or(1);
        if idx > 0 {
            self.signal_column_ms = Self::SIGNAL_ZOOM_LEVELS_MS[idx - 1];
            // A column's own width just changed, so a scrubbed
            // cursor's own column index no longer points at the
            // same moment it did -- back to following Now, the same
            // as `n`, rather than silently pointing somewhere else.
            self.signal_cursor_col = None;
        }
    }

    pub fn signal_zoom_out(&mut self) {
        if self.signal_fit_to_run {
            // Already the coarsest zoom there is.
            return;
        }
        // The window as last drawn already holds the whole run,
        // its own start and its own end together: there is nothing
        // further out to see. `Whole Run`'s own column, on a run
        // shorter than the current step's own window, can be finer
        // than even the finest fixed step -- without this, `-`
        // would zoom in, not out.
        if self.signal_window_holds_whole_run() {
            return;
        }
        let idx = Self::SIGNAL_ZOOM_LEVELS_MS
            .iter()
            .position(|&v| v == self.signal_column_ms)
            .unwrap_or(1);
        let next = Self::SIGNAL_ZOOM_LEVELS_MS.get(idx + 1).copied();
        // The whole-run rule: once the *next* coarser step would
        // already hold more than the run so far, `-` goes straight
        // to fit instead of landing on that step first -- never a
        // step this run doesn't need, and never more than one `-`
        // away from any step that still fits (issue #862).
        let next_fits =
            next.is_some_and(|ms| self.signal_step_window_ms(ms) <= self.signal_run_elapsed_ms);
        if let (true, Some(ms)) = (next_fits, next) {
            self.signal_column_ms = ms;
        } else {
            self.signal_fit_to_run = true;
        }
        self.signal_cursor_col = None;
    }

    /// `←→` (§4): moves the scrub cursor one column at a time, turning
    /// follow off -- the first press off Now seeds from `signal_
    /// drawn_col` (wherever the trace actually drew its own cursor
    /// last, the shared selection's own column included, issue #704
    /// rule 2), never from Now directly, or the first press would
    /// jump the cursor there instead of moving it one column from
    /// wherever it already is. #734: that column
    /// is only honoured when the latest draw's own window still
    /// shows it (`signal_window_start`) -- a stale selection the
    /// window has long since scrolled past seeds from Now instead,
    /// never teleporting the window back to it.
    pub fn signal_scrub(&mut self, delta: i64) {
        let now = self.signal_now_col.unwrap_or(0);
        let drawn_in_window = self.signal_drawn_col.filter(|&c| {
            self.signal_window_start
                .map(|start| c >= start)
                .unwrap_or(true)
        });
        let current = self.signal_cursor_col.or(drawn_in_window).unwrap_or(now) as i64;
        self.signal_cursor_col = Some(current.saturating_add(delta).clamp(0, now as i64) as usize);
    }

    /// `n` (§4), and `End`: the cursor returns to Now.
    pub fn signal_now(&mut self) {
        self.signal_cursor_col = None;
    }

    /// `Home` (issue #862): the cursor moves to the run's own start.
    pub fn signal_home(&mut self) {
        self.signal_cursor_col = Some(0);
    }

    /// ←→'s own step on the Flow rail (issue #691): one station's
    /// worth of characters -- `tui::draw_flow` clamps the real value
    /// against the rail's own width, the only place that knows it.
    const FLOW_SCROLL_STEP: usize = 10;

    /// What following selects, as `↑↓` know it: on the timeline, the
    /// call that stands for a followed lane.
    fn followed_on_the_flow(&self) -> Option<&str> {
        let row = self.flow_followed_row.as_deref()?;
        Some(self.flow_followed_call.as_deref().unwrap_or(row))
    }

    /// ↑↓ on the Flow screen: moves the selection over the rows
    /// opened below the track (`self.flow_opened_rows`, refreshed
    /// every redraw against the level the rail just drew) -- never a
    /// pass or branch the rail doesn't show at this level. While
    /// following it starts from the followed row, the one the Selected
    /// pane shows.
    pub fn flow_select_lane(&mut self, delta: i32) {
        if self.flow_opened_rows.is_empty() {
            return;
        }
        let from = self
            .followed_on_the_flow()
            .filter(|_| self.follow)
            .or(self.selected_path.as_deref());
        let idx = from.and_then(|p| self.flow_opened_rows.iter().position(|q| q.as_str() == p));
        let next = match idx {
            Some(i) => (i as i32 + delta).clamp(0, self.flow_opened_rows.len() as i32 - 1) as usize,
            None if delta >= 0 => 0,
            None => self.flow_opened_rows.len() - 1,
        };
        self.select_tree_path(Some(self.flow_opened_rows[next].clone()));
        self.follow = self.lands_back_on_the_followed_row();
        self.flow_land_back_armed = true;
    }

    /// `←→` on the Flow screen with follow off or the run ended:
    /// moves over the level's own stations, in plan order
    /// (`self.flow_phase_stations`, refreshed every redraw against
    /// the level the rail just drew) -- a plain station, a decision
    /// (named or inferred) or a parallel section's own host are all
    /// stations here, never one of the rows opened below, which `↑↓`
    /// alone reaches.
    pub fn flow_select_station(&mut self, delta: i32) {
        if self.flow_phase_stations.is_empty() {
            return;
        }
        let idx = self.selected_path.as_deref().and_then(|p| {
            self.flow_phase_stations
                .iter()
                .position(|q| q.as_str() == p)
        });
        let next = match idx {
            Some(i) => {
                (i as i32 + delta).clamp(0, self.flow_phase_stations.len() as i32 - 1) as usize
            }
            None if delta >= 0 => 0,
            None => self.flow_phase_stations.len() - 1,
        };
        self.select_tree_path(Some(self.flow_phase_stations[next].clone()));
        self.follow = false;
        self.flow_land_back_armed = false;
    }

    /// `[`/`]` on the full-screen step (issue #704 rule 4): the
    /// previous/next effect in plan order, skipping a row that has
    /// not started -- over `self.flow_rows` (`render::RenderState::
    /// unfolded_rows`, refreshed every tick regardless of which
    /// screen is on display, so every effect the run plans is here,
    /// not just whichever screen opened the full-screen view).
    pub fn fullscreen_step(&mut self, delta: i32) {
        use oscilloscope_core::model::StatusKind;
        use oscilloscope_core::render::RowKind;
        let candidates: Vec<&str> = self
            .flow_rows
            .iter()
            .filter(|r| {
                !matches!(
                    r.kind,
                    RowKind::Root | RowKind::Pass | RowKind::QuickSteps | RowKind::Report
                )
            })
            .filter(|r| !matches!(r.status.kind, StatusKind::Pending | StatusKind::Skipped))
            .map(|r| r.path.as_str())
            .collect();
        if candidates.is_empty() {
            return;
        }
        let idx = self
            .selected_path
            .as_deref()
            .and_then(|p| candidates.iter().position(|q| *q == p));
        let next = match idx {
            Some(i) => (i as i32 + delta).clamp(0, candidates.len() as i32 - 1) as usize,
            None if delta >= 0 => 0,
            None => candidates.len() - 1,
        };
        self.select_tree_path(Some(candidates[next].to_string()));
        // Issue #704 rule 4: like every other way of moving the
        // shared selection, `[`/`]` turns follow off -- otherwise a
        // live run's own next tick (`main.rs`'s own follow update)
        // reverts the step before it is ever seen, and on the Flow,
        // `default_follow_path` keeps showing instead regardless of
        // where `[`/`]` just stepped to.
        self.follow = false;
        // Issue #901: the same clear `flow_select_station`,
        // `flow_pass_prev` and `flow_pass_next` already do -- without
        // it, a later `↑`/`↓` on the Flow can still land back on the
        // followed row and arm `follow` again, even though `[`/`]`
        // just turned it off here.
        self.flow_land_back_armed = false;
    }

    /// The orchestration pane's own selection, resetting the details
    /// pane back to its top whenever it actually changes (issue
    /// #527: "returns to the top whenever the selected row changes")
    /// — every caller that moves `selected_path`, including follow's
    /// own target update in `main.rs`, goes through this rather than
    /// setting the field directly.
    pub fn select_tree_path(&mut self, path: Option<String>) {
        if self.selected_path != path {
            self.selected_path = path;
            self.details_scroll = 0;
            self.tape_detail_bottom = usize::MAX;
            self.details_source = Pane::Tree;
            // Issue #704 rule 2: the selection moved by some route
            // other than the Signal's own scrub (which writes the
            // selection back through `select_tree_path_from_scrub`
            // below, never this one) -- a stale scrub column must
            // not keep overriding it on the next redraw, so this is
            // the one place every other mover shares to drop it.
            self.signal_cursor_col = None;
        }
    }

    /// The Signal's own scrub (`tui::draw_signal`) writing the shared
    /// selection back to whatever step the cursor actually landed on
    /// -- like `select_tree_path`, but it must never clear `signal_
    /// cursor_col` itself, the very thing that is driving this call.
    pub(crate) fn select_tree_path_from_scrub(&mut self, path: Option<String>) {
        if self.selected_path != path {
            self.selected_path = path;
            self.details_scroll = 0;
            self.tape_detail_bottom = usize::MAX;
            self.details_source = Pane::Tree;
        }
    }

    /// Moves the orchestration pane's selection the way follow, folding
    /// and the first selection of a run do: like `select_tree_path`,
    /// but it never takes the details pane away from a state-pane
    /// selection being read (#610). The details pane switches source
    /// only when the user moves a selection; its scroll resets here
    /// only when it was already showing the tree's selection.
    pub fn select_tree_path_keeping_details(&mut self, path: Option<String>) {
        if self.selected_path != path {
            self.selected_path = path;
            if self.details_source == Pane::Tree {
                self.details_scroll = 0;
                self.tape_detail_bottom = usize::MAX;
            }
            // Same reasoning as `select_tree_path`'s own: follow's
            // own target update (`main.rs`) and `tape_select_run_
            // end_once` both move the selection through here, and a
            // stale scrub column must give way to either.
            self.signal_cursor_col = None;
        }
    }

    /// `rows` is the already-visible list this frame drew (collapsed
    /// subtrees and the errors-only/filter views already applied,
    /// `visible_rows` below) — navigation and collapse/expand act on
    /// exactly what the user can see, in the order they see it.
    /// `has_prompt_sent` is whether the currently selected row's own
    /// details carry a `prompt_sent`: `v` opens that first when
    /// there is one, since it's usually the more useful of the two
    /// to read in full, and the value otherwise.
    /// `store` is the Store screen as last built, `None` on every
    /// other screen. It is one frame stale at worst, the same way
    /// `rows`/`state_rows` are.
    pub fn handle_key(
        &mut self,
        key: KeyEvent,
        rows: &[&Row],
        state_rows: &[&StateRow],
        running: bool,
        has_prompt_sent: bool,
        store: Option<&oscilloscope_core::data_store::DataStoreScreen>,
    ) -> Action {
        // Raw mode turns a real Ctrl-C into `Char('c')`
        // with the CONTROL modifier, not a distinct key code — caught
        // here, before any dialog gets a look at it, so it's never
        // merely a dismiss (the `Dialog::Help`/`FullValue` arms below
        // close on *any* key) or, worse, the very thing that opens or
        // confirms the plain `c`/`q` confirm dialog instead of
        // cancelling at once.
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.dialog = Dialog::None;
            return Action::CtrlC;
        }
        match &mut self.dialog {
            Dialog::ConfirmCancel { quit_after } => {
                let quit_after = *quit_after;
                match key.code {
                    KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                        self.dialog = Dialog::None;
                        if quit_after && self.is_watch {
                            // Watch owns no engine to cancel; this
                            // confirm only ever guarded a plain quit.
                            Action::Quit
                        } else {
                            if quit_after {
                                self.quit_when_finished = true;
                            }
                            Action::Cancel
                        }
                    }
                    _ => {
                        self.dialog = Dialog::None;
                        Action::None
                    }
                }
            }
            // Issue #714: `T` still cycles the theme with Help
            // open -- every other key dismisses it, same as every
            // other overlay, but `T` on every other screen leaves
            // whatever's open where it is, and Help overlaying one
            // screen's own keys is no different.
            Dialog::Help if key.code == KeyCode::Char('T') => Action::CycleTheme,
            // Issue #738: `←`/`→` move the Help overlay to its
            // previous/next page rather than closing it -- harmless
            // on a screen whose own Keys and Key both fit one page
            // together, which draws the same content wherever this
            // counter lands.
            Dialog::Help if key.code == KeyCode::Left => {
                self.help_page = self.help_page.wrapping_sub(1);
                Action::None
            }
            Dialog::Help if key.code == KeyCode::Right => {
                self.help_page = self.help_page.wrapping_add(1);
                Action::None
            }
            Dialog::Help => {
                self.dialog = Dialog::None;
                Action::None
            }
            // `v` again, while this overlay is already
            // open, cycles between the prompt and the value instead
            // of closing it — any other key still closes it, same as
            // every other overlay.
            Dialog::FullValue(field) => {
                if key.code == KeyCode::Char('v') {
                    *field = match field {
                        FullValueField::Value => FullValueField::PromptSent,
                        FullValueField::PromptSent => FullValueField::Value,
                    };
                } else {
                    self.dialog = Dialog::None;
                }
                Action::None
            }
            Dialog::FilterInput(buf) => {
                match key.code {
                    KeyCode::Enter => {
                        let text = buf.clone();
                        let text = Some(text).filter(|t| !t.is_empty());
                        if self.screen == Screen::Store {
                            self.store_search = text.map(StoreSearch::new);
                        } else {
                            self.filter = text;
                        }
                        self.dialog = Dialog::None;
                    }
                    KeyCode::Esc => {
                        self.dialog = Dialog::None;
                    }
                    KeyCode::Backspace => {
                        buf.pop();
                    }
                    KeyCode::Char(c) => {
                        buf.push(c);
                    }
                    _ => {}
                }
                Action::None
            }
            Dialog::None => {
                self.handle_key_normal(key, rows, state_rows, running, has_prompt_sent, store)
            }
        }
    }

    fn handle_key_normal(
        &mut self,
        key: KeyEvent,
        rows: &[&Row],
        state_rows: &[&StateRow],
        running: bool,
        has_prompt_sent: bool,
        store: Option<&oscilloscope_core::data_store::DataStoreScreen>,
    ) -> Action {
        // Issue #704 rule 4: while the full-screen step is open, its
        // own keys take over first, before any screen's own bindings
        // below (including the Store's own list and value keys just
        // below) -- `[`/`]` step to the previous/next effect in plan
        // order (skipping rows that have not started), ↑↓/PgUp/PgDn/
        // Home/End scroll its content, `esc` closes it. `0`-`3`, `?`,
        // `c`/`q` and Ctrl-C still fall through to the match below
        // unchanged, so switching screens or quitting still works.
        if self.tape_fullscreen_step {
            match key.code {
                KeyCode::Esc => {
                    self.tape_fullscreen_step = false;
                    return Action::None;
                }
                // Issue #704 rule 4: `enter` on a pass opens it --
                // the pass whose own line in the Loop section is at
                // or just below the current scroll position, or the
                // last one once scrolled past all of them. Consumed
                // here only when the open step's own detail is
                // actually a loop's; any other `enter` falls through
                // unchanged to the per-screen toggle below, which
                // closes the full-screen view.
                KeyCode::Enter if !self.loop_pass_line_paths.is_empty() => {
                    let target = self
                        .loop_pass_line_paths
                        .iter()
                        .find(|(line, _)| *line >= self.details_scroll)
                        .or_else(|| self.loop_pass_line_paths.last())
                        .map(|(_, path)| path.clone());
                    if let Some(target) = target {
                        self.select_tree_path(Some(target));
                        self.details_scroll = 0;
                    }
                    return Action::None;
                }
                KeyCode::Char('[') => {
                    self.fullscreen_step(-1);
                    return Action::None;
                }
                KeyCode::Char(']') => {
                    self.fullscreen_step(1);
                    return Action::None;
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    self.scroll_details(-1);
                    return Action::None;
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.scroll_details(1);
                    return Action::None;
                }
                KeyCode::PageUp => {
                    let page = self.details_viewport.max(1) as i32;
                    self.scroll_details(-page);
                    return Action::None;
                }
                KeyCode::PageDown => {
                    let page = self.details_viewport.max(1) as i32;
                    self.scroll_details(page);
                    return Action::None;
                }
                KeyCode::Home | KeyCode::Char('g') => {
                    self.details_scroll = 0;
                    return Action::None;
                }
                KeyCode::End | KeyCode::Char('G') => {
                    self.details_scroll = usize::MAX;
                    return Action::None;
                }
                _ => {}
            }
        }
        // The Store screen's own keys (`handle_store_key`) take over
        // first, before any of the generic panes' own bindings below
        // -- `0`-`3` (screen switching), `?`, `c`/`q` and Ctrl-C still
        // fall through to the match below unchanged.
        if let (Screen::Store, Some(store)) = (self.screen, store) {
            if let Some(action) = self.handle_store_key(key, store) {
                return action;
            }
        }
        // Issue #716: `esc` with the Tape's own detail pane focused
        // returns focus to the list -- it never leaves the screen,
        // checked here (before the Select-return guard just below)
        // so a run also opened from Select doesn't jump there
        // instead while the pane still has focus.
        if key.code == KeyCode::Esc && self.screen == Screen::Tape && self.pane == Pane::Details {
            self.pane = Pane::Tree;
            return Action::None;
        }
        // Issue #698 (§2.5): `esc` on a run opened from the Select
        // screen returns there, before any of this screen's own
        // bindings below -- checked here rather than added as a
        // `KeyCode::Esc` arm further down, since every screen's own
        // Store/Flow/Signal guards above a plain match arm would
        // otherwise need to repeat the same `opened_from_select`
        // check themselves.
        if key.code == KeyCode::Esc && self.opened_from_select {
            return Action::BackToSelect;
        }
        match key.code {
            // Issue #716: `Tab` moves focus between the Tape's own
            // list and its detail pane; `esc` above, or `Tab` again
            // here, gives it back -- guarded against the full-screen
            // step (its own key block above already returned for
            // every key it binds, but an unbound one like `Tab`
            // falls through to this match unless stopped here too)
            // and against every other screen, which has no such
            // toggle of its own. A no-op below 100 columns, where
            // `draw_tape` never draws the detail pane at all.
            KeyCode::Tab
                if self.screen == Screen::Tape
                    && !self.tape_fullscreen_step
                    && self.tape_detail_visible =>
            {
                self.pane = match self.pane {
                    Pane::Details => Pane::Tree,
                    _ => Pane::Details,
                };
            }
            // DESIGN.md §6.3/issue #527: every one of these moves (or
            // scrolls) whichever pane currently has focus — the
            // orchestration pane's own selection when `Pane::Tree`,
            // turning follow off (a manual move always does); the
            // state pane's own, independent selection when
            // `Pane::State`; the details pane's own scroll position
            // when `Pane::Details`.
            // Issue #691 (design v1 part 3, §4): ↑↓ select a lane
            // (a loop's own pass) on the Flow screen, over every
            // `RowKind::Pass` the run has, in plan order -- never
            // `move_or_scroll`'s own tree-shaped walk, which the
            // rail replaces entirely.
            KeyCode::Up | KeyCode::Char('k') if self.screen == Screen::Flow => {
                self.flow_select_lane(-1)
            }
            KeyCode::Down | KeyCode::Char('j') if self.screen == Screen::Flow => {
                self.flow_select_lane(1)
            }
            // PageUp/PageDown/Home/End/g/G have no tree to page or
            // jump through on the Flow screen (the rail replaces it
            // entirely) -- a no-op there, never `move_or_scroll`'s
            // or `jump`'s own tree-shaped walk, and never touching
            // follow either.
            KeyCode::PageUp | KeyCode::PageDown | KeyCode::Home | KeyCode::End
                if self.screen == Screen::Flow => {}
            KeyCode::Char('g') | KeyCode::Char('G') if self.screen == Screen::Flow => {}
            KeyCode::Up | KeyCode::Char('k') => self.move_or_scroll(rows, state_rows, -1),
            KeyCode::Down | KeyCode::Char('j') => self.move_or_scroll(rows, state_rows, 1),
            KeyCode::PageUp => {
                let page = self.page_size() as i32;
                self.move_or_scroll(rows, state_rows, -page);
            }
            KeyCode::PageDown => {
                let page = self.page_size() as i32;
                self.move_or_scroll(rows, state_rows, page);
            }
            // Issue #862: on the Signal screen, `Home` moves the
            // scrub cursor to the run's own start and `End` returns
            // it to Now, ahead of the Tape list's own `Home`/`End`
            // (and `g`/`G`) below, which never apply there.
            KeyCode::Home if self.screen == Screen::Signal => self.signal_home(),
            KeyCode::End if self.screen == Screen::Signal => self.signal_now(),
            KeyCode::Home | KeyCode::Char('g') => self.jump(rows, state_rows, true),
            KeyCode::End | KeyCode::Char('G') => self.jump(rows, state_rows, false),
            // Issue #688 (design v1 part 2, §4): ←→ scrub the Signal's
            // own cursor, `+`/`-` zoom its column width, `n` returns
            // the cursor to Now.
            KeyCode::Left if self.screen == Screen::Signal => self.signal_scrub(-1),
            KeyCode::Right if self.screen == Screen::Signal => self.signal_scrub(1),
            KeyCode::Char('n') if self.screen == Screen::Signal => self.signal_now(),
            KeyCode::Char('+') if self.screen == Screen::Signal => self.signal_zoom_in(),
            KeyCode::Char('-') if self.screen == Screen::Signal => self.signal_zoom_out(),
            // Issue #691 (design v1 part 3, §4): ←→ scroll the rail
            // while actually following a live run, turning follow
            // off -- `tui::draw_flow` is the only thing that knows
            // the rail's own real width, so it (not this key
            // handler) turns follow back on once a manual scroll
            // lands Now back in view, the same way the Tape's own
            // selection rule already does.
            KeyCode::Left if self.screen == Screen::Flow && self.follow && running => {
                self.flow_scroll = self.flow_scroll.saturating_sub(Self::FLOW_SCROLL_STEP);
                self.follow = false;
                self.flow_manual_scroll = true;
            }
            KeyCode::Right if self.screen == Screen::Flow && self.follow && running => {
                self.flow_scroll = self.flow_scroll.saturating_add(Self::FLOW_SCROLL_STEP);
                self.follow = false;
                self.flow_manual_scroll = true;
            }
            // Issue #704 rule 3: with follow off, or after the run,
            // ←→ instead move the selection between the selected
            // lane's own stations, in plan order.
            KeyCode::Left if self.screen == Screen::Flow => self.flow_select_station(-1),
            KeyCode::Right if self.screen == Screen::Flow => self.flow_select_station(1),
            // Issue #691: ⏎ opens the selected station or pass
            // full-screen, the same toggle the Tape and Signal
            // already share -- only while something actually is
            // selected (`flow_has_selection`, the same guard Signal's
            // own `signal_has_step` is), or it would arm with
            // nothing to open yet and spring open later, unasked.
            // Issue #857: ⏎ on a quick-steps summary row on the
            // Tape opens the group it folds, in place -- checked
            // ahead of the Tape's own plain ⏎ just below, which would
            // otherwise always win first and open it full-screen
            // instead (`RowKind::QuickSteps` is only ever a Tape row;
            // this never fires on another screen's own selection).
            KeyCode::Enter
                if self.screen == Screen::Tape
                    && self.pane == Pane::Tree
                    && self.selected_path.as_deref().is_some_and(|path| {
                        rows.iter().any(|r| {
                            r.path == path
                                && r.kind == oscilloscope_core::render::RowKind::QuickSteps
                        })
                    }) =>
            {
                if let Some(path) = self.selected_path.clone() {
                    self.tape_expanded_quick_steps.insert(path);
                }
            }
            // Issue #863: `enter` on a container phase or a lane
            // shows that container's own level -- checked ahead
            // of the plain full-screen toggle just below, which still
            // wins on a step, a decision or a parallel section's own
            // host (`flow_enter_target` is `None` there).
            KeyCode::Enter if self.screen == Screen::Flow && self.flow_enter_target.is_some() => {
                self.flow_level = self.flow_enter_target.clone();
                self.select_tree_path(None);
                self.follow = false;
                self.flow_land_back_armed = false;
            }
            // Issue #863: `esc` goes one level out, selecting the
            // station or lane the rail was entered from -- the run's
            // own level keeps whatever `esc` already does elsewhere
            // (`flow_exit_target` is `None` there, so this arm never
            // fires and the generic handling below is unaffected). The
            // land-back rule is for `↑↓` alone: landing on a running
            // lane this way must never turn `follow` back on by itself.
            KeyCode::Esc if self.screen == Screen::Flow && self.flow_exit_target.is_some() => {
                if let Some((level, select)) = self.flow_exit_target.clone() {
                    self.flow_level = Some(level);
                    self.select_tree_path(Some(select));
                    self.follow = false;
                    self.flow_land_back_armed = false;
                }
            }
            // Issue #863: `[`/`]` walk a sequential loop's own
            // passes at the current level -- a no-op off one, or at
            // either end with nowhere further to go
            // (`flow_pass_prev`/`_next` are `None` there).
            KeyCode::Char('[') if self.screen == Screen::Flow && self.flow_pass_prev.is_some() => {
                self.flow_level = self.flow_pass_prev.clone();
                self.select_tree_path(None);
                self.follow = false;
                self.flow_land_back_armed = false;
            }
            KeyCode::Char(']') if self.screen == Screen::Flow && self.flow_pass_next.is_some() => {
                self.flow_level = self.flow_pass_next.clone();
                self.select_tree_path(None);
                self.follow = false;
                self.flow_land_back_armed = false;
            }
            KeyCode::Enter if self.screen == Screen::Flow && self.flow_has_selection => {
                self.tape_fullscreen_step = !self.tape_fullscreen_step;
            }
            // Issue #678 (design v1 §4): ⏎ on the Tape, or on Signal,
            // opens the selected row's own step full-screen -- `esc`
            // or ⏎ again returns to the list. Signal only toggles
            // this on while there's actually a step under the
            // cursor to show (`signal_has_step`, the latest redraw's
            // own answer) -- otherwise the toggle would stay armed
            // with nothing to open yet, and spring the full-screen
            // view open later, unasked, the moment a step appears.
            KeyCode::Enter if self.screen == Screen::Tape => {
                let phase = (self.selected_path.clone())
                    .filter(|p| !self.tape_fullscreen_step && self.tape_phases.contains(p));
                match phase {
                    Some(phase) if self.tape_opened.remove(&phase) => {}
                    Some(phase) => {
                        self.tape_opened.insert(phase);
                    }
                    None => self.tape_fullscreen_step = !self.tape_fullscreen_step,
                }
            }
            KeyCode::Enter if self.screen == Screen::Signal && self.signal_has_step => {
                self.tape_fullscreen_step = !self.tape_fullscreen_step;
            }
            // Issue #535: the state pane collapses/expands with the
            // same two keys, on its own independent collapsed set.
            KeyCode::Left if self.pane == Pane::State => {
                if let Some(path) = &self.state_selected_path {
                    self.state_collapsed.insert(path.clone());
                }
            }
            KeyCode::Right if self.pane == Pane::State => {
                if let Some(path) = &self.state_selected_path {
                    self.state_collapsed.remove(path);
                }
            }
            // Issue #626, #632, #650: `0`-`3` all switch screens now.
            // Selection, follow, folding, filters and collapsed rows
            // are all outside `App::screen`, so none of them reset
            // here.
            KeyCode::Char(c @ '0'..='3') => {
                if let Some(screen) = Screen::from_key(c) {
                    // The Tape's and Signal's own ⏎ toggle is shared
                    // state, not per-screen -- without this, opening
                    // it on one and switching screens opens the
                    // other's full-screen view too.
                    if screen != self.screen {
                        self.tape_fullscreen_step = false;
                        // Issue #704 rule 4: the detail pane's own
                        // scroll is shared state too (the Tape's
                        // normal pane, the Flow's Selected pane, the
                        // Signal's and Store's own full-screen step)
                        // -- without this, a scroll left over from
                        // one screen's own pane shows up, mid-
                        // scroll, in whichever unrelated pane the
                        // next screen draws.
                        self.details_scroll = 0;
                        // Issue #716: the Tape's own
                        // detail-pane focus is per-screen, unlike
                        // the scroll above -- it never follows the
                        // selection to a screen with no such toggle
                        // of its own.
                        self.pane = Pane::Tree;
                    }
                    self.screen = screen;
                }
            }
            // Issue #678: `T` cycles the theme; `t` is the Tape's token
            // column and the Flow's timeline. `p` below is a no-op on
            // every other screen.
            KeyCode::Char('T') => return Action::CycleTheme,
            KeyCode::Char('t') if self.screen == Screen::Tape => {
                self.tape_tokens_view = !self.tape_tokens_view;
            }
            // Issue #941: `t` switches between the Flow's stations and
            // its timeline. Each scrolls by cells of its own rows.
            KeyCode::Char('t') if self.screen == Screen::Flow => {
                self.flow_timeline = !self.flow_timeline;
                self.flow_scroll = 0;
            }
            KeyCode::Char('p') if self.screen == Screen::Tape => {
                self.tape_previews_on = !self.tape_previews_on;
            }
            // Issue #704 rule 4: `m` unfolds the selected step's own
            // Meta section -- the same key on every screen, since
            // there is only one selection to unfold it for.
            KeyCode::Char('m') => self.step_meta_unfolded = !self.step_meta_unfolded,
            KeyCode::Char('f') => self.follow = !self.follow,
            // `e`/`/` act on the orchestration tree's rows, which the
            // Store's list isn't made of.
            KeyCode::Char('e') if self.screen != Screen::Store => {
                self.errors_only = !self.errors_only;
            }
            KeyCode::Char('/') => {
                self.dialog = Dialog::FilterInput(self.filter.clone().unwrap_or_default());
            }
            // Gone from the Tape the same way `z` is above -- its own
            // detail pane already shows the prompt and reply in full
            // -- and from the Flow and Store screens too.
            KeyCode::Char('v')
                if self.screen != Screen::Tape
                    && self.screen != Screen::Flow
                    && self.screen != Screen::Store =>
            {
                self.dialog = Dialog::FullValue(if has_prompt_sent {
                    FullValueField::PromptSent
                } else {
                    FullValueField::Value
                });
            }
            KeyCode::Char('?') => {
                self.dialog = Dialog::Help;
                self.help_page = HelpPage::default();
            }
            KeyCode::Char('c') => {
                if running {
                    self.dialog = Dialog::ConfirmCancel { quit_after: false };
                }
            }
            KeyCode::Char('q') => {
                if running && !self.is_watch {
                    self.dialog = Dialog::ConfirmCancel { quit_after: true };
                } else {
                    return Action::Quit;
                }
            }
            _ => {}
        }
        Action::None
    }

    /// `PgUp`/`PgDn`'s own page size (issue #527): whichever pane
    /// currently has focus, from the interior height `tui::draw` last
    /// rendered it into (one frame stale at worst — a resize always
    /// forces a redraw before the next key lands).
    fn page_size(&self) -> usize {
        match self.pane {
            Pane::Tree => self.tree_viewport.max(1),
            Pane::State => self.state_viewport.max(1),
            Pane::Details => self.details_viewport.max(1),
        }
    }

    /// What the Store lists, and where its cursor is.
    pub fn store_view(&self) -> oscilloscope_core::data_store::StoreView<'_> {
        let search = self.store_search.as_ref();
        oscilloscope_core::data_store::StoreView {
            selected: self.selected_path.as_deref(),
            follow: self.follow,
            by_hand: Some(search.map_or(&self.store_groups, |s| &s.groups)),
            search: search.map(|s| s.text.as_str()),
        }
    }

    /// Turns following off with the cursor left on what the Store
    /// shows, which is the newest value and not `selected_path`.
    fn stop_following_on_the_store(
        &mut self,
        screen: &oscilloscope_core::data_store::DataStoreScreen,
    ) {
        if let (true, Some(entry)) = (self.follow, &screen.selected) {
            self.select_tree_path(Some(entry.path.clone()));
        }
        self.follow = false;
    }

    /// The Store screen's own keys (issue #956), tried before any of
    /// the generic panes' own bindings; `None` for a key it has no use
    /// for, which `handle_key_normal`'s own match below then reads.
    fn handle_store_key(
        &mut self,
        key: KeyEvent,
        screen: &oscilloscope_core::data_store::DataStoreScreen,
    ) -> Option<Action> {
        if key.code == KeyCode::Char('f') {
            if self.follow {
                self.stop_following_on_the_store(screen);
            } else {
                self.follow = true;
            }
            return Some(Action::None);
        }
        if self.tape_fullscreen_step {
            if key.code == KeyCode::Enter {
                self.tape_fullscreen_step = false;
                return Some(Action::None);
            }
            return None;
        }
        let page = |height: usize| height.saturating_sub(1).max(1) as isize;
        if key.code == KeyCode::Char('y') {
            let list = screen.list(self.store_drawn.fold)?;
            let reference = screen.entry(list)?.reference.clone()?;
            return Some(Action::Copy(reference));
        }
        if let Some(scroll) = self.store_value_scroll {
            let page = page(self.store_drawn.value_height);
            let max = self.store_drawn.value_max_scroll.unwrap_or(0);
            self.store_value_scroll = match key.code {
                KeyCode::Tab | KeyCode::Esc => None,
                code => Some(match vertical_move(code, page)? {
                    Move::By(by) => scroll.saturating_add_signed(by).min(max),
                    Move::First => 0,
                    Move::Last => max,
                }),
            };
            return Some(Action::None);
        }
        match key.code {
            KeyCode::Char('/') => {
                let text = self.store_search.as_ref().map(|s| s.text.clone());
                self.dialog = Dialog::FilterInput(text.unwrap_or_default());
            }
            KeyCode::Esc if self.store_search.is_some() => self.store_search = None,
            KeyCode::Enter => {
                let list = screen.list(self.store_drawn.fold)?;
                let row = list.cursor.and_then(|at| list.rows.get(at));
                match row.map(|row| (&row.path, row.open)) {
                    Some((Some(path), Some(open))) => {
                        match &mut self.store_search {
                            Some(search) => search.groups.insert(path.clone(), !open),
                            None => self.store_groups.insert(path.clone(), !open),
                        };
                    }
                    // The step, and below the value, stays the one
                    // being read, whatever is stored meanwhile.
                    _ if screen.step.is_some() => {
                        self.stop_following_on_the_store(screen);
                        self.tape_fullscreen_step = true;
                    }
                    _ => {}
                }
            }
            KeyCode::Tab => {
                if self.store_drawn.value_max_scroll.is_some() {
                    self.stop_following_on_the_store(screen);
                    self.store_value_scroll = Some(0);
                }
            }
            code => {
                let to = vertical_move(code, page(self.store_drawn.list_height))?;
                let list = screen.list(self.store_drawn.fold)?;
                let rows: Vec<(usize, &String)> = list
                    .rows
                    .iter()
                    .enumerate()
                    .filter_map(|(at, row)| Some((at, row.path.as_ref()?)))
                    .collect();
                let last = rows.len().checked_sub(1)?;
                let cursor = rows
                    .iter()
                    .position(|(at, _)| Some(*at) == list.cursor)
                    .unwrap_or(0);
                let next = match to {
                    Move::By(by) => cursor.saturating_add_signed(by).min(last),
                    Move::First => 0,
                    Move::Last => last,
                };
                self.select_tree_path(Some(rows[next].1.clone()));
                self.follow = false;
            }
        }
        Some(Action::None)
    }

    /// Issue #678's own addition for the Tape: a manual move turns
    /// follow off (the shared Overview's own plain rule, kept for
    /// every other screen) unless it lands the selection right back
    /// on the row follow would itself have picked -- `↑↓` past the
    /// Now band and back, say, restores it on its own rather than
    /// needing `f`.
    pub(crate) fn lands_back_on_the_followed_row(&self) -> bool {
        match self.screen {
            Screen::Tape => {
                self.tape_followed_row.is_some() && self.tape_followed_row == self.selected_path
            }
            Screen::Flow => {
                let followed = self.followed_on_the_flow();
                followed.is_some() && followed == self.selected_path.as_deref()
            }
            _ => false,
        }
    }

    fn move_or_scroll(&mut self, rows: &[&Row], state_rows: &[&StateRow], delta: i32) {
        match self.pane {
            Pane::Tree => {
                self.move_tree_selection(rows, delta);
                self.follow = self.lands_back_on_the_followed_row();
            }
            Pane::State => self.move_state_selection(state_rows, delta),
            Pane::Details => self.scroll_details(delta),
        }
    }

    fn jump(&mut self, rows: &[&Row], state_rows: &[&StateRow], to_first: bool) {
        match self.pane {
            Pane::Tree => {
                if !rows.is_empty() {
                    let target = if to_first {
                        rows[0]
                    } else {
                        rows[rows.len() - 1]
                    };
                    self.select_tree_path(Some(target.path.clone()));
                }
                self.follow = false;
            }
            Pane::State => {
                if !state_rows.is_empty() {
                    let target = if to_first {
                        state_rows[0]
                    } else {
                        state_rows[state_rows.len() - 1]
                    };
                    self.select_state_path(Some(target.path.clone()));
                }
            }
            Pane::Details => {
                self.details_scroll = if to_first { 0 } else { usize::MAX };
            }
        }
    }

    fn scroll_details(&mut self, delta: i32) {
        if delta < 0 {
            self.details_scroll = self.details_scroll.saturating_sub((-delta) as usize);
        } else {
            self.details_scroll = self.details_scroll.saturating_add(delta as usize);
            // `tui::draw` clamps this to the real content length once
            // it knows it; `usize::MAX` (jump-to-end, above) relies on
            // exactly that same clamp.
        }
    }

    fn move_tree_selection(&mut self, rows: &[&Row], delta: i32) {
        if rows.is_empty() {
            return;
        }
        let current = self
            .selected_path
            .as_deref()
            .and_then(|p| rows.iter().position(|r| r.path == p));
        let next = match current {
            Some(idx) => (idx as i32 + delta).clamp(0, rows.len() as i32 - 1) as usize,
            None if delta >= 0 => 0,
            None => rows.len() - 1,
        };
        self.select_tree_path(Some(rows[next].path.clone()));
    }

    /// The state pane's own, independent selection (issue #527):
    /// never touches `selected_path` or `follow`.
    fn move_state_selection(&mut self, rows: &[&StateRow], delta: i32) {
        if rows.is_empty() {
            return;
        }
        let current = self
            .state_selected_path
            .as_deref()
            .and_then(|p| rows.iter().position(|r| r.path == p));
        let next = match current {
            Some(idx) => (idx as i32 + delta).clamp(0, rows.len() as i32 - 1) as usize,
            None if delta >= 0 => 0,
            None => rows.len() - 1,
        };
        self.select_state_path(Some(rows[next].path.clone()));
    }

    /// The state pane's own selection, resetting the details pane
    /// back to its top and marking it as what `Details` should now
    /// show (#610) whenever it actually changes -- the same rule
    /// `select_tree_path` already applies for the orchestration
    /// pane's own selection.
    fn select_state_path(&mut self, path: Option<String>) {
        if self.state_selected_path != path {
            self.state_selected_path = path;
            self.details_scroll = 0;
            self.details_source = Pane::State;
        }
    }

    /// `f`'s own target (§6.3): the innermost row osi considers
    /// "happening right now" — a strict `Running` leaf over a
    /// `LikelyRunning`/`RunningOrQueued` guess, and the deepest path
    /// among ties, since a nested running effect is more specific
    /// than its enclosing container. `None` when nothing is running
    /// at all (a pending or finished run) — the caller leaves the
    /// selection exactly where it was then.
    pub fn follow_target(rows: &[Row]) -> Option<&str> {
        use oscilloscope_core::model::StatusKind;

        rows.iter()
            .filter(|r| matches!(r.status.kind, StatusKind::Running))
            .max_by_key(|r| r.depth)
            .or_else(|| {
                rows.iter()
                    .filter(|r| {
                        matches!(
                            r.status.kind,
                            StatusKind::LikelyRunning | StatusKind::RunningOrQueued
                        )
                    })
                    .max_by_key(|r| r.depth)
            })
            .map(|r| r.path.as_str())
    }

    /// [`Self::follow_target`], mapped onto the nearest drawn
    /// ancestor when the target itself is hidden by collapse or the
    /// filter (issue #643's second follow-up): follow must always
    /// land on a row `visible_rows` still draws, or nothing is
    /// highlighted and the next `j`/`k` jumps to the top instead of
    /// moving from where the run actually is. `None` only when
    /// `follow_target` itself is (nothing running), same as before.
    pub fn follow_target_or_nearest_visible(rows: &[Row], app: &App) -> Option<String> {
        let target = Self::follow_target(rows)?;
        // A container has no row on the Tape: the phase it is in does.
        let is_leaf = |path: &str| rows.iter().any(|r| r.path == path && r.kind.is_leaf());
        if app.screen == oscilloscope_core::screens::Screen::Tape && !is_leaf(target) {
            let mut phases = app.tape_row_paths.iter().filter(|p| *p != "prime");
            return phases
                .find(|p| *p == target || oscilloscope_core::level::is_under(p, target))
                .cloned();
        }
        let visible: std::collections::BTreeSet<&str> = visible_rows(rows, app)
            .into_iter()
            .map(|r| r.path.as_str())
            .collect();
        let mut candidate = target;
        loop {
            if visible.contains(candidate) {
                return Some(candidate.to_string());
            }
            match candidate.rsplit_once('.') {
                Some((parent, _)) => candidate = parent,
                None => return None,
            }
        }
    }

    /// Keeps selection and `collapsed` meaningful once folding has
    /// changed what `rows` actually draws (issue #613): if the
    /// selected path (or a `collapsed` entry) is no longer among
    /// `rows` at all -- its own container folded into a breadcrumb
    /// mid-run -- this re-points it to the visible row whose path is
    /// that one, or extends it with `.` (the breadcrumb that
    /// absorbed it).
    pub fn reconcile_folding(&mut self, rows: &[Row]) {
        // Issue #704 rule 4: while the full-screen step is open, the
        // selection is never a row to highlight in this (always
        // folded) list -- it names whichever effect `[`/`]` just
        // landed on, resolved against the unfolded rows regardless
        // of what folds here. Reassigning it to the absorbing row
        // the instant a loop pass's quick-steps fold around it would
        // land the very next `[`/`]` back on the first effect (that
        // row's own `RowKind::QuickSteps` is excluded from `App::
        // fullscreen_step`'s own candidates), undoing the step
        // before it is ever seen.
        // The Tape has rows for the steps of a folded loop.
        let on_tape = self.screen == oscilloscope_core::screens::Screen::Tape;
        if !self.tape_fullscreen_step && !on_tape {
            if let Some(selected) = self.selected_path.clone() {
                if !rows.iter().any(|r| r.path == selected) {
                    if let Some(absorbed) = Self::absorbing_row_path(rows, &selected) {
                        self.select_tree_path_keeping_details(Some(absorbed));
                    }
                }
            }
        }
        let stale: Vec<String> = self
            .collapsed
            .iter()
            .filter(|path| !rows.iter().any(|r| &r.path == *path))
            .cloned()
            .collect();
        for path in stale {
            if let Some(absorbed) = Self::absorbing_row_path(rows, &path) {
                self.collapsed.remove(&path);
                self.collapsed.insert(absorbed);
            }
        }
    }

    fn absorbing_row_path(rows: &[Row], path: &str) -> Option<String> {
        let prefix = format!("{path}.");
        rows.iter()
            .find(|r| r.path == path || r.path.starts_with(&prefix))
            .map(|r| r.path.clone())
    }
}

/// Everything currently visible in the tree pane (DESIGN.md §6.3's
/// `e`/`/`/collapse semantics): a collapsed row's own descendants are
/// dropped, and (independently) errors-only/the filter drop any row
/// that doesn't match *and has no matching descendant* — a failed
/// leaf ten levels deep must still pull every one of its ancestors
/// along, or there'd be nothing to show it under.
pub fn visible_rows<'a>(rows: &'a [Row], app: &App) -> Vec<&'a Row> {
    let keep = |r: &&Row| -> bool {
        if app.errors_only
            && !matches_or_has_match(rows, r, &|row| {
                matches!(
                    row.status.kind,
                    oscilloscope_core::model::StatusKind::Failed
                        | oscilloscope_core::model::StatusKind::FailedHandled
                )
            })
        {
            return false;
        }
        if let Some(filter) = &app.filter {
            let filter = filter.to_lowercase();
            if !matches_or_has_match(rows, r, &|row| {
                row.path.to_lowercase().contains(&filter)
                    || row.label.to_lowercase().contains(&filter)
            }) {
                return false;
            }
        }
        true
    };

    let mut out = Vec::new();
    // A trailing `.` so collapsing `prime.fetch` doesn't
    // also hide an unrelated sibling that merely shares its prefix,
    // like `prime.fetch_all` — `starts_with` alone can't tell "is a
    // descendant of" from "happens to start with the same letters".
    let mut hidden_prefix: Option<String> = None;
    for row in rows {
        if let Some(prefix) = &hidden_prefix {
            if row.path.starts_with(prefix.as_str()) {
                continue;
            }
            hidden_prefix = None;
        }
        if app.collapsed.contains(&row.path) {
            hidden_prefix = Some(format!("{}.", row.path));
        }
        if !keep(&row) {
            continue;
        }
        out.push(row);
    }
    out
}

/// The rows `↑↓` move over on the Tape: those its list last drew.
pub fn visible_rows_for_tape(app: &App) -> Vec<Row> {
    let row = |path: &String| Row {
        path: path.clone(),
        depth: 0,
        label: String::new(),
        kind: oscilloscope_core::render::RowKind::Unknown,
        status: oscilloscope_core::model::RowStatus {
            kind: oscilloscope_core::model::StatusKind::Done,
            skip_reason: None,
            retrying: false,
        },
        duration_s: None,
        loop_progress: None,
        dim: None,
        has_children: false,
    };
    app.tape_row_paths.iter().map(row).collect()
}

/// The first step or phase of the record, in the order they started,
/// that the text of `/` is in (issue #872). A step without a row gets
/// one when it is selected.
pub fn tape_row_matching_filter(
    screen: &oscilloscope_core::screens::TapeScreen,
    filter: &str,
) -> Option<String> {
    let filter = filter.to_lowercase();
    let holds = |path: &str, name: &str| {
        path.to_lowercase().contains(&filter) || name.to_lowercase().contains(&filter)
    };
    let step = |s: &oscilloscope_core::record::RecordStep| {
        holds(&s.path, &format!("{} › {}", s.lanes.join(" › "), s.name)).then(|| s.path.clone())
    };
    let in_phase = |p: &oscilloscope_core::record::RecordPhase| {
        let of_steps = p.steps.iter().find_map(step);
        of_steps.or_else(|| holds(&p.path, &p.name).then(|| p.path.clone()))
    };
    let record = &screen.record;
    let started = record.phases.iter().find_map(in_phase);
    started.or_else(|| record.now.iter().find_map(step))
}

fn matches_or_has_match(rows: &[Row], row: &Row, pred: &dyn Fn(&Row) -> bool) -> bool {
    if pred(row) {
        return true;
    }
    let prefix = format!("{}.", row.path);
    rows.iter().any(|r| r.path.starts_with(&prefix) && pred(r))
}

/// The Select screen's own key/cursor state (issue #698, §2.5/§4):
/// `cursor` indexes `Row::All` + every running row when something's
/// running, or [`oscilloscope_core::select::RecentRow`] otherwise --
/// the same index space [`crate::main`]'s own loop already built the
/// two lists in, never mixed across a refresh that switches between
/// them. Pure: [`Self::handle_key`] takes every list-shaped fact it
/// needs as a plain argument, so a test drives it with no real
/// terminal and no real [`oscilloscope_core::discovery::DiscoveredRun`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectState {
    pub cursor: usize,
    pub help_open: bool,
}

impl SelectState {
    pub fn new(cursor: usize) -> Self {
        SelectState {
            cursor,
            help_open: false,
        }
    }
}

/// What [`SelectState::handle_key`] decided, for `main.rs`'s own loop
/// to act on -- `AttachRun`/`AttachRecent` carry the chosen row's
/// index into whichever list is current, never the row itself (this
/// module holds neither list, only the cursor into one).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectKeyOutcome {
    None,
    Quit(u8),
    AttachRun(usize),
    AttachRecent(usize),
    /// `enter` on row 0 (`All`, issue #698's own All screen):
    /// `runs_empty` is never true when this fires -- the empty
    /// Select has no such row at all.
    OpenAll,
    /// `T` (issue #714): cycle the theme, on this screen too.
    CycleTheme,
}

impl SelectState {
    /// One key's worth of the Select screen's own behaviour (issue
    /// #698 §4): `↑↓`/`j`/`k`/`Home`/`End`/
    /// `g`/`G` move and clamp `cursor` at `[0, max_index]`; `enter`
    /// attaches (ignored on `All`, row 0, and on a Recent Runs row
    /// that isn't `openable`); `q` quits at once with exit 0; a raw
    /// Ctrl-C (`Char('c')` with the `CONTROL` modifier -- the same
    /// reason `App::handle_key`'s own doc comment gives: raw mode
    /// turns a real Ctrl-C into this, never a distinct key code)
    /// quits with exit 130, checked before `help_open` gets a look at
    /// it, same as everywhere else this repository handles it; any
    /// other key while `help_open` merely closes it. `0`-`3` and a
    /// plain `c` do nothing here (Select attaches nothing of its own
    /// to switch a screen or cancel).
    pub fn handle_key(
        &mut self,
        code: KeyCode,
        modifiers: KeyModifiers,
        runs_empty: bool,
        max_index: usize,
        cursor_recent_openable: bool,
    ) -> SelectKeyOutcome {
        if code == KeyCode::Char('c') && modifiers.contains(KeyModifiers::CONTROL) {
            self.help_open = false;
            return SelectKeyOutcome::Quit(130);
        }
        // Issue #714: `T` cycles the theme even with Help open,
        // without closing it -- checked before the "any other key
        // closes Help" fallback below, the same way Ctrl-C is.
        if code == KeyCode::Char('T') {
            return SelectKeyOutcome::CycleTheme;
        }
        if self.help_open {
            self.help_open = false;
            return SelectKeyOutcome::None;
        }
        match code {
            KeyCode::Char('q') => SelectKeyOutcome::Quit(0),
            KeyCode::Char('?') => {
                self.help_open = true;
                SelectKeyOutcome::None
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.cursor = self.cursor.saturating_sub(1);
                SelectKeyOutcome::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.cursor = (self.cursor + 1).min(max_index);
                SelectKeyOutcome::None
            }
            KeyCode::Home | KeyCode::Char('g') => {
                self.cursor = 0;
                SelectKeyOutcome::None
            }
            KeyCode::End | KeyCode::Char('G') => {
                self.cursor = max_index;
                SelectKeyOutcome::None
            }
            KeyCode::Enter => {
                if runs_empty {
                    if cursor_recent_openable {
                        SelectKeyOutcome::AttachRecent(self.cursor)
                    } else {
                        SelectKeyOutcome::None
                    }
                } else if self.cursor > 0 {
                    SelectKeyOutcome::AttachRun(self.cursor - 1)
                } else {
                    // Row 0 is `All`: `enter` opens the All screen
                    // (issue #698).
                    SelectKeyOutcome::OpenAll
                }
            }
            // `0`-`3` and `c` do nothing here (§5: no run attached to
            // switch a screen or cancel); `esc` likewise has nowhere
            // on this screen to go back to.
            _ => SelectKeyOutcome::None,
        }
    }
}

/// The All screen's own key/focus state (issue #698, §2.6/§4):
/// `screen` is shared by every tile at once (`0`-`3`); `focus`
/// indexes the *current page's* own real tiles, `[0, page_run_
/// count)` -- never the grid's own slot count, which also counts a
/// trailing `… n more` tile that nothing can focus. Pure, like
/// [`SelectState`]: a caller resolves `focus` to an absolute run
/// index (`page_offset + focus`) and page transitions on its own,
/// so a test drives every key with no real grid or terminal
/// involved.
#[derive(Debug, Clone, PartialEq)]
pub struct AllState {
    pub screen: oscilloscope_core::screens::Screen,
    pub focus: usize,
    pub page: usize,
    pub help_open: bool,
    /// The shared Signal scale across every run (never 0, and only
    /// ever growing) -- kept here, rather than local to one leg of
    /// the All loop, so it survives `esc` from an opened run back
    /// into a fresh grid instead of collapsing back to its starting
    /// floor.
    pub shared_sent_top: u64,
    pub shared_received_top: u64,
    /// The Combined Signal's own shared scale (issue #698's `u`) --
    /// kept here rather than local to one leg of the Combined loop,
    /// so it survives `enter`/`esc` round trips through an opened
    /// run the same way the grid's own tiles' shared scale does.
    pub combined_sent_top: u64,
    pub combined_received_top: u64,
    /// Set when `u` bounced straight back here because the
    /// terminal was too small for the Combined Signal's own layout
    /// -- shown once on the grid's own status line, then cleared,
    /// the same shape the Signal screen's own bounce to the Tape
    /// below 80 columns already has, just with a note where that
    /// one needs none (a resize can put a user back on the Tape
    /// with no explanation needed; here `u` looked like it did
    /// nothing at all otherwise).
    pub combined_too_small_note: Option<String>,
}

impl AllState {
    pub fn new() -> Self {
        AllState {
            screen: oscilloscope_core::screens::Screen::Tape,
            focus: 0,
            page: 0,
            help_open: false,
            shared_sent_top: oscilloscope_core::multi::shared_signal_axis_starting_top(600),
            shared_received_top: oscilloscope_core::multi::shared_signal_axis_starting_top(80),
            combined_sent_top: oscilloscope_core::multi::shared_signal_axis_starting_top(600),
            combined_received_top: oscilloscope_core::multi::shared_signal_axis_starting_top(80),
            combined_too_small_note: None,
        }
    }
}

impl Default for AllState {
    fn default() -> Self {
        Self::new()
    }
}

/// What [`AllState::handle_key`] decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AllKeyOutcome {
    None,
    Quit(u8),
    /// `enter` on the focused tile -- the caller resolves this
    /// page-relative index to an absolute run index.
    Open(usize),
    /// `esc`: back to Select.
    BackToSelect,
    /// `u`: the Combined Signal.
    Combined,
    /// `T` (issue #714): cycle the theme, on this screen too.
    CycleTheme,
}

impl AllState {
    /// One key's worth of the All screen's own behaviour (issue
    /// #698, §2.6/§4): `0`-`3` set `screen`; `←→↑↓` move `focus`
    /// within the current page's own `columns` x rows grid, wrapping
    /// at the page's own edges (never crossing a page -- that's
    /// `PageUp`/`PageDown`'s own job); `enter` opens
    /// the focused tile; `u` opens the Combined Signal;
    /// `esc` goes back to Select; `q` quits at once
    /// (watching only, never a confirm); a raw Ctrl-C quits with
    /// exit 130, checked first, same reasoning as everywhere else
    /// this repository handles it. `page_run_count` is how many real
    /// tiles the *current* page actually has (at most `columns *
    /// rows`, fewer on a last page that doesn't fill it, or one
    /// fewer still while a `… n more` tile takes the last slot).
    pub fn handle_key(
        &mut self,
        code: KeyCode,
        modifiers: KeyModifiers,
        columns: usize,
        page_run_count: usize,
        page_count: usize,
    ) -> AllKeyOutcome {
        if code == KeyCode::Char('c') && modifiers.contains(KeyModifiers::CONTROL) {
            self.help_open = false;
            return AllKeyOutcome::Quit(130);
        }
        // Issue #714: `T` cycles the theme even with Help open,
        // without closing it -- same placement as `SelectState`'s
        // own.
        if code == KeyCode::Char('T') {
            return AllKeyOutcome::CycleTheme;
        }
        if self.help_open {
            self.help_open = false;
            return AllKeyOutcome::None;
        }
        let columns = columns.max(1);
        let max_focus = page_run_count.saturating_sub(1);
        match code {
            KeyCode::Char('q') => AllKeyOutcome::Quit(0),
            KeyCode::Char('?') => {
                self.help_open = true;
                AllKeyOutcome::None
            }
            KeyCode::Esc => AllKeyOutcome::BackToSelect,
            KeyCode::Char('0') => {
                self.screen = oscilloscope_core::screens::Screen::Tape;
                AllKeyOutcome::None
            }
            KeyCode::Char('1') => {
                self.screen = oscilloscope_core::screens::Screen::Signal;
                AllKeyOutcome::None
            }
            KeyCode::Char('2') => {
                self.screen = oscilloscope_core::screens::Screen::Flow;
                AllKeyOutcome::None
            }
            KeyCode::Char('3') => {
                self.screen = oscilloscope_core::screens::Screen::Store;
                AllKeyOutcome::None
            }
            KeyCode::PageDown => {
                if page_count > 0 {
                    self.page = (self.page + 1) % page_count;
                    self.focus = 0;
                }
                AllKeyOutcome::None
            }
            KeyCode::PageUp => {
                if page_count > 0 {
                    self.page = (self.page + page_count - 1) % page_count;
                    self.focus = 0;
                }
                AllKeyOutcome::None
            }
            KeyCode::Left => {
                if page_run_count > 0 {
                    let col = self.focus % columns;
                    let row = self.focus / columns;
                    let new_col = if col == 0 { columns - 1 } else { col - 1 };
                    self.focus = (row * columns + new_col).min(max_focus);
                }
                AllKeyOutcome::None
            }
            KeyCode::Right => {
                if page_run_count > 0 {
                    let col = self.focus % columns;
                    let row = self.focus / columns;
                    let new_col = (col + 1) % columns;
                    self.focus = (row * columns + new_col).min(max_focus);
                }
                AllKeyOutcome::None
            }
            KeyCode::Up => {
                if page_run_count > 0 {
                    let rows = page_run_count.div_ceil(columns).max(1);
                    let col = self.focus % columns;
                    let row = self.focus / columns;
                    let new_row = if row == 0 { rows - 1 } else { row - 1 };
                    self.focus = (new_row * columns + col).min(max_focus);
                }
                AllKeyOutcome::None
            }
            KeyCode::Down => {
                if page_run_count > 0 {
                    let rows = page_run_count.div_ceil(columns).max(1);
                    let col = self.focus % columns;
                    let row = self.focus / columns;
                    let new_row = (row + 1) % rows;
                    self.focus = (new_row * columns + col).min(max_focus);
                }
                AllKeyOutcome::None
            }
            KeyCode::Enter => {
                if page_run_count > 0 {
                    AllKeyOutcome::Open(self.focus.min(max_focus))
                } else {
                    AllKeyOutcome::None
                }
            }
            // `c` is never offered here (`c` cancels only a run
            // this osi launched, and the focused run's own
            // ownership is a question for the attached single-run
            // screen, not this one).
            KeyCode::Char('u') => AllKeyOutcome::Combined,
            _ => AllKeyOutcome::None,
        }
    }
}

/// The Combined Signal's own cursor state (issue #698, §2.6/§4):
/// `←→` scrub a column cursor, `n` returns it to Now, `↑↓` move the
/// Per Run table's own cursor, `enter` opens the selected run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CombinedState {
    /// `None` while following Now (`n` returns to it) -- a
    /// scrubbed column once `←→` has moved it away.
    pub scrub_col: Option<usize>,
    pub cursor_run: usize,
    pub help_open: bool,
}

impl CombinedState {
    pub fn new() -> Self {
        CombinedState::default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CombinedKeyOutcome {
    None,
    Quit(u8),
    /// `esc`: back to the tiles.
    BackToTiles,
    /// `enter` on the Per Run table's own cursor.
    Open(usize),
    /// `T` (issue #714): cycle the theme, on this screen too.
    CycleTheme,
}

impl CombinedState {
    /// One key's worth of the Combined Signal's own behaviour
    /// (issue #698, §4): `←→` scrub a column cursor within `[0,
    /// max_col]`, starting from `now_col` the first time; `n`
    /// returns to Now (clears the scrub); `↑↓` move the Per Run
    /// cursor within `run_count`, wrapping at its own edges; `enter`
    /// opens the selected run; `esc` returns to the tiles; `q` quits
    /// at once (watching only, never a confirm); a raw Ctrl-C quits
    /// with exit 130, checked first, same reasoning as everywhere
    /// else this repository handles it.
    pub fn handle_key(
        &mut self,
        code: KeyCode,
        modifiers: KeyModifiers,
        run_count: usize,
        now_col: usize,
        max_col: usize,
    ) -> CombinedKeyOutcome {
        if code == KeyCode::Char('c') && modifiers.contains(KeyModifiers::CONTROL) {
            self.help_open = false;
            return CombinedKeyOutcome::Quit(130);
        }
        // Issue #714: `T` cycles the theme even with Help open,
        // without closing it -- same placement as `SelectState`'s
        // own.
        if code == KeyCode::Char('T') {
            return CombinedKeyOutcome::CycleTheme;
        }
        if self.help_open {
            self.help_open = false;
            return CombinedKeyOutcome::None;
        }
        match code {
            KeyCode::Char('q') => CombinedKeyOutcome::Quit(0),
            KeyCode::Char('?') => {
                self.help_open = true;
                CombinedKeyOutcome::None
            }
            KeyCode::Esc => CombinedKeyOutcome::BackToTiles,
            KeyCode::Left => {
                let current = self.scrub_col.unwrap_or(now_col);
                self.scrub_col = Some(current.saturating_sub(1));
                CombinedKeyOutcome::None
            }
            KeyCode::Right => {
                let current = self.scrub_col.unwrap_or(now_col);
                self.scrub_col = Some((current + 1).min(max_col));
                CombinedKeyOutcome::None
            }
            KeyCode::Char('n') => {
                self.scrub_col = None;
                CombinedKeyOutcome::None
            }
            KeyCode::Up => {
                if run_count > 0 {
                    self.cursor_run = (self.cursor_run + run_count - 1) % run_count;
                }
                CombinedKeyOutcome::None
            }
            KeyCode::Down => {
                if run_count > 0 {
                    self.cursor_run = (self.cursor_run + 1) % run_count;
                }
                CombinedKeyOutcome::None
            }
            KeyCode::Enter => {
                if run_count > 0 {
                    CombinedKeyOutcome::Open(self.cursor_run.min(run_count - 1))
                } else {
                    CombinedKeyOutcome::None
                }
            }
            _ => CombinedKeyOutcome::None,
        }
    }
}

/// Everything currently visible in the state pane (issue #535): a
/// collapsed row's own descendants are dropped, same rule `visible_
/// rows` uses for the orchestration pane's own `app.collapsed` — but
/// against `app.state_collapsed` instead, and with no errors-only/
/// filter view (the state pane has neither).
pub fn visible_state_rows<'a>(rows: &'a [StateRow], app: &App) -> Vec<&'a StateRow> {
    let mut out = Vec::new();
    let mut hidden_prefix: Option<String> = None;
    for row in rows {
        if let Some(prefix) = &hidden_prefix {
            if row.path.starts_with(prefix.as_str()) {
                continue;
            }
            hidden_prefix = None;
        }
        if app.state_collapsed.contains(&row.path) {
            hidden_prefix = Some(format!("{}.", row.path));
        }
        out.push(row);
    }
    out
}

/// A Tape of one phase, `wrapup`, with two finished steps, `cleanup`
/// and `notify`.
#[cfg(test)]
pub(crate) fn tape_screen_of_wrapup() -> oscilloscope_core::screens::TapeScreen {
    use oscilloscope_core::model::StatusKind;
    use oscilloscope_core::record::{Record, RecordPhase, RecordStep, StepCost, StepKind};
    let step = |name: &str| RecordStep {
        path: format!("prime.wrapup.{name}"),
        kind: StepKind::Tool,
        status: StatusKind::Done,
        lanes: Vec::new(),
        name: name.to_string(),
        started: None,
        time_s: Some(1.0),
        tokens: None,
        usual_tokens: None,
        cost: StepCost::default(),
        exit: None,
        result: String::new(),
        preview: None,
    };
    let wrapup = RecordPhase {
        path: "prime.wrapup".to_string(),
        name: "wrapup".to_string(),
        status: StatusKind::Done,
        started: None,
        time_s: Some(2.0),
        usual: None,
        description: None,
        tokens: None,
        cost: StepCost::default(),
        made_of: "2 tools".to_string(),
        failed: 0,
        own_call: None,
        steps: vec![step("cleanup"), step("notify")],
    };
    oscilloscope_core::screens::TapeScreen {
        record: Record {
            phases: vec![wrapup],
            ..Default::default()
        },
        last_finished: None,
        unit: 50,
        items: Vec::new(),
        done: 2,
        running: 0,
        ahead: 0,
        head: oscilloscope_core::screens::TapeHead::Normal,
        selected: None,
        selected_breadcrumb: None,
        selected_usual: None,
        selected_share_pct: None,
        selected_detail: None,
        starting_detail: None,
        ended_detail: None,
        failed_detail: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #940: each warning holds the status line in turn, then
    /// gives it back to the run's own plan notice.
    #[test]
    fn warnings_hold_the_status_line_one_after_the_other() {
        let mut app = App::new(true);
        let start = std::time::Instant::now();
        assert!(!app.advance_warnings(start));
        app.plan_notice = Some("no plan".to_string());
        app.warn("osi: run registry directory /r is group-accessible");
        app.warn("osi: history directory /h is group-accessible");
        assert!(app.advance_warnings(start));
        assert_eq!(
            app.status_notice(),
            Some("run registry directory /r is group-accessible")
        );
        assert!(!app.advance_warnings(start + WARNING_SHOWN / 2));
        assert!(app.advance_warnings(start + WARNING_SHOWN));
        assert_eq!(
            app.status_notice(),
            Some("history directory /h is group-accessible")
        );
        assert!(app.advance_warnings(start + WARNING_SHOWN * 2));
        assert_eq!(app.status_notice(), Some("no plan"));
    }

    /// Issue #870: a new run starting in the directory a watch is on
    /// returns the selection to following Now and lets the run-end
    /// jump fire again for the new run -- but never touches the
    /// screen the user is already on.
    #[test]
    fn reset_for_new_run_returns_to_following_now_but_leaves_the_screen_alone() {
        let mut app = App::new(true);
        app.screen = Screen::Signal;
        app.follow = false;
        app.selected_path = Some("prime.old_run_row".to_string());
        app.tape_run_end_fired = true;
        app.tape_run_end_target = Some("prime.old_run_row".to_string());
        app.signal_cursor_col = Some(12);
        app.flow_scroll = 7;
        app.flow_manual_scroll = true;
        app.plan_notice = Some("couldn't compile a plan".to_string());
        app.store_transcripts.file_calls("the_old_run.jsonl");
        assert_ne!(app.store_transcripts, Default::default());

        app.reset_for_new_run();

        assert_eq!(app.store_transcripts, Default::default());
        assert!(app.follow);
        assert_eq!(app.plan_notice, None);
        assert_eq!(app.selected_path, None);
        assert!(!app.tape_run_end_fired);
        assert_eq!(app.tape_run_end_target, None);
        assert_eq!(app.signal_cursor_col, None);
        assert_eq!(app.flow_scroll, 0);
        assert!(!app.flow_manual_scroll);
        assert_eq!(
            app.screen,
            Screen::Signal,
            "the screen the user is on must stay"
        );
    }

    #[test]
    fn follow_moves_the_tree_selection_without_taking_the_details_from_the_state_pane() {
        let mut app = App::new(false);
        app.select_tree_path(Some("prime.a".to_string()));
        // The user picks a named report in the state pane and scrolls its details.
        app.select_state_path(Some("status".to_string()));
        app.details_scroll = 5;
        // Follow (or folding) moves the tree selection on the next rebuild.
        app.select_tree_path_keeping_details(Some("prime.b".to_string()));
        assert_eq!(app.selected_path.as_deref(), Some("prime.b"));
        assert_eq!(app.details_source, Pane::State);
        assert_eq!(app.details_scroll, 5);
        // A tree selection the user moves takes the details back.
        app.select_tree_path(Some("prime.c".to_string()));
        assert_eq!(app.details_source, Pane::Tree);
        assert_eq!(app.details_scroll, 0);
    }

    #[test]
    fn follow_resets_the_details_scroll_when_the_details_show_the_tree_selection() {
        let mut app = App::new(false);
        app.select_tree_path(Some("prime.a".to_string()));
        app.details_scroll = 3;
        app.select_tree_path_keeping_details(Some("prime.b".to_string()));
        assert_eq!(app.details_source, Pane::Tree);
        assert_eq!(app.details_scroll, 0);
    }
    use crossterm::event::{KeyEventKind, KeyEventState};
    use oscilloscope_core::model::{RowStatus, StatusKind};
    use oscilloscope_core::render::RowKind;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    fn ctrl_key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::CONTROL,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    fn row(path: &str, depth: usize, kind: StatusKind) -> Row {
        Row {
            path: path.to_string(),
            depth,
            label: path.rsplit('.').next().unwrap().to_string(),
            kind: RowKind::Tool,
            status: RowStatus {
                kind,
                skip_reason: None,
                retrying: false,
            },
            duration_s: None,
            loop_progress: None,
            dim: None,
            has_children: false,
        }
    }

    #[test]
    fn an_alt_key_is_esc_and_then_the_key_itself() {
        for (code, modifiers) in [
            (KeyCode::Char('q'), KeyModifiers::NONE),
            (KeyCode::Char('T'), KeyModifiers::SHIFT),
            (KeyCode::Char('c'), KeyModifiers::CONTROL),
            (KeyCode::Enter, KeyModifiers::NONE),
            (KeyCode::Tab, KeyModifiers::NONE),
            (KeyCode::Backspace, KeyModifiers::NONE),
        ] {
            let mut read = KeyEvent::new(code, modifiers | KeyModifiers::ALT);
            assert_eq!(take_esc_read_with(&mut read), Some(key(KeyCode::Esc)));
            assert_eq!(read, KeyEvent::new(code, modifiers));
        }
    }

    #[test]
    fn a_key_with_no_esc_typed_ahead_of_it_stays_as_read() {
        for read in [
            key(KeyCode::Char('q')),
            key(KeyCode::Esc),
            ctrl_key(KeyCode::Char('c')),
            KeyEvent::new(KeyCode::Down, KeyModifiers::ALT),
        ] {
            let mut after = read;
            assert_eq!(take_esc_read_with(&mut after), None);
            assert_eq!(after, read);
        }
    }

    #[test]
    fn down_then_up_moves_the_selection_and_clamps_at_the_ends() {
        let rows = [
            row("prime.a", 1, StatusKind::Done),
            row("prime.b", 1, StatusKind::Pending),
        ];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.handle_key(key(KeyCode::Down), &visible, &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.a"));
        app.handle_key(key(KeyCode::Down), &visible, &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.b"));
        // Already at the end: another Down must not go out of bounds.
        app.handle_key(key(KeyCode::Down), &visible, &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.b"));
        app.handle_key(key(KeyCode::Up), &visible, &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.a"));
    }

    #[test]
    fn collapsing_a_row_hides_its_descendants_from_visible_rows() {
        let rows = [
            row("prime.loop", 1, StatusKind::Running),
            row("prime.loop.iter_0", 2, StatusKind::Done),
            row("prime.after", 1, StatusKind::Pending),
        ];
        let mut app = App::new(false);
        app.collapsed.insert("prime.loop".to_string());
        let visible = visible_rows(&rows, &app);
        let paths: Vec<&str> = visible.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(paths, vec!["prime.loop", "prime.after"]);
    }

    #[test]
    fn collapsing_a_row_does_not_hide_an_unrelated_sibling_with_the_same_prefix() {
        // `prime.fetch_all` merely starts with the same
        // letters as `prime.fetch`, not a descendant of it.
        let rows = [
            row("prime.fetch", 1, StatusKind::Done),
            row("prime.fetch_all", 1, StatusKind::Pending),
        ];
        let mut app = App::new(false);
        app.collapsed.insert("prime.fetch".to_string());
        let visible = visible_rows(&rows, &app);
        let paths: Vec<&str> = visible.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(paths, vec!["prime.fetch", "prime.fetch_all"]);
    }

    #[test]
    fn follow_moves_to_the_deepest_running_row() {
        let rows = [
            row("prime.fan", 1, StatusKind::Running),
            row("prime.fan.inner", 2, StatusKind::Running),
            row("prime.fan.done", 2, StatusKind::Done),
        ];
        assert_eq!(App::follow_target(&rows), Some("prime.fan.inner"));
    }

    #[test]
    fn follow_target_is_none_when_nothing_is_running() {
        let rows = [row("prime.a", 1, StatusKind::Done)];
        assert_eq!(App::follow_target(&rows), None);
    }

    /// Issue #643's second follow-up: `follow_target`'s own pick
    /// (`prime.fan.inner`) is hidden once its container collapses --
    /// follow must land on `prime.fan` (the nearest row `visible_
    /// rows` still draws) instead of a path nothing highlights.
    #[test]
    fn follow_maps_onto_the_nearest_visible_ancestor_once_collapsed() {
        let rows = [
            row("prime.fan", 1, StatusKind::Running),
            row("prime.fan.inner", 2, StatusKind::Running),
        ];
        let mut app = App::new(false);
        app.collapsed.insert("prime.fan".to_string());
        assert_eq!(
            App::follow_target_or_nearest_visible(&rows, &app),
            Some("prime.fan".to_string())
        );
    }

    /// Same follow-up, for the filter: `prime.fan.inner` (the
    /// follow target) has no match of its own and no matching
    /// descendant, so the filter drops it -- but its container
    /// still has one, through the sibling that does match, so it
    /// stays, and follow lands there instead.
    #[test]
    fn follow_maps_onto_the_nearest_visible_ancestor_once_filtered() {
        let rows = [
            row("prime.fan", 1, StatusKind::Running),
            row("prime.fan.inner", 2, StatusKind::Running),
            row("prime.fan.sibling", 2, StatusKind::Done),
        ];
        let mut app = App::new(false);
        app.filter = Some("sibling".to_string());
        assert_eq!(
            App::follow_target_or_nearest_visible(&rows, &app),
            Some("prime.fan".to_string())
        );
    }

    /// With nothing hidden at all, follow still lands straight on
    /// its own real target, same as `follow_target` alone.
    #[test]
    fn follow_maps_onto_its_own_target_when_nothing_is_hidden() {
        let rows = [
            row("prime.fan", 1, StatusKind::Running),
            row("prime.fan.inner", 2, StatusKind::Running),
        ];
        let app = App::new(false);
        assert_eq!(
            App::follow_target_or_nearest_visible(&rows, &app),
            Some("prime.fan.inner".to_string())
        );
    }

    #[test]
    fn follow_is_on_by_default_and_f_toggles_it() {
        let rows = [row("prime.a", 1, StatusKind::Done)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        assert!(app.follow, "issue #527: follow is on when the TUI starts");
        app.handle_key(key(KeyCode::Char('f')), &visible, &[], true, false, None);
        assert!(!app.follow);
        app.handle_key(key(KeyCode::Char('f')), &visible, &[], true, false, None);
        assert!(app.follow);
    }

    /// Issue #613: a container the user selected can fold into a
    /// breadcrumb mid-run (its own status catching up to its child's)
    /// -- the selection must follow it to the breadcrumb row that
    /// absorbed it, not point at a path `rows` no longer has at all.
    #[test]
    fn selection_follows_its_container_folding_into_a_breadcrumb() {
        let mut app = App::new(false);
        app.screen = Screen::Flow;
        app.selected_path = Some("prime.a".to_string());
        app.collapsed.insert("prime.a".to_string());
        let folded_rows = [row("prime.a.b", 1, StatusKind::Done)];
        app.reconcile_folding(&folded_rows);
        assert_eq!(app.selected_path.as_deref(), Some("prime.a.b"));
        assert!(app.collapsed.contains("prime.a.b"));
        assert!(!app.collapsed.contains("prime.a"));
    }

    #[test]
    fn selection_is_untouched_when_its_own_row_is_still_drawn() {
        let mut app = App::new(false);
        app.selected_path = Some("prime.a".to_string());
        let rows = [row("prime.a", 1, StatusKind::Done)];
        app.reconcile_folding(&rows);
        assert_eq!(app.selected_path.as_deref(), Some("prime.a"));
    }

    /// Issue #704 rule 4: while the full-screen step is open, the
    /// selection names an effect to show, resolved against the
    /// unfolded rows, never a row to highlight in this (always
    /// folded) list -- reassigning it to the row that absorbed it
    /// would land the very next `]` back on the first effect, since
    /// that absorbing row's own kind (`QuickSteps`) is excluded from
    /// `App::fullscreen_step`'s own candidates.
    #[test]
    fn reconcile_folding_does_nothing_while_the_fullscreen_step_is_open() {
        let mut app = App::new(false);
        app.selected_path = Some("prime.a.b".to_string());
        app.tape_fullscreen_step = true;
        let folded_rows = [row("prime.a", 1, StatusKind::Done)];
        app.reconcile_folding(&folded_rows);
        assert_eq!(
            app.selected_path.as_deref(),
            Some("prime.a.b"),
            "the full-screen step's own selection must survive a row folding around it"
        );
    }

    #[test]
    fn enter_on_the_tape_toggles_the_fullscreen_step_view() {
        let mut app = App::new(false);
        assert_eq!(app.screen, Screen::Tape, "the Tape is the default screen");
        app.handle_key(key(KeyCode::Enter), &[], &[], true, false, None);
        assert!(app.tape_fullscreen_step);
        app.handle_key(key(KeyCode::Enter), &[], &[], true, false, None);
        assert!(!app.tape_fullscreen_step);
    }

    #[test]
    fn enter_on_an_ordinary_row_does_not_expand_anything() {
        let rows = [row("prime.a", 1, StatusKind::Done)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.selected_path = Some("prime.a".to_string());
        app.handle_key(key(KeyCode::Enter), &visible, &[], true, false, None);
        assert!(app.tape_expanded_quick_steps.is_empty());
    }

    #[test]
    fn errors_only_keeps_a_failed_leafs_ancestors_but_drops_an_unrelated_sibling() {
        let rows = [
            row("prime.guarded", 1, StatusKind::Done),
            row("prime.guarded.bad", 2, StatusKind::Failed),
            row("prime.ok", 1, StatusKind::Done),
        ];
        let mut app = App::new(false);
        app.errors_only = true;
        let visible = visible_rows(&rows, &app);
        let paths: Vec<&str> = visible.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(paths, vec!["prime.guarded", "prime.guarded.bad"]);
    }

    #[test]
    fn slash_opens_filter_entry_and_enter_applies_it() {
        let rows = [row("prime.a", 1, StatusKind::Done)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.handle_key(key(KeyCode::Char('/')), &visible, &[], true, false, None);
        assert!(matches!(app.dialog, Dialog::FilterInput(_)));
        app.handle_key(key(KeyCode::Char('a')), &visible, &[], true, false, None);
        app.handle_key(key(KeyCode::Enter), &visible, &[], true, false, None);
        assert_eq!(app.filter.as_deref(), Some("a"));
        assert_eq!(app.dialog, Dialog::None);
    }

    #[test]
    fn filter_drops_rows_that_do_not_match_and_have_no_matching_descendant() {
        let rows = [
            row("prime.alpha", 1, StatusKind::Done),
            row("prime.beta", 1, StatusKind::Done),
        ];
        let mut app = App::new(false);
        app.filter = Some("alp".to_string());
        let visible = visible_rows(&rows, &app);
        let paths: Vec<&str> = visible.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(paths, vec!["prime.alpha"]);
    }

    #[test]
    fn c_opens_a_confirm_and_y_requests_a_cancel() {
        let rows = [row("prime.a", 1, StatusKind::Running)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        let action = app.handle_key(key(KeyCode::Char('c')), &visible, &[], true, false, None);
        assert_eq!(action, Action::None);
        assert!(matches!(
            app.dialog,
            Dialog::ConfirmCancel { quit_after: false }
        ));
        let action = app.handle_key(key(KeyCode::Char('y')), &visible, &[], true, false, None);
        assert_eq!(action, Action::Cancel);
        assert_eq!(app.dialog, Dialog::None);
    }

    #[test]
    fn c_confirm_declined_with_n_does_nothing() {
        let rows = [row("prime.a", 1, StatusKind::Running)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.handle_key(key(KeyCode::Char('c')), &visible, &[], true, false, None);
        let action = app.handle_key(key(KeyCode::Char('n')), &visible, &[], true, false, None);
        assert_eq!(action, Action::None);
        assert_eq!(app.dialog, Dialog::None);
    }

    #[test]
    fn q_while_running_asks_first_then_cancels_on_confirm() {
        let rows = [row("prime.a", 1, StatusKind::Running)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        let action = app.handle_key(key(KeyCode::Char('q')), &visible, &[], true, false, None);
        assert_eq!(action, Action::None);
        assert!(matches!(
            app.dialog,
            Dialog::ConfirmCancel { quit_after: true }
        ));
        let action = app.handle_key(key(KeyCode::Char('y')), &visible, &[], true, false, None);
        assert_eq!(action, Action::Cancel);
        assert!(app.quit_when_finished);
    }

    #[test]
    fn c_confirm_never_sets_quit_when_finished() {
        let rows = [row("prime.a", 1, StatusKind::Running)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.handle_key(key(KeyCode::Char('c')), &visible, &[], true, false, None);
        app.handle_key(key(KeyCode::Char('y')), &visible, &[], true, false, None);
        assert!(!app.quit_when_finished);
    }

    #[test]
    fn q_with_nothing_running_quits_immediately_with_no_confirm() {
        let rows = [row("prime.a", 1, StatusKind::Done)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        let action = app.handle_key(key(KeyCode::Char('q')), &visible, &[], false, false, None);
        assert_eq!(action, Action::Quit);
        assert_eq!(app.dialog, Dialog::None);
    }

    #[test]
    fn osi_watch_q_always_just_detaches_with_no_confirm() {
        let rows = [row("prime.a", 1, StatusKind::Running)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(true);
        let action = app.handle_key(key(KeyCode::Char('q')), &visible, &[], true, false, None);
        assert_eq!(action, Action::Quit);
        assert_eq!(app.dialog, Dialog::None);
    }

    #[test]
    fn ctrl_c_while_running_is_its_own_action_not_the_confirm_dialog() {
        let rows = [row("prime.a", 1, StatusKind::Running)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        let action = app.handle_key(
            ctrl_key(KeyCode::Char('c')),
            &visible,
            &[],
            true,
            false,
            None,
        );
        assert_eq!(action, Action::CtrlC);
        assert_eq!(app.dialog, Dialog::None, "Ctrl-C never opens a confirm");
    }

    #[test]
    fn ctrl_c_with_nothing_running_is_still_its_own_action() {
        let rows = [row("prime.a", 1, StatusKind::Done)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        let action = app.handle_key(
            ctrl_key(KeyCode::Char('c')),
            &visible,
            &[],
            false,
            false,
            None,
        );
        assert_eq!(action, Action::CtrlC);
    }

    #[test]
    fn ctrl_c_inside_an_open_dialog_is_never_merely_a_dismiss() {
        let rows = [row("prime.a", 1, StatusKind::Running)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.handle_key(key(KeyCode::Char('c')), &visible, &[], true, false, None);
        assert!(matches!(
            app.dialog,
            Dialog::ConfirmCancel { quit_after: false }
        ));
        let action = app.handle_key(
            ctrl_key(KeyCode::Char('c')),
            &visible,
            &[],
            true,
            false,
            None,
        );
        assert_eq!(action, Action::CtrlC);
        assert_eq!(app.dialog, Dialog::None);
    }

    #[test]
    fn a_plain_c_with_no_control_modifier_is_unaffected_by_the_ctrl_c_check() {
        let rows = [row("prime.a", 1, StatusKind::Done)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.handle_key(key(KeyCode::Char('/')), &visible, &[], false, false, None);
        let action = app.handle_key(key(KeyCode::Char('c')), &visible, &[], false, false, None);
        assert_eq!(action, Action::None);
        assert_eq!(app.dialog, Dialog::FilterInput("c".to_string()));
    }

    #[test]
    fn esc_returns_to_select_only_when_opened_from_select() {
        let rows = [row("prime.a", 1, StatusKind::Done)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(true);
        app.opened_from_select = true;
        let action = app.handle_key(key(KeyCode::Esc), &visible, &[], false, false, None);
        assert_eq!(action, Action::BackToSelect);
    }

    #[test]
    fn esc_does_nothing_when_not_opened_from_select() {
        let rows = [row("prime.a", 1, StatusKind::Done)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(true);
        let action = app.handle_key(key(KeyCode::Esc), &visible, &[], false, false, None);
        assert_eq!(action, Action::None);
    }

    #[test]
    fn question_mark_opens_help_and_any_key_closes_it() {
        let rows = [row("prime.a", 1, StatusKind::Done)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.handle_key(key(KeyCode::Char('?')), &visible, &[], false, false, None);
        assert_eq!(app.dialog, Dialog::Help);
        app.handle_key(key(KeyCode::Char('x')), &visible, &[], false, false, None);
        assert_eq!(app.dialog, Dialog::None);
    }

    #[test]
    fn left_and_right_page_the_help_without_closing_it() {
        let rows = [row("prime.a", 1, StatusKind::Done)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.handle_key(key(KeyCode::Char('?')), &visible, &[], false, false, None);
        assert_eq!(app.help_page, 0);
        app.handle_key(key(KeyCode::Right), &visible, &[], false, false, None);
        assert_eq!(
            app.dialog,
            Dialog::Help,
            "→ must leave Help open, unlike every other key"
        );
        assert_eq!(app.help_page, 1);
        app.handle_key(key(KeyCode::Left), &visible, &[], false, false, None);
        assert_eq!(app.dialog, Dialog::Help);
        assert_eq!(app.help_page, 0);
    }

    /// `help_page` is a free-running counter (issue #738): `←` from
    /// the default page moves it negative, not back to whatever the
    /// last page happens to be -- the draw side (`help_page_index`)
    /// is the one that wraps it into range, once it knows how many
    /// pages the current screen, at its current size, actually has.
    #[test]
    fn left_from_the_default_page_moves_the_counter_negative() {
        let rows = [row("prime.a", 1, StatusKind::Done)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.handle_key(key(KeyCode::Char('?')), &visible, &[], false, false, None);
        assert_eq!(app.help_page, 0);
        app.handle_key(key(KeyCode::Left), &visible, &[], false, false, None);
        assert_eq!(app.dialog, Dialog::Help);
        assert_eq!(app.help_page, -1);
        app.handle_key(key(KeyCode::Right), &visible, &[], false, false, None);
        assert_eq!(app.help_page, 0);
    }

    #[test]
    fn question_mark_reopens_help_on_its_default_page() {
        let rows = [row("prime.a", 1, StatusKind::Done)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.handle_key(key(KeyCode::Char('?')), &visible, &[], false, false, None);
        app.handle_key(key(KeyCode::Right), &visible, &[], false, false, None);
        assert_eq!(app.help_page, 1);
        app.handle_key(key(KeyCode::Char('x')), &visible, &[], false, false, None);
        assert_eq!(app.dialog, Dialog::None);
        app.handle_key(key(KeyCode::Char('?')), &visible, &[], false, false, None);
        assert_eq!(app.dialog, Dialog::Help);
        assert_eq!(
            app.help_page,
            HelpPage::default(),
            "? must reopen Help on its own default page, not wherever it was left"
        );
    }

    #[test]
    fn capital_t_cycles_the_theme_with_help_open_without_closing_it() {
        let rows = [row("prime.a", 1, StatusKind::Done)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.handle_key(key(KeyCode::Char('?')), &visible, &[], false, false, None);
        assert_eq!(app.dialog, Dialog::Help);
        let action = app.handle_key(key(KeyCode::Char('T')), &visible, &[], false, false, None);
        assert_eq!(action, Action::CycleTheme);
        assert_eq!(
            app.dialog,
            Dialog::Help,
            "T must leave Help open, unlike every other key"
        );
    }

    #[test]
    fn v_opens_the_full_value_overlay_and_any_key_closes_it() {
        let rows = [row("prime.a", 1, StatusKind::Done)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.screen = Screen::Signal;
        app.handle_key(key(KeyCode::Char('v')), &visible, &[], false, false, None);
        assert!(matches!(app.dialog, Dialog::FullValue(_)));
        app.handle_key(key(KeyCode::Esc), &visible, &[], false, false, None);
        assert_eq!(app.dialog, Dialog::None);
    }

    #[test]
    fn v_opens_the_value_when_the_row_has_no_prompt_sent() {
        let rows = [row("prime.a", 1, StatusKind::Done)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.screen = Screen::Signal;
        app.handle_key(key(KeyCode::Char('v')), &visible, &[], false, false, None);
        assert_eq!(app.dialog, Dialog::FullValue(FullValueField::Value));
    }

    #[test]
    fn v_opens_prompt_sent_first_when_the_row_has_one() {
        // A prompt leaf's own sent text is usually the
        // more useful of the two to read in full.
        let rows = [row("prime.a", 1, StatusKind::Done)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.screen = Screen::Signal;
        app.handle_key(key(KeyCode::Char('v')), &visible, &[], false, true, None);
        assert_eq!(app.dialog, Dialog::FullValue(FullValueField::PromptSent));
    }

    #[test]
    fn pressing_v_again_while_open_cycles_the_field_instead_of_closing() {
        let rows = [row("prime.a", 1, StatusKind::Done)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.screen = Screen::Signal;
        app.handle_key(key(KeyCode::Char('v')), &visible, &[], false, true, None);
        assert_eq!(app.dialog, Dialog::FullValue(FullValueField::PromptSent));
        app.handle_key(key(KeyCode::Char('v')), &visible, &[], false, true, None);
        assert_eq!(app.dialog, Dialog::FullValue(FullValueField::Value));
        app.handle_key(key(KeyCode::Char('v')), &visible, &[], false, true, None);
        assert_eq!(app.dialog, Dialog::FullValue(FullValueField::PromptSent));
        // A key other than `v` still closes it, same as any overlay.
        app.handle_key(key(KeyCode::Esc), &visible, &[], false, true, None);
        assert_eq!(app.dialog, Dialog::None);
    }

    #[test]
    fn flow_up_down_select_lanes_over_every_pass_in_plan_order() {
        let mut loop_row = row("prime.drafts", 1, StatusKind::Running);
        loop_row.kind = RowKind::Loop;
        let mut pass0 = row("prime.drafts.iter_0", 2, StatusKind::Running);
        pass0.kind = RowKind::Pass;
        let mut pass1 = row("prime.drafts.iter_1", 2, StatusKind::Running);
        pass1.kind = RowKind::Pass;
        let rows = [loop_row, pass0, pass1];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.screen = Screen::Flow;
        app.flow_rows = rows.to_vec();
        app.flow_opened_rows = vec![
            "prime.drafts.iter_0".to_string(),
            "prime.drafts.iter_1".to_string(),
        ];
        app.handle_key(key(KeyCode::Down), &visible, &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.drafts.iter_0"));
        app.handle_key(key(KeyCode::Down), &visible, &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.drafts.iter_1"));
        app.handle_key(key(KeyCode::Up), &visible, &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.drafts.iter_0"));
    }

    /// Issue #691's own follow-up: `↑↓` starts from the row follow is
    /// on, turns follow off once it moves the selection away from it,
    /// and turns it back on by itself the moment the selection lands
    /// back on that same pass -- the Tape's own land-back rule.
    #[test]
    fn flow_up_down_turns_follow_off_and_back_on_the_same_way_the_tape_does() {
        let mut loop_row = row("prime.drafts", 1, StatusKind::Running);
        loop_row.kind = RowKind::Loop;
        let mut pass0 = row("prime.drafts.iter_0", 2, StatusKind::Running);
        pass0.kind = RowKind::Pass;
        let mut pass1 = row("prime.drafts.iter_1", 2, StatusKind::Pending);
        pass1.kind = RowKind::Pass;
        let rows = [loop_row, pass0, pass1];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.screen = Screen::Flow;
        app.flow_rows = rows.to_vec();
        app.flow_opened_rows = vec![
            "prime.drafts.iter_0".to_string(),
            "prime.drafts.iter_1".to_string(),
        ];
        app.flow_followed_row = Some("prime.drafts.iter_0".to_string());
        // Another screen's selection, which following hides.
        app.selected_path = Some("prime.drafts".to_string());
        assert!(app.follow);
        app.handle_key(key(KeyCode::Down), &visible, &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.drafts.iter_1"));
        assert!(!app.follow, "moved off the running pass: follow turns off");
        app.handle_key(key(KeyCode::Up), &visible, &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.drafts.iter_0"));
        assert!(
            app.follow,
            "landed back on the running pass: follow resumes"
        );
        assert!(
            app.flow_land_back_armed,
            "↑↓ arms the land-back flag so a later redraw may still apply the rule"
        );
    }

    /// On the timeline a followed lane has no row: `↓` goes on from the
    /// call that stands for it, and `↑` back to that call follows again.
    #[test]
    fn flow_down_goes_on_from_the_followed_lanes_call_on_the_timeline() {
        let mut app = App::new(false);
        app.screen = Screen::Flow;
        app.flow_timeline = true;
        app.flow_opened_rows = ["a.lint", "b.lint", "b.test"]
            .map(|call| format!("prime.check.{call}"))
            .to_vec();
        app.flow_followed_row = Some("prime.check.b".to_string());
        app.flow_followed_call = Some("prime.check.b.lint".to_string());
        app.handle_key(key(KeyCode::Down), &[], &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.check.b.test"));
        assert!(!app.follow);
        app.handle_key(key(KeyCode::Up), &[], &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.check.b.lint"));
        assert!(app.follow);
    }

    /// `esc` (and `enter`, `[`, `]`) turn `follow` off deliberately,
    /// unlike `↑↓`'s own land-back rule -- a later redraw that finds
    /// the row they landed on is also the one `↑↓` would follow must
    /// not resume follow on its own, so the key that disarms it here
    /// is `esc`, not the draw.
    #[test]
    fn esc_on_the_flow_disarms_the_land_back_flag() {
        let mut app = App::new(false);
        app.screen = Screen::Flow;
        app.flow_land_back_armed = true;
        app.flow_exit_target = Some(("prime".to_string(), "prime.wrap".to_string()));
        app.handle_key(key(KeyCode::Esc), &[], &[], true, false, None);
        assert!(!app.flow_land_back_armed);
    }

    /// `[`/`]` on a full-screen step turn follow off, the same as
    /// `flow_select_station`, `flow_pass_prev` and `flow_pass_next`
    /// already do, and must disarm the land-back flag the same way
    /// those three do too -- left armed, a later `↑`/`↓` could still
    /// turn follow back on by itself.
    #[test]
    fn fullscreen_step_on_the_flow_disarms_the_land_back_flag() {
        let mut app = App::new(false);
        app.screen = Screen::Flow;
        app.tape_fullscreen_step = true;
        app.flow_land_back_armed = true;
        app.flow_rows = vec![
            row("prime.a", 1, StatusKind::Done),
            row("prime.b", 1, StatusKind::Done),
        ];
        app.selected_path = Some("prime.a".to_string());
        app.handle_key(key(KeyCode::Char(']')), &[], &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.b"));
        assert!(!app.flow_land_back_armed);
    }

    /// `j`/`k` select a lane on the Flow screen the same way `↑↓`
    /// do -- never the generic tree walk, which has no rail of its
    /// own to walk.
    #[test]
    fn flow_j_k_select_lanes_the_same_way_up_down_do() {
        let mut pass0 = row("prime.drafts.iter_0", 2, StatusKind::Running);
        pass0.kind = RowKind::Pass;
        let mut pass1 = row("prime.drafts.iter_1", 2, StatusKind::Running);
        pass1.kind = RowKind::Pass;
        let rows = [pass0, pass1];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.screen = Screen::Flow;
        app.flow_rows = rows.to_vec();
        app.flow_opened_rows = vec![
            "prime.drafts.iter_0".to_string(),
            "prime.drafts.iter_1".to_string(),
        ];
        app.handle_key(key(KeyCode::Char('j')), &visible, &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.drafts.iter_0"));
        app.handle_key(key(KeyCode::Char('j')), &visible, &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.drafts.iter_1"));
        app.handle_key(key(KeyCode::Char('k')), &visible, &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.drafts.iter_0"));
    }

    /// PageUp/PageDown/Home/End/`g`/`G` have no tree to page or jump
    /// through on the Flow screen -- a no-op, leaving both the
    /// selection and follow untouched.
    #[test]
    fn flow_page_and_jump_keys_are_no_ops_and_never_touch_follow() {
        let mut pass0 = row("prime.drafts.iter_0", 2, StatusKind::Running);
        pass0.kind = RowKind::Pass;
        let rows = [pass0];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.screen = Screen::Flow;
        for code in [
            KeyCode::PageUp,
            KeyCode::PageDown,
            KeyCode::Home,
            KeyCode::End,
            KeyCode::Char('g'),
            KeyCode::Char('G'),
        ] {
            app.handle_key(key(code), &visible, &[], true, false, None);
            assert_eq!(app.selected_path, None, "{code:?}");
            assert!(app.follow, "{code:?}");
        }
    }

    /// Issue #941: `t` goes to the timeline and back, wherever the
    /// Flow is, and leaves following and the selection as they are.
    #[test]
    fn t_on_the_flow_toggles_the_timeline_and_keeps_follow() {
        let mut app = App::new(false);
        app.screen = Screen::Flow;
        app.flow_scroll = 20;
        app.selected_path = Some("prime.fetch".to_string());
        app.handle_key(key(KeyCode::Char('t')), &[], &[], true, false, None);
        assert!(app.flow_timeline && app.follow);
        assert_eq!(app.flow_scroll, 0);
        assert_eq!(app.selected_path.as_deref(), Some("prime.fetch"));
        app.handle_key(key(KeyCode::Char('t')), &[], &[], true, false, None);
        assert!(!app.flow_timeline && app.follow);
        assert!(!app.tape_tokens_view);
    }

    #[test]
    fn flow_left_right_scroll_and_turn_follow_off() {
        let mut app = App::new(false);
        app.screen = Screen::Flow;
        assert!(app.follow);
        app.handle_key(key(KeyCode::Right), &[], &[], true, false, None);
        assert!(!app.follow);
        assert_eq!(app.flow_scroll, 10);
        // Issue #704 rule 3: follow is already off, so the very next
        // ←→ moves the station selection instead of scrolling
        // further -- a no-op here with no station to move to
        // (`flow_phase_stations` empty), but the rail must not keep
        // scrolling either.
        app.handle_key(key(KeyCode::Left), &[], &[], true, false, None);
        assert_eq!(app.flow_scroll, 10);
    }

    /// Issue #704 rule 3: ←→ scrolls the rail only while actually
    /// following a live run -- with follow off, or the run ended, it
    /// instead moves the selection between the selected lane's own
    /// stations.
    #[test]
    fn flow_left_right_move_stations_once_follow_is_off_or_the_run_has_ended() {
        let mut app = App::new(false);
        app.screen = Screen::Flow;
        app.follow = false;
        app.flow_phase_stations = vec![
            "prime.a".to_string(),
            "prime.b".to_string(),
            "prime.c".to_string(),
        ];
        app.handle_key(key(KeyCode::Right), &[], &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.a"));
        assert_eq!(app.flow_scroll, 0, "the rail itself never scrolls here");
        app.handle_key(key(KeyCode::Right), &[], &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.b"));
        app.handle_key(key(KeyCode::Left), &[], &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.a"));

        // Following, but the run itself has ended (`running` false):
        // still moves stations, never scrolls.
        app.follow = true;
        app.handle_key(key(KeyCode::Right), &[], &[], false, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.b"));
        assert_eq!(app.flow_scroll, 0);
    }

    /// Issue #704 rule 4: `[`/`]` on the full-screen step move
    /// between effects in plan order, skipping a row that has not
    /// started (a container, or a row the run never reached) --
    /// `↑↓`/PgUp/PgDn/Home/End scroll its content instead, taking
    /// over before any screen's own bindings, and `esc` closes it.
    #[test]
    fn fullscreen_step_moves_between_started_effects_and_arrows_scroll_instead() {
        let mut app = App::new(false);
        app.tape_fullscreen_step = true;
        app.flow_rows = vec![
            row("prime", 0, StatusKind::Running),
            row("prime.a", 1, StatusKind::Done),
            row("prime.b", 1, StatusKind::Pending),
            row("prime.c", 1, StatusKind::Done),
        ];
        app.flow_rows[0].kind = oscilloscope_core::render::RowKind::Root;
        app.selected_path = Some("prime.a".to_string());

        app.handle_key(key(KeyCode::Char(']')), &[], &[], true, false, None);
        assert_eq!(
            app.selected_path.as_deref(),
            Some("prime.c"),
            "prime.b hasn't started, so ] skips it"
        );
        app.handle_key(key(KeyCode::Char('[')), &[], &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.a"));

        // ↑↓/PgUp/PgDn scroll the content, never the selection, while
        // the full-screen step is open.
        app.handle_key(key(KeyCode::Down), &[], &[], true, false, None);
        assert_eq!(app.details_scroll, 1);
        assert_eq!(app.selected_path.as_deref(), Some("prime.a"));
        app.handle_key(key(KeyCode::PageDown), &[], &[], true, false, None);
        assert_eq!(app.details_scroll, 1 + app.details_viewport.max(1));
        app.handle_key(key(KeyCode::Home), &[], &[], true, false, None);
        assert_eq!(app.details_scroll, 0);

        app.handle_key(key(KeyCode::Esc), &[], &[], true, false, None);
        assert!(!app.tape_fullscreen_step);
    }

    /// Issue #704 rule 4: `[`/`]` turns follow off, the same as
    /// every other way of moving the shared selection -- a live
    /// run's own next follow update would otherwise revert the step
    /// before it is ever seen.
    #[test]
    fn fullscreen_step_turns_follow_off() {
        let mut app = App::new(false);
        app.tape_fullscreen_step = true;
        app.flow_rows = vec![
            row("prime.a", 1, StatusKind::Done),
            row("prime.b", 1, StatusKind::Done),
        ];
        app.selected_path = Some("prime.a".to_string());
        assert!(app.follow);
        app.handle_key(key(KeyCode::Char(']')), &[], &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.b"));
        assert!(!app.follow);
    }

    /// A loop whose body is a single nested container (an `if`, say)
    /// places that container's own entry directly at the pass's own
    /// path, with no separate `RowKind::Pass` row at all -- `↑↓` must
    /// still recognise it as a pass (`rail::is_pass_path`), not only
    /// a row literally of kind `Pass`.
    #[test]
    fn flow_up_down_recognises_a_pass_whose_body_is_a_single_nested_if() {
        let mut loop_row = row("prime.fan", 1, StatusKind::Running);
        loop_row.kind = RowKind::Loop;
        let mut pass0_if = row("prime.fan.iter_0", 2, StatusKind::Running);
        pass0_if.kind = RowKind::If;
        let mut pass1_if = row("prime.fan.iter_1", 2, StatusKind::Pending);
        pass1_if.kind = RowKind::If;
        let rows = [loop_row, pass0_if, pass1_if];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.screen = Screen::Flow;
        app.flow_rows = rows.to_vec();
        app.flow_opened_rows = vec![
            "prime.fan.iter_0".to_string(),
            "prime.fan.iter_1".to_string(),
        ];
        app.handle_key(key(KeyCode::Down), &visible, &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.fan.iter_0"));
        app.handle_key(key(KeyCode::Down), &visible, &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.fan.iter_1"));
    }

    #[test]
    fn flow_enter_toggles_fullscreen_the_same_as_tape_and_signal() {
        let mut app = App::new(false);
        app.screen = Screen::Flow;
        app.flow_has_selection = true;
        assert!(!app.tape_fullscreen_step);
        app.handle_key(key(KeyCode::Enter), &[], &[], true, false, None);
        assert!(app.tape_fullscreen_step);
    }

    /// Issue #691's own follow-up: `enter` on the Flow screen is a
    /// no-op with nothing actually selected, the same guard Signal's
    /// own `signal_has_step` already is -- never arming the toggle
    /// to spring open, unasked, once a selection finally appears.
    #[test]
    fn flow_enter_is_a_no_op_with_nothing_selected() {
        let mut app = App::new(false);
        app.screen = Screen::Flow;
        assert!(!app.flow_has_selection);
        app.handle_key(key(KeyCode::Enter), &[], &[], true, false, None);
        assert!(!app.tape_fullscreen_step);
    }

    #[test]
    fn page_up_down_home_end_and_g_move_the_tree_selection_and_turn_off_follow() {
        let rows: Vec<Row> = (0..10)
            .map(|i| row(&format!("prime.r{i}"), 1, StatusKind::Done))
            .collect();
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.tree_viewport = 3;
        app.select_tree_path(Some("prime.r0".to_string()));
        app.handle_key(key(KeyCode::PageDown), &visible, &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.r3"));
        assert!(!app.follow);
        app.handle_key(key(KeyCode::PageUp), &visible, &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.r0"));
        app.handle_key(key(KeyCode::End), &visible, &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.r9"));
        app.handle_key(key(KeyCode::Char('g')), &visible, &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.r0"));
        app.handle_key(key(KeyCode::Char('G')), &visible, &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.r9"));
        app.handle_key(key(KeyCode::Home), &visible, &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.r0"));
    }

    #[test]
    fn selecting_a_tree_row_resets_the_details_scroll() {
        let rows = [
            row("prime.a", 1, StatusKind::Done),
            row("prime.b", 1, StatusKind::Done),
        ];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.select_tree_path(Some("prime.a".to_string()));
        app.details_scroll = 5;
        app.handle_key(key(KeyCode::Down), &visible, &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.b"));
        assert_eq!(app.details_scroll, 0);
    }

    fn state_row(path: &str) -> StateRow {
        StateRow {
            path: path.to_string(),
            depth: 0,
            key: path.rsplit('.').next().unwrap().to_string(),
            has_children: false,
            status: RowStatus {
                kind: StatusKind::Done,
                skip_reason: None,
                retrying: false,
            },
            dim: None,
            tokens: None,
        }
    }

    #[test]
    fn the_state_panes_own_selection_never_moves_the_orchestration_selection() {
        let tree_rows = [row("prime.a", 1, StatusKind::Done)];
        let visible: Vec<&Row> = tree_rows.iter().collect();
        let state_rows = [state_row("a"), state_row("b")];
        let state_visible: Vec<&StateRow> = state_rows.iter().collect();
        let mut app = App::new(false);
        app.pane = Pane::State;
        app.select_tree_path(Some("prime.a".to_string()));
        app.handle_key(
            key(KeyCode::Down),
            &visible,
            &state_visible,
            true,
            false,
            None,
        );
        assert_eq!(app.state_selected_path.as_deref(), Some("a"));
        assert_eq!(
            app.selected_path.as_deref(),
            Some("prime.a"),
            "the state pane's own selection must never move the orchestration one"
        );
        app.handle_key(
            key(KeyCode::Char('G')),
            &visible,
            &state_visible,
            true,
            false,
            None,
        );
        assert_eq!(app.state_selected_path.as_deref(), Some("b"));
    }

    #[test]
    fn page_down_in_the_details_pane_scrolls_instead_of_moving_any_selection() {
        let rows = [row("prime.a", 1, StatusKind::Done)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.pane = Pane::Details;
        app.details_viewport = 4;
        app.select_tree_path(Some("prime.a".to_string()));
        app.handle_key(key(KeyCode::PageDown), &visible, &[], true, false, None);
        assert_eq!(app.details_scroll, 4);
        assert_eq!(app.selected_path.as_deref(), Some("prime.a"));
        app.handle_key(key(KeyCode::Home), &visible, &[], true, false, None);
        assert_eq!(app.details_scroll, 0);
    }

    #[test]
    fn shift_t_returns_the_cycle_theme_action() {
        let mut app = App::new(false);
        assert_eq!(
            app.handle_key(key(KeyCode::Char('T')), &[], &[], true, false, None),
            Action::CycleTheme
        );
    }

    #[test]
    fn shift_t_reaches_every_screen_and_the_full_screen_step() {
        use oscilloscope_core::screens::Screen;
        for screen in [Screen::Tape, Screen::Signal, Screen::Flow, Screen::Store] {
            let mut app = App::new(false);
            app.screen = screen;
            assert_eq!(
                app.handle_key(key(KeyCode::Char('T')), &[], &[], true, false, None),
                Action::CycleTheme,
                "T should cycle the theme on {screen:?}"
            );
        }
        let mut app = App::new(false);
        app.tape_fullscreen_step = true;
        assert_eq!(
            app.handle_key(key(KeyCode::Char('T')), &[], &[], true, false, None),
            Action::CycleTheme,
            "T should cycle the theme with the full-screen step open"
        );
    }

    #[test]
    fn esc_closes_the_help_overlay() {
        let mut app = App::new(false);
        app.dialog = Dialog::Help;
        app.handle_key(key(KeyCode::Esc), &[], &[], true, false, None);
        assert_eq!(app.dialog, Dialog::None);
    }

    #[test]
    fn t_on_the_tape_toggles_the_tokens_view_instead_of_the_theme() {
        let mut app = App::new(false);
        app.screen = Screen::Tape;
        assert_eq!(
            app.handle_key(key(KeyCode::Char('t')), &[], &[], true, false, None),
            Action::None
        );
        assert!(app.tape_tokens_view);
        app.handle_key(key(KeyCode::Char('t')), &[], &[], true, false, None);
        assert!(!app.tape_tokens_view);
    }

    #[test]
    fn p_on_the_tape_toggles_previews() {
        let mut app = App::new(false);
        app.screen = Screen::Tape;
        assert!(!app.tape_previews_on);
        app.handle_key(key(KeyCode::Char('p')), &[], &[], true, false, None);
        assert!(app.tape_previews_on);
    }

    #[test]
    fn enter_on_the_tape_opens_the_selected_steps_fullscreen_view() {
        let mut app = App::new(false);
        app.screen = Screen::Tape;
        assert!(!app.tape_fullscreen_step);
        app.handle_key(key(KeyCode::Enter), &[], &[], true, false, None);
        assert!(app.tape_fullscreen_step);
        app.handle_key(key(KeyCode::Esc), &[], &[], true, false, None);
        assert!(!app.tape_fullscreen_step);
    }

    #[test]
    fn zero_and_two_switch_screens() {
        let mut app = App::new(false);
        assert_eq!(app.screen, Screen::Tape);
        app.handle_key(key(KeyCode::Char('2')), &[], &[], true, false, None);
        assert_eq!(app.screen, Screen::Flow);
        app.handle_key(key(KeyCode::Char('0')), &[], &[], true, false, None);
        assert_eq!(app.screen, Screen::Tape);
    }

    #[test]
    fn one_switches_to_signal_and_three_switches_to_cost() {
        let mut app = App::new(false);
        app.handle_key(key(KeyCode::Char('2')), &[], &[], true, false, None);
        assert_eq!(app.screen, Screen::Flow);
        app.handle_key(key(KeyCode::Char('1')), &[], &[], true, false, None);
        assert_eq!(app.screen, Screen::Signal);
        app.handle_key(key(KeyCode::Char('3')), &[], &[], true, false, None);
        assert_eq!(app.screen, Screen::Store);
    }

    #[test]
    fn switching_screens_keeps_selection_follow_folding_filters_and_collapsed_rows() {
        let rows = [row("prime.a", 1, StatusKind::Done)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.select_tree_path(Some("prime.a".to_string()));
        app.follow = false;
        app.fold_enabled = false;
        app.filter = Some("needle".to_string());
        app.collapsed.insert("prime.a".to_string());
        app.handle_key(key(KeyCode::Char('2')), &visible, &[], true, false, None);
        assert_eq!(app.screen, Screen::Flow);
        assert_eq!(app.selected_path.as_deref(), Some("prime.a"));
        assert!(!app.follow);
        assert!(!app.fold_enabled);
        assert_eq!(app.filter.as_deref(), Some("needle"));
        assert!(app.collapsed.contains("prime.a"));
    }

    fn state_row_with_children(path: &str, has_children: bool) -> StateRow {
        let mut row = state_row(path);
        row.has_children = has_children;
        row
    }

    #[test]
    fn left_right_collapse_and_expand_the_state_pane_independently_of_the_tree_pane() {
        let rows = [
            state_row_with_children("fan", true),
            state_row("fan.iter_0"),
        ];
        let state_rows: Vec<&StateRow> = rows.iter().collect();
        let mut app = App::new(false);
        app.pane = Pane::State;
        app.state_selected_path = Some("fan".to_string());
        app.handle_key(key(KeyCode::Left), &[], &state_rows, true, false, None);
        assert!(app.state_collapsed.contains("fan"));
        assert!(
            app.collapsed.is_empty(),
            "the orchestration pane's own collapsed set must be untouched"
        );
        let visible = visible_state_rows(&rows, &app);
        assert_eq!(
            visible.len(),
            1,
            "a collapsed row's own children are hidden"
        );
        app.handle_key(key(KeyCode::Right), &[], &state_rows, true, false, None);
        assert!(!app.state_collapsed.contains("fan"));
        let visible = visible_state_rows(&rows, &app);
        assert_eq!(visible.len(), 2);
    }

    fn store_app() -> App {
        let mut app = App::new(false);
        app.screen = Screen::Store;
        app
    }

    /// A Store of `rows` (a path and, for a group, whether it is open;
    /// no path for a row that only counts), the cursor on `cursor`.
    fn store_of(
        rows: &[(Option<&str>, Option<bool>)],
        cursor: usize,
    ) -> oscilloscope_core::data_store::DataStoreScreen {
        use oscilloscope_core::data_store::{
            Body, DataStoreScreen, Mark, Sections, SelectedEntry, StoreList, StoreRow,
        };
        let path = rows[cursor].0.unwrap().to_string();
        let list = StoreList {
            state_rows: rows.len(),
            file_rows: 0,
            sections: Sections::Apart,
            rows: rows
                .iter()
                .map(|(path, open)| StoreRow {
                    path: path.map(str::to_string),
                    depth: 0,
                    name: String::new(),
                    mark: Mark::Stored,
                    written: None,
                    size: None,
                    value: Vec::new(),
                    open: *open,
                })
                .collect(),
            cursor: Some(cursor),
        };
        DataStoreScreen {
            lists: vec![list],
            files: Vec::new(),
            files_in_all: 0,
            search: None,
            merged_entry: None,
            values: 0,
            size: 0,
            calls_out: 0,
            plan_calls_out: false,
            following: true,
            selected: Some(SelectedEntry {
                reference: Some(format!("{{{{{path}.value}}}}")),
                names: vec![path.clone()],
                path,
                by: None,
                written: None,
                took_s: None,
                failed: false,
                holds: String::new(),
                only_in_expressions: false,
                usable_after: None,
                body: Body::Text("a value".to_string()),
            }),
            step: None,
            last_finished: None,
            head: oscilloscope_core::screens::TapeHead::Normal,
        }
    }

    fn press_store(
        app: &mut App,
        code: KeyCode,
        screen: &oscilloscope_core::data_store::DataStoreScreen,
    ) -> Action {
        app.handle_key(key(code), &[], &[], true, false, Some(screen))
    }

    #[test]
    fn store_moves_go_from_the_cursor_over_the_rows_that_hold_a_value() {
        let rows = [
            (Some("prime.a"), Some(false)),
            (Some("prime.b"), None),
            (None, None),
            (Some("prime.c"), None),
        ];
        for (code, from, to) in [
            (KeyCode::Down, 1, "prime.c"),
            (KeyCode::Char('j'), 0, "prime.b"),
            (KeyCode::Down, 3, "prime.c"),
            (KeyCode::Up, 3, "prime.b"),
            (KeyCode::Char('k'), 0, "prime.a"),
            (KeyCode::PageDown, 0, "prime.c"),
            (KeyCode::PageUp, 3, "prime.a"),
            (KeyCode::Home, 3, "prime.a"),
            (KeyCode::Char('g'), 3, "prime.a"),
            (KeyCode::End, 0, "prime.c"),
            (KeyCode::Char('G'), 0, "prime.c"),
        ] {
            let mut app = store_app();
            app.store_drawn.list_height = 9;
            press_store(&mut app, code, &store_of(&rows, from));
            assert_eq!(
                app.selected_path.as_deref(),
                Some(to),
                "{code:?} from {from}"
            );
            assert!(!app.follow, "{code:?} stops following");
        }
    }

    #[test]
    fn enter_folds_and_opens_a_group_and_f_follows_again() {
        let mut app = store_app();
        let rows = |open| store_of(&[(Some("prime.a"), Some(open))], 0);
        press_store(&mut app, KeyCode::Enter, &rows(false));
        assert_eq!(app.store_groups.get("prime.a"), Some(&true));
        press_store(&mut app, KeyCode::Enter, &rows(true));
        assert_eq!(app.store_groups.get("prime.a"), Some(&false));
        assert!(!app.tape_fullscreen_step, "a group has no step to open");
        press_store(&mut app, KeyCode::Down, &rows(true));
        assert!(!app.follow);
        press_store(&mut app, KeyCode::Char('f'), &rows(true));
        assert!(app.follow);
    }

    /// A running Store of two stored values, the newest `prime.b`.
    fn store_with_steps() -> oscilloscope_core::data_store::DataStoreScreen {
        let value = |second: u32| {
            let time = format!("2026-01-01T00:00:0{second}Z");
            serde_json::json!({
                "value": "a value",
                "meta": {"created_at": time, "completed_at": time, "provider": "shell"},
            })
        };
        let state = serde_json::json!({"prime": {
            "value": null,
            "meta": {"completed_at": null},
            "a": value(1),
            "b": value(2),
        }});
        let plan = oscilloscope_core::plan::PlanTree::empty();
        let mut model = oscilloscope_core::model::RunModel::new();
        let now = "2026-01-01T00:00:03Z";
        let rendered = oscilloscope_core::render::build(
            "do.yml",
            "cof",
            &plan,
            &mut model,
            Some(&state),
            oscilloscope_core::model::ProcessState::Running,
            3.0,
            now,
            &[],
        );
        oscilloscope_core::data_store::build_data_store(
            &rendered.unfolded_rows,
            &rendered.header,
            &oscilloscope_core::model::flatten_state(&state),
            &plan,
            &model,
            Some(&state),
            now,
            &Default::default(),
            oscilloscope_core::data_store::StoreView {
                follow: true,
                ..Default::default()
            },
        )
    }

    /// While osi follows, `selected_path` is the Tape's running row, not
    /// what the Store shows.
    #[test]
    fn what_the_store_shows_stays_when_f_or_enter_turns_following_off() {
        let screen = store_with_steps();
        assert_eq!(screen.selected.as_ref().unwrap().path, "prime.b");
        for (code, scroll, step_open) in [
            (KeyCode::Char('f'), None, false),
            (KeyCode::Char('f'), Some(2), false),
            (KeyCode::Char('f'), None, true),
            (KeyCode::Enter, None, false),
        ] {
            let mut app = store_app();
            app.selected_path = Some("prime.running".to_string());
            app.store_value_scroll = scroll;
            app.tape_fullscreen_step = step_open;
            press_store(&mut app, code, &screen);
            assert!(!app.follow, "{code:?}");
            assert_eq!(app.selected_path.as_deref(), Some("prime.b"), "{code:?}");
            assert_eq!(app.store_value_scroll, scroll, "{code:?}");
            assert_eq!(
                app.tape_fullscreen_step,
                step_open || code == KeyCode::Enter,
                "{code:?}"
            );
        }
        let mut app = store_app();
        press_store(
            &mut app,
            KeyCode::Enter,
            &store_of(&[(Some("input.a"), None)], 0),
        );
        assert!(app.follow, "an input has no step to open");
    }

    #[test]
    fn tab_goes_into_the_value_and_back() {
        let screen = store_of(&[(Some("prime.a"), None), (Some("prime.b"), None)], 0);
        let mut app = store_app();
        press_store(&mut app, KeyCode::Tab, &screen);
        assert_eq!(app.store_value_scroll, None, "nothing to scroll was drawn");
        app.store_drawn.value_max_scroll = Some(7);
        app.store_drawn.value_height = 5;
        press_store(&mut app, KeyCode::Tab, &screen);
        assert_eq!(app.store_value_scroll, Some(0));
        assert_eq!(app.selected_path.as_deref(), Some("prime.a"));
        assert!(!app.follow, "the value being read stays");
        for (code, at) in [
            (KeyCode::Down, 1),
            (KeyCode::PageDown, 5),
            (KeyCode::PageDown, 7),
            (KeyCode::Up, 6),
            (KeyCode::PageUp, 2),
            (KeyCode::End, 7),
            (KeyCode::Home, 0),
        ] {
            press_store(&mut app, code, &screen);
            assert_eq!(app.store_value_scroll, Some(at), "{code:?}");
        }
        assert_eq!(app.selected_path.as_deref(), Some("prime.a"));
        for back in [KeyCode::Tab, KeyCode::Esc] {
            app.store_value_scroll = Some(3);
            press_store(&mut app, back, &screen);
            assert_eq!(app.store_value_scroll, None, "{back:?}");
        }
    }

    fn search_the_store(app: &mut App, text: &str) {
        let screen = store_of(&[(Some("prime.a"), None)], 0);
        press_store(app, KeyCode::Char('/'), &screen);
        for ch in text.chars() {
            press_store(app, KeyCode::Char(ch), &screen);
        }
        press_store(app, KeyCode::Enter, &screen);
    }

    #[test]
    fn a_store_search_starts_on_enter_and_ends_on_esc() {
        let screen = store_of(&[(Some("prime.a"), None)], 0);
        let mut app = store_app();
        press_store(&mut app, KeyCode::Char('/'), &screen);
        press_store(&mut app, KeyCode::Char('q'), &screen);
        assert_eq!(app.dialog, Dialog::FilterInput("q".to_string()));
        assert_eq!(app.store_view().search, None, "nothing is searched yet");
        press_store(&mut app, KeyCode::Enter, &screen);
        assert_eq!(app.dialog, Dialog::None);
        assert_eq!(app.store_view().search, Some("q"));
        assert_eq!(app.filter, None, "the other screens' filter is its own");

        // The box opens again with the text in it, and `esc` there keeps
        // the search.
        press_store(&mut app, KeyCode::Char('/'), &screen);
        assert_eq!(app.dialog, Dialog::FilterInput("q".to_string()));
        press_store(&mut app, KeyCode::Esc, &screen);
        assert_eq!(app.store_view().search, Some("q"));

        press_store(&mut app, KeyCode::Esc, &screen);
        assert_eq!(app.store_view().search, None);

        // An emptied box ends it too.
        search_the_store(&mut app, "x");
        press_store(&mut app, KeyCode::Char('/'), &screen);
        press_store(&mut app, KeyCode::Backspace, &screen);
        press_store(&mut app, KeyCode::Enter, &screen);
        assert_eq!(app.store_search, None);
    }

    #[test]
    fn esc_leaves_the_value_before_it_ends_the_search() {
        let screen = store_of(&[(Some("prime.a"), None)], 0);
        let mut app = store_app();
        search_the_store(&mut app, "a");
        app.store_value_scroll = Some(2);
        press_store(&mut app, KeyCode::Esc, &screen);
        assert_eq!(app.store_value_scroll, None);
        assert_eq!(app.store_view().search, Some("a"));
        press_store(&mut app, KeyCode::Esc, &screen);
        assert_eq!(app.store_view().search, None);
    }

    #[test]
    fn a_group_opened_during_a_search_is_as_it_was_when_the_search_ends() {
        let mut app = store_app();
        let group = |open| store_of(&[(Some("prime.a"), Some(open))], 0);
        press_store(&mut app, KeyCode::Enter, &group(false));
        search_the_store(&mut app, "x");
        assert!(app.store_view().by_hand.unwrap().is_empty());
        press_store(&mut app, KeyCode::Enter, &group(true));
        let folded = app.store_view().by_hand.unwrap().get("prime.a");
        assert_eq!(folded, Some(&false));
        press_store(&mut app, KeyCode::Esc, &group(false));
        let opened = app.store_view().by_hand.unwrap().get("prime.a");
        assert_eq!(opened, Some(&true));
    }

    /// The row that stands for several entries is in a folded list only,
    /// and has no one value to refer to or step to open.
    #[test]
    fn enter_opens_a_merged_row_and_y_copies_nothing_from_it() {
        use oscilloscope_core::data_store::SelectedEntry;
        let mut screen = store_of(&[(Some("input"), Some(false)), (Some("prime.b"), None)], 0);
        let folded = store_of(&[(Some("input+"), Some(false)), (Some("prime.b"), None)], 0);
        screen.merged_entry = folded.selected.map(|entry| SelectedEntry {
            reference: None,
            ..entry
        });
        screen.lists.extend(folded.lists);
        let mut app = store_app();
        let copied = |app: &mut App| press_store(app, KeyCode::Char('y'), &screen);
        assert_eq!(
            copied(&mut app),
            Action::Copy("{{input.value}}".to_string())
        );
        app.store_drawn.fold = 1;
        assert_eq!(copied(&mut app), Action::None);
        press_store(&mut app, KeyCode::Enter, &screen);
        assert_eq!(app.store_groups.get("input+"), Some(&true));
        assert!(!app.tape_fullscreen_step);
    }

    #[test]
    fn y_copies_the_reference_from_the_list_and_from_the_value() {
        let screen = store_of(&[(Some("prime.a"), None)], 0);
        let mut app = store_app();
        for scroll in [None, Some(2)] {
            app.store_value_scroll = scroll;
            assert_eq!(
                press_store(&mut app, KeyCode::Char('y'), &screen),
                Action::Copy("{{prime.a.value}}".to_string())
            );
        }
        let now = std::time::Instant::now();
        app.say_copied("{{prime.a.value}}".to_string());
        assert_eq!(app.copied_reference(), Some("{{prime.a.value}}"));
        assert!(!app.advance_warnings(now));
        assert!(app.advance_warnings(now + COPIED_SHOWN * 2));
        assert_eq!(app.copied_reference(), None);
    }

    #[test]
    fn keys_of_other_screens_do_nothing_on_the_store() {
        let screen = store_of(&[(Some("prime.a"), None)], 0);
        let mut app = store_app();
        for code in "io$zve/".chars().map(KeyCode::Char) {
            press_store(&mut app, code, &screen);
        }
        for code in [KeyCode::Left, KeyCode::Right, KeyCode::Enter] {
            press_store(&mut app, code, &screen);
        }
        assert_eq!(app.selected_path, None);
        assert_eq!(app.pane, Pane::Tree);
        assert!(app.fold_enabled && !app.errors_only && !app.tape_fullscreen_step);
        assert_eq!(app.filter, None);
        assert_eq!(app.dialog, Dialog::None);
    }

    // -------------------------------------------------------------
    // Signal (issue #688)
    // -------------------------------------------------------------

    #[test]
    fn signal_zoom_in_and_out_step_through_the_ten_levels_and_clamp_at_the_fine_end() {
        let mut app = App::new(false);
        app.screen = Screen::Signal;
        assert_eq!(app.signal_column_ms, 100);
        app.signal_zoom_in();
        assert_eq!(app.signal_column_ms, 50);
        app.signal_zoom_in();
        assert_eq!(app.signal_column_ms, 50, "already the finest level");
        app.signal_zoom_out();
        app.signal_zoom_out();
        app.signal_zoom_out();
        app.signal_zoom_out();
        app.signal_zoom_out();
        app.signal_zoom_out();
        app.signal_zoom_out();
        app.signal_zoom_out();
        app.signal_zoom_out();
        assert_eq!(app.signal_column_ms, 60_000);
        assert!(!app.signal_fit_to_run);
    }

    #[test]
    fn signal_zoom_out_past_1_minute_fits_the_whole_run_then_zoom_in_returns_to_1_minute() {
        let mut app = App::new(false);
        app.screen = Screen::Signal;
        for _ in 0..9 {
            app.signal_zoom_out();
        }
        assert_eq!(
            app.signal_column_ms, 60_000,
            "the array's own coarsest entry"
        );
        app.signal_zoom_out();
        assert!(app.signal_fit_to_run, "one more '-' fits the whole run");
        app.signal_zoom_out();
        assert!(app.signal_fit_to_run, "already the coarsest zoom there is");
        app.signal_zoom_in();
        assert!(!app.signal_fit_to_run);
        assert_eq!(
            app.signal_column_ms, 60_000,
            "'+' from fit returns to 1 min"
        );
    }

    #[test]
    fn signal_zoom_out_does_nothing_once_the_window_as_last_drawn_holds_a_short_run() {
        // A 5 s run at 179 data columns and the default 100 ms per
        // column: Now sits nowhere near three quarters of the way
        // across, so the window as last drawn already holds the
        // run's own start and its own end both, and `-` must do
        // nothing.
        let mut app = App::new(false);
        app.screen = Screen::Signal;
        app.signal_terminal_width = 193; // 179 data columns
        app.signal_run_elapsed_ms = 5_000;
        app.signal_zoom_out();
        assert_eq!(app.signal_column_ms, 100, "unchanged");
        assert!(
            !app.signal_fit_to_run,
            "the window already holds the whole run"
        );
    }

    #[test]
    fn signal_zoom_out_acts_once_a_live_runs_own_start_has_scrolled_off_the_window() {
        // A live window keeps Now three quarters of the way across
        // (`trace_window_start`), so a run longer than three
        // quarters of the window's own width has its own start
        // scrolled off already, even though the run's whole length
        // would still fit a window that started at column 0: at 179
        // data columns and 100 ms per column that line is 13.425 s,
        // and 15 s crosses it. No fixed step's own window holds more
        // of a 15 s run without already holding all of it, so `-`
        // must go straight to `Whole Run`.
        let mut app = App::new(false);
        app.screen = Screen::Signal;
        app.signal_terminal_width = 193; // 179 data columns
        app.signal_run_elapsed_ms = 15_000;
        app.signal_zoom_out();
        assert!(
            app.signal_fit_to_run,
            "the run's own start is off screen, so '-' must act"
        );
    }

    #[test]
    fn signal_zoom_out_acts_once_scrubbing_back_has_left_the_runs_own_end_off_screen() {
        // Scrubbed back near the run's own start, the window
        // follows the scrub cursor instead of Now (`trace_window_
        // start`'s own `focus_col`) -- on a run many times longer
        // than the window, the window's own right edge then falls
        // far short of the run's own end, which stays off screen
        // even though the window's own left edge now sits right at
        // the run's own start.
        let mut app = App::new(false);
        app.screen = Screen::Signal;
        app.signal_terminal_width = 187; // 173 data columns
        app.signal_run_elapsed_ms = 10 * 60 * 1_000;
        app.signal_cursor_col = Some(50);
        assert!(
            !app.signal_window_holds_whole_run(),
            "the run's own end is off the scrubbed-back window"
        );
        app.signal_zoom_out();
        assert_ne!(app.signal_column_ms, 100, "'-' must act, not do nothing");
    }

    #[test]
    fn signal_zoom_out_reaches_whole_run_within_a_couple_of_steps_on_a_25s_run() {
        let mut app = App::new(false);
        app.screen = Screen::Signal;
        app.signal_terminal_width = 187;
        app.signal_run_elapsed_ms = 25_000;
        let mut steps = 0;
        while !app.signal_fit_to_run && steps < 3 {
            app.signal_zoom_out();
            steps += 1;
        }
        assert!(
            app.signal_fit_to_run,
            "a 25s run must reach Whole Run within a couple of '-' presses"
        );
    }

    #[test]
    fn signal_zoom_in_from_whole_run_lands_on_the_coarsest_step_still_under_a_10min_run() {
        let mut app = App::new(false);
        app.screen = Screen::Signal;
        app.signal_terminal_width = 187;
        app.signal_run_elapsed_ms = 10 * 60 * 1_000;
        for _ in 0..10 {
            app.signal_zoom_out();
        }
        assert!(app.signal_fit_to_run, "must have reached Whole Run by now");
        app.signal_zoom_in();
        assert!(!app.signal_fit_to_run);
        assert!(
            app.signal_step_window_ms(app.signal_column_ms) < app.signal_run_elapsed_ms,
            "'+' from Whole Run must land on a step whose own window is still smaller than the run: {} ms/col",
            app.signal_column_ms
        );
        // The next coarser fixed step would already hold more than
        // the run -- `+` must land on the coarsest one that still
        // fits, never a finer one with room to spare.
        let idx = App::SIGNAL_ZOOM_LEVELS_MS
            .iter()
            .position(|&ms| ms == app.signal_column_ms)
            .unwrap();
        if let Some(&coarser) = App::SIGNAL_ZOOM_LEVELS_MS.get(idx + 1) {
            assert!(
                app.signal_step_window_ms(coarser) >= app.signal_run_elapsed_ms,
                "the next coarser step ({coarser} ms/col) should already hold the whole run"
            );
        }
    }

    #[test]
    fn signal_home_and_end_move_the_cursor_to_the_runs_start_and_back_to_now() {
        let mut app = App::new(false);
        app.screen = Screen::Signal;
        app.signal_now_col = Some(100);
        app.handle_key(key(KeyCode::Home), &[], &[], true, false, None);
        assert_eq!(app.signal_cursor_col, Some(0));
        app.handle_key(key(KeyCode::End), &[], &[], true, false, None);
        assert_eq!(app.signal_cursor_col, None, "End returns to Now, same as n");
    }

    #[test]
    fn plus_minus_zoom_the_signal_screen_and_are_no_ops_elsewhere() {
        let mut app = App::new(false);
        app.screen = Screen::Signal;
        app.handle_key(key(KeyCode::Char('+')), &[], &[], true, false, None);
        assert_eq!(app.signal_column_ms, 50);
        app.handle_key(key(KeyCode::Char('-')), &[], &[], true, false, None);
        assert_eq!(app.signal_column_ms, 100);
        app.screen = Screen::Tape;
        app.handle_key(key(KeyCode::Char('+')), &[], &[], true, false, None);
        assert_eq!(
            app.signal_column_ms, 100,
            "+/- do nothing off the Signal screen"
        );
    }

    #[test]
    fn signal_scrub_moves_one_column_at_a_time_and_clamps_to_now_and_zero() {
        let mut app = App::new(false);
        app.screen = Screen::Signal;
        app.signal_now_col = Some(3);
        app.signal_scrub(-1);
        assert_eq!(
            app.signal_cursor_col,
            Some(2),
            "the first press off Now seeds from it"
        );
        app.signal_scrub(-1);
        app.signal_scrub(-1);
        assert_eq!(app.signal_cursor_col, Some(0));
        app.signal_scrub(-1);
        assert_eq!(app.signal_cursor_col, Some(0), "never below zero");
        app.signal_scrub(1);
        app.signal_scrub(1);
        app.signal_scrub(1);
        app.signal_scrub(1);
        assert_eq!(app.signal_cursor_col, Some(3), "never past Now");
    }

    /// #734: `signal_drawn_col` can hold a column
    /// the window has long since scrolled past (the shared tree
    /// selection's own, parked on a step that finished minutes ago)
    /// while following Now -- the first `←` must not teleport the
    /// window back to it, it must seed from Now instead.
    #[test]
    fn signal_scrub_ignores_a_drawn_col_outside_the_window() {
        let mut app = App::new(false);
        app.screen = Screen::Signal;
        app.signal_now_col = Some(21_000);
        app.signal_window_start = Some(15_750); // the window's own left edge
        app.signal_drawn_col = Some(10); // a stale selection, off screen
        app.signal_scrub(-1);
        assert_eq!(
            app.signal_cursor_col,
            Some(20_999),
            "the first press must seed from Now, not the off-screen column"
        );
    }

    /// The same first press, but the drawn column is still inside
    /// the window: it is honoured, as issue #704 rule 2 already
    /// relied on.
    #[test]
    fn signal_scrub_honours_a_drawn_col_inside_the_window() {
        let mut app = App::new(false);
        app.screen = Screen::Signal;
        app.signal_now_col = Some(21_000);
        app.signal_window_start = Some(15_750);
        app.signal_drawn_col = Some(16_000); // inside the window
        app.signal_scrub(-1);
        assert_eq!(app.signal_cursor_col, Some(15_999));
    }

    #[test]
    fn n_returns_the_signal_cursor_to_now() {
        let mut app = App::new(false);
        app.screen = Screen::Signal;
        app.signal_now_col = Some(5);
        app.signal_scrub(-2);
        assert_eq!(app.signal_cursor_col, Some(3));
        app.handle_key(key(KeyCode::Char('n')), &[], &[], true, false, None);
        assert_eq!(app.signal_cursor_col, None);
    }

    #[test]
    fn left_right_scrub_the_signal_screen_and_move_the_tree_selection_elsewhere() {
        let rows = [row("prime.a", 1, StatusKind::Done)];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.screen = Screen::Signal;
        app.signal_now_col = Some(2);
        app.handle_key(key(KeyCode::Left), &visible, &[], true, false, None);
        assert_eq!(app.signal_cursor_col, Some(1));
        app.screen = Screen::Tape;
        app.handle_key(key(KeyCode::Left), &visible, &[], true, false, None);
        assert_eq!(
            app.signal_cursor_col,
            Some(1),
            "← on another screen never touches the Signal's own cursor"
        );
    }

    /// Issue #704 rule 2: a scrub's own column must give way to a
    /// selection made through any other screen -- moving the Tape's
    /// own selection (which, unlike the no-op above, actually goes
    /// through `select_tree_path`) drops the stale scrub, so
    /// switching back to the Signal reads the new selection's own
    /// column instead of wherever the cursor was left.
    #[test]
    fn a_selection_made_elsewhere_drops_the_signals_own_stale_scrub() {
        let rows = [
            row("prime.a", 1, StatusKind::Done),
            row("prime.b", 1, StatusKind::Done),
        ];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.screen = Screen::Signal;
        app.signal_now_col = Some(5);
        app.signal_scrub(-2);
        assert_eq!(app.signal_cursor_col, Some(3));
        app.screen = Screen::Tape;
        app.handle_key(key(KeyCode::Down), &visible, &[], true, false, None);
        assert_eq!(
            app.signal_cursor_col, None,
            "a real selection elsewhere drops the stale scrub"
        );
    }

    #[test]
    fn enter_opens_and_closes_the_signal_fullscreen_step_the_same_as_the_tapes() {
        let mut app = App::new(false);
        app.screen = Screen::Signal;
        app.signal_has_step = true;
        assert!(!app.tape_fullscreen_step);
        app.handle_key(key(KeyCode::Enter), &[], &[], true, false, None);
        assert!(app.tape_fullscreen_step);
        app.handle_key(key(KeyCode::Esc), &[], &[], true, false, None);
        assert!(!app.tape_fullscreen_step);
    }

    #[test]
    fn enter_on_signal_is_a_no_op_with_no_step_under_the_cursor() {
        let mut app = App::new(false);
        app.screen = Screen::Signal;
        app.signal_has_step = false;
        app.handle_key(key(KeyCode::Enter), &[], &[], true, false, None);
        assert!(
            !app.tape_fullscreen_step,
            "nothing to open yet, so the toggle must not arm itself for later"
        );
    }

    #[test]
    fn switching_screens_resets_the_shared_fullscreen_step_toggle() {
        let mut app = App::new(false);
        app.screen = Screen::Tape;
        app.tape_fullscreen_step = true;
        app.handle_key(key(KeyCode::Char('1')), &[], &[], true, false, None);
        assert_eq!(app.screen, Screen::Signal);
        assert!(
            !app.tape_fullscreen_step,
            "the Tape's own open step view must not reappear as Signal's"
        );
    }

    /// Issue #704 rule 4: a scroll left over from one screen's own
    /// detail pane must not show up, mid-scroll, in an unrelated
    /// pane the next screen draws.
    #[test]
    fn switching_screens_resets_the_shared_details_scroll() {
        let mut app = App::new(false);
        app.screen = Screen::Flow;
        app.details_scroll = 7;
        app.handle_key(key(KeyCode::Char('0')), &[], &[], true, false, None);
        assert_eq!(app.screen, Screen::Tape);
        assert_eq!(app.details_scroll, 0);
    }

    fn select_key(code: KeyCode) -> (KeyCode, KeyModifiers) {
        (code, KeyModifiers::NONE)
    }

    #[test]
    fn select_cursor_clamps_at_both_ends() {
        let mut state = SelectState::new(1);
        let (code, modifiers) = select_key(KeyCode::Up);
        state.handle_key(code, modifiers, false, 2, false);
        assert_eq!(state.cursor, 0);
        let (code, modifiers) = select_key(KeyCode::Up);
        state.handle_key(code, modifiers, false, 2, false);
        assert_eq!(state.cursor, 0, "cursor must not go below 0");
        let (code, modifiers) = select_key(KeyCode::End);
        state.handle_key(code, modifiers, false, 2, false);
        assert_eq!(state.cursor, 2);
        let (code, modifiers) = select_key(KeyCode::Down);
        state.handle_key(code, modifiers, false, 2, false);
        assert_eq!(state.cursor, 2, "cursor must not go past max_index");
    }

    #[test]
    fn select_enter_on_all_opens_the_all_screen() {
        let mut state = SelectState::new(0);
        let (code, modifiers) = select_key(KeyCode::Enter);
        assert_eq!(
            state.handle_key(code, modifiers, false, 2, false),
            SelectKeyOutcome::OpenAll
        );
    }

    #[test]
    fn select_enter_on_a_run_row_attaches_it() {
        let mut state = SelectState::new(1);
        let (code, modifiers) = select_key(KeyCode::Enter);
        assert_eq!(
            state.handle_key(code, modifiers, false, 2, false),
            SelectKeyOutcome::AttachRun(0)
        );
    }

    #[test]
    fn select_enter_on_an_open_recent_row_attaches_it() {
        let mut state = SelectState::new(0);
        let (code, modifiers) = select_key(KeyCode::Enter);
        assert_eq!(
            state.handle_key(code, modifiers, true, 0, true),
            SelectKeyOutcome::AttachRecent(0)
        );
    }

    #[test]
    fn select_enter_on_a_recent_row_that_cannot_be_opened_is_inert() {
        let mut state = SelectState::new(0);
        let (code, modifiers) = select_key(KeyCode::Enter);
        assert_eq!(
            state.handle_key(code, modifiers, true, 0, false),
            SelectKeyOutcome::None
        );
    }

    #[test]
    fn select_q_quits_at_once_with_exit_0() {
        let mut state = SelectState::new(1);
        let (code, modifiers) = select_key(KeyCode::Char('q'));
        assert_eq!(
            state.handle_key(code, modifiers, false, 2, false),
            SelectKeyOutcome::Quit(0)
        );
    }

    #[test]
    fn select_ctrl_c_quits_with_exit_130_even_with_help_open() {
        let mut state = SelectState::new(1);
        state.help_open = true;
        assert_eq!(
            state.handle_key(KeyCode::Char('c'), KeyModifiers::CONTROL, false, 2, false),
            SelectKeyOutcome::Quit(130)
        );
        assert!(!state.help_open, "Ctrl-C must not merely dismiss Help");
    }

    #[test]
    fn select_capital_t_cycles_the_theme_even_with_help_open() {
        let mut state = SelectState::new(1);
        state.help_open = true;
        let (code, modifiers) = select_key(KeyCode::Char('T'));
        assert_eq!(
            state.handle_key(code, modifiers, false, 2, false),
            SelectKeyOutcome::CycleTheme
        );
        assert!(
            state.help_open,
            "T must leave Help open, unlike every other key"
        );
    }

    #[test]
    fn select_a_plain_c_and_number_keys_do_nothing() {
        let mut state = SelectState::new(1);
        for code in [
            KeyCode::Char('c'),
            KeyCode::Char('0'),
            KeyCode::Char('1'),
            KeyCode::Char('2'),
            KeyCode::Char('3'),
        ] {
            assert_eq!(
                state.handle_key(code, KeyModifiers::NONE, false, 2, false),
                SelectKeyOutcome::None
            );
        }
        assert_eq!(
            state.cursor, 1,
            "none of these keys may move the cursor either"
        );
    }

    #[test]
    fn select_any_other_key_closes_help_without_acting_on_it() {
        let mut state = SelectState::new(1);
        state.help_open = true;
        assert_eq!(
            state.handle_key(KeyCode::Enter, KeyModifiers::NONE, false, 2, false),
            SelectKeyOutcome::None
        );
        assert!(!state.help_open);
        assert_eq!(
            state.cursor, 1,
            "the key that closed Help must not also act"
        );
    }

    fn all_key(code: KeyCode) -> (KeyCode, KeyModifiers) {
        (code, KeyModifiers::NONE)
    }

    #[test]
    fn all_0_to_3_set_the_shared_screen() {
        let mut state = AllState::new();
        for (ch, expected) in [
            ('1', oscilloscope_core::screens::Screen::Signal),
            ('2', oscilloscope_core::screens::Screen::Flow),
            ('3', oscilloscope_core::screens::Screen::Store),
            ('0', oscilloscope_core::screens::Screen::Tape),
        ] {
            let (code, modifiers) = all_key(KeyCode::Char(ch));
            state.handle_key(code, modifiers, 3, 6, 1);
            assert_eq!(state.screen, expected);
        }
    }

    #[test]
    fn all_right_wraps_within_the_row() {
        let mut state = AllState::new();
        state.focus = 2; // last column of a 3-wide row
        let (code, modifiers) = all_key(KeyCode::Right);
        state.handle_key(code, modifiers, 3, 6, 1);
        assert_eq!(state.focus, 0, "wraps to the first column of the same row");
    }

    #[test]
    fn all_left_wraps_within_the_row() {
        let mut state = AllState::new();
        state.focus = 0;
        let (code, modifiers) = all_key(KeyCode::Left);
        state.handle_key(code, modifiers, 3, 6, 1);
        assert_eq!(state.focus, 2, "wraps to the last column of the same row");
    }

    #[test]
    fn all_down_moves_a_full_row_and_wraps() {
        let mut state = AllState::new();
        state.focus = 1; // row 0, col 1
        let (code, modifiers) = all_key(KeyCode::Down);
        state.handle_key(code, modifiers, 3, 6, 1);
        assert_eq!(state.focus, 4, "row 1, same column");
        state.handle_key(code, modifiers, 3, 6, 1);
        assert_eq!(state.focus, 1, "wraps back to row 0");
    }

    #[test]
    fn all_up_moves_a_full_row_and_wraps() {
        let mut state = AllState::new();
        state.focus = 1; // row 0, col 1
        let (code, modifiers) = all_key(KeyCode::Up);
        state.handle_key(code, modifiers, 3, 6, 1);
        assert_eq!(state.focus, 4, "wraps up to the last row, same column");
    }

    #[test]
    fn all_enter_opens_the_focused_tile() {
        let mut state = AllState::new();
        state.focus = 2;
        let (code, modifiers) = all_key(KeyCode::Enter);
        assert_eq!(
            state.handle_key(code, modifiers, 3, 6, 1),
            AllKeyOutcome::Open(2)
        );
    }

    #[test]
    fn all_enter_does_nothing_with_no_tiles_on_the_page() {
        let mut state = AllState::new();
        let (code, modifiers) = all_key(KeyCode::Enter);
        assert_eq!(
            state.handle_key(code, modifiers, 3, 0, 1),
            AllKeyOutcome::None
        );
    }

    #[test]
    fn all_esc_goes_back_to_select() {
        let mut state = AllState::new();
        let (code, modifiers) = all_key(KeyCode::Esc);
        assert_eq!(
            state.handle_key(code, modifiers, 3, 6, 1),
            AllKeyOutcome::BackToSelect
        );
    }

    #[test]
    fn all_q_quits_at_once_with_no_confirm() {
        let mut state = AllState::new();
        let (code, modifiers) = all_key(KeyCode::Char('q'));
        assert_eq!(
            state.handle_key(code, modifiers, 3, 6, 1),
            AllKeyOutcome::Quit(0)
        );
    }

    #[test]
    fn all_u_opens_the_combined_signal() {
        let mut state = AllState::new();
        let (code, modifiers) = all_key(KeyCode::Char('u'));
        assert_eq!(
            state.handle_key(code, modifiers, 3, 6, 1),
            AllKeyOutcome::Combined
        );
    }

    #[test]
    fn combined_right_scrubs_from_now_and_left_scrubs_back() {
        let mut state = CombinedState::new();
        let (code, modifiers) = all_key(KeyCode::Right);
        state.handle_key(code, modifiers, 6, 27, 150);
        assert_eq!(state.scrub_col, Some(28));
        let (code, modifiers) = all_key(KeyCode::Left);
        state.handle_key(code, modifiers, 6, 27, 150);
        assert_eq!(state.scrub_col, Some(27));
    }

    #[test]
    fn combined_scrub_never_passes_max_col() {
        let mut state = CombinedState::new();
        state.scrub_col = Some(150);
        let (code, modifiers) = all_key(KeyCode::Right);
        state.handle_key(code, modifiers, 6, 27, 150);
        assert_eq!(state.scrub_col, Some(150));
    }

    #[test]
    fn combined_n_returns_to_now() {
        let mut state = CombinedState::new();
        state.scrub_col = Some(10);
        let (code, modifiers) = all_key(KeyCode::Char('n'));
        state.handle_key(code, modifiers, 6, 27, 150);
        assert_eq!(state.scrub_col, None);
    }

    #[test]
    fn combined_up_down_move_the_cursor_and_wrap() {
        let mut state = CombinedState::new();
        let (code, modifiers) = all_key(KeyCode::Up);
        state.handle_key(code, modifiers, 6, 27, 150);
        assert_eq!(
            state.cursor_run, 5,
            "up from the first run wraps to the last"
        );
        let (code, modifiers) = all_key(KeyCode::Down);
        state.handle_key(code, modifiers, 6, 27, 150);
        assert_eq!(
            state.cursor_run, 0,
            "down from the last run wraps to the first"
        );
    }

    #[test]
    fn combined_enter_opens_the_selected_run() {
        let mut state = CombinedState::new();
        state.cursor_run = 2;
        let (code, modifiers) = all_key(KeyCode::Enter);
        assert_eq!(
            state.handle_key(code, modifiers, 6, 27, 150),
            CombinedKeyOutcome::Open(2)
        );
    }

    #[test]
    fn combined_esc_goes_back_to_the_tiles() {
        let mut state = CombinedState::new();
        let (code, modifiers) = all_key(KeyCode::Esc);
        assert_eq!(
            state.handle_key(code, modifiers, 6, 27, 150),
            CombinedKeyOutcome::BackToTiles
        );
    }

    #[test]
    fn combined_q_quits_at_once() {
        let mut state = CombinedState::new();
        let (code, modifiers) = all_key(KeyCode::Char('q'));
        assert_eq!(
            state.handle_key(code, modifiers, 6, 27, 150),
            CombinedKeyOutcome::Quit(0)
        );
    }

    #[test]
    fn all_page_down_and_up_turn_the_page_and_reset_focus() {
        let mut state = AllState::new();
        state.focus = 4;
        let (code, modifiers) = all_key(KeyCode::PageDown);
        state.handle_key(code, modifiers, 3, 6, 3);
        assert_eq!(state.page, 1);
        assert_eq!(state.focus, 0);
        let (code, modifiers) = all_key(KeyCode::PageUp);
        state.handle_key(code, modifiers, 3, 6, 3);
        assert_eq!(state.page, 0);
        let (code, modifiers) = all_key(KeyCode::PageUp);
        state.handle_key(code, modifiers, 3, 6, 3);
        assert_eq!(state.page, 2, "wraps to the last page");
    }

    #[test]
    fn all_ctrl_c_quits_with_exit_130_even_with_help_open() {
        let mut state = AllState::new();
        state.help_open = true;
        assert_eq!(
            state.handle_key(KeyCode::Char('c'), KeyModifiers::CONTROL, 3, 6, 1),
            AllKeyOutcome::Quit(130)
        );
        assert!(!state.help_open);
    }

    #[test]
    fn all_any_key_closes_help_without_acting_on_it() {
        let mut state = AllState::new();
        state.help_open = true;
        let (code, modifiers) = all_key(KeyCode::Enter);
        assert_eq!(
            state.handle_key(code, modifiers, 3, 6, 1),
            AllKeyOutcome::None
        );
        assert!(!state.help_open);
    }

    #[test]
    fn all_capital_t_cycles_the_theme_even_with_help_open() {
        let mut state = AllState::new();
        state.help_open = true;
        let (code, modifiers) = all_key(KeyCode::Char('T'));
        assert_eq!(
            state.handle_key(code, modifiers, 3, 6, 1),
            AllKeyOutcome::CycleTheme
        );
        assert!(
            state.help_open,
            "T must leave Help open, unlike every other key"
        );
    }

    #[test]
    fn combined_capital_t_cycles_the_theme_even_with_help_open() {
        let mut state = CombinedState::new();
        state.help_open = true;
        let (code, modifiers) = all_key(KeyCode::Char('T'));
        assert_eq!(
            state.handle_key(code, modifiers, 6, 27, 150),
            CombinedKeyOutcome::CycleTheme
        );
        assert!(
            state.help_open,
            "T must leave Help open, unlike every other key"
        );
    }

    // -------------------------------------------------------------
    // Issue #716: Tab focuses the Tape's own detail pane
    // -------------------------------------------------------------

    #[test]
    fn tab_focuses_the_tape_detail_pane_and_down_scrolls_it_while_the_list_selection_stays() {
        let rows = [
            row("prime.a", 1, StatusKind::Done),
            row("prime.b", 1, StatusKind::Done),
        ];
        let visible: Vec<&Row> = rows.iter().collect();
        let mut app = App::new(false);
        app.tape_detail_visible = true;
        app.handle_key(key(KeyCode::Down), &visible, &[], true, false, None);
        assert_eq!(app.selected_path.as_deref(), Some("prime.a"));
        assert_eq!(app.pane, Pane::Tree);
        app.handle_key(key(KeyCode::Tab), &visible, &[], true, false, None);
        assert_eq!(app.pane, Pane::Details);
        app.handle_key(key(KeyCode::Down), &visible, &[], true, false, None);
        // The list's own selection never moves while the pane has focus.
        assert_eq!(app.selected_path.as_deref(), Some("prime.a"));
        assert_eq!(app.details_scroll, 1);
        app.handle_key(key(KeyCode::Tab), &visible, &[], true, false, None);
        assert_eq!(app.pane, Pane::Tree);
        app.handle_key(key(KeyCode::Down), &visible, &[], true, false, None);
        // `↓` now moves the list again, not the pane's own scroll,
        // and the new selection resets the scroll it gave back.
        assert_eq!(app.selected_path.as_deref(), Some("prime.b"));
        assert_eq!(app.details_scroll, 0);
    }

    #[test]
    fn tab_does_nothing_below_100_columns_where_the_detail_pane_never_draws() {
        let mut app = App::new(false);
        app.tape_detail_visible = false;
        app.handle_key(key(KeyCode::Tab), &[], &[], true, false, None);
        assert_eq!(app.pane, Pane::Tree);
    }

    #[test]
    fn esc_with_the_tape_detail_pane_focused_returns_to_the_list_without_leaving_the_screen() {
        let mut app = App::new(false);
        app.pane = Pane::Details;
        let action = app.handle_key(key(KeyCode::Esc), &[], &[], true, false, None);
        assert_eq!(app.pane, Pane::Tree);
        assert_eq!(action, Action::None);
    }

    #[test]
    fn tab_does_nothing_on_a_screen_with_no_detail_pane_focus_of_its_own() {
        let mut app = App::new(false);
        app.screen = Screen::Store;
        app.handle_key(key(KeyCode::Tab), &[], &[], true, false, None);
        assert_eq!(app.pane, Pane::Tree);
    }

    #[test]
    fn tab_does_nothing_while_the_full_screen_step_is_open() {
        let mut app = App::new(false);
        app.tape_fullscreen_step = true;
        app.handle_key(key(KeyCode::Tab), &[], &[], true, false, None);
        assert_eq!(app.pane, Pane::Tree);
    }

    #[test]
    fn switching_screens_drops_the_tape_detail_pane_focus() {
        let mut app = App::new(false);
        app.pane = Pane::Details;
        app.handle_key(key(KeyCode::Char('1')), &[], &[], true, false, None);
        assert_eq!(app.pane, Pane::Tree);
    }

    #[test]
    fn selecting_a_new_row_resets_the_tape_detail_pane_bottom_tracking() {
        let mut app = App::new(false);
        app.tape_detail_bottom = 3;
        app.select_tree_path(Some("prime.a".to_string()));
        assert_eq!(app.tape_detail_bottom, usize::MAX);
    }

    /// Issue #872's own criterion: `/` finds a step its phase folds,
    /// by its own name.
    #[test]
    fn tape_row_matching_filter_finds_a_folded_step_by_its_name() {
        let mut screen = tape_screen_of_wrapup();
        assert_eq!(
            tape_row_matching_filter(&screen, "notify").as_deref(),
            Some("prime.wrapup.notify")
        );
        assert_eq!(
            tape_row_matching_filter(&screen, "WRAP").as_deref(),
            Some("prime.wrapup.cleanup")
        );
        assert_eq!(tape_row_matching_filter(&screen, "nonexistent"), None);
        screen.record.phases.clear();
        assert_eq!(tape_row_matching_filter(&screen, "notify"), None);
    }
    #[test]
    fn enter_on_a_tape_phase_opens_and_closes_its_steps() {
        let mut app = App::new(false);
        app.screen = Screen::Tape;
        app.tape_phases.insert("prime.wrapup".to_string());
        app.selected_path = Some("prime.wrapup".to_string());
        app.handle_key(key(KeyCode::Enter), &[], &[], true, false, None);
        assert!(app.tape_opened.contains("prime.wrapup"));
        assert!(!app.tape_fullscreen_step);
        app.handle_key(key(KeyCode::Enter), &[], &[], true, false, None);
        assert!(app.tape_opened.is_empty());
    }
}
