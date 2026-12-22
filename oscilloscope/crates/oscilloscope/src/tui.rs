//! Lays out one `RenderState` (DESIGN.md §6.3): the header, the plan
//! tree and details panes, the log pane, and the key's own overlays
//! (help, both confirms, the full-value view, the filter prompt).
//! The only module in this crate that imports `ratatui` widgets
//! directly, mirroring `oscilloscope-core`'s own "no terminal code"
//! split one level up.

use oscilloscope_core::model::{RunStatus, StatusKind};
use oscilloscope_core::render::Details;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};

use crate::keys::{App, Dialog, Pane};
use crate::theme::Theme;

/// Everything a draw function needs to style a cell: the active
/// theme. Threaded by reference through every `draw_*` function
/// below so none of them ever reach for a `Color::` literal of
/// their own.
pub struct DrawCtx<'a> {
    pub theme: &'a Theme,
    /// `t`'s own banner (issue #535): the theme's name, shown in the
    /// header for about 2 seconds after a switch. `None` the rest of
    /// the time.
    pub theme_banner: Option<&'a str>,
    /// Resolves a clock time to this run's own local calendar time
    /// (issue #613): the real system zone in production
    /// (`main::LocalZone`), a fixed offset in tests.
    pub zone: &'a dyn oscilloscope_core::format::ClockZone,
    /// `--no-animation` (issue #626): the header line's own scope-icon
    /// trace draws as a static `◉` instead of an animated braille row.
    pub no_animation: bool,
}

/// A fixed UTC offset for tests that need a [`oscilloscope_core::
/// format::ClockZone`] (issue #613) -- the real system zone is
/// `main::LocalZone`, never used in these tests, so every clock-time
/// assertion here is independent of the machine's own `TZ`.
#[cfg(test)]
fn test_zone() -> chrono::FixedOffset {
    chrono::FixedOffset::east_opt(0).unwrap()
}

/// A run's header for a pane test: `run.yml` on `cof`, started at
/// `2026-01-01T00:00:00Z`, with `label` as the run's own name and
/// `description` as the document's own.
#[cfg(test)]
fn test_run_header(
    label: Option<&str>,
    description: Option<&str>,
) -> oscilloscope_core::render::Header {
    let plan = oscilloscope_core::plan::PlanTree::empty();
    let mut model = oscilloscope_core::model::RunModel::new();
    model.observe_event(&oscilloscope_core::observe::Event::RunStart {
        ts: "2026-01-01T00:00:00Z".to_string(),
        run_id: "936ff268-5f52-479a-887f-fda1a47dae63".to_string(),
        pid: None,
        engine: None,
        config: None,
        label: label.map(str::to_string),
    });
    let mut header = oscilloscope_core::render::build(
        "run.yml",
        "cof",
        &plan,
        &mut model,
        None,
        oscilloscope_core::model::ProcessState::Running,
        5.0,
        "2026-01-01T00:00:05Z",
        &[],
    )
    .header;
    header.description = description.map(str::to_string);
    header
}

// ---------------------------------------------------------------------
// The Tape (screen 0, issue #678)
// ---------------------------------------------------------------------

/// §3.7's glyph table: a decision/loop's own glyph comes from
/// `RowKind`, regardless of status; everything else comes from
/// `StatusKind` alone.
pub(crate) fn tape_glyph(kind: oscilloscope_core::render::RowKind, status: StatusKind) -> char {
    use oscilloscope_core::render::RowKind;
    // §3.7: ahead/queued/skipped reads `·` regardless of kind -- a
    // decision or loop not yet reached never shows its own `◆`/`⟳`.
    if matches!(status, StatusKind::Pending | StatusKind::Skipped) {
        return '·';
    }
    match kind {
        RowKind::If => '◆',
        RowKind::Loop => '⟳',
        _ => match status {
            StatusKind::Done => '✓',
            StatusKind::Failed | StatusKind::Cancelled | StatusKind::Aborted => '✗',
            StatusKind::FailedHandled => '✗',
            StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued => '●',
            StatusKind::Pending | StatusKind::Skipped => '·',
        },
    }
}

/// §3.7's glyph colour: a decision/loop's own accent, `fg.faint` for
/// ahead/skipped, the status colour for everything else -- a handled
/// failure reads `status.warning`, not `status.error` (§3.6/§3.7).
pub(crate) fn tape_glyph_style(
    kind: oscilloscope_core::render::RowKind,
    status: StatusKind,
    theme: &Theme,
) -> Style {
    use oscilloscope_core::render::RowKind;
    if matches!(status, StatusKind::Pending | StatusKind::Skipped) {
        return Style::default().fg(theme.dim);
    }
    match kind {
        RowKind::If | RowKind::Loop => Style::default()
            .fg(theme.accent_secondary)
            .add_modifier(Modifier::BOLD),
        _ => match status {
            StatusKind::Done => Style::default().fg(theme.status_done),
            StatusKind::Failed | StatusKind::Cancelled | StatusKind::Aborted => Style::default()
                .fg(theme.status_failed)
                .add_modifier(Modifier::BOLD),
            StatusKind::FailedHandled => Style::default().fg(theme.warning),
            StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued => {
                Style::default()
                    .fg(theme.accent_primary)
                    .add_modifier(Modifier::BOLD)
            }
            StatusKind::Pending | StatusKind::Skipped => Style::default().fg(theme.dim),
        },
    }
}

fn tape_status_text(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Running => "Running",
        RunStatus::Ok => "Ended",
        RunStatus::Failed => "Failed",
        RunStatus::Cancelled => "Cancelled",
        RunStatus::Aborted => "Aborted",
    }
}

/// The header band (§3.1): ` osi  <where> · <status>` on the left, on
/// `statusbar.bg`; the screen chip and the clock on the right.
fn draw_tape_header_band(
    frame: &mut Frame,
    area: Rect,
    header: &oscilloscope_core::render::Header,
    chip: &str,
    now: &str,
    icon_frame: u64,
    ctx: &DrawCtx,
) {
    let bg = ctx.theme.statusbar_bg;
    let base = Style::default().bg(bg).fg(ctx.theme.statusbar_fg);
    // §3.1: "◌ Starting 0.0s" before the run's own first event, never
    // `RunStatus`'s own "Running" (true only once it's actually
    // under way) -- the same `run_start_ts.is_none()` the Tape's own
    // head rule already keys off of.
    // Scoped to the Tape itself: Flow/Signal/Store's own existing
    // "Running" reading, even before any state has arrived at all
    // (a state-only poll's very first frame), is unrelated to issue
    // #678's own Starting state and keeps its pre-existing meaning.
    let starting =
        chip == "TAPE" && header.run_start_ts.is_none() && header.status == RunStatus::Running;
    let (glyph, color, status_word) = if starting {
        ('◌', ctx.theme.fg_muted, "Starting")
    } else {
        match header.status {
            RunStatus::Running => (
                '●',
                ctx.theme.accent_primary,
                tape_status_text(header.status),
            ),
            RunStatus::Ok => ('✓', ctx.theme.status_done, tape_status_text(header.status)),
            _ => (
                '✗',
                ctx.theme.status_failed,
                tape_status_text(header.status),
            ),
        }
    };
    // Issue #677, §9.1: the animated trace takes the
    // `osi` word's own cells while animation is on; the word returns
    // under `--no-animation`.
    let osi_text = if ctx.no_animation {
        " osi  ".to_string()
    } else {
        format!(
            " {}  ",
            oscilloscope_core::icon::header_trace_text(
                icon_frame,
                header.status == RunStatus::Running,
                true
            )
        )
    };
    let osi_color = if ctx.no_animation {
        ctx.theme.accent_primary
    } else {
        crate::icon::trace_color(header.status, ctx.theme)
    };
    let osi_span = Span::styled(
        osi_text,
        Style::default()
            .fg(osi_color)
            .bg(bg)
            .add_modifier(Modifier::BOLD),
    );
    let where_separator = Span::styled("· ", Style::default().fg(ctx.theme.dim).bg(bg));
    let left_after_name = vec![
        Span::styled(
            format!("{glyph} {status_word} "),
            Style::default()
                .fg(color)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            oscilloscope_core::format::format_duration(header.elapsed_s),
            Style::default().fg(ctx.theme.text).bg(bg),
        ),
    ];
    // `t`'s own banner (issue #535), now `T`'s: shown for about 2
    // seconds after a theme switch, reserved out of `pad` the same
    // way the old one-line header did so it never overflows the
    // band together with the clock.
    let banner_text = ctx
        .theme_banner
        .map(|name| format!("theme: {name}  "))
        .unwrap_or_default();
    let clock_text =
        oscilloscope_core::format::format_clock_time(now, ctx.zone).unwrap_or_default();
    let chip_text = format!("  {chip}  ");
    let right_width = banner_text.chars().count()
        + chip_text.chars().count()
        + 2
        + clock_text.chars().count()
        + 1;
    // Issue #908: the run's own name (its label: the document's
    // rendered `name:`, or `--label`) stands where the document's
    // file name otherwise does; with no name the file name stays.
    let where_text = header
        .label
        .clone()
        .unwrap_or_else(|| header.document.clone());
    let where_width = oscilloscope_core::names::display_width(&where_text);
    let fixed_width: usize = osi_span.content.chars().count()
        + where_separator.content.chars().count()
        + left_after_name
            .iter()
            .map(|s| s.content.chars().count())
            .sum::<usize>();
    // A long run name is cut with `⋯` by display cell, only once the
    // generated name below has already been dropped, so the clock on
    // the right is never clipped for it. A file name is never cut.
    let where_room = (area.width as usize).saturating_sub(fixed_width + right_width + 1);
    let where_text = if header.label.is_some() && where_width > where_room {
        oscilloscope_core::names::truncate_display_width(&where_text, where_room.max(1))
    } else {
        where_text
    };
    let where_width = oscilloscope_core::names::display_width(&where_text);
    // Issue #717: a run's own generated name (`amber-falcon`), after
    // the run's own name or file name, once its `run_start` is known
    // -- never a suffix here, since this header is always exactly
    // one run and has nothing on screen to collide with. The clock is
    // never clipped for it: it gives way first, cut with `⋯` by
    // display cell once there isn't room for it whole, and dropped
    // outright (with its own `· ` separator) once fewer than 4 cells
    // remain.
    let available_for_name =
        (area.width as usize).saturating_sub(fixed_width + where_width + 1 + right_width);
    let name_block: Vec<Span<'static>> = match header
        .run_id
        .as_deref()
        .map(oscilloscope_core::names::run_name)
    {
        Some(name) if available_for_name >= oscilloscope_core::names::display_width(&name) + 3 => {
            vec![
                Span::styled(
                    format!("{name} "),
                    Style::default().fg(ctx.theme.text).bg(bg),
                ),
                Span::styled("· ", Style::default().fg(ctx.theme.dim).bg(bg)),
            ]
        }
        Some(name) if available_for_name >= 4 => {
            let cut = oscilloscope_core::names::truncate_display_width(
                &name,
                available_for_name.saturating_sub(3),
            );
            vec![
                Span::styled(
                    format!("{cut} "),
                    Style::default().fg(ctx.theme.text).bg(bg),
                ),
                Span::styled("· ", Style::default().fg(ctx.theme.dim).bg(bg)),
            ]
        }
        _ => Vec::new(),
    };
    let where_span = Span::styled(
        format!("{where_text} "),
        Style::default().fg(ctx.theme.text).bg(bg),
    );
    let mut left: Vec<Span<'static>> = vec![osi_span, where_span, where_separator]
        .into_iter()
        .chain(name_block)
        .chain(left_after_name)
        .collect();
    let left_width: usize = (left
        .iter()
        .map(|s| s.content.chars().count())
        .sum::<usize>()
        + where_width)
        .saturating_sub(where_text.chars().count());
    let pad = (area.width as usize).saturating_sub(left_width + right_width);
    left.push(Span::styled(
        " ".repeat(pad),
        Style::default().fg(ctx.theme.text).bg(bg),
    ));
    if !banner_text.is_empty() {
        left.push(Span::styled(
            banner_text,
            Style::default().fg(ctx.theme.dim).bg(bg),
        ));
    }
    left.push(Span::styled(
        chip_text,
        Style::default()
            .fg(ctx.theme.on_accent)
            .bg(ctx.theme.accent_secondary),
    ));
    left.push(Span::styled(format!("  {clock_text} "), base));
    frame.render_widget(Paragraph::new(Line::from(left)).style(base), area);
}

/// The status line's own run-end chrome (DESIGN.md §2.1), shared by
/// every screen that watches a run -- `Some` for Starting/Ended/
/// Failed, `None` for Normal, where a caller falls back to its own
/// "newest finished step" line instead (the Tape's own row-based
/// one, the Flow's/Signal's own `last_finished`-based one).
fn shared_run_chrome_status_spans(
    head: &oscilloscope_core::screens::TapeHead,
    header: &oscilloscope_core::render::Header,
    ctx: &DrawCtx,
) -> Option<Vec<Span<'static>>> {
    use oscilloscope_core::screens::TapeHead;
    match head {
        TapeHead::Starting => Some(vec![
            Span::styled(
                " engine launching · waiting for the first event ",
                Style::default().fg(ctx.theme.text),
            ),
            Span::styled(
                format!("· {}", header.engine),
                Style::default().fg(ctx.theme.dim),
            ),
        ]),
        TapeHead::Ended {
            ok,
            duration_s,
            handled_failure,
        } => {
            let total = header.tokens_sent + header.tokens_received;
            let word = if *ok {
                "ok"
            } else {
                match header.status {
                    RunStatus::Cancelled => "cancelled",
                    _ => "aborted",
                }
            };
            let (glyph, glyph_style) = if *ok {
                ('✓', Style::default().fg(ctx.theme.status_done))
            } else {
                ('✗', Style::default().fg(ctx.theme.status_failed))
            };
            let mut spans = vec![
                Span::styled(format!(" {glyph} "), glyph_style),
                Span::styled(
                    format!(
                        "run {word} · {} · {} ",
                        oscilloscope_core::format::format_tokens(total),
                        oscilloscope_core::format::format_duration(*duration_s)
                    ),
                    Style::default().fg(ctx.theme.text),
                ),
            ];
            if let Some((label, _)) = handled_failure {
                spans.push(Span::styled(
                    format!("· 1 handled failure · {label}"),
                    Style::default().fg(ctx.theme.dim),
                ));
            }
            Some(spans)
        }
        TapeHead::Failed {
            error,
            failing_path,
        } => {
            let label = failing_path
                .as_deref()
                .map(|p| p.rsplit('.').next().unwrap_or(p).to_string())
                .unwrap_or_default();
            // The status line reads one line; a structured dump
            // after the engine's own prose (a Python-style `[...]`
            // repr of an allowlist, say) isn't part of it -- the
            // detail pane's own Error block still quotes `error` in
            // full.
            let summary = error.split('[').next().unwrap_or(error).trim_end();
            Some(vec![
                Span::styled(" ✗ ", Style::default().fg(ctx.theme.status_failed)),
                Span::styled(
                    format!("run failed · {label} "),
                    Style::default().fg(ctx.theme.text),
                ),
                Span::styled(format!("· {summary}"), Style::default().fg(ctx.theme.dim)),
            ])
        }
        TapeHead::Normal => None,
    }
}

/// A run osi couldn't compile a plan for says so on the status line
/// of every screen (issue #933, DESIGN.md §6.3h), in place of
/// whatever that line would otherwise read.
fn draw_plan_notice_status_line(frame: &mut Frame, area: Rect, notice: &str, ctx: &DrawCtx) {
    let text = oscilloscope_core::names::truncate_display_width(
        &format!(" ▸ {notice}"),
        area.width as usize,
    );
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            text,
            Style::default().fg(ctx.theme.warning),
        ))),
        area,
    );
}

/// The status line (§3.2): the newest finished row, with its tokens
/// and age -- never key instructions, which belong to the key bar.
/// Unchanged by `follow`: issue #678's own golden frames select a
/// row with `follow` explicitly off (a real selection always turns
/// it off) and still read the same finished-step line, so this
/// never varies with it either.
#[allow(clippy::too_many_arguments)]
fn draw_tape_status_line(
    frame: &mut Frame,
    area: Rect,
    screen: &oscilloscope_core::screens::TapeScreen,
    header: &oscilloscope_core::render::Header,
    narrow: bool,
    dialog_open: bool,
    plan_notice: Option<&str>,
    ctx: &DrawCtx,
    now: &str,
) {
    if let Some(notice) = plan_notice {
        draw_plan_notice_status_line(frame, area, notice, ctx);
        return;
    }
    if let Some(spans) = shared_run_chrome_status_spans(&screen.head, header, ctx) {
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
        return;
    }
    // §5: 60-79 columns drops the tokens, the same "info column"
    // narrowing the list's own rows get.
    let line = FinishedStepLine {
        last: screen.last_finished.as_ref(),
        run: None,
        tokens: !narrow,
        dialog_open,
    };
    draw_finished_step_line(frame, area, &line, now, ctx);
}

/// What the status line (§3.2) says of the newest finished step.
pub(crate) struct FinishedStepLine<'a> {
    pub(crate) last: Option<&'a oscilloscope_core::screens::SignalLastFinished>,
    /// The step's run, on a screen of several.
    pub(crate) run: Option<&'a str>,
    pub(crate) tokens: bool,
    /// Under a dialog every word is `fg.faint`; the blank after them
    /// keeps its brightness.
    pub(crate) dialog_open: bool,
}

/// The newest finished step with its tokens and age, on every screen.
/// Too narrow a line shortens the step's name and drops the tokens
/// and the age ([`oscilloscope_core::step_name::StepName::fit`]). The
/// run's name is cut before the step's item is.
pub(crate) fn draw_finished_step_line(
    frame: &mut Frame,
    area: Rect,
    line: &FinishedStepLine<'_>,
    now: &str,
    ctx: &DrawCtx,
) {
    use oscilloscope_core::format::{format_duration, format_tokens_arrow};
    use oscilloscope_core::names::{display_width, truncate_display_width};
    let Some(last) = line.last else {
        frame.render_widget(Paragraph::new(Line::from("")), area);
        return;
    };
    let tokens = last
        .tokens
        .filter(|_| line.tokens)
        .map(|(sent, received)| {
            format!(
                " · ↑{} ↓{}",
                format_tokens_arrow(sent),
                format_tokens_arrow(received)
            )
        })
        .unwrap_or_default();
    let age = last
        .ts
        .as_deref()
        .and_then(|t| oscilloscope_core::observe::duration_seconds(t, now))
        .map(|a| format!(" · {} ago", format_duration(a)))
        .unwrap_or_default();
    let glyph = format!(" {} ", tape_glyph(last.kind, last.status));
    let room = (area.width as usize).saturating_sub(display_width(&glyph));
    let run_room = room.saturating_sub(last.name.least_width());
    let run = match line.run {
        Some(run) if display_width(run) + 3 <= run_room => format!("{run} · "),
        // The least of a name that can be shown is `⋯ · `.
        Some(run) if run_room >= 4 => {
            format!("{} · ", truncate_display_width(run, run_room - 3))
        }
        _ => String::new(),
    };
    let name = last.name.fit(
        room.saturating_sub(display_width(&run)),
        display_width(&tokens),
        display_width(&age),
    );
    let tokens = if name.with_tokens { &tokens } else { "" };
    let age = if name.with_age { &age } else { "" };
    let dim = Style::default().fg(ctx.theme.dim);
    let (glyph_style, text_style) = if line.dialog_open {
        (dim, dim)
    } else {
        (
            tape_glyph_style(last.kind, last.status, ctx.theme),
            Style::default().fg(ctx.theme.text),
        )
    };
    let spans = vec![
        Span::styled(glyph, glyph_style),
        Span::styled(format!("{run}{}", name.text), text_style),
        Span::styled(format!("{tokens}{age}"), dim),
    ];
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// A key bar line (§3.2), shared by every screen: `items` in
/// `keyhint.key`/`keyhint.desc`, on `statusbar.bg`, with the last
/// two items (every caller's own trailing `?`/`q` pair) flush
/// against the bar's right edge and whatever the left items don't
/// use left as a plain run of background-only cells in between --
/// the same shape `draw_too_small`'s own bare `q Quit` already
/// draws by hand. A left item that would run into the right pair
/// is dropped, not clipped mid-word (§3.8's own truncation rule),
/// with a trailing `⋯` marking the cut.
pub(crate) fn draw_key_bar(frame: &mut Frame, area: Rect, items: &[(&str, &str)], ctx: &DrawCtx) {
    let bg = ctx.theme.statusbar_bg;
    let key_style = Style::default()
        .fg(ctx.theme.keyhint_key)
        .bg(bg)
        .add_modifier(Modifier::BOLD);
    let desc_style = Style::default().fg(ctx.theme.keyhint_desc).bg(bg);
    let split = items.len().saturating_sub(2);
    let (left, right) = items.split_at(split);

    let mut right_spans = Vec::new();
    let mut right_width = 0usize;
    for (i, (key, desc)) in right.iter().enumerate() {
        let key_text = format!("{key} ");
        right_width += key_text.chars().count();
        right_spans.push(Span::styled(key_text, key_style));
        let desc_text = if i + 1 == right.len() {
            format!("{desc} ")
        } else {
            format!("{desc}  ")
        };
        right_width += desc_text.chars().count();
        right_spans.push(Span::styled(desc_text, desc_style));
    }

    let budget = (area.width as usize).saturating_sub(right_width);
    let mut spans = Vec::new();
    let mut used = 0usize;
    let mut dropped = false;
    for (i, (key, desc)) in left.iter().enumerate() {
        let key_text = if i == 0 {
            format!(" {key} ")
        } else {
            format!("{key} ")
        };
        let desc_text = format!("{desc}  ");
        let item_width = key_text.chars().count() + desc_text.chars().count();
        // Room for a trailing "⋯ " once a later item might not fit,
        // so the cut never lands mid-word partway through this one.
        let reserve = if i + 1 < left.len() { 2 } else { 0 };
        if used + item_width + reserve > budget {
            dropped = true;
            break;
        }
        used += item_width;
        spans.push(Span::styled(key_text, key_style));
        spans.push(Span::styled(desc_text, desc_style));
    }
    if dropped {
        spans.push(Span::styled("⋯ ", desc_style));
        used += 2;
    }

    let pad = budget.saturating_sub(used);
    spans.push(Span::styled(" ".repeat(pad), Style::default().bg(bg)));
    spans.extend(right_spans);
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(bg)),
        area,
    );
}

/// Issue #704 rule 5: the full-screen step key bar, shared by every
/// screen -- the only keys that actually work while it is open (the
/// key handler checked first intercepts everything else).
fn fullscreen_step_key_bar_items(wide: bool) -> Vec<(&'static str, &'static str)> {
    let mut items = vec![
        ("[ ]", "Step"),
        ("↑↓", "Scroll"),
        // Issue #704 rule 4: `enter` on a pass opens it, in a loop's
        // own Loop section -- a no-op, falling through to `esc`'s
        // own close, everywhere else.
        ("enter", "Open pass"),
        ("m", "Meta"),
    ];
    if wide {
        items.push(("0-3", "Screens"));
    }
    items.push(("?", "Help"));
    items.push(("esc", "Close"));
    items.push(("q", "Quit"));
    items
}

/// Issue #704 rule 5: the full-screen step's own Help, the same
/// fixed overlay every screen's own uses, listing exactly its own
/// keys (never whichever screen opened it, whose own keys don't
/// work while it's open).
fn fullscreen_help_lines(ctx: &DrawCtx, width: u16) -> Vec<Line<'static>> {
    const ROWS: &[(&str, &str, &str, &str)] = &[
        ("[ ]", "previous / next effect", "↑ ↓", "scroll"),
        (
            "PgUp PgDn",
            "scroll a page",
            "Home End",
            "scroll to the ends",
        ),
        ("enter", "open a pass (Loop section)", "m", "unfold Meta"),
        ("0 1 2 3", "Tape Signal Flow Store", "?", "this help"),
        ("esc", "close · back", "q", "quit · confirms if running"),
    ];
    let mut lines: Vec<Line<'static>> = ROWS
        .iter()
        .flat_map(|(k1, d1, k2, d2)| tape_help_row(k1, d1, k2, d2, ctx, width))
        .collect();
    // Issue #714: `T` cycles the theme here too.
    lines.extend(tape_help_row("T", "colour theme", "", "", ctx, width));
    for _ in lines.len()..13 {
        lines.push(Line::from(""));
    }
    let key_style = Style::default()
        .fg(ctx.theme.keyhint_key)
        .add_modifier(Modifier::BOLD);
    let desc_style = Style::default().fg(ctx.theme.keyhint_desc);
    lines.push(Line::from(vec![
        Span::styled("esc ", key_style),
        Span::styled(format!("{:<7}", "Close"), desc_style),
        Span::styled("? ", key_style),
        Span::styled(format!("{:<56}", "Close"), desc_style),
    ]));
    lines
}

fn tape_key_bar_items(
    wide: bool,
    detail_pane: bool,
    usual_view: bool,
    run_goes_on: bool,
) -> Vec<(&'static str, &'static str)> {
    let mut items = vec![("↑↓", "Select"), ("enter", "Open")];
    if detail_pane {
        items.extend([("tab", "Focus"), ("p", "Previews")]);
    }
    items.push(("t", if usual_view { "Tokens" } else { "Usual" }));
    if run_goes_on {
        items.push(("f", "Follow"));
    }
    if wide {
        items.push(("0-3", "Screens"));
    }
    items.push(("?", "Help"));
    items.push(("q", "Quit"));
    items
}

#[cfg(test)]
mod tape_detail_tokens_tests {
    use super::*;

    /// Issue #702: Claude Code never reports `tokens_received` live
    /// (`docs/plugins/agent.md`) -- the Tape detail pane's own
    /// Tokens line must draw `—` for it, never a false `0`, while
    /// the agent is still running.
    #[test]
    fn a_running_claude_code_agents_null_received_draws_as_a_dash() {
        let plan = oscilloscope_core::plan::PlanTree::empty();
        let mut model = oscilloscope_core::model::RunModel::new();
        let state = serde_json::json!({"prime": {"value": null, "meta": {"completed_at": null},
            "fixer": {"value": null, "meta": {"created_at": "2026-10-08T11:46:43Z",
                "completed_at": null, "provider": "agent",
                "live": {"engine": "claude_code", "updated_at": "2026-10-08T11:46:50Z",
                    "tokens_sent": 1600, "tokens_received": null}}}
        }});
        let rendered = oscilloscope_core::render::build(
            "do.yml",
            "cof",
            &plan,
            &mut model,
            Some(&state),
            oscilloscope_core::model::ProcessState::Running,
            1.0,
            "2026-10-08T11:46:51Z",
            &[],
        );
        let flat = oscilloscope_core::model::flatten_state(&state);
        let tape = oscilloscope_core::screens::build_tape(
            &rendered.rows,
            &rendered.unfolded_rows,
            &rendered.header,
            &flat,
            &plan,
            &model,
            Some(&state),
            Some("prime.fixer"),
            true,
            "2026-10-08T11:46:51Z",
        );
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Terminal);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &test_zone(),
            no_animation: false,
        };
        let lines = tape_normal_detail_lines(
            &tape,
            60,
            40,
            None,
            "2026-10-08T11:46:51Z",
            false,
            DetailView::Beside,
            &ctx,
        );
        let text: String = lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("↑1.6k"), "{text}");
        assert!(
            text.contains("↓—"),
            "a never-reported received figure must draw as a dash: {text}"
        );
    }
}

#[cfg(test)]
mod shared_run_chrome_status_spans_tests {
    use super::*;
    use oscilloscope_core::model::RunStatus;
    use oscilloscope_core::screens::TapeHead;

    fn header_with_status(status: RunStatus) -> oscilloscope_core::render::Header {
        let plan = oscilloscope_core::plan::PlanTree::empty();
        let mut model = oscilloscope_core::model::RunModel::new();
        let state = serde_json::json!({"prime": {"value": null, "meta": {"completed_at": "t1"}}});
        let rendered = oscilloscope_core::render::build(
            "do.yml",
            "cof",
            &plan,
            &mut model,
            Some(&state),
            oscilloscope_core::model::ProcessState::Running,
            5.0,
            "t1",
            &[],
        );
        let mut header = rendered.header;
        header.status = status;
        header
    }

    fn spans_text(spans: &[Span<'static>]) -> String {
        spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn ended_ok_reads_run_ok_with_the_handled_failure_suffix() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Terminal);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &test_zone(),
            no_animation: false,
        };
        let header = header_with_status(RunStatus::Ok);
        let head = TapeHead::Ended {
            ok: true,
            duration_s: 5.0,
            handled_failure: Some(("flaky".to_string(), "exit 1".to_string())),
        };
        let spans =
            shared_run_chrome_status_spans(&head, &header, &ctx).expect("Ended has its own chrome");
        let text = spans_text(&spans);
        assert!(text.contains("run ok"), "{text}");
        assert!(text.contains("1 handled failure"), "{text}");
    }

    #[test]
    fn ended_not_ok_reads_cancelled_or_aborted_never_run_ok() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Terminal);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &test_zone(),
            no_animation: false,
        };
        for (status, word) in [
            (RunStatus::Cancelled, "run cancelled"),
            (RunStatus::Aborted, "run aborted"),
        ] {
            let header = header_with_status(status);
            let head = TapeHead::Ended {
                ok: false,
                duration_s: 1.0,
                handled_failure: None,
            };
            let spans = shared_run_chrome_status_spans(&head, &header, &ctx)
                .expect("Ended has its own chrome");
            let text = spans_text(&spans);
            assert!(text.contains(word), "{status:?}: {text}");
            assert!(!text.contains("run ok"), "{status:?}: {text}");
        }
    }

    #[test]
    fn normal_has_no_shared_chrome_of_its_own() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Terminal);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &test_zone(),
            no_animation: false,
        };
        let header = header_with_status(RunStatus::Running);
        assert_eq!(
            shared_run_chrome_status_spans(&TapeHead::Normal, &header, &ctx),
            None
        );
    }
}

/// Issue #908: the header band shows a run's own name (its label)
/// in place of the document's file name, with the generated name
/// still after it, cut only once the band itself has no room for it
/// whole -- never the clock, which every width a design frame exists
/// for (60, 80, 120 and 187 columns) keeps intact regardless.
#[cfg(test)]
mod header_label_tests {
    use super::*;
    use oscilloscope_core::model::RunStatus;

    fn header_with_label(label: Option<&str>) -> oscilloscope_core::render::Header {
        let plan = oscilloscope_core::plan::PlanTree::empty();
        let mut model = oscilloscope_core::model::RunModel::new();
        model.observe_event(&oscilloscope_core::observe::Event::RunStart {
            ts: "2026-01-01T00:00:00Z".to_string(),
            run_id: "936ff268-5f52-479a-887f-fda1a47dae63".to_string(),
            pid: None,
            engine: None,
            config: None,
            label: label.map(str::to_string),
        });
        let rendered = oscilloscope_core::render::build(
            "do-thing.yml",
            "cof",
            &plan,
            &mut model,
            None,
            oscilloscope_core::model::ProcessState::Running,
            5.0,
            "2026-01-01T00:00:05Z",
            &[],
        );
        let mut header = rendered.header;
        header.status = RunStatus::Running;
        header
    }

    fn header_band_text(header: &oscilloscope_core::render::Header, width: u16) -> String {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Terminal);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &test_zone(),
            no_animation: true,
        };
        let backend = ratatui::backend::TestBackend::new(width, 1);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                draw_tape_header_band(f, f.area(), header, "TAPE", "2026-01-01T00:00:05Z", 0, &ctx)
            })
            .unwrap();
        terminal.backend().to_string()
    }

    const FRAME_WIDTHS: [u16; 4] = [60, 80, 120, 187];

    /// The band's one row, without `TestBackend`'s own quotes.
    fn header_band_row(header: &oscilloscope_core::render::Header, width: u16) -> String {
        header_band_text(header, width)
            .trim_end()
            .trim_matches('"')
            .trim_end()
            .to_string()
    }

    /// At 60 columns the generated name is the part that gives way
    /// (`squar⋯`); the run's own name or file name never is.
    #[test]
    fn the_runs_name_takes_the_file_names_place_with_the_generated_name_after_it() {
        let header = header_with_label(Some("ticket 42"));
        for width in FRAME_WIDTHS {
            let row = header_band_row(&header, width);
            let expected = if width == 60 {
                " osi  ticket 42 · squar⋯ · ● Running 5.0s"
            } else {
                " osi  ticket 42 · square-jay · ● Running 5.0s"
            };
            assert!(row.starts_with(expected), "{width}: {row:?}");
            assert!(!row.contains("do-thing.yml"), "{width}: {row:?}");
            assert!(row.ends_with("TAPE    00:00:05"), "{width}: {row:?}");
        }
    }

    #[test]
    fn with_no_name_the_header_reads_the_file_name_then_the_generated_name() {
        let header = header_with_label(None);
        for width in FRAME_WIDTHS {
            let row = header_band_row(&header, width);
            let expected = if width == 60 {
                " osi  do-thing.yml · sq⋯ · ● Running 5.0s"
            } else {
                " osi  do-thing.yml · square-jay · ● Running 5.0s"
            };
            assert!(row.starts_with(expected), "{width}: {row:?}");
            assert!(row.ends_with("TAPE    00:00:05"), "{width}: {row:?}");
        }
    }

    #[test]
    fn a_maximum_length_label_shows_in_full_at_120_and_187() {
        // Not 80: the fixed chrome around the name (the status
        // word, the elapsed time, the chip, the clock) already
        // leaves less than 64 cells free at that width, so a label
        // at its own 64-character cap is genuinely cut there -- the
        // same "cut only once the header itself is too narrow" rule
        // this module's other tests already check with a 60-
        // character label at 80 columns.
        let label = "x".repeat(64);
        let plan = oscilloscope_core::plan::PlanTree::empty();
        let mut model = oscilloscope_core::model::RunModel::new();
        model.observe_event(&oscilloscope_core::observe::Event::RunStart {
            ts: "2026-01-01T00:00:00Z".to_string(),
            run_id: "936ff268-5f52-479a-887f-fda1a47dae63".to_string(),
            pid: None,
            engine: None,
            config: None,
            label: Some(label.clone()),
        });
        let rendered = oscilloscope_core::render::build(
            "d.yml",
            "cof",
            &plan,
            &mut model,
            None,
            oscilloscope_core::model::ProcessState::Running,
            5.0,
            "2026-01-01T00:00:05Z",
            &[],
        );
        let mut header = rendered.header;
        header.status = RunStatus::Running;
        for width in [120, 187] {
            let text = header_band_text(&header, width);
            assert!(text.contains(&label), "{width}: {text:?}");
            assert!(!text.contains('⋯'), "{width}: {text:?}");
        }
    }

    #[test]
    fn a_too_long_name_drops_the_generated_name_then_is_cut_never_the_clock() {
        let header = header_with_label(Some(&"x".repeat(60)));
        let row = header_band_row(&header, 80);
        assert!(row.starts_with(" osi  xxxx"), "{row:?}");
        assert!(row.contains("x⋯ · ● Running 5.0s"), "{row:?}");
        assert!(!row.contains("square-jay"), "{row:?}");
        assert!(row.ends_with("TAPE    00:00:05"), "{row:?}");
    }
}

/// §2.1's head rule: `━━ <label> ━━━━...`, filled to `width` -- the Now
/// band, the slots rule and the Starting/Ended/Failed head rules all
/// share this one full-width shape, differing only in colour and
/// whether the outer `━━`/fill and the inner label share one colour
/// (Now, the slots rule) or not (Starting's `border.default` rule
/// around a `fg.muted` label).
pub(crate) fn tape_rule_line(
    label: &str,
    outer: Color,
    inner: Color,
    bold_inner: bool,
    width: usize,
) -> Line<'static> {
    let prefix = "━━ ";
    let suffix_text = format!("{label} ");
    let used = prefix.chars().count() + suffix_text.chars().count();
    let fill = width.saturating_sub(used);
    let mut inner_style = Style::default().fg(inner);
    if bold_inner {
        inner_style = inner_style.add_modifier(Modifier::BOLD);
    }
    Line::from(vec![
        Span::styled(prefix, Style::default().fg(outer)),
        Span::styled(suffix_text, inner_style),
        Span::styled("━".repeat(fill), Style::default().fg(outer)),
    ])
}

/// Issue #745: the detail pane's own title, cut from the middle with
/// `⋯` rather than running into the border and losing its own right
/// edge to a hard clip -- the breadcrumb's first segment survives,
/// then as many of its trailing segments, including the step's own
/// name, as still fit alongside the fixed `suffix` (` · Selected`),
/// never cut itself; when even the first segment doesn't fit
/// alongside it, `⋯ › {step's own name}` drops the first segment too
/// rather than hard-clipping the step's own name from the right.
/// `max_chars` is the title line's own full budget (`tape_block_
/// title`'s `"─ " + text + " "`), not the pane's raw width.
fn tape_detail_title_cut(breadcrumb: &str, suffix: &str, max_chars: usize) -> String {
    let reserved = 2 + 1 + suffix.chars().count(); // "─ " prefix, trailing space, the fixed suffix.
    let budget = max_chars.saturating_sub(reserved);
    if breadcrumb.chars().count() <= budget {
        return format!("{breadcrumb}{suffix}");
    }
    let segments: Vec<&str> = breadcrumb.split(" › ").collect();
    let Some((first, rest)) = segments.split_first() else {
        return format!("{}{suffix}", truncate_text(breadcrumb, budget));
    };
    if let Some((&last, _)) = rest.split_last() {
        for keep in (1..rest.len()).rev() {
            let tail = rest[rest.len() - keep..].join(" › ");
            let candidate = format!("{first} › ⋯ › {tail}");
            if candidate.chars().count() <= budget {
                return format!("{candidate}{suffix}");
            }
        }
        let fallback = format!("⋯ › {last}");
        if fallback.chars().count() <= budget {
            return format!("{fallback}{suffix}");
        }
    }
    format!("{}{suffix}", truncate_text(breadcrumb, budget))
}

/// A Tape pane's own block title (§2.1): the border's own top-left
/// rule shows through as `─` for one cell before the title text
/// starts (`╰─ Tape · ... ────╯`) -- `Block::title`'s own left
/// alignment places a title flush against the border with no gap of
/// its own, so this is the title [`Line`] itself, not a block option.
pub(crate) fn tape_block_title(text: &str, border: Color, ctx: &DrawCtx) -> Line<'static> {
    Line::from(vec![
        Span::styled("─ ", Style::default().fg(border)),
        Span::styled(
            format!("{text} "),
            Style::default()
                .fg(ctx.theme.text)
                .add_modifier(Modifier::BOLD),
        ),
    ])
}

/// Issue #716: the detail pane's own bottom-left `↓ n
/// more` corner label, in the pane's default text colour (never
/// bold -- unlike [`tape_block_title`]'s own title, this is a
/// scroll hint, not the pane's name).
fn tape_block_corner_label_left(text: &str, border: Color, ctx: &DrawCtx) -> Line<'static> {
    Line::from(vec![
        Span::styled("─ ", Style::default().fg(border)),
        Span::styled(format!("{text} "), Style::default().fg(ctx.theme.text)),
    ])
}

/// [`tape_block_corner_label_left`]'s own top-right counterpart (`↑ n
/// above`), read right to left: text first, the connecting dash
/// last, so a right-aligned title lands flush against the corner.
fn tape_block_corner_label_right(text: &str, border: Color, ctx: &DrawCtx) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!(" {text} "), Style::default().fg(ctx.theme.text)),
        Span::styled("─", Style::default().fg(border)),
    ])
}

/// Pre-fills `area` with `border`, plain spaces (issue #678's own
/// Tape and detail panes): a row nothing else draws over reads as a
/// border-coloured blank in `design/frames/*.mock`, never the
/// frame's own base fill -- real content, drawn on top right after
/// this, covers every cell it actually uses.
pub(crate) fn fill_border_rows(frame: &mut Frame, area: Rect, border: Color) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let line = " ".repeat(area.width as usize);
    let lines: Vec<Line> = (0..area.height)
        .map(|_| Line::styled(line.clone(), Style::default().fg(border)))
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
}

/// §3.6's deviation colour band.
pub(crate) fn tape_deviation_style(pct: f64, theme: &Theme) -> Style {
    if pct >= 50.0 {
        Style::default()
            .fg(theme.status_failed)
            .add_modifier(Modifier::BOLD)
    } else if pct >= 25.0 {
        Style::default()
            .fg(theme.warning)
            .add_modifier(Modifier::BOLD)
    } else if pct >= 0.0 {
        Style::default().fg(theme.text)
    } else {
        Style::default()
            .fg(theme.accent_primary)
            .add_modifier(Modifier::BOLD)
    }
}

fn truncate_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else if max_chars == 0 {
        String::new()
    } else {
        let truncated: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{truncated}⋯")
    }
}

/// A breadcrumb label (`build › iter_2 › built › tries › iter_0 ›
/// reply`), cut to fit `max_chars`: whole parent segments drop from
/// the front first, replaced by a single `⋯` (issue #857) --
/// the step's own name, the breadcrumb's last segment, is the one
/// part that says what is actually running, so a plain tail cut
/// (`truncate_text`'s own rule, right for other text) must never be
/// what drops it here. Falls back to a plain character cut of the
/// step's own name alone once even `⋯ › {name}` doesn't fit.
fn truncate_breadcrumb_keep_name(label: &str, max_chars: usize) -> String {
    if label.chars().count() <= max_chars {
        return label.to_string();
    }
    let segments: Vec<&str> = label.split(" › ").collect();
    let Some((last, parents)) = segments.split_last() else {
        return truncate_text(label, max_chars);
    };
    if parents.is_empty() {
        return truncate_text(last, max_chars);
    }
    for keep in (0..parents.len()).rev() {
        let kept = &parents[parents.len() - keep..];
        let candidate = if kept.is_empty() {
            format!("⋯ › {last}")
        } else {
            format!("⋯ › {} › {last}", kept.join(" › "))
        };
        if candidate.chars().count() <= max_chars {
            return candidate;
        }
    }
    truncate_text(last, max_chars)
}

/// The Flow rail's own breadcrumb row (DESIGN.md §6.3g / §2.3):
/// `run`, then one `›`-joined segment per container on the way down
/// to the level actually drawn -- cut from the left with a single
/// `⋯` when it doesn't fit `width`, keeping as many of its own
/// trailing (innermost) segments as still do
/// ([`truncate_breadcrumb_keep_name`]'s own rule), rather than a
/// plain paragraph's own hard clip on the right. `run` itself draws
/// in `muted`, every `⋯` and every `›` in `dim`; a real segment's
/// own text draws in `text`.
fn flow_breadcrumb_spans(
    segments: &[String],
    width: usize,
    muted: Style,
    dim: Style,
    text: Style,
) -> Vec<Span<'static>> {
    let mut parts: Vec<String> = vec!["run".to_string()];
    parts.extend(segments.iter().cloned());
    let label = parts.join(" › ");
    let cut = truncate_breadcrumb_keep_name(&label, width.saturating_sub(1));
    let mut spans = vec![Span::styled(" ".to_string(), muted)];
    for (i, token) in cut.split(" › ").enumerate() {
        if i > 0 {
            spans.push(Span::styled(" › ".to_string(), dim));
        }
        let style = if token == "run" {
            muted
        } else if token == "⋯" {
            dim
        } else {
            text
        };
        spans.push(Span::styled(token.to_string(), style));
    }
    spans
}

/// The Tape's own list pane (§2.1): the record, the Now rule, the
/// running calls and the phases ahead ([`crate::tape_record`]), and the
/// Totals row pinned above the bottom border.
#[allow(clippy::too_many_arguments)]
fn draw_tape_list(
    frame: &mut Frame,
    area: Rect,
    screen: &oscilloscope_core::screens::TapeScreen,
    header: &oscilloscope_core::render::Header,
    app: &mut App,
    narrow: bool,
    with_result: bool,
    ctx: &DrawCtx,
) {
    let mut title = crate::tape_record::title(&screen.record, &screen.head);
    if app.tape_tokens_view {
        title.push_str(" · vs Usual");
        if let Some(n) = header
            .history_same_hash_count
            .filter(|&n| n >= oscilloscope_core::history::P50_MIN_RUNS)
        {
            title.push_str(&format!(" · {n} Runs"));
        }
    }
    let title = truncate_text(&title, (area.width as usize).saturating_sub(5));
    let border_color = if app.pane == Pane::Tree {
        ctx.theme.border_focused
    } else {
        ctx.theme.border
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_set(ratatui::symbols::border::ROUNDED)
        .title(tape_block_title(&title, border_color, ctx))
        .border_style(Style::default().fg(border_color));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height == 0 {
        return;
    }
    fill_border_rows(frame, inner, border_color);
    let row = |y: u16| Rect {
        y: inner.y + y,
        height: 1,
        ..inner
    };
    let list_height = inner.height.saturating_sub(2);
    let lines = crate::tape_record::lines(
        screen,
        header,
        app,
        (inner.width as usize, list_height as usize),
        (narrow, with_result),
        ctx,
    );
    for (y, line) in lines.into_iter().enumerate() {
        frame.render_widget(Paragraph::new(line), row(y as u16));
    }
    if inner.height < 2 {
        return;
    }
    frame.render_widget(
        Paragraph::new("─".repeat(inner.width as usize))
            .style(Style::default().fg(ctx.theme.border)),
        row(list_height),
    );
    draw_totals_row(
        frame,
        row(list_height + 1),
        header,
        if narrow {
            TotalsRowForm::Compact
        } else {
            TotalsRowForm::Full
        },
        header.effects_planned_full,
        Some(border_color),
        ctx,
    );
}

/// The rule of a run that is starting, has ended or has failed.
pub(crate) fn tape_head_rule_line(
    screen: &oscilloscope_core::screens::TapeScreen,
    header: &oscilloscope_core::render::Header,
    width: usize,
    ctx: &DrawCtx,
) -> Line<'static> {
    let (outer, inner_color, bold, label) = match &screen.head {
        oscilloscope_core::screens::TapeHead::Starting => (
            ctx.theme.border,
            ctx.theme.fg_muted,
            true,
            format!("Starting · {} launching · no events yet", header.engine),
        ),
        oscilloscope_core::screens::TapeHead::Ended { ok, duration_s, .. } => {
            let end = header
                .run_end_ts
                .as_deref()
                .and_then(|t| oscilloscope_core::format::format_clock_time(t, ctx.zone))
                .unwrap_or_default();
            let outcome_word = if *ok {
                "OK"
            } else {
                tape_status_text(header.status)
            };
            (
                ctx.theme.status_done,
                ctx.theme.status_done,
                true,
                format!(
                    "Run Ended · {outcome_word} · {} · {end}",
                    oscilloscope_core::format::format_duration(*duration_s)
                ),
            )
        }
        oscilloscope_core::screens::TapeHead::Failed { .. } => {
            let end = header
                .run_end_ts
                .as_deref()
                .and_then(|t| oscilloscope_core::format::format_clock_time(t, ctx.zone))
                .unwrap_or_default();
            (
                ctx.theme.status_failed,
                ctx.theme.status_failed,
                true,
                format!(
                    "Run Failed · {} · {end}",
                    oscilloscope_core::format::format_duration(header.elapsed_s)
                ),
            )
        }
        oscilloscope_core::screens::TapeHead::Normal => return Line::default(),
    };
    tape_rule_line(&label, outer, inner_color, bold, width)
}

/// What the Totals row may say at a screen's size
/// (`design/tui-design.md` §5), whatever room it has.
#[derive(Clone, Copy, PartialEq)]
enum TotalsRowForm {
    Full,
    /// Without the cached input, the rarer phases and the effects.
    Short,
    /// The Tape's below 80 columns.
    Compact,
}

/// The Totals row (§3.3): tokens sent/received and the run's own
/// total, its deviation from its usual tokens once history knows one,
/// effects done of planned, the ETA and the run's own cost -- shared by
/// every screen, pinned above the pane's own bottom border. Every
/// figure is read off `header`, so the row is the same on each.
fn draw_totals_row(
    frame: &mut Frame,
    area: Rect,
    header: &oscilloscope_core::render::Header,
    form: TotalsRowForm,
    effects_planned_override: Option<u64>,
    gutter_color: Option<Color>,
    ctx: &DrawCtx,
) {
    let width = area.width as usize;
    let rarer = header.history_eta_rarer.len();
    // §3.3's drop order when the row is too narrow: the rarer phases'
    // counts, the cached input (issue #627/#780), those phases one at a
    // time from the last, the effects, then the unpriced share. No
    // figure ever loses a digit to make room: where no full form fits,
    // the compact ones follow, with the effects and without.
    let whole = TotalsRowParts {
        rarer_counts: true,
        cached: true,
        rarer,
        effects: true,
        unpriced: true,
    };
    let without_counts = TotalsRowParts {
        rarer_counts: false,
        ..whole
    };
    let mut fits = vec![whole, without_counts];
    fits.extend((0..=rarer).rev().map(|rarer| TotalsRowParts {
        cached: false,
        rarer,
        ..without_counts
    }));
    let without_effects = TotalsRowParts {
        cached: false,
        rarer: 0,
        effects: false,
        ..without_counts
    };
    let narrowest = TotalsRowParts {
        unpriced: false,
        ..without_effects
    };
    fits.extend([without_effects, narrowest]);
    let row_width =
        |spans: &[Span]| -> usize { spans.iter().map(|s| s.content.chars().count()).sum() };
    let effects_planned = effects_planned_override.or(header.effects_planned);
    let row = |(compact, parts): (bool, TotalsRowParts)| {
        if compact {
            compact_totals_row_spans(header, effects_planned, parts, gutter_color, ctx)
        } else {
            totals_row_spans(header, effects_planned, parts, gutter_color, ctx)
        }
    };
    let compact = form == TotalsRowForm::Compact;
    let short = form == TotalsRowForm::Short;
    let full_forms = fits.into_iter().filter(|_| !compact).map(|p| (false, p));
    let mut spans = full_forms
        .chain([(true, whole), (true, narrowest)])
        .filter(|(_, parts)| !(short && parts.effects))
        .map(row)
        .find(|spans| row_width(spans) <= width)
        .unwrap_or_else(|| row((true, narrowest)));
    // The row's last figure fills the rest of the pane with its own
    // colour (§2.1's own blank-row convention).
    let used = row_width(&spans);
    if (compact || gutter_color.is_some()) && used < width {
        if let Some(last) = spans.last_mut() {
            last.content = format!("{}{}", last.content, " ".repeat(width - used)).into();
        }
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// What the Totals row has room for beyond the figures it always shows.
#[derive(Clone, Copy)]
struct TotalsRowParts {
    rarer_counts: bool,
    cached: bool,
    /// How many of the rarer phases still ahead are named, from the
    /// first.
    rarer: usize,
    effects: bool,
    unpriced: bool,
}

/// The Totals row's token figures: sent, received, and whether either
/// holds a running prompt's own live estimate (issue #675) -- such a
/// row grows while a prompt streams, in the faint style, and settles
/// back once nothing is live any more.
pub(crate) fn totals_row_tokens(header: &oscilloscope_core::render::Header) -> (u64, u64, bool) {
    (
        header.tokens_sent + header.tokens_sent_live_estimate,
        header.tokens_received + header.tokens_received_live_estimate,
        header.tokens_sent_live_estimate > 0 || header.tokens_received_live_estimate > 0,
    )
}

pub(crate) fn totals_row_effects_text(
    header: &oscilloscope_core::render::Header,
    effects_planned: Option<u64>,
) -> String {
    effects_planned
        .map(|p| format!("{}/{p}", header.effects_done))
        .unwrap_or_else(|| header.effects_done.to_string())
}

fn totals_row_eta_clock(
    header: &oscilloscope_core::render::Header,
    ctx: &DrawCtx,
) -> Option<String> {
    header
        .history_eta_ts
        .as_deref()
        .and_then(|t| oscilloscope_core::format::format_clock_time(t, ctx.zone))
}

/// §5: 60-79 columns drops the ↑/↓ breakdown, the cost, the rarer
/// phases and the Usual/Effects words.
fn compact_totals_row_spans(
    header: &oscilloscope_core::render::Header,
    effects_planned: Option<u64>,
    parts: TotalsRowParts,
    gutter_color: Option<Color>,
    ctx: &DrawCtx,
) -> Vec<Span<'static>> {
    let (sent, received, live) = totals_row_tokens(header);
    let mut headline = format!(
        "{}{}",
        if live { "≈" } else { "" },
        oscilloscope_core::format::format_tokens(sent + received)
    );
    if let Some(pct) = header.usual_dev_pct {
        headline.push(' ');
        headline.push_str(&oscilloscope_core::format::format_usual_deviation(pct));
    }
    headline.push(' ');
    let bold = Style::default()
        .fg(ctx.theme.text)
        .add_modifier(Modifier::BOLD);
    let faint = Style::default().fg(ctx.theme.dim);
    let mut spans = vec![
        Span::styled(
            " ",
            Style::default().fg(gutter_color.unwrap_or(ctx.theme.text)),
        ),
        Span::styled("Totals ", bold),
        Span::styled(headline, if live { faint } else { bold }),
    ];
    if parts.effects {
        spans.push(Span::styled(
            format!("· {} ", totals_row_effects_text(header, effects_planned)),
            Style::default().fg(ctx.theme.text),
        ));
    }
    spans.push(Span::styled(
        "· ETA ",
        Style::default().fg(ctx.theme.fg_muted),
    ));
    spans.push(match totals_row_eta_clock(header, ctx) {
        Some(clock) => Span::styled(clock, Style::default().fg(ctx.theme.text)),
        None => Span::styled("—", faint),
    });
    spans
}

fn totals_row_spans(
    header: &oscilloscope_core::render::Header,
    effects_planned: Option<u64>,
    parts: TotalsRowParts,
    gutter_color: Option<Color>,
    ctx: &DrawCtx,
) -> Vec<Span<'static>> {
    use oscilloscope_core::format;
    let (sent, received, live) = totals_row_tokens(header);
    let text = Style::default().fg(ctx.theme.text);
    let bold = text.add_modifier(Modifier::BOLD);
    let muted = Style::default().fg(ctx.theme.fg_muted);
    let faint = Style::default().fg(ctx.theme.dim);
    let (tokens_style, total_style) = if live { (faint, faint) } else { (text, bold) };
    let mut spans = vec![
        Span::styled(
            " ",
            Style::default().fg(gutter_color.unwrap_or(ctx.theme.text)),
        ),
        Span::styled("Totals ", bold),
        Span::styled(
            format!(
                "{}↑{} ",
                if live { "≈" } else { "" },
                format::format_tokens_arrow(sent)
            ),
            tokens_style,
        ),
    ];
    if let Some(suffix) =
        format::format_cached_suffix(header.tokens_cached_in).filter(|_| parts.cached)
    {
        spans.push(Span::styled(format!("{suffix} "), muted));
    }
    spans.push(Span::styled(
        format!("↓{} · ", format::format_tokens_arrow(received)),
        tokens_style,
    ));
    spans.push(Span::styled(
        format::format_tokens(sent + received),
        total_style,
    ));
    if let Some(pct) = header.usual_dev_pct {
        // §3.6: the 0-25% band is bold here even though a row's own
        // deviation isn't -- every other band is already bold.
        spans.push(Span::styled(
            format!("  {} ", format::format_usual_deviation(pct)),
            tape_deviation_style(pct, ctx.theme).add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled("Usual  ", muted));
    } else {
        spans.push(Span::styled("  ", bold));
    }
    if parts.effects {
        spans.push(Span::styled(
            format!("{} ", totals_row_effects_text(header, effects_planned)),
            text,
        ));
        spans.push(Span::styled("Effects  ", muted));
    }
    spans.push(Span::styled("ETA ", muted));
    match totals_row_eta_clock(header, ctx) {
        Some(mut eta) => {
            for phase in header.history_eta_rarer.iter().take(parts.rarer) {
                eta.push_str(&format!(
                    ", +{} if {} runs",
                    format::format_usual_time(phase.usual_s),
                    phase.name
                ));
                if parts.rarer_counts {
                    eta.push_str(&format!(" ({} of {})", phase.worked_runs, phase.runs));
                }
            }
            spans.push(Span::styled(format!("{eta}  "), text));
        }
        None if gutter_color.is_none() => spans.push(Span::styled("—  ", text)),
        None => spans.push(Span::styled("—  ", faint)),
    }
    spans.push(Span::styled("Cost ", muted));
    match header.cost {
        Some(cost) => {
            spans.push(Span::styled(
                format::format_cost(cost.usd, cost.is_lower_bound),
                text,
            ));
            if let Some(share) =
                format::format_unpriced_share(cost.unpriced_share).filter(|_| parts.unpriced)
            {
                spans.push(Span::styled(format!(" · {share}"), muted));
            }
        }
        None => spans.push(Span::styled("—", faint)),
    }
    spans
}

/// The detail pane (§2.1): the selected row's own Status, Type,
/// Tokens, Usual, Share, then the prompt sent and the reply in full.
/// A detail-pane line, padded to `width` with the style of its own
/// last span (issue #678's §2.1 detail pane: a line with real
/// content fills the rest of its own row with that content's own
/// colour, never the pane's border fill, which stays only where
/// nothing draws at all -- `draw_tape_detail`'s own gutter column
/// and every wholly blank row).
fn tape_detail_line(mut spans: Vec<Span<'static>>, width: usize) -> Line<'static> {
    let used: usize = (spans.iter())
        .map(|s| oscilloscope_core::names::display_width(&s.content))
        .sum();
    if used < width {
        let fill_style = spans.last().map(|s| s.style).unwrap_or_default();
        spans.push(Span::styled(" ".repeat(width - used), fill_style));
    }
    Line::from(spans)
}

/// `word` cut after the characters that fit in `width` cells: at least
/// one, so that cutting on ends.
fn cut_at_cells(word: &str, width: usize) -> (&str, &str) {
    let mut cells = 0;
    for (at, c) in word.char_indices() {
        cells += oscilloscope_core::names::display_width(c.encode_utf8(&mut [0; 4]));
        if at > 0 && cells > width {
            return word.split_at(at);
        }
    }
    (word, "")
}

/// Greedy word-wrap at `width` cells (issue #678's §2.1 detail
/// pane: a prompt sent or a reply, shown in full, never truncated
/// with `⋯`) -- whitespace collapsed first, same as a preview
/// line's own text; a single word wider than `width` is hard-cut
/// rather than left overflowing.
fn tape_word_wrap(text: &str, width: usize) -> Vec<String> {
    use oscilloscope_core::names::display_width;
    if width == 0 {
        return Vec::new();
    }
    // Every run of whitespace reads as one space; each word is
    // measured once, however many lines it is cut into.
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut current_cells = 0usize;
    for mut word in text.split_whitespace() {
        let mut word_cells = display_width(word);
        if !current.is_empty() {
            if current_cells + 1 + word_cells <= width {
                current.push(' ');
                current.push_str(word);
                current_cells += 1 + word_cells;
                continue;
            }
            lines.push(std::mem::take(&mut current));
        }
        while word_cells > width {
            let (head, rest) = cut_at_cells(word, width);
            if rest.is_empty() {
                break;
            }
            lines.push(head.to_string());
            word_cells -= display_width(head);
            word = rest;
        }
        current.push_str(word);
        current_cells = word_cells;
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

#[cfg(test)]
mod tape_word_wrap_tests {
    use super::*;

    #[test]
    fn tape_word_wrap_hard_cuts_a_word_wider_than_the_width() {
        assert_eq!(
            tape_word_wrap("abcdefghij  kl", 4),
            vec!["abcd", "efgh", "ij", "kl"]
        );
        assert_eq!(tape_word_wrap("ääääää", 3), vec!["äää", "äää"]);
    }

    #[test]
    fn tape_word_wrap_collapses_whitespace_and_cuts_a_long_word_after_a_line() {
        assert_eq!(tape_word_wrap("", 4), vec![""]);
        assert_eq!(tape_word_wrap(" \n\t ", 4), vec![""]);
        assert_eq!(tape_word_wrap("ab\n\ncd  ef", 5), vec!["ab cd", "ef"]);
        assert_eq!(
            tape_word_wrap("ab abcdefgh i", 4),
            vec!["ab", "abcd", "efgh", "i"]
        );
        assert_eq!(tape_word_wrap("abcdefgh", 4), vec!["abcd", "efgh"]);
        assert!(tape_word_wrap("abc", 0).is_empty());
    }

    #[test]
    fn tape_word_wrap_counts_cells() {
        assert_eq!(tape_word_wrap("注文の状態", 5), vec!["注文", "の状", "態"]);
        assert_eq!(tape_word_wrap("ab 注文 c", 5), vec!["ab", "注文", "c"]);
        assert_eq!(tape_word_wrap("ab 注文の", 4), vec!["ab", "注文", "の"]);
        // A pane narrower than a character still gets every one.
        assert_eq!(tape_word_wrap("注文", 1), vec!["注", "文"]);
    }
}

/// A selected effect's own `description:` (issue #716), the first
/// thing in every pane that shows one step -- the Tape's detail
/// pane, the full-screen step and the Flow's Selected pane (#909):
/// the text word-wrapped at `wrap_width`, each line padded to
/// `line_width`, then one blank line. No lines at all for a step
/// with none set, which a container always is.
fn detail_description_lines(
    description: Option<&str>,
    wrap_width: usize,
    line_width: usize,
    ctx: &DrawCtx,
) -> Vec<Line<'static>> {
    let Some(description) = description else {
        return Vec::new();
    };
    let style = Style::default().fg(ctx.theme.text);
    let mut lines: Vec<Line<'static>> = tape_word_wrap(description, wrap_width)
        .into_iter()
        .map(|line| tape_detail_line(vec![Span::styled(line, style)], line_width))
        .collect();
    lines.push(Line::from(""));
    lines
}

/// The Status line's own glyph, word and style (issue #678's §2.1
/// detail pane) -- not [`tape_glyph`]/[`tape_glyph_style`], which
/// both need a row's own [`oscilloscope_core::render::RowKind`] that
/// [`oscilloscope_core::screens::FocusedStep`] doesn't carry.
fn tape_status_glyph_word_style(kind: StatusKind, theme: &Theme) -> (char, &'static str, Style) {
    match kind {
        StatusKind::Done => ('✓', "Done", Style::default().fg(theme.status_done)),
        StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued => (
            '●',
            "Running",
            Style::default()
                .fg(theme.accent_primary)
                .add_modifier(Modifier::BOLD),
        ),
        StatusKind::Failed => ('✗', "Failed", Style::default().fg(theme.status_failed)),
        StatusKind::FailedHandled => ('✗', "Handled", Style::default().fg(theme.warning)),
        StatusKind::Pending | StatusKind::Skipped => {
            ('·', "Pending", Style::default().fg(theme.dim))
        }
        StatusKind::Cancelled => ('✗', "Cancelled", Style::default().fg(theme.status_failed)),
        StatusKind::Aborted => ('✗', "Aborted", Style::default().fg(theme.status_failed)),
    }
}

/// A prompt or a reply in a detail pane, whole, in its own lines.
fn detail_text_lines(text: &str, width: usize, style: Style) -> Vec<Line<'static>> {
    wrap_each_line(text.trim_end(), width.saturating_sub(1))
        .into_iter()
        .map(|line| tape_detail_line(vec![Span::styled(line, style)], width))
        .collect()
}

/// `text` line by line: only a line wider than `width` is wrapped, and
/// it loses its indent.
fn wrap_each_line(text: &str, width: usize) -> Vec<String> {
    let fits = |line: &str| oscilloscope_core::names::display_width(line) <= width;
    text.lines()
        .map(|line| line.trim_end().replace('\t', "    "))
        .flat_map(|line| match fits(&line) {
            true => vec![line],
            false => tape_word_wrap(&line, width),
        })
        .collect()
}

/// Issue #704 rule 4's own Attempts section, shared by every screen:
/// one line per `meta.fallback_attempts` entry, oldest first --
/// empty for a step the run never retried at all.
fn focused_attempts_lines(
    step: &oscilloscope_core::screens::FocusedStep,
    width: usize,
    ctx: &DrawCtx,
) -> Vec<Line<'static>> {
    // A node's own `fallback_attempts` always carries at least the
    // one pass that decided the outcome, even with no retry at all
    // -- never shown as an "Attempts" section on its own merits
    // unless it actually names more than one attempt, or
    // `retries_used` says an earlier, now-overwritten pass happened.
    if step.attempts.len() <= 1 && step.retries_used.is_none() {
        return Vec::new();
    }
    let muted = Style::default().fg(ctx.theme.fg_muted);
    let default = Style::default().fg(ctx.theme.text);
    let title_bold = Style::default()
        .fg(ctx.theme.text)
        .add_modifier(Modifier::BOLD);
    let title = match step.retries_used {
        Some(n) => format!("Attempts · {n} retried"),
        None => "Attempts".to_string(),
    };
    let mut lines = vec![
        Line::from(""),
        detail_section_rule(&title, width, title_bold),
    ];
    for (i, attempt) in step.attempts.iter().enumerate() {
        let mut text = format!("{}. ", i + 1);
        let mut parts = Vec::new();
        if let Some(adapter) = &attempt.adapter {
            parts.push(adapter.clone());
        }
        if let Some(model) = &attempt.model {
            parts.push(model.clone());
        }
        if let Some(status) = &attempt.status {
            parts.push(status.clone());
        }
        if attempt.tokens_sent.is_some() || attempt.tokens_received.is_some() {
            parts.push(format!(
                "↑{} ↓{}",
                attempt
                    .tokens_sent
                    .map(oscilloscope_core::format::format_tokens_arrow)
                    .unwrap_or_else(|| "—".to_string()),
                attempt
                    .tokens_received
                    .map(oscilloscope_core::format::format_tokens_arrow)
                    .unwrap_or_else(|| "—".to_string())
            ));
        }
        text.push_str(&parts.join(" · "));
        lines.push(tape_detail_line(vec![Span::styled(text, default)], width));
        if let Some(error) = &attempt.error {
            for line in tape_word_wrap(error, width.saturating_sub(3)) {
                lines.push(tape_detail_line(
                    vec![Span::styled(format!("   {line}"), muted)],
                    width,
                ));
            }
        }
    }
    lines
}

/// Issue #704 rule 4's own Asked section for a tool step, for the
/// Tape's own append-only renderer (`tape_normal_detail_lines`)
/// alone -- every other screen's own Asked already shows a tool's
/// own command line inline (`focused_step_full_lines`'s and `flow_
/// selected_step_lines`'s own `asked` match), but the Tape's own
/// detail pane never had an Asked section for anything but a
/// prompt's own "Prompt Sent" at all.
fn tool_detail_fields(
    step: &oscilloscope_core::screens::FocusedStep,
    ctx: &DrawCtx,
) -> DetailFields {
    use oscilloscope_core::screens::FocusDetail;
    let FocusDetail::Tool {
        command,
        exit_code,
        http_request,
        http_response,
        ..
    } = &step.detail
    else {
        return Vec::new();
    };
    let default = Style::default().fg(ctx.theme.text);
    let mut fields = Vec::new();
    if let Some(command) = command {
        fields.push(("Command", vec![Span::styled(command.clone(), default)]));
    }
    if let Some(code) = exit_code {
        let style = if *code == 0 {
            Style::default().fg(ctx.theme.status_done)
        } else {
            Style::default().fg(ctx.theme.status_failed)
        };
        fields.push(("Exit", vec![Span::styled(code.to_string(), style)]));
    }
    // Issue #864: an `http` tool's own Request/Response
    // fields, right after Type (Command/Exit above never draw for
    // it, its own params having neither of those keys).
    if let Some(request) = http_request {
        fields.push(("Request", vec![Span::styled(request.clone(), default)]));
    }
    if let Some(response) = http_response {
        fields.push(("Response", vec![Span::styled(response.clone(), default)]));
    }
    fields
}

/// Issue #716: a running tool's own elapsed time against its usual
/// busy time from history ("1m54s · usual 30.2s") -- appended to the
/// Status field's own value, `None` once the step has finished (its
/// own real duration already said everything worth saying) or
/// without the 3-run threshold history needs.
fn tool_usual_busy_suffix(step: &oscilloscope_core::screens::FocusedStep) -> Option<String> {
    use oscilloscope_core::model::StatusKind;
    if !matches!(
        step.detail,
        oscilloscope_core::screens::FocusDetail::Tool { .. }
    ) {
        return None;
    }
    let running = matches!(
        step.status.kind,
        StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued
    );
    if !running {
        return None;
    }
    step.usual_busy_p50_s
        .map(|s| format!("usual {}", oscilloscope_core::format::format_duration(s)))
}

/// The last 20 lines of `text`, and the count of whatever came
/// before them -- `None` when `text` already fits in 20 lines, so
/// nothing was dropped.
fn tail_20_lines(text: &str) -> (&str, Option<usize>) {
    let total = text.lines().count();
    if total <= 20 {
        return (text, None);
    }
    let earlier = total - 20;
    let start = text
        .match_indices('\n')
        .nth(earlier - 1)
        .map(|(i, _)| i + 1)
        .unwrap_or(0);
    (&text[start..], Some(earlier))
}

/// Issue #704 rule 4's own Tool section, shared by every screen,
/// renamed and reshaped by issue #716: the command and exit code are
/// now fields in the pane's own aligned column
/// ([`tool_detail_fields`]). `full`: the full-screen step keeps the
/// whole stdout and stderr, nothing cut (issue #704's own rule); any
/// other pane reads only the last 20 lines of each, with a `… n
/// earlier lines` row above them once there were more. A still-
/// running subprocess tool has neither yet (`stdout`/`stderr` are
/// only ever set on the finished node) -- issue #741's own `── Output
/// (live) ───`/`── Errors (live) ───` sections, from `meta.live`'s
/// own bounded tail, stand in for them instead, with a muted
/// `updated {n} ago` line under the rule once the tail itself has
/// gone stale (more than 5 seconds since its own last write,
/// [`ToolLive::is_recent`]).
fn tool_output_sections(
    step: &oscilloscope_core::screens::FocusedStep,
    width: usize,
    ctx: &DrawCtx,
    full: bool,
    now: &str,
) -> Vec<Line<'static>> {
    use oscilloscope_core::screens::FocusDetail;
    let FocusDetail::Tool {
        stdout,
        stderr,
        live,
        ..
    } = &step.detail
    else {
        return Vec::new();
    };
    let muted = Style::default().fg(ctx.theme.fg_muted);
    let default = Style::default().fg(ctx.theme.text);
    let title_bold = Style::default()
        .fg(ctx.theme.text)
        .add_modifier(Modifier::BOLD);
    let mut lines = Vec::new();
    let section = |lines: &mut Vec<Line<'static>>, title: &str, age: Option<&str>, text: &str| {
        lines.push(Line::from(""));
        lines.push(detail_section_rule(title, width, title_bold));
        if let Some(age) = age {
            lines.push(tape_detail_line(
                vec![Span::styled(format!("updated {age} ago"), muted)],
                width,
            ));
        }
        let (text, earlier) = if full {
            (text, None)
        } else {
            tail_20_lines(text)
        };
        if let Some(n) = earlier {
            lines.push(tape_detail_line(
                vec![Span::styled(format!("… {n} earlier lines"), muted)],
                width,
            ));
        }
        for line in wrap_each_line(text, width.saturating_sub(1)) {
            lines.push(tape_detail_line(vec![Span::styled(line, default)], width));
        }
    };
    if let Some(stdout) = stdout {
        section(&mut lines, "Output", None, stdout);
    }
    if let Some(stderr) = stderr {
        section(&mut lines, "Errors", None, stderr);
    }
    if let Some(live) = live {
        let age = if live.is_recent(now) {
            None
        } else {
            live.updated_at
                .as_deref()
                .and_then(|t| oscilloscope_core::observe::duration_seconds(t, now))
                .map(oscilloscope_core::format::format_duration)
        };
        if !live.stdout_tail.is_empty() {
            section(
                &mut lines,
                "Output (live)",
                age.as_deref(),
                &live.stdout_tail,
            );
        }
        if !live.stderr_tail.is_empty() {
            section(
                &mut lines,
                "Errors (live)",
                age.as_deref(),
                &live.stderr_tail,
            );
        }
    }
    lines
}

/// Issue #704 rule 4's own Decision section, shared by every screen
/// but the Flow (whose own `decision_detail_lines` already covers a
/// decision's own Selected pane): condition, branch, the model's own
/// answer, and an inferred decision's own evidence.
fn focused_decision_lines(
    step: &oscilloscope_core::screens::FocusedStep,
    width: usize,
    ctx: &DrawCtx,
) -> Vec<Line<'static>> {
    use oscilloscope_core::screens::FocusDetail;
    let FocusDetail::Decision(decision) = &step.detail else {
        return Vec::new();
    };
    let muted = Style::default().fg(ctx.theme.fg_muted);
    let default = Style::default().fg(ctx.theme.text);
    let title_bold = Style::default()
        .fg(ctx.theme.text)
        .add_modifier(Modifier::BOLD);
    let mut lines = vec![
        Line::from(""),
        detail_section_rule("Decision", width, title_bold),
    ];
    if let Some(condition) = &decision.condition {
        for line in tape_word_wrap(&condition.text, width.saturating_sub("condition ".len())) {
            lines.push(tape_detail_line(
                vec![
                    Span::styled("condition ", muted),
                    Span::styled(line, default),
                ],
                width,
            ));
        }
    }
    let branch_text = match &decision.branch {
        Some(branch) => branch.clone(),
        None if decision.nothing_ran => "none".to_string(),
        None => "pending".to_string(),
    };
    lines.push(tape_detail_line(
        vec![
            Span::styled("branch ", muted),
            Span::styled(branch_text, default),
        ],
        width,
    ));
    if let Some(answer) = &decision.answer {
        lines.push(tape_detail_line(
            vec![
                Span::styled("answer ", muted),
                Span::styled(answer.clone(), default),
            ],
            width,
        ));
    }
    if let Some(evidence) = &decision.inferred_evidence {
        lines.push(tape_detail_line(
            vec![Span::styled(evidence.clone(), muted)],
            width,
        ));
    }
    lines
}

/// Issue #704 rule 4's own Loop section, shared by every screen: one
/// line per pass, its own status and tokens so far.
fn focused_loop_lines(
    step: &oscilloscope_core::screens::FocusedStep,
    width: usize,
    ctx: &DrawCtx,
) -> Vec<Line<'static>> {
    use oscilloscope_core::screens::FocusDetail;
    let FocusDetail::Loop(passes) = &step.detail else {
        return Vec::new();
    };
    if passes.is_empty() {
        return Vec::new();
    }
    let muted = Style::default().fg(ctx.theme.fg_muted);
    let default = Style::default().fg(ctx.theme.text);
    let title_bold = Style::default()
        .fg(ctx.theme.text)
        .add_modifier(Modifier::BOLD);
    let mut lines = vec![
        Line::from(""),
        detail_section_rule("Loop", width, title_bold),
    ];
    for pass in passes {
        let (glyph, word, glyph_style) = tape_status_glyph_word_style(pass.status.kind, ctx.theme);
        let tokens_text = pass
            .tokens
            .map(oscilloscope_core::format::format_tokens)
            .unwrap_or_else(|| "—".to_string());
        lines.push(tape_detail_line(
            vec![
                Span::styled(format!("{glyph} {word}  "), glyph_style),
                Span::styled(format!("{:<16}", pass.label), default),
                Span::styled(tokens_text, muted),
            ],
            width,
        ));
    }
    lines
}

/// Issue #704 rule 4's own "enter on a pass opens it": which of
/// `lines` (already built, by `focused_loop_lines`'s own padded-
/// label text, unique per pass) is which pass's own line -- `App::
/// loop_pass_line_paths`' own source, so `enter` while the full-
/// screen step is open can tell which pass the cursor is actually
/// over without the Loop section's own line count (Status/Asked/
/// Produced/.../Meta, each only present when the node has data for
/// it) ever needing to be recomputed separately from what was
/// already drawn.
fn loop_pass_line_paths(
    lines: &[Line<'static>],
    step: &oscilloscope_core::screens::FocusedStep,
) -> Vec<(usize, String)> {
    use oscilloscope_core::screens::FocusDetail;
    let FocusDetail::Loop(passes) = &step.detail else {
        return Vec::new();
    };
    passes
        .iter()
        .filter_map(|pass| {
            let label = format!("{:<16}", pass.label);
            let idx = lines
                .iter()
                .position(|line| line.to_string().contains(&label))?;
            Some((idx, pass.path.clone()))
        })
        .collect()
}

/// Issue #704 rule 4's own Meta section, shared by every screen:
/// every other key the run recorded, folded by default (`m`
/// unfolds).
fn focused_meta_lines(
    step: &oscilloscope_core::screens::FocusedStep,
    width: usize,
    ctx: &DrawCtx,
    unfolded: bool,
) -> Vec<Line<'static>> {
    if step.meta_extra.is_empty() {
        return Vec::new();
    }
    let muted = Style::default().fg(ctx.theme.fg_muted);
    let default = Style::default().fg(ctx.theme.text);
    let title_bold = Style::default()
        .fg(ctx.theme.text)
        .add_modifier(Modifier::BOLD);
    let title = if unfolded {
        "Meta".to_string()
    } else {
        format!("Meta · {} keys · m to unfold", step.meta_extra.len())
    };
    let mut lines = vec![
        Line::from(""),
        detail_section_rule(&title, width, title_bold),
    ];
    if unfolded {
        for (key, value) in &step.meta_extra {
            for (i, line) in tape_word_wrap(value, width.saturating_sub(key.len() + 2))
                .into_iter()
                .enumerate()
            {
                let spans = if i == 0 {
                    vec![
                        Span::styled(format!("{key}: "), muted),
                        Span::styled(line, default),
                    ]
                } else {
                    vec![Span::styled(line, default)]
                };
                lines.push(tape_detail_line(spans, width));
            }
        }
    }
    lines
}

/// A detail pane's own field pairs: a key, right-aligned to
/// whichever other keys share its column, and the value spans
/// `wrap_detail_value` wraps under it.
type DetailFields = Vec<(&'static str, Vec<Span<'static>>)>;

/// Issue #716: the detail pane's own key style, kept apart
/// from the broader `fg_muted`-styled text elsewhere in the same
/// pane (timestamps, captions) -- it must differ from the value
/// style in every theme, including `terminal`, where `fg_muted`
/// (ANSI gray) renders the same as most terminals' own default
/// foreground; the dim modifier, not a colour, is what actually
/// tells them apart there, so every theme gets it, not only
/// `terminal`.
fn detail_key_style(ctx: &DrawCtx) -> Style {
    Style::default()
        .fg(ctx.theme.fg_muted)
        .add_modifier(Modifier::DIM)
}

/// Issue #716: one section's own titled rule (`── Reply ·
/// 41 t ───`), in the panel-title style end to end -- dashes filled
/// to `width`, never truncated even when `title` alone would already
/// overflow it (the rule still starts correctly; only the fill runs
/// out).
fn detail_section_rule(title: &str, width: usize, title_style: Style) -> Line<'static> {
    let prefix = format!("\u{2500}\u{2500} {title} ");
    let used = prefix.chars().count();
    let mut text = prefix;
    if used < width {
        text.push_str(&"\u{2500}".repeat(width - used));
    }
    tape_detail_line(vec![Span::styled(text, title_style)], width)
}

/// Issue #716: a field's own value wraps under its own
/// column, never under the key -- each wrapped word keeps whichever
/// span it came from, so a value built from more than one style
/// (a glyph, a bold total) still carries each piece's own look onto
/// whichever wrapped line it lands on. A single word wider than
/// `width` cells is hard-cut, the same rule `tape_word_wrap` already uses
/// for one plain string.
fn wrap_detail_value(spans: Vec<Span<'static>>, width: usize) -> Vec<Vec<Span<'static>>> {
    use oscilloscope_core::names::display_width;
    let mut words: Vec<(String, Style)> = Vec::new();
    for span in spans {
        for word in span.content.split_whitespace() {
            words.push((word.to_string(), span.style));
        }
    }
    if words.is_empty() {
        return vec![Vec::new()];
    }
    if width == 0 {
        return vec![
            words
                .into_iter()
                .map(|(text, style)| Span::styled(text, style))
                .collect(),
        ];
    }
    let mut lines: Vec<Vec<Span<'static>>> = Vec::new();
    let mut current: Vec<Span<'static>> = Vec::new();
    let mut current_len = 0usize;
    for (word, style) in words {
        let mut word = word.as_str();
        let mut word_len = display_width(word);
        let extra = if current_len == 0 { 0 } else { 1 };
        if current_len + extra + word_len > width && current_len > 0 {
            lines.push(std::mem::take(&mut current));
            current_len = 0;
        }
        while current_len == 0 && word_len > width {
            let (head, rest) = cut_at_cells(word, width);
            if rest.is_empty() {
                break;
            }
            lines.push(vec![Span::styled(head.to_string(), style)]);
            word_len -= display_width(head);
            word = rest;
        }
        if current_len > 0 {
            current.push(Span::raw(" "));
            current_len += 1;
        }
        current.push(Span::styled(word.to_string(), style));
        current_len += word_len;
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// Issue #716: the shared field renderer every detail pane
/// uses for its own key/value fields -- the Tape's own normal detail
/// pane, the Agent block (shared by the Tape, the Signal's and the
/// Store's full-screen step, and the Flow's Selected pane), and every
/// `focused_*_lines` section below. Keys are right-aligned to the
/// widest key actually present in `fields`, followed by exactly two
/// spaces; a value wraps under its own column with a hanging
/// indent of the same width.
fn detail_field_key_width(fields: &[(&'static str, Vec<Span<'static>>)]) -> usize {
    fields
        .iter()
        .map(|(k, _)| k.chars().count())
        .max()
        .unwrap_or(0)
}

/// Issue #716: a step's own key column keeps one width for its whole
/// lifetime, computed from every key that step's own kind could ever
/// show, not only the ones a particular draw happens to have -- a
/// running prompt's `First token`/`Received`/`Sent`/`Attempt` fields,
/// present only while it streams, must never widen the column while
/// they're there and narrow it again once they're gone. `Status`/
/// `Type`/`Tokens`/`Usual`/`Share` never exceed any of these.
fn detail_key_width_for_step(step: &oscilloscope_core::screens::FocusedStep) -> usize {
    use oscilloscope_core::screens::FocusDetail;
    match &step.detail {
        FocusDetail::Prompt { .. } => "First token".len(),
        FocusDetail::Agent { .. } => "Context".len(),
        // An `http` call's own `Response` key (issue #864) is one
        // character wider than a plain tool's `Command`.
        FocusDetail::Tool { .. } => "Response".len(),
        FocusDetail::Decision(_) | FocusDetail::Loop(_) | FocusDetail::Plain => "Status".len(),
    }
}

/// A Tokens line's own spans: `↑SENT ↓RECEIVED · TOTAL` -- cached
/// input (issue #627/#780) is a separate `Cached` field right under
/// this one, never folded into it, so this never needs to measure
/// or drop anything of its own.
fn tokens_line_spans(
    sent_text: &str,
    received_text: &str,
    total_text: &str,
    default: Style,
    muted: Style,
) -> Vec<Span<'static>> {
    let mut spans = vec![Span::styled(format!("↑{sent_text} "), default)];
    spans.push(Span::styled(format!("↓{received_text} "), default));
    spans.push(Span::styled("· ", muted));
    spans.push(Span::styled(
        total_text.to_string(),
        default.add_modifier(Modifier::BOLD),
    ));
    spans
}

fn detail_field_lines(
    fields: &[(&'static str, Vec<Span<'static>>)],
    key_width: usize,
    width: usize,
    ctx: &DrawCtx,
) -> Vec<Line<'static>> {
    if fields.is_empty() {
        return Vec::new();
    }
    let key_style = detail_key_style(ctx);
    let value_col = key_width + 2;
    let value_width = width.saturating_sub(value_col).max(1);
    let mut out = Vec::new();
    for (key, value) in fields {
        let wrapped = wrap_detail_value(value.clone(), value_width);
        for (i, line_spans) in wrapped.into_iter().enumerate() {
            let mut spans = Vec::new();
            if i == 0 {
                spans.push(Span::styled(format!("{key:>key_width$}  "), key_style));
            } else {
                spans.push(Span::raw(" ".repeat(value_col)));
            }
            spans.extend(line_spans);
            out.push(tape_detail_line(spans, width));
        }
    }
    out
}

/// Issue #716: whether the Tape's own detail pane should
/// follow a live step's growing content to the bottom -- `current`
/// is `App::details_scroll` as of this draw (already moved by
/// whatever key handling ran since the last one, including a manual
/// scroll away from the bottom); `prev_bottom` is the bottom that
/// same draw computed (`App::tape_detail_bottom`). `current >=
/// prev_bottom` is true both right after a `usize::MAX` jump-to-end
/// and on every redraw where nothing has since scrolled away from a
/// bottom reached earlier -- in either case the pane follows the
/// newly computed `bottom`; otherwise the scroll stays exactly where
/// it was, clamped only if the content has somehow shrunk under it.
/// Returns the resolved scroll offset and the bottom to remember for
/// the next call.
fn tape_detail_scroll_follow(
    current: usize,
    prev_bottom: usize,
    total: usize,
    viewport: usize,
) -> (usize, usize) {
    let bottom = total.saturating_sub(viewport.max(1));
    // `prev_bottom == 0` means the content fit the pane on the last
    // draw, not that the pane was scrolled to a real bottom -- without
    // the `prev_bottom > 0` guard, a step whose content later outgrows
    // the pane reads `current (0) >= prev_bottom (0)` as already there
    // and jumps to the new bottom on its own.
    let follow = current == usize::MAX || (prev_bottom > 0 && current >= prev_bottom);
    let scroll = if follow { bottom } else { current.min(bottom) };
    (scroll, bottom)
}

#[cfg(test)]
mod detail_renderer_tests {
    use super::*;
    use crate::theme::ThemeName;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn ctx<'a>(theme: &'a Theme, zone: &'a chrono::FixedOffset) -> DrawCtx<'a> {
        DrawCtx {
            theme,
            theme_banner: None,
            zone,
            no_animation: true,
        }
    }

    /// Issue #716: keys right-aligned to the widest one
    /// present, followed by exactly two spaces, a value wrapping
    /// under its own column with a hanging indent.
    #[test]
    fn detail_field_lines_right_aligns_keys_and_wraps_values_with_a_hanging_indent() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let c = ctx(&theme, &zone);
        let default = Style::default().fg(theme.text);
        let fields: DetailFields = vec![
            ("Status", vec![Span::styled("Done", default)]),
            (
                "Type",
                vec![Span::styled(
                    "a value long enough to wrap under its own column",
                    default,
                )],
            ),
        ];
        let key_width = detail_field_key_width(&fields);
        assert_eq!(key_width, "Status".len());
        let lines = detail_field_lines(&fields, key_width, 30, &c);
        let text: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        assert_eq!(text[0].trim_end(), "Status  Done");
        assert!(text[1].starts_with("  Type  "), "{:?}", text[1]);
        // The wrapped continuation line hangs under the value
        // column, not under the key.
        assert!(text[2].starts_with("        "), "{:?}", text[2]);
        assert!(!text[2].trim_start().is_empty());
    }

    /// A value wider than the pane still wraps (hard-cut), rather
    /// than running off it.
    #[test]
    fn wrap_detail_value_hard_cuts_a_word_wider_than_the_pane() {
        let default = Style::default();
        let spans = vec![Span::styled("supercalifragilisticexpialidocious", default)];
        let wrapped = wrap_detail_value(spans, 10);
        assert!(wrapped.len() > 1, "{wrapped:?}");
        for line in &wrapped {
            let len: usize = line.iter().map(|s| s.content.chars().count()).sum();
            assert!(len <= 10, "{line:?}");
        }
    }

    /// A long word that follows a short one is still hard-cut, not
    /// run off the pane's edge -- the short word flushes its own
    /// line first, then the long one is cut the same way a lone
    /// long word already is.
    #[test]
    fn wrap_detail_value_hard_cuts_a_long_word_that_follows_a_short_one() {
        let default = Style::default();
        let spans = vec![Span::styled(
            "cd supercalifragilisticexpialidocious",
            default,
        )];
        let wrapped = wrap_detail_value(spans, 10);
        assert!(wrapped.len() > 2, "{wrapped:?}");
        for line in &wrapped {
            let len: usize = line.iter().map(|s| s.content.chars().count()).sum();
            assert!(len <= 10, "{line:?}");
        }
        let first: String = wrapped[0].iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(first, "cd");
    }

    #[test]
    fn wrap_detail_value_counts_cells() {
        let wrapped = wrap_detail_value(vec![Span::raw("ab 注文の状態 c")], 5);
        let text = |line: &Vec<Span>| line.iter().map(|s| s.content.as_ref()).collect::<String>();
        let lines: Vec<String> = wrapped.iter().map(text).collect();
        assert_eq!(lines, ["ab", "注文", "の状", "態 c"]);
    }

    /// A newline or a tab inside a value is whitespace too, same as
    /// `tape_word_wrap` already treats it -- ratatui drops `\n` when
    /// it draws, so splitting on `' '` alone glues the words either
    /// side of it together.
    #[test]
    fn wrap_detail_value_treats_a_newline_and_a_tab_as_whitespace() {
        let default = Style::default();
        let spans = vec![Span::styled("bash -c\n\tchange.Then rebuild", default)];
        let wrapped = wrap_detail_value(spans, 80);
        assert_eq!(wrapped.len(), 1, "{wrapped:?}");
        let text: String = wrapped[0].iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "bash -c change.Then rebuild");
    }

    /// Issue #716: a section's own titled rule fills the
    /// width with dashes, in the panel-title style end to end.
    #[test]
    fn detail_section_rule_fills_the_width_with_dashes_in_the_title_style() {
        let title_style = Style::default().add_modifier(Modifier::BOLD);
        let line = detail_section_rule("Reply · 41 t", 30, title_style);
        let text = line.to_string();
        assert_eq!(text.chars().count(), 30);
        assert!(text.starts_with("── Reply · 41 t ─"), "{text}");
        assert!(line.spans.iter().all(|s| s.style == title_style));
    }

    /// Issue #716: the key style differs from the value
    /// style in every theme, including `terminal`, where `fg_muted`
    /// alone would read the same as the default foreground.
    #[test]
    fn detail_key_style_differs_from_the_value_style_in_every_theme() {
        use clap::ValueEnum;
        let value_style = Style::default().fg(Color::Reset);
        let zone = test_zone();
        for name in ThemeName::value_variants() {
            let theme = Theme::for_name(*name);
            let key_style = detail_key_style(&ctx(&theme, &zone));
            assert!(
                key_style.add_modifier.contains(Modifier::DIM),
                "{name:?}: the key must carry the dim modifier"
            );
            assert_ne!(
                key_style.fg,
                Some(theme.text),
                "{name:?}: the key's colour must never be the theme's own text colour"
            );
            assert_ne!(
                key_style,
                Style::default().fg(theme.text),
                "{name:?}: the key style must differ from the default text style"
            );
            assert_ne!(key_style, value_style, "{name:?}");
        }
    }

    /// Issue #716: scroll clamping, resetting on a fresh
    /// selection (`usize::MAX`, never already at the bottom) and
    /// following a live step's growing content only while the pane
    /// was already scrolled to the bottom.
    #[test]
    fn tape_detail_scroll_follow_clamps_resets_and_follows_only_from_the_bottom() {
        // A fresh selection's own `details_scroll = 0` never reads as
        // already at the bottom against `tape_detail_bottom`'s own
        // `usize::MAX` reset -- it stays at the top even though the
        // content overflows the viewport.
        let (scroll, bottom) = tape_detail_scroll_follow(0, usize::MAX, 50, 10);
        assert_eq!((scroll, bottom), (0, 40));
        // Jumping to the end (`usize::MAX`, the same sentinel `End`/
        // `G` already use) lands on the real bottom.
        let (scroll, bottom) = tape_detail_scroll_follow(usize::MAX, bottom, 50, 10);
        assert_eq!((scroll, bottom), (40, 40));
        // Already at the bottom, and the content grows: the pane
        // follows it to the new bottom.
        let (scroll, bottom) = tape_detail_scroll_follow(scroll, bottom, 60, 10);
        assert_eq!((scroll, bottom), (50, 50));
        // A manual scroll up and away from the bottom...
        let scroll = scroll - 1;
        // ... stops the pane from following further growth.
        let (scroll, bottom) = tape_detail_scroll_follow(scroll, bottom, 70, 10);
        assert_eq!((scroll, bottom), (49, 60));
    }

    /// A fresh selection whose content fits the pane (`bottom == 0`)
    /// must never read as already at the bottom once that content
    /// grows past it -- a running agent's transcript outgrowing the
    /// pane must stay at the top, not jump down, when the scroll was
    /// never moved away from it in the first place.
    #[test]
    fn tape_detail_scroll_follow_does_not_jump_once_content_that_fit_grows_past_the_pane() {
        let (scroll, bottom) = tape_detail_scroll_follow(0, usize::MAX, 5, 10);
        assert_eq!((scroll, bottom), (0, 0));
        let (scroll, bottom) = tape_detail_scroll_follow(scroll, bottom, 5, 10);
        assert_eq!((scroll, bottom), (0, 0));
        let (scroll, bottom) = tape_detail_scroll_follow(scroll, bottom, 15, 10);
        assert_eq!((scroll, bottom), (0, 5), "must stay at the top: {scroll}");
    }

    /// A step's own key column keeps the widest key its own kind
    /// could ever show, whether or not this particular draw has one
    /// -- a running prompt's column never narrows once `First token`
    /// is gone, and a plain tool's never grows for it at all.
    #[test]
    fn detail_key_width_for_step_is_fixed_by_kind_not_by_the_fields_present_now() {
        use oscilloscope_core::screens::FocusDetail;
        let mut screen = long_reply_tape_screen();
        let step = screen.selected.as_mut().unwrap();
        step.detail = FocusDetail::Prompt {
            tokens: None,
            estimated: false,
            snippet: None,
        };
        assert_eq!(detail_key_width_for_step(step), "First token".len());
        step.detail = FocusDetail::Tool {
            command: None,
            exit_code: None,
            stdout: None,
            stderr: None,
            live: None,
            http_request: None,
            http_response: None,
        };
        assert_eq!(detail_key_width_for_step(step), "Response".len());
        step.detail = FocusDetail::Plain;
        assert_eq!(detail_key_width_for_step(step), "Status".len());
    }

    /// `Transcript · N calls` for a read that reaches the session's
    /// own start; once the read window is truncated, the title
    /// instead gives the session's own whole total, from whichever
    /// of `live`/`raw_tool_calls` is known.
    #[test]
    fn transcript_section_title_gives_the_whole_total_once_the_read_window_is_truncated() {
        use oscilloscope_core::transcript::{TranscriptView, build_transcript_view};
        let calls = vec![serde_json::json!({
            "type": "tool_start",
            "id": 1,
            "tool": "bash",
            "target": "ls",
            "t": "2026-01-01T00:00:00Z",
        })];
        let not_truncated = build_transcript_view(&calls, false);
        assert_eq!(
            transcript_section_title(Some(&not_truncated), &None, Some(99)),
            "Transcript · 1 call"
        );
        let truncated = TranscriptView {
            truncated: true,
            ..build_transcript_view(&calls, true)
        };
        assert_eq!(
            transcript_section_title(Some(&truncated), &None, Some(42)),
            "Transcript · 42 calls"
        );
        assert_eq!(
            transcript_section_title(Some(&truncated), &None, None),
            "Transcript · last 1 call"
        );
    }

    /// The last 20 lines of a longer text, and how many came before
    /// them; unchanged, with nothing dropped, at 20 lines or fewer.
    #[test]
    fn tail_20_lines_keeps_the_last_20_and_counts_what_came_before() {
        let short = "a\nb\nc";
        assert_eq!(tail_20_lines(short), (short, None));
        let long: String = (1..=25)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let (tail, earlier) = tail_20_lines(&long);
        assert_eq!(earlier, Some(5));
        assert_eq!(tail.lines().count(), 20);
        assert_eq!(tail.lines().next(), Some("6"));
        assert_eq!(tail.lines().last(), Some("25"));
    }

    fn long_reply_tape_screen() -> oscilloscope_core::screens::TapeScreen {
        use oscilloscope_core::model::RowStatus;
        use oscilloscope_core::screens::{
            FocusDetail, FocusedStep, TapeHead, TapeScreen, TapeSelectedDetail,
        };
        let step = FocusedStep {
            path: "prime.ask".to_string(),
            breadcrumb: "ask".to_string(),
            kind_label: "prompt",
            provider_or_model: None,
            since_ts: None,
            finished_ts: Some("2026-01-01T00:00:05Z".to_string()),
            elapsed_s: Some(5.0),
            detail: FocusDetail::Plain,
            status: RowStatus {
                kind: StatusKind::Done,
                skip_reason: None,
                retrying: false,
            },
            error: None,
            value: None,
            received: None,
            tokens: None,
            cost_usd: None,
            tokens_cached_in: None,
            value_full: None,
            prompt_sent_full: None,
            params_rendered_full: None,
            usual_tokens: None,
            share_pct: None,
            attempts: Vec::new(),
            retries_used: None,
            meta_extra: Vec::new(),
            usual_busy_p50_s: None,
            usual_busy_p90_s: None,
            description: None,
        };
        TapeScreen {
            record: Default::default(),
            last_finished: None,
            unit: 50,
            items: Vec::new(),
            done: 0,
            running: 0,
            ahead: 0,
            head: TapeHead::Normal,
            selected_breadcrumb: Some(step.breadcrumb.clone()),
            selected: Some(step),
            selected_usual: None,
            selected_share_pct: None,
            selected_detail: Some(TapeSelectedDetail {
                reply: Some(
                    (1..=40)
                        .map(|n| format!("Line {n} of the reply."))
                        .collect::<Vec<_>>()
                        .join(" "),
                ),
                reply_tokens: Some(200),
                ..Default::default()
            }),
            starting_detail: None,
            ended_detail: None,
            failed_detail: None,
        }
    }

    /// Each row of `buffer`, trailing blanks trimmed.
    fn buffer_rows(buffer: &ratatui::buffer::Buffer) -> Vec<String> {
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    /// The Tape's detail pane, 60x12, with the run selected
    /// (`prime`) under `header`.
    fn run_started_tape_pane_rows(header: &oscilloscope_core::render::Header) -> Vec<String> {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = ctx(&theme, &zone);
        let mut screen = long_reply_tape_screen();
        screen.selected = None;
        screen.selected_breadcrumb = None;
        screen.items = vec![oscilloscope_core::screens::TapeItem::RunStarted {
            ts: Some("2026-01-01T00:00:00Z".to_string()),
            document: header.document.clone(),
            engine: "cof 0.1.0".to_string(),
        }];
        let mut app = crate::keys::App::new(false);
        app.selected_path = Some("prime".to_string());
        let mut terminal = ratatui::Terminal::new(TestBackend::new(60, 12)).unwrap();
        terminal
            .draw(|f| {
                draw_tape_detail(
                    f,
                    f.area(),
                    &screen,
                    header,
                    &mut app,
                    None,
                    "2026-01-01T00:00:05Z",
                    &ctx,
                )
            })
            .unwrap();
        buffer_rows(terminal.backend().buffer())
    }

    /// The Flow's Selected pane, 60x12, with `■ Start` selected
    /// (`prime`) under `header`.
    fn start_flow_pane_rows(header: &oscilloscope_core::render::Header) -> Vec<String> {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = ctx(&theme, &zone);
        let screen = oscilloscope_core::screens::FlowScreen {
            rail: Default::default(),
            level: "prime".to_string(),
            track: Default::default(),
            timeline: None,
            breadcrumb: Vec::new(),
            level_neighbours: (None, None),
            unit: 0,
            story: Vec::new(),
            selected_pass: None,
            selected_decision: None,
            selected_step: None,
            last_finished: None,
            head: Default::default(),
        };
        let mut app = crate::keys::App::new(false);
        app.selected_path = Some("prime".to_string());
        let mut terminal = ratatui::Terminal::new(TestBackend::new(60, 12)).unwrap();
        terminal
            .draw(|f| {
                draw_flow_selected_pane(
                    f,
                    f.area(),
                    true,
                    &screen,
                    header,
                    &mut app,
                    None,
                    &ctx,
                    "2026-01-01T00:00:05Z",
                )
            })
            .unwrap();
        buffer_rows(terminal.backend().buffer())
    }

    /// Issue #908: with the run selected, the Tape's detail pane
    /// is the run's own -- its name, file and description, then the
    /// start clock and engine (the engine's version with it).
    #[test]
    fn the_tapes_run_started_pane_shows_the_runs_name_file_and_description() {
        let header = test_run_header(
            Some("Nightly triage"),
            Some("Sorts the night's failures by owner."),
        );
        let rows = run_started_tape_pane_rows(&header);
        assert!(rows[0].contains("Run Started · Selected"), "{rows:#?}");
        let body: Vec<&str> = rows[1..]
            .iter()
            .map(|r| r.trim_matches('│').trim())
            .collect();
        assert_eq!(
            &body[..5],
            &[
                "Name  Nightly triage",
                "File  run.yml",
                "Description  Sorts the night's failures by owner.",
                "Started  00:00:00",
                "Engine  cof 0.1.0",
            ],
            "{rows:#?}"
        );
    }

    /// Issue #908: a run with no name and a document with no
    /// description of its own leave both rows out.
    #[test]
    fn the_tapes_run_started_pane_leaves_out_a_missing_name_and_description() {
        let header = test_run_header(None, None);
        let rows = run_started_tape_pane_rows(&header);
        assert!(rows[0].contains("Run Started · Selected"), "{rows:#?}");
        let body: Vec<&str> = rows[1..]
            .iter()
            .map(|r| r.trim_matches('│').trim())
            .collect();
        assert_eq!(
            &body[..3],
            &["File  run.yml", "Started  00:00:00", "Engine  cof 0.1.0"],
            "{rows:#?}"
        );
        assert!(
            !rows
                .iter()
                .any(|r| r.contains("Name") || r.contains("Description"))
        );
    }

    /// Issue #908: `■ Start` selected, the Flow's Selected pane is the
    /// same run's own pane, with the bare engine name `Start` itself
    /// shows.
    #[test]
    fn the_flows_start_pane_shows_the_runs_name_file_and_description() {
        let header = test_run_header(
            Some("Nightly triage"),
            Some("Sorts the night's failures by owner."),
        );
        let rows = start_flow_pane_rows(&header);
        assert!(rows[0].contains("Start · Selected"), "{rows:#?}");
        let body: Vec<&str> = rows[1..]
            .iter()
            .map(|r| r.trim_matches('│').trim())
            .collect();
        assert_eq!(
            &body[..5],
            &[
                "Name  Nightly triage",
                "File  run.yml",
                "Description  Sorts the night's failures by owner.",
                "Started  00:00:00",
                "Engine  cof",
            ],
            "{rows:#?}"
        );
    }

    /// Issue #908: the Flow's own pane leaves out a missing name and
    /// description the same way the Tape's does.
    #[test]
    fn the_flows_start_pane_leaves_out_a_missing_name_and_description() {
        let header = test_run_header(None, None);
        let rows = start_flow_pane_rows(&header);
        assert!(rows[0].contains("Start · Selected"), "{rows:#?}");
        let body: Vec<&str> = rows[1..]
            .iter()
            .map(|r| r.trim_matches('│').trim())
            .collect();
        assert_eq!(
            &body[..3],
            &["File  run.yml", "Started  00:00:00", "Engine  cof"],
            "{rows:#?}"
        );
        assert!(
            !rows
                .iter()
                .any(|r| r.contains("Name") || r.contains("Description"))
        );
    }

    /// Issue #716: the pane's own bottom border reads `↓ n
    /// more` once its content overflows it, `Tab` gives it the
    /// accent border, and scrolling it down (the list selection
    /// untouched) makes the top border read `↑ n above`.
    #[test]
    fn draw_tape_detail_shows_the_overflow_borders_once_focused_and_scrolled() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let screen = long_reply_tape_screen();
        let header = test_run_header(None, None);
        let mut app = crate::keys::App::new(false);
        app.selected_path = Some("prime.ask".to_string());
        let backend = ratatui::backend::TestBackend::new(60, 10);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                draw_tape_detail(
                    f,
                    f.area(),
                    &screen,
                    &header,
                    &mut app,
                    None,
                    "2026-01-01T00:00:05Z",
                    &ctx,
                )
            })
            .unwrap();
        let unfocused = terminal.backend().to_string();
        assert!(unfocused.contains("↓"), "{unfocused}");
        assert!(unfocused.contains("more"), "{unfocused}");
        assert!(!unfocused.contains("above"), "{unfocused}");

        app.pane = Pane::Details;
        app.details_scroll = 3;
        terminal
            .draw(|f| {
                draw_tape_detail(
                    f,
                    f.area(),
                    &screen,
                    &header,
                    &mut app,
                    None,
                    "2026-01-01T00:00:05Z",
                    &ctx,
                )
            })
            .unwrap();
        let focused = terminal.backend().to_string();
        assert!(focused.contains("above"), "{focused}");
        assert_eq!(app.selected_path.as_deref(), Some("prime.ask"));
    }

    fn totals_row_header(tokens_cached_in: Option<u64>) -> oscilloscope_core::render::Header {
        oscilloscope_core::render::Header {
            document: "demo.yml".to_string(),
            description: None,
            engine: "cof".to_string(),
            run_id: None,
            label: None,
            status: oscilloscope_core::model::RunStatus::Running,
            elapsed_s: 10.0,
            run_start_ts: None,
            run_end_ts: None,
            effects_done: 3,
            effects_planned: Some(6),
            effects_planned_is_lower_bound: false,
            effects_planned_full: None,
            tokens_sent: 24_900_000,
            tokens_received: 125_000,
            tokens_sent_live_estimate: 0,
            tokens_received_live_estimate: 0,
            tokens_cached_in,
            cost: None,
            innermost_loop_eta_s: None,
            innermost_loop_eta_ts: None,
            history_eta_ts: None,
            history_eta_rarer: Vec::new(),
            history_phases: Default::default(),
            usual_dev_pct: None,
            history_usual_total_s: None,
            history_usual_total_tokens: None,
            history_same_hash_count: None,
            history_step_usual: Default::default(),
            latest_report: None,
            engine_alive: true,
        }
    }

    fn drawn_totals_row(
        header: &oscilloscope_core::render::Header,
        width: u16,
        form: TotalsRowForm,
    ) -> String {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut terminal = Terminal::new(TestBackend::new(width, 1)).unwrap();
        terminal
            .draw(|f| draw_totals_row(f, f.area(), header, form, None, None, &ctx))
            .unwrap();
        let text = terminal.backend().to_string();
        text.trim().trim_matches('"').trim_end().to_string()
    }

    /// `design/tui-design.md` §3.3: as the row narrows, the rarer
    /// phases' counts go first, then the cached input, then those phases
    /// from the last, then the effects, then the unpriced share; the time
    /// and every other figure stay whole.
    #[test]
    fn totals_row_drops_its_parts_in_order_as_it_narrows() {
        let rarer =
            |name: &str, usual_s: f64, worked_runs: usize| oscilloscope_core::phase::RarerPhase {
                name: name.to_string(),
                usual_s,
                worked_runs,
                runs: 10,
            };
        let mut header = totals_row_header(Some(24_600_000));
        header.usual_dev_pct = Some(12.0);
        header.history_eta_ts = Some("2026-10-08T17:49:29Z".to_string());
        header.history_eta_rarer = vec![rarer("fix", 17.0, 4), rarer("notify", 3.0, 2)];
        header.cost = Some(oscilloscope_core::render::RunCost {
            usd: 1.79,
            is_lower_bound: true,
            unpriced_share: 0.04,
        });
        let clock =
            oscilloscope_core::format::format_clock_time("2026-10-08T17:49:29Z", &test_zone())
                .unwrap();
        let head = " Totals ↑24.9M (24.6 Mt cached) ↓125k · 25.0 Mt  +12% Usual  3/6 Effects  ETA ";
        let uncached = head.replace("(24.6 Mt cached) ", "");
        let bare = uncached.replace("3/6 Effects  ", "");
        let counts = ", +17s if fix runs (4 of 10), +3s if notify runs (2 of 10)";
        let both = ", +17s if fix runs, +3s if notify runs";
        let cost = "  Cost ≥$1.79 · 4% unpriced";
        let forms = [
            format!("{head}{clock}{counts}{cost}"),
            format!("{head}{clock}{both}{cost}"),
            format!("{uncached}{clock}{both}{cost}"),
            format!("{uncached}{clock}, +17s if fix runs{cost}"),
            format!("{uncached}{clock}{cost}"),
            format!("{bare}{clock}{cost}"),
            format!("{bare}{clock}  Cost ≥$1.79"),
        ];
        for (index, form) in forms.iter().enumerate() {
            let width = form.chars().count() as u16;
            assert_eq!(&drawn_totals_row(&header, width, TotalsRowForm::Full), form);
            if let Some(narrower) = forms.get(index + 1) {
                assert_eq!(
                    &drawn_totals_row(&header, width - 1, TotalsRowForm::Full),
                    narrower
                );
            }
        }
        let compact = format!(" Totals 25.0 Mt +12% · 3/6 · ETA {clock}");
        assert_eq!(
            drawn_totals_row(&header, 60, TotalsRowForm::Compact),
            compact
        );
        let bare_compact = format!(" Totals 25.0 Mt +12% · ETA {clock}");
        let width = bare_compact.chars().count() as u16;
        assert_eq!(
            drawn_totals_row(&header, width, TotalsRowForm::Compact),
            bare_compact
        );

        // The short row never says more than its own parts, however wide.
        let short = |width| drawn_totals_row(&header, width, TotalsRowForm::Short);
        assert_eq!(short(200), forms[5]);
        let width_of = |form: &str| form.chars().count() as u16;
        assert_eq!(short(width_of(&forms[5]) - 1), forms[6]);
        assert_eq!(short(width_of(&forms[6]) - 1), bare_compact);

        // A pane too narrow for every full form, such as the Signal's
        // beside others, has the compact ones, with no figure cut.
        let narrowest_full = forms[forms.len() - 1].chars().count() as u16;
        assert_eq!(
            drawn_totals_row(&header, narrowest_full - 1, TotalsRowForm::Full),
            compact
        );
        assert_eq!(
            drawn_totals_row(&header, width, TotalsRowForm::Full),
            bare_compact
        );
    }

    /// With no history there is no time, and no cost until a call
    /// reports one.
    #[test]
    fn totals_row_shows_a_dash_for_an_unknown_eta_and_cost() {
        let text = drawn_totals_row(&totals_row_header(None), 120, TotalsRowForm::Full);
        assert!(text.ends_with("3/6 Effects  ETA —  Cost —"), "{text}");
    }

    /// Issue #627/#780: the Totals row shows cached input right
    /// after the sent figure, as a muted parenthetical, wherever the
    /// run's own totals carry one.
    #[test]
    fn totals_row_shows_cached_input_after_the_sent_figure() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let header = totals_row_header(Some(24_600_000));
        let mut terminal = Terminal::new(TestBackend::new(120, 1)).unwrap();
        terminal
            .draw(|f| {
                draw_totals_row(f, f.area(), &header, TotalsRowForm::Full, None, None, &ctx);
            })
            .unwrap();
        let text = terminal.backend().to_string();
        assert!(text.contains("↑24.9M (24.6 Mt cached) ↓125k"), "{text}");
    }

    /// The same cached-input figure as above, but at a width too
    /// narrow for the whole row -- the parenthetical drops first,
    /// and the sent/received figures keep every one of their own
    /// digits (issue #627/#780's drop-first rule).
    #[test]
    fn totals_row_drops_cached_input_at_a_narrow_width() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let header = totals_row_header(Some(24_600_000));
        let mut terminal = Terminal::new(TestBackend::new(60, 1)).unwrap();
        terminal
            .draw(|f| {
                draw_totals_row(f, f.area(), &header, TotalsRowForm::Full, None, None, &ctx);
            })
            .unwrap();
        let text = terminal.backend().to_string();
        assert!(!text.contains("cached"), "{text}");
        assert!(text.contains("↑24.9M ↓125k"), "{text}");
    }

    /// At the narrowest width the cached parenthetical still fits,
    /// Cost's own trailing dash -- pushed after the parenthetical is
    /// decided, but not yet counted in the width check that decides
    /// it -- must still have its own room, never clipped off the end
    /// of the row.
    #[test]
    fn totals_row_never_clips_the_trailing_dash_when_cached_input_just_fits() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let header = totals_row_header(Some(24_600_000));
        let render_at = |width: u16| {
            let mut terminal = Terminal::new(TestBackend::new(width, 1)).unwrap();
            terminal
                .draw(|f| {
                    draw_totals_row(f, f.area(), &header, TotalsRowForm::Full, None, None, &ctx);
                })
                .unwrap();
            terminal.backend().to_string()
        };
        let width = (40..=80u16)
            .find(|&w| render_at(w).contains("cached"))
            .expect("cached must fit somewhere in this range");
        let text = render_at(width);
        // `TestBackend`'s own `Display` (`buffer_view`) wraps each
        // row in a literal `"..."`, so the real row content's own
        // last character sits right before that closing quote.
        assert!(
            text.trim_end().trim_end_matches('"').ends_with('—'),
            "the row's own trailing dash must never be clipped at the \
             narrowest width cached still fits; got:\n{text:?}"
        );
    }

    /// With nothing reported, the Totals row draws exactly as it did
    /// before cached input existed at all.
    #[test]
    fn totals_row_has_no_parenthetical_with_no_cached_input() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let header = totals_row_header(None);
        let mut terminal = Terminal::new(TestBackend::new(120, 1)).unwrap();
        terminal
            .draw(|f| {
                draw_totals_row(f, f.area(), &header, TotalsRowForm::Full, None, None, &ctx);
            })
            .unwrap();
        let text = terminal.backend().to_string();
        assert!(!text.contains("cached"), "{text}");
        assert!(text.contains("↑24.9M ↓125k"), "{text}");
    }
}

/// How a step's details are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetailView {
    /// Beside the list, which has the keys.
    Beside,
    /// Beside the list, with the keys: they scroll it.
    Focused,
    /// In place of the list.
    FullScreen,
}

/// What the lines of the Tape's detail pane depend on.
#[derive(Debug, Clone, PartialEq)]
struct TapeDetailKey {
    /// `App::tape_build`.
    build: u64,
    path: Option<String>,
    size: (usize, usize),
    view: DetailView,
    meta_unfolded: bool,
    now: String,
    theme: crate::theme::ThemeName,
}

/// The lines of the Tape's detail pane, kept until something they
/// depend on changes: a reply can be megabytes long, and a live run
/// draws ten times a second.
#[derive(Debug, Clone, PartialEq)]
pub struct TapeDetailLines {
    key: TapeDetailKey,
    lines: Vec<Line<'static>>,
    follows: Option<usize>,
}

/// A phase's usual time, its range and `runs N of M`.
fn phase_usual_spans(
    usual: &oscilloscope_core::phase::PhaseUsual,
    ctx: &DrawCtx,
) -> Vec<Span<'static>> {
    use oscilloscope_core::format::{format_about_usual_time, format_usual_range};
    let default = Style::default().fg(ctx.theme.text);
    let muted = Style::default().fg(ctx.theme.fg_muted);
    let about = usual.usual_s.map(format_about_usual_time);
    let mut spans: Vec<_> = about
        .map(|t| Span::styled(t, default))
        .into_iter()
        .collect();
    let range = usual.range_s.map(format_usual_range);
    for part in range.into_iter().chain([usual.runs_text()]) {
        if !spans.is_empty() {
            spans.push(Span::styled(" · ", muted));
        }
        spans.push(Span::styled(part, muted));
    }
    spans
}

/// A phase's `Cost`; `None` when it has no tokens to pay for.
fn phase_cost_text(phase: &oscilloscope_core::record::RecordPhase) -> Option<String> {
    phase.tokens?;
    let cost = phase.cost;
    let text =
        (cost.usd).map(|usd| oscilloscope_core::format::format_cost(usd, cost.is_lower_bound));
    Some(text.unwrap_or_else(|| "—".to_string()))
}

/// The pane of a selected phase that isn't one single call.
fn tape_phase_detail_lines(
    phase: &oscilloscope_core::record::RecordPhase,
    width: usize,
    ctx: &DrawCtx,
) -> Vec<Line<'static>> {
    use oscilloscope_core::format::{format_duration, format_tokens};
    let default = Style::default().fg(ctx.theme.text);
    let text = |text: String| vec![Span::styled(text, default)];
    let (glyph, word, style) = tape_status_glyph_word_style(phase.status, ctx.theme);
    let status = Span::styled(format!("{glyph} {word}"), style);
    let mut fields: DetailFields = vec![("Status", vec![status])];
    if let Some(s) = phase.time_s {
        fields.push(("Time", text(format_duration(s))));
    }
    if let Some(usual) = &phase.usual {
        fields.push(("Usual", phase_usual_spans(usual, ctx)));
    }
    if let Some(tokens) = phase.tokens {
        fields.push(("Tokens", text(format_tokens(tokens))));
    }
    fields.extend(phase_cost_text(phase).map(|cost| ("Cost", text(cost))));
    let description = phase.description.as_deref();
    let mut lines = detail_description_lines(description, width.saturating_sub(1), width, ctx);
    let key_width = detail_field_key_width(&fields);
    lines.extend(detail_field_lines(&fields, key_width, width, ctx));
    lines
}

/// The Normal/Usual states' own detail pane (§2.1): the selected
/// row's own description in full, then its Status, Type, Tokens,
/// Usual, Share, then the prompt sent and the reply in full, each
/// headed with its own token count.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn tape_normal_detail_lines(
    screen: &oscilloscope_core::screens::TapeScreen,
    width: usize,
    height: usize,
    transcript_view: Option<&oscilloscope_core::transcript::TranscriptView>,
    now: &str,
    meta_unfolded: bool,
    view: DetailView,
    ctx: &DrawCtx,
) -> Vec<Line<'static>> {
    tape_normal_detail_lines_and_end(
        screen,
        width,
        height,
        transcript_view,
        now,
        meta_unfolded,
        view,
        ctx,
    )
    .0
}

/// A step's value for its Produced section. A prompt's is its Reply,
/// and a tool's is often what it printed, which Output has.
fn produced_value(step: &oscilloscope_core::screens::FocusedStep) -> Option<&str> {
    use oscilloscope_core::screens::FocusDetail;
    let value = step.value_full.as_deref()?;
    let is_shown = match &step.detail {
        FocusDetail::Prompt { .. } => true,
        FocusDetail::Tool { stdout, .. } => {
            (stdout.as_deref()).is_some_and(|printed| printed.trim_end() == value.trim_end())
        }
        _ => false,
    };
    (!is_shown).then_some(value)
}

/// [`tape_normal_detail_lines`], plus the end of what the pane follows
/// (an index one past its last line): the reply of a running prompt,
/// or an agent's transcript. The pane opens with it at the bottom.
#[allow(clippy::too_many_arguments)]
fn tape_normal_detail_lines_and_end(
    screen: &oscilloscope_core::screens::TapeScreen,
    width: usize,
    // The rows the pane has.
    height: usize,
    transcript_view: Option<&oscilloscope_core::transcript::TranscriptView>,
    now: &str,
    meta_unfolded: bool,
    view: DetailView,
    ctx: &DrawCtx,
) -> (Vec<Line<'static>>, Option<usize>) {
    let mut follows = None;
    let scrolls = view != DetailView::Beside;
    let muted = Style::default().fg(ctx.theme.fg_muted);
    let default = Style::default().fg(ctx.theme.text);
    let dim = Style::default().fg(ctx.theme.dim);
    let title_bold = Style::default()
        .fg(ctx.theme.text)
        .add_modifier(Modifier::BOLD);
    let Some(step) = &screen.selected else {
        return (
            vec![tape_detail_line(
                vec![Span::styled("nothing selected", default)],
                width,
            )],
            None,
        );
    };
    let detail = screen.selected_detail.clone().unwrap_or_default();
    // A phase that is one call: the call's pane has the phase's own
    // figures too.
    let one_call_phase = (screen.record.phases.iter())
        .find(|phase| phase.own_call.is_some() && phase.path == step.path);
    let mut lines = Vec::new();

    // Issue #716: the selected effect's own `description:`, wrapped
    // in full, ahead of every field below.
    lines.extend(detail_description_lines(
        detail.description.as_deref(),
        width.saturating_sub(1),
        width,
        ctx,
    ));

    let mut fields: DetailFields = Vec::new();

    let (glyph, word, glyph_style) = tape_status_glyph_word_style(step.status.kind, ctx.theme);
    let finished_clock = detail
        .finished_ts
        .as_deref()
        .and_then(|t| oscilloscope_core::format::format_clock_time(t, ctx.zone));
    let mut status_value = String::new();
    if let Some(secs) = step.elapsed_s {
        status_value.push_str(&oscilloscope_core::format::format_duration(secs));
    }
    if let Some(clock) = finished_clock {
        if !status_value.is_empty() {
            status_value.push_str(" · ");
        }
        status_value.push_str(&clock);
    }
    if let Some(usual_busy) = tool_usual_busy_suffix(step) {
        if !status_value.is_empty() {
            status_value.push_str(" · ");
        }
        status_value.push_str(&usual_busy);
    }
    // While a prompt runs with a phase its adapter has already
    // published, the Status field reads the phase instead of the
    // plain elapsed time ("Thinking 25s", "Writing 12s · thought
    // 25s") -- unchanged for every other row, for a streaming
    // prompt whose adapter never publishes one, and before the
    // first delta, when no adapter has published a phase yet.
    let phase_status_text = detail.live.as_ref().and_then(|live| {
        oscilloscope_core::screens::tape_prompt_pane_status_phase_text(live, step.elapsed_s)
    });
    fields.push((
        "Status",
        match &phase_status_text {
            Some(text) => vec![Span::styled(format!("{glyph} {text}"), glyph_style)],
            None if status_value.is_empty() => {
                vec![Span::styled(format!("{glyph} {word}"), glyph_style)]
            }
            None => vec![
                Span::styled(format!("{glyph} {word} "), glyph_style),
                Span::styled("· ", muted),
                Span::styled(status_value, default),
            ],
        },
    ));
    // The live words of a running prompt leave its whole time out.
    let phase_time = one_call_phase.and_then(|phase| phase.time_s);
    if let Some(s) = phase_time.filter(|_| phase_status_text.is_some()) {
        let time = oscilloscope_core::format::format_duration(s);
        fields.push(("Time", vec![Span::styled(time, default)]));
    }

    let type_text = match step.provider_or_model.as_deref() {
        Some(m) if m != step.kind_label => format!("{} · {m}", step.kind_label),
        _ => step.kind_label.to_string(),
    };
    fields.push(("Type", vec![Span::styled(type_text, default)]));
    // Issue #675's Live block: a running prompt shows its own live
    // figures here, in place of the Tokens line below (never both --
    // `detail.tokens_sent`/`_received` are `None` for exactly as long
    // as `detail.live` is `Some`, since a running prompt's own exact
    // tokens don't exist yet).
    if let Some(live) = &detail.live {
        if !live.streaming {
            fields.push((
                "Live",
                vec![Span::styled("no live figures from this adapter", muted)],
            ));
        } else {
            let first_token_value = if live.waiting_for_first_token {
                format!(
                    "waiting · {}",
                    live.elapsed_s
                        .map(oscilloscope_core::format::format_duration)
                        .unwrap_or_default()
                )
            } else {
                format!(
                    "after {}",
                    live.first_token_elapsed_s
                        .map(oscilloscope_core::format::format_duration)
                        .unwrap_or_default()
                )
            };
            fields.push((
                "First token",
                vec![Span::styled(first_token_value, default)],
            ));
            if let Some((n, is_estimate)) = live.tokens_received_or_estimate() {
                let marker = if is_estimate { "≈" } else { "" };
                let mut received_text =
                    format!("{marker}{}", oscilloscope_core::format::format_tokens(n));
                if let Some(rate) = live.tokens_per_second {
                    received_text.push_str(&format!(
                        " · {}/s",
                        oscilloscope_core::format::format_tokens(rate.round() as u64)
                    ));
                }
                fields.push(("Received", vec![Span::styled(received_text, default)]));
            }
            if let Some((n, is_estimate)) = live.tokens_sent_or_estimate() {
                let sent_text = if is_estimate {
                    format!("≈{}", oscilloscope_core::format::format_tokens(n))
                } else {
                    format!("↑{}", oscilloscope_core::format::format_tokens(n))
                };
                fields.push(("Sent", vec![Span::styled(sent_text, default)]));
            }
        }
        if live.attempt.is_some_and(|a| a > 0) {
            fields.push((
                "Attempt",
                vec![Span::styled(
                    format!("{}", live.attempt.unwrap() + 1),
                    default,
                )],
            ));
        }
    }

    if detail.tokens_sent.is_some() || detail.tokens_received.is_some() {
        // An agent session's own figures can be partial (Claude
        // Code never reports `tokens_received` live) -- the one that
        // is still unknown reads `—`, never a false `0`.
        let sent_text = detail
            .tokens_sent
            .map(oscilloscope_core::format::format_tokens_arrow)
            .unwrap_or_else(|| "—".to_string());
        let received_text = detail
            .tokens_received
            .map(oscilloscope_core::format::format_tokens_arrow)
            .unwrap_or_else(|| "—".to_string());
        let total = detail.tokens_sent.unwrap_or(0) + detail.tokens_received.unwrap_or(0);
        let total_text = oscilloscope_core::format::format_tokens(total);
        fields.push((
            "Tokens",
            tokens_line_spans(&sent_text, &received_text, &total_text, default, muted),
        ));
        // Issue #627/#780: a separate line right under Tokens,
        // rather than a parenthetical folded into it -- the Tape
        // detail pane and its own full-screen reuse share this.
        if let Some(cached_text) =
            oscilloscope_core::format::format_cached_value(detail.tokens_cached_in)
        {
            fields.push(("Cached", vec![Span::styled(cached_text, muted)]));
        }
    }

    let phase_usual = one_call_phase.and_then(|phase| phase.usual.as_ref());
    let mut usual_spans = phase_usual
        .map(|usual| phase_usual_spans(usual, ctx))
        .unwrap_or_default();
    if let Some((usual, count)) = screen.selected_usual {
        let dev = step
            .tokens
            .filter(|_| usual > 0)
            .map(|t| ((t as f64 - usual as f64) / usual as f64) * 100.0);
        if !usual_spans.is_empty() {
            usual_spans.push(Span::styled(" · ", muted));
        }
        usual_spans.push(Span::styled(
            format!("{} ", oscilloscope_core::format::format_tokens(usual)),
            default,
        ));
        if let Some(d) = dev {
            usual_spans.push(Span::styled(
                format!("{d:+.0}% "),
                tape_deviation_style(d, ctx.theme).add_modifier(Modifier::BOLD),
            ));
        }
        // The phase's part has said how many runs already.
        if phase_usual.is_none() {
            usual_spans.push(Span::styled(format!("· median of {count} runs"), muted));
        }
    }
    if !usual_spans.is_empty() {
        fields.push(("Usual", usual_spans));
    }

    if let Some(pct) = screen.selected_share_pct {
        fields.push((
            "Share",
            vec![Span::styled(format!("{pct}% of this run so far"), default)],
        ));
    }

    fields.extend(tool_detail_fields(step, ctx));

    // Issue #703's rule 3: an agent step's own detail pane adds the
    // one shared Agent block's own fields right after Status/Type/
    // Tokens/Usual/Share, in the very same right-aligned column
    // (issue #716) -- Live, Prompt Sent and Reply above and below
    // are already `None` for a non-prompt row, so they never draw
    // here.
    let mut context_bar = None;
    if matches!(
        step.detail,
        oscilloscope_core::screens::FocusDetail::Agent { .. }
    ) {
        let (mut agent_fields, bar) = agent_detail_fields(step, transcript_view, ctx);
        // Beside the list the calls below say what it is doing.
        agent_fields.retain(|(key, _)| *key != "Said" || view == DetailView::FullScreen);
        fields.extend(agent_fields);
        context_bar = bar;
    }
    if !fields.iter().any(|(key, _)| *key == "Cost") {
        let cost = one_call_phase.and_then(phase_cost_text);
        fields.extend(cost.map(|cost| ("Cost", vec![Span::styled(cost, default)])));
    }

    let key_width = detail_key_width_for_step(step);
    match (
        context_bar,
        fields.iter().position(|(k, _)| *k == "Context"),
    ) {
        (Some((tokens, window)), Some(idx)) => {
            lines.extend(detail_field_lines(&fields[..=idx], key_width, width, ctx));
            lines.push(tape_detail_line(
                vec![
                    Span::raw(" ".repeat(key_width + 2)),
                    Span::styled(bar(tokens, window, 20), dim),
                ],
                width,
            ));
            lines.extend(detail_field_lines(
                &fields[idx + 1..],
                key_width,
                width,
                ctx,
            ));
        }
        _ => lines.extend(detail_field_lines(&fields, key_width, width, ctx)),
    }

    if let oscilloscope_core::screens::FocusDetail::Agent {
        stopped,
        quiet_s,
        live,
        note,
        raw_tool_calls,
        ..
    } = &step.detail
    {
        if let Some(text) = agent_idle_text(*stopped, *quiet_s) {
            lines.push(tape_detail_line(vec![Span::styled(text, muted)], width));
        }
        let running = matches!(
            step.status.kind,
            oscilloscope_core::model::StatusKind::Running
                | oscilloscope_core::model::StatusKind::LikelyRunning
                | oscilloscope_core::model::StatusKind::RunningOrQueued
        );
        if live.is_none() && running {
            lines.push(tape_detail_line(vec![Span::styled(*note, muted)], width));
        }
        // The latest calls that fit under the fields; all of them once
        // the pane scrolls, or when hardly any would fit.
        let room = height.saturating_sub(lines.len() + 1);
        let budget = if scrolls || room < 4 {
            usize::MAX
        } else {
            room
        };
        let tail =
            agent_transcript_tail_lines(step, transcript_view, ctx, now, budget, Some(width));
        if !tail.is_empty() {
            lines.push(Line::from(""));
            lines.push(detail_section_rule(
                &transcript_section_title(transcript_view, live, *raw_tool_calls),
                width,
                title_bold,
            ));
            lines.extend(tail.into_iter().skip(1));
            follows = Some(lines.len());
        }
    }

    if let Some(prompt_sent) = &detail.prompt_sent {
        // A running prompt's own count is above, as Sent.
        let title = match detail.prompt_sent_tokens {
            Some(tokens) => format!(
                "Prompt Sent · {}",
                oscilloscope_core::format::format_tokens(tokens)
            ),
            None => "Prompt Sent".to_string(),
        };
        lines.push(Line::from(""));
        lines.push(detail_section_rule(&title, width, title_bold));
        lines.extend(detail_text_lines(prompt_sent, width, default));
        if let Some(closing) = &detail.prompt_sent_closing {
            lines.push(tape_detail_line(vec![Span::styled("⋯", muted)], width));
            lines.extend(detail_text_lines(closing, width, default));
        }
    }

    if let Some(live) = &detail.live {
        if let Some(tail) = live.text_tail.as_deref().filter(|t| !t.is_empty()) {
            lines.push(Line::from(""));
            let title = match live.tokens_received_or_estimate() {
                Some((n, is_estimate)) => format!(
                    "Reply So Far · {}{}",
                    if is_estimate { "≈" } else { "" },
                    oscilloscope_core::format::format_tokens(n)
                ),
                None => "Reply So Far".to_string(),
            };
            lines.push(detail_section_rule(&title, width, title_bold));
            lines.extend(detail_text_lines(tail, width, default));
            follows = Some(lines.len());
        }
    } else if let Some(reply) = &detail.reply {
        lines.push(Line::from(""));
        let title = format!(
            "Reply · {}",
            oscilloscope_core::format::format_tokens(detail.reply_tokens.unwrap_or(0))
        );
        lines.push(detail_section_rule(&title, width, title_bold));
        lines.extend(detail_text_lines(reply, width, default));
        // A kept row's own Reply, once its full
        // text was too long to keep whole, shows its opening (above)
        // and closing halves with a `⋯` line of its own between them
        // -- never word-wrapped into the surrounding text, since that
        // would collapse the line break the mark needs to read as a
        // gap rather than more reply.
        if let Some(closing) = &detail.reply_closing {
            lines.push(tape_detail_line(vec![Span::styled("⋯", muted)], width));
            lines.extend(detail_text_lines(closing, width, default));
        }
    }

    // A kept row's own pane says so, once, right
    // after the sections its full text would otherwise have filled.
    if detail.kept {
        lines.push(Line::from(""));
        lines.push(tape_detail_line(
            vec![Span::styled(
                "the full text left the state with its use child",
                muted,
            )],
            width,
        ));
    }

    // Issue #704 rule 4: the sections every screen's own selection
    // now shares, each only when the node has data for it.
    if let Some(value) = produced_value(step) {
        lines.push(Line::from(""));
        lines.push(detail_section_rule("Produced", width, title_bold));
        for line in tape_word_wrap(value, width.saturating_sub(1)) {
            lines.push(tape_detail_line(vec![Span::styled(line, default)], width));
        }
    }
    if let Some(error) = &step.error {
        lines.push(Line::from(""));
        lines.push(detail_section_rule("Error", width, title_bold));
        for line in tape_word_wrap(error, width.saturating_sub(1)) {
            lines.push(tape_detail_line(
                vec![Span::styled(line, Style::default().fg(ctx.theme.error))],
                width,
            ));
        }
    }
    lines.extend(focused_attempts_lines(step, width, ctx));
    lines.extend(tool_output_sections(
        step,
        width,
        ctx,
        view == DetailView::FullScreen,
        now,
    ));
    lines.extend(focused_decision_lines(step, width, ctx));
    lines.extend(focused_loop_lines(step, width, ctx));
    lines.extend(focused_meta_lines(step, width, ctx, meta_unfolded));

    (lines, follows)
}

/// The Starting state's own detail pane (§2.1): Engine, Plan, Shape,
/// Usual, ETA, and the first step.
fn tape_starting_detail_lines(
    detail: &oscilloscope_core::screens::TapeStartingDetail,
    width: usize,
    ctx: &DrawCtx,
) -> Vec<Line<'static>> {
    let muted = Style::default().fg(ctx.theme.fg_muted);
    let default = Style::default().fg(ctx.theme.text);
    let title_bold = Style::default()
        .fg(ctx.theme.text)
        .add_modifier(Modifier::BOLD);
    let mut fields: DetailFields = vec![
        (
            "Engine",
            vec![Span::styled(
                format!("{} · launching", detail.engine),
                default,
            )],
        ),
        (
            "Plan",
            vec![Span::styled(detail.plan_text.clone(), default)],
        ),
        (
            "Shape",
            vec![Span::styled(detail.shape_text.clone(), default)],
        ),
    ];
    let mut usual_spans = Vec::new();
    match (
        detail.usual_total_tokens,
        detail.usual_total_s,
        detail.usual_count,
    ) {
        (Some(tokens), Some(wall_s), Some(count)) => {
            usual_spans.push(Span::styled(
                format!("{} ", oscilloscope_core::format::format_tokens(tokens)),
                default.add_modifier(Modifier::BOLD),
            ));
            usual_spans.push(Span::styled(
                format!(
                    "· {} · median of {count} runs",
                    oscilloscope_core::format::format_duration(wall_s)
                ),
                muted,
            ));
        }
        _ => usual_spans.push(Span::styled("—", Style::default().fg(ctx.theme.dim))),
    }
    fields.push(("Usual", usual_spans));
    let mut eta_spans = Vec::new();
    match detail
        .eta_ts
        .as_deref()
        .and_then(|t| oscilloscope_core::format::format_clock_time(t, ctx.zone))
    {
        Some(eta) => {
            eta_spans.push(Span::styled(
                format!("{eta} "),
                default.add_modifier(Modifier::BOLD),
            ));
            eta_spans.push(Span::styled("if usual", muted));
        }
        None => eta_spans.push(Span::styled("—", Style::default().fg(ctx.theme.dim))),
    }
    fields.push(("ETA", eta_spans));
    let key_width = detail_field_key_width(&fields);
    let mut lines = detail_field_lines(&fields, key_width, width, ctx);
    lines.push(Line::from(""));
    lines.push(detail_section_rule("First Step", width, title_bold));
    let first_step_text = match detail.first_step_type.is_empty() {
        true => detail.first_step_label.clone(),
        false => format!("{} · {}", detail.first_step_label, detail.first_step_type),
    };
    lines.push(tape_detail_line(
        vec![Span::styled(first_step_text, default)],
        width,
    ));
    if let Some(usual) = detail.first_step_usual {
        lines.push(tape_detail_line(
            vec![Span::styled(
                format!(
                    "usually {}",
                    oscilloscope_core::format::format_tokens(usual)
                ),
                muted,
            )],
            width,
        ));
    }
    lines.push(Line::from(""));
    // §1.1's own principle, verbatim: the only content a Starting
    // detail pane has beyond the run's own shape, since nothing has
    // happened yet to show.
    for sentence in [
        "Finished steps stack up above Now.",
        "Nothing is shown that has not happened.",
    ] {
        lines.push(tape_detail_line(
            vec![Span::styled(
                truncate_text(sentence, width),
                Style::default().fg(ctx.theme.dim),
            )],
            width,
        ));
    }
    lines
}

/// The Ended state's own detail pane (§2.1): Outcome, Tokens, Usual,
/// Effects, Decision, Largest, the handled failure's error and the
/// run's summary value.
fn tape_ended_detail_lines(
    detail: &oscilloscope_core::screens::TapeEndedDetail,
    width: usize,
    ctx: &DrawCtx,
) -> Vec<Line<'static>> {
    let muted = Style::default().fg(ctx.theme.fg_muted);
    let default = Style::default().fg(ctx.theme.text);
    let title_bold = Style::default()
        .fg(ctx.theme.text)
        .add_modifier(Modifier::BOLD);
    let outcome_style = if detail.ok {
        Style::default()
            .fg(ctx.theme.status_done)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(ctx.theme.status_failed)
            .add_modifier(Modifier::BOLD)
    };
    let outcome_word = if detail.ok { "OK" } else { "Failed" };
    let outcome_glyph = if detail.ok { "✓" } else { "✗" };
    let start = detail
        .start_ts
        .as_deref()
        .and_then(|t| oscilloscope_core::format::format_clock_time(t, ctx.zone));
    let end = detail
        .end_ts
        .as_deref()
        .and_then(|t| oscilloscope_core::format::format_clock_time(t, ctx.zone));
    let range = match (start, end) {
        (Some(s), Some(e)) => format!("{s} → {e}"),
        _ => String::new(),
    };
    let mut fields: DetailFields = vec![
        (
            "Outcome",
            vec![
                Span::styled(format!("{outcome_glyph} {outcome_word}  "), outcome_style),
                Span::styled(
                    format!(
                        "{} · {range}",
                        oscilloscope_core::format::format_duration(detail.duration_s)
                    ),
                    default,
                ),
            ],
        ),
        (
            "Tokens",
            vec![
                Span::styled(
                    format!(
                        "↑{} ↓{} · ",
                        oscilloscope_core::format::format_tokens_arrow(detail.tokens_sent),
                        oscilloscope_core::format::format_tokens_arrow(detail.tokens_received)
                    ),
                    default,
                ),
                Span::styled(
                    oscilloscope_core::format::format_tokens(
                        detail.tokens_sent + detail.tokens_received,
                    ),
                    default.add_modifier(Modifier::BOLD),
                ),
            ],
        ),
    ];
    let mut usual_spans = Vec::new();
    match (detail.usual_total_tokens, detail.usual_dev_pct) {
        (Some(tokens), Some(dev)) => {
            usual_spans.push(Span::styled(
                format!("{} ", oscilloscope_core::format::format_tokens(tokens)),
                default,
            ));
            usual_spans.push(Span::styled(
                format!(
                    "{} ",
                    oscilloscope_core::format::format_usual_deviation(dev)
                ),
                tape_deviation_style(dev, ctx.theme).add_modifier(Modifier::BOLD),
            ));
            let wall = detail
                .usual_total_s
                .map(|s| format!("· {} usual", oscilloscope_core::format::format_duration(s)))
                .unwrap_or_default();
            usual_spans.push(Span::styled(wall, muted));
        }
        _ => usual_spans.push(Span::styled("—", Style::default().fg(ctx.theme.dim))),
    }
    fields.push(("Usual", usual_spans));
    let planned_text = detail
        .effects_planned
        .map(|p| format!("{} of {p}", detail.effects_done))
        .unwrap_or_else(|| detail.effects_done.to_string());
    let handled_count = detail.handled_failures.len();
    let handled_text = if handled_count > 0 {
        format!(
            " · {} handled failure{}",
            handled_count,
            if handled_count == 1 { "" } else { "s" }
        )
    } else {
        String::new()
    };
    fields.push((
        "Effects",
        vec![Span::styled(
            format!("{planned_text}{handled_text}"),
            default,
        )],
    ));
    if let Some(decision) = &detail.decision_text {
        fields.push(("Decision", vec![Span::styled(decision.clone(), default)]));
    }
    if let (Some(label), Some(tokens)) = (&detail.largest_label, detail.largest_tokens) {
        fields.push((
            "Largest",
            vec![
                Span::styled(format!("{label} "), default),
                Span::styled(
                    oscilloscope_core::format::format_tokens(tokens),
                    default.add_modifier(Modifier::BOLD),
                ),
            ],
        ));
    }
    let key_width = detail_field_key_width(&fields);
    let mut lines = detail_field_lines(&fields, key_width, width, ctx);
    for handled in &detail.handled_failures {
        lines.push(Line::from(""));
        lines.push(detail_section_rule(
            &format!("Handled Failure · {}", handled.label),
            width,
            title_bold,
        ));
        lines.extend(detail_text_lines(&handled.what, width, default));
        lines.push(tape_detail_line(
            vec![Span::styled(
                truncate_text(&handled.exit_on_error, width),
                muted,
            )],
            width,
        ));
        for line in tape_word_wrap(&handled.error, width.saturating_sub(1)) {
            lines.push(tape_detail_line(vec![Span::styled(line, muted)], width));
        }
    }
    if let Some(summary) = &detail.summary {
        lines.push(Line::from(""));
        lines.push(detail_section_rule("Summary", width, title_bold));
        for line in tape_word_wrap(summary, width.saturating_sub(1)) {
            lines.push(tape_detail_line(vec![Span::styled(line, default)], width));
        }
    }
    lines
}

/// The Failed state's own detail pane (§2.1): the error in full and
/// the list of what was not reached.
fn tape_failed_detail_lines(
    detail: &oscilloscope_core::screens::TapeFailedDetail,
    width: usize,
    ctx: &DrawCtx,
) -> Vec<Line<'static>> {
    let default = Style::default().fg(ctx.theme.text);
    let title_bold = Style::default()
        .fg(ctx.theme.text)
        .add_modifier(Modifier::BOLD);
    let start = detail
        .start_ts
        .as_deref()
        .and_then(|t| oscilloscope_core::format::format_clock_time(t, ctx.zone));
    let mut fields: DetailFields = vec![
        (
            "Outcome",
            vec![
                Span::styled(
                    "✗ Failed  ",
                    Style::default()
                        .fg(ctx.theme.status_failed)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(
                        "{} · {}",
                        oscilloscope_core::format::format_duration(detail.duration_s),
                        start.unwrap_or_default()
                    ),
                    default,
                ),
            ],
        ),
        (
            "Step",
            vec![Span::styled(
                format!("{} · {}", detail.failing_label, detail.failing_type),
                default,
            )],
        ),
        (
            "Tokens",
            vec![
                Span::styled(
                    format!(
                        "↑{} ↓{} · ",
                        oscilloscope_core::format::format_tokens_arrow(detail.tokens_sent),
                        oscilloscope_core::format::format_tokens_arrow(detail.tokens_received)
                    ),
                    default,
                ),
                Span::styled(
                    oscilloscope_core::format::format_tokens(
                        detail.tokens_sent + detail.tokens_received,
                    ),
                    default.add_modifier(Modifier::BOLD),
                ),
            ],
        ),
    ];
    let mut usual_spans = Vec::new();
    match (detail.usual_tokens, detail.usual_dev_pct) {
        (Some(tokens), Some(dev)) => {
            usual_spans.push(Span::styled(
                format!("{} ", oscilloscope_core::format::format_tokens(tokens)),
                default,
            ));
            usual_spans.push(Span::styled(
                format!("{dev:+.0}%"),
                tape_deviation_style(dev, ctx.theme).add_modifier(Modifier::BOLD),
            ));
        }
        _ => usual_spans.push(Span::styled("—", Style::default().fg(ctx.theme.dim))),
    }
    fields.push(("Usual", usual_spans));
    let key_width = detail_field_key_width(&fields);
    let mut lines = detail_field_lines(&fields, key_width, width, ctx);
    lines.push(Line::from(""));
    lines.push(detail_section_rule("Error", width, title_bold));
    for line in tape_word_wrap(&detail.error, width.saturating_sub(1)) {
        lines.push(tape_detail_line(vec![Span::styled(line, default)], width));
    }
    lines.push(Line::from(""));
    lines.push(detail_section_rule("Not Reached", width, title_bold));
    for item in &detail.not_reached {
        lines.push(tape_detail_line(
            vec![Span::styled(
                format!("· {item}"),
                Style::default().fg(ctx.theme.dim),
            )],
            width,
        ));
    }
    lines
}

/// The run's own pane (issue #908): the Tape's `Run Started · Selected`
/// and the Flow's `Start · Selected` -- the run's name (when it has
/// one), its file, its description (when it has one, wrapped), and
/// the start clock and engine (`ts`/`engine`: the Tape has the engine's
/// version, the Flow the bare engine name).
fn run_started_pane_lines(
    header: &oscilloscope_core::render::Header,
    ts: Option<&str>,
    engine: &str,
    width: usize,
    ctx: &DrawCtx,
) -> Vec<Line<'static>> {
    let default = Style::default().fg(ctx.theme.text);
    let mut fields: DetailFields = Vec::new();
    if let Some(name) = &header.label {
        fields.push(("Name", vec![Span::styled(name.clone(), default)]));
    }
    fields.push(("File", vec![Span::styled(header.document.clone(), default)]));
    if let Some(description) = &header.description {
        fields.push((
            "Description",
            vec![Span::styled(description.clone(), default)],
        ));
    }
    let started = ts
        .and_then(|t| oscilloscope_core::format::format_clock_time(t, ctx.zone))
        .map(|t| Span::styled(t, default))
        .unwrap_or_else(|| Span::styled("—", Style::default().fg(ctx.theme.dim)));
    fields.push(("Started", vec![started]));
    fields.push(("Engine", vec![Span::styled(engine.to_string(), default)]));
    let key_width = detail_field_key_width(&fields);
    detail_field_lines(&fields, key_width, width, ctx)
}

#[allow(clippy::too_many_arguments)]
fn draw_tape_detail(
    frame: &mut Frame,
    area: Rect,
    screen: &oscilloscope_core::screens::TapeScreen,
    header: &oscilloscope_core::render::Header,
    app: &mut App,
    transcript_view: Option<&oscilloscope_core::transcript::TranscriptView>,
    now: &str,
    ctx: &DrawCtx,
) {
    use oscilloscope_core::screens::TapeHead;
    // Issue #704 rule 1: once the run has ended (or failed), the
    // detail pane shows the run summary for as long as `selected_
    // path` is still `tape_run_end_target` (the row `tape_select_
    // run_end_once` moved the selection to the instant the run
    // ended) -- a comparison made fresh on every draw, not a sticky
    // flag, so moving the selection away through *any* screen or key
    // (the Signal, the Flow, `[`/`]` in the full-screen step, not
    // only the Tape's own ↑↓) ends summary mode, and moving back onto
    // that exact row re-enters it, the same as any other row's own
    // details always have.
    let ended_row_selected = app.selected_path.is_none()
        || app.tape_run_end_target.as_deref() == app.selected_path.as_deref();
    // The run itself, selected under the root's own path (issue
    // #908): its start clock and engine.
    let run_started = screen
        .items
        .iter()
        .find_map(|item| match item {
            oscilloscope_core::screens::TapeItem::RunStarted { ts, engine, .. } => {
                Some((ts.as_deref(), engine.as_str()))
            }
            _ => None,
        })
        .filter(|_| app.selected_path.as_deref() == Some("prime"));
    let title = match &screen.head {
        _ if run_started.is_some() => "Run Started · Selected".to_string(),
        TapeHead::Starting => "Run · Starting".to_string(),
        TapeHead::Ended { .. } if ended_row_selected => "Run · Ended".to_string(),
        TapeHead::Failed { .. } if ended_row_selected => "Run · Failed".to_string(),
        TapeHead::Ended { .. } | TapeHead::Failed { .. } | TapeHead::Normal => {
            match &screen.selected_breadcrumb {
                Some(breadcrumb) => tape_detail_title_cut(
                    breadcrumb,
                    " · Selected",
                    (area.width as usize).saturating_sub(2),
                ),
                None => "Tape".to_string(),
            }
        }
    };
    let border_color = if app.pane == Pane::Details {
        ctx.theme.border_focused
    } else {
        ctx.theme.border
    };
    let inner = Block::default().borders(Borders::ALL).inner(area);
    if inner.width == 0 || inner.height == 0 {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_set(ratatui::symbols::border::ROUNDED)
            .title(tape_block_title(&title, border_color, ctx))
            .border_style(Style::default().fg(border_color));
        frame.render_widget(block, area);
        return;
    }
    let content_area = Rect {
        x: inner.x + 1,
        y: inner.y,
        width: inner.width.saturating_sub(1),
        height: inner.height,
    };
    let width = content_area.width as usize;
    let view = match app.pane {
        _ if app.tape_fullscreen_step => DetailView::FullScreen,
        Pane::Details => DetailView::Focused,
        _ => DetailView::Beside,
    };
    let selected = app.selected_path.as_deref();
    let selected_phase = (screen.record.phases.iter())
        .find(|p| p.own_call.is_none() && Some(p.path.as_str()) == selected)
        .filter(|_| view != DetailView::FullScreen);
    let key = TapeDetailKey {
        build: app.tape_build,
        path: app.selected_path.clone(),
        size: (width, content_area.height as usize),
        view,
        meta_unfolded: app.step_meta_unfolded,
        now: now.to_string(),
        theme: ctx.theme.name,
    };
    let kept = (app.tape_detail_lines.take()).filter(|kept| key.build != 0 && kept.key == key);
    let is_kept = kept.is_some();
    let build_pane = || {
        let mut follows = None;
        let lines = match &screen.head {
            _ if run_started.is_some() => {
                let (ts, engine) = run_started.unwrap_or_default();
                run_started_pane_lines(header, ts, engine, width, ctx)
            }
            TapeHead::Starting => screen
                .starting_detail
                .as_ref()
                .map(|d| tape_starting_detail_lines(d, width, ctx))
                .unwrap_or_default(),
            TapeHead::Ended { .. } if ended_row_selected => screen
                .ended_detail
                .as_ref()
                .map(|d| tape_ended_detail_lines(d, width, ctx))
                .unwrap_or_default(),
            TapeHead::Failed { .. } if ended_row_selected => screen
                .failed_detail
                .as_ref()
                .map(|d| tape_failed_detail_lines(d, width, ctx))
                .unwrap_or_default(),
            _ if selected_phase.is_some() => selected_phase
                .map(|phase| tape_phase_detail_lines(phase, width, ctx))
                .unwrap_or_default(),
            TapeHead::Ended { .. } | TapeHead::Failed { .. } | TapeHead::Normal => {
                let (lines, end) = tape_normal_detail_lines_and_end(
                    screen,
                    width,
                    content_area.height as usize,
                    transcript_view,
                    now,
                    app.step_meta_unfolded,
                    view,
                    ctx,
                );
                follows = end;
                lines
            }
        };
        TapeDetailLines {
            key,
            lines,
            follows,
        }
    };
    let pane = kept.unwrap_or_else(build_pane);
    let (lines, follows) = (&pane.lines, pane.follows);
    if let Some(step) = screen.selected.as_ref().filter(|_| !is_kept) {
        app.loop_pass_line_paths = loop_pass_line_paths(lines, step);
    }
    // Issue #704 rule 4: the full-screen step scrolls with ↑↓/PgUp/
    // PgDn/Home/End (`App::scroll_details`, the same shared scroll
    // position the Flow's own Selected pane already uses), and so does
    // the pane beside the list while it has the focus.
    let viewport = content_area.height as usize;
    app.details_viewport = viewport;
    let total = lines.len();
    // Issue #704 rule 4: `End` lands on the last full page, not the
    // last single line with the rest of the viewport left blank --
    // the clamp is against a whole page's worth, never `total - 1`.
    // What the pane follows is at its bottom until its keys scroll it.
    let drawn = (app.selected_path.clone(), view != DetailView::Beside);
    let is_afresh = app.tape_detail_drawn.as_ref() != Some(&drawn);
    let is_another = (app.tape_detail_drawn.as_ref()).is_some_and(|(path, _)| *path != drawn.0);
    let scroll_in = match follows {
        Some(end) if is_afresh || !drawn.1 => end.saturating_sub(viewport),
        _ if is_another => 0,
        _ => app.details_scroll,
    };
    app.tape_detail_drawn = Some(drawn);
    let (scroll, bottom) =
        tape_detail_scroll_follow(scroll_in, app.tape_detail_bottom, total, viewport);
    app.details_scroll = scroll;
    app.tape_detail_bottom = bottom;
    let start = app.details_scroll.min(total);
    let above = start;
    let more_below = total.saturating_sub(start + viewport);

    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_set(ratatui::symbols::border::ROUNDED)
        .title(tape_block_title(&title, border_color, ctx))
        .border_style(Style::default().fg(border_color));
    // Issue #716: the overflow borders -- shown whenever
    // the pane's own content is taller than it, regardless of focus.
    if above > 0 {
        block = block.title_top(
            tape_block_corner_label_right(&format!("↑ {above} above"), border_color, ctx)
                .right_aligned(),
        );
    }
    if more_below > 0 {
        block = block.title_bottom(
            tape_block_corner_label_left(&format!("↓ {more_below} more"), border_color, ctx)
                .left_aligned(),
        );
    }
    frame.render_widget(block, area);
    fill_border_rows(frame, inner, border_color);
    // A modal dialog open (issue #678's own Help) leaves the detail
    // pane's own border and title, never its content -- the modal
    // itself is the only thing actually readable right now.
    if app.dialog != Dialog::None {
        app.tape_detail_lines = Some(pane);
        return;
    }
    let visible: Vec<Line> = (lines.iter().skip(start).take(viewport)).cloned().collect();
    app.tape_detail_lines = Some(pane);
    frame.render_widget(Paragraph::new(visible), content_area);
}

/// The too-small screen (§5): below 60×24, the minimum and
/// `osi --log` -- every screen's own floor, not only the Tape's,
/// since nothing below it has room for the shared chrome at all.
pub(crate) const MIN_WIDTH: u16 = 60;
pub(crate) const MIN_HEIGHT: u16 = 24;

/// §5's own too-small screen (the design's `tape--toosmall` frame):
/// the `osi` word, the minimum each dimension needs and whether it's
/// met, the plain-language line naming both and `osi --log`, and a
/// bare `q Quit` key bar -- the only state that ever draws below the
/// shared 60×24 floor, on every screen.
pub(crate) fn draw_too_small(frame: &mut Frame, area: Rect, ctx: &DrawCtx) {
    draw_too_small_with_min_width(frame, area, ctx, MIN_WIDTH);
}

/// [`draw_too_small`], with its own width floor rather than the
/// shared [`MIN_WIDTH`] -- the Combined Signal needs
/// [`COMBINED_MIN_WIDTH`], wider than every other screen's shared 60
/// (§5), so it alone draws this notice that much sooner.
fn draw_too_small_with_min_width(frame: &mut Frame, area: Rect, ctx: &DrawCtx, min_width: u16) {
    let ok_style = Style::default().fg(ctx.theme.status_done);
    let err_style = Style::default().fg(ctx.theme.status_failed);
    let err_bold_style = err_style.add_modifier(Modifier::BOLD);
    let width_ok = area.width >= min_width;
    let height_ok = area.height >= MIN_HEIGHT;
    let dim_line = |label: &str, have: u16, need: u16, ok: bool| {
        Line::from(vec![
            Span::styled(
                format!("                 {label:<9}"),
                Style::default().fg(ctx.theme.fg_muted),
            ),
            Span::styled(
                format!("{have:<5}"),
                if ok { ok_style } else { err_bold_style },
            ),
            Span::styled("needs ", Style::default().fg(ctx.theme.fg_muted)),
            Span::styled(format!("{need:<4}"), Style::default().fg(ctx.theme.text)),
            Span::styled(
                if ok { "✓" } else { "✗" },
                if ok { ok_style } else { err_style },
            ),
        ])
    };
    let lines = vec![
        Line::from(""),
        Line::from(""),
        Line::from(""),
        Line::styled(
            "                            osi",
            Style::default()
                .fg(ctx.theme.accent_primary)
                .add_modifier(Modifier::BOLD),
        ),
        Line::from(""),
        Line::styled(
            "                     Terminal too small",
            Style::default()
                .fg(ctx.theme.text)
                .add_modifier(Modifier::BOLD),
        ),
        Line::from(""),
        dim_line("Width", area.width, min_width, width_ok),
        dim_line("Height", area.height, MIN_HEIGHT, height_ok),
        Line::from(""),
        Line::styled(
            format!("      osi needs {min_width} columns and {MIN_HEIGHT} rows · try osi --log"),
            Style::default().fg(ctx.theme.fg_muted),
        ),
    ];
    frame.render_widget(Paragraph::new(lines), area);
    if area.height > 0 {
        let bg = ctx.theme.statusbar_bg;
        let key_bar_area = Rect {
            x: area.x,
            y: area.y + area.height - 1,
            width: area.width,
            height: 1,
        };
        let pad = (area.width as usize).saturating_sub(2 + 5);
        let spans = vec![
            Span::styled(
                format!("{}q ", " ".repeat(pad)),
                Style::default()
                    .fg(ctx.theme.keyhint_key)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("Quit ", Style::default().fg(ctx.theme.keyhint_desc).bg(bg)),
        ];
        frame.render_widget(
            Paragraph::new(Line::from(spans)).style(Style::default().bg(bg)),
            key_bar_area,
        );
    }
}

/// The three chrome rows every leg of this screen carries
/// outside the body (the header band, the status line and the key
/// bar) -- the Combined Signal's own floor is this plus however
/// many body rows `oscilloscope_core::combined::combined_body_
/// rows_min` needs for `run_count` runs.
const COMBINED_CHROME_ROWS: u16 = 3;
/// The Combined Signal's own floor at `run_count` runs
/// (`design/tui-design.md` §5 names no narrower rule of its own
/// for this screen): grows with every run past what the chart's
/// own legend can fit without growing (issue #713) since each one
/// always keeps its own legend row. The caller checks this before
/// ever entering the screen (`u` bounces straight back to Runs,
/// with a status note); [`draw_combined_signal`]
/// itself only ever falls back as far as the shared [`MIN_WIDTH`]/
/// [`MIN_HEIGHT`] floor every screen has.
pub(crate) const COMBINED_MIN_WIDTH: u16 = 120;
pub(crate) fn combined_min_height(run_count: usize) -> u16 {
    oscilloscope_core::combined::combined_body_rows_min(run_count) as u16 + COMBINED_CHROME_ROWS
}

fn combined_key_bar_items() -> Vec<(&'static str, &'static str)> {
    vec![
        ("←→", "Scrub"),
        ("n", "Now"),
        ("↑↓", "Select"),
        ("enter", "Open"),
        ("esc", "Runs"),
        ("?", "Help"),
        ("q", "Quit"),
    ]
}

/// The Combined Signal's own header band (issue #698, `u`): `osi
/// All · ● 6 Running · 2.8s`, the `ALL · COMBINED SIGNAL` chip --
/// `running_count` is the number of runs shown (every one is, by
/// definition, still running).
fn draw_combined_header_band(
    frame: &mut Frame,
    area: Rect,
    screen: &oscilloscope_core::combined::CombinedSignalScreen,
    now: &str,
    ctx: &DrawCtx,
) {
    let bg = ctx.theme.statusbar_bg;
    let base = Style::default().bg(bg).fg(ctx.theme.statusbar_fg);
    let mut left = vec![
        Span::styled(
            " osi  ",
            Style::default()
                .fg(ctx.theme.accent_primary)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("All ", Style::default().fg(ctx.theme.text).bg(bg)),
        Span::styled("· ", Style::default().fg(ctx.theme.dim).bg(bg)),
        Span::styled(
            "● ",
            Style::default()
                .fg(ctx.theme.accent_primary)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("{} Running ", screen.totals.run_count),
            Style::default().fg(ctx.theme.text).bg(bg),
        ),
        Span::styled("· ", Style::default().fg(ctx.theme.dim).bg(bg)),
        Span::styled(
            oscilloscope_core::format::format_duration(screen.now_elapsed_s),
            Style::default().fg(ctx.theme.text).bg(bg),
        ),
    ];
    let banner_text = ctx
        .theme_banner
        .map(|name| format!("theme: {name}  "))
        .unwrap_or_default();
    let left_width: usize = left.iter().map(|s| s.content.chars().count()).sum();
    let clock_text =
        oscilloscope_core::format::format_clock_time(now, ctx.zone).unwrap_or_default();
    let chip_text = "  ALL · COMBINED SIGNAL  ".to_string();
    let right_width = banner_text.chars().count()
        + chip_text.chars().count()
        + 2
        + clock_text.chars().count()
        + 1;
    let pad = (area.width as usize).saturating_sub(left_width + right_width);
    left.push(Span::styled(
        " ".repeat(pad),
        Style::default().fg(ctx.theme.text).bg(bg),
    ));
    if !banner_text.is_empty() {
        left.push(Span::styled(
            banner_text,
            Style::default().fg(ctx.theme.dim).bg(bg),
        ));
    }
    left.push(Span::styled(
        chip_text,
        Style::default()
            .fg(ctx.theme.on_accent)
            .bg(ctx.theme.accent_secondary),
    ));
    left.push(Span::styled(format!("  {clock_text} "), base));
    frame.render_widget(Paragraph::new(Line::from(left)).style(base), area);
}

/// The status line (§3.2): the newest finished step across every
/// run, as on Runs.
fn draw_combined_status_line(
    frame: &mut Frame,
    area: Rect,
    screen: &oscilloscope_core::combined::CombinedSignalScreen,
    now: &str,
    ctx: &DrawCtx,
) {
    let entries: Vec<(
        String,
        Option<oscilloscope_core::screens::SignalLastFinished>,
    )> = screen
        .runs
        .iter()
        .map(|r| (r.document_label.clone(), r.last_finished.clone()))
        .collect();
    let newest = oscilloscope_core::multi::newest_finished_across_runs(&entries);
    let line = FinishedStepLine {
        last: newest.as_ref().map(|(_, last)| last),
        run: newest.as_ref().map(|(document, _)| document.as_str()),
        tokens: false,
        dialog_open: false,
    };
    draw_finished_step_line(frame, area, &line, now, ctx);
}

/// The Combined Signal (issue #698, `u` on All): the stacked trace
/// with its own legend and Totals row in one panel, the Per Run
/// table and Readings below it.
#[allow(clippy::too_many_arguments)]
pub fn draw_combined_signal(
    frame: &mut Frame,
    full_area: Rect,
    screen: &oscilloscope_core::combined::CombinedSignalScreen,
    cursor_run: usize,
    scrub_col: Option<usize>,
    now: &str,
    ctx: &DrawCtx,
) {
    if let Some(bg) = ctx.theme.background {
        frame.render_widget(
            Block::default().style(Style::default().bg(bg).fg(ctx.theme.text)),
            full_area,
        );
    }
    // Below the shared floor every screen needs at all, the
    // generic too-small notice shows. Below the Combined Signal's
    // own, taller floor (`COMBINED_MIN_WIDTH`/`COMBINED_MIN_HEIGHT`)
    // but at or above this one, the caller never reaches here at
    // all: it bounces back to Runs with its own status note
    // first, rather than this screen drawing its own too-small
    // notice.
    if full_area.width < MIN_WIDTH || full_area.height < MIN_HEIGHT {
        draw_too_small_with_min_width(frame, full_area, ctx, COMBINED_MIN_WIDTH);
        return;
    }
    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(5),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(full_area);
    draw_combined_header_band(frame, sections[0], screen, now, ctx);
    draw_combined_status_line(frame, sections[2], screen, now, ctx);
    draw_key_bar(frame, sections[3], &combined_key_bar_items(), ctx);

    let body = sections[1];
    // The chart (with its own legend and Totals) and the bottom
    // block (Per Run and Readings) split the body between them by
    // `oscilloscope_core::combined::combined_vertical_split`
    // (issue #713): the chart only ever gives up rows to the
    // table, never the other way around, down to the chart's own
    // floor (every run's own legend row, the trace at its own
    // floor). Below that floor the caller already bounced back to
    // Runs before ever drawing this screen; reaching `None`
    // here falls back the same way the shared floor does.
    let Some(split) = oscilloscope_core::combined::combined_vertical_split(
        body.height as usize,
        screen.runs.len(),
    ) else {
        draw_too_small_with_min_width(frame, full_area, ctx, COMBINED_MIN_WIDTH);
        return;
    };
    let chart_height = split.chart_rows() as u16;
    let lower_height = split.lower_rows as u16;
    let chart_area = Rect {
        x: body.x,
        y: body.y,
        width: body.width,
        height: chart_height,
    };
    let lower_area = Rect {
        x: body.x,
        y: body.y + chart_height,
        width: body.width,
        height: lower_height,
    };
    draw_combined_chart(frame, chart_area, screen, scrub_col, now, ctx, &split);
    // The frame's own 180-wide split is 136/44, not a round
    // percentage -- kept as that exact ratio rather than one that
    // only coincidentally rounds the same way at this one width.
    let table_width = (lower_area.width as u32 * 136 / 180) as u16;
    let lower = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(table_width), Constraint::Min(0)])
        .split(lower_area);
    draw_combined_per_run_table(frame, lower[0], screen, cursor_run, ctx);
    draw_combined_readings(frame, lower[1], screen, ctx);
}

fn combined_chart_title() -> String {
    [
        "Combined Signal",
        "Every Running Orchestration",
        "Sent Above",
        "Received Below",
        "100 ms per Column",
        "Stacked by Run",
    ]
    .join(" \u{b7} ")
}

/// The chart: stacked sent/received columns, the Now sweep,
/// the dashed axis ahead, the seconds row and, inside the same
/// panel, the legend rows and the Totals row.
fn draw_combined_chart(
    frame: &mut Frame,
    area: Rect,
    screen: &oscilloscope_core::combined::CombinedSignalScreen,
    scrub_col: Option<usize>,
    now: &str,
    ctx: &DrawCtx,
    split: &oscilloscope_core::combined::CombinedVerticalSplit,
) {
    let title = combined_chart_title();
    let border_color = ctx.theme.border_focused;
    let block = Block::default()
        .borders(Borders::ALL)
        .border_set(ratatui::symbols::border::ROUNDED)
        .title(tape_block_title(&title, border_color, ctx))
        .border_style(Style::default().fg(border_color));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    fill_border_rows(frame, inner, border_color);

    let sent_rows = split.sent_rows;
    let received_rows = split.received_rows;
    let chart_rows = split.trace_rows();
    if inner.height < chart_rows as u16 {
        return;
    }

    let max_doc_len = screen
        .runs
        .iter()
        .map(|r| combined_legend_label(r).chars().count())
        .max()
        .unwrap_or(0);
    let label_field_width = (max_doc_len + 1).max(5) as u16;
    let gutter: u16 = 2;
    let data_x = inner.x + label_field_width + gutter;
    // One trailing blank column past the trace's own last drawn one
    // (from the frame: the dashed axis stops one column short of
    // the panel's own right border).
    let data_width =
        (inner.width as usize).saturating_sub((label_field_width + gutter) as usize + 1);
    if data_width == 0 {
        return;
    }

    let dim = Style::default().fg(ctx.theme.dim);
    let border_style = Style::default().fg(border_color);
    let axis_row_y = inner.y + sent_rows as u16;
    {
        let buf = frame.buffer_mut();
        let axis_label = |buf: &mut ratatui::buffer::Buffer, y: u16, text: &str| {
            let pad = (label_field_width as usize).saturating_sub(text.chars().count());
            buf.set_string(inner.x, y, " ".repeat(pad), border_style);
            buf.set_string(inner.x + pad as u16, y, text, dim);
        };
        let sent_top_label =
            oscilloscope_core::multi::format_shared_axis_label(screen.sent_axis_top);
        let sent_half_label =
            oscilloscope_core::multi::format_shared_axis_label(screen.sent_axis_top / 2);
        let received_top_label =
            oscilloscope_core::multi::format_shared_axis_label(screen.received_axis_top);
        axis_label(buf, inner.y, &sent_top_label);
        axis_label(buf, inner.y + sent_rows as u16 / 2, &sent_half_label);
        axis_label(buf, axis_row_y, "0");
        buf.set_string(data_x - 1, axis_row_y, " ", dim);
        axis_label(buf, inner.y + chart_rows as u16 - 1, &received_top_label);
    }

    let now_col_abs = screen.now_col;
    let focus_col = scrub_col.unwrap_or(now_col_abs);
    // The window doesn't scroll until the focus column would sit
    // past three quarters of the way across it; once it would, the
    // window scrolls to keep the focus column pinned there instead
    // (so a run past a few seconds in keeps Now, or the scrub
    // cursor, in view rather than running off the right edge)
    // ([`trace_window_start`]).
    let start_col = trace_window_start(focus_col, data_width);
    let sweep_col = now_col_abs
        .checked_sub(start_col)
        .filter(|&c| c < data_width);
    let cursor_col = scrub_col
        .and_then(|c| c.checked_sub(start_col))
        .filter(|&c| c < data_width);

    let run_colors = ctx.theme.run_colors();
    let now_sweep_style = Style::default()
        .fg(ctx.theme.accent_primary)
        .add_modifier(Modifier::BOLD);

    for col in 0..data_width {
        let abs_col = start_col + col;
        let x = data_x + col as u16;
        let sent_values: Vec<u64> = screen
            .runs
            .iter()
            .map(|r| r.buckets.sent.get(&abs_col).copied().unwrap_or(0))
            .collect();
        let sent_cells = oscilloscope_core::combined::stack_column(
            &sent_values,
            screen.sent_axis_top,
            sent_rows,
            oscilloscope_core::combined::sent_partial_glyph,
        );
        for (row_idx, cell) in sent_cells.iter().enumerate() {
            let y = inner.y + row_idx as u16;
            draw_combined_chart_cell(
                frame,
                x,
                y,
                *cell,
                Some(col) == sweep_col,
                run_colors,
                now_sweep_style,
                border_color,
            );
        }
        let received_values: Vec<u64> = screen
            .runs
            .iter()
            .map(|r| r.buckets.received.get(&abs_col).copied().unwrap_or(0))
            .collect();
        let mut received_cells = oscilloscope_core::combined::stack_column(
            &received_values,
            screen.received_axis_top,
            received_rows,
            oscilloscope_core::combined::received_partial_glyph,
        );
        received_cells.reverse();
        for (row_idx, cell) in received_cells.iter().enumerate() {
            let y = axis_row_y + 1 + row_idx as u16;
            draw_combined_chart_cell(
                frame,
                x,
                y,
                *cell,
                Some(col) == sweep_col,
                run_colors,
                now_sweep_style,
                border_color,
            );
        }
        let ahead = sweep_col.is_some_and(|s| col > s);
        let (ch, style) = if Some(col) == sweep_col {
            ('\u{2503}', now_sweep_style)
        } else if ahead {
            ('\u{254c}', dim)
        } else {
            ('\u{2500}', Style::default().fg(ctx.theme.border))
        };
        frame
            .buffer_mut()
            .set_string(x, axis_row_y, ch.to_string(), style);
    }

    if let Some(c) = cursor_col {
        if Some(c) != sweep_col {
            let cursor_rect = Rect {
                x: data_x + c as u16,
                y: inner.y,
                width: 1,
                height: chart_rows as u16,
            };
            frame
                .buffer_mut()
                .set_style(cursor_rect, Style::default().bg(ctx.theme.selection_bg));
        }
    }

    let seconds_row_y = axis_row_y + 1 + received_rows as u16;
    draw_combined_seconds_row(
        frame,
        inner,
        seconds_row_y,
        data_x,
        data_width,
        start_col,
        screen,
        now,
        ctx,
    );

    let legend_y = seconds_row_y + 1;
    draw_combined_legend(
        frame,
        Rect {
            x: inner.x,
            y: legend_y,
            width: inner.width,
            height: split.legend_rows as u16,
        },
        screen,
        data_x,
        start_col,
        sweep_col,
        ctx,
    );

    let totals_y = inner.y + inner.height - 1;
    if split.separator_rows > 0 {
        let sep_y = totals_y - 1;
        frame.buffer_mut().set_string(
            inner.x,
            sep_y,
            "\u{2500}".repeat(inner.width as usize),
            Style::default().fg(ctx.theme.border),
        );
    }
    draw_combined_totals_row(
        frame,
        Rect {
            x: inner.x,
            y: totals_y,
            width: inner.width,
            height: 1,
        },
        screen,
        ctx,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_combined_chart_cell(
    frame: &mut Frame,
    x: u16,
    y: u16,
    cell: Option<oscilloscope_core::combined::StackedCell>,
    at_sweep: bool,
    run_colors: [Color; 6],
    now_sweep_style: Style,
    border_color: Color,
) {
    if let Some(c) = cell {
        let color = run_colors[oscilloscope_core::multi::run_role_index(c.run_index)];
        frame
            .buffer_mut()
            .set_string(x, y, c.glyph.to_string(), Style::default().fg(color));
    } else if at_sweep {
        frame
            .buffer_mut()
            .set_string(x, y, "\u{2503}", now_sweep_style);
    } else {
        frame
            .buffer_mut()
            .set_string(x, y, " ", Style::default().fg(border_color));
    }
}

/// Whether a tick's own text, `tick_len` columns starting at
/// `tick_start`, keeps at least one blank column clear of a label
/// at `[label_start, label_end)`, on either side (#734).
fn mark_clears_label(
    tick_start: usize,
    tick_len: usize,
    label_start: usize,
    label_end: usize,
) -> bool {
    tick_start + tick_len < label_start || tick_start > label_end
}

/// The Now label cut to fit within `budget` columns without ever
/// running past the pane's own right edge (#734): the elapsed
/// `\u{b7} <duration>` part is dropped first. The clock (`Now
/// HH:MM:SS`) is never broken; too narrow even for that drops the
/// whole label.
fn cut_now_label(now_label: &str, budget: usize) -> String {
    if now_label.chars().count() <= budget {
        return now_label.to_string();
    }
    let clock_only = now_label
        .split_once(" \u{b7} ")
        .map_or(now_label, |(clock, _)| clock);
    if clock_only.chars().count() <= budget {
        return clock_only.to_string();
    }
    String::new()
}

#[allow(clippy::too_many_arguments)]
fn draw_combined_seconds_row(
    frame: &mut Frame,
    inner: Rect,
    y: u16,
    data_x: u16,
    data_width: usize,
    start_col: usize,
    screen: &oscilloscope_core::combined::CombinedSignalScreen,
    now: &str,
    ctx: &DrawCtx,
) {
    let dim = Style::default().fg(ctx.theme.dim);
    frame.buffer_mut().set_string(
        inner.x,
        y,
        " ".repeat(inner.width as usize),
        Style::default().fg(ctx.theme.border),
    );
    let now_rel = screen.now_col.checked_sub(start_col);
    let clock_text =
        oscilloscope_core::format::format_clock_time(now, ctx.zone).unwrap_or_default();
    let now_label_full = format!(
        "Now {clock_text} \u{b7} {}",
        oscilloscope_core::format::format_duration(screen.now_elapsed_s)
    );
    // The label starts one column before the sweep itself, not at
    // it (from the frame). #734: cut to fit the room left
    // to the pane's own right edge, never running past it -- the
    // Combined Signal has no Ahead label of its own.
    let now_span = now_rel.map(|r| {
        let start = r.saturating_sub(1);
        let budget = data_width.saturating_sub(start);
        let now_label = cut_now_label(&now_label_full, budget);
        let end = start + now_label.chars().count();
        (start, end, now_label)
    });
    // Issue #734: the step between marks, wide enough that the
    // farthest one this row ever shows (`format_signal_elapsed`'s
    // own text, at the window's own right edge) never overlaps its
    // neighbour.
    const COLS_PER_SECOND: u64 = 10;
    let max_elapsed_s = (start_col + data_width) as f64 / COLS_PER_SECOND as f64;
    let step_s =
        oscilloscope_core::format::signal_mark_step_s(COLS_PER_SECOND as f64, max_elapsed_s);
    let max_sec = (start_col + data_width) as u64 / COLS_PER_SECOND;
    for sec in (0..=max_sec).step_by(step_s.max(1) as usize) {
        let col = sec * COLS_PER_SECOND;
        if col < start_col as u64 || col as usize - start_col >= data_width {
            continue;
        }
        let tick_rel = col as usize - start_col;
        let label = oscilloscope_core::format::format_signal_elapsed(sec as f64);
        let tick_len = label.chars().count();
        if tick_rel + tick_len > data_width {
            continue;
        }
        // At least one blank column always separates a tick from
        // the Now label -- a tick merely not overlapping it still
        // runs straight into it with no gap at all otherwise.
        if let Some((start, end, _)) = &now_span {
            if !mark_clears_label(tick_rel, tick_len, *start, *end) {
                continue;
            }
        }
        frame
            .buffer_mut()
            .set_string(data_x + tick_rel as u16, y, &label, dim);
    }
    if let Some((start, _, now_label)) = &now_span {
        if *start < data_width {
            frame.buffer_mut().set_string(
                data_x + *start as u16,
                y,
                now_label,
                Style::default()
                    .fg(ctx.theme.accent_primary)
                    .add_modifier(Modifier::BOLD),
            );
        }
    }
}

/// The legend's own left label (issue #717): the document, then
/// the run's own short name once it's known -- shared between
/// [`draw_combined_chart`]'s own width sizing and
/// [`draw_combined_legend`]'s own drawing so the two can never
/// drift apart.
fn combined_legend_label(run: &oscilloscope_core::combined::CombinedRun) -> String {
    match &run.name {
        Some(name) => format!("{} {name}", run.document_label),
        None => run.document_label.clone(),
    }
}

/// The Per Run table's own RUN cell: the document and the run's own
/// name (#717), cut with `⋯` to fit before the CONFIG column (#734).
/// The document gives way first: the name is what tells two runs of
/// one document apart, so it stays whole whenever it fits at all.
/// [`store_cut_label`]'s own shape -- cut to strictly less than
/// `width` display cells, never exactly `width` -- but by display
/// width rather than by `char` count, so [`per_run_label`]'s own
/// slack-for-the-next-field guarantee still holds for a label
/// holding wide characters.
fn cut_display_width_with_margin(text: &str, width: usize) -> String {
    use oscilloscope_core::names::{display_width, truncate_display_width};
    if display_width(text) < width {
        return text.to_string();
    }
    if width < 2 {
        return String::new();
    }
    truncate_display_width(text, width - 1)
}

fn per_run_label(document: &str, name: Option<&str>, width: usize) -> String {
    use oscilloscope_core::names::display_width;
    let full = match name {
        Some(name) => format!("{document} {name}"),
        None => document.to_string(),
    };
    if display_width(&full) < width {
        return full;
    }
    match name {
        Some(name) if display_width(name) + 3 < width => {
            let doc_width = width - display_width(name) - 1;
            format!(
                "{} {name}",
                cut_display_width_with_margin(document, doc_width)
            )
        }
        _ => cut_display_width_with_margin(&full, width),
    }
}

/// One legend row per run: `\u{25a0} <doc>`, the finished-prompt
/// label at its own column (the token figure the first thing cut
/// when it would run into the running label), and the running
/// label fixed at the Now column.
#[allow(clippy::too_many_arguments)]
fn draw_combined_legend(
    frame: &mut Frame,
    area: Rect,
    screen: &oscilloscope_core::combined::CombinedSignalScreen,
    data_x: u16,
    start_col: usize,
    sweep_col: Option<usize>,
    ctx: &DrawCtx,
) {
    if area.height == 0 {
        return;
    }
    let run_colors = ctx.theme.run_colors();
    let running_col = sweep_col.map(|c| data_x as usize + c + 2);
    let muted = Style::default().fg(ctx.theme.fg_muted);
    let running_style = Style::default()
        .fg(ctx.theme.accent_primary)
        .add_modifier(Modifier::BOLD);
    for (i, run) in screen.runs.iter().enumerate() {
        if i as u16 >= area.height {
            break;
        }
        let y = area.y + i as u16;
        let color = run_colors[oscilloscope_core::multi::run_role_index(run.role)];
        let buf = frame.buffer_mut();
        buf.set_string(area.x, y, "\u{25a0} ", Style::default().fg(color));
        buf.set_string(area.x + 2, y, combined_legend_label(run), muted);
        if let (Some(label), Some(col)) = (&run.finished_label, run.finished_col) {
            if let Some(rel) = col.checked_sub(start_col) {
                let x = data_x as usize + rel;
                let limit = running_col.unwrap_or(area.x as usize + area.width as usize);
                let text = oscilloscope_core::combined::finished_legend_text(
                    label,
                    run.finished_extra,
                    run.tokens_total,
                    x,
                    limit,
                );
                frame
                    .buffer_mut()
                    .set_string(x as u16, y, &text, Style::default().fg(color));
            }
        }
        if let Some(running_col) = running_col {
            if let Some(first) = run.running.first() {
                let extra = run.running.len() - 1;
                let suffix = if extra > 0 {
                    format!(" +{extra}")
                } else {
                    String::new()
                };
                // Cut at the legend's own right edge, so a long step
                // name never runs over the panel's border.
                let right = area.x as usize + area.width as usize;
                if running_col < right {
                    let room = right - running_col;
                    let full = format!("\u{25cf} {first}{suffix}");
                    let text = if full.chars().count() <= room {
                        full
                    } else {
                        let cut: String = full.chars().take(room.saturating_sub(1)).collect();
                        format!("{cut}\u{22ef}")
                    };
                    frame
                        .buffer_mut()
                        .set_string(running_col as u16, y, text, running_style);
                }
            }
        }
    }
}

/// The cross-run Totals row.
fn draw_combined_totals_row(
    frame: &mut Frame,
    area: Rect,
    screen: &oscilloscope_core::combined::CombinedSignalScreen,
    ctx: &DrawCtx,
) {
    let t = &screen.totals;
    // Quiet keeps its own long-standing one-decimal reading --
    // never in issue #734's own scope, unlike Peak's time below.
    let quiet_text = t
        .quiet_s
        .map(|q| format!("{q:.1}s"))
        .unwrap_or_else(|| "\u{2014}".to_string());
    let sent_text = oscilloscope_core::format::format_tokens_arrow(t.sent);
    let received_text = oscilloscope_core::format::format_tokens_arrow(t.received);
    let total_text = oscilloscope_core::format::format_tokens(t.total);
    let peak_text = oscilloscope_core::format::format_tokens(t.peak_tokens);
    // Issue #734: the one elapsed format every Signal screen's
    // marks and Peak time share, never a raw second count -- Peak
    // alone keeps a decimal under a minute, the way it always has.
    let peak_time_text =
        oscilloscope_core::format::format_signal_elapsed_with_decimal(t.peak_time_s);
    let rate_text = oscilloscope_core::format::format_tokens(t.rate_tokens_per_s.round() as u64);
    let spans = vec![
        Span::styled(" ", Style::default().fg(ctx.theme.text)),
        Span::styled(
            "Totals ",
            Style::default()
                .fg(ctx.theme.text)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("\u{2191}{sent_text} \u{2193}{received_text} \u{b7} "),
            Style::default().fg(ctx.theme.text),
        ),
        Span::styled(
            format!("{total_text}  "),
            Style::default()
                .fg(ctx.theme.text)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("across {} runs  Peak ", t.run_count),
            Style::default().fg(ctx.theme.fg_muted),
        ),
        Span::styled(format!("{peak_text} "), Style::default().fg(ctx.theme.text)),
        Span::styled(
            format!("at {peak_time_text}  Rate "),
            Style::default().fg(ctx.theme.fg_muted),
        ),
        Span::styled(
            format!("{rate_text}/s  "),
            Style::default().fg(ctx.theme.text),
        ),
        Span::styled("Quiet ", Style::default().fg(ctx.theme.fg_muted)),
        Span::styled(quiet_text, Style::default().fg(ctx.theme.text)),
    ];
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// The Per Run table's own left-aligned columns, each an offset
/// from the panel's own `inner.x` -- derived from the frame itself,
/// not from a guessed field width.
const PER_RUN_NAME_COL: u16 = 5;
/// Issue #717: the RUN column now also carries the run's own short
/// name after the document (`triage.yml amber-falcon`), so CONFIG/
/// ENGINE/NOW each shift right by the same amount from their own
/// pre-#717 offsets, leaving the RUN column enough room for both.
const PER_RUN_NAME_EXTRA: u16 = 16;
const PER_RUN_CONFIG_COL: u16 = 20 + PER_RUN_NAME_EXTRA;
const PER_RUN_ENGINE_COL: u16 = 43 + PER_RUN_NAME_EXTRA;
const PER_RUN_NOW_COL: u16 = 55 + PER_RUN_NAME_EXTRA;
/// `TOKENS`/`SHARE`/`DONE` are right-aligned instead, each this
/// many columns in from the panel's own right edge -- derived from
/// the 136-wide frame (`inner.width` 134 there) so they scale with
/// the table's own width rather than sitting at the offsets that
/// one width alone happened to give them.
const PER_RUN_TOKENS_RIGHT_OF_EDGE: u16 = 14;
const PER_RUN_SHARE_RIGHT_OF_EDGE: u16 = 8;
const PER_RUN_DONE_RIGHT_OF_EDGE: u16 = 1;
/// The widest `TOKENS` text this screen ever draws (`"999,999 t"`),
/// reserved so the NOW column's own text never grows into it even
/// before a row's real figure is known.
const PER_RUN_TOKENS_RESERVE: u16 = 9;
const PER_RUN_NOW_GUTTER: u16 = 2;

/// `inner`'s own right-aligned column, `right_of_edge` columns in
/// from its last column.
fn per_run_right_x(inner: Rect, right_of_edge: u16) -> u16 {
    inner.x + inner.width.saturating_sub(1 + right_of_edge)
}

fn draw_combined_per_run_header(frame: &mut Frame, inner: Rect, style: Style) {
    let buf = frame.buffer_mut();
    buf.set_string(inner.x + PER_RUN_NAME_COL, inner.y, "RUN", style);
    buf.set_string(inner.x + PER_RUN_CONFIG_COL, inner.y, "CONFIG", style);
    buf.set_string(inner.x + PER_RUN_ENGINE_COL, inner.y, "ENGINE", style);
    buf.set_string(inner.x + PER_RUN_NOW_COL, inner.y, "NOW", style);
    set_right_aligned(
        buf,
        per_run_right_x(inner, PER_RUN_TOKENS_RIGHT_OF_EDGE),
        inner.y,
        "TOKENS",
        style,
    );
    set_right_aligned(
        buf,
        per_run_right_x(inner, PER_RUN_SHARE_RIGHT_OF_EDGE),
        inner.y,
        "SHARE",
        style,
    );
    set_right_aligned(
        buf,
        per_run_right_x(inner, PER_RUN_DONE_RIGHT_OF_EDGE),
        inner.y,
        "DONE",
        style,
    );
}

/// `text` right-aligned so its own last character lands at `right_x`.
fn set_right_aligned(
    buf: &mut ratatui::buffer::Buffer,
    right_x: u16,
    y: u16,
    text: &str,
    style: Style,
) {
    let start = right_x.saturating_sub(text.chars().count() as u16 - 1);
    buf.set_string(start, y, text, style);
}

/// The Per Run table: one row per run in launch order, a
/// `\u{276f}` cursor on the selected one.
fn draw_combined_per_run_table(
    frame: &mut Frame,
    area: Rect,
    screen: &oscilloscope_core::combined::CombinedSignalScreen,
    cursor_run: usize,
    ctx: &DrawCtx,
) {
    let border_color = ctx.theme.border;
    let block = Block::default()
        .borders(Borders::ALL)
        .border_set(ratatui::symbols::border::ROUNDED)
        .title(tape_block_title("Per Run", border_color, ctx))
        .border_style(Style::default().fg(border_color));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height == 0 {
        return;
    }
    fill_border_rows(frame, inner, border_color);
    let header_style = Style::default()
        .fg(ctx.theme.text)
        .add_modifier(Modifier::BOLD);
    draw_combined_per_run_header(frame, inner, header_style);
    let run_colors = ctx.theme.run_colors();
    // NOW's own preferred width (from the frame: wide enough for
    // `classify.yml`'s own two running steps, narrow enough that
    // `review.yml`'s own three still cut to two plus `+1`) --
    // capped by whatever room the table's own current width still
    // leaves before TOKENS' widest text could begin, less a
    // gutter, so a narrower table shrinks it instead of letting it
    // run into TOKENS/SHARE/DONE's own right-aligned columns.
    const PER_RUN_NOW_PREFERRED_WIDTH: u16 = 40;
    let tokens_left_edge = per_run_right_x(inner, PER_RUN_TOKENS_RIGHT_OF_EDGE)
        .saturating_sub(PER_RUN_TOKENS_RESERVE.saturating_sub(1));
    let available_gap = tokens_left_edge
        .saturating_sub(PER_RUN_NOW_GUTTER)
        .saturating_sub(inner.x + PER_RUN_NOW_COL);
    let now_width = available_gap.min(PER_RUN_NOW_PREFERRED_WIDTH) as usize;
    // The window scrolls to keep the cursor in view once the runs
    // outgrow the table's own rows, the same way the Store's own
    // list does: the selected row sits at the
    // window's own bottom edge the moment it would otherwise scroll
    // off, rather than the table always starting at the first run
    // and leaving the cursor nowhere on screen.
    let max_rows = inner.height.saturating_sub(1) as usize;
    let max_start = screen.runs.len().saturating_sub(max_rows);
    let start = cursor_run
        .saturating_sub(max_rows.saturating_sub(1))
        .min(max_start);
    for (i, run) in screen.runs.iter().enumerate().skip(start).take(max_rows) {
        let y = inner.y + 1 + (i - start) as u16;
        if y >= inner.y + inner.height {
            break;
        }
        let selected = i == cursor_run;
        let color = run_colors[oscilloscope_core::multi::run_role_index(run.role)];
        if selected {
            frame.buffer_mut().set_style(
                Rect {
                    x: inner.x,
                    y,
                    width: inner.width,
                    height: 1,
                },
                Style::default().bg(ctx.theme.selection_bg),
            );
        }
        // The selected row reads in one flat colour (`selection.fg`)
        // throughout -- never the unselected row's own text/muted
        // split (from the frame).
        let row_style = |natural: Color| {
            let fg = if selected {
                ctx.theme.selection_fg
            } else {
                natural
            };
            let base = Style::default().fg(fg);
            if selected {
                base.bg(ctx.theme.selection_bg)
            } else {
                base
            }
        };
        let buf = frame.buffer_mut();
        let cell_bg = |base: Style| {
            if selected {
                base.bg(ctx.theme.selection_bg)
            } else {
                base
            }
        };
        let cursor = if selected { "\u{276f}" } else { " " };
        // The cursor and swatch keep the run's own colour even when
        // selected -- only the rest of the row switches to
        // `selection.fg` (from the frame).
        buf.set_string(
            inner.x + 1,
            y,
            cursor,
            cell_bg(Style::default().fg(color)).add_modifier(Modifier::BOLD),
        );
        buf.set_string(
            inner.x + 3,
            y,
            "\u{25a0}",
            cell_bg(Style::default().fg(color)),
        );
        // Issue #734: a column's own text fits before the next one
        // starts, or is cut with `⋯` -- never left to overwrite, or
        // be overwritten by, the column after it (`store_cut_label`,
        // shared here).
        buf.set_string(
            inner.x + PER_RUN_NAME_COL,
            y,
            per_run_label(
                &run.document_label,
                run.name.as_deref(),
                (PER_RUN_CONFIG_COL - PER_RUN_NAME_COL) as usize,
            ),
            row_style(ctx.theme.text),
        );
        let config_text = run.config_label.as_deref().unwrap_or("\u{2014}");
        buf.set_string(
            inner.x + PER_RUN_CONFIG_COL,
            y,
            store_cut_label(
                config_text,
                (PER_RUN_ENGINE_COL - PER_RUN_CONFIG_COL) as usize,
            ),
            row_style(ctx.theme.fg_muted),
        );
        // The engine reads in the same muted span as the config
        // (from the frame), not the text colour the NOW/TOKENS/DONE
        // columns use.
        buf.set_string(
            inner.x + PER_RUN_ENGINE_COL,
            y,
            store_cut_label(
                &run.engine_label,
                (PER_RUN_NOW_COL - PER_RUN_ENGINE_COL) as usize,
            ),
            row_style(ctx.theme.fg_muted),
        );
        let now_text =
            oscilloscope_core::combined::join_steps_with_overflow(&run.running, now_width);
        buf.set_string(
            inner.x + PER_RUN_NOW_COL,
            y,
            &now_text,
            row_style(ctx.theme.text),
        );
        let tokens_text = oscilloscope_core::format::format_tokens(run.tokens_total);
        set_right_aligned(
            buf,
            per_run_right_x(inner, PER_RUN_TOKENS_RIGHT_OF_EDGE),
            y,
            &tokens_text,
            row_style(ctx.theme.text),
        );
        let share_text = oscilloscope_core::combined::format_share(run.share_pct);
        set_right_aligned(
            buf,
            per_run_right_x(inner, PER_RUN_SHARE_RIGHT_OF_EDGE),
            y,
            &share_text,
            row_style(ctx.theme.fg_muted),
        );
        let done_text = match run.effects_total {
            Some(total) => format!("{}/{total}", run.effects_done),
            None => run.effects_done.to_string(),
        };
        set_right_aligned(
            buf,
            per_run_right_x(inner, PER_RUN_DONE_RIGHT_OF_EDGE),
            y,
            &done_text,
            row_style(ctx.theme.text),
        );
    }
}

/// Readings: Runs, Steps, Largest, Scale -- the label field
/// always leaves one real space before the value, even when the
/// label itself is longer than the padding width (`Largest`, seven
/// characters against a width of six).
fn draw_combined_readings(
    frame: &mut Frame,
    area: Rect,
    screen: &oscilloscope_core::combined::CombinedSignalScreen,
    ctx: &DrawCtx,
) {
    let border_color = ctx.theme.border;
    let block = Block::default()
        .borders(Borders::ALL)
        .border_set(ratatui::symbols::border::ROUNDED)
        .title(tape_block_title("Readings", border_color, ctx))
        .border_style(Style::default().fg(border_color));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height == 0 {
        return;
    }
    fill_border_rows(frame, inner, border_color);
    let muted = Style::default().fg(ctx.theme.fg_muted);
    let text_style = Style::default().fg(ctx.theme.text);
    let bold = Style::default()
        .fg(ctx.theme.text)
        .add_modifier(Modifier::BOLD);
    let r = &screen.readings;
    let line_width = inner.width.saturating_sub(1) as usize;
    let mut lines: Vec<Line> = vec![
        Line::from(readings_cut_line(
            vec![
                Span::styled(format!("{:<6} ", "Runs"), muted),
                Span::styled(
                    format!(
                        "{} running \u{b7} {} engine{}",
                        r.run_count,
                        r.engine_count,
                        if r.engine_count == 1 { "" } else { "s" }
                    ),
                    text_style,
                ),
            ],
            line_width,
        )),
        Line::from(readings_cut_line(
            vec![
                Span::styled(format!("{:<6} ", "Steps"), muted),
                Span::styled(format!("{} running now", r.steps_running), text_style),
            ],
            line_width,
        )),
    ];
    if let Some(doc) = &r.largest_doc {
        let share_text = oscilloscope_core::combined::format_share(r.largest_share_pct);
        let tokens_text = oscilloscope_core::format::format_tokens(r.largest_tokens);
        let prefix = format!("{:<6} ", "Largest");
        let suffix = format!("{tokens_text} \u{b7} {share_text}");
        // #734: the label alone is cut with `⋯` when the
        // whole line would otherwise overflow -- the figure and the
        // share after it always stay whole.
        let doc_cut = readings_cut_leading_label(
            doc,
            prefix.chars().count() + 1 + suffix.chars().count(),
            line_width,
        );
        lines.push(Line::from(vec![
            Span::styled(prefix, muted),
            Span::styled(format!("{doc_cut} "), text_style),
            Span::styled(format!("{tokens_text} "), bold),
            Span::styled(format!("\u{b7} {share_text}"), muted),
        ]));
    }
    // `format_shared_axis_label` already carries its own ` t` unit
    // below 1,000 (`400 t`) but not at or above it (`8.0k`) -- the
    // number alone here, with ` t` added back just once.
    let scale_number = oscilloscope_core::multi::format_shared_axis_label(screen.sent_axis_top);
    let scale_number = scale_number.strip_suffix(" t").unwrap_or(&scale_number);
    lines.push(Line::from(readings_cut_line(
        vec![
            Span::styled(format!("{:<6} ", "Scale"), muted),
            Span::styled(
                format!("{scale_number} t per column \u{b7} shared"),
                text_style,
            ),
        ],
        line_width,
    )));
    frame.render_widget(
        // Never wrapped (#734, §3.8: "cut with ⋯, never
        // wrapped in a row") -- the Largest line's own label is
        // already cut above to fit, and the golden's own width never
        // overflows any of the others.
        Paragraph::new(lines),
        Rect {
            x: inner.x + 1,
            y: inner.y,
            width: inner.width.saturating_sub(1),
            height: inner.height,
        },
    );
}

/// The Combined Signal's own Help overlay.
pub fn draw_combined_signal_help(frame: &mut Frame, ctx: &DrawCtx) {
    let area = frame.area();
    let popup = Rect {
        x: area.x + 2,
        y: area.y + 5,
        width: HELP_OVERLAY_WIDTH.min(area.width.saturating_sub(2)),
        height: HELP_OVERLAY_HEIGHT.min(area.height.saturating_sub(5)),
    };
    frame.render_widget(Clear, popup);
    let border = ctx.theme.border_focused;
    frame.render_widget(
        Block::default().style(Style::default().bg(ctx.theme.bg_surface)),
        popup,
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .border_set(ratatui::symbols::border::ROUNDED)
        .title(tape_block_title("Help \u{b7} Combined Signal", border, ctx))
        .border_style(Style::default().fg(border).bg(ctx.theme.bg_surface));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    fill_border_rows(frame, inner, border);
    let content_area = Rect {
        x: inner.x + 1,
        y: inner.y,
        width: inner.width.saturating_sub(1),
        height: inner.height,
    };
    let key_style = Style::default()
        .fg(ctx.theme.keyhint_key)
        .add_modifier(Modifier::BOLD);
    let desc_style = Style::default().fg(ctx.theme.keyhint_desc);
    let row = |k: &str, d: &str| {
        Line::from(vec![
            Span::styled(format!("{k:<16}"), key_style),
            Span::styled(d.to_string(), desc_style),
        ])
    };
    let muted = Style::default().fg(ctx.theme.fg_muted);
    let dim = Style::default().fg(ctx.theme.dim);
    let default = Style::default().fg(ctx.theme.text);
    let legend_color = ctx.theme.run_colors()[0];
    let legend_style = Style::default().fg(legend_color);
    let now_style = Style::default()
        .fg(ctx.theme.accent_primary)
        .add_modifier(Modifier::BOLD);
    let done_style = Style::default().fg(ctx.theme.status_done);
    let key_row = |sym: &str, style: Style, d: &str| {
        Line::from(vec![
            Span::styled(format!("{sym:<16}"), style),
            Span::styled(d.to_string(), default),
        ])
    };
    let mixed_row = |sym1: &str, style1: Style, sym2: &str, style2: Style, d: &str| {
        let used = sym1.chars().count() + 1 + sym2.chars().count();
        let pad = 16usize.saturating_sub(used).max(1);
        Line::from(vec![
            Span::styled(sym1.to_string(), style1),
            Span::raw(" "),
            Span::styled(sym2.to_string(), style2),
            Span::raw(" ".repeat(pad)),
            Span::styled(d.to_string(), default),
        ])
    };
    // Issue #738, each in the real style the chart draws it in:
    // `\u{2503}` Now with the axis dashed `\u{254c}` ahead of it, the
    // stacked token bars and their own round top, the `\u{25a0}`
    // legend swatch (`run_colors`'s own first entry stands in for
    // whichever colour a given run actually keeps) and `\u{25cf}`
    // the run's own current step, a finished prompt's `\u{2713}` and
    // the Per Run table's own `\u{276f}` cursor.
    let lines = vec![
        row("\u{2190}\u{2192} n", "Scrub the chart \u{b7} back to Now"),
        row("\u{2191}\u{2193}", "Select a run"),
        row("enter", "Open the selected run on its Signal"),
        row("T c", "Colour theme \u{b7} inert here"),
        row("esc ?", "Back to Runs \u{b7} this help"),
        row("q", "Quit"),
        Line::from(""),
        Line::from(Span::styled("Key", muted)),
        mixed_row(
            "\u{2503}",
            now_style,
            "\u{254c}",
            dim,
            "Now \u{b7} dashed ahead",
        ),
        key_row(
            "\u{2581}\u{2582}\u{2583}\u{2584}\u{2585}\u{2586}\u{2587}\u{2588}",
            legend_style,
            "tokens, stacked per run",
        ),
        key_row(
            "\u{2580} \u{2594}",
            legend_style,
            "the stack's own round top",
        ),
        Line::from(vec![
            Span::styled("\u{25a0}", legend_style),
            Span::raw(" "),
            Span::styled("\u{25cf}", now_style),
            Span::raw(" "),
            Span::styled("\u{203a}", muted),
            Span::raw("        "),
            Span::styled(
                "legend swatch \u{b7} the current step \u{b7} its own loop pass",
                default,
            ),
        ]),
        mixed_row(
            "\u{2713}",
            done_style,
            "\u{276f}",
            now_style,
            "a finished prompt \u{b7} the table's cursor (first run's colour)",
        ),
        key_row(
            "colour",
            default,
            "one colour per run, shared with the legend",
        ),
        key_row("scale", default, "one round top shared by every run's bars"),
        key_row("name", default, "a short name from the run's id"),
    ];
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(ctx.theme.bg_surface)),
        content_area,
    );
}

/// Screen 0 (issue #678): the header band, the list (with its detail
/// pane at 120 columns and up), the status line and the key bar --
/// the shared chrome every screen will eventually carry; today only
/// the Tape draws it (§9).
#[allow(clippy::too_many_arguments)]
fn draw_tape(
    frame: &mut Frame,
    full_area: Rect,
    screen: &oscilloscope_core::screens::TapeScreen,
    header: &oscilloscope_core::render::Header,
    app: &mut App,
    transcript_view: Option<&oscilloscope_core::transcript::TranscriptView>,
    ctx: &DrawCtx,
    icon_frame: u64,
    now: &str,
) {
    if full_area.width < MIN_WIDTH || full_area.height < MIN_HEIGHT {
        draw_too_small(frame, full_area, ctx);
        return;
    }
    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(5),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(full_area);
    draw_tape_header_band(frame, sections[0], header, "TAPE", now, icon_frame, ctx);
    let key_bar_items = if app.tape_fullscreen_step {
        fullscreen_step_key_bar_items(full_area.width >= 80)
    } else {
        tape_key_bar_items(
            full_area.width >= 80,
            full_area.width >= 100,
            app.tape_tokens_view,
            matches!(
                screen.head,
                oscilloscope_core::screens::TapeHead::Starting
                    | oscilloscope_core::screens::TapeHead::Normal
            ),
        )
    };
    draw_key_bar(frame, sections[3], &key_bar_items, ctx);

    let body = sections[1];
    if app.tape_fullscreen_step && screen.selected.is_some() {
        draw_tape_detail(frame, body, screen, header, app, transcript_view, now, ctx);
        draw_tape_status_line(
            frame,
            sections[2],
            screen,
            header,
            full_area.width < 80,
            app.dialog != Dialog::None,
            app.status_notice(),
            ctx,
            now,
        );
        return;
    }
    // §5: the detail pane stays down to 100 columns, not just
    // 120 -- only below that does it drop to one pane. A resize
    // that drops below 100 while the pane was focused gives focus
    // back to the list, since there is no longer a pane to show it
    // on.
    app.tape_detail_visible = full_area.width >= 100;
    if !app.tape_detail_visible && app.pane == Pane::Details {
        app.pane = Pane::Tree;
    }
    if full_area.width >= 100 {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(63), Constraint::Percentage(37)])
            .split(body);
        draw_tape_list(
            frame,
            cols[0],
            screen,
            header,
            app,
            false,
            full_area.width >= 150,
            ctx,
        );
        draw_tape_detail(
            frame,
            cols[1],
            screen,
            header,
            app,
            transcript_view,
            now,
            ctx,
        );
    } else {
        draw_tape_list(
            frame,
            body,
            screen,
            header,
            app,
            full_area.width < 80,
            false,
            ctx,
        );
    }
    draw_tape_status_line(
        frame,
        sections[2],
        screen,
        header,
        full_area.width < 80,
        app.dialog != Dialog::None,
        app.status_notice(),
        ctx,
        now,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_signal(
    frame: &mut Frame,
    full_area: Rect,
    screen: &oscilloscope_core::spending_screen::SpendingScreen,
    header: &oscilloscope_core::render::Header,
    app: &mut App,
    transcript_view: Option<&oscilloscope_core::transcript::TranscriptView>,
    ctx: &DrawCtx,
    icon_frame: u64,
    now: &str,
) {
    // Below 80 columns only the Tape is offered (§5).
    if full_area.width < 80 {
        app.screen = oscilloscope_core::screens::Screen::Tape;
        return;
    }
    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(5),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(full_area);
    draw_tape_header_band(frame, sections[0], header, "SIGNAL", now, icon_frame, ctx);
    draw_signal_status_line(
        frame,
        sections[2],
        screen,
        header,
        app.status_notice(),
        ctx,
        now,
    );
    if app.tape_fullscreen_step && screen.open_step.is_some() {
        let keys = fullscreen_step_key_bar_items(true);
        draw_key_bar(frame, sections[3], &keys, ctx);
        draw_focused_step_detail(
            frame,
            sections[1],
            screen.open_step.as_ref(),
            transcript_view,
            now,
            app,
            ctx,
        );
        return;
    }
    draw_signal_pane(frame, sections[1], full_area, screen, header, app, ctx);
    let keys = signal_key_bar_items(&app.signal_enter, app.signal_view.on_calls);
    draw_key_bar(frame, sections[3], &keys, ctx);
}

/// The chart and the ledger, with the Totals row at the bottom.
fn draw_signal_pane(
    frame: &mut Frame,
    area: Rect,
    terminal: Rect,
    screen: &oscilloscope_core::spending_screen::SpendingScreen,
    header: &oscilloscope_core::render::Header,
    app: &mut App,
    ctx: &DrawCtx,
) {
    use crate::spending_view;
    let calls_rows = spending_view::calls_rows(terminal).min(area.height);
    let [area, calls_area] =
        Layout::vertical([Constraint::Min(0), Constraint::Length(calls_rows)]).areas(area);
    let has_calls_pane = calls_rows > 2;
    let are_keys_below = has_calls_pane && app.signal_view.on_calls;
    let border_of = |has_keys| match has_keys {
        true => ctx.theme.border_focused,
        false => ctx.theme.border,
    };
    let border = border_of(!are_keys_below);
    let title = spending_view::title(&screen.spending, &app.signal_view, terminal);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(ratatui::widgets::BorderType::Rounded)
        .border_style(Style::default().fg(border))
        .title(tape_block_title(&title, border, ctx));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let length_s = screen.spending.length_s;
    let clock_at = |at_s: f64| {
        let now = chrono::DateTime::parse_from_rfc3339(&screen.now_ts).ok();
        let before = chrono::Duration::milliseconds(((length_s - at_s) * 1e3) as i64);
        let at = now.and_then(|now| now.checked_sub_signed(before));
        at.and_then(|at| oscilloscope_core::format::format_clock_time(&at.to_rfc3339(), ctx.zone))
            .unwrap_or_default()
    };
    let styles = spending_view::Styles::new(ctx.theme, ctx.theme.border_focused);
    let mut drawn = spending_view::draw(
        frame.buffer_mut(),
        area,
        terminal,
        screen,
        &clock_at,
        &app.signal_view,
        ctx.theme,
        &styles,
    );
    if has_calls_pane {
        let border = border_of(are_keys_below);
        let title = crate::biggest_calls_view::TITLE;
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(ratatui::widgets::BorderType::Rounded)
            .border_style(Style::default().fg(border))
            .title(tape_block_title(title, border, ctx));
        frame.render_widget(block, calls_area);
        let mut canvas = spending_view::Canvas {
            buffer: frame.buffer_mut(),
            area: calls_area,
        };
        let calls = crate::biggest_calls_view::draw_calls(
            &mut canvas,
            (1, usize::from(calls_rows - 3)),
            terminal.width,
            &screen.spending,
            &drawn.ledger_calls.iter().map(String::as_str).collect(),
            app.signal_view.call.as_deref(),
            are_keys_below,
            (ctx.theme, &styles),
        );
        if are_keys_below {
            drawn.rows = calls.rows;
            drawn.selected = calls.selected;
            drawn.enter = calls.enter;
        }
    }
    app.signal_chart = spending_view::chart_size(&screen.spending, terminal);
    app.signal_view.scale_top = drawn.scale_top;
    app.signal_rows = drawn.rows;
    app.signal_selected = drawn.selected;
    app.signal_enter = drawn.enter;
    let totals = Rect {
        y: inner.y + inner.height.saturating_sub(1),
        height: 1,
        ..inner
    };
    draw_totals_row(
        frame,
        totals,
        header,
        TotalsRowForm::Full,
        None,
        Some(border),
        ctx,
    );
}

fn signal_key_bar_items(
    enter: &crate::spending_view::Enter,
    on_calls: bool,
) -> Vec<(&'static str, &'static str)> {
    use crate::spending_view::Enter;
    let mut items = vec![("↑↓", "Select")];
    match enter {
        Enter::Nothing => {}
        Enter::OpenStep(_) => items.push(("enter", "Open")),
        Enter::Fold(..) => items.push(("enter", "Fold")),
    }
    items.extend([
        ("tab", if on_calls { "Phases" } else { "Calls" }),
        ("←→", "Scrub"),
        ("+/-", "Zoom"),
        ("n", "Now"),
        ("0-3", "Screens"),
        ("?", "Help"),
        ("q", "Quit"),
    ]);
    items
}

/// §3.2's status line: the most recently finished row, any depth.
fn draw_signal_status_line(
    frame: &mut Frame,
    area: Rect,
    screen: &oscilloscope_core::spending_screen::SpendingScreen,
    header: &oscilloscope_core::render::Header,
    plan_notice: Option<&str>,
    ctx: &DrawCtx,
    now: &str,
) {
    if let Some(notice) = plan_notice {
        draw_plan_notice_status_line(frame, area, notice, ctx);
        return;
    }
    if let Some(spans) = shared_run_chrome_status_spans(&screen.head, header, ctx) {
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
        return;
    }
    let line = FinishedStepLine {
        last: screen.last_finished.as_ref(),
        run: None,
        tokens: true,
        dialog_open: false,
    };
    draw_finished_step_line(frame, area, &line, now, ctx);
}

/// The visible window's own leftmost column (issue #734), for the
/// Combined Signal: `focus_col` (the scrub cursor, or Now while
/// following it) stays on screen,
/// with up to a quarter of `data_width` still ahead of it once the
/// trace has run longer than the pane is wide -- a run that still
/// fits inside `data_width` columns never scrolls at all, column 0
/// stays the left edge.
fn trace_window_start(focus_col: usize, data_width: usize) -> usize {
    focus_col.saturating_sub(data_width * 3 / 4)
}

/// A Readings line's own spans, cut with `⋯` only once their
/// combined text would actually overflow `width` -- applied to
/// every line on every Signal screen's own Readings pane (#734), never just the Largest line's own label, which
/// already fits by construction and so is left untouched here.
fn readings_cut_line(spans: Vec<Span<'static>>, width: usize) -> Vec<Span<'static>> {
    let total: usize = spans.iter().map(|s| s.content.chars().count()).sum();
    if total <= width {
        spans
    } else {
        store_cut_spans(spans, width)
    }
}

/// `enter`'s own full-screen step view (§4: "opens the step under
/// the cursor"), reusing the same [`oscilloscope_core::screens::
/// FocusedStep`] the Tape's own detail pane builds theirs from -- a
/// simpler block than the Tape's own (no history/share lines, since
/// neither the Signal's nor the Store's own model carries that per
/// row), good enough to read a step's prompt and reply in full
/// without leaving the screen. Shared by the Signal and the Store,
/// whose own full-screen step views are otherwise identical.
fn draw_focused_step_detail(
    frame: &mut Frame,
    area: Rect,
    selected: Option<&oscilloscope_core::screens::FocusedStep>,
    transcript_view: Option<&oscilloscope_core::transcript::TranscriptView>,
    now: &str,
    app: &mut App,
    ctx: &DrawCtx,
) {
    let Some(step) = selected else {
        return;
    };
    let border_color = ctx.theme.border_focused;
    let title = format!("{} \u{b7} Selected", step.breadcrumb);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_set(ratatui::symbols::border::ROUNDED)
        .title(tape_block_title(&title, border_color, ctx))
        .border_style(Style::default().fg(border_color));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    fill_border_rows(frame, inner, border_color);
    let width = (inner.width as usize).saturating_sub(1);
    let lines = focused_step_full_lines(
        step,
        transcript_view,
        now,
        app.step_meta_unfolded,
        width,
        ctx,
    );
    app.loop_pass_line_paths = loop_pass_line_paths(&lines, step);
    let viewport = inner.height as usize;
    app.details_viewport = viewport;
    let total = lines.len();
    app.details_scroll = app
        .details_scroll
        .min(total.saturating_sub(viewport.max(1)));
    let start = app.details_scroll.min(total);
    let visible: Vec<Line> = lines.into_iter().skip(start).take(viewport).collect();
    frame.render_widget(
        Paragraph::new(visible),
        Rect {
            x: inner.x + 1,
            y: inner.y,
            width: inner.width.saturating_sub(1),
            height: inner.height,
        },
    );
}

/// Issue #704 rule 4: the full-screen step view's own content, shared
/// by the Signal's and the Store's own full-screen step (the Tape's
/// own `tape_normal_detail_lines` and the Flow's own `flow_selected_
/// step_lines` each keep their own existing Status/Asked/Produced/
/// Agent rendering, append-only, to keep their own frame goldens
/// cell-exact) -- Status, Asked, Produced, Error, Tokens, the Agent
/// block, then every section `focused_*_lines` already shares.
fn focused_step_full_lines(
    step: &oscilloscope_core::screens::FocusedStep,
    transcript_view: Option<&oscilloscope_core::transcript::TranscriptView>,
    now: &str,
    meta_unfolded: bool,
    width: usize,
    ctx: &DrawCtx,
) -> Vec<Line<'static>> {
    use oscilloscope_core::model::StatusKind;
    use oscilloscope_core::screens::FocusDetail;
    let muted = Style::default().fg(ctx.theme.fg_muted);
    let default = Style::default().fg(ctx.theme.text);
    let title_bold = Style::default()
        .fg(ctx.theme.text)
        .add_modifier(Modifier::BOLD);
    let (glyph, word, glyph_style) = tape_status_glyph_word_style(step.status.kind, ctx.theme);
    let mut status_value = String::new();
    if let Some(secs) = step.elapsed_s {
        status_value.push_str(&oscilloscope_core::format::format_duration(secs));
    }
    // Issue #704 rule 4's own Status section, "start → end": both
    // clock times when the step has actually finished, its own
    // start alone while it hasn't.
    let start_clock = step
        .since_ts
        .as_deref()
        .and_then(|t| oscilloscope_core::format::format_clock_time(t, ctx.zone));
    let end_clock = step
        .finished_ts
        .as_deref()
        .and_then(|t| oscilloscope_core::format::format_clock_time(t, ctx.zone));
    if let Some(start) = &start_clock {
        if !status_value.is_empty() {
            status_value.push_str(" · ");
        }
        status_value.push_str(start);
        if let Some(end) = &end_clock {
            status_value.push_str(" → ");
            status_value.push_str(end);
        }
    }
    if let Some(usual_busy) = tool_usual_busy_suffix(step) {
        if !status_value.is_empty() {
            status_value.push_str(" · ");
        }
        status_value.push_str(&usual_busy);
    }
    let mut lines = Vec::new();
    // Issue #716: the step's own `description:` in full, ahead of
    // the Status field below.
    lines.extend(detail_description_lines(
        step.description.as_deref(),
        width,
        width,
        ctx,
    ));
    let mut top_fields = vec![(
        "Status",
        if status_value.is_empty() {
            vec![Span::styled(format!("{glyph} {word}"), glyph_style)]
        } else {
            vec![
                Span::styled(format!("{glyph} {word} "), glyph_style),
                Span::styled("· ", muted),
                Span::styled(status_value, default),
            ]
        },
    )];
    // Issue #716: a tool step's own Command and (once finished) Exit
    // fields, right after Status.
    top_fields.extend(tool_detail_fields(step, ctx));
    // One key column for the whole step (issue #716): Status/Command/
    // Exit above and Tokens/Usual/the Agent block below share it,
    // rather than each lining up on its own.
    let key_width = detail_key_width_for_step(step);
    lines.extend(detail_field_lines(&top_fields, key_width, width, ctx));

    let asked = match &step.detail {
        FocusDetail::Prompt { .. } => step.prompt_sent_full.clone(),
        _ => None,
    };
    if asked.is_some() || step.params_rendered_full.is_some() {
        lines.push(Line::from(""));
        lines.push(detail_section_rule("Asked", width, title_bold));
        if let Some(asked) = &asked {
            for line in tape_word_wrap(asked, width.saturating_sub(1)) {
                lines.push(tape_detail_line(vec![Span::styled(line, default)], width));
            }
        }
        // Issue #704 rule 4's own "rendered params": the whole
        // `meta.params_rendered` object, not only the `command`/
        // `args` a tool's own command line above already read out of
        // it -- shown even when it duplicates that line, since a non-
        // shell tool's own rendered params have no command line at
        // all to stand in for them.
        if let Some(params) = &step.params_rendered_full {
            if asked.is_some() {
                lines.push(Line::from(""));
            }
            lines.push(tape_detail_line(
                vec![Span::styled("params ", muted)],
                width,
            ));
            for line in tape_word_wrap(params, width.saturating_sub(1)) {
                lines.push(tape_detail_line(vec![Span::styled(line, default)], width));
            }
        }
    }

    if !matches!(step.detail, FocusDetail::Prompt { .. }) {
        if let Some(value) = &step.value_full {
            lines.push(Line::from(""));
            lines.push(detail_section_rule("Produced", width, title_bold));
            for line in tape_word_wrap(value, width.saturating_sub(1)) {
                lines.push(tape_detail_line(vec![Span::styled(line, default)], width));
            }
        }
    } else if let Some(received) = &step.received {
        if let Some(value) = &step.value_full {
            lines.push(Line::from(""));
            let title = match received.tokens {
                Some(tokens) => {
                    format!(
                        "Produced · {}",
                        oscilloscope_core::format::format_tokens(tokens)
                    )
                }
                None => "Produced".to_string(),
            };
            lines.push(detail_section_rule(&title, width, title_bold));
            for line in tape_word_wrap(value, width.saturating_sub(1)) {
                lines.push(tape_detail_line(vec![Span::styled(line, default)], width));
            }
        }
    }

    if let Some(error) = &step.error {
        lines.push(Line::from(""));
        lines.push(detail_section_rule("Error", width, title_bold));
        for line in tape_word_wrap(error, width.saturating_sub(1)) {
            lines.push(tape_detail_line(
                vec![Span::styled(line, Style::default().fg(ctx.theme.error))],
                width,
            ));
        }
    }

    // Issue #716: the Tokens/Usual fields and, for an agent step,
    // the whole Agent block's own fields (Asked/Turn/.../Said/Cost)
    // share one right-aligned column -- the same merge `tape_normal_
    // detail_lines` does, since both panes use the same renderer.
    let mut fields: DetailFields = Vec::new();
    if step.tokens.is_some() || step.usual_tokens.is_some() {
        let mut spans = Vec::new();
        if let Some(total) = step.tokens {
            spans.push(Span::styled(
                oscilloscope_core::format::format_tokens(total),
                default.add_modifier(Modifier::BOLD),
            ));
        }
        if let Some(pct) = step.share_pct {
            spans.push(Span::styled(format!(" {pct}% of this run so far"), muted));
        }
        fields.push(("Tokens", spans));
        // Issue #627/#780: a separate `Cached` line right under
        // Tokens -- shared by the Signal's and the Store's own
        // full-screen step view, same as the Tape detail pane's.
        if let Some(cached_text) =
            oscilloscope_core::format::format_cached_value(step.tokens_cached_in)
        {
            fields.push(("Cached", vec![Span::styled(cached_text, muted)]));
        }
        if let Some((usual, count)) = step.usual_tokens {
            let dev = step
                .tokens
                .filter(|_| usual > 0)
                .map(|t| ((t as f64 - usual as f64) / usual as f64) * 100.0);
            let mut spans = vec![Span::styled(
                format!("{} ", oscilloscope_core::format::format_tokens(usual)),
                default,
            )];
            if let Some(d) = dev {
                spans.push(Span::styled(
                    format!("{d:+.0}% "),
                    tape_deviation_style(d, ctx.theme).add_modifier(Modifier::BOLD),
                ));
            }
            spans.push(Span::styled(format!("· median of {count} runs"), muted));
            fields.push(("Usual", spans));
        }
    }
    let mut context_bar = None;
    if matches!(step.detail, FocusDetail::Agent { .. }) {
        let (agent_fields, bar) = agent_detail_fields(step, transcript_view, ctx);
        fields.extend(agent_fields);
        context_bar = bar;
    }
    if !fields.is_empty() {
        lines.push(Line::from(""));
        match (
            context_bar,
            fields.iter().position(|(k, _)| *k == "Context"),
        ) {
            (Some((tokens, window)), Some(idx)) => {
                lines.extend(detail_field_lines(&fields[..=idx], key_width, width, ctx));
                lines.push(tape_detail_line(
                    vec![
                        Span::raw(" ".repeat(key_width + 2)),
                        Span::styled(bar(tokens, window, 20), Style::default().fg(ctx.theme.dim)),
                    ],
                    width,
                ));
                lines.extend(detail_field_lines(
                    &fields[idx + 1..],
                    key_width,
                    width,
                    ctx,
                ));
            }
            _ => lines.extend(detail_field_lines(&fields, key_width, width, ctx)),
        }
        // Issue #704 rule 4's own Tokens section, "totals across
        // attempts": only shown once there actually were more than
        // one -- the figure above is already the winning attempt's
        // own (`node_tokens`' own final-state rule), never repeated
        // here.
        if step.attempts.len() > 1 {
            let attempts_total: u64 = step
                .attempts
                .iter()
                .map(|a| a.tokens_sent.unwrap_or(0) + a.tokens_received.unwrap_or(0))
                .sum();
            lines.push(tape_detail_line(
                vec![
                    Span::raw(" ".repeat(key_width + 2)),
                    Span::styled(
                        oscilloscope_core::format::format_tokens(attempts_total),
                        default,
                    ),
                    Span::styled(
                        format!(" total across {} attempts", step.attempts.len()),
                        muted,
                    ),
                ],
                width,
            ));
        }
    }

    if let FocusDetail::Agent {
        stopped,
        quiet_s,
        live,
        note,
        raw_tool_calls,
        ..
    } = &step.detail
    {
        if let Some(text) = agent_idle_text(*stopped, *quiet_s) {
            lines.push(tape_detail_line(vec![Span::styled(text, muted)], width));
        }
        let running = matches!(
            step.status.kind,
            StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued
        );
        if live.is_none() && running {
            lines.push(tape_detail_line(vec![Span::styled(*note, muted)], width));
        }
        // Issue #704 rule 4: the full-screen view is scrollable (`App::
        // details_scroll`/`scroll_details`), so the transcript reads
        // in full here, never cut to fit a fixed line budget the way
        // the Tape's own narrower, un-scrolled-by-section detail pane
        // still is -- nothing the run recorded is cut.
        let tail =
            agent_transcript_tail_lines(step, transcript_view, ctx, now, usize::MAX, Some(width));
        if !tail.is_empty() {
            lines.push(Line::from(""));
            lines.push(detail_section_rule(
                &transcript_section_title(transcript_view, live, *raw_tool_calls),
                width,
                title_bold,
            ));
            lines.extend(tail.into_iter().skip(1));
        }
    }

    lines.extend(focused_attempts_lines(step, width, ctx));
    lines.extend(tool_output_sections(step, width, ctx, true, now));
    lines.extend(focused_decision_lines(step, width, ctx));
    lines.extend(focused_loop_lines(step, width, ctx));
    lines.extend(focused_meta_lines(step, width, ctx, meta_unfolded));

    lines
}

/// The line an agent's pane leads its transcript with when nothing is
/// coming from the session: `stopped` once it can't be running,
/// `quiet 41s` while it can (issue #952).
fn agent_idle_text(stopped: bool, quiet_s: Option<f64>) -> Option<String> {
    if stopped {
        return Some("stopped".to_string());
    }
    quiet_s.map(oscilloscope_core::model::agent_quiet_text)
}

/// One Agent block field line (issue #703's rule 3): an eight-cell
/// label, then the value in the pane's own default text colour.
fn agent_field_line(
    label: &'static str,
    value: String,
    label_style: Style,
    value_style: Style,
) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{label:<8}"), label_style),
        Span::styled(value, value_style),
    ])
}

/// The one Agent block (issue #703's rule 3), shared by every pane
/// that shows a running or finished agent step: the Tape's own
/// detail pane (`tape_normal_detail_lines`), the full-screen step
/// (`draw_focused_step_detail`) and the Flow screen's own Selected
/// pane -- Asked, Turn, Tool, Tools, Context, Files, Tests, Said
/// (the transcript's own `last_reply`) and Cost, each left out
/// whenever the engine didn't report it, then the transcript tail
/// (newest at the bottom, a running call with its own elapsed, a
/// leading `…` once the tailed window no longer reaches the
/// session's own start). `step.detail` must be `FocusDetail::Agent`;
/// an empty `Vec` otherwise, which no caller here ever actually asks
/// for (each already matched on the same variant first).
fn agent_block_lines(
    step: &oscilloscope_core::screens::FocusedStep,
    transcript_view: Option<&oscilloscope_core::transcript::TranscriptView>,
    ctx: &DrawCtx,
    now: &str,
    max_lines: Option<usize>,
) -> Vec<Line<'static>> {
    use oscilloscope_core::screens::FocusDetail;
    if !matches!(step.detail, FocusDetail::Agent { .. }) {
        return Vec::new();
    }
    let muted = Style::default().fg(ctx.theme.fg_muted);
    let default = Style::default().fg(ctx.theme.text);
    let dim = Style::default().fg(ctx.theme.dim);
    let (fields, context_bar) = agent_detail_fields(step, transcript_view, ctx);
    let mut lines = Vec::new();
    for (key, value) in &fields {
        let text = value.iter().map(|s| s.content.as_ref()).collect::<String>();
        lines.push(agent_field_line(key, text, muted, default));
        if *key == "Context" {
            if let Some((tokens, window)) = context_bar {
                lines.push(Line::styled(
                    format!("        {}", bar(tokens, window, 20)),
                    dim,
                ));
            }
        }
    }
    // The tail's own row budget (issue #703's rule 3): whatever is
    // left of the caller's own pane height once the fields above
    // have taken their share -- newest calls kept, oldest dropped
    // first, with a leading `…` whenever either the read window or
    // this budget cut the list short. `None` (every unit test but
    // the PTY one, which has no real pane to fit into) keeps today's
    // unbounded reading of the whole tail.
    let tail_budget = max_lines.unwrap_or(usize::MAX).saturating_sub(lines.len());
    lines.extend(agent_transcript_tail_lines(
        step,
        transcript_view,
        ctx,
        now,
        tail_budget,
        None,
    ));
    lines
}

/// The Selected pane's Agent block for the only running call: the rows
/// the Flow has under it when it isn't selected, then the fields those
/// don't cover.
fn lone_agent_block_lines(
    agent: &oscilloscope_core::track::LoneAgent,
    step: &oscilloscope_core::screens::FocusedStep,
    transcript_view: Option<&oscilloscope_core::transcript::TranscriptView>,
    ctx: &DrawCtx,
) -> Vec<Line<'static>> {
    let muted = Style::default().fg(ctx.theme.fg_muted);
    let mut lines = crate::flow_track::lone_agent_lines(agent, ctx.zone, ctx.theme);
    let (fields, context_window) = agent_detail_fields(step, transcript_view, ctx);
    for (key, value) in fields {
        let above = match key {
            "Turn" | "Tool" | "Tools" | "Said" => true,
            "Context" => context_window.is_none(),
            _ => false,
        };
        if above {
            continue;
        }
        let mut spans = vec![Span::styled(format!("{:<9}", key.to_lowercase()), muted)];
        spans.extend(value);
        lines.push(Line::from(spans));
    }
    lines
}

/// [`agent_block_lines`]'s own field pairs (issue #703's rule 3:
/// Asked, Turn, Tool, Tools, Context, Files, Tests, Said, Cost, each
/// left out whenever the engine didn't report it), extracted so
/// issue #716's merged detail-pane renderer
/// (`tape_normal_detail_lines`/`focused_step_full_lines`) can lay
/// them out in the very same right-aligned column as Status/Type/
/// Tokens/Share, rather than `agent_field_line`'s own fixed eight-
/// cell column -- the one further value a Context field carries,
/// its own usage bar, is returned alongside rather than folded into
/// the pairs themselves, since it is a second line under the field,
/// not a second field of its own.
fn agent_detail_fields(
    step: &oscilloscope_core::screens::FocusedStep,
    transcript_view: Option<&oscilloscope_core::transcript::TranscriptView>,
    ctx: &DrawCtx,
) -> (DetailFields, Option<(u64, u64)>) {
    use oscilloscope_core::format::{format_duration, format_tokens_k};
    use oscilloscope_core::screens::FocusDetail;
    let FocusDetail::Agent {
        asked,
        live,
        current_tool_elapsed_s,
        raw_turns,
        raw_tool_calls,
        raw_tool_counts,
        raw_files_changed,
        raw_lines_added,
        raw_lines_removed,
        raw_context_tokens,
        raw_context_window,
        ..
    } = &step.detail
    else {
        return (Vec::new(), None);
    };
    let default = Style::default().fg(ctx.theme.text);
    let mut fields: DetailFields = Vec::new();

    if let Some(asked) = asked {
        fields.push(("Asked", vec![Span::styled(asked.clone(), default)]));
    }

    let turn_text = match live.as_deref() {
        Some(live) => {
            let mut text = if live.phase.as_deref() == Some("repair") {
                "repair".to_string()
            } else {
                live.turns.map(|t| t.to_string()).unwrap_or_default()
            };
            if let Some(attempt) = live.attempt.filter(|&a| a > 1) {
                if !text.is_empty() {
                    text.push_str(" · ");
                }
                text.push_str(&format!("attempt {attempt}"));
            }
            (!text.is_empty()).then_some(text)
        }
        None => raw_turns.map(|t| t.to_string()),
    };
    if let Some(turn_text) = turn_text {
        fields.push(("Turn", vec![Span::styled(turn_text, default)]));
    }

    if let Some(current) = live.as_deref().and_then(|l| l.current_tool.as_ref()) {
        let text = match current_tool_elapsed_s {
            Some(elapsed) => format!("{} · {}", current.name, format_duration(*elapsed)),
            None => current.name.clone(),
        };
        fields.push(("Tool", vec![Span::styled(text, default)]));
    }

    let tool_counts_text = match live.as_deref() {
        Some(live) if !live.tools.is_empty() => Some(&live.tools),
        Some(_) => None,
        None if !raw_tool_counts.is_empty() => Some(raw_tool_counts),
        None => None,
    }
    .map(|tools| {
        tools
            .iter()
            .map(|(name, usage)| format!("{name} ×{}", usage.calls))
            .collect::<Vec<_>>()
            .join(" · ")
    })
    .or_else(|| {
        // `raw_tool_calls` is the only figure left once a finished
        // session made calls but kept no per-name breakdown at all.
        (live.is_none() && raw_tool_counts.is_empty())
            .then(|| raw_tool_calls.map(|n| format!("{n} calls")))
            .flatten()
    });
    if let Some(tools) = tool_counts_text {
        fields.push(("Tools", vec![Span::styled(tools, default)]));
    }

    let (context_tokens, context_window) = match live.as_deref() {
        Some(live) => (live.context_tokens, live.context_window),
        None => (*raw_context_tokens, *raw_context_window),
    };
    let mut context_bar = None;
    if let Some(tokens) = context_tokens {
        let value = match context_window {
            Some(window) => format!("{}/{}", format_tokens_k(tokens), format_tokens_k(window)),
            None => format_tokens_k(tokens),
        };
        fields.push(("Context", vec![Span::styled(value, default)]));
        if let Some(window) = context_window {
            context_bar = Some((tokens, window));
        }
    }

    let (files_changed, lines_added, lines_removed) = match live.as_deref() {
        Some(live) => (live.files_changed, live.lines_added, live.lines_removed),
        None => (*raw_files_changed, *raw_lines_added, *raw_lines_removed),
    };
    if files_changed.is_some() || lines_added.is_some() || lines_removed.is_some() {
        let mut text = files_changed
            .map(|files| format!("{files} changed"))
            .unwrap_or_default();
        if lines_added.is_some() || lines_removed.is_some() {
            if !text.is_empty() {
                text.push_str(" · ");
            }
            // Never a bogus `−0` for whichever side the engine
            // didn't report.
            let mut sides = Vec::new();
            if let Some(added) = lines_added {
                sides.push(format!("+{added}"));
            }
            if let Some(removed) = lines_removed {
                sides.push(format!("−{removed}"));
            }
            text.push_str(&sides.join(" "));
        }
        fields.push(("Files", vec![Span::styled(text, default)]));
    }

    if let Some(tests) = transcript_view.and_then(|v| v.tests) {
        use oscilloscope_core::transcript::TestOutcome;
        let text = match tests {
            TestOutcome::Running => "running".to_string(),
            TestOutcome::Ok => "✓".to_string(),
            TestOutcome::Failed => "✗".to_string(),
        };
        fields.push(("Tests", vec![Span::styled(text, default)]));
    }

    if let Some(said) = transcript_view.and_then(|v| v.last_reply.as_deref()) {
        fields.push(("Said", vec![Span::styled(said.to_string(), default)]));
    }

    let cost = match live.as_deref() {
        Some(live) => live.cost_usd,
        None => step.cost_usd,
    };
    if let Some(cost) = cost {
        let running = oscilloscope_core::track::is_live(step.status.kind);
        let cost = oscilloscope_core::format::format_cost(cost, running);
        fields.push(("Cost", vec![Span::styled(cost, default)]));
    }

    (fields, context_bar)
}

/// The calls a session made: those read, unless its transcript was
/// read only from the middle on. `None` when nothing counted them then.
fn session_calls(
    view: Option<&oscilloscope_core::transcript::TranscriptView>,
    live: Option<&oscilloscope_core::model::AgentLive>,
    raw_tool_calls: Option<u64>,
) -> Option<u64> {
    oscilloscope_core::transcript::session_call_count(
        view.map_or(0, |v| v.calls.len()),
        view.is_some_and(|v| v.truncated),
        live.and_then(|l| l.tool_calls).or(raw_tool_calls),
    )
}

/// The Transcript section's own title.
fn transcript_section_title(
    view: Option<&oscilloscope_core::transcript::TranscriptView>,
    live: &Option<Box<oscilloscope_core::model::AgentLive>>,
    raw_tool_calls: Option<u64>,
) -> String {
    let read = view.map_or(0, |v| v.calls.len());
    match session_calls(view, live.as_deref(), raw_tool_calls) {
        Some(1) => "Transcript · 1 call".to_string(),
        Some(calls) => format!("Transcript · {calls} calls"),
        None if read == 1 => "Transcript · last 1 call".to_string(),
        None => format!("Transcript · last {read} calls"),
    }
}

/// [`agent_block_lines`]'s own transcript tail (issue #703's rule 3),
/// extracted so issue #716's merged detail-pane renderer can append
/// it after its own aligned fields, unchanged -- newest calls kept,
/// oldest dropped first within `tail_budget`, under a row counting the
/// earlier ones (`… 77 earlier calls`, or `…` when their number isn't
/// known) whenever the read window or the budget cut the list short.
fn agent_transcript_tail_lines(
    step: &oscilloscope_core::screens::FocusedStep,
    transcript_view: Option<&oscilloscope_core::transcript::TranscriptView>,
    ctx: &DrawCtx,
    now: &str,
    tail_budget: usize,
    // Issue #716: the detail pane's own width, for wrapping a long
    // call's own command rather than cutting it at the pane's edge
    // and for the padded fill every other line there gets --
    // `None` for the Flow's own narrower Selected pane, which never
    // wraps or pads any of its own lines either.
    detail_width: Option<usize>,
) -> Vec<Line<'static>> {
    use oscilloscope_core::format::format_duration;
    let dim = Style::default().fg(ctx.theme.dim);
    let default = Style::default().fg(ctx.theme.text);
    let push_line = |lines: &mut Vec<Line<'static>>, text: String, style: Style| match detail_width
    {
        Some(width) => {
            for line in tape_word_wrap(&text, width.saturating_sub(1)) {
                lines.push(tape_detail_line(vec![Span::styled(line, style)], width));
            }
        }
        None => lines.push(Line::styled(text, style)),
    };
    let mut lines = Vec::new();
    let Some(view) = transcript_view.filter(|v| !v.calls.is_empty()) else {
        return lines;
    };
    if tail_budget == 0 {
        return lines;
    }
    lines.push(Line::from(""));
    let mut calls: Vec<Vec<Line<'static>>> = Vec::new();
    for call in &view.calls {
        let mut lines = Vec::new();
        let clock = call
            .start_t
            .as_deref()
            .and_then(|t| oscilloscope_core::format::format_clock_time(t, ctx.zone))
            .map(|c| format!("{c} "))
            .unwrap_or_default();
        let mut text = format!("{clock}› {}", call.tool);
        if let Some(target) = &call.target {
            text.push(' ');
            text.push_str(target);
        }
        match call.ok {
            Some(true) => {
                text.push_str(" ✓");
                if let Some(ms) = call.ms {
                    text.push_str(&format!(" {}", format_duration(ms as f64 / 1000.0)));
                }
            }
            Some(false) => {
                text.push_str(" ✗");
                if let Some(ms) = call.ms {
                    text.push_str(&format!(" {}", format_duration(ms as f64 / 1000.0)));
                }
            }
            // Issue #647: a stopped session's own transcript can end
            // mid-call, with no later `tool_start` to ever mark it
            // `call.stopped` -- the step's own status (not running
            // any more) is enough on its own to call this
            // unfinished, not still running.
            None if call.stopped
                || !matches!(
                    step.status.kind,
                    oscilloscope_core::model::StatusKind::Running
                        | oscilloscope_core::model::StatusKind::LikelyRunning
                        | oscilloscope_core::model::StatusKind::RunningOrQueued
                ) =>
            {
                text.push_str(" stopped")
            }
            None => match call
                .start_t
                .as_deref()
                .and_then(|t| oscilloscope_core::observe::duration_seconds(t, now))
            {
                Some(elapsed) => text.push_str(&format!(" running {}", format_duration(elapsed))),
                None => text.push_str(" running"),
            },
        }
        if call.lines_added.is_some() || call.lines_removed.is_some() {
            text.push_str(&format!(
                " +{} −{}",
                call.lines_added.unwrap_or(0),
                call.lines_removed.unwrap_or(0)
            ));
        }
        push_line(&mut lines, text, default);
        calls.push(lines);
    }
    let budget = tail_budget - 1;
    let mut rows: usize = calls.iter().map(Vec::len).sum();
    let mut first = 0;
    while first < calls.len() && rows + usize::from(view.truncated || first > 0) > budget {
        rows -= calls[first].len();
        first += 1;
    }
    if (view.truncated || first > 0) && budget > 0 {
        let (live, made) = match &step.detail {
            oscilloscope_core::screens::FocusDetail::Agent {
                live,
                raw_tool_calls,
                ..
            } => (live.as_deref(), *raw_tool_calls),
            _ => (None, None),
        };
        let shown = (calls.len() - first) as u64;
        let earlier = session_calls(Some(view), live, made).map(|calls| calls - shown);
        let earlier = oscilloscope_core::transcript::earlier_calls_text(earlier);
        push_line(&mut lines, earlier, dim);
    }
    lines.extend(calls.into_iter().skip(first).flatten());
    lines
}

/// A bar of filled block characters, `value`'s own share of `max`
/// (issue #527's "scaled to the larger of the two") — `max == 0`
/// draws an empty bar rather than dividing by zero. Shared by the
/// overview's own time card (`draw_time_card`) and, previously,
/// screen 2's token bar.
fn bar(value: u64, max: u64, width: usize) -> String {
    if max == 0 || width == 0 {
        return String::new();
    }
    let filled = ((value as f64 / max as f64) * width as f64).round() as usize;
    "█".repeat(filled.min(width))
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    let x = area.x + (area.width.saturating_sub(width)) / 2;
    let y = area.y + (area.height.saturating_sub(height)) / 2;
    Rect::new(x, y, width, height)
}

/// `Clear` resets the popup's own area to the terminal's
/// bare default (no background, no foreground) — a named theme's own
/// base fill (`draw`'s own `Block` at the top of this file) never
/// reaches back over a popup drawn on top of it, so every overlay
/// repaints its own area with the theme's `background`/`text` right
/// after clearing it, the same pair `draw`'s own base fill sets.
fn draw_overlay(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    text: Vec<Line<'static>>,
    w: u16,
    h: u16,
    ctx: &DrawCtx,
) {
    draw_overlay_at(frame, centered(area, w, h), title, text, ctx);
}

/// [`draw_overlay`]'s own body, at an already-placed `popup` rather
/// than one it centres itself -- the Tape's own Help (issue #678's
/// §4/§5: a fixed 72×18 at `2,5`, not centred in the frame the way
/// every other dialog's own popup still is).
fn draw_overlay_at(
    frame: &mut Frame,
    popup: Rect,
    title: &str,
    text: Vec<Line<'static>>,
    ctx: &DrawCtx,
) {
    frame.render_widget(Clear, popup);
    if let Some(bg) = ctx.theme.background {
        frame.render_widget(
            Block::default().style(Style::default().bg(bg).fg(ctx.theme.text)),
            popup,
        );
    }
    let paragraph = Paragraph::new(text)
        .wrap(Wrap { trim: false })
        .alignment(Alignment::Left)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_set(ratatui::symbols::border::ROUNDED)
                .title(title),
        );
    frame.render_widget(paragraph, popup);
}

// Every line here fits inside `HELP_OVERLAY_WIDTH`'s own interior
// with no wrapping, and there are few enough of them that `draw_
// dialog_overlay`'s own `HELP_TEXT.len() + 2` height still fits a
// bare 80×24 terminal (`centered` clamps a taller popup to the
// screen's own height, which used to cut "press any key to close"
// off the bottom there).

/// §4/§5's own 72-wide overlay (`the_tapes_help_overlay_*` below):
/// fixed width, but tall enough -- when the terminal has the room --
/// to carry every key and the Key together on one page; otherwise it
/// falls back to its own fixed 18-row height, paged between Keys and
/// Key with `←→` (issue #738).
pub(crate) const HELP_OVERLAY_WIDTH: u16 = 72;
pub(crate) const HELP_OVERLAY_HEIGHT: u16 = 18;

/// One cell of a help row: one or more differently styled runs of
/// text, concatenated -- a plain keyboard key or meaning is always
/// one run; a glyph legend's own symbol or deviation figure can be
/// more than one, each in its own real colour (issue #738's own
/// rule that a key reads in the same style its screen draws it,
/// never a generic muted placeholder).
pub(crate) type HelpCell = Vec<(String, Style)>;

pub(crate) fn help_cell(text: &str, style: Style) -> HelpCell {
    vec![(text.to_string(), style)]
}

fn help_cell_len(cell: &HelpCell) -> usize {
    cell.iter().map(|(t, _)| t.chars().count()).sum()
}

fn help_cell_is_blank(cell: &HelpCell) -> bool {
    help_cell_len(cell) == 0
}

fn help_cell_spans(cell: &HelpCell, width: usize) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = cell
        .iter()
        .map(|(t, s)| Span::styled(t.clone(), *s))
        .collect();
    // At least one trailing space always separates this cell from
    // whatever draws next, even when its own text already fills (or
    // overruns) its column -- a label as wide as its column never
    // runs straight into the next one's own text again (issue #738).
    let pad = width.saturating_sub(help_cell_len(cell)).max(1);
    let pad_style = cell.last().map(|(_, s)| *s).unwrap_or_default();
    spans.push(Span::styled(" ".repeat(pad), pad_style));
    spans
}

/// Below this content width, a row's own two key:meaning pairs no
/// longer fit side by side -- each stacks onto its own line instead,
/// so a meaning is never cut for width (issue #738).
const HELP_NARROW_WIDTH: u16 = 69;

/// One row of a screen's own key/glyph legend (§4's own `Help ·
/// Tape`): two key:meaning pairs side by side at `(7, 28, 8, 26)`
/// columns, one stacked per line below [`HELP_NARROW_WIDTH`] --
/// §6's own "a key in a key bar has a designed effect, and the Help
/// overlay lists exactly the key bars' keys", never a leftover key
/// from an older draft of this same screen, or one some *other*
/// screen's own key bar still has.
#[allow(clippy::too_many_arguments)]
const HELP_KEY1_WIDTH: usize = 7;
const HELP_DESC1_WIDTH: usize = 28;
const HELP_KEY2_WIDTH: usize = 8;
const HELP_DESC2_WIDTH: usize = 26;

pub(crate) fn help_row(
    key1: HelpCell,
    desc1: HelpCell,
    key2: HelpCell,
    desc2: HelpCell,
    width: u16,
) -> Vec<Line<'static>> {
    let has_second = !help_cell_is_blank(&key2) || !help_cell_is_blank(&desc2);
    // issue #738's layout rule: a pair that doesn't fit its own
    // column -- not just an overlay narrower than both columns
    // together -- gets a full-width line of its own, and so does
    // the other pair of that row, so the right column never shifts
    // and nothing is ever cut at the border.
    let fits_inline = width >= HELP_NARROW_WIDTH
        && help_cell_len(&key1) < HELP_KEY1_WIDTH
        && help_cell_len(&desc1) < HELP_DESC1_WIDTH
        && (!has_second
            || (help_cell_len(&key2) < HELP_KEY2_WIDTH
                && help_cell_len(&desc2) < HELP_DESC2_WIDTH));
    if fits_inline {
        let mut spans = help_cell_spans(&key1, HELP_KEY1_WIDTH);
        spans.extend(help_cell_spans(&desc1, HELP_DESC1_WIDTH));
        if has_second {
            spans.extend(help_cell_spans(&key2, HELP_KEY2_WIDTH));
            spans.extend(help_cell_spans(&desc2, HELP_DESC2_WIDTH));
        }
        vec![Line::from(spans)]
    } else {
        let mut lines = vec![Line::from(
            help_cell_spans(&key1, HELP_KEY1_WIDTH)
                .into_iter()
                .chain(desc1.iter().map(|(t, s)| Span::styled(t.clone(), *s)))
                .collect::<Vec<_>>(),
        )];
        if has_second {
            lines.push(Line::from(
                help_cell_spans(&key2, HELP_KEY1_WIDTH)
                    .into_iter()
                    .chain(desc2.iter().map(|(t, s)| Span::styled(t.clone(), *s)))
                    .collect::<Vec<_>>(),
            ));
        }
        lines
    }
}

/// A plain keyboard-key row: both keys in `fg.muted`, both meanings
/// in `fg.default` -- the shortcut lists every screen's own Keys
/// page shares.
pub(crate) fn tape_help_row(
    key1: &str,
    desc1: &str,
    key2: &str,
    desc2: &str,
    ctx: &DrawCtx,
    width: u16,
) -> Vec<Line<'static>> {
    let muted = Style::default().fg(ctx.theme.fg_muted);
    let default = Style::default().fg(ctx.theme.text);
    help_row(
        help_cell(key1, muted),
        help_cell(desc1, default),
        help_cell(key2, muted),
        help_cell(desc2, default),
        width,
    )
}

/// The close row at the bottom of a screen's own Help -- `other_page`
/// names the overlay's other page, `None` for a screen whose Keys
/// and Key both fit one page together, so there is nothing else to
/// switch to.
fn tape_help_close_row(ctx: &DrawCtx, other_page: Option<&str>) -> Line<'static> {
    let key_style = Style::default()
        .fg(ctx.theme.keyhint_key)
        .add_modifier(Modifier::BOLD);
    let desc_style = Style::default().fg(ctx.theme.keyhint_desc);
    let mut spans = vec![
        Span::styled("esc ", key_style),
        Span::styled(format!("{:<7}", "Close"), desc_style),
        Span::styled("? ", key_style),
        Span::styled(format!("{:<10}", "Close"), desc_style),
    ];
    if let Some(other_page) = other_page {
        spans.push(Span::styled("← → ", key_style));
        spans.push(Span::styled(other_page.to_string(), desc_style));
    }
    Line::from(spans)
}

/// Which page `help_page` (a free-running counter, issue #738: `←`/
/// `→` move it without knowing yet how many pages a screen's own
/// Help needs at its current size) actually lands on once there are
/// `page_count` of them -- always in range, however far `help_page`
/// has wrapped.
fn help_page_index(help_page: i64, page_count: usize) -> usize {
    if page_count == 0 {
        return 0;
    }
    help_page.rem_euclid(page_count as i64) as usize
}

/// The close row's own wording for page `index` of `count` (issue
/// #738): nothing to switch to on the one page a screen whose Keys
/// and Key both fit together draws; the other page's name on
/// exactly two (always `Keys` then `Key`, [`help_pages`]'s own
/// order); `page N of M` once a screen's own Key or Keys needed more
/// than one page on its own to fit a small enough terminal.
fn help_close_row_for(ctx: &DrawCtx, index: usize, count: usize) -> Line<'static> {
    let other_page = match count {
        0 | 1 => None,
        2 => Some(if index == 0 {
            "Key".to_string()
        } else {
            "Keys".to_string()
        }),
        _ => Some(format!("page {} of {count}", index + 1)),
    };
    tape_help_close_row(ctx, other_page.as_deref())
}

/// The Help popup's own interior room for content, not counting its
/// two borders or its own close row -- every screen's own paging
/// (issue #738) sizes its popup, and splits onto this many pages, by
/// this, so the close row -- the only hint a second page exists --
/// is never cut, down to a bare 60×24 terminal.
fn help_available_rows(area_height: u16, popup_y_offset: u16) -> usize {
    area_height
        .saturating_sub(popup_y_offset)
        .saturating_sub(2) // the popup's own top/bottom border
        .saturating_sub(1) // the close row
        as usize
}

/// Packs complete rows (never a key:meaning pair split across a
/// page break) onto as few pages as fit within `capacity` lines
/// each (issue #738) -- a row wider than `capacity` on its own
/// still gets a page to itself rather than being dropped.
fn paginate_help_blocks(blocks: &[Vec<Line<'static>>], capacity: usize) -> Vec<Vec<Line<'static>>> {
    let capacity = capacity.max(1);
    let mut pages: Vec<Vec<Line<'static>>> = Vec::new();
    let mut current: Vec<Line<'static>> = Vec::new();
    for block in blocks {
        if !current.is_empty() && current.len() + block.len() > capacity {
            pages.push(std::mem::take(&mut current));
        }
        current.extend(block.iter().cloned());
    }
    pages.push(current);
    pages
}

/// The "Key" section header: a blank separator then the label, both
/// glued to the first row beneath them so a page never ends with
/// the header alone and nothing of its own below it.
fn help_key_header(ctx: &DrawCtx) -> Line<'static> {
    Line::from(Span::styled("Key", Style::default().fg(ctx.theme.fg_muted)))
}

/// Lays a screen's own Keys rows and Key rows across as many pages
/// as the popup's own interior (`capacity`) needs (issue #738): both
/// groups merge onto a single page, sized to their combined content,
/// when together they fit; otherwise each pages on its own, Keys
/// first (`?`'s own default page) then Key -- the same order the
/// merged page reads in.
fn help_pages(
    keys_blocks: Vec<Vec<Line<'static>>>,
    key_header: Line<'static>,
    key_blocks: Vec<Vec<Line<'static>>>,
    capacity: usize,
) -> Vec<Vec<Line<'static>>> {
    let mut headed_key_blocks: Vec<Vec<Line<'static>>> = Vec::new();
    let mut key_rows = key_blocks.into_iter();
    if let Some(first) = key_rows.next() {
        let mut glued = vec![Line::from(""), key_header];
        glued.extend(first);
        headed_key_blocks.push(glued);
    }
    headed_key_blocks.extend(key_rows);

    let keys_pages = paginate_help_blocks(&keys_blocks, capacity);
    let key_pages = paginate_help_blocks(&headed_key_blocks, capacity);
    if let ([keys_only], [key_only]) = (keys_pages.as_slice(), key_pages.as_slice()) {
        if keys_only.len() + key_only.len() <= capacity {
            let mut merged = keys_only.clone();
            merged.extend(key_only.clone());
            return vec![merged];
        }
    }
    let mut pages = keys_pages;
    pages.extend(key_pages);
    pages
}

/// Draws one screen's own paged Help overlay (issue #738): the popup
/// sizes to the current page's own content, capped at the screen,
/// and the close row names whichever page(s) a shorter terminal
/// split this screen's Keys/Key onto.
fn draw_paged_help(
    frame: &mut Frame,
    area: Rect,
    ctx: &DrawCtx,
    screen_title: &str,
    pages: Vec<Vec<Line<'static>>>,
    help_page: i64,
) {
    let page_count = pages.len();
    let index = help_page_index(help_page, page_count);
    let mut lines = pages.into_iter().nth(index).unwrap_or_default();
    lines.push(help_close_row_for(ctx, index, page_count));
    let title = match page_count {
        2 if index == 0 => format!("{screen_title} · Keys"),
        2 => format!("{screen_title} · Key"),
        _ => screen_title.to_string(),
    };
    let popup_width = HELP_OVERLAY_WIDTH.min(area.width.saturating_sub(2));
    let popup_height = (lines.len() as u16 + 2).min(area.height.saturating_sub(5));
    let popup = Rect {
        x: area.x + 2,
        y: area.y + 5,
        width: popup_width,
        height: popup_height,
    };
    frame.render_widget(Clear, popup);
    let border = ctx.theme.border_focused;
    frame.render_widget(
        Block::default().style(Style::default().bg(ctx.theme.bg_surface)),
        popup,
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .border_set(ratatui::symbols::border::ROUNDED)
        .title(tape_block_title(&title, border, ctx))
        .border_style(Style::default().fg(border).bg(ctx.theme.bg_surface));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    fill_border_rows(frame, inner, border);
    let content_area = Rect {
        x: inner.x + 1,
        y: inner.y,
        width: inner.width.saturating_sub(1),
        height: inner.height,
    };
    let paragraph = Paragraph::new(lines).style(Style::default().bg(ctx.theme.bg_surface));
    frame.render_widget(paragraph, content_area);
}

/// §4's own Tape keys, plus the globals every key bar shares
/// (`f`/`m`, folded into the `T` row since the overlay's own close
/// row already covers `esc`) -- never the close row itself, added
/// by whichever caller below actually lays out the page(s).
fn tape_help_keys_rows(ctx: &DrawCtx, is_watch: bool, width: u16) -> Vec<Vec<Line<'static>>> {
    const ROWS: &[(&str, &str, &str, &str)] = &[
        ("↑ ↓", "select a row", "j k", "same as ↑ ↓"),
        ("PgUp PgDn", "move a page", "Home End", "first · last row"),
        (
            "g G",
            "same as Home · End",
            "0 1 2 3",
            "Tape Signal Flow Store",
        ),
        ("enter", "open the step", "tab", "focus the detail pane"),
        ("p", "previews on or off", "t", "tokens: units or vs usual"),
        ("/", "filter rows", "e", "errors only"),
        ("T", "colour theme", "f m", "follow Now · unfold meta"),
    ];
    let mut blocks: Vec<Vec<Line<'static>>> = ROWS
        .iter()
        .map(|(k1, d1, k2, d2)| tape_help_row(k1, d1, k2, d2, ctx, width))
        .collect();
    blocks.push(if is_watch {
        tape_help_row(
            "q",
            "quit at once",
            "c",
            "inert · launched only",
            ctx,
            width,
        )
    } else {
        tape_help_row(
            "q",
            "quit · confirms if running",
            "c",
            "cancel · confirms",
            ctx,
            width,
        )
    });
    blocks
}

/// "median of N past runs", or just "median of past runs" with no
/// history yet to measure -- `median of 0 past runs` read like
/// there was a number worth noticing (issue #738). `None` reads as
/// the design's own assumed floor ([`oscilloscope_core::history::
/// P50_MIN_RUNS`]), same as always.
fn tape_usual_runs_text(history_runs: Option<usize>) -> String {
    match history_runs.unwrap_or(oscilloscope_core::history::P50_MIN_RUNS) {
        0 => "median of past runs".to_string(),
        n => format!("median of {n} past runs"),
    }
}

/// §3.7's shared glyphs the Tape actually draws, each styled the way
/// [`tape_glyph_style`]/[`tape_deviation_style`] really paint it
/// (issue #738), plus the Tape's own additions (the Now band, a
/// loop line's slots/queue, breadcrumbs and preview lines, folded
/// steps, the Totals row's own sent/received arrows and `≥`) -- never `❯` (Runs' and the
/// Combined Signal's own row cursor; the Tape highlights a row's own
/// background instead) or `┃` (the Signal's own Now sweep).
fn tape_help_key_rows(
    ctx: &DrawCtx,
    history_runs: Option<usize>,
    width: u16,
) -> Vec<Vec<Line<'static>>> {
    use oscilloscope_core::render::RowKind;
    let theme = ctx.theme;
    let default = Style::default().fg(theme.text);
    let muted = Style::default().fg(theme.fg_muted);
    let done = tape_glyph_style(RowKind::Prompt, StatusKind::Done, theme);
    let failed = tape_glyph_style(RowKind::Prompt, StatusKind::Failed, theme);
    let handled = tape_glyph_style(RowKind::Prompt, StatusKind::FailedHandled, theme);
    let running = tape_glyph_style(RowKind::Prompt, StatusKind::Running, theme);
    let ahead = tape_glyph_style(RowKind::Prompt, StatusKind::Pending, theme);
    let decision = tape_glyph_style(RowKind::If, StatusKind::Done, theme);
    let loop_style = tape_glyph_style(RowKind::Loop, StatusKind::Done, theme);
    let above_usual = tape_deviation_style(25.0, theme);
    let far_above_usual = tape_deviation_style(50.0, theme);
    let below_usual = tape_deviation_style(-25.0, theme);
    let now_style = Style::default()
        .fg(theme.accent_primary)
        .add_modifier(Modifier::BOLD);
    // The same colour [`tape_deviation_style`] gives a figure above
    // usual, without its own bold -- the `t` view's own tick draws
    // this fill with colour alone (issue #738).
    vec![
        help_row(
            vec![
                ("✓".into(), done),
                (" ".into(), default),
                ("✗".into(), failed),
            ],
            help_cell("done · failed", default),
            vec![
                ("●".into(), running),
                (" ".into(), default),
                ("·".into(), ahead),
            ],
            help_cell("running · ahead, queued", default),
            width,
        ),
        help_row(
            vec![
                ("◆".into(), decision),
                (" ".into(), default),
                ("⟳".into(), loop_style),
            ],
            help_cell("decision · loop", default),
            vec![
                ("▸".into(), muted),
                (" ".into(), default),
                ("◌".into(), muted),
            ],
            help_cell("report · starting", default),
            width,
        ),
        help_row(
            help_cell("✗", handled),
            help_cell("a handled failure", default),
            help_cell("-25%", below_usual),
            help_cell("below usual", default),
            width,
        ),
        help_row(
            help_cell("›", muted),
            help_cell("path separator, dim parents", default),
            help_cell("› preview", muted),
            help_cell("shown under a finished step, toggled with p", default),
            width,
        ),
        help_row(
            help_cell("━━ Now", now_style),
            help_cell("now band: clock · elapsed", default),
            help_cell("+ 3 more", muted),
            help_cell("steps folded: enter opens", default),
            width,
        ),
        help_row(
            help_cell("slots", muted),
            help_cell("N of N Slots Busy at once", default),
            help_cell("queued", muted),
            help_cell("passes waiting to run", default),
            width,
        ),
        help_row(
            help_cell("usual", muted),
            help_cell(&tape_usual_runs_text(history_runs), default),
            vec![
                ("+25%".into(), above_usual),
                (" ".into(), default),
                ("+50%".into(), far_above_usual),
            ],
            help_cell("above usual: amber · red", default),
            width,
        ),
        help_row(
            help_cell("↑ ↓", default),
            help_cell("Totals: sent · received", default),
            help_cell("≈ ≥", default),
            help_cell("estimated · at least", default),
            width,
        ),
    ]
}

/// §4's own Signal keys, plus the globals every screen's key bar
/// shares -- the only keys Signal's own key bar advertises, so the
/// only ones its own Help lists. `is_watch` (issue #698's own §4:
/// `q`/`c` behave differently on a watch, which owns no process of
/// its own to confirm quitting or ever cancel) swaps the two rows
/// that otherwise describe a run `osi` launched itself.
/// The Signal's own loop-station style (issue #738): the same
/// `accent.primary` bold the Signal's own trace draws a loop
/// station's glyph and label in, not [`tape_glyph_style`]'s own
/// `accent.secondary`, which is the Tape's and Flow's.
fn signal_loop_style(theme: &Theme) -> Style {
    Style::default()
        .fg(theme.accent_primary)
        .add_modifier(Modifier::BOLD)
}

fn signal_help_keys_rows(ctx: &DrawCtx, is_watch: bool, width: u16) -> Vec<Vec<Line<'static>>> {
    const ROWS: &[(&str, &str, &str, &str)] = &[
        (
            "↑ ↓",
            "select a phase or a lane",
            "enter",
            "fold a phase · open a step",
        ),
        ("tab", "Biggest Calls · back", "← →", "cursor on the chart"),
        ("+ -", "zoom the chart", "Home", "cursor to the run's start"),
        (
            "n End",
            "back to now, and follow",
            "f",
            "follow the running phase",
        ),
        ("0 1 2 3", "Tape Signal Flow Store", "?", "this help"),
    ];
    const QUIT_ROWS: &[(&str, &str, &str, &str)] = &[
        ("esc", "close · back", "q", "quit · confirms if running"),
        ("c", "cancel · confirms", "T", "colour theme"),
    ];
    const WATCH_QUIT_ROWS: &[(&str, &str, &str, &str)] = &[
        ("esc", "close · back", "q", "quit at once"),
        ("c", "inert · launched only", "T", "colour theme"),
    ];
    let quit_rows: &[(&str, &str, &str, &str)] = if is_watch { WATCH_QUIT_ROWS } else { QUIT_ROWS };
    ROWS.iter()
        .chain(quit_rows.iter())
        .map(|(k1, d1, k2, d2)| tape_help_row(k1, d1, k2, d2, ctx, width))
        .collect()
}

/// The symbols of the Signal, each in the style it is drawn in: the
/// chart, the phases under it, the ledger's bars, glyphs and
/// deviations, and what the status line and the Totals row add.
fn signal_help_key_rows(ctx: &DrawCtx, width: u16) -> Vec<Vec<Line<'static>>> {
    use oscilloscope_core::render::RowKind;
    let theme = ctx.theme;
    let default = Style::default().fg(theme.text);
    let muted = Style::default().fg(theme.fg_muted);
    let dim = Style::default().fg(theme.dim);
    let accent = Style::default().fg(theme.accent_primary);
    let bold = accent.add_modifier(Modifier::BOLD);
    let done = tape_glyph_style(RowKind::Prompt, StatusKind::Done, theme);
    let failed = tape_glyph_style(RowKind::Prompt, StatusKind::Failed, theme);
    let running = tape_glyph_style(RowKind::Prompt, StatusKind::Running, theme);
    let decision = tape_glyph_style(RowKind::If, StatusKind::Done, theme);
    let above_usual = tape_deviation_style(25.0, theme);
    let far_above_usual = tape_deviation_style(50.0, theme);
    let below_usual = tape_deviation_style(-25.0, theme);
    let space = || (" ".into(), default);
    vec![
        help_row(
            help_cell("▁▂▃▄▅▆▇█", bold),
            help_cell("new input per minute", default),
            help_cell("░", muted),
            help_cell("input read again from cache", default),
            width,
        ),
        help_row(
            help_cell("┬", dim),
            help_cell("a tick of the time axis", default),
            help_cell("┃", bold),
            help_cell("now, or the cursor", default),
            width,
        ),
        help_row(
            help_cell("├ ┤ │", muted),
            help_cell("a phase's time, under the chart", default),
            help_cell("❯", bold),
            help_cell("the selected row", default),
            width,
        ),
        help_row(
            help_cell("▰", accent),
            help_cell("tokens used", default),
            help_cell("▱", muted),
            help_cell("still to come, by earlier runs", default),
            width,
        ),
        help_row(
            help_cell("╠═ ║ ╚═", muted),
            help_cell("the lanes and steps of a phase", default),
            help_cell("—", dim),
            help_cell("no tokens", default),
            width,
        ),
        help_row(
            vec![("✓".into(), done), space(), ("✗".into(), failed)],
            help_cell("done · failed", default),
            vec![("●".into(), running), space(), ("·".into(), dim)],
            help_cell("running · ahead", default),
            width,
        ),
        help_row(
            help_cell("~", default),
            help_cell("the usual of earlier runs", default),
            help_cell("≥", default),
            help_cell("a part has no price yet", default),
            width,
        ),
        help_row(
            help_cell("-%", below_usual),
            help_cell("below usual: accent colour", default),
            vec![
                ("+25%".into(), above_usual),
                space(),
                ("+50%".into(), far_above_usual),
            ],
            help_cell("amber · red, above usual", default),
            width,
        ),
        help_row(
            help_cell("↑ ↓", default),
            help_cell("Totals: tokens sent · received", default),
            help_cell("≈", default),
            help_cell("a part is estimated", default),
            width,
        ),
        help_row(
            vec![
                ("◆".into(), decision),
                space(),
                ("⟳".into(), signal_loop_style(theme)),
            ],
            help_cell("a decision · a loop", default),
            vec![("■".into(), dim), space(), ("›".into(), dim)],
            help_cell("the run's end · path separator", default),
            width,
        ),
    ]
}

/// The Flow's own Help (issue #691, design v1 part 3), the same
/// fixed overlay the Tape's and Signal's own use, listing exactly
/// §4's own Flow keys and the globals every key bar shares -- never
/// the movement aliases, `/`, `e`, `T`, `v`, `z`, `s`, `l`, `Tab`
/// §4 already says are gone from the Flow.
fn flow_help_keys_rows(ctx: &DrawCtx, is_watch: bool, width: u16) -> Vec<Vec<Line<'static>>> {
    const ROWS: &[(&str, &str, &str, &str)] = &[
        (
            "← →",
            "scroll · select a phase",
            "↑ ↓",
            "select a lane or call",
        ),
        ("enter", "go in · open full-screen", "esc", "go out · close"),
        ("[ ]", "previous · next pass", "f", "follow Now"),
        ("0 1 2 3", "Tape Signal Flow Store", "?", "this help"),
    ];
    let quit_row: (&str, &str, &str, &str) = if is_watch {
        ("q", "quit at once", "c", "inert · launched only")
    } else {
        ("q", "quit · confirms if running", "c", "cancel · confirms")
    };
    let mut blocks: Vec<Vec<Line<'static>>> = ROWS
        .iter()
        .chain(std::iter::once(&quit_row))
        .map(|(k1, d1, k2, d2)| tape_help_row(k1, d1, k2, d2, ctx, width))
        .collect();
    // Issue #714: `T` cycles the theme here too.
    blocks.push(tape_help_row(
        "t",
        "timeline · stations",
        "T",
        "colour theme",
        ctx,
        width,
    ));
    blocks
}

/// The symbols of the Flow, each in the style [`tape_glyph_style`]
/// draws it in: the track's stations and the Now marker, the rule and
/// the lanes of the opened phase, and the title's token unit.
fn flow_help_key_rows(ctx: &DrawCtx, unit: u64, width: u16) -> Vec<Vec<Line<'static>>> {
    use oscilloscope_core::render::RowKind;
    let theme = ctx.theme;
    let default = Style::default().fg(theme.text);
    let muted = Style::default().fg(theme.fg_muted);
    let dim = Style::default().fg(theme.dim);
    let done = tape_glyph_style(RowKind::Prompt, StatusKind::Done, theme);
    let failed = tape_glyph_style(RowKind::Prompt, StatusKind::Failed, theme);
    let running = tape_glyph_style(RowKind::Prompt, StatusKind::Running, theme);
    let ahead = tape_glyph_style(RowKind::Prompt, StatusKind::Pending, theme);
    let decision = tape_glyph_style(RowKind::If, StatusKind::Done, theme);
    let loop_style = tape_glyph_style(RowKind::Loop, StatusKind::Done, theme);
    let bar_filled = Style::default().fg(theme.accent_primary);
    vec![
        help_row(
            vec![
                ("✓".into(), done),
                (" ".into(), default),
                ("✗".into(), failed),
            ],
            help_cell("a phase or step: done · failed", default),
            vec![
                ("●".into(), running),
                (" ".into(), default),
                ("·".into(), ahead),
            ],
            help_cell("running · ahead", default),
            width,
        ),
        help_row(
            vec![
                ("◆".into(), decision),
                (" ".into(), default),
                ("⟳".into(), loop_style),
            ],
            help_cell("decision · loop", default),
            help_cell("■", muted),
            help_cell("run start / end", default),
            width,
        ),
        help_row(
            help_cell("╶ ┴ ╴", dim),
            help_cell("the running phase, opened below", default),
            help_cell("▾", running),
            help_cell("Now: clock · elapsed", default),
            width,
        ),
        help_row(
            help_cell("╠═ ╚═ ║", default),
            help_cell("side by side, a row each", default),
            help_cell("+ N", dim),
            help_cell("without a row of their own", default),
            width,
        ),
        help_row(
            help_cell("→", default),
            help_cell("the branch a decision took", default),
            help_cell("⋯", dim),
            help_cell("a name cut short", default),
            width,
        ),
        help_row(
            help_cell("▰", bar_filled),
            help_cell(&format!("= {unit} t · token bar, fixed"), default),
            help_cell("↑ ↓", default),
            help_cell("sent · received", default),
            width,
        ),
        help_row(
            help_cell("›", dim),
            help_cell("path separator", default),
            help_cell("≈", dim),
            help_cell("an estimate so far", default),
            width,
        ),
    ]
}

/// The keys of the Store's Help: its own, then those of every screen.
fn store_help_keys_rows(ctx: &DrawCtx, is_watch: bool, width: u16) -> Vec<Vec<Line<'static>>> {
    let mut rows: Vec<(&str, &str, &str, &str)> = vec![
        ("↑ ↓", "select a value", "enter", "open a group or step"),
        (
            "tab",
            "into the value, back",
            "f",
            "follow the newest value",
        ),
        ("y", "copy the reference", "/", "search keys and values"),
        ("PgUp PgDn", "move a page", "esc", "end the search"),
        ("j k", "same as ↑ ↓", "esc", "out of the value"),
        ("Home End", "first / last row", "g G", "same as Home/End"),
        ("0 1 2 3", "Tape Signal Flow Store", "?", "this help"),
    ];
    // Issue #738: `T` sits with the other keys, not off on its own
    // between them and the Key.
    if is_watch {
        rows.push(("esc", "close · back", "q", "quit at once"));
        rows.push(("c", "inert · launched only", "T", "colour theme"));
    } else {
        rows.push(("esc", "close · back", "q", "quit · confirms if running"));
        rows.push(("c", "cancel · confirms", "T", "colour theme"));
    }
    rows.iter()
        .map(|(k1, d1, k2, d2)| tape_help_row(k1, d1, k2, d2, ctx, width))
        .collect()
}

/// The Store's Key: the glyphs of its list, which mark exceptions
/// only, and those of its Totals row and status line.
fn store_help_key_rows(ctx: &DrawCtx, width: u16) -> Vec<Vec<Line<'static>>> {
    let theme = ctx.theme;
    let default = Style::default().fg(theme.text);
    let dim = Style::default().fg(theme.dim);
    let bold = |color| Style::default().fg(color).add_modifier(Modifier::BOLD);
    let running = bold(theme.accent_primary);
    let warning = Style::default().fg(theme.warning);
    let row = |glyph: (&str, Style), says: &str, glyph2: (&str, Style), says2: &str| {
        help_row(
            help_cell(glyph.0, glyph.1),
            help_cell(says, default),
            help_cell(glyph2.0, glyph2.1),
            help_cell(says2, default),
            width,
        )
    };
    vec![
        row(
            ("●", running),
            "still running",
            ("✗", warning),
            "failed, and why",
        ),
        row(
            ("◆", bold(theme.accent_secondary)),
            "a decision and its answer",
            ("▹ ▾", dim),
            "a group, folded and open",
        ),
        row(("❯", running), "the selected value", ("›", dim), "is in"),
        row(
            ("5s ago", running),
            "stored just now",
            ("+ 4", dim),
            "calls with no value yet",
        ),
        row(
            ("↑ ↓", default),
            "tokens sent · received",
            ("⋯", dim),
            "cut to fit",
        ),
        row(("≈", dim), "not final", ("≥", dim), "at least"),
        row(
            ("✓", Style::default().fg(theme.status_done)),
            "a finished step",
            ("kB", dim),
            "1000 bytes",
        ),
    ]
}

/// The Store's key bar: `y` is in Help only on a narrow screen, and an
/// ended run has nothing to follow.
fn store_key_bar_items(
    wide: bool,
    running: bool,
    in_value: bool,
) -> Vec<(&'static str, &'static str)> {
    let mut items = if in_value {
        vec![("↑↓", "Scroll"), ("tab", "Back")]
    } else {
        vec![("↑↓", "Select"), ("enter", "Open"), ("tab", "Value")]
    };
    if wide {
        items.push(("y", "Copy Reference"));
    }
    if running {
        items.push(("f", "Follow"));
    }
    items.extend([("0-3", "Screens"), ("?", "Help"), ("q", "Quit")]);
    items
}

/// §3.2's status line: the most recently finished row, any depth --
/// the same shared chrome the Signal's and Flow's own status lines
/// already read.
fn draw_store_status_line(
    frame: &mut Frame,
    area: Rect,
    screen: &oscilloscope_core::data_store::DataStoreScreen,
    header: &oscilloscope_core::render::Header,
    app: &App,
    ctx: &DrawCtx,
    now: &str,
) {
    if let Some(reference) = app.copied_reference() {
        let text = oscilloscope_core::names::truncate_display_width(
            &format!("Copied {reference}"),
            (area.width as usize).saturating_sub(3),
        );
        let spans = vec![
            Span::styled(" ✓ ", Style::default().fg(ctx.theme.status_done)),
            Span::styled(text, Style::default().fg(ctx.theme.text)),
        ];
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
        return;
    }
    if let Some(notice) = app.status_notice() {
        draw_plan_notice_status_line(frame, area, notice, ctx);
        return;
    }
    if let Some(spans) = shared_run_chrome_status_spans(&screen.head, header, ctx) {
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
        return;
    }
    let line = FinishedStepLine {
        last: screen.last_finished.as_ref(),
        run: None,
        tokens: true,
        dialog_open: false,
    };
    draw_finished_step_line(frame, area, &line, now, ctx);
}

/// Issue #695's rules 4 and 8: unchanged under `width` columns;
/// otherwise cut to `width - 2` plus a trailing `⋯`, always leaving
/// at least one trailing space of its own (the frames cut a label
/// that exactly fills its own field too, `drafts › iter_1 › draft`
/// at 23 columns in a 23-wide field); nothing at all once `width`
/// itself is under 2. The one cut rule the
/// Combined Signal's own plain-string labels (`store_cut_label`) and
/// styled lines (`store_cut_spans`) share.
fn store_cut_keep_len(total_chars: usize, width: usize) -> Option<usize> {
    if total_chars < width {
        None
    } else if width < 2 {
        Some(0)
    } else {
        Some(width - 2)
    }
}

/// Cuts `spans`' own combined text down to `width` columns, with a
/// trailing `⋯` in the style of whichever span the cut falls in,
/// the same way `store_cut_label` cuts a plain string, through the one
/// shared rule ([`store_cut_keep_len`]) both follow.
fn store_cut_spans(spans: Vec<Span<'static>>, width: usize) -> Vec<Span<'static>> {
    let total: usize = spans.iter().map(|s| s.content.chars().count()).sum();
    let Some(mut remaining) = store_cut_keep_len(total, width) else {
        return spans;
    };
    if remaining == 0 && width < 2 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut cut_style = spans.last().map(|s| s.style).unwrap_or_default();
    for span in spans {
        if remaining == 0 {
            cut_style = span.style;
            break;
        }
        let len = span.content.chars().count();
        if len <= remaining {
            remaining -= len;
            out.push(span);
        } else {
            let cut: String = span.content.chars().take(remaining).collect();
            cut_style = span.style;
            out.push(Span::styled(cut, span.style));
            remaining = 0;
        }
    }
    out.push(Span::styled("\u{22ef}", cut_style));
    out
}

fn store_cut_label(label: &str, width: usize) -> String {
    let total = label.chars().count();
    match store_cut_keep_len(total, width) {
        None => label.to_string(),
        Some(0) if width < 2 => String::new(),
        Some(keep) => format!("{}\u{22ef}", label.chars().take(keep).collect::<String>()),
    }
}

/// A Readings line's own leading, variable-length label (a document
/// name), cut with `⋯` when it and the fixed text after it together
/// would overflow the line -- the fixed text always stays whole,
/// never pushed off the edge by a label that would otherwise run
/// into it (#734; §3.8's "cut with ⋯, never wrapped").
/// `fixed_len` already counts the gap after the label, so a label
/// that exactly fills what's left is kept whole -- never cut one
/// character early the way `store_cut_label`'s own reserved
/// trailing space would (that rule is for a label flush with its own
/// field, which still needs a space after it; here the gap is in
/// `fixed_len`).
fn readings_cut_leading_label(label: &str, fixed_len: usize, line_width: usize) -> String {
    truncate_text(label, line_width.saturating_sub(fixed_len))
}

/// Screen 3: what the run has stored (`design/tui-design.md` §2.4,
/// issue #956), over the Totals row every screen has.
#[allow(clippy::too_many_arguments)]
fn draw_store(
    frame: &mut Frame,
    full_area: Rect,
    screen: &oscilloscope_core::data_store::DataStoreScreen,
    header: &oscilloscope_core::render::Header,
    app: &mut App,
    transcript_view: Option<&oscilloscope_core::transcript::TranscriptView>,
    ctx: &DrawCtx,
    icon_frame: u64,
    now: &str,
) {
    if full_area.width < MIN_WIDTH || full_area.height < MIN_HEIGHT {
        draw_too_small(frame, full_area, ctx);
        return;
    }
    // §4: below 80 columns only the Tape is offered -- the Store
    // bounces to it on its own, the same way the Signal does.
    if full_area.width < 80 {
        app.screen = oscilloscope_core::screens::Screen::Tape;
        return;
    }
    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(5),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(full_area);
    let wide = full_area.width >= 100;
    draw_tape_header_band(frame, sections[0], header, "STORE", now, icon_frame, ctx);
    draw_store_status_line(frame, sections[2], screen, header, app, ctx, now);
    let running = header.status == oscilloscope_core::model::RunStatus::Running;
    let step_open = app.tape_fullscreen_step && screen.step.is_some();
    let key_bar_items = if step_open {
        fullscreen_step_key_bar_items(true)
    } else {
        store_key_bar_items(wide, running, app.store_value_scroll.is_some())
    };
    draw_key_bar(frame, sections[3], &key_bar_items, ctx);

    let body = sections[1];
    if step_open {
        let step = screen.step.as_ref();
        draw_focused_step_detail(frame, body, step, transcript_view, now, app, ctx);
        return;
    }
    let mut title = format!(
        "Store · {} {} · {} {} · {} {} Out",
        screen.values,
        if screen.values == 1 {
            "Value"
        } else {
            "Values"
        },
        screen.files_in_all,
        if screen.files_in_all == 1 {
            "File"
        } else {
            "Files"
        },
        screen.calls_out,
        if screen.calls_out == 1 {
            "Call"
        } else {
            "Calls"
        },
    );
    if screen.following {
        title.push_str(" · Following");
    }
    let border_color = ctx.theme.border_focused;
    let block = Block::default()
        .borders(Borders::ALL)
        .border_set(ratatui::symbols::border::ROUNDED)
        .title(tape_block_title(&title, border_color, ctx))
        .border_style(Style::default().fg(border_color));
    let inner = block.inner(body);
    frame.render_widget(block, body);
    fill_border_rows(frame, inner, border_color);
    let drawn = crate::store_view::draw_store_view(
        frame,
        Rect {
            height: inner.height.saturating_sub(1),
            ..inner
        },
        screen,
        app.store_list_top,
        app.store_value_scroll,
        &mut app.store_value_lines,
        now,
        ctx.zone,
        ctx.theme,
    );
    app.store_value_scroll = match (app.store_value_scroll, drawn.value_max_scroll) {
        (Some(scroll), Some(max)) => Some(scroll.min(max)),
        _ => None,
    };
    app.store_list_top = drawn.list_top;
    app.store_drawn = drawn;
    draw_totals_row(
        frame,
        Rect {
            y: inner.y + inner.height.saturating_sub(1),
            height: 1,
            ..inner
        },
        header,
        TotalsRowForm::Full,
        None,
        Some(border_color),
        ctx,
    );
}

/// One redraw's whole layout (issue #626): a one-line header, shared
/// by every screen (replacing the old three-row one), then the
/// screen currently on display (`app.screen`). Every screen now
/// draws its own header band, status line and key bar entirely on
/// its own (the Tape, Signal, Flow and Store, issue #695), before
/// this function's own shared layout below is ever reached.
/// `tape_screen`/`store_screen`/`flow_screen`/`signal_screen` are
/// screens 0, 3, 2 and 1's own models, `Some` only while that screen
/// is actually on display (issue #626's own performance rule:
/// "models for screens not on display aren't built"). `raw_state` is
/// the engine's own last snapshot, untruncated — `details`' own
/// `prompt_sent`/`value` are already cut to `DETAILS_PREVIEW_CHARS`
/// for the details pane, which `v`'s own full-value overlay must not
/// be.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    frame: &mut Frame,
    state: &oscilloscope_core::render::RenderState,
    details: Option<&Details>,
    // Every screen now draws its own status line from the run's own
    // state (issue #695) -- kept in the signature only so main.rs's
    // own `--log` tail doesn't need a parallel code path.
    _log_lines: &[String],
    app: &mut App,
    raw_state: Option<&serde_json::Value>,
    ctx: &DrawCtx,
    icon_frame: u64,
    now: &str,
    tape_screen: Option<&oscilloscope_core::screens::TapeScreen>,
    store_screen: Option<&oscilloscope_core::data_store::DataStoreScreen>,
    flow_screen: Option<&oscilloscope_core::screens::FlowScreen>,
    signal_screen: Option<&oscilloscope_core::spending_screen::SpendingScreen>,
    transcript_view: Option<&oscilloscope_core::transcript::TranscriptView>,
) {
    let area = frame.area();
    if let Some(bg) = ctx.theme.background {
        // A named theme's own base fill must set both roles, not
        // just `bg` -- with only `bg` painted, a dark-
        // background theme on a *light* terminal (solarized-light,
        // gruvbox-light, catppuccin-latte) drew that terminal's own
        // default foreground over it, which can be as light as the
        // terminal's own default background, not the theme's `text`.
        frame.render_widget(
            Block::default().style(Style::default().bg(bg).fg(ctx.theme.text)),
            area,
        );
    }

    // §5's own floor (issue #678): below 60×24, every screen reads
    // the too-small notice, not only the Tape -- the shared chrome
    // (the header band, the Totals row, the status line, the key
    // bar) leaves nothing below it for any screen's own panels.
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        draw_too_small(frame, area, ctx);
        return;
    }

    // Issue #678: the Tape draws its own header band, status line and
    // key bar (§3) over the whole frame, not the old one-line header
    // every other screen below still shares -- its own dialogs (help,
    // the confirms) are drawn on top the same way, after this return.
    if app.screen == oscilloscope_core::screens::Screen::Tape {
        if let Some(tape_screen) = tape_screen {
            draw_tape(
                frame,
                area,
                tape_screen,
                &state.header,
                app,
                transcript_view,
                ctx,
                icon_frame,
                now,
            );
        }
        // The Tape's own status line, two rows above the bottom
        // (`draw_tape`'s own layout: header, body, status, key bar,
        // each one row but the body), dims itself.
        let status_line = Rect {
            x: area.x,
            y: area.y + area.height.saturating_sub(2),
            width: area.width,
            height: 1,
        };
        dim_backdrop_for_dialog(frame, area, Some(status_line), app, ctx);
        draw_dialog_overlay(
            frame,
            area,
            app,
            details,
            raw_state,
            ctx,
            tape_screen.map(|s| s.unit).unwrap_or(50),
            state.header.history_same_hash_count,
        );
        return;
    }

    // Signal (issue #688) draws its own header band, status line and
    // key bar too, the same self-contained way the Tape does -- its
    // pane shares no generic layout; every screen now draws its own.
    if app.screen == oscilloscope_core::screens::Screen::Signal {
        if let Some(signal_screen) = signal_screen {
            draw_signal(
                frame,
                area,
                signal_screen,
                &state.header,
                app,
                transcript_view,
                ctx,
                icon_frame,
                now,
            );
        }
        let status_line = Rect {
            x: area.x,
            y: area.y + area.height.saturating_sub(2),
            width: area.width,
            height: 1,
        };
        dim_backdrop_for_dialog(frame, area, Some(status_line), app, ctx);
        draw_dialog_overlay(
            frame,
            area,
            app,
            details,
            raw_state,
            ctx,
            50,
            state.header.history_same_hash_count,
        );
        return;
    }

    // The Flow rail (issue #691, part 3 of #677) draws its own header
    // band, status line and key bar too, the same self-contained way
    // the Tape and Signal do -- its own panels (the rail, the
    // selected pass or station, the Story pane) never share the
    // generic layout below.
    if app.screen == oscilloscope_core::screens::Screen::Flow {
        if let Some(flow_screen) = flow_screen {
            draw_flow(
                frame,
                area,
                flow_screen,
                &state.header,
                app,
                transcript_view,
                ctx,
                icon_frame,
                now,
            );
        }
        let status_line = Rect {
            x: area.x,
            y: area.y + area.height.saturating_sub(2),
            width: area.width,
            height: 1,
        };
        dim_backdrop_for_dialog(frame, area, Some(status_line), app, ctx);
        draw_dialog_overlay(
            frame,
            area,
            app,
            details,
            raw_state,
            ctx,
            flow_screen.map(|s| s.unit).unwrap_or(50),
            state.header.history_same_hash_count,
        );
        return;
    }

    // The Store (issue #695, design v1 part 4, replacing Cost) draws
    // its own header band, status line and key bar too, the same
    // self-contained way the Tape, Signal and Flow do.
    if app.screen == oscilloscope_core::screens::Screen::Store {
        if let Some(store_screen) = store_screen {
            draw_store(
                frame,
                area,
                store_screen,
                &state.header,
                app,
                transcript_view,
                ctx,
                icon_frame,
                now,
            );
        }
        let status_line = Rect {
            x: area.x,
            y: area.y + area.height.saturating_sub(2),
            width: area.width,
            height: 1,
        };
        dim_backdrop_for_dialog(frame, area, Some(status_line), app, ctx);
        draw_dialog_overlay(
            frame,
            area,
            app,
            details,
            raw_state,
            ctx,
            50,
            state.header.history_same_hash_count,
        );
    }
}

/// Dims the whole backdrop to `fg.faint` before a dialog draws on
/// top of it (issue #678's own Help frame) -- once a modal has the
/// only real focus, nothing underneath carries its own colour any
/// more, bold included, only the background each cell already had.
fn dim_backdrop_for_dialog(
    frame: &mut Frame,
    area: Rect,
    exclude: Option<Rect>,
    app: &App,
    ctx: &DrawCtx,
) {
    if app.dialog == Dialog::None {
        return;
    }
    let mut style = Style::default()
        .fg(ctx.theme.dim)
        .remove_modifier(Modifier::all());
    // The header/key bars' own distinct `statusbar.bg` tint goes
    // with everything else's own colour -- the whole backdrop
    // reads as one flat, dimmed surface once a modal's up. The
    // Tape's own status line excludes itself: it dims its own
    // spans directly (`draw_tape_status_line`'s own `dialog_open`),
    // leaving its own trailing blank -- nothing ever painted there
    // -- at the frame's own full brightness, not this sweep's.
    if let Some(bg) = ctx.theme.background {
        style = style.bg(bg);
    }
    for y in area.top()..area.bottom() {
        if let Some(skip) = exclude {
            if y >= skip.y && y < skip.y + skip.height {
                continue;
            }
        }
        let row = Rect {
            x: area.x,
            y,
            width: area.width,
            height: 1,
        };
        frame.buffer_mut().set_style(row, style);
    }
}

/// [`draw`]'s own dialog overlays (help, confirm, the full-value and
/// filter popups) — unchanged by issue #626, just pulled out so
/// `draw` itself reads as "header, then the current screen, then
/// whatever's on top of it".
#[allow(clippy::too_many_arguments)]
fn draw_dialog_overlay(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    details: Option<&Details>,
    raw_state: Option<&serde_json::Value>,
    ctx: &DrawCtx,
    tape_unit: u64,
    tape_history_runs: Option<usize>,
) {
    match &app.dialog {
        // Issue #704 rule 5: while the full-screen step is open,
        // `?` lists its own keys (`[ ]`/`↑↓`/`enter`/`m`/`esc`), the
        // same ones every screen's own fullscreen key bar already
        // does -- never whichever screen happened to open it, whose
        // own keys don't work right now at all.
        Dialog::Help if app.tape_fullscreen_step => {
            let popup = Rect {
                x: area.x + 2,
                y: area.y + 5,
                width: HELP_OVERLAY_WIDTH.min(area.width.saturating_sub(2)),
                height: HELP_OVERLAY_HEIGHT.min(area.height.saturating_sub(5)),
            };
            frame.render_widget(Clear, popup);
            let border = ctx.theme.border_focused;
            frame.render_widget(
                Block::default().style(Style::default().bg(ctx.theme.bg_surface)),
                popup,
            );
            let block = Block::default()
                .borders(Borders::ALL)
                .border_set(ratatui::symbols::border::ROUNDED)
                .title(tape_block_title("Help · Step", border, ctx))
                .border_style(Style::default().fg(border).bg(ctx.theme.bg_surface));
            let inner = block.inner(popup);
            frame.render_widget(block, popup);
            fill_border_rows(frame, inner, border);
            let content_area = Rect {
                x: inner.x + 1,
                y: inner.y,
                width: inner.width.saturating_sub(1),
                height: inner.height,
            };
            let paragraph = Paragraph::new(fullscreen_help_lines(ctx, content_area.width))
                .style(Style::default().bg(ctx.theme.bg_surface));
            frame.render_widget(paragraph, content_area);
        }
        Dialog::Help if app.screen == oscilloscope_core::screens::Screen::Tape => {
            // §4/§5's own fixed-width overlay, not centred like
            // every other dialog's own, and its own `bg.overlay`/
            // `border.focus` colours and bold title (`tape_block_
            // title`'s own convention), not the shared overlay's
            // plain theme background and title. Sized to its own
            // content, capped at the screen, and paged with `←→`
            // when the Keys and Key don't both fit one page together
            // (issue #738).
            let popup_width = HELP_OVERLAY_WIDTH.min(area.width.saturating_sub(2));
            let content_width = popup_width.saturating_sub(3);
            let capacity = help_available_rows(area.height, 5);
            let pages = help_pages(
                tape_help_keys_rows(ctx, app.is_watch, content_width),
                help_key_header(ctx),
                tape_help_key_rows(ctx, tape_history_runs, content_width),
                capacity,
            );
            draw_paged_help(frame, area, ctx, "Help · Tape", pages, app.help_page);
        }
        Dialog::Help if app.screen == oscilloscope_core::screens::Screen::Signal => {
            let popup_width = HELP_OVERLAY_WIDTH.min(area.width.saturating_sub(2));
            let content_width = popup_width.saturating_sub(3);
            let capacity = help_available_rows(area.height, 5);
            let pages = help_pages(
                signal_help_keys_rows(ctx, app.is_watch, content_width),
                help_key_header(ctx),
                signal_help_key_rows(ctx, content_width),
                capacity,
            );
            draw_paged_help(frame, area, ctx, "Help · Signal", pages, app.help_page);
        }
        Dialog::Help if app.screen == oscilloscope_core::screens::Screen::Flow => {
            let popup_width = HELP_OVERLAY_WIDTH.min(area.width.saturating_sub(2));
            let content_width = popup_width.saturating_sub(3);
            let capacity = help_available_rows(area.height, 5);
            let pages = help_pages(
                flow_help_keys_rows(ctx, app.is_watch, content_width),
                help_key_header(ctx),
                flow_help_key_rows(ctx, tape_unit, content_width),
                capacity,
            );
            draw_paged_help(frame, area, ctx, "Help · Flow", pages, app.help_page);
        }
        Dialog::Help if app.screen == oscilloscope_core::screens::Screen::Store => {
            let popup_width = HELP_OVERLAY_WIDTH.min(area.width.saturating_sub(2));
            let content_width = popup_width.saturating_sub(3);
            let capacity = help_available_rows(area.height, 5);
            let pages = help_pages(
                store_help_keys_rows(ctx, app.is_watch, content_width),
                help_key_header(ctx),
                store_help_key_rows(ctx, content_width),
                capacity,
            );
            draw_paged_help(frame, area, ctx, "Help · Store", pages, app.help_page);
        }
        // Every screen has its own guarded `Dialog::Help` arm above;
        // this never actually draws.
        Dialog::Help => {}
        Dialog::ConfirmCancel { .. } => {
            let text = vec![
                Line::from("cancel the run?"),
                Line::from(""),
                Line::from("y = cancel   n/esc = back"),
            ];
            draw_overlay(frame, area, " confirm ", text, 36, 5, ctx);
        }
        Dialog::FullValue(field) => {
            // Reads straight from `raw_state`, bypassing
            // `details`' own truncated preview entirely — that's the
            // whole point of asking to see it in full.
            // The node the details pane is showing (#610: a state-pane
            // selection such as a named report), not the tree's own.
            let full =
                details.and_then(|d| oscilloscope_core::render::full_value(d, *field, raw_state));
            let text = vec![Line::from(full.unwrap_or_default())];
            draw_overlay(
                frame,
                area,
                " full value (press any key) ",
                text,
                area.width.saturating_sub(4),
                area.height.saturating_sub(4),
                ctx,
            );
        }
        Dialog::FilterInput(buf) => {
            let text = vec![
                Line::from(format!("/{buf}")),
                Line::from("enter = apply   esc = cancel"),
            ];
            let title = match app.screen {
                oscilloscope_core::screens::Screen::Store => " search keys and values ",
                _ => " filter ",
            };
            draw_overlay(frame, area, title, text, 40, 4, ctx);
        }
        Dialog::None => {}
    }
}

/// The Flow screen's own pane below the rail (DESIGN.md §2.3, §5):
/// the selected loop pass (`Pass 1 · cats · Selected`), a plain
/// selected station (reusing the overview's own `focus_step_lines`),
/// or a selected decision's own condition/branch/answer -- never more
/// than one of the three at once ([`oscilloscope_core::screens::
/// FlowScreen`]'s own doc comment).
#[allow(clippy::too_many_arguments)]
fn draw_flow_selected_pane(
    frame: &mut Frame,
    area: Rect,
    wide: bool,
    screen: &oscilloscope_core::screens::FlowScreen,
    header: &oscilloscope_core::render::Header,
    app: &mut App,
    transcript_view: Option<&oscilloscope_core::transcript::TranscriptView>,
    ctx: &DrawCtx,
    now: &str,
) {
    // `■ Start`, selected under the root's own path (issue #908):
    // the run's own pane, with the clock and engine the station shows.
    let start_selected = app.selected_path.as_deref() == Some("prime");
    let title = if start_selected {
        "Start · Selected".to_string()
    } else if let Some(pass) = &screen.selected_pass {
        match (&pass.lane_title, &pass.label) {
            (Some(lane_title), _) => format!("{lane_title} · Selected"),
            (None, Some(label)) => format!("Pass {} · {label} · Selected", pass.index),
            (None, None) => format!("Pass {} · Selected", pass.index),
        }
    } else if let Some(step) = &screen.selected_step {
        format!("{} · Selected", step.breadcrumb)
    } else {
        "Selected".to_string()
    };
    let viewport = area.height.saturating_sub(2) as usize;
    let content_width = (area.width as usize).saturating_sub(3);
    let lines = if start_selected {
        run_started_pane_lines(
            header,
            header.run_start_ts.as_deref(),
            &header.engine,
            content_width,
            ctx,
        )
    } else if let Some(pass) = &screen.selected_pass {
        selected_pass_lines(pass, wide, content_width, ctx)
    } else if let Some(decision) = &screen.selected_decision {
        decision_detail_lines(decision, ctx)
    } else if let Some(step) = &screen.selected_step {
        flow_selected_step_lines(
            step,
            lone_agent_in_pane(screen, area, ctx),
            transcript_view,
            ctx,
            now,
            Some(viewport),
            content_width,
            app.step_meta_unfolded,
        )
    } else {
        vec![Line::from("nothing selected")]
    };
    let border_color = ctx.theme.border;
    app.details_viewport = viewport;
    let total = lines.len();
    app.details_scroll = app
        .details_scroll
        .min(total.saturating_sub(viewport.max(1)));
    let start = app.details_scroll.min(total);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_set(ratatui::symbols::border::ROUNDED)
        .title(tape_block_title(&title, border_color, ctx))
        .border_style(Style::default().fg(border_color));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    fill_border_rows(frame, inner, border_color);
    let content_width = inner.width.saturating_sub(1) as usize;
    let visible_lines: Vec<Line> = lines
        .into_iter()
        .skip(start)
        .take(viewport)
        .map(|line| pad_line_to_width(line, content_width, ctx.theme.text))
        .collect();
    let paragraph = ratatui::widgets::Paragraph::new(visible_lines);
    frame.render_widget(
        paragraph,
        Rect {
            x: inner.x + 1,
            y: inner.y,
            width: inner.width.saturating_sub(1),
            height: inner.height,
        },
    );
}

/// Pads `line` to `width` cells with trailing spaces in its own
/// last span's style (DESIGN.md's own frames: a pane's own content
/// row's trailing blank reads in whichever colour the line's own
/// text last used, never the border's own fill colour showing
/// through past a short line) -- `fallback_fg` is for an empty line,
/// which has no style of its own to extend.
fn pad_line_to_width(line: Line<'static>, width: usize, fallback_fg: Color) -> Line<'static> {
    let used: usize = line.spans.iter().map(|s| s.content.chars().count()).sum();
    if used >= width {
        return line;
    }
    let fill_style = line
        .spans
        .last()
        .map(|s| s.style)
        .unwrap_or_else(|| Style::default().fg(fallback_fg));
    let mut spans = line.spans;
    spans.push(Span::styled(" ".repeat(width - used), fill_style));
    Line::from(spans)
}

/// The longest step name the pass pane's key column shows whole; a
/// longer one is cut with `⋯`.
const PASS_STEP_NAME_MAX: usize = 16;

/// One key of the pass pane, padded to `column` cells. A key that
/// fills the column still keeps two cells before its value.
fn pass_pane_key(key: &str, column: usize, ctx: &DrawCtx) -> Span<'static> {
    use oscilloscope_core::names::{display_width, truncate_display_width};
    let key = truncate_display_width(key, PASS_STEP_NAME_MAX);
    let used = display_width(&key);
    let gap = if used < column { column - used } else { 2 };
    Span::styled(
        format!("{key}{}", " ".repeat(gap)),
        Style::default().fg(ctx.theme.fg_muted),
    )
}

/// `Pass N · label · Selected`'s own body (DESIGN.md §2.3): Status
/// (the pass's own currently active step, with its elapsed time and
/// slot), one row per named step the pass ran with its tokens and
/// deviation, and Produced -- the last such step's own output.
fn selected_pass_lines(
    pass: &oscilloscope_core::screens::SelectedPass,
    wide: bool,
    content_width: usize,
    ctx: &DrawCtx,
) -> Vec<Line<'static>> {
    // Below the three-pane threshold (DESIGN.md's own §5, 100×30),
    // the pane's own label column narrows and "vs usual" drops --
    // the same cramping the Tape's own rows take at this width. A
    // step name too long for the column widens it (issue #947).
    let label_width = pass
        .steps
        .iter()
        .map(|s| oscilloscope_core::names::display_width(&s.label).min(PASS_STEP_NAME_MAX) + 2)
        .fold(if wide { 9 } else { 7 }, usize::max);
    let mut lines = Vec::new();
    use oscilloscope_core::render::RowKind;
    let glyph = tape_glyph(RowKind::Unknown, pass.active_status.kind);
    let glyph_style = tape_glyph_style(RowKind::Unknown, pass.active_status.kind, ctx.theme);
    let status_word = tape_status_kind_word(pass.active_status.kind);
    let mut status_spans = vec![
        pass_pane_key("Status", label_width, ctx),
        Span::styled(format!("{glyph} {status_word}  "), glyph_style),
    ];
    let mut detail = pass.active_label.clone();
    if let Some(elapsed) = pass.active_elapsed_s {
        detail.push_str(&format!(
            " · {}",
            oscilloscope_core::format::format_duration(elapsed)
        ));
    }
    if let Some(slot) = pass.slot {
        detail.push_str(&format!(" · slot {slot}"));
    }
    status_spans.push(Span::styled(detail, Style::default().fg(ctx.theme.text)));
    lines.push(Line::from(status_spans));
    for step in &pass.steps {
        let label_span = pass_pane_key(&step.label, label_width, ctx);
        if let Some(count) = &step.loop_count_text {
            // DESIGN.md §6.3g: a loop step of a selected lane
            // reads its own pass count, exactly as a running loop's
            // own station already does -- never the prompt-shaped
            // status word and token block the rest of this loop body
            // builds for a prompt step.
            let glyph = tape_glyph(RowKind::Loop, step.status.kind);
            let glyph_style = tape_glyph_style(RowKind::Loop, step.status.kind, ctx.theme);
            lines.push(Line::from(vec![
                label_span,
                Span::styled(format!("{glyph} "), glyph_style),
                Span::styled(format!("pass {count}"), Style::default().fg(ctx.theme.text)),
            ]));
            continue;
        }
        let glyph = tape_glyph(RowKind::Prompt, step.status.kind);
        let glyph_style = tape_glyph_style(RowKind::Prompt, step.status.kind, ctx.theme);
        let mut spans = vec![
            label_span,
            Span::styled(
                format!("{glyph} {}  ", tape_status_kind_word(step.status.kind)),
                glyph_style,
            ),
        ];
        let total = step.sent + step.received;
        if total > 0 {
            let sent_text = oscilloscope_core::format::format_tokens_arrow(step.sent);
            let received_text = oscilloscope_core::format::format_tokens_arrow(step.received);
            let total_text = oscilloscope_core::format::format_tokens(total);
            // Issue #627/#780's drop-first rule: the parenthetical
            // only draws once the prefix already on this line plus
            // the whole token block still fits `content_width` --
            // never cutting the sent/received/total figures' own
            // digits to make room for it.
            let prefix_len: usize = spans.iter().map(|s| s.content.chars().count()).sum();
            let base_len = format!("↑{sent_text} ↓{received_text} · {total_text}")
                .chars()
                .count();
            let cached_suffix = oscilloscope_core::format::format_cached_suffix(step.cached_in);
            let show_cached = cached_suffix.as_ref().is_some_and(|suffix| {
                prefix_len + base_len + 1 + suffix.chars().count() <= content_width
            });
            spans.push(Span::styled(
                format!("↑{sent_text} "),
                Style::default().fg(ctx.theme.text),
            ));
            if show_cached {
                if let Some(suffix) = &cached_suffix {
                    spans.push(Span::styled(
                        format!("{suffix} "),
                        Style::default().fg(ctx.theme.fg_muted),
                    ));
                }
            }
            spans.push(Span::styled(
                format!("↓{received_text} · "),
                Style::default().fg(ctx.theme.text),
            ));
            spans.push(Span::styled(
                format!("{total_text}  "),
                Style::default()
                    .fg(ctx.theme.text)
                    .add_modifier(Modifier::BOLD),
            ));
            if let Some(usual) = step.usual {
                let pct = (total as f64 - usual as f64) / usual.max(1) as f64 * 100.0;
                spans.push(Span::styled(
                    format!("{pct:+.0}% "),
                    tape_deviation_style(pct, ctx.theme),
                ));
                let vs_usual = format!(
                    "vs usual {}",
                    oscilloscope_core::format::format_tokens(usual)
                );
                let used: usize = spans.iter().map(|s| s.content.chars().count()).sum();
                if wide && used + vs_usual.chars().count() <= content_width {
                    spans.push(Span::styled(
                        vs_usual,
                        Style::default().fg(ctx.theme.fg_muted),
                    ));
                }
            }
        }
        lines.push(Line::from(spans));
    }
    if let Some(step) = pass.steps.last() {
        if let Some(produced) = &step.produced {
            lines.push(Line::from(vec![
                pass_pane_key("Produced", label_width, ctx),
                Span::styled(produced.clone(), Style::default().fg(ctx.theme.text)),
            ]));
        }
    }
    lines
}

fn tape_status_kind_word(kind: StatusKind) -> &'static str {
    match kind {
        StatusKind::Done => "Done",
        StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued => "Running",
        StatusKind::Failed | StatusKind::Cancelled | StatusKind::Aborted => "Failed",
        StatusKind::FailedHandled => "Failed",
        StatusKind::Pending | StatusKind::Skipped => "Pending",
    }
}

/// The agent that runs alone, when it is the selected step and its rows
/// all fit in the Selected pane, which is `area`: the pane has them
/// then, and the track doesn't.
fn lone_agent_in_pane<'a>(
    screen: &'a oscilloscope_core::screens::FlowScreen,
    area: Rect,
    ctx: &DrawCtx,
) -> Option<&'a oscilloscope_core::track::LoneAgent> {
    let step = screen.selected_step.as_ref()?;
    let agent = screen.track.lone_agent.as_ref()?;
    if agent.path != step.path {
        return None;
    }
    let content_width = (area.width as usize).saturating_sub(3);
    let head = flow_selected_step_head(step, content_width, ctx).len();
    let rows = crate::flow_track::lone_agent_lines(agent, ctx.zone, ctx.theme).len();
    (head + rows <= area.height.saturating_sub(2) as usize).then_some(agent)
}

/// The Selected pane's first lines: the step's own `description:`,
/// wrapped to the pane, as in the Tape's pane (issue #909), its
/// breadcrumb and what it is.
fn flow_selected_step_head(
    step: &oscilloscope_core::screens::FocusedStep,
    content_width: usize,
    ctx: &DrawCtx,
) -> Vec<Line<'static>> {
    use oscilloscope_core::screens::FocusDetail;
    let mut lines = detail_description_lines(
        step.description.as_deref(),
        content_width,
        content_width,
        ctx,
    );
    lines.push(Line::from(step.breadcrumb.clone()));
    let mut meta = vec![step.kind_label.to_string()];
    match &step.detail {
        FocusDetail::Agent {
            live: Some(live), ..
        } => meta.extend(oscilloscope_core::track::agent_identity(live)),
        _ => meta.extend(
            step.provider_or_model
                .clone()
                .filter(|name| name != step.kind_label),
        ),
    }
    let dim = Style::default().fg(ctx.theme.dim);
    lines.push(Line::styled(meta.join(" · "), dim));
    lines
}

/// The selected pane's own asked/doing/produced sections (issue
/// #635) -- built from the same [`FocusedStep`]/[`FocusDetail`]
/// model the overview's now pane uses (so issue #612's live agent
/// data, once it lands, fills both panes at once), with the
/// prompt text, the in-flight estimate and the reply read only
/// through `Details::sent`/`received` (never `meta.prompt_sent` or
/// `meta.answer` directly), so a later fix to either flows through
/// here unchanged.
#[allow(clippy::too_many_arguments)]
fn flow_selected_step_lines(
    step: &oscilloscope_core::screens::FocusedStep,
    lone_agent: Option<&oscilloscope_core::track::LoneAgent>,
    transcript_view: Option<&oscilloscope_core::transcript::TranscriptView>,
    ctx: &DrawCtx,
    now: &str,
    max_lines: Option<usize>,
    content_width: usize,
    meta_unfolded: bool,
) -> Vec<Line<'static>> {
    use oscilloscope_core::model::StatusKind;
    use oscilloscope_core::screens::FocusDetail;
    let dim = Style::default().fg(ctx.theme.dim);
    let mut lines = flow_selected_step_head(step, content_width, ctx);

    let running = matches!(
        step.status.kind,
        StatusKind::Running | StatusKind::LikelyRunning | StatusKind::RunningOrQueued
    );
    let finished = matches!(
        step.status.kind,
        StatusKind::Done | StatusKind::Failed | StatusKind::FailedHandled
    );

    // Issue #703's rule 3: an agent step's own detail, running or
    // finished, is the one shared Agent block -- never this generic
    // asked:/doing:/produced: shape, which only Prompt/Tool/Plain
    // steps still use below.
    if let FocusDetail::Agent {
        stopped,
        quiet_s,
        live,
        note,
        ..
    } = &step.detail
    {
        // The rows of an agent that runs alone say it themselves.
        let idle_text = agent_idle_text(*stopped, *quiet_s).filter(|_| lone_agent.is_none());
        if let Some(text) = idle_text {
            lines.push(Line::styled(text, dim));
        }
        let note_reserved = usize::from(live.is_none() && running);
        let error_reserved = usize::from(step.error.is_some());
        let block_budget =
            max_lines.map(|max| max.saturating_sub(lines.len() + note_reserved + error_reserved));
        match lone_agent {
            Some(agent) => lines.extend(lone_agent_block_lines(agent, step, transcript_view, ctx)),
            None => lines.extend(agent_block_lines(
                step,
                transcript_view,
                ctx,
                now,
                block_budget,
            )),
        }
        // The fallback note only ever applies in the brief window
        // before the agent tool's very first `meta.live` write, which
        // the block above has nothing to show for at all yet.
        if live.is_none() && running {
            lines.push(Line::styled(*note, dim));
        }
        if let Some(error) = &step.error {
            lines.push(Line::styled(
                error.clone(),
                Style::default().fg(ctx.theme.error),
            ));
        }
        return lines
            .into_iter()
            .map(|line| crate::flow_track::cut_line(line, content_width))
            .collect();
    }

    let asked = match &step.detail {
        FocusDetail::Prompt { snippet, .. } => snippet.clone(),
        FocusDetail::Tool { command, .. } => command.clone(),
        _ => None,
    };
    if let Some(asked) = asked {
        lines.push(Line::styled("asked:", dim));
        lines.push(Line::from(asked));
    }

    let mut doing = Vec::new();
    match &step.detail {
        FocusDetail::Prompt {
            tokens, estimated, ..
        } if running => {
            let mut text = "waiting for the reply".to_string();
            if let Some(tokens) = tokens {
                let prefix = if *estimated { "≈" } else { "" };
                text.push_str(&format!(
                    " · {prefix}{} tokens sent",
                    oscilloscope_core::format::format_tokens(*tokens)
                ));
            }
            doing.push(Line::from(text));
        }
        FocusDetail::Tool { .. } if running => {
            let text = match step.elapsed_s {
                Some(elapsed) => format!(
                    "running {}",
                    oscilloscope_core::format::format_duration(elapsed)
                ),
                None => "running".to_string(),
            };
            doing.push(Line::from(text));
        }
        _ => {}
    }
    if !doing.is_empty() {
        lines.push(Line::styled("doing:", dim));
        lines.extend(doing);
    }

    let mut produced = Vec::new();
    if finished {
        match &step.detail {
            FocusDetail::Prompt { .. } => {
                if let Some(received) = &step.received {
                    if let Some(snippet) = &received.snippet {
                        produced.push(Line::from(snippet.clone()));
                    }
                }
            }
            _ => {
                if let Some(value) = &step.value {
                    if !value.is_empty() {
                        produced.push(Line::from(value.clone()));
                    }
                }
            }
        }
        if let FocusDetail::Tool {
            exit_code: Some(code),
            ..
        } = &step.detail
        {
            produced.push(Line::from(format!("exit {code}")));
        }
        if let Some(tokens) = step.tokens {
            produced.push(Line::from(format!(
                "tokens {}",
                oscilloscope_core::format::format_tokens(tokens)
            )));
        }
        if let Some(cost) = step.cost_usd {
            produced.push(Line::from(format!("${cost:.2}")));
        }
        if let Some(error) = &step.error {
            produced.push(Line::styled(
                error.clone(),
                Style::default().fg(ctx.theme.error),
            ));
        }
    } else if running {
        produced.push(Line::styled("(when done)", dim));
    }
    if !produced.is_empty() {
        lines.push(Line::styled("produced:", dim));
        lines.extend(produced);
    }

    // Issue #704 rule 4: the sections every screen's own selection
    // now shares -- `asked:`/`produced:` above already cover a
    // tool's own command and value, so only the data they don't
    // reach is new here.
    lines.extend(focused_attempts_lines(step, content_width, ctx));
    lines.extend(tool_output_sections(step, content_width, ctx, false, now));
    lines.extend(focused_decision_lines(step, content_width, ctx));
    lines.extend(focused_loop_lines(step, content_width, ctx));
    lines.extend(focused_meta_lines(step, content_width, ctx, meta_unfolded));

    lines
}

/// A decision row's own detail (issue #635: "a decision row shows its
/// condition, its mode, the branch it took, and the model's answer
/// for a model-mode condition").
fn decision_detail_lines(
    decision: &oscilloscope_core::screens::SelectedDecision,
    ctx: &DrawCtx,
) -> Vec<Line<'static>> {
    let mut lines = vec![Line::from(decision.label.clone())];
    if let Some(condition) = &decision.condition {
        let mode = match condition.mode {
            oscilloscope_core::plan::ConditionMode::Cel => "cel",
            oscilloscope_core::plan::ConditionMode::Model => "model",
        };
        lines.push(Line::styled(
            format!("{mode}  {}", condition.text),
            Style::default().fg(ctx.theme.dim),
        ));
    }
    match &decision.branch {
        Some(branch) => {
            let mut text = format!("→ {branch}");
            if decision.nothing_ran {
                text.push_str(" (nothing ran)");
            }
            if decision.inferred {
                text.push_str("  (inferred)");
            }
            lines.push(Line::from(text));
        }
        None if decision.nothing_ran => lines.push(Line::from("→ none  (inferred)")),
        None => lines.push(Line::styled(
            "not yet evaluated",
            Style::default().fg(ctx.theme.dim),
        )),
    }
    if let Some(evidence) = &decision.inferred_evidence {
        lines.push(Line::styled(
            evidence.clone(),
            Style::default().fg(ctx.theme.dim),
        ));
    }
    if let Some(answer) = &decision.answer {
        lines.push(Line::from(format!("answer  {answer}")));
    }
    lines
}

/// The story pane (DESIGN.md §2.3's ‘Story · Decisions and
/// Failures’): the run's own notable events, oldest first, the
/// latest line followed while scrolled to the bottom -- each line's
/// own clock stays faint, its glyph takes the same role colour the
/// rail's own stations use, and the rest of the line reads as plain
/// text.
fn draw_flow_story_pane(
    frame: &mut Frame,
    area: Rect,
    screen: &oscilloscope_core::screens::FlowScreen,
    ctx: &DrawCtx,
) {
    let border_color = ctx.theme.border;
    let block = Block::default()
        .borders(Borders::ALL)
        .border_set(ratatui::symbols::border::ROUNDED)
        .title(tape_block_title(
            "Story · Decisions and Failures",
            border_color,
            ctx,
        ))
        .border_style(Style::default().fg(border_color));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    fill_border_rows(frame, inner, border_color);
    let height = inner.height as usize;
    let total = screen.story.len();
    let start = total.saturating_sub(height);
    let content_width = inner.width.saturating_sub(1) as usize;
    let lines: Vec<Line<'static>> = screen.story[start..total]
        .iter()
        .map(|entry| pad_line_to_width(story_entry_line(entry, ctx), content_width, ctx.theme.text))
        .collect();
    frame.render_widget(
        Paragraph::new(lines),
        Rect {
            x: inner.x + 1,
            y: inner.y,
            width: inner.width.saturating_sub(1),
            height: inner.height,
        },
    );
}

/// One Story line's own three-way split (DESIGN.md §2.3): the clock
/// (`fg.faint`), the glyph (the rail's own role colour for `■`/`◆`/
/// `⟳`/`✗`, plain otherwise), and the rest of the line in
/// `fg.default`.
/// The Story pane's own `run started · <name>` (DESIGN.md §2.3,
/// issue #717): the run's own short name, never the full run id
/// `--log` itself writes after it (`"run started  amber-falcon
/// <run-id>"`, [`oscilloscope_core::diff::Differ::diff_event`]'s own
/// `RunStart` line).
fn shorten_run_id(text: &str) -> String {
    let Some(after) = text.strip_prefix("run started  ") else {
        return text.to_string();
    };
    let name = after.split_whitespace().next().unwrap_or(after);
    format!("run started · {name}")
}

fn story_entry_line(entry: &oscilloscope_core::flow::StoryEntry, ctx: &DrawCtx) -> Line<'static> {
    let text = &entry.text;
    let (clock, rest) = match text.split_once(' ') {
        Some((clock, rest)) if clock.len() == 8 && clock.as_bytes()[2] == b':' => {
            (Some(clock), rest)
        }
        _ => (None, text.as_str()),
    };
    let mut chars = rest.chars();
    let glyph = chars.next();
    let mut rest_after_glyph: String = chars.collect();
    let glyph_space = if rest_after_glyph.starts_with(' ') {
        rest_after_glyph.remove(0);
        " "
    } else {
        ""
    };
    let after_glyph: String = shorten_run_id(&rest_after_glyph);
    let glyph_style = match glyph {
        Some('■') => Style::default().fg(ctx.theme.fg_muted),
        Some('◆') | Some('⟳') => Style::default()
            .fg(ctx.theme.accent_secondary)
            .add_modifier(Modifier::BOLD),
        Some('✗') => Style::default().fg(ctx.theme.status_failed),
        Some('▸') if rest_after_glyph.starts_with("warning: ") => {
            Style::default().fg(ctx.theme.warning)
        }
        Some('▸') => Style::default().fg(ctx.theme.status_info),
        _ => Style::default().fg(ctx.theme.text),
    };
    let mut spans = Vec::new();
    if let Some(clock) = clock {
        spans.push(Span::styled(
            format!("{clock} "),
            Style::default().fg(ctx.theme.dim),
        ));
    }
    if let Some(glyph) = glyph {
        spans.push(Span::styled(format!("{glyph}{glyph_space}"), glyph_style));
    }
    spans.push(Span::styled(
        after_glyph,
        Style::default().fg(ctx.theme.text),
    ));
    Line::from(spans)
}

// ---------------------------------------------------------------------
// The Flow rail (screen 2, issue #691, part 3 of #677)
// ---------------------------------------------------------------------

fn flow_key_bar_items(
    area_width: u16,
    selecting_stations: bool,
    timeline: bool,
) -> Vec<(&'static str, &'static str)> {
    // DESIGN.md §6.3g: the rail's own level keys -- `enter` goes a
    // level in, `esc` a level out, `[`/`]` steps a sequential loop's
    // own pass, `↑↓` selects a lane. Issue #704 rule 3, unchanged by
    // the level: with follow off or the run ended, `←→` moves the
    // selected station instead of scrolling the rail, and the bar's
    // own label follows whichever one actually happens. `t` names the
    // view it goes to.
    let mut items = vec![(
        "←→",
        if selecting_stations {
            "Select"
        } else {
            "Scroll"
        },
    )];
    // Below the three-pane threshold (DESIGN.md's own §5, 100×30,
    // the same one the Story pane itself drops below), `↑↓ Lane` goes
    // too -- there's no Story pane left for it to change the
    // selection of.
    if area_width >= 100 {
        items.push(("↑↓", if timeline { "Call" } else { "Lane" }));
    }
    items.push(("enter", "In"));
    items.push(("esc", "Out"));
    items.push(("[/]", "Pass"));
    items.push(("f", "Follow"));
    items.push(("t", if timeline { "Stations" } else { "Timeline" }));
    if area_width >= 80 {
        items.push(("0-3", "Screens"));
    }
    items.push(("?", "Help"));
    items.push(("q", "Quit"));
    items
}

/// §3.2's status line, shared with the Signal's own.
fn draw_flow_status_line(
    frame: &mut Frame,
    area: Rect,
    screen: &oscilloscope_core::screens::FlowScreen,
    header: &oscilloscope_core::render::Header,
    plan_notice: Option<&str>,
    ctx: &DrawCtx,
    now: &str,
) {
    if let Some(notice) = plan_notice {
        draw_plan_notice_status_line(frame, area, notice, ctx);
        return;
    }
    if let Some(spans) = shared_run_chrome_status_spans(&screen.head, header, ctx) {
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
        return;
    }
    let line = FinishedStepLine {
        last: screen.last_finished.as_ref(),
        run: None,
        tokens: true,
        dialog_open: false,
    };
    draw_finished_step_line(frame, area, &line, now, ctx);
}

/// The `▾ Now <clock> · <elapsed>` line (DESIGN.md §2.3), right-
/// aligned above whichever running stations the rail's own content
/// row below it actually lands under.
fn flow_now_text(header: &oscilloscope_core::render::Header, now: &str, ctx: &DrawCtx) -> String {
    let clock = oscilloscope_core::format::format_clock_time(now, ctx.zone).unwrap_or_default();
    format!(
        "▾ Now {clock} · {}",
        oscilloscope_core::format::format_duration(header.elapsed_s)
    )
}

/// Issue #937: a lane's text never runs past the band's edge.
#[cfg(test)]
mod flow_layout_tests {
    use super::*;
    use oscilloscope_core::model::StatusKind;
    use oscilloscope_core::render::RowKind;

    #[test]
    fn selected_pass_lines_scales_its_own_vs_usual_figure() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Dracula);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: false,
        };
        let pass = oscilloscope_core::screens::SelectedPass {
            index: 0,
            label: Some("iter_0".to_string()),
            lane_title: None,
            active_label: "Draft".to_string(),
            active_status: oscilloscope_core::model::RowStatus {
                kind: StatusKind::Done,
                skip_reason: None,
                retrying: false,
            },
            active_elapsed_s: None,
            slot: None,
            steps: vec![oscilloscope_core::screens::SelectedPassStep {
                label: "Draft".to_string(),
                kind: RowKind::Prompt,
                status: oscilloscope_core::model::RowStatus {
                    kind: StatusKind::Done,
                    skip_reason: None,
                    retrying: false,
                },
                sent: 1_200,
                received: 100,
                cached_in: None,
                usual: Some(1_500_000),
                produced: None,
                loop_count_text: None,
            }],
        };
        let lines = selected_pass_lines(&pass, true, 120, &ctx);
        let text: String = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .map(|s| s.content.as_ref())
            .collect();
        assert!(text.contains("vs usual 1.5 Mt"), "{text}");
    }

    /// Issue #627/#780: a pass step whose node reported cached input
    /// shows it right after its own sent figure.
    #[test]
    fn selected_pass_lines_shows_cached_input_after_the_sent_figure() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Dracula);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: false,
        };
        let pass = oscilloscope_core::screens::SelectedPass {
            index: 0,
            label: Some("iter_0".to_string()),
            lane_title: None,
            active_label: "Draft".to_string(),
            active_status: oscilloscope_core::model::RowStatus {
                kind: StatusKind::Done,
                skip_reason: None,
                retrying: false,
            },
            active_elapsed_s: None,
            slot: None,
            steps: vec![oscilloscope_core::screens::SelectedPassStep {
                label: "Draft".to_string(),
                kind: RowKind::Prompt,
                status: oscilloscope_core::model::RowStatus {
                    kind: StatusKind::Done,
                    skip_reason: None,
                    retrying: false,
                },
                sent: 24_900_000,
                received: 125_000,
                cached_in: Some(24_600_000),
                usual: None,
                produced: None,
                loop_count_text: None,
            }],
        };
        let lines = selected_pass_lines(&pass, true, 120, &ctx);
        let text: String = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .map(|s| s.content.as_ref())
            .collect();
        assert!(text.contains("↑24.9M (24.6 Mt cached) ↓125k"), "{text}");

        // At a narrow width the parenthetical drops, never cutting
        // the sent/received figures' own digits.
        let narrow_lines = selected_pass_lines(&pass, true, 30, &ctx);
        let narrow_text: String = narrow_lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .map(|s| s.content.as_ref())
            .collect();
        assert!(!narrow_text.contains("cached"), "{narrow_text}");
        assert!(narrow_text.contains("↑24.9M ↓125k"), "{narrow_text}");
    }
}

/// The cells a longer breadcrumb keeps beside a track of one row.
const MIN_BREADCRUMB_WIDTH: usize = 20;

#[allow(clippy::too_many_arguments)]
fn draw_flow_track_pane(
    frame: &mut Frame,
    area: Rect,
    screen: &oscilloscope_core::screens::FlowScreen,
    header: &oscilloscope_core::render::Header,
    app: &mut App,
    agent_in_pane: bool,
    border_color: Color,
    ctx: &DrawCtx,
    now: &str,
) {
    let mut title = format!(
        "Flow · {}/{} · ▰ = {} t",
        header.effects_done,
        header.effects_planned.unwrap_or(header.effects_done),
        screen.unit
    );
    // Once the run has ended, there is nothing left to follow --
    // the title drops the word on its own, the same instant the
    // run does, never waiting on the next key press to notice.
    let nothing_to_follow = matches!(
        screen.head,
        oscilloscope_core::screens::TapeHead::Ended { .. }
            | oscilloscope_core::screens::TapeHead::Failed { .. }
    );
    if app.follow && !nothing_to_follow && area.width >= 100 {
        title.push_str(" · Following");
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_set(ratatui::symbols::border::ROUNDED)
        .title(tape_block_title(&title, border_color, ctx))
        .border_style(Style::default().fg(border_color));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    fill_border_rows(frame, inner, border_color);

    // DESIGN.md §6.3g: the breadcrumb above the rail, naming every
    // container down to the level actually drawn that is one of
    // several steps of its own parent, every loop with its own
    // progress; "run" alone at the run's own level. "run" itself
    // and the `›` separators are muted; each segment's own name
    // and progress stay at full text brightness. Cut from the left
    // with `⋯`, keeping the innermost levels, once it does not fit
    // -- never a plain paragraph's own hard clip on the right.
    // The timeline is the last of them.
    let timeline = screen.timeline.as_ref().filter(|_| app.flow_timeline);
    let mut breadcrumb = screen.breadcrumb.clone();
    breadcrumb.extend(timeline.map(|_| "timeline".to_string()));
    // Below 100 columns the track is one glyph for each phase, on the
    // breadcrumb's row (`design/tui-design.md` §5).
    let track_row = (area.width < 100 && timeline.is_none()).then(|| {
        let names = breadcrumb
            .iter()
            .map(|name| 3 + oscilloscope_core::names::display_width(name));
        let whole = 4 + names.sum::<usize>();
        let kept = whole.min(MIN_BREADCRUMB_WIDTH) + 3;
        let room = (inner.width as usize).saturating_sub(kept);
        crate::flow_track::one_row_track(&screen.track, room, ctx.theme)
    });
    // Two blanks between them and one at the pane's edge.
    let beside = track_row
        .as_ref()
        .map_or(0, |row| crate::flow_track::spans_width(row) + 3);
    let breadcrumb_spans = flow_breadcrumb_spans(
        &breadcrumb,
        (inner.width as usize).saturating_sub(beside),
        Style::default().fg(ctx.theme.fg_muted),
        Style::default().fg(ctx.theme.dim),
        Style::default().fg(ctx.theme.text),
    );
    let area_above_totals = Rect {
        height: inner.height.saturating_sub(2),
        ..inner
    };
    let drawn = if let Some(timeline) = timeline {
        let following = app.follow && !nothing_to_follow;
        crate::flow_timeline::draw_timeline(
            frame,
            area_above_totals,
            timeline,
            breadcrumb_spans,
            &crate::flow_timeline::View {
                scroll: app.flow_scroll,
                selected: app.selected_path.as_deref().filter(|_| !following),
                followed: app.flow_followed_row.as_deref(),
            },
            border_color,
            ctx.theme,
        )
    } else {
        let now = flow_now_text(header, now, ctx);
        let head = match track_row {
            Some(row) => crate::flow_track::Head::OneRow(row),
            None => crate::flow_track::Head::Stations {
                now: now.trim_end(),
            },
        };
        crate::flow_track::draw_track(
            frame,
            area_above_totals,
            &screen.track,
            breadcrumb_spans,
            head,
            app.flow_scroll,
            agent_in_pane,
            border_color,
            ctx.theme,
            ctx.zone,
        )
    };
    app.flow_scroll = app.flow_scroll.min(drawn.max_scroll);
    // What `←→` and `↑↓` select next: only what is on the screen.
    app.flow_phase_stations = drawn.stations;
    app.flow_opened_rows = drawn.rows;
    app.flow_followed_call = drawn.followed;
    let sep_y = inner.y + inner.height.saturating_sub(2);
    frame.buffer_mut().set_string(
        inner.x,
        sep_y,
        "─".repeat(inner.width as usize),
        Style::default().fg(ctx.theme.border),
    );
    draw_totals_row(
        frame,
        Rect {
            x: inner.x,
            y: sep_y + 1,
            width: inner.width,
            height: 1,
        },
        header,
        if area.width < 100 {
            TotalsRowForm::Short
        } else {
            TotalsRowForm::Full
        },
        None,
        Some(border_color),
        ctx,
    );
}

/// Screen 2 (`Flow`, issue #691, part 3 of #677): the rail, the
/// selected pass or station below it, and the Story pane -- draws
/// its own header band, status line and key bar, the same self-
/// contained way the Tape and Signal already do.
#[allow(clippy::too_many_arguments)]
fn draw_flow(
    frame: &mut Frame,
    full_area: Rect,
    screen: &oscilloscope_core::screens::FlowScreen,
    header: &oscilloscope_core::render::Header,
    app: &mut App,
    transcript_view: Option<&oscilloscope_core::transcript::TranscriptView>,
    ctx: &DrawCtx,
    icon_frame: u64,
    now: &str,
) {
    if full_area.width < MIN_WIDTH || full_area.height < MIN_HEIGHT {
        draw_too_small(frame, full_area, ctx);
        return;
    }
    // §4: below 80 columns only the Tape is offered.
    if full_area.width < 80 {
        app.screen = oscilloscope_core::screens::Screen::Tape;
        return;
    }
    app.flow_has_selection = screen.selected_pass.is_some()
        || screen.selected_step.is_some()
        || screen.selected_decision.is_some();
    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(5),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(full_area);
    draw_tape_header_band(frame, sections[0], header, "FLOW", now, icon_frame, ctx);
    draw_flow_status_line(
        frame,
        sections[2],
        screen,
        header,
        app.status_notice(),
        ctx,
        now,
    );
    let key_bar_items = if app.tape_fullscreen_step {
        fullscreen_step_key_bar_items(full_area.width >= 80)
    } else {
        let run_ended = matches!(
            screen.head,
            oscilloscope_core::screens::TapeHead::Ended { .. }
                | oscilloscope_core::screens::TapeHead::Failed { .. }
        );
        flow_key_bar_items(full_area.width, !app.follow || run_ended, app.flow_timeline)
    };
    draw_key_bar(frame, sections[3], &key_bar_items, ctx);

    let body = sections[1];
    // §5: the Story pane needs 100 columns and 30 rows both -- the
    // same tier the frame `flow--build--80x24` drops it at.
    let wide = full_area.width >= 100 && full_area.height >= 30;
    // Issue #704 rule 4: a plain station's own full-screen step
    // reads the same shared renderer the Signal's and Store's
    // already do (every section, the transcript in full, never the
    // Selected pane's own shorter `flow_selected_step_lines`, which
    // stays exactly as it was for the small, non-full-screen pane
    // below) -- a pass or a decision has no such step of its own
    // (`FocusDetail::Loop`/`Decision` belong to the *host* row, not
    // to one of a loop's own passes), so those two keep their own
    // panes even in full screen.
    if app.tape_fullscreen_step && screen.selected_step.is_some() {
        draw_focused_step_detail(
            frame,
            body,
            screen.selected_step.as_ref(),
            transcript_view,
            now,
            app,
            ctx,
        );
        return;
    }
    if app.tape_fullscreen_step
        && (screen.selected_pass.is_some() || screen.selected_decision.is_some())
    {
        draw_flow_selected_pane(
            frame,
            body,
            wide,
            screen,
            header,
            app,
            transcript_view,
            ctx,
            now,
        );
        return;
    }
    let base_panes_height = if wide { 8 } else { 4 };
    // DESIGN.md's own frame fixes this at 120×30 and 80×24; a
    // taller terminal gives the extra rows to the Selected/Story
    // panes rather than only the rail, so a step's own `produced:`
    // isn't cut off merely because the terminal is tall.
    let panes_height = base_panes_height + full_area.height.saturating_sub(30) / 2;
    let rows_split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(5), Constraint::Length(panes_height)])
        .split(body);
    // DESIGN.md's own frame: 62/58 at 120 columns -- scaled by the
    // same ratio at every other wide width, since nothing ties this
    // split to a rounder fraction.
    let pass_width = (rows_split[1].width as u32 * 31 / 60) as u16;
    let (selected_area, story_area) = if wide {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(pass_width), Constraint::Min(0)])
            .split(rows_split[1]);
        (cols[0], Some(cols[1]))
    } else {
        (rows_split[1], None)
    };
    // `■ Start` selected shows the run's own pane, so a lone agent's
    // rows stay on the track then.
    let agent_in_pane = app.selected_path.as_deref() != Some("prime")
        && lone_agent_in_pane(screen, selected_area, ctx).is_some();
    draw_flow_track_pane(
        frame,
        rows_split[0],
        screen,
        header,
        app,
        agent_in_pane,
        ctx.theme.border_focused,
        ctx,
        now,
    );
    draw_flow_selected_pane(
        frame,
        selected_area,
        wide,
        screen,
        header,
        app,
        transcript_view,
        ctx,
        now,
    );
    if let Some(area) = story_area {
        draw_flow_story_pane(frame, area, screen, ctx);
    }
}

#[cfg(test)]
mod golden_tests {
    use super::*;
    use electricity_bytecode::{
        EffectPath, Escape, LeafKind, LoopFlow, LoopId, LoopSpec, NodeKind, OnError, Op, ParamNode,
        Program, PromptContent, PromptOp, PromptType, Region, TemplateText, ToolOp,
    };

    use oscilloscope_core::model::{ProcessState, RunModel};
    use oscilloscope_core::observe::Event;
    use oscilloscope_core::plan::PlanTree;
    use oscilloscope_core::render;

    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use serde_json::{Value, json};

    use crate::keys::App;

    fn tool(path: EffectPath, name: &str, on_error: OnError) -> Op {
        Op {
            path,
            name: Some(name.to_string()),
            kind: NodeKind::Leaf(Box::new(LeafKind::Tool(ToolOp {
                provider: "shell".to_string(),
                params: ParamNode::Literal(electricity_value::Value::None),
                params_json: None,
                prompt: None,
                model: None,
                timeout_ms: None,
                retries: Default::default(),
                expect: None,
                description: None,
                group: None,
                prompt_file: None,
                limited: false,
                secret_headers: indexmap::IndexMap::new(),
                confine_to: None,
            }))),
            on_error,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        }
    }

    fn prompt(path: EffectPath, name: &str) -> Op {
        Op {
            path,
            name: Some(name.to_string()),
            kind: NodeKind::Leaf(Box::new(LeafKind::Prompt(PromptOp {
                content: PromptContent::Template(TemplateText::new("hi", false, Escape::None)),
                prompt_type: PromptType::Text,
                schema: None,
                model: None,
                provider: None,
                provider_fallbacks: Vec::new(),
                routing_override: None,
                model_params: None,
                timeout_ms: None,
                deterministic: false,
                inputs: None,
                assets: Vec::new(),
                retries: None,
                description: None,
                group: None,
                split_budget_tokens: None,
                split_enabled: None,
                split_max_parts: None,
                split_separator: None,
                split_merge_template: None,
            }))),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        }
    }

    /// A plan shared by every golden test below (DESIGN.md §6.3): a
    /// chain of two leaves (`a` fails the run, `b`'s own failure is
    /// handled) followed by a named tree loop (`fan`, `max_concurrency
    /// 2`) with one leaf body (`nap`) -- enough to exercise every
    /// glyph the issue's acceptance list calls for from one plan.
    fn sample_plan() -> PlanTree {
        let root_path = EffectPath::root();
        let a_path = root_path.clone().push_name("a");
        let b_path = root_path.clone().push_name("b");
        let fan_path = root_path.clone().push_name("fan");
        let pass_path = fan_path.clone().push_pass(LoopId(0));
        let nap_path = pass_path.push_name("nap");

        let root = Op {
            path: root_path,
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Block {
                ops: vec![
                    tool(a_path, "a", OnError::Fail),
                    tool(b_path, "b", OnError::Continue),
                    Op {
                        path: fan_path,
                        name: Some("fan".to_string()),
                        kind: NodeKind::Control(Region::Loop {
                            name: Some("fan".to_string()),
                            spec: LoopSpec::Each {
                                in_path: "prime.items".to_string(),
                                as_name: "item".to_string(),
                                truncate: false,
                            },
                            body: Box::new(Region::Block {
                                ops: vec![tool(nap_path, "nap", OnError::Fail)],
                                overlay: true,
                            }),
                            flow: LoopFlow::Tree,
                            max_concurrency: Some(2),
                            max_iterations: None,
                            min_iterations: 0,
                            collect: None,
                        }),
                        on_error: OnError::Fail,
                        labels: None,
                        enabled: true,
                        resume_mode: electricity_bytecode::ResumeMode::Continue,
                        label: None,
                    },
                ],
                overlay: false,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let program = Program {
            root,
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        PlanTree::from_program(&program)
    }

    /// A named *static* tree dynamic (`fan`, `max_concurrency 1`,
    /// two branches `a`/`b`) -- unlike `sample_plan`'s own `each` loop
    /// (a data-dependent pass count the compiler can't enumerate
    /// ahead of time), both branches have a real path of their own in
    /// the plan, so an unobserved one still gets its own row (a
    /// queued ◌ row).
    fn tree_dynamic_plan() -> PlanTree {
        let root_path = EffectPath::root();
        let fan_path = root_path.clone().push_name("fan");
        let branch_a = fan_path.clone().push_name("a");
        let branch_b = fan_path.clone().push_name("b");
        let root = Op {
            path: root_path,
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Block {
                ops: vec![Op {
                    path: fan_path,
                    name: Some("fan".to_string()),
                    kind: NodeKind::Control(Region::Parallel {
                        branches: vec![
                            tool(branch_a, "a", OnError::Fail),
                            tool(branch_b, "b", OnError::Fail),
                        ],
                        max_concurrency: Some(1),
                        stop_on_error: false,
                    }),
                    on_error: OnError::Fail,
                    labels: None,
                    enabled: true,
                    resume_mode: electricity_bytecode::ResumeMode::Continue,
                    label: None,
                }],
                overlay: false,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let program = Program {
            root,
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        PlanTree::from_program(&program)
    }

    /// A minimal running agent [`oscilloscope_core::screens::FocusedStep`]
    /// (issue #703), for `agent_block_lines`'s own unit tests -- every
    /// field this module itself never reads stays at its own default.
    fn agent_focused_step(
        live: Option<oscilloscope_core::model::AgentLive>,
        stopped: bool,
        current_tool_elapsed_s: Option<f64>,
        status_kind: StatusKind,
    ) -> oscilloscope_core::screens::FocusedStep {
        use oscilloscope_core::model::RowStatus;
        use oscilloscope_core::screens::{AGENT_LIVE_DATA_NOTE, FocusDetail, FocusedStep};
        FocusedStep {
            path: "prime.agent1".to_string(),
            breadcrumb: "agent1".to_string(),
            kind_label: "agent",
            provider_or_model: None,
            since_ts: None,
            finished_ts: None,
            elapsed_s: None,
            detail: FocusDetail::Agent {
                asked: None,
                live: live.map(Box::new),
                stopped,
                quiet_s: None,
                current_tool_elapsed_s,
                note: AGENT_LIVE_DATA_NOTE,
                raw_transcript: None,
                raw_files_changed: None,
                raw_turns: None,
                raw_tool_calls: None,
                raw_tool_counts: Default::default(),
                raw_lines_added: None,
                raw_lines_removed: None,
                raw_context_tokens: None,
                raw_context_window: None,
            },
            status: RowStatus {
                kind: status_kind,
                skip_reason: None,
                retrying: false,
            },
            error: None,
            value: None,
            received: None,
            tokens: None,
            cost_usd: None,
            tokens_cached_in: None,
            value_full: None,
            prompt_sent_full: None,
            params_rendered_full: None,
            usual_tokens: None,
            share_pct: None,
            attempts: Vec::new(),
            retries_used: None,
            meta_extra: Vec::new(),
            usual_busy_p50_s: None,
            usual_busy_p90_s: None,
            description: None,
        }
    }

    /// Issue #716: a shell tool step's own `FocusedStep`, running or
    /// finished -- every field this module's own tests don't read
    /// stays at a value that would otherwise never show (`None`/
    /// empty), the same convention `agent_focused_step` already
    /// uses.
    fn tool_focused_step(running: bool) -> oscilloscope_core::screens::FocusedStep {
        use oscilloscope_core::model::RowStatus;
        use oscilloscope_core::screens::{FocusDetail, FocusedStep};
        FocusedStep {
            path: "prime.build".to_string(),
            breadcrumb: "build".to_string(),
            kind_label: "tool",
            provider_or_model: Some("shell".to_string()),
            since_ts: None,
            finished_ts: (!running).then(|| "2026-01-01T00:02:00Z".to_string()),
            elapsed_s: Some(114.0),
            detail: FocusDetail::Tool {
                command: Some("make build --release".to_string()),
                exit_code: (!running).then_some(0),
                stdout: (!running).then(|| "compiling\nlinking\ndone".to_string()),
                stderr: None,
                live: None,
                http_request: None,
                http_response: None,
            },
            status: RowStatus {
                kind: if running {
                    StatusKind::Running
                } else {
                    StatusKind::Done
                },
                skip_reason: None,
                retrying: false,
            },
            error: None,
            value: None,
            received: None,
            tokens: None,
            cost_usd: None,
            tokens_cached_in: None,
            value_full: None,
            prompt_sent_full: None,
            params_rendered_full: None,
            usual_tokens: None,
            share_pct: None,
            attempts: Vec::new(),
            retries_used: None,
            meta_extra: Vec::new(),
            usual_busy_p50_s: running.then_some(30.2),
            usual_busy_p90_s: None,
            description: None,
        }
    }

    /// An `http` tool step's own finished `FocusedStep` -- `Command`/
    /// `Exit` stay `None` (an http call's own params have neither),
    /// `Request`/`Response` carry the call and its reply summary.
    fn http_focused_step() -> oscilloscope_core::screens::FocusedStep {
        use oscilloscope_core::model::RowStatus;
        use oscilloscope_core::screens::{FocusDetail, FocusedStep};
        FocusedStep {
            path: "prime.fetch".to_string(),
            breadcrumb: "fetch".to_string(),
            kind_label: "tool",
            provider_or_model: Some("http".to_string()),
            since_ts: None,
            finished_ts: Some("2026-01-01T00:00:01Z".to_string()),
            elapsed_s: Some(1.2),
            detail: FocusDetail::Tool {
                command: None,
                exit_code: None,
                stdout: None,
                stderr: None,
                live: None,
                http_request: Some("POST example.com/widgets".to_string()),
                http_response: Some("200 · 2 widgets".to_string()),
            },
            status: RowStatus {
                kind: StatusKind::Done,
                skip_reason: None,
                retrying: false,
            },
            error: None,
            value: None,
            received: None,
            tokens: None,
            cost_usd: None,
            tokens_cached_in: None,
            value_full: None,
            prompt_sent_full: None,
            params_rendered_full: None,
            usual_tokens: None,
            share_pct: None,
            attempts: Vec::new(),
            retries_used: None,
            meta_extra: Vec::new(),
            usual_busy_p50_s: None,
            usual_busy_p90_s: None,
            description: None,
        }
    }

    /// `tool_focused_step`'s own minimal [`oscilloscope_core::
    /// screens::TapeScreen`], with it selected -- every field `tape_
    /// normal_detail_lines` doesn't read stays empty/`None`.
    fn tool_tape_screen(
        step: oscilloscope_core::screens::FocusedStep,
    ) -> oscilloscope_core::screens::TapeScreen {
        use oscilloscope_core::screens::{TapeHead, TapeScreen, TapeSelectedDetail};
        TapeScreen {
            record: Default::default(),
            last_finished: None,
            unit: 50,
            items: Vec::new(),
            done: 0,
            running: 0,
            ahead: 0,
            head: TapeHead::Normal,
            selected_breadcrumb: Some(step.breadcrumb.clone()),
            selected: Some(step),
            selected_usual: None,
            selected_share_pct: None,
            selected_detail: Some(TapeSelectedDetail::default()),
            starting_detail: None,
            ended_detail: None,
            failed_detail: None,
        }
    }

    /// Issue #716: a running shell step's own detail pane shows its
    /// full command and its elapsed time against its usual busy
    /// time, but nothing of its output yet -- with no `meta.live`
    /// (issue #741) at all here, there is nothing to show of its
    /// output until it finishes.
    #[test]
    fn tool_detail_pane_shows_the_command_and_usual_busy_time_while_running() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let screen = tool_tape_screen(tool_focused_step(true));
        let text = agent_block_lines_text(&tape_normal_detail_lines(
            &screen,
            80,
            40,
            None,
            "2026-01-01T00:01:54Z",
            false,
            DetailView::Beside,
            &ctx,
        ));
        assert!(text.contains("Command"), "{text}");
        assert!(text.contains("make build --release"), "{text}");
        assert!(text.contains("1m54s"), "{text}");
        assert!(text.contains("usual 30.2s"), "{text}");
        assert!(!text.contains("Exit"), "{text}");
        assert!(!text.contains("Output"), "{text}");
        assert!(!text.contains("compiling"), "{text}");
    }

    /// Issue #716: a finished shell step's own detail pane adds its
    /// exit code and an `── Output ───` section with its stdout.
    #[test]
    fn tool_detail_pane_shows_the_exit_code_and_output_once_finished() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let screen = tool_tape_screen(tool_focused_step(false));
        let text = agent_block_lines_text(&tape_normal_detail_lines(
            &screen,
            80,
            40,
            None,
            "2026-01-01T00:02:30Z",
            false,
            DetailView::Beside,
            &ctx,
        ));
        assert!(text.contains("Command"), "{text}");
        assert!(text.contains("make build --release"), "{text}");
        assert!(text.contains("Exit"), "{text}");
        assert!(text.contains("── Output"), "{text}",);
        assert!(text.contains("compiling"), "{text}");
        assert!(text.contains("linking"), "{text}");
        assert!(!text.contains("usual"), "{text}");
    }

    /// Issue #741: a running tool step's own detail pane shows its
    /// `meta.live` tails as `── Output (live) ───`/`── Errors (live)
    /// ───` sections instead of the finished `── Output ───`/`──
    /// Errors ───` ones -- fresh (`updated_at` within 5 seconds of
    /// `now`), no `ago` suffix on the title.
    #[test]
    fn tool_detail_pane_shows_live_output_and_errors_sections_while_fresh() {
        use oscilloscope_core::model::ToolLive;
        use oscilloscope_core::screens::FocusDetail;
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut step = tool_focused_step(true);
        let FocusDetail::Tool { live, .. } = &mut step.detail else {
            unreachable!()
        };
        *live = Some(Box::new(ToolLive {
            started_at: Some("2026-01-01T00:00:00Z".to_string()),
            updated_at: Some("2026-01-01T00:01:54Z".to_string()),
            stdout_tail: "compiling\nlinking".to_string(),
            stderr_tail: "a warning".to_string(),
            stdout_bytes: Some(1234),
            stderr_bytes: Some(12),
        }));
        let screen = tool_tape_screen(step);
        let text = agent_block_lines_text(&tape_normal_detail_lines(
            &screen,
            80,
            40,
            None,
            "2026-01-01T00:01:54Z",
            false,
            DetailView::Beside,
            &ctx,
        ));
        assert!(text.contains("── Output (live) "), "{text}");
        assert!(text.contains("── Errors (live) "), "{text}");
        assert!(text.contains("compiling"), "{text}");
        assert!(text.contains("linking"), "{text}");
        assert!(text.contains("a warning"), "{text}");
        assert!(!text.contains("ago"), "{text}");
        assert!(!text.contains("── Output ─"), "{text}");
    }

    /// Issue #741: once a live tail's own `updated_at` is more than 5
    /// seconds old, a muted `updated {n} ago` line appears right under
    /// the section's own rule -- the same heartbeat rule
    /// `AgentLive::is_recent` already uses, applied to a subprocess
    /// tool's tail instead. An empty `stderr_tail` gets no
    /// `── Errors (live) ───` section at all.
    #[test]
    fn tool_detail_pane_marks_a_stale_live_tail_with_an_updated_ago_line() {
        use oscilloscope_core::model::ToolLive;
        use oscilloscope_core::screens::FocusDetail;
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut step = tool_focused_step(true);
        let FocusDetail::Tool { live, .. } = &mut step.detail else {
            unreachable!()
        };
        *live = Some(Box::new(ToolLive {
            started_at: Some("2026-01-01T00:00:00Z".to_string()),
            updated_at: Some("2026-01-01T00:01:00Z".to_string()),
            stdout_tail: "compiling".to_string(),
            stderr_tail: String::new(),
            stdout_bytes: Some(1234),
            stderr_bytes: Some(0),
        }));
        let screen = tool_tape_screen(step);
        let text = agent_block_lines_text(&tape_normal_detail_lines(
            &screen,
            80,
            40,
            None,
            "2026-01-01T00:01:54Z",
            false,
            DetailView::Beside,
            &ctx,
        ));
        assert!(text.contains("── Output (live) ─"), "{text}");
        assert!(text.contains("updated 54.0s ago"), "{text}");
        assert!(!text.contains("· 54.0s ago"), "{text}");
        assert!(!text.contains("Errors"), "{text}");
    }

    /// Issue #864: an `http` tool's own pane right-aligns every key
    /// to `Response`, its widest -- `Status`, `Type` and `Request`
    /// each start their own value at the same column `Response`'s
    /// does, not one cell to its left.
    #[test]
    fn http_tool_detail_pane_starts_every_value_at_the_same_column() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let screen = tool_tape_screen(http_focused_step());
        let lines = tape_normal_detail_lines(
            &screen,
            80,
            40,
            None,
            "2026-01-01T00:00:01Z",
            false,
            DetailView::Beside,
            &ctx,
        );
        let value_col = |label: &str| {
            lines
                .iter()
                .map(|l| l.to_string())
                .find(|l| l.trim_start().starts_with(label))
                .map(|l| l.find(label).unwrap() + label.len())
                .unwrap_or_else(|| panic!("no {label} line in detail pane"))
        };
        let status_col = value_col("Status");
        let type_col = value_col("Type");
        let request_col = value_col("Request");
        let response_col = value_col("Response");
        assert_eq!(
            status_col, response_col,
            "Status: {status_col} Response: {response_col}"
        );
        assert_eq!(
            type_col, response_col,
            "Type: {type_col} Response: {response_col}"
        );
        assert_eq!(
            request_col, response_col,
            "Request: {request_col} Response: {response_col}"
        );
    }

    /// Issue #716: the selected effect's own `description:` comes
    /// first, wrapped in full, ahead of every field.
    #[test]
    fn tape_normal_detail_lines_shows_the_description_first() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut screen = tool_tape_screen(tool_focused_step(true));
        screen.selected_detail = Some(oscilloscope_core::screens::TapeSelectedDetail {
            description: Some("Builds the release binary.".to_string()),
            ..Default::default()
        });
        let lines = tape_normal_detail_lines(
            &screen,
            80,
            40,
            None,
            "2026-01-01T00:01:54Z",
            false,
            DetailView::Beside,
            &ctx,
        );
        let first_text = lines[0].to_string();
        assert!(
            first_text
                .trim_start()
                .starts_with("Builds the release binary."),
            "{first_text}"
        );
        let text = agent_block_lines_text(&lines);
        let description_pos = text.find("Builds the release binary.").unwrap();
        let status_pos = text.find("Status").unwrap();
        assert!(description_pos < status_pos, "{text}");
    }

    const LONG_DESCRIPTION: &str =
        "Builds the release binary with every optional feature turned on for the nightly channel.";

    /// The Flow's Selected pane, `width` columns by 14 rows, for a
    /// plain station selected -- each row's own text, borders and
    /// trailing blanks trimmed.
    fn flow_selected_pane_rows(
        step: oscilloscope_core::screens::FocusedStep,
        width: u16,
    ) -> Vec<String> {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let screen = oscilloscope_core::screens::FlowScreen {
            rail: Default::default(),
            level: String::new(),
            track: Default::default(),
            timeline: None,
            breadcrumb: Vec::new(),
            level_neighbours: (None, None),
            unit: 0,
            story: Vec::new(),
            selected_pass: None,
            selected_decision: None,
            selected_step: Some(step),
            last_finished: None,
            head: Default::default(),
        };
        let header = test_run_header(None, None);
        let mut app = crate::keys::App::new(false);
        let mut terminal = Terminal::new(TestBackend::new(width, 14)).unwrap();
        terminal
            .draw(|f| {
                draw_flow_selected_pane(
                    f,
                    f.area(),
                    true,
                    &screen,
                    &header,
                    &mut app,
                    None,
                    &ctx,
                    "2026-01-01T00:01:54Z",
                )
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        (1..buffer.area.height - 1)
            .map(|y| {
                let row: String = (1..buffer.area.width - 1)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect();
                row.trim().to_string()
            })
            .collect()
    }

    /// Issue #909: the Flow's Selected pane shows the selected step's
    /// own `description:` first, wrapped to the pane, then a blank
    /// row, then the step's own lines.
    #[test]
    fn flow_selected_pane_shows_the_description_first_wrapped_to_the_pane() {
        let mut step = tool_focused_step(true);
        step.description = Some(LONG_DESCRIPTION.to_string());
        let rows = flow_selected_pane_rows(step, 40);
        // Inner width 38, less the one-cell gutter: 37 cells of text.
        assert_eq!(
            rows[..4],
            [
                "Builds the release binary with every",
                "optional feature turned on for the",
                "nightly channel.",
                "",
            ],
            "{rows:#?}"
        );
        assert_eq!(rows[4], "build", "{rows:#?}");
    }

    /// Issue #909: a step with no `description:` starts the Flow's
    /// Selected pane with its own breadcrumb, nothing above it.
    #[test]
    fn flow_selected_pane_without_a_description_starts_with_the_breadcrumb() {
        let rows = flow_selected_pane_rows(tool_focused_step(true), 40);
        assert_eq!(rows[0], "build", "{rows:#?}");
        assert_eq!(rows[1], "tool · shell", "{rows:#?}");
    }

    /// The Signal with its full-screen step open (`enter`), at
    /// `width` x 24 -- each body row's own text, the header band,
    /// status line and key bar left out, borders and trailing blanks
    /// trimmed.
    fn signal_step_pane_rows(
        step: oscilloscope_core::screens::FocusedStep,
        width: u16,
    ) -> Vec<String> {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let plan = oscilloscope_core::plan::PlanTree::empty();
        let mut model = oscilloscope_core::model::RunModel::new();
        let rendered = oscilloscope_core::render::build(
            "do.yml",
            "cof",
            &plan,
            &mut model,
            None,
            oscilloscope_core::model::ProcessState::Running,
            5.0,
            "t1",
            &[],
        );
        let header = rendered.header;
        let source = oscilloscope_core::spending::SpendingSource {
            rows: &rendered.rows,
            flat: &Default::default(),
            plan: &plan,
            header: &header,
            state: None,
            model: &model,
            now: "t1",
        };
        let screen = oscilloscope_core::spending_screen::SpendingScreen {
            open_step: Some(step),
            ..oscilloscope_core::spending_screen::SpendingScreen::build(
                &source,
                &rendered.rows,
                None,
            )
        };
        let mut app = crate::keys::App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Signal;
        app.tape_fullscreen_step = true;
        let mut terminal = Terminal::new(TestBackend::new(width, 24)).unwrap();
        terminal
            .draw(|f| {
                draw_signal(
                    f,
                    f.area(),
                    &screen,
                    &header,
                    &mut app,
                    None,
                    &ctx,
                    0,
                    "2026-01-01T00:01:54Z",
                )
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        // Row 0 is the header band, row 1 the pane's own top border;
        // the last three rows are its bottom border, the status line
        // and the key bar.
        (2..buffer.area.height - 3)
            .map(|y| {
                let row: String = (1..buffer.area.width - 1)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect();
                row.trim().to_string()
            })
            .collect()
    }

    /// Issue #909: the Signal's step pane (its full-screen step)
    /// shows the selected step's own `description:` first, wrapped
    /// to the pane, then a blank row, then Status.
    #[test]
    fn signal_step_pane_shows_the_description_first_wrapped_to_the_pane() {
        let mut step = tool_focused_step(true);
        step.description = Some(format!("{LONG_DESCRIPTION} {LONG_DESCRIPTION}"));
        let rows = signal_step_pane_rows(step, 80);
        // Inner width 78, less the one-cell gutter: 77 cells of text.
        assert_eq!(
            rows[..4],
            [
                "Builds the release binary with every optional feature turned on for the",
                "nightly channel. Builds the release binary with every optional feature turned",
                "on for the nightly channel.",
                "",
            ],
            "{rows:#?}"
        );
        assert!(rows[4].starts_with("Status"), "{rows:#?}");
    }

    /// Issue #909: a step with no `description:` starts the Signal's
    /// step pane with its own Status field, nothing above it.
    #[test]
    fn signal_step_pane_without_a_description_starts_with_status() {
        let rows = signal_step_pane_rows(tool_focused_step(true), 80);
        assert!(rows[0].starts_with("Status"), "{rows:#?}");
    }

    /// Issue #627/#780: a finished step whose node reported cached
    /// input shows it on its own `Cached` line right under Tokens,
    /// at the real 120x30 detail-pane width (`design/tui-design.md`
    /// §2.1's own 44 columns) -- the Tape detail pane and the Tape's
    /// own full-screen step share this same renderer.
    #[test]
    fn tape_normal_detail_lines_shows_a_cached_line_under_tokens() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut screen = tool_tape_screen(tool_focused_step(false));
        screen.selected_detail = Some(oscilloscope_core::screens::TapeSelectedDetail {
            tokens_sent: Some(24_900_000),
            tokens_received: Some(125_000),
            tokens_cached_in: Some(24_600_000),
            ..Default::default()
        });
        let text = agent_block_lines_text(&tape_normal_detail_lines(
            &screen,
            44,
            40,
            None,
            "2026-01-01T00:01:54Z",
            false,
            DetailView::Beside,
            &ctx,
        ));
        assert!(text.contains("↑24.9M ↓125k"), "{text}");
        assert!(!text.contains("cached)"), "{text}");
        assert!(
            text.contains("Cached") && text.contains("24.6 Mt"),
            "{text}"
        );
    }

    /// With no cached input reported at all, no `Cached` line draws.
    #[test]
    fn tape_normal_detail_lines_has_no_cached_line_with_no_cached_input() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut screen = tool_tape_screen(tool_focused_step(false));
        screen.selected_detail = Some(oscilloscope_core::screens::TapeSelectedDetail {
            tokens_sent: Some(24_900_000),
            tokens_received: Some(125_000),
            tokens_cached_in: None,
            ..Default::default()
        });
        let text = agent_block_lines_text(&tape_normal_detail_lines(
            &screen,
            44,
            40,
            None,
            "2026-01-01T00:01:54Z",
            false,
            DetailView::Beside,
            &ctx,
        ));
        assert!(!text.contains("Cached"), "{text}");
    }

    /// Issue #716: a repeated word drops from the Type field --
    /// `agent` for both the kind and its own provider reads `agent`
    /// alone, never `agent · agent`.
    #[test]
    fn tape_normal_detail_lines_drops_a_type_word_repeated_as_its_own_provider() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut step = agent_focused_step(None, false, None, StatusKind::Done);
        step.provider_or_model = Some("agent".to_string());
        let screen = tool_tape_screen(step);
        let text = agent_block_lines_text(&tape_normal_detail_lines(
            &screen,
            80,
            40,
            None,
            "2026-01-01T00:01:54Z",
            false,
            DetailView::Beside,
            &ctx,
        ));
        assert!(!text.contains("agent · agent"), "{text}");
        assert!(text.contains("Type  agent"), "{text}");
    }

    /// A prompt's own detail pane, `Reply`/`Reply So Far` and
    /// `Prompt Sent` set to the given number of word-wrapped lines
    /// each (one short sentence per line, so `tape_word_wrap` never
    /// folds two together).
    fn prompt_detail_tape_screen(
        reply_lines: usize,
        prompt_sent_lines: usize,
    ) -> oscilloscope_core::screens::TapeScreen {
        use oscilloscope_core::model::RowStatus;
        use oscilloscope_core::screens::{
            FocusDetail, FocusedStep, TapeHead, TapeScreen, TapeSelectedDetail,
        };
        let lines_of = |n: usize, word: &str| {
            (1..=n)
                .map(|i| format!("{word} number {i} of the text."))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let step = FocusedStep {
            path: "prime.ask".to_string(),
            breadcrumb: "ask".to_string(),
            kind_label: "prompt",
            provider_or_model: None,
            since_ts: None,
            finished_ts: Some("2026-01-01T00:00:05Z".to_string()),
            elapsed_s: Some(5.0),
            detail: FocusDetail::Plain,
            status: RowStatus {
                kind: StatusKind::Done,
                skip_reason: None,
                retrying: false,
            },
            error: None,
            value: None,
            received: None,
            tokens: None,
            cost_usd: None,
            tokens_cached_in: None,
            value_full: None,
            prompt_sent_full: None,
            params_rendered_full: None,
            usual_tokens: None,
            share_pct: None,
            attempts: Vec::new(),
            retries_used: None,
            meta_extra: Vec::new(),
            usual_busy_p50_s: None,
            usual_busy_p90_s: None,
            description: None,
        };
        TapeScreen {
            record: Default::default(),
            last_finished: None,
            unit: 50,
            items: Vec::new(),
            done: 0,
            running: 0,
            ahead: 0,
            head: TapeHead::Normal,
            selected_breadcrumb: Some(step.breadcrumb.clone()),
            selected: Some(step),
            selected_usual: None,
            selected_share_pct: None,
            selected_detail: Some(TapeSelectedDetail {
                reply: Some(lines_of(reply_lines, "Reply")),
                reply_tokens: Some(200),
                prompt_sent: Some(lines_of(prompt_sent_lines, "Sent")),
                prompt_sent_tokens: Some(40),
                ..Default::default()
            }),
            starting_detail: None,
            ended_detail: None,
            failed_detail: None,
        }
    }

    /// The pane's own interior text, rows and columns excluding the
    /// border, joined with a single space between rows -- a sentence
    /// `tape_word_wrap` broke across two rows reads back as one
    /// contiguous run of words, the same way it would if the pane
    /// were wide enough not to have wrapped it at all, so a
    /// substring check never depends on exactly where a wrap landed.
    fn pane_text(terminal: &Terminal<TestBackend>) -> String {
        let buffer = terminal.backend().buffer();
        let area = buffer.area;
        let mut out = String::new();
        for y in (area.y + 1)..(area.y + area.height - 1) {
            let mut row = String::new();
            for x in (area.x + 1)..(area.x + area.width - 1) {
                if let Some(cell) = buffer.cell((x, y)) {
                    row.push_str(cell.symbol());
                }
            }
            out.push_str(row.trim_end());
            out.push(' ');
        }
        // A hanging-indent continuation row's own leading margin
        // (and this pane's own 1-column left margin, same as every
        // other row) would otherwise read as extra spaces mid-phrase
        // once two such rows join -- collapsed here so a substring
        // check never has to know or care where a wrap landed.
        out.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// The detail pane of `screen` with 12 rows, after each of `keys`.
    fn prompt_pane_after(
        screen: &oscilloscope_core::screens::TapeScreen,
        app: &mut App,
        keys: &[crossterm::event::KeyCode],
    ) -> String {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let header = test_run_header(None, None);
        let now = "2026-01-01T00:00:05Z";
        app.tape_detail_visible = true;
        let mut terminal = Terminal::new(TestBackend::new(50, 14)).unwrap();
        let mut keys = keys.iter();
        loop {
            terminal
                .draw(|f| draw_tape_detail(f, f.area(), screen, &header, app, None, now, &ctx))
                .unwrap();
            let Some(&code) = keys.next() else { break };
            let key = crossterm::event::KeyEvent::from(code);
            app.handle_key(key, &[], &[], true, false, None);
        }
        let borders = terminal.backend().to_string();
        format!("{}\n{borders}", pane_text(&terminal))
    }

    fn app_on_the_prompt() -> App {
        let mut app = App::new(false);
        app.selected_path = Some("prime.ask".to_string());
        app
    }

    #[test]
    fn a_finished_prompts_pane_has_the_prompt_then_the_reply_whole() {
        use crossterm::event::KeyCode::{End, Esc, Home, Tab, Up};
        let screen = prompt_detail_tape_screen(30, 3);
        let mut app = app_on_the_prompt();
        let text = prompt_pane_after(&screen, &mut app, &[]);
        assert!(text.contains("Prompt Sent \u{b7} 40 t"), "{text}");
        assert!(text.contains("Sent number 1 of the text"), "{text}");
        assert!(text.contains(" more "), "{text}");
        assert!(!text.contains(" above "), "{text}");
        // The list has the keys until the pane has the focus.
        let text = prompt_pane_after(&screen, &mut app, &[Tab, End]);
        assert!(text.contains("Reply number 30 of the text"), "{text}");
        assert!(text.contains(" above "), "{text}");
        assert!(!text.contains(" more "), "{text}");
        let text = prompt_pane_after(&screen, &mut app, &[Up]);
        assert!(text.contains("\u{2193} 1 more"), "{text}");
        let text = prompt_pane_after(&screen, &mut app, &[Home]);
        assert!(text.contains("Status"), "{text}");
        assert!(!text.contains(" above "), "{text}");
        prompt_pane_after(&screen, &mut app, &[Esc]);
        assert_eq!(app.pane, Pane::Tree);
        prompt_pane_after(&screen, &mut app, &[Tab, Tab]);
        assert_eq!(app.pane, Pane::Tree);
    }

    #[test]
    fn a_pane_is_wrapped_again_only_when_what_it_shows_changes() {
        use crossterm::event::KeyCode::{End, Tab};
        let mut screen = prompt_detail_tape_screen(30, 3);
        let mut app = app_on_the_prompt();
        app.tape_build = 1;
        let lines_at = |app: &App| app.tape_detail_lines.as_ref().unwrap().lines.as_ptr();
        let text = prompt_pane_after(&screen, &mut app, &[]);
        let at = lines_at(&app);
        assert_eq!(prompt_pane_after(&screen, &mut app, &[]), text);
        assert_eq!(lines_at(&app), at);
        let text = prompt_pane_after(&screen, &mut app, &[Tab, End]);
        assert!(text.contains("Reply number 30 of the text"), "{text}");
        let at = lines_at(&app);
        prompt_pane_after(&screen, &mut app, &[]);
        assert_eq!(lines_at(&app), at);
        let detail = screen.selected_detail.as_mut().unwrap();
        detail.reply = Some("Another reply".to_string());
        app.tape_build = 2;
        let text = prompt_pane_after(&screen, &mut app, &[]);
        assert!(text.contains("Another reply"), "{text}");
        screen.selected_detail.as_mut().unwrap().reply = None;
        app.selected_path = Some("prime.other".to_string());
        let text = prompt_pane_after(&screen, &mut app, &[]);
        assert!(!text.contains("Another reply"), "{text}");
    }

    /// A list, code or JSON reads as it was written.
    #[test]
    fn a_prompt_and_its_reply_keep_their_own_lines() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut screen = prompt_detail_tape_screen(1, 1);
        let lines = |screen: &oscilloscope_core::screens::TapeScreen, title: &str| {
            let (now, view) = ("2026-01-01T00:00:05Z", DetailView::Beside);
            let lines = tape_normal_detail_lines(screen, 24, 20, None, now, false, view, &ctx);
            let lines = lines.iter().map(|l| l.to_string().trim_end().to_string());
            let section = lines.skip_while(|l| !l.starts_with(title)).skip(1);
            section.collect::<Vec<_>>()
        };
        let detail = screen.selected_detail.as_mut().unwrap();
        detail.prompt_sent = Some("Two things:\n\n- the plan\n- the risks\n".to_string());
        detail.reply =
            Some("{\n  \"plan\": [\"one\"]\n}\nA line that is wider than the pane.".into());
        let reply = [
            "{",
            "  \"plan\": [\"one\"]",
            "}",
            "A line that is wider",
            "than the pane.",
        ];
        let sent = lines(&screen, "── Prompt Sent");
        assert_eq!(
            sent[..5],
            ["Two things:", "", "- the plan", "- the risks", ""]
        );
        assert!(sent[5].starts_with("── Reply"), "{sent:#?}");
        assert_eq!(lines(&screen, "── Reply"), reply);
        let detail = screen.selected_detail.as_mut().unwrap();
        let live = oscilloscope_core::model::PromptLiveFigures {
            streaming: true,
            text_tail: detail.reply.take(),
            ..Default::default()
        };
        detail.live = Some(Box::new(live));
        assert_eq!(lines(&screen, "── Reply So Far"), reply);
    }

    #[test]
    fn a_wide_reply_and_prompt_are_shown_whole() {
        let wide = |from: u32| -> String {
            let chars = (0..60).map(|n| char::from_u32(from + n).unwrap());
            chars.collect()
        };
        let (reply, sent) = (wide(0x4e00), wide(0x5200));
        let mut screen = prompt_detail_tape_screen(1, 1);
        let detail = screen.selected_detail.as_mut().unwrap();
        detail.reply = Some(format!("ok {reply}"));
        detail.prompt_sent = Some(sent.clone());
        // 50 columns: 47 cells of text, so 23 of these characters.
        let mut app = app_on_the_prompt();
        app.tape_fullscreen_step = true;
        let text = prompt_pane_after(&screen, &mut app, &[]);
        let end = prompt_pane_after(&screen, &mut app, &[crossterm::event::KeyCode::End]);
        for c in sent.chars() {
            assert!(text.contains(c) || end.contains(c), "{c}: {text}");
        }
        for c in reply.chars() {
            assert!(text.contains(c) || end.contains(c), "{c}: {end}");
        }
    }

    #[test]
    fn another_selection_starts_the_pane_afresh() {
        use crossterm::event::KeyCode::{End, Tab};
        let screen = prompt_detail_tape_screen(30, 3);
        let mut app = app_on_the_prompt();
        let text = prompt_pane_after(&screen, &mut app, &[Tab, End]);
        assert!(text.contains(" above "), "{text}");
        app.selected_path = Some("prime.other".to_string());
        let text = prompt_pane_after(&screen, &mut app, &[]);
        assert!(!text.contains(" above "), "{text}");
    }

    #[test]
    fn a_running_prompts_pane_follows_the_end_of_its_reply() {
        use crossterm::event::KeyCode::{Tab, Up};
        let running = |words: usize| {
            let mut screen = prompt_detail_tape_screen(words, 3);
            let detail = screen.selected_detail.as_mut().unwrap();
            let live = oscilloscope_core::model::PromptLiveFigures {
                streaming: true,
                first_token_elapsed_s: Some(0.2),
                tokens_sent_estimate: Some(20),
                tokens_received_estimate: Some(200),
                text_tail: detail.reply.take(),
                ..Default::default()
            };
            (detail.live, detail.prompt_sent_tokens) = (Some(Box::new(live)), None);
            screen
        };
        let mut app = app_on_the_prompt();
        let text = prompt_pane_after(&running(1), &mut app, &[]);
        for part in ["First token", "Received", "Sent"] {
            assert!(text.contains(part), "{part}: {text}");
        }
        for words in [20, 30] {
            let text = prompt_pane_after(&running(words), &mut app, &[]);
            let last = format!("Reply number {words} of the text");
            assert!(text.contains(&last), "{text}");
        }
        // Taking the focus doesn't move it; scrolled up, it stays.
        let text = prompt_pane_after(&running(30), &mut app, &[Tab]);
        assert!(text.contains("Reply number 30 of the text"), "{text}");
        prompt_pane_after(&running(30), &mut app, &[Up, Up, Up]);
        let text = prompt_pane_after(&running(40), &mut app, &[]);
        assert!(!text.contains("Reply number 40 of the text"), "{text}");
        assert!(text.contains(" more "), "{text}");
    }

    #[test]
    fn a_tools_output_keeps_its_last_20_lines_as_they_were_printed() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut screen = prompt_detail_tape_screen(1, 1);
        let printed: Vec<String> = (1..=26).map(|n| format!("  line  {n}")).collect();
        screen.selected.as_mut().unwrap().detail = oscilloscope_core::screens::FocusDetail::Tool {
            command: Some("task check".to_string()),
            exit_code: Some(1),
            stdout: Some(printed.join("\n")),
            stderr: None,
            live: None,
            http_request: None,
            http_response: None,
        };
        screen.selected.as_mut().unwrap().value_full = Some(printed.join("\n") + "\n");
        screen.selected_detail = Some(Default::default());
        let lines_of = |screen: &oscilloscope_core::screens::TapeScreen, view| {
            let now = "2026-01-01T00:00:05Z";
            let lines = tape_normal_detail_lines(screen, 60, 20, None, now, false, view, &ctx);
            let lines = lines.iter().map(|l| l.to_string().trim_end().to_string());
            lines.collect::<Vec<_>>()
        };
        let lines = |view| lines_of(&screen, view);
        let beside = lines(DetailView::Beside);
        for lines in [&beside, &lines(DetailView::FullScreen)] {
            assert!(!lines.iter().any(|l| l.contains("Produced")), "{lines:#?}");
        }
        let earlier = beside
            .iter()
            .position(|l| l == "… 6 earlier lines")
            .unwrap();
        assert_eq!(beside[earlier + 1..], printed[6..]);
        let whole = lines(DetailView::FullScreen);
        assert_eq!(whole[whole.len() - 26..], printed);
        let key = |key: &str| whole.iter().position(|l| l.contains(key)).unwrap();
        assert!(key("Type") < key("Command") && key("Command") < key("Exit"));
        // A value of its own, such as the output parsed, is shown too.
        let mut parsed = screen.clone();
        parsed.selected.as_mut().unwrap().value_full = Some("{\"lines\": 26}".to_string());
        let lines = lines_of(&parsed, DetailView::Beside);
        for part in ["── Produced", "{\"lines\": 26}", "── Output"] {
            assert!(
                lines.iter().any(|l| l.starts_with(part)),
                "{part}: {lines:#?}"
            );
        }
    }

    /// Issue #647, carried over by #703's shared Agent block: with no
    /// transcript tailed yet, a running tool's own elapsed shows next
    /// to its own name in the Tool field, from `meta.live.current_
    /// tool.started_at` -- not just the session's own total.
    #[test]
    fn agent_block_lines_shows_the_running_tools_own_elapsed() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Terminal);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: false,
        };
        let live = oscilloscope_core::model::AgentLive::from_value(&json!({
            "engine": "pi",
            "current_tool": {"name": "bash", "started_at": "2026-01-01T11:52:30Z"}
        }))
        .unwrap();
        let step = agent_focused_step(Some(live), false, Some(24.0), StatusKind::Running);
        let lines = agent_block_lines(&step, None, &ctx, "2026-01-01T11:52:54Z", None);
        let text = lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("bash · 24.0s"), "{text}");
    }

    /// Issue #647, carried over by #703's shared Agent block: once
    /// stale (the session has stopped), the last tool it ran shows
    /// with no elapsed of its own -- it never finished, but nothing
    /// is still running it either.
    #[test]
    fn agent_block_lines_shows_a_stale_current_tool_with_no_elapsed() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Terminal);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: false,
        };
        let live = oscilloscope_core::model::AgentLive::from_value(&json!({
            "engine": "pi",
            "current_tool": {"name": "bash", "started_at": "2026-01-01T11:46:50Z"}
        }))
        .unwrap();
        let step = agent_focused_step(Some(live), true, None, StatusKind::Cancelled);
        let lines = agent_block_lines(&step, None, &ctx, "2026-01-01T11:52:54Z", None);
        let text = lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("bash"), "{text}");
        assert!(!text.contains("24.0s"), "{text}");
        assert!(!text.contains("running"), "{text}");
    }

    /// Issue #952: the pane's own line for an agent nothing is coming
    /// from, the same in the Tape's pane, the full-screen step and the
    /// Flow's Selected pane.
    #[test]
    fn a_quiet_agents_pane_says_how_long_and_a_stopped_ones_says_stopped() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Terminal);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: false,
        };
        let live = oscilloscope_core::model::AgentLive::from_value(&json!({
            "engine": "pi", "turns": 12
        }))
        .unwrap();
        let now = "2026-01-01T11:52:54Z";
        let text = |lines: Vec<Line<'static>>| {
            lines
                .iter()
                .map(|l| l.to_string())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let mut step = agent_focused_step(Some(live.clone()), false, None, StatusKind::Running);
        if let oscilloscope_core::screens::FocusDetail::Agent { quiet_s, .. } = &mut step.detail {
            *quiet_s = Some(41.0);
        }
        let stopped = agent_focused_step(Some(live), true, None, StatusKind::Cancelled);
        for (step, word, other) in [
            (&step, "quiet 41s", "stopped"),
            (&stopped, "stopped", "quiet"),
        ] {
            for pane in [
                text(focused_step_full_lines(step, None, now, false, 80, &ctx)),
                text(flow_selected_step_lines(
                    step, None, None, &ctx, now, None, 60, false,
                )),
            ] {
                assert!(pane.contains(word), "{pane}");
                assert!(!pane.contains(other), "{pane}");
            }
        }
    }

    /// An agent's last words and its calls' targets are as long as the
    /// agent makes them.
    #[test]
    fn the_flows_pane_cuts_an_agents_long_lines_with_an_ellipsis() {
        use oscilloscope_core::names::display_width;
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Terminal);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let long = "a long line of words ".repeat(10);
        let transcript = oscilloscope_core::transcript::build_transcript_view(
            &[
                serde_json::json!({"t": "2026-01-01T11:52:50Z", "type": "reply", "text": long}),
                serde_json::json!({"t": "2026-01-01T11:52:51Z", "type": "tool_start", "id": 1, "tool": "bash", "target": long}),
            ],
            false,
        );
        let live = oscilloscope_core::model::AgentLive {
            engine: Some("pi".to_string()),
            turns: Some(4),
            ..Default::default()
        };
        let step = agent_focused_step(Some(live), false, None, StatusKind::Running);
        let lines = flow_selected_step_lines(
            &step,
            None,
            Some(&transcript),
            &ctx,
            "2026-01-01T11:52:54Z",
            None,
            60,
            false,
        );
        let texts: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        let cut: Vec<&String> = texts.iter().filter(|t| t.ends_with('⋯')).collect();
        assert_eq!(cut.len(), 2, "{texts:#?}");
        assert!(cut.iter().all(|t| display_width(t) == 60), "{texts:#?}");
    }

    /// Issue #641: two tool calls genuinely running at once (neither
    /// has a `tool_end`, and neither is superseded by a later
    /// `tool_start` with a lower id, so neither reads as `stopped`)
    /// must each show their own elapsed, from their own `start_t` --
    /// not the session's single `meta.live.current_tool` time, which
    /// would otherwise show the same figure for both.
    #[test]
    fn agent_block_lines_shows_each_running_calls_own_elapsed_in_a_transcript() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Terminal);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: false,
        };
        let transcript_lines = vec![
            json!({"t": "2026-01-01T11:50:00Z", "type": "tool_start", "id": 1, "tool": "bash", "target": "pytest -k a"}),
            json!({"t": "2026-01-01T11:51:00Z", "type": "tool_start", "id": 2, "tool": "bash", "target": "pytest -k b"}),
        ];
        let view = oscilloscope_core::transcript::build_transcript_view(&transcript_lines, false);
        let live =
            oscilloscope_core::model::AgentLive::from_value(&json!({"engine": "pi"})).unwrap();
        let step = agent_focused_step(Some(live), false, None, StatusKind::Running);
        let lines = agent_block_lines(&step, Some(&view), &ctx, "2026-01-01T11:52:00Z", None);
        let text = lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("pytest -k a running 2m00s"), "{text}");
        assert!(text.contains("pytest -k b running 1m00s"), "{text}");
    }

    fn agent_fixtures_dir() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures")
    }

    /// Compiles the recorded fixture's own `do.yml` against its own
    /// `config.fixture.json` (`scripts/record_fixtures.py`) into a
    /// real [`PlanTree`] -- never a hand-written one, so a later
    /// change to the recorded orchestration can't quietly drift from
    /// what this test still assumes it says.
    fn agent_fixture_plan(name: &str) -> PlanTree {
        let dir = agent_fixtures_dir().join(name);
        let program = oscilloscope_core::plan::compile(
            &dir.join("do.yml"),
            Some(&dir.join("config.fixture.json")),
            &indexmap::IndexMap::new(),
        )
        .unwrap_or_else(|e| panic!("{name}: do.yml doesn't compile: {e}"));
        PlanTree::from_program(&program)
    }

    /// Every state snapshot `cof` wrote for the named fixture, oldest
    /// first (`snapshots.jsonl`'s own wrapper around each one).
    fn agent_fixture_snapshots(name: &str) -> Vec<Value> {
        let text = std::fs::read_to_string(agent_fixtures_dir().join(name).join("snapshots.jsonl"))
            .unwrap_or_else(|e| panic!("{name}: couldn't read snapshots.jsonl: {e}"));
        text.lines()
            .filter(|l| !l.is_empty())
            .map(|line| {
                let wrapper: Value = serde_json::from_str(line).expect("valid JSON line");
                wrapper["state"].clone()
            })
            .collect()
    }

    /// The first snapshot whose own `prime.top_agent.meta.live.turns`
    /// has reached `turns` -- the same selector `oscilloscope-core`'s
    /// own `agent_live_fixtures.rs` uses, since timing jitter makes a
    /// snapshot's own elapsed wall-clock time useless here.
    fn agent_fixture_state_at_turn(name: &str, turns: u64) -> Value {
        for state in agent_fixture_snapshots(name) {
            let live = state
                .pointer("/prime/top_agent/meta/live")
                .and_then(oscilloscope_core::model::AgentLive::from_value);
            if live.is_some_and(|l| l.turns == Some(turns)) {
                return state;
            }
        }
        panic!("{name}: no snapshot ever reached turns={turns}");
    }

    /// The real transcript file `cof` wrote for the fixture's own
    /// `top_agent` step, tailed and parsed exactly the way osi's own
    /// TUI does -- never hand-written transcript lines.
    fn agent_fixture_transcript_view(name: &str) -> oscilloscope_core::transcript::TranscriptView {
        let path = agent_fixtures_dir()
            .join(name)
            .join("top_agent_transcript.jsonl");
        let lines = oscilloscope_core::observe::tail_transcript_lines(
            &path,
            oscilloscope_core::observe::TRANSCRIPT_TAIL_BYTES,
        );
        oscilloscope_core::transcript::build_transcript_view(&lines, false)
    }

    /// The same `prime.top_agent` step, built the way the Tape's own
    /// detail pane and the Flow's own Selected pane each build
    /// theirs -- [`agent_block_lines`] must read identically off
    /// either, since both panes share the one function (issue #703's
    /// rule 3). Returns the whole [`TapeScreen`] (its own row text is
    /// also checked from it) alongside the Flow's own step.
    fn agent_fixture_screens(
        name: &str,
        state: &Value,
        process: ProcessState,
        now: &str,
    ) -> (
        oscilloscope_core::screens::TapeScreen,
        oscilloscope_core::screens::FocusedStep,
    ) {
        let plan = agent_fixture_plan(name);
        let mut model = RunModel::new();
        let rendered = render::build_folded(
            "do.yml",
            "cof",
            &plan,
            &mut model,
            Some(state),
            process,
            1.0,
            now,
            &[],
            true,
            &Default::default(),
        );
        let flat = oscilloscope_core::model::flatten_state(state);
        let tape_screen = oscilloscope_core::screens::build_tape(
            &rendered.rows,
            &rendered.unfolded_rows,
            &rendered.header,
            &flat,
            &plan,
            &model,
            Some(state),
            Some("prime.top_agent"),
            true,
            now,
        );
        let zone = test_zone();
        let flow_screen = oscilloscope_core::screens::build_flow(
            &rendered.unfolded_rows,
            &rendered.rows,
            &flat,
            &plan,
            &model,
            &rendered.header,
            Some(state),
            &[],
            Some("prime.top_agent"),
            &zone,
            rendered.header.run_end_ts.as_deref(),
            now,
            rendered
                .unfolded_rows
                .first()
                .map(|r| r.path.as_str())
                .unwrap_or_default(),
            oscilloscope_core::rail::build_level_track(
                &rendered.unfolded_rows,
                &flat,
                &plan,
                &rendered.header,
                Some(state),
                &zone,
                &model,
                now,
                rendered
                    .unfolded_rows
                    .first()
                    .map(|r| r.path.as_str())
                    .unwrap_or_default(),
            ),
        );
        let flow_step = flow_screen
            .selected_step
            .expect("the Flow selected top_agent");
        (tape_screen, flow_step)
    }

    /// The same recorded-fixture pipeline [`agent_fixture_screens`]
    /// already builds, for any path -- issue #704's own full-screen
    /// sections, checked straight off a real run's own state rather
    /// than hand-written JSON.
    fn fixture_tape_screen(
        name: &str,
        selected_path: &str,
        process: ProcessState,
        now: &str,
    ) -> (
        oscilloscope_core::render::RenderState,
        oscilloscope_core::screens::TapeScreen,
    ) {
        let state = agent_fixture_snapshots(name)
            .into_iter()
            .last()
            .unwrap_or_else(|| panic!("{name}: no snapshot at all"));
        let plan = agent_fixture_plan(name);
        let mut model = RunModel::new();
        let rendered = render::build_folded(
            "do.yml",
            "cof",
            &plan,
            &mut model,
            Some(&state),
            process,
            1.0,
            now,
            &[],
            true,
            &Default::default(),
        );
        let flat = oscilloscope_core::model::flatten_state(&state);
        let tape_screen = oscilloscope_core::screens::build_tape(
            &rendered.rows,
            &rendered.unfolded_rows,
            &rendered.header,
            &flat,
            &plan,
            &model,
            Some(&state),
            Some(selected_path),
            true,
            now,
        );
        (rendered, tape_screen)
    }

    fn agent_block_lines_text(lines: &[Line]) -> String {
        lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Issue #703's rule 3, against the recorded `agent_live_pi`
    /// fixture (`tests/fixtures/agent_live_pi`): a finished session's
    /// own block, built straight from its real `meta.raw` and its
    /// real transcript file, reads identically whichever of the
    /// Tape's own detail pane or the Flow's own Selected pane built
    /// the step.
    #[test]
    fn agent_block_lines_matches_the_recorded_agent_live_pi_fixtures_finished_session() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Terminal);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: false,
        };
        let states = agent_fixture_snapshots("agent_live_pi");
        let state = states.last().expect("at least one snapshot");
        let now = state["prime"]["meta"]["completed_at"]
            .as_str()
            .expect("the run itself finished")
            .to_string();
        let (tape_screen, flow_step) =
            agent_fixture_screens("agent_live_pi", state, ProcessState::exited(false), &now);
        let tape_step = tape_screen
            .selected
            .clone()
            .expect("the Tape selected top_agent");
        let view = agent_fixture_transcript_view("agent_live_pi");

        let tape_text = agent_block_lines_text(&agent_block_lines(
            &tape_step,
            Some(&view),
            &ctx,
            &now,
            None,
        ));
        let flow_text = agent_block_lines_text(&agent_block_lines(
            &flow_step,
            Some(&view),
            &ctx,
            &now,
            None,
        ));
        assert_eq!(
            tape_text, flow_text,
            "the same block from the Tape's own step and the Flow's own step"
        );

        assert!(tape_text.contains("Asked   Fix the bug."), "{tape_text}");
        assert!(tape_text.contains("Turn    3"), "{tape_text}");
        assert!(
            tape_text.contains(&format!(
                "Context {}",
                oscilloscope_core::format::format_tokens_k(5000)
            )),
            "{tape_text}"
        );
        assert!(
            tape_text.contains("Files   1 changed \u{b7} +3 \u{2212}1"),
            "{tape_text}"
        );
        assert!(tape_text.contains("Tests   \u{2713}"), "{tape_text}");
        assert!(
            tape_text.contains("Said    Done. MARKER_REPLY all tests pass."),
            "{tape_text}"
        );
        assert!(tape_text.contains("Cost    $0.04"), "{tape_text}");
        // The transcript tail's own ended calls (issue #703's rule 3:
        // `✓ 1.2s`), from the real recorded `ms`.
        assert!(
            tape_text.contains("\u{203a} bash pytest -k MARKER_COMMAND \u{2713} 2.5s"),
            "{tape_text}"
        );
        assert!(
            tape_text.contains("\u{203a} edit src/MARKER_PATH.py \u{2713} 2.5s +3 \u{2212}1"),
            "{tape_text}"
        );
    }

    /// Issue #704 rule 4's own Attempts section, against the
    /// recorded prompt_retried_cof fixture: a retried prompt's own
    /// full-screen step names the attempt that decided the outcome
    /// and the retry count a later pass's own chain otherwise
    /// overwrites out of meta.fallback_attempts.
    #[test]
    fn fullscreen_sections_show_attempts_from_the_recorded_prompt_retried_fixture() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let now = "2026-10-19T16:15:06.890638+00:00";
        let (_rendered, tape_screen) = fixture_tape_screen(
            "prompt_retried_cof",
            "prime.ask",
            ProcessState::exited(false),
            now,
        );
        let text = agent_block_lines_text(&tape_normal_detail_lines(
            &tape_screen,
            80,
            40,
            None,
            now,
            false,
            DetailView::Beside,
            &ctx,
        ));
        assert!(
            text.contains("Attempts") && text.contains("1 retried"),
            "{text}"
        );
        assert!(
            text.contains("scripted")
                && text.contains("scripted-model")
                && text.contains("succeeded"),
            "{text}"
        );
    }

    fn nested_tree_loops_plan() -> PlanTree {
        let doc = agent_fixtures_dir().join("nested_tree_loops/do.yml");
        let program = oscilloscope_core::plan::compile(&doc, None, &indexmap::IndexMap::new())
            .unwrap_or_else(|e| panic!("nested_tree_loops/do.yml doesn't compile: {e}"));
        PlanTree::from_program(&program)
    }

    fn nested_tree_loops_snapshot(index: usize) -> (Value, String) {
        let dir = agent_fixtures_dir().join("nested_tree_loops");
        let text = std::fs::read_to_string(dir.join("snapshots.jsonl")).expect("snapshots.jsonl");
        let line = text
            .lines()
            .nth(index)
            .unwrap_or_else(|| panic!("no snapshot at index {index}"));
        let wrapper: Value = serde_json::from_str(line).expect("valid JSON line");
        let state = wrapper["state"].clone();
        let t = wrapper["t"].as_f64().expect("snapshot has its own t");
        let created_at = state["prime"]["meta"]["created_at"]
            .as_str()
            .expect("snapshot has a run start");
        let run_start =
            chrono::DateTime::parse_from_rfc3339(created_at).expect("run_start is RFC-3339");
        let now = run_start + chrono::Duration::milliseconds((t * 1000.0).round() as i64);
        (
            state,
            now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        )
    }

    fn nested_tree_loops_events_up_to(now: &str) -> Vec<Value> {
        let now_dt = chrono::DateTime::parse_from_rfc3339(now).expect("now is RFC-3339");
        let dir = agent_fixtures_dir().join("nested_tree_loops");
        std::fs::read_to_string(dir.join("events.jsonl"))
            .expect("events.jsonl")
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str::<Value>(l).expect("valid JSON line"))
            .filter(|e| {
                e.get("ts")
                    .and_then(Value::as_str)
                    .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
                    .is_some_and(|ts| ts <= now_dt)
            })
            .collect()
    }

    /// The Tape, built from a mid-run snapshot of `nested_tree_loops`
    /// (issues #744/#745: a deep nested loop still running, long
    /// enough breadcrumbs to widen the name column and overflow the
    /// detail pane's own title).
    fn nested_tree_loops_tape_at(
        index: usize,
        selected: Option<&str>,
    ) -> (
        oscilloscope_core::render::RenderState,
        oscilloscope_core::screens::TapeScreen,
        String,
    ) {
        let plan = nested_tree_loops_plan();
        let (state, now) = nested_tree_loops_snapshot(index);
        let mut model = RunModel::new();
        for raw in nested_tree_loops_events_up_to(&now) {
            if let Some(event) = oscilloscope_core::observe::parse_event(&raw) {
                model.observe_event(&event);
            }
        }
        let rendered = render::build_folded(
            "nested_tree_loops/do.yml",
            "cof",
            &plan,
            &mut model,
            Some(&state),
            ProcessState::Running,
            0.0,
            &now,
            &[],
            true,
            &Default::default(),
        );
        let flat = oscilloscope_core::model::flatten_state(&state);
        let tape_screen = oscilloscope_core::screens::build_tape(
            &rendered.rows,
            &rendered.rows,
            &rendered.header,
            &flat,
            &plan,
            &model,
            Some(&state),
            selected,
            true,
            &now,
        );
        (rendered, tape_screen, now)
    }

    /// Renders `nested_tree_loops`' own Tape, 120x30, as the rows a
    /// reader would actually see (issues #744/#745): row `y`'s whole
    /// text, border characters included.
    fn nested_tree_loops_tape_rows(index: usize, selected: Option<&str>) -> Vec<String> {
        let (rendered, tape_screen, now) = nested_tree_loops_tape_at(index, selected);
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut app = App::new(false);
        app.selected_path = selected.map(str::to_string);
        app.follow = false;
        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                draw_tape(
                    f,
                    f.area(),
                    &tape_screen,
                    &rendered.header,
                    &mut app,
                    None,
                    &ctx,
                    0,
                    &now,
                )
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        (0..30)
            .map(|y| (0..120).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect()
    }

    /// Issue #745 rule 1: a long breadcrumb in the detail pane's own
    /// title is cut from the middle with `⋯`, keeping the step's own
    /// name, rather than running into the border with a hard clip and
    /// no `⋯` at all.
    #[test]
    fn the_detail_panes_title_cuts_a_long_breadcrumb_from_the_middle_with_an_ellipsis() {
        let rows = nested_tree_loops_tape_rows(
            7,
            Some("prime.work.groups.iter_1.files.iter_3.build.compile"),
        );
        let text = rows.join("\n");
        assert!(
            text.contains("iter_1 › ⋯ › build › compile · Selected"),
            "expected the title cut from the middle, keeping the step's own name; got:\n{text}"
        );
        assert!(
            !text.contains("iter_1 › files › iter_3 › build › compile"),
            "the uncut breadcrumb must never reach the title; got:\n{text}"
        );
        assert!(
            !text.contains("compil╮") && !text.contains("compil "),
            "the title must never hard-clip the step's own name with no ⋯; got:\n{text}"
        );
    }

    /// Issue #745 rule 1, a two-segment breadcrumb: there is only one
    /// segment to drop before the step's own name, so the cut drops
    /// the first segment entirely (`⋯ › name`) rather than hard-
    /// clipping the name itself from the right.
    #[test]
    fn tape_detail_title_cut_keeps_the_steps_own_name_with_only_two_segments() {
        let cut = tape_detail_title_cut(
            "a_very_long_first_segment_indeed › build",
            " · Selected",
            40,
        );
        assert_eq!(cut, "⋯ › build · Selected");
    }

    /// Issue #704 rule 4's own Tokens section, "totals across
    /// attempts": the shared full-screen renderer sums every
    /// recorded attempt's own tokens, shown only once there was
    /// more than one -- no recorded fixture's own `meta.fallback_
    /// attempts` keeps more than its own final pass's one surviving
    /// entry (`docs/orchestration-reference.md`'s own "only the
    /// final pass's chain survives"), so this builds its own step
    /// directly rather than reading one from a run.
    #[test]
    fn fullscreen_tokens_shows_the_total_across_attempts() {
        use oscilloscope_core::model::RowStatus;
        use oscilloscope_core::screens::{AttemptDetail, FocusDetail, FocusedStep};
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let step = FocusedStep {
            path: "prime.ask".to_string(),
            breadcrumb: "ask".to_string(),
            kind_label: "prompt",
            provider_or_model: None,
            since_ts: None,
            finished_ts: None,
            elapsed_s: None,
            detail: FocusDetail::Prompt {
                tokens: Some(33),
                estimated: false,
                snippet: None,
            },
            status: RowStatus {
                kind: StatusKind::Done,
                skip_reason: None,
                retrying: false,
            },
            error: None,
            value: None,
            received: None,
            tokens: Some(33),
            cost_usd: None,
            tokens_cached_in: None,
            value_full: None,
            prompt_sent_full: None,
            params_rendered_full: None,
            usual_tokens: None,
            share_pct: None,
            attempts: vec![
                AttemptDetail {
                    adapter: Some("ollama".to_string()),
                    model: Some("m1".to_string()),
                    status: Some("failed".to_string()),
                    tokens_sent: Some(100),
                    tokens_received: Some(0),
                    error: Some("timed out".to_string()),
                },
                AttemptDetail {
                    adapter: Some("scripted".to_string()),
                    model: Some("scripted-model".to_string()),
                    status: Some("succeeded".to_string()),
                    tokens_sent: Some(11),
                    tokens_received: Some(22),
                    error: None,
                },
            ],
            retries_used: Some(1),
            meta_extra: Vec::new(),
            usual_busy_p50_s: None,
            usual_busy_p90_s: None,
            description: None,
        };
        let text = agent_block_lines_text(&focused_step_full_lines(
            &step, None, "now", false, 80, &ctx,
        ));
        assert!(text.contains("total across 2 attempts"), "{text}");
        assert!(text.contains("133 t"), "{text}");
    }

    /// Issue #704 rule 4's own Error section, against the recorded
    /// parity_tool_failed_continue_cof fixture: a handled tool
    /// failure's own full-screen step shows the error in full even
    /// though the run went on.
    #[test]
    fn fullscreen_sections_show_the_error_from_the_recorded_parity_tool_failed_continue_fixture() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let now = "2026-01-01T00:00:10Z";
        let (_rendered, tape_screen) = fixture_tape_screen(
            "parity_tool_failed_continue_cof",
            "prime.flaky",
            ProcessState::exited(false),
            now,
        );
        let text = agent_block_lines_text(&tape_normal_detail_lines(
            &tape_screen,
            80,
            40,
            None,
            now,
            false,
            DetailView::Beside,
            &ctx,
        ));
        assert!(text.contains("Error"), "{text}");
        assert!(text.contains("json: parse failed"), "{text}");
    }

    /// Issue #704 rule 4's own Asked section: the Tape's own detail
    /// pane (and so its own full-screen step, the same renderer)
    /// shows a tool's own command line, against the recorded
    /// each_tree_loop_concurrency fixture's own shell tool step.
    #[test]
    fn tape_detail_shows_the_tool_command_line_from_the_recorded_each_tree_loop_concurrency_fixture()
     {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let now = "2026-01-01T00:00:10Z";
        let leaf = "prime.each_tree.iter_0.nap";
        let (_rendered, tape_screen) = fixture_tape_screen(
            "each_tree_loop_concurrency",
            leaf,
            ProcessState::exited(true),
            now,
        );
        let text = agent_block_lines_text(&tape_normal_detail_lines(
            &tape_screen,
            80,
            40,
            None,
            now,
            false,
            DetailView::Beside,
            &ctx,
        ));
        assert!(text.contains("Command"), "{text}");
        let oscilloscope_core::screens::FocusDetail::Tool {
            command: Some(command),
            ..
        } = &tape_screen.selected.as_ref().unwrap().detail
        else {
            panic!("{leaf} must resolve its own tool command");
        };
        assert!(text.contains(command.as_str()), "{text}");
    }

    /// Issue #704 rule 4's own Asked section, "rendered params":
    /// the shared full-screen renderer shows the whole `params_
    /// rendered` object, not only the command line built from its
    /// own `command`/`args`, against the recorded parity_tool_
    /// failed_continue_cof fixture's own tool step.
    #[test]
    fn fullscreen_asked_shows_rendered_params_from_the_recorded_parity_tool_failed_continue_fixture()
     {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let now = "2026-01-01T00:00:10Z";
        let (_rendered, tape_screen) = fixture_tape_screen(
            "parity_tool_failed_continue_cof",
            "prime.flaky",
            ProcessState::exited(false),
            now,
        );
        let step = tape_screen
            .selected
            .as_ref()
            .expect("prime.flaky resolves its own step");
        assert!(
            step.params_rendered_full.is_some(),
            "a tool step must carry its own rendered params"
        );
        let text =
            agent_block_lines_text(&focused_step_full_lines(step, None, now, false, 80, &ctx));
        assert!(text.contains("params"), "{text}");
        assert!(
            text.contains(step.params_rendered_full.as_deref().unwrap()),
            "{text}"
        );
    }

    /// Issue #704 rule 4's own Status section, "start → end": the
    /// shared full-screen renderer shows both clock times for a
    /// finished step, against the recorded parity_tool_failed_
    /// continue_cof fixture's own handled failure.
    #[test]
    fn fullscreen_status_shows_start_and_end_clocks_from_the_recorded_parity_tool_failed_continue_fixture()
     {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let now = "2026-01-01T00:00:10Z";
        let (_rendered, tape_screen) = fixture_tape_screen(
            "parity_tool_failed_continue_cof",
            "prime.flaky",
            ProcessState::exited(false),
            now,
        );
        let step = tape_screen
            .selected
            .as_ref()
            .expect("prime.flaky resolves its own step");
        assert!(step.since_ts.is_some(), "{step:?}");
        assert!(step.finished_ts.is_some(), "{step:?}");
        let text =
            agent_block_lines_text(&focused_step_full_lines(step, None, now, false, 80, &ctx));
        let start = oscilloscope_core::format::format_clock_time(
            step.since_ts.as_deref().unwrap(),
            ctx.zone,
        )
        .unwrap();
        let end = oscilloscope_core::format::format_clock_time(
            step.finished_ts.as_deref().unwrap(),
            ctx.zone,
        )
        .unwrap();
        assert!(text.contains(&format!("{start} → {end}")), "{text}");
    }

    /// Issue #627/#780: the full-screen step view, shared by the
    /// Signal's and the Store's own (`focused_step_full_lines`'s
    /// own doc comment), shows a finished step's own cached input
    /// on its own `Cached` line right under Tokens.
    #[test]
    fn focused_step_full_lines_shows_a_cached_line_under_tokens() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut step = tool_focused_step(false);
        step.tokens = Some(25_025_000);
        step.tokens_cached_in = Some(24_600_000);
        let text = agent_block_lines_text(&focused_step_full_lines(
            &step,
            None,
            "2026-01-01T00:02:00Z",
            false,
            80,
            &ctx,
        ));
        assert!(
            text.contains("Cached") && text.contains("24.6 Mt"),
            "{text}"
        );
    }

    /// With no cached input reported at all, no `Cached` line draws.
    #[test]
    fn focused_step_full_lines_has_no_cached_line_with_no_cached_input() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut step = tool_focused_step(false);
        step.tokens = Some(25_025_000);
        let text = agent_block_lines_text(&focused_step_full_lines(
            &step,
            None,
            "2026-01-01T00:02:00Z",
            false,
            80,
            &ctx,
        ));
        assert!(!text.contains("Cached"), "{text}");
    }

    /// Issue #704 rule 4's own Loop section, against the recorded
    /// each_tree_loop_concurrency fixture: a finished loop's own
    /// full-screen step lists every pass, in plan order.
    #[test]
    fn fullscreen_sections_show_the_loop_from_the_recorded_each_tree_loop_concurrency_fixture() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let now = "2026-01-01T00:00:10Z";
        let (_rendered, tape_screen) = fixture_tape_screen(
            "each_tree_loop_concurrency",
            "prime.each_tree",
            ProcessState::exited(true),
            now,
        );
        let text = agent_block_lines_text(&tape_normal_detail_lines(
            &tape_screen,
            80,
            40,
            None,
            now,
            false,
            DetailView::Beside,
            &ctx,
        ));
        assert!(text.contains("Loop"), "{text}");
        for pass in ["pass 1", "pass 2", "pass 3", "pass 4"] {
            assert!(text.contains(pass), "missing {pass} in:\n{text}");
        }
    }

    /// Issue #704 rule 4: `enter` on the Loop section's own pass line
    /// opens that pass -- against the recorded each_tree_loop_
    /// concurrency fixture's own finished loop, scrolling to each
    /// pass's own line in turn and pressing `enter` lands the shared
    /// selection on that exact pass.
    #[test]
    fn enter_on_a_loop_passs_own_line_opens_it() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let now = "2026-01-01T00:00:10Z";
        let (_rendered, tape_screen) = fixture_tape_screen(
            "each_tree_loop_concurrency",
            "prime.each_tree",
            ProcessState::exited(true),
            now,
        );
        let mut app = crate::keys::App::new(false);
        app.selected_path = Some("prime.each_tree".to_string());
        app.tape_fullscreen_step = true;
        let mut terminal = Terminal::new(TestBackend::new(80, 40)).unwrap();
        terminal
            .draw(|f| {
                draw_focused_step_detail(
                    f,
                    f.area(),
                    tape_screen.selected.as_ref(),
                    None,
                    now,
                    &mut app,
                    &ctx,
                )
            })
            .unwrap();
        assert!(
            !app.loop_pass_line_paths.is_empty(),
            "the loop's own passes must each resolve a line"
        );
        app.handle_key(
            crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Enter,
                crossterm::event::KeyModifiers::NONE,
            ),
            &[],
            &[],
            false,
            false,
            None,
        );
        assert_eq!(
            app.selected_path.as_deref(),
            Some("prime.each_tree.iter_0"),
            "enter with nothing scrolled opens the first pass's own line"
        );
        assert!(
            app.tape_fullscreen_step,
            "enter on a pass never closes the full-screen view"
        );
    }

    /// Issue #704 rule 4: `End` lands on the last full page of the
    /// full-screen step's own content, not the last single line
    /// with the rest of the pane left blank.
    #[test]
    fn end_scrolls_to_the_last_full_page_not_the_last_line_alone() {
        use oscilloscope_core::model::RowStatus;
        use oscilloscope_core::screens::{FocusDetail, FocusedStep};
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let step = FocusedStep {
            path: "prime.a".to_string(),
            breadcrumb: "a".to_string(),
            kind_label: "tool",
            provider_or_model: None,
            since_ts: None,
            finished_ts: None,
            elapsed_s: None,
            detail: FocusDetail::Plain,
            status: RowStatus {
                kind: StatusKind::Done,
                skip_reason: None,
                retrying: false,
            },
            error: None,
            value: None,
            received: None,
            tokens: None,
            cost_usd: None,
            tokens_cached_in: None,
            value_full: None,
            prompt_sent_full: None,
            params_rendered_full: None,
            usual_tokens: None,
            share_pct: None,
            attempts: Vec::new(),
            retries_used: None,
            meta_extra: (0..50)
                .map(|i| (format!("key{i}"), format!("value{i}")))
                .collect(),
            usual_busy_p50_s: None,
            usual_busy_p90_s: None,
            description: None,
        };
        let mut app = crate::keys::App::new(false);
        app.tape_fullscreen_step = true;
        app.step_meta_unfolded = true;
        app.details_scroll = usize::MAX;
        let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
        terminal
            .draw(|f| {
                draw_focused_step_detail(f, f.area(), Some(&step), None, "now", &mut app, &ctx)
            })
            .unwrap();
        assert!(
            app.details_scroll + app.details_viewport >= 50,
            "the last page must reach the end: scroll={} viewport={}",
            app.details_scroll,
            app.details_viewport
        );
        assert!(
            app.details_scroll + 1 < 50,
            "End must show a full page, not just the last line: scroll={}",
            app.details_scroll
        );
    }

    /// Issue #704's own snapshot of the full-screen step view against
    /// the recorded agent_live_pi fixture's own finished session, at
    /// a given terminal size.
    fn fullscreen_step_snapshot(width: u16, height: u16) -> String {
        let states = agent_fixture_snapshots("agent_live_pi");
        let state = states.last().expect("at least one snapshot").clone();
        let now = state["prime"]["meta"]["completed_at"]
            .as_str()
            .expect("the run itself finished")
            .to_string();
        let (rendered, tape_screen) = fixture_tape_screen(
            "agent_live_pi",
            "prime.top_agent",
            ProcessState::exited(false),
            &now,
        );
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut app = crate::keys::App::new(false);
        app.selected_path = Some("prime.top_agent".to_string());
        app.tape_fullscreen_step = true;
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|f| {
                draw(
                    f,
                    &rendered,
                    None,
                    &[],
                    &mut app,
                    None,
                    &ctx,
                    0,
                    &now,
                    Some(&tape_screen),
                    None,
                    None,
                    None,
                    None,
                )
            })
            .unwrap();
        terminal.backend().to_string()
    }

    #[test]
    fn fullscreen_step_view_matches_the_snapshot_at_120x30() {
        insta::assert_snapshot!(fullscreen_step_snapshot(120, 30));
    }

    #[test]
    fn fullscreen_step_view_matches_the_snapshot_at_80x24() {
        insta::assert_snapshot!(fullscreen_step_snapshot(80, 24));
    }

    /// Issue #703's rule 3, against the recorded `agent_live_claude_
    /// code` fixture mid-turn (`docs/plugins/agent.md`'s own "never
    /// reports `tokens_received`/`cost_usd` live" case for Claude
    /// Code): a running session's own block reads its real live
    /// figures, including a field the engine never reports at all
    /// staying left out rather than a bogus `0`/empty line.
    #[test]
    fn agent_block_lines_matches_the_recorded_agent_live_claude_code_fixtures_running_session() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Terminal);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: false,
        };
        let state = agent_fixture_state_at_turn("agent_live_claude_code", 1);
        let updated_at = state["prime"]["top_agent"]["meta"]["live"]["updated_at"]
            .as_str()
            .expect("a live snapshot has its own updated_at");
        let now = (chrono::DateTime::parse_from_rfc3339(updated_at).unwrap()
            + chrono::Duration::seconds(2))
        .to_rfc3339_opts(chrono::SecondsFormat::Micros, true);
        let (tape_screen, flow_step) = agent_fixture_screens(
            "agent_live_claude_code",
            &state,
            ProcessState::Running,
            &now,
        );
        let tape_step = tape_screen
            .selected
            .clone()
            .expect("the Tape selected top_agent");
        let view = agent_fixture_transcript_view("agent_live_claude_code");

        let tape_text = agent_block_lines_text(&agent_block_lines(
            &tape_step,
            Some(&view),
            &ctx,
            &now,
            None,
        ));
        let flow_text = agent_block_lines_text(&agent_block_lines(
            &flow_step,
            Some(&view),
            &ctx,
            &now,
            None,
        ));
        assert_eq!(
            tape_text, flow_text,
            "the same block from the Tape's own step and the Flow's own step"
        );

        assert!(tape_text.contains("Turn    1"), "{tape_text}");
        assert!(tape_text.contains("Tool    Read"), "{tape_text}");
        assert!(
            tape_text.contains("Tools   Read \u{d7}1 \u{b7} Task \u{d7}1"),
            "{tape_text}"
        );
        assert!(
            tape_text.contains(&format!(
                "Context {}",
                oscilloscope_core::format::format_tokens_k(1600)
            )),
            "{tape_text}"
        );
        // `docs/plugins/agent.md`: Claude Code never reports these
        // two live -- never a bogus `$0.00`/`0 t` line for either.
        assert!(!tape_text.contains("Cost"), "{tape_text}");
        assert!(!tape_text.contains("Files"), "{tape_text}");
        // The real transcript file is the whole finished run's own
        // (fixtures are captured once, after the run ends), so its
        // tail shows every call that session ever made, each with
        // its own real duration.
        assert!(
            tape_text.contains("\u{203a} Read MARKER_PATH.md \u{2713} 2.5s"),
            "{tape_text}"
        );
        assert!(
            tape_text.contains("\u{203a} Edit src/MARKER_PATH.py \u{2713} 2.5s +3 \u{2212}1"),
            "{tape_text}"
        );
        assert!(
            tape_text.contains("Said    Done. MARKER_REPLY"),
            "{tape_text}"
        );
    }

    /// Issue #703's rule 1 and rule 3, against the recorded `agent_
    /// live_pi_cancelled` fixture: an interrupted run's own leftover
    /// `meta.live` (no `completed_at`, `AgentLive::is_recent` long
    /// since false) reads `stopped` on the Tape row and leaves its
    /// transcript's own unfinished call `stopped` too, never still
    /// "running".
    #[test]
    fn agent_block_lines_matches_the_recorded_agent_live_pi_cancelled_fixtures_stale_leftover() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Terminal);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: false,
        };
        let states = agent_fixture_snapshots("agent_live_pi_cancelled");
        let state = states.last().expect("at least one snapshot");
        let updated_at = state["prime"]["top_agent"]["meta"]["live"]["updated_at"]
            .as_str()
            .expect("the leftover live is still there");
        let now = (chrono::DateTime::parse_from_rfc3339(updated_at).unwrap()
            + chrono::Duration::seconds(6))
        .to_rfc3339_opts(chrono::SecondsFormat::Micros, true);
        let (tape_screen, flow_step) = agent_fixture_screens(
            "agent_live_pi_cancelled",
            state,
            ProcessState::exited(true),
            &now,
        );
        let tape_step = tape_screen
            .selected
            .clone()
            .expect("the Tape selected top_agent");
        assert_eq!(tape_step.status.kind, StatusKind::Cancelled);

        let row_what = tape_screen
            .items
            .iter()
            .find_map(|item| match item {
                oscilloscope_core::screens::TapeItem::Row(row) if row.path == "prime.top_agent" => {
                    Some(row.what.clone())
                }
                _ => None,
            })
            .expect("top_agent has its own row");
        assert!(row_what.contains("stopped \u{b7} turn 1"), "{row_what}");

        let view = agent_fixture_transcript_view("agent_live_pi_cancelled");
        let tape_text = agent_block_lines_text(&agent_block_lines(
            &tape_step,
            Some(&view),
            &ctx,
            &now,
            None,
        ));
        let flow_text = agent_block_lines_text(&agent_block_lines(
            &flow_step,
            Some(&view),
            &ctx,
            &now,
            None,
        ));
        assert_eq!(
            tape_text, flow_text,
            "the same block from the Tape's own step and the Flow's own step"
        );

        assert!(tape_text.contains("Turn    1"), "{tape_text}");
        assert!(tape_text.contains("Tool    bash"), "{tape_text}");
        assert!(
            !tape_text.contains("bash \u{b7} "),
            "{tape_text}: stale, so no elapsed next to the tool"
        );
        assert!(tape_text.contains("Tests   running"), "{tape_text}");
        assert!(
            tape_text.contains("\u{203a} bash pytest -k MARKER_COMMAND stopped"),
            "{tape_text}"
        );
    }
    /// Issue #703's rule 3: a call superseded by a retried attempt's
    /// own lower id (`transcript::ToolCall::stopped`) reads `stopped`
    /// in the tail even while the session itself is still running --
    /// never "running", which only the attempt that's actually still
    /// in flight gets.
    #[test]
    fn agent_block_lines_shows_a_stopped_call_from_an_earlier_retried_attempt() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Terminal);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: false,
        };
        let view = oscilloscope_core::transcript::TranscriptView {
            calls: vec![oscilloscope_core::transcript::ToolCall {
                start_t: Some("2026-01-01T11:50:00Z".to_string()),
                end_t: None,
                tool: "bash".to_string(),
                target: Some("pytest -k a".to_string()),
                ok: None,
                ms: None,
                lines_added: None,
                lines_removed: None,
                said: None,
                stopped: true,
            }],
            ..Default::default()
        };
        let live =
            oscilloscope_core::model::AgentLive::from_value(&json!({"engine": "pi"})).unwrap();
        let step = agent_focused_step(Some(live), false, None, StatusKind::Running);
        let lines = agent_block_lines(&step, Some(&view), &ctx, "2026-01-01T11:52:00Z", None);
        let text = agent_block_lines_text(&lines);
        assert!(text.contains("pytest -k a stopped"), "{text}");
        assert!(!text.contains("running"), "{text}");
    }

    /// Issue #703's rule 3: a leading ellipsis marks the tail
    /// whenever the read window didn't reach back to the session's
    /// own start, whether or not the pane's own height also had to
    /// cut it.
    #[test]
    fn agent_block_lines_shows_a_leading_ellipsis_when_the_read_window_was_cut() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Terminal);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: false,
        };
        let view = oscilloscope_core::transcript::TranscriptView {
            calls: vec![oscilloscope_core::transcript::ToolCall {
                start_t: Some("2026-01-01T11:50:00Z".to_string()),
                end_t: Some("2026-01-01T11:50:02Z".to_string()),
                tool: "bash".to_string(),
                target: Some("pytest -k a".to_string()),
                ok: Some(true),
                ms: Some(2000),
                lines_added: None,
                lines_removed: None,
                said: None,
                stopped: false,
            }],
            truncated: true,
            ..Default::default()
        };
        let live =
            oscilloscope_core::model::AgentLive::from_value(&json!({"engine": "pi"})).unwrap();
        let step = agent_focused_step(Some(live), false, None, StatusKind::Running);
        let lines = agent_block_lines(&step, Some(&view), &ctx, "2026-01-01T11:52:00Z", None);
        let text = agent_block_lines_text(&lines);
        let ellipsis_idx = text.find('…').expect("the ellipsis line");
        let call_idx = text.find("pytest -k a").expect("the call line");
        assert!(ellipsis_idx < call_idx, "{text}");
    }

    /// Issue #703's rule 3: once more calls have been made than the
    /// caller's own row budget allows, the newest stay and the
    /// oldest drop first, with the same leading ellipsis -- a pane
    /// that never scrolls (the Tape's own detail pane, the full-
    /// screen step) must still show the tail actually growing rather
    /// than stall once it first fills the pane.
    #[test]
    fn agent_block_lines_keeps_the_newest_calls_once_the_row_budget_cuts_the_tail() {
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Terminal);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: false,
        };
        let call = |n: u32| oscilloscope_core::transcript::ToolCall {
            start_t: Some(format!("2026-01-01T11:50:0{n}Z")),
            end_t: Some(format!("2026-01-01T11:50:0{n}Z")),
            tool: "bash".to_string(),
            target: Some(format!("pytest -k {n}")),
            ok: Some(true),
            ms: Some(0),
            lines_added: None,
            lines_removed: None,
            said: None,
            stopped: false,
        };
        let view = oscilloscope_core::transcript::TranscriptView {
            calls: vec![call(1), call(2), call(3), call(4), call(5)],
            ..Default::default()
        };
        let live =
            oscilloscope_core::model::AgentLive::from_value(&json!({"engine": "pi"})).unwrap();
        let step = agent_focused_step(Some(live), false, None, StatusKind::Running);
        // Only the Asked field is absent here, so the block's own
        // fields take 0 lines -- a budget of 3 leaves room for the
        // blank separator, one ellipsis line and one call.
        let lines = agent_block_lines(&step, Some(&view), &ctx, "2026-01-01T11:52:00Z", Some(3));
        let text = agent_block_lines_text(&lines);
        assert!(text.contains("pytest -k 5"), "{text}");
        assert!(!text.contains("pytest -k 1"), "{text}");
        assert!(!text.contains("pytest -k 4"), "{text}");
        assert!(text.contains("…"), "{text}");
    }

    #[test]
    fn pending_plan() {
        // Kept at 70×20 deliberately, as one of this suite's own
        // one-column-fallback goldens.
        let plan = sample_plan();
        let mut model = RunModel::new();
        let text = snapshot_one_column(
            &plan,
            &mut model,
            None,
            ProcessState::Running,
            "cof",
            "prime.a",
        );
        insta::assert_snapshot!(text);
    }

    #[test]
    fn running_chain() {
        let plan = sample_plan();
        let mut model = RunModel::new();
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "a": {"value": null, "meta": {"created_at": "2026-01-01T00:00:00Z", "completed_at": null, "provider": "shell"}}
        }});
        let text = snapshot(
            &plan,
            &mut model,
            Some(&state),
            ProcessState::Running,
            "cof",
            "prime.a",
        );
        insta::assert_snapshot!(text);
    }

    /// Issue #936: a resumed run's saved step that waits to run again
    /// shows no value of the earlier run, in the details pane or in
    /// the `v` overlay; a saved step the run reuses shows its own.
    #[test]
    fn the_full_value_overlay_of_a_resumed_run_leaves_out_a_waiting_steps_saved_value() {
        let dir = tempfile::tempdir().unwrap();
        let doc = dir.path().join("do.yml");
        std::fs::write(
            &doc,
            "effects:
  - {name: a, type: tool, provider: json, params: {mode: parse, input: '1'}}
  - {name: b, type: tool, provider: json, params: {mode: parse, input: '1'}}
finally:
  - {name: d, type: tool, provider: json, params: {mode: parse, input: '1'}}
",
        )
        .unwrap();
        let program =
            oscilloscope_core::plan::compile(&doc, None, &indexmap::IndexMap::new()).unwrap();
        let plan = PlanTree::from_program(&program);
        let mut model = RunModel::new();
        let state = json!({
            "prime": {"value": null, "meta": {"created_at": "2026-01-01T00:01:00.5Z", "completed_at": null},
                "a": {"value": "REUSED-VALUE", "meta": {"created_at": "2026-01-01T00:00:01Z", "completed_at": "2026-01-01T00:00:02Z"}},
                "b": {"value": null, "meta": {"created_at": "2026-01-01T00:01:01Z", "completed_at": null}},
                "d": {"value": "SAVED-VALUE", "meta": {"created_at": "2026-01-01T00:00:03Z", "completed_at": "2026-01-01T00:00:04Z"}}
            },
            "runtime": {"last_run": {"run_id": "r2", "started_at": "2026-01-01T00:01:00Z", "completed_at": null}}
        });
        let rendered = render::build_folded(
            "do.yml",
            "cof",
            &plan,
            &mut model,
            Some(&state),
            ProcessState::Running,
            1.0,
            "2026-01-01T00:01:02Z",
            &[],
            true,
            &std::collections::BTreeSet::new(),
        );
        let test_theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Terminal);
        let test_ctx = DrawCtx {
            theme: &test_theme,
            theme_banner: None,
            zone: &test_zone(),
            no_animation: false,
        };
        let overlay = |path: &str| {
            let details = render::details_for(path, &plan, &model, Some(&state));
            let mut app = App::new(false);
            app.screen = oscilloscope_core::screens::Screen::Flow;
            app.selected_path = Some(path.to_string());
            app.follow = false;
            app.dialog = Dialog::FullValue(oscilloscope_core::render::FullValueField::Value);
            let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
            terminal
                .draw(|f| {
                    draw(
                        f,
                        &rendered,
                        Some(&details),
                        &[],
                        &mut app,
                        Some(&state),
                        &test_ctx,
                        0,
                        "2026-01-01T00:01:02Z",
                        None,
                        None,
                        None,
                        None,
                        None,
                    )
                })
                .unwrap();
            let buffer = terminal.backend().buffer().clone();
            (0..buffer.area.height)
                .flat_map(|y| (0..buffer.area.width).map(move |x| (x, y)))
                .map(|at| buffer[at].symbol().to_string())
                .collect::<String>()
        };
        let reused = overlay("prime.a");
        assert!(reused.contains("REUSED-VALUE"), "{reused}");
        let waiting = overlay("prime.d");
        assert!(waiting.contains("full value"), "{waiting}");
        assert!(!waiting.contains("SAVED-VALUE"), "{waiting}");
    }

    #[test]
    fn the_full_value_overlay_opens_the_node_the_details_pane_shows() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "a": {"value": "TREE-ROW-VALUE", "meta": {"created_at": "2026-01-01T11:46:49.000Z", "completed_at": "2026-01-01T11:46:50.000Z", "error": null, "provider": "shell"}},
            "status": {"value": {"message": "m", "level": "info", "data": {"k": "REPORT-DATA"}},
                "meta": {"created_at": "2026-01-01T11:46:50.000Z", "completed_at": "2026-01-01T11:46:50.000Z"}}
        }});
        let rendered = render::build_folded(
            "do-thing.yml",
            "cof",
            &plan,
            &mut model,
            Some(&state),
            ProcessState::Running,
            1.0,
            "2026-01-01T11:46:51.000Z",
            &[],
            true,
            &std::collections::BTreeSet::new(),
        );
        // The tree selection is `prime.a`; the details pane shows the
        // named report picked in the state pane.
        let details = render::details_for("prime.status", &plan, &model, Some(&state));
        let mut app = App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Flow;
        app.selected_path = Some("prime.a".to_string());
        app.state_selected_path = Some("status".to_string());
        app.details_source = Pane::State;
        app.follow = false;
        app.dialog = Dialog::FullValue(oscilloscope_core::render::FullValueField::Value);
        let test_theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Terminal);
        let test_ctx = DrawCtx {
            theme: &test_theme,
            theme_banner: None,
            zone: &test_zone(),
            no_animation: false,
        };
        let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
        terminal
            .draw(|f| {
                draw(
                    f,
                    &rendered,
                    Some(&details),
                    &[],
                    &mut app,
                    Some(&state),
                    &test_ctx,
                    0,
                    "2026-01-01T00:00:00Z",
                    None,
                    None,
                    None,
                    None,
                    None,
                )
            })
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let screen: String = (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(screen.contains("full value"), "{screen}");
        assert!(screen.contains("REPORT-DATA"), "{screen}");
        assert!(!screen.contains("TREE-ROW-VALUE"), "{screen}");
    }

    #[test]
    fn the_help_overlay_fits_at_80x24_without_losing_its_last_line() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let rendered = render::build_folded(
            "do-thing.yml",
            "cof",
            &plan,
            &mut model,
            None,
            ProcessState::Running,
            1.0,
            "2026-01-01T00:00:00Z",
            &[],
            true,
            &std::collections::BTreeSet::new(),
        );
        let mut app = App::new(false);
        app.dialog = Dialog::Help;
        let test_theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Terminal);
        let test_ctx = DrawCtx {
            theme: &test_theme,
            theme_banner: None,
            zone: &test_zone(),
            no_animation: false,
        };
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal
            .draw(|f| {
                draw(
                    f,
                    &rendered,
                    None,
                    &[],
                    &mut app,
                    None,
                    &test_ctx,
                    0,
                    "2026-01-01T00:00:00Z",
                    None,
                    None,
                    None,
                    None,
                    None,
                )
            })
            .unwrap();
        let text = terminal.backend().to_string();
        let lower = text.to_lowercase();
        assert!(lower.contains("esc") && lower.contains("close"), "{text}");
    }

    #[test]
    fn running_tree_loop_with_max_concurrency() {
        let plan = sample_plan();
        let mut model = RunModel::new();
        model.observe_event(&Event::Dispatch {
            ts: "2026-01-01T00:00:00Z".to_string(),
            path: "prime.fan".to_string(),
            branches: 4,
            concurrency: Some(2),
        });
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "a": {"value": "ok\n", "meta": {"created_at": "t0", "completed_at": "t1", "error": null, "provider": "shell"}},
            "b": {"value": "ok\n", "meta": {"created_at": "t0", "completed_at": "t1", "error": null, "provider": "shell"}},
            "fan": {"value": null, "meta": {"completed_at": null, "progress": {"done": 1, "total": 4, "elapsed_s": 1.0, "eta_s": 3.0}},
                "iter_0": {"value": "ok\n", "meta": {"created_at": "t0", "completed_at": "t1", "error": null, "provider": "shell"}}
            }
        }});
        let text = snapshot(
            &plan,
            &mut model,
            Some(&state),
            ProcessState::Running,
            "cof",
            "prime.fan",
        );
        insta::assert_snapshot!(text);
    }

    /// With two passes of a known four-pass loop
    /// already done, "effects done out of planned" must multiply the
    /// loop body's own single leaf template by the loop's `progress.
    /// total` (6 planned: `a`, `b`, four `nap` passes) rather than
    /// counting `nap`'s own template path once (3) — and `done` must
    /// count each finished pass separately (4: `a`, `b`, `iter_0`,
    /// `iter_1`), not just leaves-with-a-template (3).
    #[test]
    fn running_tree_loop_with_two_passes_done() {
        let plan = sample_plan();
        let mut model = RunModel::new();
        model.observe_event(&oscilloscope_core::observe::Event::Dispatch {
            ts: "2026-01-01T00:00:00Z".to_string(),
            path: "prime.fan".to_string(),
            branches: 4,
            concurrency: Some(2),
        });
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "a": {"value": "ok\n", "meta": {"created_at": "t0", "completed_at": "t1", "error": null, "provider": "shell"}},
            "b": {"value": "ok\n", "meta": {"created_at": "t0", "completed_at": "t1", "error": null, "provider": "shell"}},
            "fan": {"value": null, "meta": {"completed_at": null, "progress": {"done": 2, "total": 4, "elapsed_s": 2.0, "eta_s": 2.0}},
                "iter_0": {"value": "ok\n", "meta": {"created_at": "t0", "completed_at": "t1", "error": null, "provider": "shell"}},
                "iter_1": {"value": "ok\n", "meta": {"created_at": "t1", "completed_at": "t2", "error": null, "provider": "shell"}}
            }
        }});
        let text = snapshot(
            &plan,
            &mut model,
            Some(&state),
            ProcessState::Running,
            "cof",
            "prime.fan",
        );
        insta::assert_snapshot!(text);
    }

    /// A queued ◌ row, with
    /// `fan`'s own `max_concurrency 1` keeping `b` from running
    /// alongside `a`.
    #[test]
    fn queued_row_under_a_concurrency_bound() {
        let plan = tree_dynamic_plan();
        let mut model = RunModel::new();
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "fan": {"value": null, "meta": {"completed_at": null},
                "a": {"value": null, "meta": {"created_at": "t0", "completed_at": null, "provider": "shell"}}
            }
        }});
        let text = snapshot(
            &plan,
            &mut model,
            Some(&state),
            ProcessState::Running,
            "cof",
            "prime.fan.b",
        );
        insta::assert_snapshot!(text);
    }

    /// The log pane with real
    /// lines, not left empty the way every other golden here leaves
    /// it.
    #[test]
    fn log_pane_with_lines() {
        let plan = sample_plan();
        let mut model = RunModel::new();
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "a": {"value": "ok\n", "meta": {"created_at": "t0", "completed_at": "t1", "error": null, "provider": "shell"}}
        }});
        let log_lines = vec![
            "11:04:58 ▶ prime.a  tool".to_string(),
            "11:04:58 ✓ prime.a  0.5s  ok".to_string(),
        ];
        let text = snapshot_with_log(
            &plan,
            &mut model,
            Some(&state),
            ProcessState::Running,
            "cof",
            "prime.a",
            &log_lines,
        );
        insta::assert_snapshot!(text);
    }

    /// #610: once a report has arrived, the header shows it
    /// (warning-styled) in place of the run id, and the log pane
    /// carries the report's own `▸`/`▸ warning:` line, data preview
    /// included.
    #[test]
    fn header_and_log_show_a_report() {
        let plan = sample_plan();
        let mut model = RunModel::new();
        model.observe_event(&Event::RunStart {
            ts: "2026-01-01T11:04:00Z".to_string(),
            run_id: "run-abc123".to_string(),
            pid: Some(1),
            engine: None,
            config: None,
            label: None,
        });
        model.observe_event(&Event::Report {
            ts: "2026-01-01T11:04:58Z".to_string(),
            path: "prime".to_string(),
            level: oscilloscope_core::observe::ReportLevel::Warning,
            message: "running behind schedule".to_string(),
            data: Some(json!({"behind_s": 42})),
            data_truncated: false,
        });
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "a": {"value": "ok\n", "meta": {"created_at": "t0", "completed_at": "t1", "error": null, "provider": "shell"}}
        }});
        let log_lines =
            vec!["11:04:58 ▸ warning: running behind schedule  {\"behind_s\":42}".to_string()];
        let text = snapshot_with_log(
            &plan,
            &mut model,
            Some(&state),
            ProcessState::Running,
            "cof",
            "prime.a",
            &log_lines,
        );
        insta::assert_snapshot!(text);
    }

    // Issue #626 moved the header line's own truncation order (the
    // tabs shrink first, then the report, then the document, then
    // the ETA) into `oscilloscope_core::screens::header_line` itself
    // -- `oscilloscope-core`'s own tests cover the order directly
    // (`header_line_shrinks_tabs_to_numbers_first`, `header_line_
    // truncates_report_before_document_at_80_columns`, `header_
    // line_drops_eta_before_status_at_50_columns`, the report-
    // collapses-to-a-bare-mark cases around line 3300). This TUI-
    // level copy used to additionally prove a report reaches the
    // screen through `draw`'s own one-line header, at a terminal
    // narrower than the report text itself (20 columns) -- issue
    // #678's shared 60×24 floor means `draw` never renders that
    // header at all below 60 columns on any screen now, so there is
    // no longer a real terminal size left to exercise it at.

    /// #610: a warning-level report is styled in the theme's own
    /// warning colour in the Flow screen's own story pane (issue
    /// #691 replaced the generic log-pane line this used to also
    /// check, which no screen shows any more).
    #[test]
    fn a_warning_report_is_styled_in_the_themes_warning_colour_in_the_story_pane() {
        let plan = sample_plan();
        let mut model = RunModel::new();
        model.observe_event(&Event::Report {
            ts: "t".to_string(),
            path: "prime".to_string(),
            level: oscilloscope_core::observe::ReportLevel::Warning,
            message: "behind".to_string(),
            data: None,
            data_truncated: false,
        });
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "a": {"value": "ok\n", "meta": {"created_at": "t0", "completed_at": "t1", "error": null, "provider": "shell"}}
        }});
        let rendered = render::build(
            "do-thing.yml",
            "cof",
            &plan,
            &mut model,
            Some(&state),
            ProcessState::Running,
            5.0,
            "2026-01-01T00:00:05Z",
            &[],
        );
        let theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Dracula);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &test_zone(),
            no_animation: false,
        };
        let mut app = App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Flow;
        app.selected_path = Some("prime.a".to_string());
        app.follow = false;
        let log_lines = vec!["11:04:58 ▸ warning: behind".to_string()];
        let story_lines = vec![oscilloscope_core::diff::LogLine {
            ts: Some("2026-01-01T11:04:58Z".to_string()),
            text: "▸ warning: behind".to_string(),
            kind: oscilloscope_core::diff::LogKind::Report,
            path: Some("prime".to_string()),
        }];
        let flow_screen = oscilloscope_core::screens::build_flow(
            &rendered.unfolded_rows,
            &rendered.rows,
            &oscilloscope_core::model::flatten_state(&state),
            &plan,
            &model,
            &rendered.header,
            Some(&state),
            &story_lines,
            Some("prime.a"),
            &test_zone(),
            rendered.header.run_end_ts.as_deref(),
            "2026-01-01T00:00:00Z",
            rendered
                .unfolded_rows
                .first()
                .map(|r| r.path.as_str())
                .unwrap_or_default(),
            oscilloscope_core::rail::build_level_track(
                &rendered.unfolded_rows,
                &oscilloscope_core::model::flatten_state(&state),
                &plan,
                &rendered.header,
                Some(&state),
                &test_zone(),
                &model,
                "2026-01-01T00:00:00Z",
                rendered
                    .unfolded_rows
                    .first()
                    .map(|r| r.path.as_str())
                    .unwrap_or_default(),
            ),
        );
        // 34 tall, not 30: issue #678's shared chrome reserves 4 of
        // those rows (header band, Totals, status line, key bar)
        // outside the body, so the Flow screen's own three-pane
        // threshold (its own story pane, the second `▸` below) needs
        // 4 more than it used to for the same effective body height.
        let backend = TestBackend::new(100, 34);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                draw(
                    f,
                    &rendered,
                    None,
                    &log_lines,
                    &mut app,
                    Some(&state),
                    &ctx,
                    0,
                    "2026-01-01T00:00:00Z",
                    None,
                    None,
                    Some(&flow_screen),
                    None,
                    None,
                )
            })
            .unwrap();
        let buffer = terminal.backend().buffer();

        // The rail's own indicator line (◂ Start ▸ ...) has an
        // unrelated ▸ of its own, so rather than assume an ordinal
        // position, this checks that some ▸ in the buffer carries
        // the theme's warning colour -- the Story pane's own entry.
        let warning_rows: Vec<u16> = (0..buffer.area.height)
            .filter(|&y| {
                (0..buffer.area.width)
                    .any(|x| buffer[(x, y)].symbol() == "▸" && buffer[(x, y)].fg == theme.warning)
            })
            .collect();
        assert_eq!(
            warning_rows.len(),
            1,
            "the Flow screen's own story pane must have one warning-coloured ▸ row: {warning_rows:?}"
        );
    }

    /// #610: a named report writes a state node (#605), but it
    /// must never be a row in the orchestration tree, even once
    /// selected elsewhere brings up its own details.
    #[test]
    fn tree_has_no_row_for_a_named_report() {
        let plan = sample_plan();
        let mut model = RunModel::new();
        // `sample_plan` has no report of its own to mark
        // `prime.status` through `PlanTree::is_report_path` -- the
        // same `--events` `report` line a real engine would also
        // emit for it is what `RunModel::observe` falls back to
        // instead (the "no plan" rule), exactly as `osi watch` or a
        // `use: inline:`/`ref:` child would have to rely on it too.
        model.observe_event(&Event::Report {
            ts: "t0".to_string(),
            path: "prime.status".to_string(),
            level: oscilloscope_core::observe::ReportLevel::Info,
            message: "on track".to_string(),
            data: None,
            data_truncated: false,
        });
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "a": {"value": "ok\n", "meta": {"created_at": "t0", "completed_at": "t1", "error": null, "provider": "shell"}},
            "status": {"value": {"message": "on track", "level": "info", "data": null},
                "meta": {"created_at": "t0", "completed_at": "t0"}}
        }});
        let text = snapshot(
            &plan,
            &mut model,
            Some(&state),
            ProcessState::Running,
            "cof",
            "prime.a",
        );
        // The report's own state node still appears in the *state*
        // pane (its own details apply there) -- only the
        // orchestration pane itself must never show a `status` row.
        // Issue #632 removed screen 2's own token bar (the previous
        // end anchor here, a full-width strip below every column so
        // it could never recur earlier) -- the orchestration pane is
        // now the last thing screen 2 draws, so everything after its
        // own title is in scope, and nothing later in the buffer
        // (the state/log columns' own trailing blank padding) has a
        // `status` of its own to false-positive on.
        let orchestration_pane = text
            .split_once("Flow ·")
            .map(|(_, after)| after)
            .expect("the flow pane should be in the snapshot");
        assert!(
            !orchestration_pane.contains("status"),
            "a named report must never show as a row in the orchestration tree: {orchestration_pane}"
        );
        insta::assert_snapshot!(text);
    }

    #[test]
    fn failed() {
        let plan = sample_plan();
        let mut model = RunModel::new();
        let state = json!({
            "runtime": {"last_run": {"completed_at": "t1"}},
            "prime": {"value": null, "meta": {"completed_at": "t1", "error": "prime.a: /bin/ls failed (exit 1): ls: no"},
            "a": {"value": null, "meta": {"created_at": "t0", "completed_at": "t1", "error": "/bin/ls failed (exit 1): ls: no", "provider": "shell"}}
        }});
        let text = snapshot(
            &plan,
            &mut model,
            Some(&state),
            ProcessState::exited(false),
            "cof",
            "prime.a",
        );
        insta::assert_snapshot!(text);
    }

    #[test]
    fn failed_and_handled() {
        let plan = sample_plan();
        let mut model = RunModel::new();
        let state = json!({
            "runtime": {"last_run": {"completed_at": "t1"}},
            "prime": {"value": true, "meta": {"completed_at": "t1", "error": null},
            "a": {"value": "ok\n", "meta": {"created_at": "t0", "completed_at": "t1", "error": null, "provider": "shell"}},
            "b": {"value": null, "meta": {"created_at": "t0", "completed_at": "t1", "error": "/bin/ls failed (exit 1): ls: no", "provider": "shell"}}
        }});
        let text = snapshot(
            &plan,
            &mut model,
            Some(&state),
            ProcessState::exited(false),
            "cof",
            "prime.b",
        );
        insta::assert_snapshot!(text);
    }

    /// Issue #691's own follow-up: once a run has ended, there is
    /// nothing left to follow -- the Flow's own title must drop
    /// `· Following` the instant the run does, never waiting on a
    /// key press to notice (the Tape's own chrome already behaves
    /// this way: its status line reads the run's own end the moment
    /// it happens, regardless of any selection or follow state).
    #[test]
    fn the_title_drops_following_the_instant_the_run_ends() {
        let plan = sample_plan();
        let mut model = RunModel::new();
        let state = json!({
            "runtime": {"last_run": {"completed_at": "t1"}},
            "prime": {"value": true, "meta": {"completed_at": "t1", "error": null},
            "a": {"value": "ok\n", "meta": {"created_at": "t0", "completed_at": "t1", "error": null, "provider": "shell"}}
        }});
        let text = snapshot_at(
            120,
            24,
            &plan,
            &mut model,
            Some(&state),
            ProcessState::exited(false),
            "cof",
            "prime.a",
            &[],
            true,
        );
        assert!(
            !text.contains("Following"),
            "an ended run has nothing left to follow: {text}"
        );
    }

    #[test]
    fn cancelled_row_with_no_final_write_yet() {
        // The process exited and osi itself forwarded a signal
        // (`interrupted: true`), but the state it has is a snapshot
        // from *before* the final write landed (no `runtime` key at
        // all) -- a transient race, not an ended run. `prime.a`'s own
        // row still reads cancelled (DESIGN.md §2.1 rule 2), but the
        // header, which has no sign this run specifically failed, now
        // correctly reads "aborted" rather than reusing the row's own
        // `interrupted` flag (see
        // `header_reads_cancelled_once_the_final_state_lands` below for
        // the real cancelled-header case).
        let plan = sample_plan();
        let mut model = RunModel::new();
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "a": {"value": null, "meta": {"created_at": "t0", "completed_at": null, "provider": "shell"}}
        }});
        let text = snapshot(
            &plan,
            &mut model,
            Some(&state),
            ProcessState::exited(true),
            "cof",
            "prime.a",
        );
        insta::assert_snapshot!(text);
    }

    #[test]
    fn header_reads_cancelled_once_the_final_state_lands() {
        // A regression: a run the user cancelled
        // (first SIGINT) always gets a final write before cof exits
        // (DESIGN.md §4.1) -- `runtime.last_run.completed_at` set and
        // `prime.meta.error` starting with "Interrupted". The header
        // must read "cancelled", not "failed".
        let plan = sample_plan();
        let mut model = RunModel::new();
        let state = json!({
            "runtime": {"last_run": {"completed_at": "t1"}},
            "prime": {"value": false, "meta": {"completed_at": "t1", "error": "Interrupted (Ctrl-C/SIGINT)"},
            "a": {"value": null, "meta": {"created_at": "t0", "completed_at": "t1", "error": null, "provider": "shell"}}
        }});
        let text = snapshot(
            &plan,
            &mut model,
            Some(&state),
            ProcessState::exited(true),
            "cof",
            "prime.a",
        );
        insta::assert_snapshot!(text);
    }

    #[test]
    fn aborted_no_final_state() {
        // The other one-column-fallback golden kept at 70×20.
        let plan = sample_plan();
        let mut model = RunModel::new();
        let text = snapshot_one_column(
            &plan,
            &mut model,
            None,
            ProcessState::exited(false),
            "cof",
            "prime.a",
        );
        insta::assert_snapshot!(text);
    }

    #[test]
    fn header_reads_failed_for_an_invalid_document_with_no_final_state() {
        // A regression: an invalid document
        // (cof exits 1 before execution, with no state file and its
        // own `{"ok": false, "error": ...}` JSON on stdout) must read
        // "failed", not "aborted" (DESIGN.md §2.1 rule 7's "no ended
        // state" branch).
        let plan = sample_plan();
        let mut model = RunModel::new();
        let text = snapshot(
            &plan,
            &mut model,
            None,
            ProcessState::Exited {
                interrupted: false,
                likely_failed: true,
                has_failure_reason: true,
                exited_at: None,
            },
            "cof",
            "prime.a",
        );
        insta::assert_snapshot!(text);
    }

    #[test]
    fn osi_watch() {
        let plan = sample_plan();
        let mut model = RunModel::new();
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "a": {"value": null, "meta": {"created_at": "t0", "completed_at": null, "provider": "shell"}}
        }});
        let text = snapshot(
            &plan,
            &mut model,
            Some(&state),
            ProcessState::Running,
            "watch",
            "prime.a",
        );
        insta::assert_snapshot!(text);
    }

    /// Every golden in this module that selects a plain station
    /// funnels through this one draw call (issue #691: the Flow
    /// screen replaces the old tree, but every other screen's own
    /// selected-pane/log-pane behaviour this module checks is
    /// unrelated to that and still needs a real selection to pin a
    /// row's own details against).
    #[allow(clippy::too_many_arguments)]
    fn snapshot_at(
        width: u16,
        height: u16,
        plan: &PlanTree,
        model: &mut RunModel,
        state: Option<&Value>,
        process: ProcessState,
        engine: &str,
        selected: &str,
        log_lines: &[String],
        follow: bool,
    ) -> String {
        let rendered = render::build(
            "do-thing.yml",
            engine,
            plan,
            model,
            state,
            process,
            5.0,
            "2026-01-01T00:00:05Z",
            &[],
        );
        let flow_screen = oscilloscope_core::screens::build_flow(
            &rendered.unfolded_rows,
            &rendered.rows,
            &oscilloscope_core::model::flatten_state(state.unwrap_or(&Value::Null)),
            plan,
            model,
            &rendered.header,
            state,
            &[],
            Some(selected),
            &test_zone(),
            rendered.header.run_end_ts.as_deref(),
            "2026-01-01T00:00:00Z",
            rendered
                .unfolded_rows
                .first()
                .map(|r| r.path.as_str())
                .unwrap_or_default(),
            oscilloscope_core::rail::build_level_track(
                &rendered.unfolded_rows,
                &oscilloscope_core::model::flatten_state(state.unwrap_or(&Value::Null)),
                plan,
                &rendered.header,
                state,
                &test_zone(),
                model,
                "2026-01-01T00:00:00Z",
                rendered
                    .unfolded_rows
                    .first()
                    .map(|r| r.path.as_str())
                    .unwrap_or_default(),
            ),
        );
        let mut app = App::new(engine == "watch");
        app.screen = oscilloscope_core::screens::Screen::Flow;
        app.selected_path = Some(selected.to_string());
        app.follow = follow;
        let test_theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Terminal);
        let test_ctx = DrawCtx {
            theme: &test_theme,
            theme_banner: None,
            zone: &test_zone(),
            no_animation: false,
        };
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                draw(
                    f,
                    &rendered,
                    None,
                    log_lines,
                    &mut app,
                    state,
                    &test_ctx,
                    0,
                    "2026-01-01T00:00:00Z",
                    None,
                    None,
                    Some(&flow_screen),
                    None,
                    None,
                )
            })
            .unwrap();
        terminal.backend().to_string()
    }

    /// [`snapshot_at`], at 100x24 -- the two-column size, under
    /// `thresholds::TWO_COLUMN_MIN_WIDTH`/`_MIN_HEIGHT`'s own
    /// opposite, big enough for the Flow rail's own Story pane too.
    #[allow(clippy::too_many_arguments)]
    fn snapshot(
        plan: &PlanTree,
        model: &mut RunModel,
        state: Option<&Value>,
        process: ProcessState,
        engine: &str,
        selected: &str,
    ) -> String {
        snapshot_at(
            100,
            24,
            plan,
            model,
            state,
            process,
            engine,
            selected,
            &[],
            false,
        )
    }

    /// [`snapshot`], at 70x20 -- below 80 columns, so the Flow
    /// screen's own fallback to the Tape is what gets exercised for
    /// any golden here that selects screen 2.
    #[allow(clippy::too_many_arguments)]
    fn snapshot_one_column(
        plan: &PlanTree,
        model: &mut RunModel,
        state: Option<&Value>,
        process: ProcessState,
        engine: &str,
        selected: &str,
    ) -> String {
        snapshot_at(
            70,
            20,
            plan,
            model,
            state,
            process,
            engine,
            selected,
            &[],
            false,
        )
    }

    /// [`snapshot`], with the log pane given real lines (every golden
    /// here left it empty) -- `snapshot` itself is just this with none.
    #[allow(clippy::too_many_arguments)]
    fn snapshot_with_log(
        plan: &PlanTree,
        model: &mut RunModel,
        state: Option<&Value>,
        process: ProcessState,
        engine: &str,
        selected: &str,
        log_lines: &[String],
    ) -> String {
        snapshot_at(
            100, 24, plan, model, state, process, engine, selected, log_lines, false,
        )
    }

    /// [`snapshot_at`], at a terminal big enough for every pane.
    #[allow(clippy::too_many_arguments)]
    fn snapshot_full_layout(
        plan: &PlanTree,
        model: &mut RunModel,
        state: Option<&Value>,
        process: ProcessState,
        engine: &str,
        selected: &str,
        log_lines: &[String],
    ) -> String {
        snapshot_at(
            120, 40, plan, model, state, process, engine, selected, log_lines, false,
        )
    }

    /// [`sample_plan`]'s own `a` is a tool, not a prompt -- selecting
    /// it here would read as `RowKind::Tool` regardless of any
    /// `prompt_sent`/`tokens_*` meta the state carries, since the
    /// plan always wins over a meta-shape guess, leaving this golden
    /// with no `sent`/`received` blocks to actually show at all. A
    /// plan whose `a` really is a prompt is the one thing this test
    /// needs beyond `sample_plan`'s own shape.
    fn prompt_a_tool_b_plan() -> PlanTree {
        let root_path = EffectPath::root();
        let a_path = root_path.clone().push_name("a");
        let b_path = root_path.clone().push_name("b");
        let root = Op {
            path: root_path,
            name: Some("prime".to_string()),
            kind: NodeKind::Control(Region::Block {
                ops: vec![prompt(a_path, "a"), tool(b_path, "b", OnError::Continue)],
                overlay: false,
            }),
            on_error: OnError::Fail,
            labels: None,
            enabled: true,
            resume_mode: electricity_bytecode::ResumeMode::Continue,
            label: None,
        };
        let program = Program {
            root,
            prompts: Default::default(),
            effect_names: Default::default(),
            document: None,
            runtime_block: None,
            interface: None,
            adapter: None,
            model: None,
        };
        PlanTree::from_program(&program)
    }

    /// A selected, finished prompt at 120×40 -- the
    /// `sent`/`received` blocks must land right after `path`/`type`,
    /// before `plan`/the meta list, and each snippet must cap at
    /// [`SNIPPET_MAX_LINES`] wrapped lines so both blocks stay on
    /// screen together rather than one pushing the other past the
    /// details pane's own golden-section height.
    #[test]
    fn full_layout_with_a_selected_finished_prompts_sent_received_blocks() {
        let plan = prompt_a_tool_b_plan();
        let mut model = RunModel::new();
        let long_prompt = "summarize the quarterly report and call out every risk factor you can find in the appendix tables, in plain prose, no bullet points";
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "a": {"value": "the summary text", "meta": {"created_at": "t0", "completed_at": "t1", "adapter": "scripted", "prompt_sent": long_prompt, "prompt_chars": 131, "tokens_sent_total": 120, "tokens_received_total": 340}},
            "b": {"value": "ok\n", "meta": {"created_at": "t1", "completed_at": "t2", "provider": "shell"}}
        }});
        let text = snapshot_full_layout(
            &plan,
            &mut model,
            Some(&state),
            ProcessState::Running,
            "cof",
            "prime.a",
            &[],
        );
        insta::assert_snapshot!(text);
    }

    /// Issue #635: a selected prompt that hasn't replied yet shows
    /// `asked:` with its own sent snippet, then `doing:` with
    /// "waiting for the reply" and its own in-flight token count --
    /// `produced:` reads "(when done)" rather than any real value,
    /// since nothing has come back yet.
    #[test]
    fn full_layout_with_a_selected_running_prompt_shows_asked_and_waiting_for_the_reply() {
        let plan = prompt_a_tool_b_plan();
        let mut model = RunModel::new();
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "a": {"value": null, "meta": {"created_at": "t0", "completed_at": null, "adapter": "scripted",
                "prompt_sent": "summarize the quarterly report", "prompt_chars": 30, "tokens_sent_total": 42}}
        }});
        let text = snapshot_full_layout(
            &plan,
            &mut model,
            Some(&state),
            ProcessState::Running,
            "cof",
            "prime.a",
            &[],
        );
        assert!(text.contains("asked:"), "{text}");
        assert!(text.contains("waiting for the reply"), "{text}");
        assert!(text.contains("(when done)"), "{text}");
        insta::assert_snapshot!(text);
    }
}

/// Issue #535's own "buffer test" acceptance item: pins a highlighted
/// cell's style, and that a named theme paints the background of an
/// empty cell -- both read straight from a `ratatui::buffer::Buffer`,
/// not a `row_line`/`Line` style, since that's what the acceptance
/// item actually asks for.
#[cfg(test)]
mod highlight_tests {
    use super::*;
    use oscilloscope_core::model::{RowStatus, StatusKind};
    use oscilloscope_core::render::{Header, RenderState, Row, RowKind};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::theme::{Theme, ThemeName};

    fn minimal_render_state() -> RenderState {
        RenderState {
            header: Header {
                document: "do-thing.yml".to_string(),
                description: None,
                engine: "cof".to_string(),
                run_id: None,
                label: None,
                status: oscilloscope_core::model::RunStatus::Running,
                elapsed_s: 1.0,
                run_start_ts: None,
                run_end_ts: None,
                effects_done: 1,
                effects_planned: Some(1),
                effects_planned_is_lower_bound: false,
                effects_planned_full: None,
                tokens_sent: 0,
                tokens_received: 0,
                tokens_sent_live_estimate: 0,
                tokens_received_live_estimate: 0,
                tokens_cached_in: None,
                cost: None,
                innermost_loop_eta_s: None,
                innermost_loop_eta_ts: None,
                history_eta_ts: None,
                history_eta_rarer: Vec::new(),
                history_phases: Default::default(),
                usual_dev_pct: None,
                history_usual_total_s: None,
                history_usual_total_tokens: None,
                history_same_hash_count: None,
                history_step_usual: Default::default(),
                latest_report: None,
                engine_alive: true,
            },
            unfolded_rows: Vec::new(),
            rows: vec![Row {
                path: "prime.a".to_string(),
                depth: 1,
                label: "a".to_string(),
                kind: RowKind::Tool,
                status: RowStatus {
                    kind: StatusKind::Done,
                    skip_reason: None,
                    retrying: false,
                },
                duration_s: None,
                loop_progress: None,
                dim: None,
                has_children: false,
            }],
            state_rows: Vec::new(),
            token_bar: Default::default(),
            log: Vec::new(),
        }
    }

    #[test]
    fn the_icon_draws_at_every_width() {
        let rendered = minimal_render_state();
        let theme = Theme::for_name(ThemeName::Terminal);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &test_zone(),
            no_animation: false,
        };
        // Screen::Tape, the only screen that still draws its own
        // content below 80 columns -- Signal, Flow and Store (issue
        // #695) all bounce to it instead at that width, which would
        // leave this test's own narrowest case drawing nothing at
        // all for one real frame.
        let plan = oscilloscope_core::plan::PlanTree::empty();
        let flat = std::collections::BTreeMap::new();
        let model = oscilloscope_core::model::RunModel::new();
        let tape_screen = oscilloscope_core::screens::build_tape(
            &rendered.rows,
            &rendered.unfolded_rows,
            &rendered.header,
            &flat,
            &plan,
            &model,
            None,
            None,
            true,
            "2026-01-01T00:00:00Z",
        );
        let first_cell_is_blank = |width: u16| -> bool {
            let mut app = App::new(false);
            app.screen = oscilloscope_core::screens::Screen::Tape;
            let backend = TestBackend::new(width, 24);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal
                .draw(|f| {
                    draw(
                        f,
                        &rendered,
                        None,
                        &[],
                        &mut app,
                        None,
                        &ctx,
                        0,
                        "2026-01-01T00:00:00Z",
                        Some(&tape_screen),
                        None,
                        None,
                        None,
                        None,
                    )
                })
                .unwrap();
            terminal.backend().buffer()[(1, 0)].symbol() == " "
        };
        // 60, not an arbitrarily narrower width: issue #678's own
        // 60x24 floor means nothing ever renders this band at all
        // below it, on any screen.
        assert!(
            !first_cell_is_blank(60),
            "the icon's own trace must draw even on a narrow terminal"
        );
        assert!(
            !first_cell_is_blank(100),
            "the icon's own trace must draw on a wide terminal too"
        );
    }

    /// Issue #535's own theme acceptance item: a named theme paints
    /// the whole screen's background, so an otherwise-untouched cell
    /// still reads the theme's background colour. `(95, 21)` is
    /// blank space in the Totals row (issue #678's shared chrome),
    /// to the right of its own content -- that row's own `Paragraph`
    /// sets no style of its own, unlike the header band above it,
    /// which fills its entire row, so this is the simplest cell
    /// left showing only the base fill.
    #[test]
    fn a_named_theme_paints_the_background_of_an_empty_cell() {
        let rendered = minimal_render_state();
        let theme = Theme::for_name(ThemeName::Nord);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &test_zone(),
            no_animation: false,
        };
        let mut app = App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Store;
        let backend = TestBackend::new(100, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                draw(
                    f,
                    &rendered,
                    None,
                    &[],
                    &mut app,
                    None,
                    &ctx,
                    0,
                    "2026-01-01T00:00:00Z",
                    None,
                    None,
                    None,
                    None,
                    None,
                )
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        assert_eq!(buffer[(95, 21)].bg, theme.background.unwrap());
    }

    /// The base fill set only `bg`, so a named theme's
    /// own `text` colour never actually painted anything -- a plain
    /// cell (nothing drawn over it but the base fill) must read the
    /// theme's `text`, not the terminal's own default foreground.
    /// `(95, 21)` is blank space in the Totals row (issue #678's
    /// shared chrome), to the right of its own content -- the
    /// simplest cell that's reliably untouched by anything but the
    /// base fill.
    #[test]
    fn a_named_theme_paints_the_default_text_colour_of_an_empty_cell() {
        let rendered = minimal_render_state();
        let theme = Theme::for_name(ThemeName::SolarizedLight);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &test_zone(),
            no_animation: false,
        };
        let mut app = App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Store;
        let backend = TestBackend::new(100, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                draw(
                    f,
                    &rendered,
                    None,
                    &[],
                    &mut app,
                    None,
                    &ctx,
                    0,
                    "2026-01-01T00:00:00Z",
                    None,
                    None,
                    None,
                    None,
                    None,
                )
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        assert_eq!(buffer[(95, 21)].symbol(), " ");
        assert_eq!(buffer[(95, 21)].fg, theme.text);
    }

    #[test]
    fn the_terminal_theme_paints_no_background_at_all() {
        let rendered = minimal_render_state();
        let theme = Theme::for_name(ThemeName::Terminal);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &test_zone(),
            no_animation: false,
        };
        let mut app = App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Store;
        let backend = TestBackend::new(100, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                draw(
                    f,
                    &rendered,
                    None,
                    &[],
                    &mut app,
                    None,
                    &ctx,
                    0,
                    "2026-01-01T00:00:00Z",
                    None,
                    None,
                    None,
                    None,
                    None,
                )
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        assert_eq!(buffer[(0, 0)].bg, Color::Reset);
    }
}

/// Issue #863: the Flow rail's own breadcrumb row, cut from the
/// left with a single ⋯ when it does not fit, keeping the
/// innermost (trailing) levels -- never a plain paragraph's own
/// hard clip on the right.
#[cfg(test)]
mod flow_breadcrumb_tests {
    use super::*;

    fn plain(spans: Vec<Span<'static>>) -> String {
        spans.into_iter().map(|s| s.content.into_owned()).collect()
    }

    #[test]
    fn a_short_chain_draws_in_full() {
        let text = plain(flow_breadcrumb_spans(
            &["rounds 2 of ≤6".to_string()],
            40,
            Style::default(),
            Style::default(),
            Style::default(),
        ));
        assert_eq!(text, " run › rounds 2 of ≤6");
    }

    #[test]
    fn a_long_chain_cuts_from_the_left_keeping_the_innermost_levels() {
        let segments = vec![
            "groups 2 of ≤6".to_string(),
            "files 3 of 8".to_string(),
            "build".to_string(),
        ];
        let text = plain(flow_breadcrumb_spans(
            &segments,
            40,
            Style::default(),
            Style::default(),
            Style::default(),
        ));
        assert!(text.chars().count() <= 40, "{text:?}");
        assert_eq!(text, " ⋯ › files 3 of 8 › build");
        assert!(
            !text.contains("run"),
            "run itself should be the first to drop; {text:?}"
        );
    }
}

#[cfg(test)]
mod tape_live_tests {
    use super::*;
    use oscilloscope_core::model::{ProcessState, RunModel};
    use oscilloscope_core::plan::PlanTree;
    use oscilloscope_core::render;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use serde_json::{Value, json};

    use crate::keys::App;

    // -------------------------------------------------------------
    // A running prompt's live token figures (issue #675)
    // -------------------------------------------------------------

    fn tape_snapshot_at(width: u16, height: u16, state: &Value, now: &str) -> String {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        let rendered = render::build(
            "do-thing.yml",
            "cof",
            &plan,
            &mut model,
            Some(state),
            ProcessState::Running,
            1.0,
            now,
            &[],
        );
        let flat = oscilloscope_core::model::flatten_state(state);
        let tape_screen = oscilloscope_core::screens::build_tape(
            &rendered.rows,
            &rendered.unfolded_rows,
            &rendered.header,
            &flat,
            &plan,
            &model,
            Some(state),
            Some("prime.ask"),
            true,
            now,
        );
        let mut app = App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Tape;
        let test_theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Terminal);
        let test_ctx = DrawCtx {
            theme: &test_theme,
            theme_banner: None,
            zone: &test_zone(),
            no_animation: false,
        };
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                draw(
                    f,
                    &rendered,
                    None,
                    &[],
                    &mut app,
                    Some(state),
                    &test_ctx,
                    0,
                    now,
                    Some(&tape_screen),
                    None,
                    None,
                    None,
                    None,
                )
            })
            .unwrap();
        terminal.backend().to_string()
    }

    fn running_prompt_state(live: Value) -> Value {
        json!({"prime": {"value": null, "meta": {"completed_at": null},
            "ask": {"value": null, "meta": {"created_at": "2026-10-08T11:46:43Z", "completed_at": null,
                "adapter": live["adapter"].clone(), "model": "m", "prompt_chars": 1400,
                "prompt_sent": "Reply as the maintainer.",
                "live": live}}
        }})
    }

    const TAPE_NOW: &str = "2026-10-08T11:46:44Z";

    fn waiting_for_first_token_state() -> Value {
        running_prompt_state(json!({
            "v": 1, "attempt": 0, "adapter": "ollama", "model": "m",
            "started_at": "2026-10-08T11:46:43Z", "updated_at": "2026-10-08T11:46:43Z",
            "streaming": true, "first_token_at": null,
            "tokens_sent": null, "tokens_sent_estimate": 350, "tokens_received": null,
            "tokens_received_estimate": null, "chars_received": 0, "tokens_per_second": null
        }))
    }

    #[test]
    fn tape_running_prompt_waiting_for_first_token_at_120x30() {
        insta::assert_snapshot!(tape_snapshot_at(
            120,
            30,
            &waiting_for_first_token_state(),
            TAPE_NOW
        ));
    }

    #[test]
    fn tape_running_prompt_waiting_for_first_token_at_80x24() {
        insta::assert_snapshot!(tape_snapshot_at(
            80,
            24,
            &waiting_for_first_token_state(),
            TAPE_NOW
        ));
    }

    /// Mid-stream with estimates only -- the Ollama shape.
    fn mid_stream_estimate_state() -> Value {
        running_prompt_state(json!({
            "v": 1, "attempt": 0, "adapter": "ollama", "model": "m",
            "started_at": "2026-10-08T11:46:43Z", "updated_at": "2026-10-08T11:46:44Z",
            "streaming": true, "first_token_at": "2026-10-08T11:46:43.6Z",
            "tokens_sent": null, "tokens_sent_estimate": 350, "tokens_received": null,
            "tokens_received_estimate": 41, "chars_received": 160, "tokens_per_second": 68.0
        }))
    }

    #[test]
    fn tape_running_prompt_mid_stream_estimate_at_120x30() {
        insta::assert_snapshot!(tape_snapshot_at(
            120,
            30,
            &mid_stream_estimate_state(),
            TAPE_NOW
        ));
    }

    #[test]
    fn tape_running_prompt_mid_stream_estimate_at_80x24() {
        insta::assert_snapshot!(tape_snapshot_at(
            80,
            24,
            &mid_stream_estimate_state(),
            TAPE_NOW
        ));
    }

    /// Mid-stream with exact input tokens -- the Anthropic shape
    /// (`tokens_sent` set at `message_start`).
    fn mid_stream_exact_sent_state() -> Value {
        running_prompt_state(json!({
            "v": 1, "attempt": 0, "adapter": "anthropic", "model": "m",
            "started_at": "2026-10-08T11:46:43Z", "updated_at": "2026-10-08T11:46:44Z",
            "streaming": true, "first_token_at": "2026-10-08T11:46:43.7Z",
            "tokens_sent": 348, "tokens_sent_estimate": 350, "tokens_received": null,
            "tokens_received_estimate": 5, "chars_received": 20, "tokens_per_second": null
        }))
    }

    #[test]
    fn tape_running_prompt_mid_stream_exact_sent_at_120x30() {
        insta::assert_snapshot!(tape_snapshot_at(
            120,
            30,
            &mid_stream_exact_sent_state(),
            TAPE_NOW
        ));
    }

    #[test]
    fn tape_running_prompt_mid_stream_exact_sent_at_80x24() {
        insta::assert_snapshot!(tape_snapshot_at(
            80,
            24,
            &mid_stream_exact_sent_state(),
            TAPE_NOW
        ));
    }

    /// A non-streaming adapter: only the clock is live.
    fn non_streaming_state() -> Value {
        running_prompt_state(json!({
            "v": 1, "attempt": 0, "adapter": "litellm", "model": "m",
            "started_at": "2026-10-08T11:46:43Z", "updated_at": "2026-10-08T11:46:44Z",
            "streaming": false, "first_token_at": null,
            "tokens_sent": null, "tokens_sent_estimate": 350, "tokens_received": null,
            "tokens_received_estimate": null, "chars_received": null, "tokens_per_second": null
        }))
    }

    #[test]
    fn tape_running_prompt_non_streaming_adapter_at_120x30() {
        insta::assert_snapshot!(tape_snapshot_at(120, 30, &non_streaming_state(), TAPE_NOW));
    }

    #[test]
    fn tape_running_prompt_non_streaming_adapter_at_80x24() {
        insta::assert_snapshot!(tape_snapshot_at(80, 24, &non_streaming_state(), TAPE_NOW));
    }

    /// A second attempt after a retry.
    fn retry_attempt_state() -> Value {
        running_prompt_state(json!({
            "v": 1, "attempt": 1, "adapter": "ollama", "model": "m",
            "started_at": "2026-10-08T11:46:50Z", "updated_at": "2026-10-08T11:46:51Z",
            "streaming": true, "first_token_at": null,
            "tokens_sent": null, "tokens_sent_estimate": 350, "tokens_received": null,
            "tokens_received_estimate": null, "chars_received": 0, "tokens_per_second": null
        }))
    }

    #[test]
    fn tape_running_prompt_retry_attempt_at_120x30() {
        insta::assert_snapshot!(tape_snapshot_at(
            120,
            30,
            &retry_attempt_state(),
            "2026-10-08T11:46:51Z"
        ));
    }

    #[test]
    fn tape_running_prompt_retry_attempt_at_80x24() {
        insta::assert_snapshot!(tape_snapshot_at(
            80,
            24,
            &retry_attempt_state(),
            "2026-10-08T11:46:51Z"
        ));
    }

    /// A node whose `meta.live` is malformed never crashes -- read as
    /// today, elapsed time alone.
    #[test]
    fn tape_running_prompt_with_malformed_live_never_crashes() {
        let state = json!({"prime": {"value": null, "meta": {"completed_at": null},
            "ask": {"value": null, "meta": {"created_at": "2026-10-08T11:46:43Z", "completed_at": null,
                "adapter": "ollama", "model": "m", "prompt_chars": 40, "live": "not an object"}}
        }});
        insta::assert_snapshot!(tape_snapshot_at(120, 30, &state, TAPE_NOW));
    }

    /// Issue #675's events-only attach: `osi watch` on `--events`
    /// alone drives the same figures from the latest `progress` line,
    /// with no live state (`meta.live`) at all.
    #[test]
    fn tape_running_prompt_events_only_replay_at_120x30() {
        let plan = PlanTree::empty();
        let mut model = RunModel::new();
        model.observe_event(&oscilloscope_core::observe::Event::RunStart {
            ts: "2026-10-08T11:46:43Z".to_string(),
            run_id: "r1".to_string(),
            pid: None,
            engine: Some("cof".to_string()),
            config: None,
            label: None,
        });
        model.observe_event(&oscilloscope_core::observe::Event::Start {
            ts: "2026-10-08T11:46:43Z".to_string(),
            id: Some(1),
            path: "prime.ask".to_string(),
            label: None,
        });
        model.observe_event(&oscilloscope_core::observe::Event::Progress {
            ts: "2026-10-08T11:46:44Z".to_string(),
            id: Some(1),
            path: "prime.ask".to_string(),
            ms: Some(1200),
            tokens_received_estimate: Some(41),
            chars_received: Some(160),
            tokens_sent: None,
            tokens_sent_estimate: Some(350),
            first_token_ms: Some(600),
        });
        let now = "2026-10-08T11:46:44.2Z";
        let rendered = render::build(
            "do-thing.yml",
            "cof",
            &plan,
            &mut model,
            None,
            ProcessState::Running,
            1.2,
            now,
            &[],
        );
        let flat = oscilloscope_core::model::flatten_state(&Value::Null);
        let tape_screen = oscilloscope_core::screens::build_tape(
            &rendered.rows,
            &rendered.unfolded_rows,
            &rendered.header,
            &flat,
            &plan,
            &model,
            None,
            Some("prime.ask"),
            true,
            now,
        );
        let mut app = App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Tape;
        let test_theme = crate::theme::Theme::for_name(crate::theme::ThemeName::Terminal);
        let test_ctx = DrawCtx {
            theme: &test_theme,
            theme_banner: None,
            zone: &test_zone(),
            no_animation: false,
        };
        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                draw(
                    f,
                    &rendered,
                    None,
                    &[],
                    &mut app,
                    None,
                    &test_ctx,
                    0,
                    now,
                    Some(&tape_screen),
                    None,
                    None,
                    None,
                    None,
                )
            })
            .unwrap();
        insta::assert_snapshot!(terminal.backend().to_string());
    }
}

/// The `.mock` frames under `../../design/frames/` (issue #678's
/// "the frames are the contract"): a plain-text grid of `{role
/// [bold|dim] [on:bg-role]}text{/}` spans, one line per screen row,
/// resolved through a real [`Theme`] and compared cell for cell
/// (symbol, fg, bg, bold, dim) against a real `ratatui::buffer::
/// Buffer` [`draw`] actually produced. A frame that cannot match
/// exactly is a design question, not something this parser papers
/// over: it panics on anything it does not recognise rather than
/// guessing.
#[cfg(test)]
mod tape_frame_goldens {
    use super::*;
    use oscilloscope_core::render::{Header, RenderState};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::theme::{Theme, ThemeName};

    /// These frames' status lines still name a pass `iter_N` (§3.2),
    /// and some a step that finished just before the newest. osi's
    /// own, by frame, drawn in the frame's styles
    /// ([`status_row_reading`]).
    const STATUS_LINES: [(&str, &str); 3] = [
        ("all--tape--180x48", SNAP6),
        ("all--signal--180x48", SNAP6),
        ("all--combined-signal--180x48", SNAP6),
    ];
    const SNAP6: &str = "✓ classify.yml · labels › T-106 › label finished · 0.8s ago";

    fn frames_dir() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../design/frames")
    }

    /// The frames' own zone (issue #613's "one clock"): drawn in
    /// UTC-8 -- `run2/events.jsonl`'s `run_start` is `20:50:47Z`,
    /// the frames' header reads `12:50:47`.
    fn frame_zone() -> chrono::FixedOffset {
        chrono::FixedOffset::west_opt(8 * 3600).unwrap()
    }

    fn fixtures_dir() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../design/fixtures")
    }

    fn load_json(path: &std::path::Path) -> serde_json::Value {
        serde_json::from_str(
            &std::fs::read_to_string(path)
                .unwrap_or_else(|e| panic!("couldn't read {path:?}: {e}")),
        )
        .unwrap_or_else(|e| panic!("{path:?}: invalid JSON: {e}"))
    }

    /// `ts` at or before `cutoff` (RFC3339), for the state tree
    /// ([`truncate_state_to`]) and for `events.jsonl`.
    fn at_or_before(ts: &str, cutoff: &str) -> bool {
        oscilloscope_core::observe::duration_seconds(ts, cutoff).is_some_and(|d| d >= 0.0)
    }

    fn demo_plan() -> oscilloscope_core::plan::PlanTree {
        let doc = fixtures_dir().join("demo.yml");
        let config = fixtures_dir().join("config.json");
        let program =
            oscilloscope_core::plan::compile(&doc, Some(&config), &indexmap::IndexMap::new())
                .unwrap_or_else(|e| panic!("demo.yml doesn't compile: {e}"));
        oscilloscope_core::plan::PlanTree::from_program(&program)
    }

    /// A real, disk-backed [`crate::history_io::HistoryHandle`] over
    /// `design/fixtures/hist/run-h1..3` (issue #678's own "usual"
    /// figures): each recorded with the real recorder (`history::
    /// build_record`, unmodified, the same one `design_fixture_
    /// history_medians_match_the_builders_own_summary` already checks
    /// against `hist/history.json`), then written under `demo.yml`'s
    /// own key so [`crate::history_io::apply_history`] finds them
    /// exactly the way a real run would. The returned [`tempfile::
    /// TempDir`] must outlive the handle.
    fn demo_history() -> (tempfile::TempDir, crate::history_io::HistoryHandle) {
        let plan = demo_plan();
        let dir = tempfile::tempdir().unwrap();
        for run in ["hist/run-h1", "hist/run-h2", "hist/run-h3"] {
            let state = load_json(&fixtures_dir().join(run).join("state.live.json"));
            let mut model = oscilloscope_core::model::RunModel::new();
            model.observe(
                &state,
                &plan,
                oscilloscope_core::model::ProcessState::exited(false),
            );
            let record = oscilloscope_core::history::build_record(
                "demo.yml",
                None,
                None,
                Some("cof"),
                &state,
                &model,
                &plan,
            )
            .unwrap_or_else(|| panic!("{run}: not a finished, recordable run"));
            oscilloscope_core::history::append_record(dir.path(), "demo.yml", &record).unwrap();
        }
        let handle = crate::history_io::HistoryHandle::for_run(
            Some(dir.path().to_path_buf()),
            "demo.yml".to_string(),
            None,
            None,
        );
        (dir, handle)
    }

    #[derive(Clone, Copy, PartialEq, Debug)]
    struct MockCellStyle {
        fg: Color,
        bg: Color,
        bold: bool,
        dim: bool,
    }

    struct MockFrame {
        width: u16,
        height: u16,
        cells: Vec<Vec<(char, MockCellStyle)>>,
    }

    fn role_color(role: &str, theme: &Theme) -> Color {
        match role {
            "bg.base" => theme.background.expect("bg.base needs a themed background"),
            "bg.inset" => theme.bg_inset,
            "bg.surface" | "bg.overlay" => theme.bg_surface,
            "fg.default" | "fg.title" => theme.text,
            "fg.muted" => theme.fg_muted,
            "fg.faint" => theme.dim,
            "fg.on-accent" => theme.on_accent,
            "border.default" => theme.border,
            "border.focus" => theme.border_focused,
            "accent.primary" => theme.accent_primary,
            "accent.secondary" => theme.accent_secondary,
            "selection.bg" => theme.selection_bg,
            "selection.fg" => theme.selection_fg,
            "status.success" => theme.status_done,
            "status.warning" => theme.warning,
            "status.error" => theme.status_failed,
            "status.info" => theme.status_info,
            "table.header" => theme.text,
            "statusbar.bg" => theme.statusbar_bg,
            "statusbar.fg" => theme.statusbar_fg,
            "keyhint.key" => theme.keyhint_key,
            "keyhint.desc" => theme.keyhint_desc,
            other => panic!("tape_frame_goldens: unknown role {other:?}"),
        }
    }

    /// Parses one `{role [bold|dim] [on:bg-role]}` tag into a style,
    /// against `base` (the pane's own already-painted background --
    /// every span not carrying its own `on:` paints over it, never
    /// a bare `Color::Reset`). Issue #695: a tag can also be a bare
    /// `{on:bg-role}` with no role at all -- the Store's own
    /// container padding and inset rows, always blank spaces, for
    /// which `theme.text` stands in as the (never compared, per the
    /// space-cell rule below) foreground.
    fn parse_tag(tag: &str, base_bg: Color, theme: &Theme) -> MockCellStyle {
        let mut parts = tag.split(' ');
        let first = parts.next().expect("a span's tag names a role first");
        let mut bold = false;
        let mut dim = false;
        let mut bg = base_bg;
        let mut role = first;
        if let Some(bg_role) = first.strip_prefix("on:") {
            bg = role_color(bg_role, theme);
            role = "fg.default";
        }
        for part in parts {
            if part == "bold" {
                bold = true;
            } else if part == "dim" {
                dim = true;
            } else if let Some(bg_role) = part.strip_prefix("on:") {
                bg = role_color(bg_role, theme);
            } else if !part.is_empty() {
                panic!("tape_frame_goldens: unknown span attribute {part:?} in {tag:?}");
            }
        }
        MockCellStyle {
            fg: role_color(role, theme),
            bg,
            bold,
            dim,
        }
    }

    /// Parses one already-stripped-of-trailing-newline body line into
    /// its own row of styled cells.
    fn parse_row(line: &str, base_bg: Color, theme: &Theme) -> Vec<(char, MockCellStyle)> {
        let chars: Vec<char> = line.chars().collect();
        let mut out = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            // Issue #695: the Store's own gutter cells -- between
            // two tiles, never inside either one's own span -- are a
            // bare, untagged space in these two frames, the pane's
            // own base style (`parse_mock`'s own padding default):
            // always exactly one space, never a wider run.
            if chars[i] == ' ' {
                out.push((
                    ' ',
                    MockCellStyle {
                        fg: theme.text,
                        bg: base_bg,
                        bold: false,
                        dim: false,
                    },
                ));
                i += 1;
                continue;
            }
            assert_eq!(
                chars[i], '{',
                "tape_frame_goldens: expected a span tag at {line:?}[{i}]"
            );
            i += 1;
            let tag_start = i;
            while chars[i] != '}' {
                i += 1;
            }
            let tag: String = chars[tag_start..i].iter().collect();
            i += 1;
            let text_start = i;
            while !(chars[i] == '{'
                && chars.get(i + 1) == Some(&'/')
                && chars.get(i + 2) == Some(&'}'))
            {
                i += 1;
            }
            let text: &[char] = &chars[text_start..i];
            i += 3;
            let style = parse_tag(&tag, base_bg, theme);
            // A literal brace in the body (`{{topic}}`'s own
            // syntax, inside a preview line) is doubled so it can't
            // be mistaken for a tag's own `{`/`{/}`; collapse each
            // doubled pair back to one before painting the cell.
            let mut j = 0;
            while j < text.len() {
                if (text[j] == '{' || text[j] == '}') && text.get(j + 1) == Some(&text[j]) {
                    out.push((text[j], style));
                    j += 2;
                } else {
                    out.push((text[j], style));
                    j += 1;
                }
            }
        }
        out
    }

    /// Parses one `.mock` file (issue #678's own golden format): the
    /// `#!` metadata lines (only `size` is read; the rest -- region
    /// boxes, captions, notes -- document the frame for a human, not
    /// this comparison), then one line of spans per row.
    fn parse_mock(name: &str, theme: &Theme) -> MockFrame {
        let path = frames_dir().join(format!("{name}.mock"));
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("tape_frame_goldens: couldn't read {path:?}: {e}"));
        let mut width = 0u16;
        let mut height = 0u16;
        let mut body_lines: Vec<&str> = Vec::new();
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("#! size: ") {
                let (w, h) = rest.split_once('x').expect("size: WxH");
                width = w.parse().unwrap();
                height = h.parse().unwrap();
            } else if line.starts_with("#!") {
                continue;
            } else {
                body_lines.push(line);
            }
        }
        assert_eq!(
            body_lines.len(),
            height as usize,
            "{name}: expected {height} body lines, got {}",
            body_lines.len()
        );
        let base_bg = theme.background.unwrap_or(Color::Reset);
        let blank = (
            ' ',
            MockCellStyle {
                fg: theme.text,
                bg: base_bg,
                bold: false,
                dim: false,
            },
        );
        let cells = body_lines
            .iter()
            .map(|line| {
                let mut row = if line.is_empty() {
                    Vec::new()
                } else {
                    parse_row(line, base_bg, theme)
                };
                assert!(
                    row.len() <= width as usize,
                    "{name}: row {line:?} is wider than {width} cells"
                );
                // A line shorter than `width` (every blank one, and
                // any with trailing space trimmed by the builder) is
                // the rest of the pane's own base fill, never a
                // separate span of its own.
                row.resize(width as usize, blank);
                row
            })
            .collect();
        MockFrame {
            width,
            height,
            cells,
        }
    }

    /// How a drawn cell differs from the frame's, if it does.
    fn cell_mismatch(
        cell: &ratatui::buffer::Cell,
        &(expected_ch, expected_style): &(char, MockCellStyle),
    ) -> Option<String> {
        let actual_bold = cell.modifier.contains(Modifier::BOLD);
        let actual_dim = cell.modifier.contains(Modifier::DIM);
        let actual_ch = cell.symbol().chars().next().unwrap_or(' ');
        // Issue #695: a space cell's own foreground, weight
        // and dimness are invisible -- a mockup's blank
        // cells inherit the style of whatever text sits on
        // the same row in another tile (`design/tui-design.md`
        // doesn't draw them that way on purpose; it's an
        // artefact of the grid the frames were authored on),
        // so a space compares only its background and
        // character here, never its fg/bold/dim.
        let mismatch = if expected_ch == ' ' {
            actual_ch != expected_ch || cell.bg != expected_style.bg
        } else {
            actual_ch != expected_ch
                || cell.fg != expected_style.fg
                || cell.bg != expected_style.bg
                || actual_bold != expected_style.bold
                || actual_dim != expected_style.dim
        };
        mismatch.then(|| {
            format!(
                "got {actual_ch:?} fg={:?} bg={:?} bold={actual_bold} dim={actual_dim} -- want {expected_ch:?} fg={:?} bg={:?} bold={} dim={}",
                cell.fg, cell.bg, expected_style.fg, expected_style.bg, expected_style.bold, expected_style.dim
            )
        })
    }

    /// A frame's status row with `text` for its own, in its own
    /// styles: the glyph's cells and the fill after the text are the
    /// frame's, and the words after `finished` take the style that the
    /// frame's have.
    fn status_row_reading(row: &[(char, MockCellStyle)], text: &str) -> Vec<(char, MockCellStyle)> {
        const GLYPH_CELLS: usize = 3;
        let words_end = |text: &str| {
            let at = text.find(" finished").expect("a finished step") + " finished".len();
            text[..at].chars().count()
        };
        let frame_text: String = row.iter().map(|cell| cell.0).collect();
        let frame_words_end = words_end(&frame_text);
        let frame_end = frame_text.trim_end().chars().count();
        let style_of = |cells: std::ops::Range<usize>| {
            let mut styles = row[cells].iter().filter(|cell| cell.0 != ' ').map(|c| c.1);
            let first = styles.next().expect("some text");
            assert!(styles.all(|style| style == first), "{frame_text:?}");
            first
        };
        let words = style_of(GLYPH_CELLS..frame_words_end);
        let faint = style_of(frame_words_end..frame_end);
        // Every text starts with a blank and the glyph.
        let text = format!(" {text}");
        let text_words_end = words_end(&text);
        let mut want = row.to_vec();
        want[GLYPH_CELLS..frame_end].fill(row[row.len() - 1]);
        for (x, ch) in text.chars().enumerate() {
            want[x].0 = ch;
            if x >= GLYPH_CELLS {
                want[x].1 = if x < text_words_end { words } else { faint };
            }
        }
        want
    }

    /// Compares `buffer` against `mock` cell for cell, panicking with
    /// every mismatch found (not just the first) so a real divergence
    /// is reported all at once.
    /// `allowed_cells`: coordinates this comparison skips outright
    /// (issue #678's own "explicit, documented allow-list", never a
    /// weakened comparison across the whole frame) -- every caller
    /// but one passes `&[]`; see that one's own doc comment for why
    /// its two cells are listed.
    fn assert_matches_mock(
        buffer: &ratatui::buffer::Buffer,
        mock: &MockFrame,
        name: &str,
        allowed_cells: &[(u16, u16)],
    ) {
        assert_eq!(buffer.area.width, mock.width, "{name}: width");
        assert_eq!(buffer.area.height, mock.height, "{name}: height");
        let status_row = mock.height as usize - 2;
        let status_line = STATUS_LINES
            .iter()
            .find(|(frame, _)| *frame == name)
            .map(|(_, text)| status_row_reading(&mock.cells[status_row], text));
        let mut mismatches = Vec::new();
        for y in 0..mock.height {
            let row = match &status_line {
                Some(row) if y as usize == status_row => row,
                _ => &mock.cells[y as usize],
            };
            for x in 0..mock.width {
                if allowed_cells.contains(&(x, y)) {
                    continue;
                }
                if let Some(how) = cell_mismatch(&buffer[(x, y)], &row[x as usize]) {
                    mismatches.push(format!("({x},{y}): {how}"));
                }
            }
        }
        assert!(
            mismatches.is_empty(),
            "{name}: {} cell mismatch(es):\n{}",
            mismatches.len(),
            mismatches.join("\n")
        );
    }

    #[derive(Debug, Clone, PartialEq)]
    struct CellSnapshot {
        ch: char,
        fg: Color,
        bg: Color,
        bold: bool,
        dim: bool,
    }

    fn buffer_row_cells(
        buffer: &ratatui::buffer::Buffer,
        y: u16,
        x: std::ops::Range<u16>,
    ) -> Vec<CellSnapshot> {
        x.map(|x| {
            let cell = &buffer[(x, y)];
            let ch = cell.symbol().chars().next().unwrap_or(' ');
            // Issue #695's own space rule (`assert_matches_mock`):
            // a blank cell's own foreground, weight and dimness are
            // invisible, so this compares only its background and
            // character, the same as every other cell comparison
            // here does.
            if ch == ' ' {
                CellSnapshot {
                    ch,
                    fg: Color::Reset,
                    bg: cell.bg,
                    bold: false,
                    dim: false,
                }
            } else {
                CellSnapshot {
                    ch,
                    fg: cell.fg,
                    bg: cell.bg,
                    bold: cell.modifier.contains(Modifier::BOLD),
                    dim: cell.modifier.contains(Modifier::DIM),
                }
            }
        })
        .collect()
    }

    #[test]
    fn tape_toosmall_60x16_matches_the_frame() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let mock = parse_mock("tape--toosmall--60x16", &theme);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let rendered = RenderState {
            header: Header {
                document: "demo.yml".to_string(),
                description: None,
                engine: "cof".to_string(),
                run_id: None,
                label: None,
                status: oscilloscope_core::model::RunStatus::Running,
                elapsed_s: 0.0,
                run_start_ts: None,
                run_end_ts: None,
                effects_done: 0,
                effects_planned: None,
                effects_planned_is_lower_bound: false,
                effects_planned_full: None,
                tokens_sent: 0,
                tokens_received: 0,
                tokens_sent_live_estimate: 0,
                tokens_received_live_estimate: 0,
                tokens_cached_in: None,
                cost: None,
                innermost_loop_eta_s: None,
                innermost_loop_eta_ts: None,
                history_eta_ts: None,
                history_eta_rarer: Vec::new(),
                history_phases: Default::default(),
                usual_dev_pct: None,
                history_usual_total_s: None,
                history_usual_total_tokens: None,
                history_same_hash_count: None,
                history_step_usual: Default::default(),
                latest_report: None,
                engine_alive: true,
            },
            unfolded_rows: Vec::new(),
            rows: Vec::new(),
            state_rows: Vec::new(),
            token_bar: Default::default(),
            log: Vec::new(),
        };
        let mut app = crate::keys::App::new(false);
        let plan = oscilloscope_core::plan::PlanTree::empty();
        let model = oscilloscope_core::model::RunModel::new();
        let flat = std::collections::BTreeMap::new();
        // The too-small check runs inside `draw_tape` itself, after
        // a real `TapeScreen` already exists -- `main.rs`'s own
        // `build_tape_if_active` builds one whenever the Tape is the
        // screen on display, with no terminal-size check of its own.
        let tape_screen = oscilloscope_core::screens::build_tape(
            &rendered.rows,
            &rendered.unfolded_rows,
            &rendered.header,
            &flat,
            &plan,
            &model,
            None,
            None,
            false,
            "2026-11-08T12:50:47-08:00",
        );
        let backend = TestBackend::new(60, 16);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                draw(
                    f,
                    &rendered,
                    None,
                    &[],
                    &mut app,
                    None,
                    &ctx,
                    0,
                    "2026-11-08T12:50:47-08:00",
                    Some(&tape_screen),
                    None,
                    None,
                    None,
                    None,
                )
            })
            .unwrap();
        assert_matches_mock(
            terminal.backend().buffer(),
            &mock,
            "tape--toosmall--60x16",
            &[],
        );
    }

    fn multi_basename(path: &str) -> String {
        std::path::Path::new(path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string())
    }

    /// `design/fixtures/multi/snap6`'s own six runs, built straight
    /// off `build_folded` (issue #698's own Combined Signal, `u`),
    /// which gives every run's own rows and flattened state.
    struct Snap6CombinedRun {
        document_label: String,
        config_label: Option<String>,
        engine_label: String,
        plan: oscilloscope_core::plan::PlanTree,
        model: oscilloscope_core::model::RunModel,
        state: &'static serde_json::Value,
        rendered: oscilloscope_core::render::RenderState,
        flat: std::collections::BTreeMap<String, oscilloscope_core::model::NodeMeta<'static>>,
    }

    fn snap6_combined_runs(now: &str) -> Vec<Snap6CombinedRun> {
        let manifest_path = fixtures_dir().join("multi/snap6/manifest.json");
        let manifest: Vec<serde_json::Value> = serde_json::from_str(
            &std::fs::read_to_string(&manifest_path)
                .unwrap_or_else(|e| panic!("couldn't read {manifest_path:?}: {e}")),
        )
        .unwrap();
        let multi_dir = fixtures_dir().join("multi");
        manifest
            .iter()
            .map(|entry| {
                let key = entry["key"].as_str().unwrap();
                let orchestration = entry["orchestration"].as_str().unwrap();
                let config = entry["config"].as_str().unwrap();
                let engine = entry["engine"].as_str().unwrap();
                let doc_path = multi_dir.join(orchestration);
                let config_path = multi_dir.join(config);
                let program = oscilloscope_core::plan::compile(
                    &doc_path,
                    Some(&config_path),
                    &indexmap::IndexMap::new(),
                )
                .unwrap_or_else(|e| panic!("{orchestration} doesn't compile: {e}"));
                let plan = oscilloscope_core::plan::PlanTree::from_program(&program);
                let snap_dir = fixtures_dir().join("multi/snap6").join(key);
                // Kept for the rest of the test process: `flat` borrows it.
                let state: &'static serde_json::Value =
                    Box::leak(Box::new(load_json(&snap_dir.join("state.live.json"))));
                let events = load_events(&snap_dir.join("events.jsonl"));
                let mut model = oscilloscope_core::model::RunModel::new();
                observe_all_events(&mut model, &events);
                let flat = oscilloscope_core::model::flatten_state(state);
                let rendered = oscilloscope_core::render::build_folded(
                    &multi_basename(orchestration),
                    engine,
                    &plan,
                    &mut model,
                    Some(state),
                    oscilloscope_core::model::ProcessState::Running,
                    0.0,
                    now,
                    &[],
                    true,
                    &Default::default(),
                );
                Snap6CombinedRun {
                    state,
                    document_label: multi_basename(orchestration),
                    config_label: Some(multi_basename(config)),
                    engine_label: engine.to_string(),
                    plan,
                    model,
                    rendered,
                    flat,
                }
            })
            .collect()
    }

    fn snap6_combined_inputs(
        runs: &[Snap6CombinedRun],
    ) -> Vec<oscilloscope_core::combined::CombinedRunInput<'_>> {
        runs.iter()
            .map(|r| oscilloscope_core::combined::CombinedRunInput {
                document_label: r.document_label.clone(),
                config_label: r.config_label.clone(),
                engine_label: r.engine_label.clone(),
                rows: &r.rendered.unfolded_rows,
                flat: &r.flat,
                plan: &r.plan,
                model: &r.model,
                state: Some(r.state),
                header: &r.rendered.header,
            })
            .collect()
    }

    /// Four received-side cells whose own single partial row never
    /// reaches a whole stacked row in this fixture, rounded here by
    /// the same rule every full row above it uses (the combined
    /// remainder's own share of the row's unit); the frame rounds
    /// each one differently and not consistently in one direction:
    /// (27,17) is `classify.yml`'s own 5 of 100 t (5%), drawn blank
    /// in the frame rather than `\u{2594}`; (32,17) is `digest.yml`'s
    /// own 62 of 100 t (62%), drawn solid rather than `\u{2580}`;
    /// (37,17) is `summarize.yml` and `classify.yml` together, 58+4
    /// of 100 t (62%), the same as (32,17); (22,19) is `review.yml`'s
    /// own 15 of 100 t left over after its two full rows below it
    /// (15%), drawn `\u{2580}` rather than `\u{2594}`. Reported here
    /// rather than bent to whichever of blank/`\u{2594}`/`\u{2580}`/
    /// solid each one would need.
    // Issue #717 widened the legend column by the longest name on
    // screen, shifting the chart's own data columns +12; these four
    // coordinates moved with it.
    const COMBINED_SIGNAL_RECEIVED_PARTIAL_ROUNDING: &[(u16, u16)] =
        &[(39, 17), (44, 17), (49, 17), (34, 19)];

    /// Same reason as `ALL_TAPE_EFFECTS_DONE_COUNTER`: the frame's
    /// DONE column counts one more finished effect than the fixture's
    /// real state and events hold, for every run; the shipped
    /// counter, used unchanged, counts exactly the finished effects.
    const COMBINED_SIGNAL_EFFECTS_DONE_COUNTER: &[(u16, u16)] = &[
        (130, 35),
        (130, 36),
        (131, 37),
        (130, 38),
        (131, 39),
        (130, 40),
    ];

    /// `esc` goes back to Runs (issue #956); the frame still names
    /// the tiles Runs replaced (`esc Tiles`).
    const COMBINED_SIGNAL_ESC_RUNS: &[(u16, u16)] =
        &[(45, 47), (46, 47), (47, 47), (48, 47), (49, 47)];

    /// The fixture's own arithmetic behind the frame's Totals row,
    /// worked out rather than only matched pixel for pixel: Peak is
    /// the largest stacked column (4,912 t, 0.5s after the
    /// anchor); Rate is the grand total over the elapsed time since
    /// the anchor (14,555 t over 2.791s); Quiet is the time since
    /// the newest column with anything in it.
    #[test]
    fn combined_signal_totals_match_the_fixtures_own_arithmetic() {
        let now = "2026-11-08T23:51:58.588Z";
        let runs = snap6_combined_runs(now);
        let inputs = snap6_combined_inputs(&runs);
        let anchor = oscilloscope_core::combined::earliest_run_start(
            inputs
                .iter()
                .filter_map(|i| i.header.run_start_ts.as_deref()),
        )
        .unwrap()
        .to_string();
        let screen = oscilloscope_core::combined::build_combined_signal(
            &inputs,
            &anchor,
            oscilloscope_core::multi::shared_signal_axis_starting_top(600),
            oscilloscope_core::multi::shared_signal_axis_starting_top(80),
            now,
            None,
        );
        assert_eq!(screen.totals.peak_tokens, 4_912);
        assert!((screen.totals.peak_time_s - 0.5).abs() < 0.01);
        assert_eq!(screen.totals.total, 14_555);
        // now (23:51:58.588Z) - anchor (23:51:55.797Z) = 2.791s;
        // 14,555 / 2.791 = 5,215.9..., which the frame's own
        // rounding to the nearest whole t/s reads as 5,215.
        let elapsed = oscilloscope_core::observe::duration_seconds(&anchor, now).unwrap();
        assert!((elapsed - 2.791).abs() < 0.001);
        assert!((screen.totals.rate_tokens_per_s - 5_215.9).abs() < 1.0);
        assert_eq!(screen.totals.rate_tokens_per_s.round() as u64, 5_215);
        assert!((screen.totals.quiet_s.unwrap() - 0.8).abs() < 0.05);
    }
    #[test]
    fn all_combined_signal_180x48_matches_the_frame() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let mock = parse_mock("all--combined-signal--180x48", &theme);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let now = "2026-11-08T23:51:58.588Z";
        let runs = snap6_combined_runs(now);
        let inputs = snap6_combined_inputs(&runs);
        let anchor = oscilloscope_core::combined::earliest_run_start(
            inputs
                .iter()
                .filter_map(|i| i.header.run_start_ts.as_deref()),
        )
        .unwrap()
        .to_string();
        let screen = oscilloscope_core::combined::build_combined_signal(
            &inputs,
            &anchor,
            oscilloscope_core::multi::shared_signal_axis_starting_top(600),
            oscilloscope_core::multi::shared_signal_axis_starting_top(80),
            now,
            None,
        );
        let backend = TestBackend::new(180, 48);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| draw_combined_signal(f, f.area(), &screen, 0, None, now, &ctx))
            .unwrap();
        let allowed = [
            COMBINED_SIGNAL_RECEIVED_PARTIAL_ROUNDING,
            COMBINED_SIGNAL_EFFECTS_DONE_COUNTER,
            COMBINED_SIGNAL_ESC_RUNS,
        ]
        .concat();
        assert_matches_mock(
            terminal.backend().buffer(),
            &mock,
            "all--combined-signal--180x48",
            &allowed,
        );
    }

    /// Below the shared floor every screen needs (60x24),
    /// [`draw_combined_signal`] itself falls back to the generic
    /// too-small notice -- the caller bounces back to Runs
    /// with a status note first, well above this floor, so this
    /// one is only ever reached if that check were ever skipped.
    #[test]
    fn combined_signal_59x23_is_too_small() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &frame_zone(),
            no_animation: true,
        };
        let now = "2026-11-08T23:51:58.588Z";
        let runs = snap6_combined_runs(now);
        let inputs = snap6_combined_inputs(&runs);
        let anchor = "2026-11-08T23:51:55.797Z".to_string();
        let screen = oscilloscope_core::combined::build_combined_signal(
            &inputs,
            &anchor,
            oscilloscope_core::multi::shared_signal_axis_starting_top(600),
            oscilloscope_core::multi::shared_signal_axis_starting_top(80),
            now,
            None,
        );
        let backend = TestBackend::new(59, 23);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| draw_combined_signal(f, f.area(), &screen, 0, None, now, &ctx))
            .unwrap();
        let buf = terminal.backend().buffer();
        let found = (0..23).any(|y| {
            buffer_row_cells(buf, y, 0..59)
                .iter()
                .map(|c| c.ch)
                .collect::<String>()
                .contains("120")
        });
        assert!(found, "expected the too-small notice to name 120 columns");
    }

    /// Between the shared floor and the Combined Signal's own,
    /// taller one, [`draw_combined_signal`] still draws its full
    /// layout rather than the too-small notice -- the caller is
    /// the one that decides whether this screen is ever reached at
    /// this size at all (`combined_signal_bounces_to_the_tiles_
    /// below_its_own_floor`, a PTY test, checks that decision).
    #[test]
    fn combined_signal_draws_at_119x30_above_the_shared_floor() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &frame_zone(),
            no_animation: true,
        };
        let now = "2026-11-08T23:51:58.588Z";
        let runs = snap6_combined_runs(now);
        let inputs = snap6_combined_inputs(&runs);
        let anchor = "2026-11-08T23:51:55.797Z".to_string();
        let screen = oscilloscope_core::combined::build_combined_signal(
            &inputs,
            &anchor,
            oscilloscope_core::multi::shared_signal_axis_starting_top(600),
            oscilloscope_core::multi::shared_signal_axis_starting_top(80),
            now,
            None,
        );
        let backend = TestBackend::new(119, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| draw_combined_signal(f, f.area(), &screen, 0, None, now, &ctx))
            .unwrap();
        let buf = terminal.backend().buffer();
        let found_per_run = (0..30).any(|y| {
            buffer_row_cells(buf, y, 0..119)
                .iter()
                .map(|c| c.ch)
                .collect::<String>()
                .contains("Per Run")
        });
        assert!(
            found_per_run,
            "expected the full layout, not the too-small notice, at 119x30"
        );
    }

    /// At 120x30 the screen draws its full layout (chart, Per
    /// Run and Readings), just at the floor's own size.
    #[test]
    fn combined_signal_120x30_draws_the_full_layout() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &frame_zone(),
            no_animation: true,
        };
        let now = "2026-11-08T23:51:58.588Z";
        let runs = snap6_combined_runs(now);
        let inputs = snap6_combined_inputs(&runs);
        let anchor = "2026-11-08T23:51:55.797Z".to_string();
        let screen = oscilloscope_core::combined::build_combined_signal(
            &inputs,
            &anchor,
            oscilloscope_core::multi::shared_signal_axis_starting_top(600),
            oscilloscope_core::multi::shared_signal_axis_starting_top(80),
            now,
            None,
        );
        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| draw_combined_signal(f, f.area(), &screen, 0, None, now, &ctx))
            .unwrap();
        let buf = terminal.backend().buffer();
        let found_per_run = (0..30).any(|y| {
            buffer_row_cells(buf, y, 0..120)
                .iter()
                .map(|c| c.ch)
                .collect::<String>()
                .contains("Per Run")
        });
        assert!(
            found_per_run,
            "expected the Per Run table to still fit at 120x30"
        );
        let found_totals = (0..30).any(|y| {
            buffer_row_cells(buf, y, 0..120)
                .iter()
                .map(|c| c.ch)
                .collect::<String>()
                .contains("Totals")
        });
        assert!(
            found_totals,
            "expected the chart's own Totals row to still draw at 120x30"
        );
        let found_axis_zero = (0..30).any(|y| {
            let row: String = buffer_row_cells(buf, y, 0..120)
                .iter()
                .map(|c| c.ch)
                .collect();
            let Some(dash_at) = row.find('\u{2500}') else {
                return false;
            };
            row[..dash_at].trim_end() == "0" || row[..dash_at].trim_end().ends_with(" 0")
        });
        assert!(
            found_axis_zero,
            "expected the chart's own axis to still draw at 120x30"
        );
    }

    /// At 120 columns wide (taller than the floor, so the Per Run
    /// table actually has rows to show), TOKENS/SHARE/DONE still
    /// draw at the table's own right edge rather than past it,
    /// into the Readings panel beside it, or overwritten by it.
    #[test]
    fn combined_signal_120_wide_keeps_tokens_share_and_done_on_screen() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &frame_zone(),
            no_animation: true,
        };
        let now = "2026-11-08T23:51:58.588Z";
        let runs = snap6_combined_runs(now);
        let inputs = snap6_combined_inputs(&runs);
        let anchor = "2026-11-08T23:51:55.797Z".to_string();
        let screen = oscilloscope_core::combined::build_combined_signal(
            &inputs,
            &anchor,
            oscilloscope_core::multi::shared_signal_axis_starting_top(600),
            oscilloscope_core::multi::shared_signal_axis_starting_top(80),
            now,
            None,
        );
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| draw_combined_signal(f, f.area(), &screen, 0, None, now, &ctx))
            .unwrap();
        let buf = terminal.backend().buffer();
        let rows: Vec<String> = (0..40)
            .map(|y| {
                buffer_row_cells(buf, y, 0..120)
                    .iter()
                    .map(|c| c.ch)
                    .collect()
            })
            .collect();
        assert!(
            rows.iter().any(|r| r.contains("DONE")),
            "expected the Per Run header's own DONE column at 120 columns wide:\n{}",
            rows.join("\n")
        );
        assert!(
            rows.iter().any(|r| r.contains("TOKENS")),
            "expected the Per Run header's own TOKENS column at 120 columns wide"
        );
        assert!(
            rows.iter().any(|r| r.contains("SHARE")),
            "expected the Per Run header's own SHARE column at 120 columns wide"
        );
        // The table's own right border still closes the panel after
        // DONE's own column, rather than DONE spilling past it.
        let done_row = rows.iter().find(|r| r.contains("DONE")).unwrap();
        let done_at = done_row.find("DONE").unwrap();
        let after_done = &done_row[done_at + "DONE".len()..];
        assert!(
            after_done.trim_start().starts_with('\u{2502}')
                || after_done.trim_start().starts_with('\u{256e}'),
            "expected the Per Run table's own border right after DONE, got {after_done:?}"
        );
    }

    /// At 187x61 the chart and the Per Run table grow with the
    /// extra room rather than staying pinned to the 180x48 floor.
    #[test]
    fn combined_signal_187x61_grows_the_chart_and_table() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &frame_zone(),
            no_animation: true,
        };
        let now = "2026-11-08T23:51:58.588Z";
        let runs = snap6_combined_runs(now);
        let inputs = snap6_combined_inputs(&runs);
        let anchor = "2026-11-08T23:51:55.797Z".to_string();
        let screen = oscilloscope_core::combined::build_combined_signal(
            &inputs,
            &anchor,
            oscilloscope_core::multi::shared_signal_axis_starting_top(600),
            oscilloscope_core::multi::shared_signal_axis_starting_top(80),
            now,
            None,
        );
        let backend = TestBackend::new(187, 61);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| draw_combined_signal(f, f.area(), &screen, 0, None, now, &ctx))
            .unwrap();
        let buf = terminal.backend().buffer();
        let found_per_run = (0..61).any(|y| {
            buffer_row_cells(buf, y, 0..187)
                .iter()
                .map(|c| c.ch)
                .collect::<String>()
                .contains("Per Run")
        });
        assert!(found_per_run, "expected the Per Run table to fit at 187x61");
        let found_chart = (0..61).any(|y| {
            buffer_row_cells(buf, y, 0..187)
                .iter()
                .map(|c| c.ch)
                .collect::<String>()
                .contains("Stacked by Run")
        });
        assert!(
            found_chart,
            "expected the chart's own title to fit at 187x61"
        );
    }

    /// Past the first few seconds, the window has scrolled Now to
    /// three quarters of the way across -- the second marks keep
    /// drawing at the columns now in view rather than only ever
    /// labelling the first fifteen seconds, which Now has long
    /// since scrolled out of.
    #[test]
    fn combined_signal_draws_second_marks_past_the_scrolled_window() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &frame_zone(),
            no_animation: true,
        };
        let anchor = "2026-11-08T23:51:55.797Z";
        let now = "2026-11-08T23:52:35.797Z"; // anchor + 40s
        let runs = snap6_combined_runs(now);
        let inputs = snap6_combined_inputs(&runs);
        let screen = oscilloscope_core::combined::build_combined_signal(
            &inputs,
            anchor,
            oscilloscope_core::multi::shared_signal_axis_starting_top(600),
            oscilloscope_core::multi::shared_signal_axis_starting_top(80),
            now,
            None,
        );
        let backend = TestBackend::new(180, 48);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| draw_combined_signal(f, f.area(), &screen, 0, None, now, &ctx))
            .unwrap();
        let buf = terminal.backend().buffer();
        let seconds_row: String = (0..180)
            .map(|x| buf[(x, 21)].symbol().chars().next().unwrap_or(' '))
            .collect();
        assert!(
            !seconds_row.contains("  0s"),
            "expected the long-scrolled window not to still label 0s: {seconds_row:?}"
        );
        // Issue #717's own name column widens the chart's own left
        // label field whenever a run's `run_id` is known (every
        // snap6 fixture run here has one, from its own real
        // events.jsonl), narrowing the data area by the same amount
        // and so starting the visible window one second mark later
        // than before #717.
        assert!(
            seconds_row.contains("29s"),
            "expected the window's own first second mark at 29s: {seconds_row:?}"
        );
        assert!(
            seconds_row.contains("43s"),
            "expected a second mark past the window the old 0-15s loop never reached: {seconds_row:?}"
        );
        assert!(
            seconds_row.contains("Now") && seconds_row.contains("40.0s"),
            "expected the Now label to read 40.0s elapsed: {seconds_row:?}"
        );
    }

    fn synthetic_combined_run(i: usize) -> oscilloscope_core::combined::CombinedRun {
        oscilloscope_core::combined::CombinedRun {
            role: i,
            document_label: format!("run{i}.yml"),
            config_label: None,
            name: None,
            engine_label: "cof".to_string(),
            tokens_sent: 0,
            tokens_received: 0,
            tokens_total: 0,
            effects_done: 0,
            effects_total: None,
            running: Vec::new(),
            finished_label: None,
            finished_extra: 0,
            finished_col: None,
            buckets: Default::default(),
            last_finished: None,
            share_pct: 0.0,
        }
    }

    /// A long RUN label never runs into the CONFIG column after it
    /// -- cut with `⋯` before it starts, never overwritten by it
    /// (issue #734); the same holds for CONFIG against ENGINE.
    #[test]
    fn combined_signal_per_run_run_label_cuts_before_the_config_column() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &frame_zone(),
            no_animation: true,
        };
        let mut run = synthetic_combined_run(0);
        run.document_label = "pipelines/nightly-report.yml".to_string();
        run.config_label = Some("configs/production.yml".to_string());
        let screen = oscilloscope_core::combined::CombinedSignalScreen {
            sent_axis_top: 600,
            received_axis_top: 80,
            runs: vec![run],
            now_col: 0,
            now_elapsed_s: 0.0,
            totals: Default::default(),
            readings: Default::default(),
        };
        let area = Rect {
            x: 0,
            y: 0,
            width: 140,
            height: 6,
        };
        let backend = TestBackend::new(140, 6);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| draw_combined_per_run_table(f, area, &screen, 0, &ctx))
            .unwrap();
        let buf = terminal.backend().buffer();
        let row: String = buffer_row_cells(buf, 2, 0..140)
            .iter()
            .map(|c| c.ch)
            .collect();
        assert!(
            row.contains("pipelines/nig⋯") || row.contains("pipelines/nightly-report.yml"),
            "expected the RUN text whole or cut with ⋯, never overwritten: {row:?}"
        );
        assert!(
            row.contains("configs/production.yml") || row.contains("configs/produc⋯"),
            "expected CONFIG's own text, not torn by RUN overwriting it: {row:?}"
        );
    }

    /// Once the runs outgrow the table's own rows, `↓` scrolls the
    /// window to keep the cursor in view -- the same way the Store's
    /// own list does -- rather than always showing
    /// the first rows with the cursor nowhere on screen.
    #[test]
    fn combined_signal_per_run_table_scrolls_to_keep_the_cursor_in_view() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &frame_zone(),
            no_animation: true,
        };
        let screen = oscilloscope_core::combined::CombinedSignalScreen {
            sent_axis_top: 600,
            received_axis_top: 80,
            runs: (0..10).map(synthetic_combined_run).collect(),
            now_col: 0,
            now_elapsed_s: 0.0,
            totals: Default::default(),
            readings: Default::default(),
        };
        let area = Rect {
            x: 0,
            y: 0,
            width: 140,
            height: 6,
        };
        let backend = TestBackend::new(140, 6);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| draw_combined_per_run_table(f, area, &screen, 9, &ctx))
            .unwrap();
        let buf = terminal.backend().buffer();
        let rows: Vec<String> = (0..6)
            .map(|y| {
                buffer_row_cells(buf, y, 0..140)
                    .iter()
                    .map(|c| c.ch)
                    .collect()
            })
            .collect();
        let all = rows.join("\n");
        assert!(
            all.contains("run9.yml"),
            "expected the cursor's own row (run9) to stay on screen:\n{all}"
        );
        assert!(
            !all.contains("run0.yml"),
            "expected the window to have scrolled run0 off screen:\n{all}"
        );
    }

    /// The legend's own finished-prompt label sits at its own real
    /// finish column and the running label at Now's own column --
    /// a finished step earlier than Now reads to its own left.
    #[test]
    fn combined_signal_legend_places_the_finished_label_before_the_running_one() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &frame_zone(),
            no_animation: true,
        };
        let mut run = synthetic_combined_run(0);
        run.finished_label = Some("step".to_string());
        run.finished_col = Some(2);
        run.running = vec!["doing".to_string()];
        run.tokens_total = 100;
        let screen = oscilloscope_core::combined::CombinedSignalScreen {
            sent_axis_top: 600,
            received_axis_top: 80,
            runs: vec![run],
            now_col: 30,
            now_elapsed_s: 3.0,
            totals: Default::default(),
            readings: Default::default(),
        };
        let backend = TestBackend::new(180, 48);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                draw_combined_signal(f, f.area(), &screen, 0, None, "2026-01-01T00:00:03Z", &ctx)
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let legend_row = (0..48)
            .map(|y| -> String {
                buffer_row_cells(buf, y, 0..180)
                    .iter()
                    .map(|c| c.ch)
                    .collect()
            })
            .find(|row| row.contains("run0.yml"))
            .expect("expected a legend row for run0");
        let finished_at = legend_row
            .find("\u{2713} step")
            .unwrap_or_else(|| panic!("expected the finished label in {legend_row:?}"));
        let running_at = legend_row
            .find("\u{25cf} doing")
            .expect("expected the running label");
        assert!(
            finished_at < running_at,
            "expected the finished label (column 2) before the running one (Now's column 5): {legend_row:?}"
        );
    }

    /// A running step whose name runs past the panel is cut with `⋯`
    /// at the legend's own right edge, so the panel's border stays.
    #[test]
    fn combined_signal_legend_cuts_a_long_running_label_at_the_border() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &frame_zone(),
            no_animation: true,
        };
        let mut run = synthetic_combined_run(0);
        run.running = vec!["a_very_long_step_name".repeat(12)];
        let screen = oscilloscope_core::combined::CombinedSignalScreen {
            sent_axis_top: 600,
            received_axis_top: 80,
            runs: vec![run],
            now_col: 30,
            now_elapsed_s: 3.0,
            totals: Default::default(),
            readings: Default::default(),
        };
        let backend = TestBackend::new(180, 48);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                draw_combined_signal(f, f.area(), &screen, 0, None, "2026-01-01T00:00:03Z", &ctx)
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let legend_row: Vec<char> = (0..48)
            .map(|y| -> Vec<char> {
                buffer_row_cells(buf, y, 0..180)
                    .iter()
                    .map(|c| c.ch)
                    .collect()
            })
            .find(|row| row.iter().collect::<String>().contains("run0.yml"))
            .expect("expected a legend row for run0");
        let text: String = legend_row.iter().collect();
        assert_eq!(
            legend_row[179], '\u{2502}',
            "the panel's right border must stay: {text:?}"
        );
        assert_eq!(
            legend_row[178], '\u{22ef}',
            "the running label must end in ⋯ at the edge: {text:?}"
        );
    }

    /// The Combined Totals' own `Peak … at` reads in the shared
    /// elapsed format, never a raw second count past a minute
    /// (issue #734) -- `Quiet` keeps its own long-standing
    /// one-decimal reading, never in that issue's own scope.
    #[test]
    fn combined_signal_totals_peak_reads_in_the_elapsed_format_quiet_keeps_its_own() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &frame_zone(),
            no_animation: true,
        };
        let screen = oscilloscope_core::combined::CombinedSignalScreen {
            sent_axis_top: 600,
            received_axis_top: 80,
            runs: vec![synthetic_combined_run(0)],
            now_col: 36_010,
            now_elapsed_s: 3601.0,
            totals: oscilloscope_core::combined::CombinedTotals {
                peak_tokens: 4_912,
                peak_time_s: 3_723.0,
                quiet_s: Some(3_723.0),
                ..Default::default()
            },
            readings: Default::default(),
        };
        let backend = TestBackend::new(180, 48);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                draw_combined_signal(f, f.area(), &screen, 0, None, "2026-01-01T01:00:01Z", &ctx)
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let text: String = (0..48)
            .map(|y| -> String {
                buffer_row_cells(buf, y, 0..180)
                    .iter()
                    .map(|c| c.ch)
                    .collect()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("at 1h02m03s"),
            "expected Peak's time in the elapsed format: {text:?}"
        );
        assert!(
            text.contains("Quiet 3723.0s"),
            "Quiet keeps its own one-decimal reading: {text:?}"
        );
        assert!(
            !text.contains("at 3723s") && !text.contains("at 3723.0s"),
            "Peak's own time must never read as a bare second count: {text:?}"
        );
    }

    /// Peak keeps its own decimal under a minute, on a whole second
    /// included (#734): `at 3.0s`, never `at 3s`.
    #[test]
    fn combined_signal_totals_peak_keeps_a_decimal_under_a_minute() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &frame_zone(),
            no_animation: true,
        };
        let screen = oscilloscope_core::combined::CombinedSignalScreen {
            sent_axis_top: 600,
            received_axis_top: 80,
            runs: vec![synthetic_combined_run(0)],
            now_col: 30,
            now_elapsed_s: 3.0,
            totals: oscilloscope_core::combined::CombinedTotals {
                peak_tokens: 4_912,
                peak_time_s: 3.0,
                ..Default::default()
            },
            readings: Default::default(),
        };
        let backend = TestBackend::new(180, 48);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                draw_combined_signal(f, f.area(), &screen, 0, None, "2026-01-01T00:00:03Z", &ctx)
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let text: String = (0..48)
            .map(|y| -> String {
                buffer_row_cells(buf, y, 0..180)
                    .iter()
                    .map(|c| c.ch)
                    .collect()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("at 3.0s"),
            "Peak must keep its own decimal on a whole second under a minute: {text:?}"
        );
    }

    /// `Runs` reads "1 engine", not "1 engines".
    #[test]
    fn combined_signal_readings_singular_engine() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &frame_zone(),
            no_animation: true,
        };
        let screen = oscilloscope_core::combined::CombinedSignalScreen {
            sent_axis_top: 600,
            received_axis_top: 80,
            runs: vec![synthetic_combined_run(0)],
            now_col: 0,
            now_elapsed_s: 0.0,
            totals: Default::default(),
            readings: oscilloscope_core::combined::CombinedReadings {
                run_count: 1,
                engine_count: 1,
                ..Default::default()
            },
        };
        let area = Rect {
            x: 0,
            y: 0,
            width: 40,
            height: 6,
        };
        let backend = TestBackend::new(40, 6);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| draw_combined_readings(f, area, &screen, &ctx))
            .unwrap();
        let buf = terminal.backend().buffer();
        let rows: Vec<String> = (0..6)
            .map(|y| {
                buffer_row_cells(buf, y, 0..40)
                    .iter()
                    .map(|c| c.ch)
                    .collect()
            })
            .collect();
        let all = rows.join("\n");
        assert!(
            all.contains("1 engine") && !all.contains("1 engines"),
            "expected the singular \"1 engine\":\n{all}"
        );
    }

    /// A long Largest document name never wraps the Readings pane
    /// onto a second line -- it's cut with `⋯` instead, and the
    /// token figure and the share after it stay whole (#734).
    #[test]
    fn combined_signal_readings_never_wraps_the_largest_line() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &frame_zone(),
            no_animation: true,
        };
        let screen = oscilloscope_core::combined::CombinedSignalScreen {
            sent_axis_top: 600,
            received_axis_top: 80,
            runs: vec![synthetic_combined_run(0)],
            now_col: 0,
            now_elapsed_s: 0.0,
            totals: Default::default(),
            readings: oscilloscope_core::combined::CombinedReadings {
                run_count: 1,
                engine_count: 1,
                largest_doc: Some("pipelines/nightly-report.yml".to_string()),
                largest_tokens: 1_200,
                largest_share_pct: 33.0,
                ..Default::default()
            },
        };
        let area = Rect {
            x: 0,
            y: 0,
            width: 40,
            height: 6,
        };
        let backend = TestBackend::new(40, 6);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| draw_combined_readings(f, area, &screen, &ctx))
            .unwrap();
        let buf = terminal.backend().buffer();
        let rows: Vec<String> = (0..6)
            .map(|y| {
                buffer_row_cells(buf, y, 0..40)
                    .iter()
                    .map(|c| c.ch)
                    .collect()
            })
            .collect();
        let largest_row = rows
            .iter()
            .find(|r| r.contains("Largest"))
            .unwrap_or_else(|| panic!("expected a Largest row: {rows:?}"));
        assert!(
            largest_row.contains("1.2 kt") && largest_row.contains("33%"),
            "expected the figure and share to stay whole: {largest_row:?}"
        );
        assert!(
            largest_row.contains('⋯'),
            "expected the long name to be cut with ⋯: {largest_row:?}"
        );
        let largest_count = rows.iter().filter(|r| r.contains("Largest")).count();
        assert_eq!(
            largest_count, 1,
            "the Largest line must never wrap onto a second row: {rows:?}"
        );
    }

    /// Every Combined Readings line, not just Largest, is cut with
    /// `⋯` rather than clipped bare once the pane is too narrow
    /// for it (#734): `Runs` and `Scale` both
    /// overflow a 30-wide pane.
    #[test]
    fn combined_signal_readings_cuts_every_line_at_width_30() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &frame_zone(),
            no_animation: true,
        };
        let screen = oscilloscope_core::combined::CombinedSignalScreen {
            sent_axis_top: 8_000,
            received_axis_top: 80,
            runs: vec![synthetic_combined_run(0)],
            now_col: 0,
            now_elapsed_s: 0.0,
            totals: Default::default(),
            readings: oscilloscope_core::combined::CombinedReadings {
                run_count: 3,
                engine_count: 3,
                ..Default::default()
            },
        };
        let area = Rect {
            x: 0,
            y: 0,
            width: 30,
            height: 6,
        };
        let backend = TestBackend::new(30, 6);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| draw_combined_readings(f, area, &screen, &ctx))
            .unwrap();
        let buf = terminal.backend().buffer();
        let rows: Vec<String> = (0..6)
            .map(|y| {
                buffer_row_cells(buf, y, 0..30)
                    .iter()
                    .map(|c| c.ch)
                    .collect()
            })
            .collect();
        let runs_row = rows
            .iter()
            .find(|r| r.contains("Runs"))
            .unwrap_or_else(|| panic!("expected a Runs row: {rows:?}"));
        assert!(
            !runs_row.contains("3 engine ") && !runs_row.trim_end().ends_with("3 engine"),
            "a cut Runs line must never read as the wrong word: {runs_row:?}"
        );
        assert!(
            runs_row.contains('⋯'),
            "a Runs line too long for the pane must cut with ⋯: {runs_row:?}"
        );
        let scale_row = rows
            .iter()
            .find(|r| r.contains("Scale"))
            .unwrap_or_else(|| panic!("expected a Scale row: {rows:?}"));
        assert!(
            scale_row.contains('⋯'),
            "a Scale line too long for the pane must cut with ⋯: {scale_row:?}"
        );
    }

    /// A second mark never touches, or runs straight into, the Now
    /// label -- at least one blank column always separates them,
    /// on either side.
    #[test]
    fn combined_signal_seconds_row_keeps_a_gap_around_the_now_label() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &frame_zone(),
            no_animation: true,
        };
        let screen = oscilloscope_core::combined::CombinedSignalScreen {
            sent_axis_top: 600,
            received_axis_top: 80,
            runs: vec![synthetic_combined_run(0)],
            now_col: 53, // 5.3s: its own label would otherwise touch the 7s mark.
            now_elapsed_s: 5.3,
            totals: Default::default(),
            readings: Default::default(),
        };
        let backend = TestBackend::new(180, 48);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                draw_combined_signal(
                    f,
                    f.area(),
                    &screen,
                    0,
                    None,
                    "2026-01-01T00:00:05.3Z",
                    &ctx,
                )
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let seconds_row: String = (0..180)
            .map(|x| buf[(x, 21)].symbol().chars().next().unwrap_or(' '))
            .collect();
        let now_at = seconds_row
            .find("Now")
            .unwrap_or_else(|| panic!("expected a Now label: {seconds_row:?}"));
        let now_end = seconds_row[now_at..]
            .find("5.3s")
            .map(|i| now_at + i + 4)
            .unwrap_or_else(|| {
                panic!("expected the Now label's own elapsed text: {seconds_row:?}")
            });
        assert_eq!(
            seconds_row.as_bytes().get(now_end).copied(),
            Some(b' '),
            "expected a blank column right after the Now label: {seconds_row:?}"
        );
    }

    /// A long-run second mark on the Combined Signal reads in the
    /// shared elapsed format, never a raw second count (issue #734).
    #[test]
    fn combined_signal_second_mark_reads_in_the_elapsed_format_not_raw_seconds() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &frame_zone(),
            no_animation: true,
        };
        let screen = oscilloscope_core::combined::CombinedSignalScreen {
            sent_axis_top: 600,
            received_axis_top: 80,
            runs: vec![synthetic_combined_run(0)],
            now_col: 36_010, // 3,601s at the fixed 100ms/column
            now_elapsed_s: 3601.0,
            totals: Default::default(),
            readings: Default::default(),
        };
        let backend = TestBackend::new(180, 48);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                draw_combined_signal(f, f.area(), &screen, 0, None, "2026-01-01T01:00:01Z", &ctx)
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let seconds_row: String = (0..180)
            .map(|x| buf[(x, 21)].symbol().chars().next().unwrap_or(' '))
            .collect();
        assert!(
            seconds_row.contains("1h00m"),
            "expected an elapsed-format mark: {seconds_row:?}"
        );
        assert!(
            !seconds_row.contains("3601s"),
            "a mark must never read as a bare second count: {seconds_row:?}"
        );
    }

    fn load_events(path: &std::path::Path) -> Vec<serde_json::Value> {
        std::fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("couldn't read {path:?}: {e}"))
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str(l).expect("valid JSON line"))
            .collect()
    }

    fn observe_all_events(
        model: &mut oscilloscope_core::model::RunModel,
        events: &[serde_json::Value],
    ) {
        for raw in events {
            if let Some(event) = oscilloscope_core::observe::parse_event(raw) {
                model.observe_event(&event);
            }
        }
    }

    /// Builds a real `TapeScreen` (issue #678's own goldens) the same
    /// way `main.rs`'s own redraw loop does: `events` observed first
    /// (empty for a state with no events at all, the Starting
    /// state's own case), then `render::build_folded` and `history_
    /// io::apply_history` against `state`.
    #[allow(clippy::too_many_arguments)]
    fn build_tape_screen(
        plan: &oscilloscope_core::plan::PlanTree,
        history: &crate::history_io::HistoryHandle,
        state: &serde_json::Value,
        events: &[serde_json::Value],
        process: oscilloscope_core::model::ProcessState,
        now: &str,
        engine: &str,
        selected_path: Option<&str>,
        previews_on: bool,
    ) -> (RenderState, oscilloscope_core::screens::TapeScreen) {
        let mut model = oscilloscope_core::model::RunModel::new();
        observe_all_events(&mut model, events);
        let mut rendered = oscilloscope_core::render::build_folded(
            "demo.yml",
            engine,
            plan,
            &mut model,
            Some(state),
            process,
            0.0,
            now,
            &[],
            true,
            &Default::default(),
        );
        crate::history_io::apply_history(
            history,
            &mut rendered.header,
            Some(state),
            &model,
            plan,
            now,
        );
        let flat = oscilloscope_core::model::flatten_state(state);
        let tape_screen = oscilloscope_core::screens::build_tape(
            &rendered.rows,
            &rendered.unfolded_rows,
            &rendered.header,
            &flat,
            plan,
            &model,
            Some(state),
            selected_path,
            previews_on,
            now,
        );
        (rendered, tape_screen)
    }

    /// A single node of [`truncate_state_to`]'s own walk: `false` means
    /// the caller drops this key entirely (the real engine hadn't
    /// reached it yet by `cutoff`); a container not yet finished as a
    /// whole keeps its own still-running shape, `value` forced back to
    /// `Null` and `completed_at` removed, its `progress.done` (a loop's)
    /// recomputed from whichever of its own passes had actually finished
    /// by `cutoff` rather than the real, later figure.
    fn truncate_node(value: &mut serde_json::Value, cutoff: &str) -> bool {
        let Some(obj) = value.as_object_mut() else {
            return true;
        };
        if !obj.contains_key("meta") {
            // A bare container (a loop's own `iter_N`, or `prime` itself):
            // no `created_at` of its own to check, only its children's.
            let keys: Vec<String> = obj.keys().cloned().collect();
            for key in keys {
                let keep = truncate_node(obj.get_mut(&key).unwrap(), cutoff);
                if !keep {
                    obj.remove(&key);
                }
            }
            return !obj.is_empty();
        }
        let created_at = obj
            .get("meta")
            .and_then(|m| m.get("created_at"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        if !created_at.is_some_and(|c| at_or_before(&c, cutoff)) {
            return false;
        }
        let completed_at = obj
            .get("meta")
            .and_then(|m| m.get("completed_at"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        let own_done = completed_at.is_some_and(|c| at_or_before(&c, cutoff));
        let keys: Vec<String> = obj
            .keys()
            .filter(|k| k.as_str() != "value" && k.as_str() != "meta")
            .cloned()
            .collect();
        for key in &keys {
            let keep = truncate_node(obj.get_mut(key).unwrap(), cutoff);
            if !keep {
                obj.remove(key);
            }
        }
        if !own_done {
            let has_progress = obj.get("meta").is_some_and(|m| m.get("progress").is_some());
            let done = keys
                .iter()
                .filter(|k| k.starts_with("iter_"))
                .filter(|k| {
                    let pass = obj.get(k.as_str()).and_then(serde_json::Value::as_object);
                    pass.is_some_and(|p| {
                        p.values().all(|leaf| {
                            leaf.get("meta")
                                .and_then(|m| m.get("completed_at"))
                                .and_then(serde_json::Value::as_str)
                                .is_some_and(|c| at_or_before(c, cutoff))
                        })
                    })
                })
                .count();
            obj.insert("value".to_string(), serde_json::Value::Null);
            let meta = obj.get_mut("meta").unwrap().as_object_mut().unwrap();
            meta.remove("completed_at");
            // Every one of these is only ever written once the node is
            // actually done -- a prompt/tool/agent step not finished by
            // `cutoff` keeps the real document's own final meta for them
            // otherwise, reading as if it had already finished.
            meta.remove("error");
            meta.remove("exit_code");
            meta.remove("branch");
            meta.remove("tokens_sent_total");
            meta.remove("tokens_received_total");
            meta.remove("tokens_sent");
            meta.remove("tokens_received");
            if has_progress {
                meta["progress"]["done"] = serde_json::json!(done);
                meta.remove("completed_passes");
            }
        }
        true
    }

    /// Prunes `state`'s own `prime` subtree down to what a real engine
    /// would actually have persisted by `cutoff` (RFC3339) -- a node the
    /// run hadn't reached by then has no entry at all, and a container
    /// not yet finished as a whole has no `value` of its own and no
    /// `completed_at`. A test of a run as of a past instant reads
    /// this: `flatten_state` and a fresh `RunModel`'s own `observe` read
    /// the result exactly as they would the real engine's own write at
    /// that instant.
    fn truncate_state_to(state: &serde_json::Value, cutoff: &str) -> serde_json::Value {
        let mut state = state.clone();
        if let Some(prime) = state.get_mut("prime") {
            // The root itself unreached by `cutoff` (an engine still
            // starting up, say) drops the whole tree rather than keeping
            // it: `truncate_node`'s own `false` means exactly that for
            // every other node, and the root is no different.
            if !truncate_node(prime, cutoff) {
                *prime = serde_json::Value::Object(serde_json::Map::new());
            }
        }
        state
    }

    fn run2_frozen_at_3_62s() -> (serde_json::Value, Vec<serde_json::Value>) {
        let run_dir = fixtures_dir().join("run2");
        let state = load_json(&run_dir.join("state.live.json"));
        let now = RUN2_FROZEN_NOW;
        let mut state = truncate_state_to(&state, now);
        // `runtime.last_run.totals`/`completed_at` are themselves
        // only ever written as the run goes/ends; `build_header`'s
        // own token/effects-run figures read `totals` first when
        // present (DESIGN.md's own `_total`-first rule), so a frozen
        // fixture built from the run's own *final* document needs
        // them at the cutoff's own values, not the final ones --
        // `document_hash`/`orchestration_path`/`started_at` stay
        // (a live write has those from the very first one).
        let last_run = state
            .pointer_mut("/runtime/last_run")
            .unwrap()
            .as_object_mut()
            .unwrap();
        last_run.remove("completed_at");
        last_run["totals"] = serde_json::json!({
            "wall_time_s": 3.62,
            "effects_run": 6,
            "tokens_sent": 796,
            "tokens_received": 69,
            "cost_usd": null,
        });
        let events: Vec<serde_json::Value> = load_events(&run_dir.join("events.jsonl"))
            .into_iter()
            .filter(|e| {
                e.get("ts")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|ts| at_or_before(ts, now))
            })
            .collect();
        (state, events)
    }

    const RUN2_FROZEN_NOW: &str = "2026-11-08T20:50:50.923Z";

    /// The list of a `demo.yml` moment's Tape, a line per row, runs of
    /// spaces as one and no borders.
    fn demo_tape_list(
        (state, events): &(serde_json::Value, Vec<serde_json::Value>),
        process: oscilloscope_core::model::ProcessState,
        now: &str,
        size: (u16, u16),
        change: impl FnOnce(&mut App),
    ) -> Vec<String> {
        let (_history_dir, history) = demo_history();
        let mut app = App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Tape;
        change(&mut app);
        let (rendered, tape_screen) = build_tape_screen(
            &demo_plan(),
            &history,
            state,
            events,
            process,
            now,
            "cof 0.1.0",
            app.selected_path.as_deref(),
            app.tape_previews_on,
        );
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut terminal = Terminal::new(TestBackend::new(size.0, size.1)).unwrap();
        terminal
            .draw(|f| {
                draw(
                    f,
                    &rendered,
                    None,
                    &[],
                    &mut app,
                    Some(state),
                    &ctx,
                    0,
                    now,
                    Some(&tape_screen),
                    None,
                    None,
                    None,
                    None,
                )
            })
            .unwrap();
        let screen = terminal.backend().to_string();
        let list = screen.lines().map(|line| {
            let line = line.trim_start_matches('"');
            let end = line
                .char_indices()
                .skip(1)
                .find(|(_, c)| "│┃╮╯".contains(*c));
            let line = &line[..end.map_or(line.len(), |(at, _)| at)];
            let line = line.trim_start_matches(['│', '┃']);
            line.split_whitespace().collect::<Vec<_>>().join(" ")
        });
        list.filter(|line| !line.is_empty()).collect()
    }

    /// The rows from the column heads down to the Totals row's rule.
    fn record_rows(list: &[String]) -> Vec<&str> {
        let rows = list
            .iter()
            .skip(2)
            .map(|l| l.trim_end_matches(['━', '─', ' ']));
        rows.take_while(|row| !row.is_empty()).collect()
    }

    #[test]
    fn before_the_first_event_the_tape_has_the_starting_rule_over_what_is_ahead() {
        let running = oscilloscope_core::model::ProcessState::Running;
        let nothing = (serde_json::json!({}), Vec::new());
        let list = demo_tape_list(
            &nothing,
            running,
            "2026-11-08T20:50:47.303Z",
            (120, 30),
            |_| {},
        );
        assert_eq!(
            record_rows(&list),
            [
                "started step time tokens cost",
                "━━ Starting · cof 0.1.0 launching · no events yet",
                "ahead kind <1s · tests ~3s · gate <1s · drafts ~2s · 2 more",
            ]
        );
    }

    #[test]
    fn a_failed_run_ends_its_record_with_the_failed_rule_and_nothing_ahead() {
        let run = fixtures_dir().join("run");
        let moment = (
            load_json(&run.join("state.live.json")),
            load_events(&run.join("events.jsonl")),
        );
        let over = oscilloscope_core::model::ProcessState::exited(false);
        let list = demo_tape_list(&moment, over, "2026-11-08T20:48:49.000Z", (120, 30), |_| {});
        assert_eq!(
            record_rows(&list),
            [
                "started step time tokens cost",
                "12:48:49 ✓ kind 0.0s 215 t —",
                "12:48:49 ✗ tests 0.0s",
                "━━ Run Failed · 0.0s · 12:48:49",
            ]
        );
    }

    #[test]
    fn t_puts_the_difference_from_usual_in_the_place_of_the_tokens() {
        let running = oscilloscope_core::model::ProcessState::Running;
        let list = demo_tape_list(
            &run2_frozen_at_3_62s(),
            running,
            RUN2_FROZEN_NOW,
            (120, 30),
            |app| app.tape_tokens_view = true,
        );
        let rows = record_rows(&list);
        assert!(
            list[1].contains("2 Running · vs Usual · 3 Runs"),
            "{list:#?}"
        );
        assert_eq!(rows[0], "started step time usual cost");
        assert_eq!(rows[5], "12:50:50 ✓ reply 0.0s +47% —");
    }

    #[test]
    fn previews_are_a_line_under_a_prompt_and_off_until_p() {
        let running = oscilloscope_core::model::ProcessState::Running;
        let previews = |on: bool| {
            let list = demo_tape_list(
                &run2_frozen_at_3_62s(),
                running.clone(),
                RUN2_FROZEN_NOW,
                (120, 30),
                |app| app.tape_previews_on |= on,
            );
            let rows = record_rows(&list)
                .into_iter()
                .filter(|r| r.starts_with('›'));
            rows.map(str::to_string).collect::<Vec<_>>()
        };
        assert!(previews(false).is_empty());
        let on = previews(true);
        assert!(
            on.contains(&"› Write one sentence about cats.".to_string()),
            "{on:#?}"
        );
        assert_eq!(on.len(), 4, "{on:#?}");
    }

    #[test]
    fn under_80_columns_the_tape_has_no_started_column() {
        let running = oscilloscope_core::model::ProcessState::Running;
        let list = demo_tape_list(
            &run2_frozen_at_3_62s(),
            running,
            RUN2_FROZEN_NOW,
            (60, 24),
            |_| {},
        );
        let rows = record_rows(&list);
        assert_eq!(rows[0], "step time tokens cost");
        assert_eq!(rows[2], "✓ tests 3.0s");
        assert_eq!(rows[10], "● cats › pause 0.6s sleep 1");
    }

    /// §3.5: below three finished runs of the document, the run's
    /// end has no usual total -- no shipped frame exercises this (every one
    /// has `demo.yml`'s own three `hist/run-h*` runs to go on), so
    /// this builds the same run with a brand new, empty history
    /// directory instead of `demo_history`'s populated one.
    #[test]
    fn run_end_reads_no_history_yet_without_three_finished_runs() {
        let plan = demo_plan();
        let empty_history_dir = tempfile::tempdir().unwrap();
        let history = crate::history_io::HistoryHandle::for_run(
            Some(empty_history_dir.path().to_path_buf()),
            "demo.yml".to_string(),
            None,
            None,
        );
        let now = RUN2_FROZEN_NOW;
        let (state, events) = run2_frozen_at_3_62s();
        let (_rendered, tape_screen) = build_tape_screen(
            &plan,
            &history,
            &state,
            &events,
            oscilloscope_core::model::ProcessState::Running,
            now,
            "cof 0.1.0",
            Some("prime.gate.reply"),
            true,
        );
        let run_end = tape_screen
            .items
            .iter()
            .find_map(|item| match item {
                oscilloscope_core::screens::TapeItem::RunEnd {
                    usual_total_tokens, ..
                } => Some(*usual_total_tokens),
                _ => None,
            })
            .expect("a Normal-head Tape always carries a Run End item");
        assert_eq!(
            run_end, None,
            "an empty history directory gives no usual total"
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn build_signal_screen(
        plan: &oscilloscope_core::plan::PlanTree,
        history: &crate::history_io::HistoryHandle,
        state: &serde_json::Value,
        events: &[serde_json::Value],
        process: oscilloscope_core::model::ProcessState,
        now: &str,
        engine: &str,
    ) -> (
        RenderState,
        oscilloscope_core::spending_screen::SpendingScreen,
    ) {
        let mut model = oscilloscope_core::model::RunModel::new();
        observe_all_events(&mut model, events);
        let mut rendered = oscilloscope_core::render::build_folded(
            "demo.yml",
            engine,
            plan,
            &mut model,
            Some(state),
            process,
            0.0,
            now,
            &[],
            true,
            &Default::default(),
        );
        crate::history_io::apply_history(
            history,
            &mut rendered.header,
            Some(state),
            &model,
            plan,
            now,
        );
        let flat = oscilloscope_core::model::flatten_state(state);
        let source = oscilloscope_core::spending::SpendingSource {
            rows: &rendered.unfolded_rows,
            flat: &flat,
            plan,
            header: &rendered.header,
            state: Some(state),
            model: &model,
            now,
        };
        let signal_screen = oscilloscope_core::spending_screen::SpendingScreen::build(
            &source,
            &rendered.rows,
            None,
        );
        (rendered, signal_screen)
    }

    /// `main.rs`'s own `push_story_line` filter, reproduced here
    /// rather than imported: it's a thin wrapper around a bounded
    /// `Vec` that lives in the binary crate, not `oscilloscope-core`.
    fn is_story_kind(kind: oscilloscope_core::diff::LogKind) -> bool {
        use oscilloscope_core::diff::LogKind;
        matches!(
            kind,
            LogKind::RunStart
                | LogKind::RunEnd
                | LogKind::Decision
                | LogKind::Report
                | LogKind::Failure
        )
    }

    /// The run's own story lines (DESIGN.md §2.3's Story pane), from
    /// `events` (for `■ run started` and every event-sourced line)
    /// and the final `state` (for the state-sourced ones `diff`/
    /// `finish` still produce).
    fn build_story_lines(
        events: &[serde_json::Value],
        state: &serde_json::Value,
        plan: &oscilloscope_core::plan::PlanTree,
        model: &mut oscilloscope_core::model::RunModel,
        run_ended: bool,
    ) -> Vec<oscilloscope_core::diff::LogLine> {
        let mut differ = oscilloscope_core::diff::Differ::new();
        let mut story = Vec::new();
        for raw in events {
            let Some(event) = oscilloscope_core::observe::parse_event(raw) else {
                continue;
            };
            model.observe_event(&event);
            for line in differ.diff_event(&event, plan, model) {
                if is_story_kind(line.kind) {
                    story.push(line);
                }
            }
        }
        for line in differ.diff(state, plan) {
            if is_story_kind(line.kind) {
                story.push(line);
            }
        }
        if run_ended {
            if let Some(line) = differ.finish(state, None) {
                if is_story_kind(line.kind) {
                    story.push(line);
                }
            }
        }
        story
    }

    fn levels_fixture_dir() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../design/fixtures/levels")
    }

    fn levels_fixture_plan() -> oscilloscope_core::plan::PlanTree {
        let dir = levels_fixture_dir();
        let program = oscilloscope_core::plan::compile(
            &dir.join("demo.yml"),
            Some(&dir.join("config.json")),
            &indexmap::IndexMap::new(),
        )
        .unwrap_or_else(|e| panic!("levels/demo.yml doesn't compile: {e}"));
        oscilloscope_core::plan::PlanTree::from_program(&program)
    }

    fn levels_fixture_state(which: &str) -> serde_json::Value {
        let dir = levels_fixture_dir();
        let text = std::fs::read_to_string(dir.join(format!("run/state.live-{which}.json")))
            .unwrap_or_else(|e| panic!("state.live-{which}.json: {e}"));
        serde_json::from_str(&text).expect("valid JSON")
    }

    fn levels_fixture_events_up_to(now: &str) -> Vec<serde_json::Value> {
        let now_dt = chrono::DateTime::parse_from_rfc3339(now).expect("now is RFC-3339");
        let dir = levels_fixture_dir();
        std::fs::read_to_string(dir.join("run/events.jsonl"))
            .expect("events.jsonl")
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str::<serde_json::Value>(l).expect("valid JSON line"))
            .filter(|e| {
                e.get("ts")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
                    .is_some_and(|ts| ts <= now_dt)
            })
            .collect()
    }

    /// `now`, `frozen_after_s` seconds after the fixture's own
    /// `run_start` event.
    fn levels_fixture_now(frozen_after_s: f64) -> String {
        let dir = levels_fixture_dir();
        let text = std::fs::read_to_string(dir.join("run/events.jsonl")).expect("events.jsonl");
        let first: serde_json::Value =
            serde_json::from_str(text.lines().next().expect("at least one event"))
                .expect("valid JSON line");
        let ts = first["ts"].as_str().expect("run_start has ts");
        let run_start = chrono::DateTime::parse_from_rfc3339(ts).expect("ts is RFC-3339");
        let now =
            run_start + chrono::Duration::milliseconds((frozen_after_s * 1000.0).round() as i64);
        now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    }

    #[allow(clippy::too_many_arguments)]
    fn build_flow_screen(
        plan: &oscilloscope_core::plan::PlanTree,
        history: &crate::history_io::HistoryHandle,
        state: &serde_json::Value,
        events: &[serde_json::Value],
        process: oscilloscope_core::model::ProcessState,
        now: &str,
        engine: &str,
    ) -> (RenderState, oscilloscope_core::screens::FlowScreen) {
        let mut model = oscilloscope_core::model::RunModel::new();
        let story = build_story_lines(events, state, plan, &mut model, false);
        let mut rendered = oscilloscope_core::render::build_folded(
            "demo.yml",
            engine,
            plan,
            &mut model,
            Some(state),
            process,
            0.0,
            now,
            &[],
            true,
            &Default::default(),
        );
        crate::history_io::apply_history(
            history,
            &mut rendered.header,
            Some(state),
            &model,
            plan,
            now,
        );
        let flat = oscilloscope_core::model::flatten_state(state);
        let flow_screen = oscilloscope_core::screens::build_flow(
            &rendered.unfolded_rows,
            &rendered.rows,
            &flat,
            plan,
            &model,
            &rendered.header,
            Some(state),
            &story,
            None,
            &frame_zone(),
            rendered.header.run_end_ts.as_deref(),
            now,
            rendered
                .unfolded_rows
                .first()
                .map(|r| r.path.as_str())
                .unwrap_or_default(),
            oscilloscope_core::rail::build_level_track(
                &rendered.unfolded_rows,
                &flat,
                plan,
                &rendered.header,
                Some(state),
                &frame_zone(),
                &model,
                now,
                rendered
                    .unfolded_rows
                    .first()
                    .map(|r| r.path.as_str())
                    .unwrap_or_default(),
            ),
        );
        (rendered, flow_screen)
    }

    /// The levels fixture's own screen, at `host`, with `selected_path` the Selected pane's own
    /// focus -- never `None`, every caller has one.
    #[allow(clippy::too_many_arguments)]
    fn build_levels_flow_screen(
        which: &str,
        secs: f64,
        selected_path: &str,
        host: &str,
    ) -> (RenderState, oscilloscope_core::screens::FlowScreen, String) {
        let plan = levels_fixture_plan();
        let history =
            crate::history_io::HistoryHandle::for_run(None, "demo.yml".to_string(), None, None);
        let now = levels_fixture_now(secs);
        let state = levels_fixture_state(which);
        let events = levels_fixture_events_up_to(&now);
        let mut model = oscilloscope_core::model::RunModel::new();
        let story = build_story_lines(&events, &state, &plan, &mut model, false);
        let mut rendered = oscilloscope_core::render::build_folded(
            "demo.yml",
            "cof 0.1.0",
            &plan,
            &mut model,
            Some(&state),
            oscilloscope_core::model::ProcessState::Running,
            0.0,
            &now,
            &[],
            true,
            &Default::default(),
        );
        crate::history_io::apply_history(
            &history,
            &mut rendered.header,
            Some(&state),
            &model,
            &plan,
            &now,
        );
        let flat = oscilloscope_core::model::flatten_state(&state);
        let flow_screen = oscilloscope_core::screens::build_flow(
            &rendered.unfolded_rows,
            &rendered.rows,
            &flat,
            &plan,
            &model,
            &rendered.header,
            Some(&state),
            &story,
            Some(selected_path),
            &frame_zone(),
            rendered.header.run_end_ts.as_deref(),
            &now,
            host,
            oscilloscope_core::rail::build_level_track(
                &rendered.unfolded_rows,
                &flat,
                &plan,
                &rendered.header,
                Some(&state),
                &frame_zone(),
                &model,
                &now,
                host,
            ),
        );
        (rendered, flow_screen, now)
    }

    /// The lists `←→` and `↑↓` move over, once the screen is drawn.
    fn flow_lists_drawn(
        rendered: &RenderState,
        screen: &oscilloscope_core::screens::FlowScreen,
        now: &str,
        size: (u16, u16),
    ) -> App {
        flow_lists_drawn_by(App::new(false), rendered, screen, now, size)
    }

    fn flow_lists_drawn_by(
        mut app: App,
        rendered: &RenderState,
        screen: &oscilloscope_core::screens::FlowScreen,
        now: &str,
        (width, height): (u16, u16),
    ) -> App {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        app.screen = oscilloscope_core::screens::Screen::Flow;
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                draw_flow(
                    f,
                    area,
                    screen,
                    &rendered.header,
                    &mut app,
                    None,
                    &ctx,
                    0,
                    now,
                );
            })
            .unwrap();
        app
    }

    /// `check` follows a lane, a pass that runs its steps one after the
    /// other: on the timeline `↓` goes on from that pass's first call.
    #[test]
    fn flow_down_on_the_timeline_goes_on_from_the_followed_lane() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let (rendered, screen, now) = build_lanes_flow_screen("check", None);
        let lane = oscilloscope_core::track::followed_row(&screen.track).unwrap();
        let mut app = App::new(false);
        app.flow_timeline = true;
        app.flow_followed_row = Some(lane.to_string());
        let mut app = flow_lists_drawn_by(app, &rendered, &screen, &now, (187, 61));
        let from = app.flow_followed_call.clone().unwrap();
        assert!(from.starts_with(&format!("{lane}.")), "{from} in {lane}");
        let at = app.flow_opened_rows.iter().position(|row| *row == from);
        let next = app.flow_opened_rows[at.unwrap() + 1].clone();
        assert!(at.unwrap() > 0, "not the first row, which `↓` starts from");
        let down = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);
        app.handle_key(down, &[], &[], true, false, None);
        assert_eq!(app.selected_path, Some(next));
    }

    /// At 120×30 `Start` gives way and `build`'s two lanes only count
    /// seven and nine of their calls; the keys pass over them.
    #[test]
    fn flow_keys_reach_only_what_is_drawn() {
        let (rendered, screen, now) = build_lanes_flow_screen("build", None);
        let app = flow_lists_drawn(&rendered, &screen, &now, (187, 70));
        let all = (app.flow_phase_stations, app.flow_opened_rows);
        assert_eq!(all.0.first().map(String::as_str), Some("prime"));
        let app = flow_lists_drawn(&rendered, &screen, &now, (120, 30));
        assert_eq!(app.flow_phase_stations, all.0[1..]);
        assert_eq!(app.flow_opened_rows.len() + 7 + 9, all.1.len());
        assert!(app.flow_opened_rows.iter().all(|path| all.1.contains(path)));
    }

    /// Issue #908: on the run's own level, `←` from the first station
    /// lands on `■ Start`, under the root's own path, turning follow
    /// off as any manual move does; `End` is never a station `←→`
    /// reaches. Selected, `Start` is no step of its own -- the
    /// Selected pane is the run's own.
    #[test]
    fn flow_left_from_the_first_station_reaches_start() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let (rendered, flow_screen, now) =
            build_levels_flow_screen("nested", 17.5, "prime", "prime");
        let stations =
            flow_lists_drawn(&rendered, &flow_screen, &now, (187, 61)).flow_phase_stations;
        assert_eq!(
            stations.first().map(String::as_str),
            Some("prime"),
            "{stations:?}"
        );
        assert_eq!(
            stations
                .iter()
                .filter(|p| p.is_empty() || *p == "prime")
                .count(),
            1,
            "End is never a station: {stations:?}"
        );
        assert!(flow_screen.selected_step.is_none());
        assert!(flow_screen.selected_pass.is_none());
        assert!(flow_screen.selected_decision.is_none());

        let mut app = App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Flow;
        app.follow = true;
        app.selected_path = Some(stations[1].clone());
        app.flow_phase_stations = stations.clone();
        let press = |app: &mut App, code: KeyCode| {
            app.handle_key(
                KeyEvent::new(code, KeyModifiers::NONE),
                &[],
                &[],
                false,
                false,
                None,
            );
        };
        press(&mut app, KeyCode::Left);
        assert_eq!(app.selected_path.as_deref(), Some("prime"));
        assert!(!app.follow);
        press(&mut app, KeyCode::Left);
        assert_eq!(
            app.selected_path.as_deref(),
            Some("prime"),
            "Start is the first station"
        );
        press(&mut app, KeyCode::Right);
        assert_eq!(app.selected_path.as_deref(), Some(stations[1].as_str()));
    }

    fn lanes_fixture_dir() -> std::path::PathBuf {
        fixtures_dir().join("lanes")
    }

    use crate::keys::RunsState;
    use oscilloscope_core::runs::RunsScreen;

    /// The instant the Runs frames share.
    const RUNS_NOW: &str = "2026-12-22T01:49:30.000Z";

    /// `value` with every timestamp in it moved by `offset`.
    fn shift_timestamps(value: &mut serde_json::Value, offset: chrono::Duration) {
        match value {
            serde_json::Value::String(text) if text.len() >= 20 => {
                if let Ok(ts) = chrono::DateTime::parse_from_rfc3339(text) {
                    *text = (ts + offset).to_rfc3339_opts(chrono::SecondsFormat::Micros, true);
                }
            }
            serde_json::Value::Array(items) => {
                items.iter_mut().for_each(|v| shift_timestamps(v, offset));
            }
            serde_json::Value::Object(fields) => {
                fields
                    .values_mut()
                    .for_each(|v| shift_timestamps(v, offset));
            }
            _ => {}
        }
    }

    /// A run's files as osi reads them.
    struct LanesRun {
        state: serde_json::Value,
        events: Vec<serde_json::Value>,
        transcripts: std::path::PathBuf,
        plan: oscilloscope_core::plan::PlanTree,
        /// When they were as they are.
        taken: chrono::DateTime<chrono::Utc>,
    }

    /// A moment of the lanes fixture, or one of its earlier runs
    /// (`hist/run-h4`).
    fn lanes_run(which: &str) -> LanesRun {
        let earlier = which.starts_with("hist/");
        let moment = lanes_fixture_dir().join(if earlier { "" } else { "cof" });
        let moment = moment.join(which);
        let ended = which == "ended";
        let state = load_json(&moment.join(if ended {
            "state.json"
        } else {
            "state.live.json"
        }));
        let events = std::fs::read_to_string(moment.join("events.jsonl")).unwrap_or_default();
        let events: Vec<serde_json::Value> = events
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let instant = |ts: &serde_json::Value| {
            let ts = chrono::DateTime::parse_from_rfc3339(ts.as_str().unwrap()).unwrap();
            ts.to_utc()
        };
        let taken = if ended {
            instant(&events.last().unwrap()["ts"])
        } else if earlier {
            instant(&state["prime"]["meta"]["completed_at"])
        } else {
            let taken = std::fs::read_to_string(moment.join("taken-at")).unwrap();
            let millis = (taken.trim().parse::<f64>().unwrap() * 1000.0).round() as i64;
            chrono::DateTime::from_timestamp_millis(millis).unwrap()
        };
        LanesRun {
            state,
            events,
            transcripts: moment.join("transcripts"),
            plan: lanes_plan(&lanes_fixture_dir()),
            taken,
        }
    }

    /// The fixture's run up to the check that failed in `repo-b`, as if
    /// nothing handled that failure and it had ended the run there.
    fn lanes_run_failed_by_its_check() -> LanesRun {
        let mut run = lanes_run("ended");
        let failed = run
            .events
            .iter()
            .position(|e| e["ev"] == "end" && e["ok"] == false)
            .unwrap();
        run.events.truncate(failed + 1);
        let (at, path) = (
            run.events[failed]["ts"].clone(),
            run.events[failed]["path"].as_str().unwrap().to_string(),
        );
        run.events
            .push(serde_json::json!({"v": 1, "ts": at, "ev": "run_end", "ok": false}));
        let mut node = &run.state;
        for part in path.split('.') {
            node = &node[part];
        }
        let end = node["meta"]["completed_at"].as_str().unwrap().to_string();
        let error = node["meta"]["error"].clone();
        stop_state_at(&mut run.state, &end);
        // A failure ends every step that had started, its containers
        // and the calls beside it too, and the engine counts them all.
        let mut totals = serde_json::json!({
            "effects_run": run.events.iter().filter(|e| e["ev"] == "start").count(),
        });
        for key in ["tokens_sent", "tokens_received", "cost_usd"] {
            totals[key] = sum_of(&run.state["prime"], key);
        }
        // What the failure went through on its way out.
        let mut node = &mut run.state;
        for part in path.split('.') {
            node = &mut node[part];
            if node["meta"].is_object() {
                node["meta"]["completed_at"] = end.clone().into();
                node["meta"]["error"] = error.clone();
            }
        }
        let last_run = &mut run.state["runtime"]["last_run"];
        last_run["completed_at"] = end.into();
        last_run["totals"] = totals;
        let taken = run.events.last().unwrap()["ts"].as_str().unwrap();
        run.taken = chrono::DateTime::parse_from_rfc3339(taken)
            .unwrap()
            .to_utc();

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("parts")).unwrap();
        for part in std::fs::read_dir(lanes_fixture_dir().join("parts")).unwrap() {
            let part = part.unwrap();
            let text = std::fs::read_to_string(part.path()).unwrap();
            let text = text.replace("on_error: continue", "on_error: fail");
            std::fs::write(dir.path().join("parts").join(part.file_name()), text).unwrap();
        }
        for file in ["change.yml", "config.json", "replies.yaml"] {
            std::fs::copy(lanes_fixture_dir().join(file), dir.path().join(file)).unwrap();
        }
        run.plan = lanes_plan(dir.path());
        run
    }

    /// The sum of `meta.<key>` over the steps of `node`.
    fn sum_of(node: &serde_json::Value, key: &str) -> serde_json::Value {
        fn walk(node: &serde_json::Value, key: &str, tokens: &mut u64, cost: &mut f64) {
            let figure = &node["meta"][key];
            *tokens += figure.as_u64().unwrap_or(0);
            *cost += figure.as_f64().unwrap_or(0.0);
            let children = node.as_object().into_iter().flatten();
            for (_, child) in children.filter(|(name, _)| *name != "meta" && *name != "value") {
                walk(child, key, tokens, cost);
            }
        }
        let (mut tokens, mut cost) = (0, 0.0);
        walk(node, key, &mut tokens, &mut cost);
        if key == "cost_usd" {
            cost.into()
        } else {
            tokens.into()
        }
    }

    /// Takes what came after `end` out of a finished run's state: steps
    /// that hadn't started, and the ends of those that still ran.
    fn stop_state_at(value: &mut serde_json::Value, end: &str) {
        let Some(node) = value.as_object_mut() else {
            return;
        };
        let after =
            |meta: &serde_json::Value, key: &str| meta[key].as_str().is_some_and(|ts| ts > end);
        node.retain(|key, child| key == "meta" || !after(&child["meta"], "created_at"));
        if node.get("meta").is_some_and(|m| after(m, "completed_at")) {
            node.insert("value".to_string(), serde_json::Value::Null);
            let meta = node["meta"].as_object_mut().unwrap();
            meta.retain(|key, _| !key.starts_with("tokens_") && key != "cost_usd");
            meta.insert("completed_at".to_string(), serde_json::Value::Null);
        }
        let children = node.iter_mut().filter(|(key, _)| *key != "meta");
        children.for_each(|(_, child)| stop_state_at(child, end));
    }

    /// `run` as a run called `name` on Runs, its clock moved so that it
    /// was taken `ago` seconds before [`RUNS_NOW`].
    fn build_lanes_run(run: LanesRun, name: &str, ago: f64) -> oscilloscope_core::runs::RunBlock {
        use oscilloscope_core::model::{ProcessState, RunModel};
        let LanesRun {
            mut state,
            mut events,
            transcripts,
            plan,
            taken,
        } = run;
        let (_, _history_dir, history) = lanes_plan_and_history();
        let now = chrono::DateTime::parse_from_rfc3339(RUNS_NOW)
            .unwrap()
            .to_utc();
        let offset = now - chrono::Duration::milliseconds((ago * 1000.0) as i64) - taken;
        shift_timestamps(&mut state, offset);
        events.iter_mut().for_each(|e| shift_timestamps(e, offset));
        let mut model = RunModel::new();
        build_story_lines(&events, &state, &plan, &mut model, false);
        let process = if oscilloscope_core::model::run_ended(&state) {
            ProcessState::exited(false)
        } else {
            ProcessState::Running
        };
        let mut rendered = oscilloscope_core::render::build_folded(
            "change.yml",
            "watch",
            &plan,
            &mut model,
            Some(&state),
            process,
            0.0,
            RUNS_NOW,
            &[],
            true,
            &Default::default(),
        );
        crate::history_io::apply_history(
            &history,
            &mut rendered.header,
            Some(&state),
            &model,
            &plan,
            RUNS_NOW,
        );
        let flat = model.flatten_run_state(&state);
        let mut track = oscilloscope_core::rail::build_level_track(
            &rendered.unfolded_rows,
            &flat,
            &plan,
            &rendered.header,
            Some(&state),
            &frame_zone(),
            &model,
            RUNS_NOW,
            "prime",
        );
        oscilloscope_core::track::add_transcripts(&mut track, RUNS_NOW, &mut |transcript| {
            let file = std::path::Path::new(&transcript.path).file_name()?;
            let transcript = oscilloscope_core::transcript::StepTranscript {
                path: transcripts.join(file).to_str()?.to_string(),
                ..transcript.clone()
            };
            let view = oscilloscope_core::observe::read_step_transcript(&transcript, 1 << 20);
            Some(std::rc::Rc::new(view))
        });
        let identity = oscilloscope_core::runs::RunIdentity {
            key: name.to_string(),
            name: name.to_string(),
            document: "change.yml".to_string(),
            recorded_end: None,
        };
        oscilloscope_core::runs::build_block(
            identity,
            rendered,
            track,
            &plan,
            &model,
            Some(&state),
            RUNS_NOW,
        )
    }

    fn draw_runs_text(
        screen: &RunsScreen,
        state: &RunsState,
        scan_enabled: bool,
        width: u16,
        height: u16,
    ) -> String {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|f| crate::runs_screen::draw_runs(f, screen, state, scan_enabled, RUNS_NOW, &ctx))
            .unwrap();
        terminal.backend().to_string()
    }

    #[test]
    fn runs_with_no_run_at_all_says_where_it_looked_and_how_to_start_one() {
        let draw = |scan| {
            let state = RunsState::default();
            draw_runs_text(&RunsScreen::default(), &state, scan, 80, 24)
        };
        let screen = draw(true);
        for wanted in [
            "◌ Nothing Running",
            "registry · process scan · live state in cwd · history",
            "Start One",
            "osi demo.yml config.json",
            "osi watch ./run",
            "osi --engine electricity …",
        ] {
            assert!(screen.contains(wanted), "{wanted:?} in:\n{screen}");
        }
        // `OSI_PROCESS_SCAN=0` turns off the current directory too.
        let screen = draw(false);
        assert!(screen.contains("Looked registry · history"), "{screen}");
        assert!(!screen.contains("process scan"), "{screen}");
    }

    #[test]
    fn runs_says_why_a_key_did_nothing_on_the_status_line() {
        let state = RunsState {
            note: Some("nightly's run directory is gone".to_string()),
            ..RunsState::default()
        };
        let screen = draw_runs_text(&RunsScreen::default(), &state, true, 80, 24);
        let status = screen.lines().nth(22).unwrap();
        assert!(
            status.contains("nightly's run directory is gone"),
            "{status}"
        );
    }

    #[test]
    fn runs_below_60_columns_shows_the_too_small_notice() {
        let state = RunsState::default();
        let screen = draw_runs_text(&RunsScreen::default(), &state, true, 59, 24);
        assert!(!screen.contains("Start One"), "{screen}");
        let screen = draw_runs_text(&RunsScreen::default(), &state, true, 60, 24);
        assert!(screen.contains("Start One"), "{screen}");
    }

    /// The five runs of the `runs--five` frames.
    fn five_runs() -> Vec<oscilloscope_core::runs::RunBlock> {
        let mut blocks = vec![
            build_lanes_run(lanes_run("build"), "Order status", 0.0),
            build_lanes_run(lanes_run("verify"), "Delivery windows", 0.0),
        ];
        blocks.extend(the_check_run_and_the_finished_two());
        blocks
    }

    fn the_check_run_and_the_finished_two() -> Vec<oscilloscope_core::runs::RunBlock> {
        vec![
            build_lanes_run(lanes_run("check"), "Cart totals", 0.0),
            build_lanes_run(lanes_run_failed_by_its_check(), "Refund rules", 74.0),
            build_lanes_run(lanes_run("ended"), "Holiday hours", 38.0),
        ]
    }

    /// The fixture's ten earlier runs, as the history has them.
    fn lanes_earlier_runs(shown: &[&str]) -> Vec<oscilloscope_core::runs::EarlierRun> {
        let (_, history_dir, _) = lanes_plan_and_history();
        let records = oscilloscope_core::history::read_all_records(history_dir.path());
        let shown = shown.iter().map(|id| id.to_string()).collect();
        let mut runs = oscilloscope_core::runs::earlier_runs(&records, &shown, &|_| true);
        // The fixture's records name no run directory.
        runs.iter_mut().for_each(|run| run.openable = true);
        runs
    }

    /// Compares all of Runs with a frame, every row and style, but for
    /// the key bar's `t Timeline`, which comes with the clock: `x Dismiss`
    /// is compared where it moves to without it, and from there to
    /// `? Help` the row must be blank.
    fn assert_runs_frame(name: &str, screen: &RunsScreen) {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let mock = parse_mock(name, &theme);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let state = RunsState::default();
        let mut terminal = Terminal::new(TestBackend::new(mock.width, mock.height)).unwrap();
        terminal
            .draw(|f| crate::runs_screen::draw_runs(f, screen, &state, true, RUNS_NOW, &ctx))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let (key_bar, edge) = (mock.height - 1, mock.width - 1);
        let want_row = |y: u16| -> String { mock.cells[y as usize].iter().map(|c| c.0).collect() };
        let mut wrong: Vec<String> = Vec::new();
        // Compares `len` cells of a row, from a column of each on.
        let mut compare = |y: u16, (got_x, want_x): (u16, u16), len: u16| {
            let cells = (0..len).find_map(|i| {
                let want = &mock.cells[y as usize][(want_x + i) as usize];
                cell_mismatch(&buffer[(got_x + i, y)], want).map(|how| (want_x + i, how))
            });
            if let Some((x, how)) = cells {
                let got: String = (0..mock.width).map(|x| buffer[(x, y)].symbol()).collect();
                wrong.push(format!(
                    "row {y}, column {x}: {how}\n want {}\n got  {got}",
                    want_row(y)
                ));
            }
        };
        for y in 0..key_bar {
            // The frame files leave these rows' last blank unstyled.
            let last_blank = y == 0 || y + 1 == key_bar;
            let len = if last_blank { edge } else { mock.width };
            compare(y, (0, 0), len);
        }
        let keys = want_row(key_bar);
        let start = |what: &str| -> u16 {
            let at = keys.find(what);
            let at = at.unwrap_or_else(|| panic!("{name}: no {what:?} in {keys:?}"));
            keys[..at].chars().count() as u16
        };
        let (timeline, dismiss, help) = (start("t Timeline"), start("x Dismiss"), start("? Help"));
        let dismiss_len = "x Dismiss".len() as u16;
        let gap: String = (timeline + dismiss_len..help)
            .map(|x| buffer[(x, key_bar)].symbol())
            .collect();
        assert_eq!(gap.trim(), "", "{name}: between x Dismiss and ? Help");
        compare(key_bar, (0, 0), timeline);
        compare(key_bar, (timeline, dismiss), dismiss_len);
        compare(key_bar, (help, help), edge - help);
        assert!(wrong.is_empty(), "{name}:\n{}", wrong.join("\n"));
    }

    #[test]
    fn runs_five_187x61_matches_the_frame() {
        let screen = RunsScreen::new(five_runs(), lanes_earlier_runs(&[]));
        assert_runs_frame("runs--five--187x61", &screen);
    }

    #[test]
    fn runs_five_120x30_matches_the_frame() {
        let screen = RunsScreen::new(five_runs(), lanes_earlier_runs(&[]));
        assert_runs_frame("runs--five--120x30", &screen);
    }

    #[test]
    fn runs_five_80x24_matches_the_frame() {
        let screen = RunsScreen::new(five_runs(), lanes_earlier_runs(&[]));
        assert_runs_frame("runs--five--80x24", &screen);
    }

    /// One run going, its lanes and calls opened, and three finished:
    /// the third is the latest of the earlier ones, not dismissed yet
    /// and the first of its document, so it has no usual.
    #[test]
    fn runs_one_running_187x61_matches_the_frame() {
        let earlier = lanes_earlier_runs(&[]);
        let latest = &earlier[0];
        let which = (1..=10)
            .map(|n| format!("hist/run-h{n}"))
            .find(|which| lanes_run(which).state["_run_id"] == latest.key.as_str())
            .unwrap();
        let run = lanes_run(&which);
        let now = chrono::DateTime::parse_from_rfc3339(RUNS_NOW).unwrap();
        let ago = (now.to_utc() - run.taken).as_seconds_f64();
        let mut third = build_lanes_run(run, &latest.name, ago);
        third.header.usual_dev_pct = None;
        let mut blocks = the_check_run_and_the_finished_two();
        blocks.push(third);
        let screen = RunsScreen::new(blocks, lanes_earlier_runs(&[&latest.key]));
        assert_runs_frame("runs--one-running--187x61", &screen);
    }

    fn lanes_plan(dir: &std::path::Path) -> oscilloscope_core::plan::PlanTree {
        let program = oscilloscope_core::plan::compile(
            &dir.join("change.yml"),
            Some(&dir.join("config.json")),
            &indexmap::IndexMap::new(),
        )
        .unwrap_or_else(|e| panic!("lanes/change.yml doesn't compile: {e}"));
        oscilloscope_core::plan::PlanTree::from_program(&program)
    }

    /// `lanes/change.yml` compiled, and its ten earlier runs as history.
    fn lanes_plan_and_history() -> (
        oscilloscope_core::plan::PlanTree,
        tempfile::TempDir,
        crate::history_io::HistoryHandle,
    ) {
        use oscilloscope_core::model::{ProcessState, RunModel};
        let dir = lanes_fixture_dir();
        let plan = lanes_plan(&dir);
        let history_dir = tempfile::tempdir().unwrap();
        for n in 1..=10 {
            let state = load_json(&dir.join(format!("hist/run-h{n}/state.live.json")));
            let mut model = RunModel::new();
            model.observe(&state, &plan, ProcessState::exited(false));
            let record = oscilloscope_core::history::build_record(
                "change.yml",
                None,
                None,
                Some("cof"),
                &state,
                &model,
                &plan,
            )
            .unwrap_or_else(|| panic!("run-h{n}: not a finished, recordable run"));
            oscilloscope_core::history::append_record(history_dir.path(), "change.yml", &record)
                .unwrap();
        }
        let history = crate::history_io::HistoryHandle::for_run(
            Some(history_dir.path().to_path_buf()),
            "change.yml".to_string(),
            None,
            None,
        );
        (plan, history_dir, history)
    }

    /// A recorded moment of the `lanes` fixture, its clock held at
    /// `taken-at`, after the ten earlier runs in its history.
    struct LanesMoment {
        rendered: RenderState,
        plan: oscilloscope_core::plan::PlanTree,
        model: oscilloscope_core::model::RunModel,
        state: serde_json::Value,
        story: Vec<oscilloscope_core::diff::LogLine>,
        now: String,
        dir: std::path::PathBuf,
    }

    /// Adds to every agent call the two lists the agent tool doesn't
    /// record yet (#955), as the frames have them: a turn starts at the
    /// reply before it in the transcript, and what its input grew over
    /// the turn before is new.
    fn add_turn_times(node: &mut serde_json::Value, transcripts: &std::path::Path) {
        let Some(node) = node.as_object_mut() else {
            return;
        };
        for (key, child) in node.iter_mut() {
            if !matches!(key.as_str(), "raw" | "live") || child["turn_tokens"].is_null() {
                add_turn_times(child, transcripts);
                continue;
            }
            let name = child["transcript"].as_str().unwrap().rsplit('/').next();
            let lines = std::fs::read_to_string(transcripts.join(name.unwrap())).unwrap();
            let mut starts = Vec::new();
            for line in lines.lines() {
                let entry: serde_json::Value = serde_json::from_str(line).unwrap();
                if starts.is_empty() || entry["type"] == "reply" {
                    starts.push(entry["t"].clone());
                }
            }
            let sent = child["turn_tokens"].as_array().unwrap().clone();
            starts.truncate(sent.len());
            let before = std::iter::once(serde_json::json!(0)).chain(sent.iter().cloned());
            child["turn_cached_tokens"] = before.take(sent.len()).collect();
            child["turn_started_at"] = starts.into();
        }
    }

    fn lanes_moment(which: &str) -> LanesMoment {
        use oscilloscope_core::model::{ProcessState, RunModel};
        let dir = lanes_fixture_dir();
        let (plan, _history_dir, history) = lanes_plan_and_history();
        let moment = dir.join("cof").join(which);
        let live = moment.join("state.live.json");
        let (state, process) = if live.exists() {
            (live, ProcessState::Running)
        } else {
            (moment.join("state.json"), ProcessState::exited(false))
        };
        let mut state = load_json(&state);
        add_turn_times(&mut state, &moment.join("transcripts"));
        let taken: f64 = std::fs::read_to_string(moment.join("taken-at"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let now = chrono::DateTime::from_timestamp_millis((taken * 1000.0).round() as i64)
            .unwrap()
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let events: Vec<serde_json::Value> = std::fs::read_to_string(moment.join("events.jsonl"))
            .unwrap()
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let mut model = RunModel::new();
        let ended = which == "ended";
        let story = build_story_lines(&events, &state, &plan, &mut model, ended);
        let mut rendered = oscilloscope_core::render::build_folded(
            "change.yml",
            "watch",
            &plan,
            &mut model,
            Some(&state),
            process,
            0.0,
            &now,
            &[],
            true,
            &Default::default(),
        );
        crate::history_io::apply_history(
            &history,
            &mut rendered.header,
            Some(&state),
            &model,
            &plan,
            &now,
        );
        LanesMoment {
            rendered,
            plan,
            model,
            state,
            story,
            now,
            dir: moment,
        }
    }

    /// The Flow at a moment of the lanes fixture; the followed row is
    /// selected unless `selected` names another.
    fn build_lanes_flow_screen(
        which: &str,
        selected: Option<&str>,
    ) -> (RenderState, oscilloscope_core::screens::FlowScreen, String) {
        let LanesMoment {
            rendered,
            plan,
            model,
            state,
            story,
            now,
            dir: moment,
        } = lanes_moment(which);
        let flat = oscilloscope_core::model::flatten_state(&state);
        let (mut track, timeline) = oscilloscope_core::rail::build_level_views(
            &rendered.unfolded_rows,
            &flat,
            &plan,
            &rendered.header,
            Some(&state),
            &frame_zone(),
            &model,
            &now,
            "prime",
            true,
        );
        oscilloscope_core::track::add_transcripts(&mut track, &now, &mut |transcript| {
            let file = std::path::Path::new(&transcript.path).file_name()?;
            let lines = oscilloscope_core::observe::tail_transcript_lines(
                &moment.join("transcripts").join(file),
                oscilloscope_core::observe::TRANSCRIPT_TAIL_BYTES,
            );
            let view =
                oscilloscope_core::transcript::step_transcript_view(&lines, false, transcript);
            Some(std::rc::Rc::new(view))
        });
        let selected = selected
            .or_else(|| oscilloscope_core::track::followed_row(&track))
            .map(str::to_string);
        let mut flow_screen = oscilloscope_core::screens::build_flow(
            &rendered.unfolded_rows,
            &rendered.rows,
            &flat,
            &plan,
            &model,
            &rendered.header,
            Some(&state),
            &story,
            selected.as_deref(),
            &frame_zone(),
            rendered.header.run_end_ts.as_deref(),
            &now,
            "prime",
            track,
        );
        flow_screen.timeline = timeline;
        (rendered, flow_screen, now)
    }

    /// The Tape of a moment of the `lanes/` run, with `selected` or, on
    /// a run that goes on, the call it follows.
    fn draw_lanes_tape(
        which: &str,
        selected: Option<&str>,
        size: (u16, u16),
        change: impl FnOnce(&mut App),
    ) -> ratatui::buffer::Buffer {
        draw_lanes_tape_after(&[], which, selected, size, change)
    }

    /// [`draw_lanes_tape`] with `lines` written to the agents'
    /// transcripts before their own.
    fn draw_lanes_tape_after(
        lines: &[serde_json::Value],
        which: &str,
        selected: Option<&str>,
        size: (u16, u16),
        change: impl FnOnce(&mut App),
    ) -> ratatui::buffer::Buffer {
        let LanesMoment {
            rendered,
            plan,
            model,
            state,
            now,
            dir,
            ..
        } = lanes_moment(which);
        let flat = model.flatten_run_state(&state);
        let ended = rendered.header.run_end_ts.is_some();
        let selected = selected
            .or_else(|| App::follow_target(&rendered.rows).filter(|_| !ended))
            .map(str::to_string);
        let selected = selected.as_deref();
        let mut screen = oscilloscope_core::screens::build_tape(
            &rendered.rows,
            &rendered.unfolded_rows,
            &rendered.header,
            &flat,
            &plan,
            &model,
            Some(&state),
            selected,
            false,
            &now,
        );
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let read = |of: &oscilloscope_core::transcript::StepTranscript| {
            let file = std::path::Path::new(&of.path).file_name()?;
            let mut read = lines.to_vec();
            read.extend(oscilloscope_core::observe::tail_transcript_lines(
                &dir.join("transcripts").join(file),
                oscilloscope_core::observe::TRANSCRIPT_TAIL_BYTES,
            ));
            Some(oscilloscope_core::transcript::step_transcript_view(
                &read, false, of,
            ))
        };
        let transcript = screen.selected.as_ref().and_then(|step| {
            let meta = &flat.get(&step.path)?.meta;
            let path = (meta["live"]["transcript"].as_str())
                .or_else(|| meta["raw"]["transcript"].as_str())?;
            read(&oscilloscope_core::transcript::StepTranscript {
                path: path.to_string(),
                started: step.since_ts.clone(),
                finished: step.finished_ts.clone(),
            })
        });
        oscilloscope_core::record::add_transcript(&mut screen.record, &now, &mut |of| {
            read(of).map(std::rc::Rc::new)
        });
        let mut app = App::new(false);
        app.selected_path = selected.map(str::to_string);
        change(&mut app);
        let mut terminal = Terminal::new(TestBackend::new(size.0, size.1)).unwrap();
        terminal
            .draw(|f| {
                draw(
                    f,
                    &rendered,
                    None,
                    &[],
                    &mut app,
                    None,
                    &ctx,
                    0,
                    &now,
                    Some(&screen),
                    None,
                    None,
                    None,
                    transcript.as_ref(),
                )
            })
            .unwrap();
        terminal.backend().buffer().clone()
    }

    /// The Tape of a run of `design/fixtures` that has ended, with
    /// `selected` the row its end selected, after each of `keys`.
    fn ended_tape_after(
        run: &str,
        selected: &str,
        keys: &[crossterm::event::KeyCode],
    ) -> (App, String) {
        let run_dir = fixtures_dir().join(run);
        let state = load_json(&run_dir.join("state.live.json"));
        let events = load_events(&run_dir.join("events.jsonl"));
        ended_tape_of((120, 30), &state, &events, selected, keys)
    }

    fn ended_tape_of(
        (width, height): (u16, u16),
        state: &serde_json::Value,
        events: &[serde_json::Value],
        selected: &str,
        keys: &[crossterm::event::KeyCode],
    ) -> (App, String) {
        let plan = demo_plan();
        let (_history_dir, history) = demo_history();
        let now = state["runtime"]["last_run"]["completed_at"]
            .as_str()
            .unwrap();
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut app = App::new(false);
        app.selected_path = Some(selected.to_string());
        app.tape_run_end_target = Some(selected.to_string());
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut keys = keys.iter();
        loop {
            let (rendered, screen) = build_tape_screen(
                &plan,
                &history,
                state,
                events,
                oscilloscope_core::model::ProcessState::exited(false),
                now,
                "cof",
                app.selected_path.as_deref(),
                false,
            );
            terminal
                .draw(|f| {
                    draw(
                        f,
                        &rendered,
                        None,
                        &[],
                        &mut app,
                        Some(state),
                        &ctx,
                        0,
                        now,
                        Some(&screen),
                        None,
                        None,
                        None,
                        None,
                    )
                })
                .unwrap();
            let Some(&code) = keys.next() else { break };
            let rows = crate::keys::visible_rows_for_tape(&app);
            let rows: Vec<&oscilloscope_core::render::Row> = rows.iter().collect();
            let key = crossterm::event::KeyEvent::new(code, crossterm::event::KeyModifiers::NONE);
            app.handle_key(key, &rows, &[], false, false, None);
        }
        let buffer = terminal.backend().buffer();
        let line = |y| {
            let cells = (0..width).map(|x| buffer[(x, y)].symbol());
            cells.collect::<String>()
        };
        let text = (0..height).map(line).collect::<Vec<_>>().join("\n");
        (app, text)
    }

    /// Issue #704: a run that has ended can be browsed. The row its end
    /// selected has the run's pane, and any other its own.
    #[test]
    fn moving_the_selection_on_an_ended_tape_shows_that_rows_details() {
        use crossterm::event::KeyCode::{Down, Up};
        let (_, text) = ended_tape_after("run2", "prime.flaky", &[]);
        assert!(text.contains("Run · Ended"), "{text}");
        let (app, text) = ended_tape_after("run2", "prime.flaky", &[Down]);
        assert_eq!(app.selected_path.as_deref(), Some("prime.summary"));
        assert!(text.contains("summary · Selected"), "{text}");
        assert!(!text.contains("Run · Ended"), "{text}");
        let (_, text) = ended_tape_after("run2", "prime.flaky", &[Down, Up]);
        assert!(text.contains("Run · Ended"), "{text}");
    }

    #[test]
    fn moving_the_selection_on_a_failed_tape_shows_that_rows_details() {
        use crossterm::event::KeyCode::{Down, Up};
        let (_, text) = ended_tape_after("run", "prime.tests", &[]);
        assert!(text.contains("Run · Failed"), "{text}");
        let (app, text) = ended_tape_after("run", "prime.tests", &[Up]);
        assert_eq!(app.selected_path.as_deref(), Some("prime.kind"));
        assert!(text.contains("kind · Selected"), "{text}");
        assert!(!text.contains("Run · Failed"), "{text}");
        let (_, text) = ended_tape_after("run", "prime.tests", &[Up, Down]);
        assert!(text.contains("Run · Failed"), "{text}");
    }

    /// Issue #908: `↑` from the top row and `Home` reach the run's own
    /// pane, under the root's path, which has no row in the list.
    #[test]
    fn up_from_the_tapes_top_row_and_home_reach_the_runs_own_pane() {
        use crossterm::event::KeyCode::{Down, End, Home, Up};
        let (app, _) = ended_tape_after("run", "prime.tests", &[Home, Down]);
        let top_row = app.selected_path.unwrap();
        assert_ne!(top_row, "prime");
        for keys in [&[Up][..], &[End, Home]] {
            let (app, text) = ended_tape_after("run", &top_row, keys);
            assert_eq!(app.selected_path.as_deref(), Some("prime"));
            assert!(!app.follow);
            assert!(text.contains("Run Started · Selected"), "{text}");
        }
    }

    /// Compares the whole Tape with a frame.
    fn assert_lanes_tape_frame(size: &str, which: &str) {
        let name = format!("tape--{which}--{size}");
        let mock = parse_mock(&name, &Theme::for_name(ThemeName::CatppuccinMocha));
        let buffer = draw_lanes_tape(which, None, (mock.width, mock.height), |_| {});
        let mut wrong = Vec::new();
        for y in 0..mock.height {
            let row = &mock.cells[y as usize];
            let want: String = row.iter().map(|c| c.0).collect();
            let got: String = (0..mock.width).map(|x| buffer[(x, y)].symbol()).collect();
            // The frame files leave these rows' last blank unstyled.
            let is_unstyled = y == 0 || y == mock.height - 1;
            let columns = mock.width - u16::from(is_unstyled);
            let differs = (0..columns).zip(row).find_map(|(x, want)| {
                let how = cell_mismatch(&buffer[(x, y)], want)?;
                Some(format!("({x},{y}): {how}"))
            });
            if let Some(how) = differs {
                wrong.push(format!("{how}\n want {want}\n got  {got}"));
            }
        }
        assert!(wrong.is_empty(), "{name}:\n{}", wrong.join("\n"));
    }

    #[test]
    fn an_opened_phase_keeps_every_step_and_the_others_give_up_theirs() {
        let shown = |opened: Option<&str>| {
            let buffer = draw_lanes_tape("verify", None, (100, 40), |app| {
                app.tape_opened.extend(opened.map(str::to_string));
            });
            let row = |y| {
                (0..100)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            };
            (0..40).map(row).collect::<Vec<_>>().join("\n")
        };
        let folded = shown(None);
        for fold in ["intake  + 3 steps", "setup  + 3 steps", "check  + "] {
            assert!(folded.contains(fold), "{fold:?} is missing:\n{folded}");
        }
        assert!(!folded.contains("needs_plan → then"), "{folded}");
        let opened = shown(Some("prime.intake"));
        assert!(!opened.contains("intake  + "), "{opened}");
        assert!(opened.contains("◆ needs_plan → then"), "{opened}");
        assert!(opened.contains("setup  + 3 steps"), "{opened}");
    }

    #[test]
    fn tape_build_187x61_matches_the_frame() {
        assert_lanes_tape_frame("187x61", "build");
    }

    #[test]
    fn tape_build_120x30_matches_the_frame() {
        assert_lanes_tape_frame("120x30", "build");
    }

    #[test]
    fn tape_build_80x24_matches_the_frame() {
        assert_lanes_tape_frame("80x24", "build");
    }

    #[test]
    fn tape_verify_187x61_matches_the_frame() {
        assert_lanes_tape_frame("187x61", "verify");
    }

    /// Finished calls of `task old N`, a hundredth of a second apart, from
    /// `second` of the minute the `verify` agent started in.
    fn old_task_calls(count: u64, second: u64) -> Vec<serde_json::Value> {
        let line = |id: u64| {
            let t = format!("2026-12-22T01:49:{second:02}.{id:02}0000+00:00");
            [
                serde_json::json!({"t": t, "type": "tool_start", "id": id, "tool": "bash",
                    "target": format!("task old {id}")}),
                serde_json::json!({"t": t, "type": "tool_end", "id": id, "ok": true, "ms": 10}),
            ]
        };
        (1..=count).flat_map(line).collect()
    }

    /// Every earlier run of the document wrote to the same file.
    #[test]
    fn the_verify_tape_leaves_out_the_calls_of_earlier_runs() {
        let earlier = old_task_calls(21, 2);
        let drawn = |lines: &[serde_json::Value]| {
            draw_lanes_tape_after(lines, "verify", None, (187, 61), |_| {})
        };
        assert_eq!(drawn(&earlier), drawn(&[]));
    }

    #[test]
    fn a_low_verify_tape_keeps_the_failed_checks_row_beside_many_calls() {
        let lines = old_task_calls(9, 15);
        let buffer = draw_lanes_tape_after(&lines, "verify", None, (80, 24), |_| {});
        let row = |y| (0..80).map(|x| buffer[(x, y)].symbol()).collect::<String>();
        let rows: Vec<String> = (0..24).map(row).collect();
        let has = |text: &str| rows.iter().any(|row| row.contains(text));
        assert!(has("✗ repo-b › coverage"), "{rows:#?}");
        assert!(has("earlier calls"), "{rows:#?}");
        assert!(has("task order --window"), "{rows:#?}");
    }

    /// What the detail pane of [`draw_lanes_tape`] shows, one line per
    /// row, with single spaces.
    fn lanes_pane(which: &str, selected: &str, size: (u16, u16), focused: bool) -> Vec<String> {
        let buffer = draw_lanes_tape(which, Some(selected), size, |app| {
            if focused {
                app.pane = Pane::Details;
            }
        });
        let row = |y| {
            let cells = (0..size.0).map(|x| buffer[(x, y)].symbol());
            cells.collect::<String>()
        };
        let left = row(1).chars().position(|c| c == '╮').unwrap() + 1;
        let words = |line: String| {
            let line: String = line.chars().skip(left).collect();
            let line = line.trim_matches(['│', ' ']);
            line.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        (1..size.1 - 2).map(|y| words(row(y))).collect()
    }

    #[test]
    fn a_selected_phases_pane_has_its_own_figures() {
        let pane = lanes_pane("build", "prime.build", (187, 61), false);
        assert!(pane[0].contains("build · Selected"), "{pane:#?}");
        let shown = [
            "Edits the planned files in each repository, then compiles and",
            "tests it.",
            "",
            "Status ● Running",
            "Time 13.9s",
            "Usual ~46s · 40s–53s · runs 10 of 10",
            "Tokens 193 kt",
            "Cost ≥$0.20",
            "",
        ];
        assert_eq!(pane[1..=shown.len()], shown);
        let pane = lanes_pane("verify", "prime.fix", (120, 30), false);
        let shown = [
            "Status ✓ Done",
            "Time 16.1s",
            "Usual ~17s · 14s–20s · runs 4 of 10",
            "Tokens 129 kt",
            "Cost $0.13",
        ];
        assert_eq!(pane[4..4 + shown.len()], shown);
    }

    #[test]
    fn a_low_agents_pane_has_the_latest_calls_and_with_the_focus_all_of_them() {
        let agent = "prime.verify.walk_through";
        let pane = lanes_pane("verify", agent, (120, 26), false);
        let rule = pane
            .iter()
            .position(|l| l.starts_with("── Transcript · 4 calls"));
        let rule = rule.unwrap_or_else(|| panic!("{pane:#?}"));
        let shown = [
            "… 2 earlier calls",
            "17:49:24 › bash task order --window",
            "09:00-11:00 ✓ 2.8s",
            "17:49:29 › bash task order --change",
            "14:00-16:00 running 1.0s",
        ];
        assert_eq!(pane[rule + 1..rule + 1 + shown.len()], shown);
        assert!(!pane.iter().any(|l| l.contains(" above")), "{pane:#?}");
        // It opens on the latest, with the rest above.
        let pane = lanes_pane("verify", agent, (120, 26), true);
        assert!(pane[0].contains(" above"), "{pane:#?}");
        assert!(!pane.iter().any(|l| l.contains("earlier")), "{pane:#?}");
        for call in ["bash task serve", "read plan.md", "running 1.0s"] {
            assert!(pane.iter().any(|l| l.contains(call)), "{call}: {pane:#?}");
        }
    }

    #[test]
    fn a_finished_agents_pane_has_what_it_cost_and_every_call() {
        let pane = lanes_pane("ended", "prime.plan.write_plan", (187, 61), false);
        assert!(
            pane[0].contains("plan › write_plan · Selected"),
            "{pane:#?}"
        );
        let at = |start: &str| {
            let at = pane.iter().position(|l| l.starts_with(start));
            at.unwrap_or_else(|| panic!("{start:?} is missing: {pane:#?}"))
        };
        let fields = [
            "Status ✓ Done · 20.3s",
            "Type agent",
            "Tokens ↑217k ↓1.1k · 218 kt",
            "Cached 174 kt",
            "Usual 224 kt -3%",
            "Share 11%",
            "Asked Plan this change",
            "Turn 7",
            "Tools bash ×1 · grep ×1 · read ×3 · write ×1",
            "Context 43k",
            "Files 1 changed · +2 −0",
            "Cost $0.20",
            "── Transcript · 6 calls",
        ];
        assert!(fields.iter().map(|f| at(f)).is_sorted(), "{pane:#?}");
        let calls = &pane[at("── Transcript") + 1..][..6];
        assert!(calls.iter().all(|l| l.contains(" › ") && l.contains(" ✓ ")));
    }

    /// The pane has the call's own fields and sections, and the figures
    /// of the phase it makes up.
    #[test]
    fn a_phase_that_is_one_call_has_its_usual_time_and_its_cost() {
        use crossterm::event::KeyCode::{Down, Up};
        let (app, text) = ended_tape_after("run2", "prime.gate", &[Up]);
        assert_eq!(app.selected_path.as_deref(), Some("prime.tests"));
        assert!(text.contains("Usual  ~3s · 3s · runs 3 of 3"), "{text}");
        assert!(text.contains("Command  sleep 3"), "{text}");
        assert!(!text.contains("Cost  —"), "{text}");
        let (app, text) = ended_tape_after("run2", "prime.flaky", &[Down]);
        assert_eq!(app.selected_path.as_deref(), Some("prime.summary"));
        for part in ["· runs 3 of 3", "Cost  —", "── Prompt Sent", "── Reply"] {
            assert!(text.contains(part), "{part:?} is missing:\n{text}");
        }
    }

    #[test]
    fn a_finished_tools_pane_has_its_output_once() {
        let pane = lanes_pane("ended", "prime.setup.checkout", (187, 61), false);
        let has = |text: &str| pane.iter().filter(|row| row.contains(text)).count();
        assert_eq!((has("── Output"), has("── Produced")), (1, 0), "{pane:#?}");
        let first = pane.iter().position(|row| row == "repo-a at main");
        let first = first.unwrap_or_else(|| panic!("{pane:#?}"));
        assert_eq!(pane[first + 1], "repo-b at main");
        assert_eq!(has("repo-a at main"), 1, "{pane:#?}");
    }

    #[test]
    fn the_run_started_pane_has_the_runs_name_file_start_and_engine() {
        let pane = lanes_pane("ended", "prime", (187, 61), false);
        assert!(pane[0].contains("Run Started · Selected"), "{pane:#?}");
        let shown = [
            "Name change",
            "File change.yml",
            "Description Plans a change across two repositories, makes it file",
            "by file, checks it, and ships it.",
            "Started 17:47:25",
            "Engine cof 0.1.0",
            "",
        ];
        assert_eq!(pane[1..=shown.len()], shown);
    }

    /// The state's own exit code comes before the one in the error's text.
    #[test]
    fn an_ended_runs_pane_has_a_handled_failures_exit_code_from_the_state() {
        let run_dir = fixtures_dir().join("run2");
        let mut state = load_json(&run_dir.join("state.live.json"));
        let events = load_events(&run_dir.join("events.jsonl"));
        state["prime"]["flaky"]["meta"]["exit_code"] = 7.into();
        let (_, text) = ended_tape_of((120, 40), &state, &events, "prime.flaky", &[]);
        for part in ["── Handled Failure · flaky", "exit 7 ·", "No such file or"] {
            assert!(text.contains(part), "{part:?} is missing:\n{text}");
        }
    }

    /// A handled failure's command is whole, however long it is.
    #[test]
    fn an_ended_runs_pane_wraps_a_handled_failures_command() {
        use oscilloscope_core::screens::{TapeEndedDetail, TapeHandledFailureDetail};
        let what = "tool · shell · ./scripts/check --only orders --only carts --verbose";
        let detail = TapeEndedDetail {
            ok: true,
            duration_s: 1.0,
            start_ts: None,
            end_ts: None,
            tokens_sent: 0,
            tokens_received: 0,
            usual_total_tokens: None,
            usual_dev_pct: None,
            usual_total_s: None,
            effects_done: 0,
            effects_planned: None,
            decision_text: None,
            largest_label: None,
            largest_tokens: None,
            handled_failures: vec![TapeHandledFailureDetail {
                label: "check".to_string(),
                what: what.to_string(),
                exit_on_error: "exit 1".to_string(),
                error: "failed".to_string(),
            }],
            summary: None,
        };
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = test_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let lines = tape_ended_detail_lines(&detail, 44, &ctx);
        let lines: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        let from = lines.iter().position(|l| l.contains("── Handled")).unwrap() + 1;
        let to = lines.iter().position(|l| l.starts_with("exit 1")).unwrap();
        let command: Vec<&str> = lines[from..to].iter().map(|l| l.trim_end()).collect();
        assert_eq!(command.len(), 2, "{lines:#?}");
        let is_cut = |l: &&str| l.chars().count() >= 44;
        assert!(!command.iter().any(is_cut), "{lines:#?}");
        assert_eq!(command.join(" "), what);
    }

    /// At 80 columns there is no pane: `enter` opens a step in place of
    /// the list, and a phase with steps opens and folds as ever.
    #[test]
    fn enter_at_80_columns_opens_a_step_in_place_of_the_list() {
        use crossterm::event::KeyCode::{Down, Enter, Esc, Up};
        let run_dir = fixtures_dir().join("run2");
        let state = load_json(&run_dir.join("state.live.json"));
        let events = load_events(&run_dir.join("events.jsonl"));
        // Off the row the run's end selected, which has the run's pane.
        let after = |keys: &[_]| {
            let keys = [&[Down][..], keys].concat();
            ended_tape_of((80, 24), &state, &events, "prime.flaky", &keys)
        };
        let (_, text) = after(&[]);
        assert!(text.contains("╭─ Tape"), "{text}");
        assert!(!text.contains("Prompt Sent"), "{text}");
        let (_, text) = after(&[Enter]);
        assert!(text.contains("╭─ summary · Selected"), "{text}");
        assert!(!text.contains("╭─ Tape"), "{text}");
        for part in ["Status", "── Prompt Sent", "── Reply"] {
            assert!(text.contains(part), "{part:?} is missing:\n{text}");
        }
        for back in [Enter, Esc] {
            let (app, text) = after(&[Enter, back]);
            assert!(text.contains("╭─ Tape"), "{text}");
            assert_eq!(app.selected_path.as_deref(), Some("prime.summary"));
        }
        let mut keys = vec![Up];
        while after(&keys).0.selected_path.as_deref() != Some("prime.drafts") {
            keys.push(Up);
            assert!(keys.len() < 20, "prime.drafts has no row");
        }
        keys.push(Enter);
        let (app, text) = after(&keys);
        assert!(text.contains("╭─ Tape"), "{text}");
        assert!(app.tape_opened.contains("prime.drafts"));
    }

    #[test]
    fn tape_ended_187x61_matches_the_frame() {
        assert_lanes_tape_frame("187x61", "ended");
    }

    /// The blanks a frame's file leaves unstyled in the header band and
    /// the key bar, which osi fills: the space between the key bar's two
    /// halves and the last cell of either row.
    fn unstyled_blanks(mock: &MockFrame, theme: &Theme) -> Vec<(u16, u16)> {
        let mut blanks = Vec::new();
        for y in [0, mock.height - 1] {
            for (x, (ch, style)) in (0..).zip(&mock.cells[y as usize]) {
                if *ch == ' ' && Some(style.bg) == theme.background {
                    blanks.push((x, y));
                }
            }
        }
        blanks
    }

    /// Compares the whole screen with a frame.
    fn assert_lanes_frame(name: &str, (which, selected): (&str, Option<&str>)) {
        let (rendered, screen, now) = build_lanes_flow_screen(which, selected);
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let mock = parse_mock(name, &theme);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut app = App::new(false);
        app.follow = selected.is_none();
        app.screen = oscilloscope_core::screens::Screen::Flow;
        let mut terminal = Terminal::new(TestBackend::new(mock.width, mock.height)).unwrap();
        terminal
            .draw(|f| {
                draw(
                    f,
                    &rendered,
                    None,
                    &[],
                    &mut app,
                    None,
                    &ctx,
                    0,
                    &now,
                    None,
                    None,
                    Some(&screen),
                    None,
                    None,
                )
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        for y in [0, mock.height - 1] {
            let want: String = mock.cells[y as usize].iter().map(|c| c.0).collect();
            let got: String = (0..mock.width).map(|x| buffer[(x, y)].symbol()).collect();
            assert_eq!(got, want, "{name}: row {y}");
        }
        assert_matches_mock(buffer, &mock, name, &unstyled_blanks(&mock, &theme));
    }

    /// The whole screen of the finished run.
    #[test]
    fn flow_timeline_187x61_matches_the_frame() {
        let name = "flow--timeline--187x61";
        let failed = "prime.check.sweep.checks.iter_1.each_check.iter_3.run_check";
        let (rendered, screen, now) = build_lanes_flow_screen("ended", Some(failed));
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let mock = parse_mock(name, &theme);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut app = App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Flow;
        app.flow_timeline = true;
        app.selected_path = Some(failed.to_string());
        let mut terminal = Terminal::new(TestBackend::new(mock.width, mock.height)).unwrap();
        terminal
            .draw(|f| {
                draw(
                    f,
                    &rendered,
                    None,
                    &[],
                    &mut app,
                    None,
                    &ctx,
                    0,
                    &now,
                    None,
                    None,
                    Some(&screen),
                    None,
                    None,
                )
            })
            .unwrap();
        let blanks = unstyled_blanks(&mock, &theme);
        assert_matches_mock(terminal.backend().buffer(), &mock, name, &blanks);
    }

    /// What hangs from the phases takes rows only while every running
    /// lane and call keeps its own. It folds away all at once, and
    /// `▾ Now` moves up beside the breadcrumb.
    #[test]
    fn flow_decisions_fold_away_before_a_running_call_loses_its_row() {
        for which in ["build", "check"] {
            let (rendered, screen, now) = build_lanes_flow_screen(which, None);
            let theme = Theme::for_name(ThemeName::CatppuccinMocha);
            let zone = frame_zone();
            let ctx = DrawCtx {
                theme: &theme,
                theme_banner: None,
                zone: &zone,
                no_animation: true,
            };
            // The rows of the Flow pane alone, `height` rows high.
            let pane = |height: u16| -> Vec<String> {
                let mut app = App::new(false);
                let mut terminal = Terminal::new(TestBackend::new(187, height)).unwrap();
                terminal
                    .draw(|f| {
                        let area = f.area();
                        draw_flow_track_pane(
                            f,
                            area,
                            &screen,
                            &rendered.header,
                            &mut app,
                            false,
                            theme.border_focused,
                            &ctx,
                            &now,
                        )
                    })
                    .unwrap();
                let buffer = terminal.backend().buffer();
                (0..height)
                    .map(|y| (0..187).map(|x| buffer[(x, y)].symbol()).collect())
                    .collect()
            };
            let running = |rows: &[String]| rows.iter().filter(|row| row.contains("═ ● ")).count();
            let hangs = |rows: &[String]| rows.iter().filter(|row| row.contains("└ ")).count();
            let whole = pane(80);
            let (all_running, all_hangers) = (running(&whole), hangs(&whole));
            assert!(all_running > 0 && all_hangers > 0);
            let idle = |rows: &[String]| {
                rows.iter()
                    .filter(|row| row.contains("═ ✓ ") || row.contains("═ · "))
                    .count()
            };
            let (mut folded, mut idle_while_hanging) = (0, 0);
            for height in (14..80).rev() {
                let rows = pane(height);
                let now_row = rows.iter().position(|row| row.contains("▾ Now"));
                if hangs(&rows) > 0 {
                    idle_while_hanging = idle(&rows);
                    assert_eq!(folded, 0, "{which}: back at {height} rows");
                    assert_eq!(hangs(&rows), all_hangers, "{which} at {height}");
                    assert_eq!(running(&rows), all_running, "{which} at {height}");
                    assert_eq!(now_row, Some(2), "{which} at {height}");
                } else {
                    folded += 1;
                    assert_eq!(now_row, Some(1), "{which} at {height}");
                    // With one row more they hung, and no call was cut.
                    if folded == 1 {
                        assert_eq!(running(&rows), all_running, "{which} at {height}");
                    }
                }
            }
            assert!(folded > 0, "{which}: never folded");
            // At the last height they hung, no other row was left to give.
            assert_eq!(idle_while_hanging, 0, "{which}");
        }
    }

    /// The status line of every frame of the `lanes/` run while it
    /// runs, the Runs frames' with their run's name.
    #[test]
    fn a_running_steps_status_line_matches_every_lanes_frame() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let frames: [(&str, Option<&str>, &[&str]); 5] = [
            (
                "build",
                None,
                &[
                    "flow--build--187x61",
                    "flow--build--120x30",
                    "flow--build--80x24",
                    "tape--build--187x61",
                    "tape--build--120x30",
                    "tape--build--80x24",
                ],
            ),
            ("check", None, &["flow--check--187x61"]),
            (
                "verify",
                None,
                &["flow--verify--187x61", "tape--verify--187x61"],
            ),
            (
                "build",
                Some("Order status"),
                &[
                    "runs--five--187x61",
                    "runs--five--120x30",
                    "runs--five--80x24",
                    "runs--clock--187x61",
                ],
            ),
            ("check", Some("Cart totals"), &["runs--one-running--187x61"]),
        ];
        for (moment, run, names) in frames {
            let (_, screen, now) = build_lanes_flow_screen(moment, None);
            for name in names {
                let mock = parse_mock(name, &theme);
                let line = FinishedStepLine {
                    last: screen.last_finished.as_ref(),
                    run,
                    tokens: true,
                    dialog_open: false,
                };
                let mut terminal = Terminal::new(TestBackend::new(mock.width, 1)).unwrap();
                terminal
                    .draw(|f| {
                        let base = Style::default()
                            .fg(theme.text)
                            .bg(theme.background.unwrap());
                        f.render_widget(Block::default().style(base), f.area());
                        draw_finished_step_line(f, f.area(), &line, &now, &ctx);
                    })
                    .unwrap();
                let buffer = terminal.backend().buffer();
                let want = &mock.cells[mock.height as usize - 2];
                let got: String = (0..mock.width)
                    .map(|x| buffer[(x, 0)].symbol().to_string())
                    .collect();
                let text: String = want.iter().map(|cell| cell.0).collect();
                assert_eq!(got.trim_end(), text.trim_end(), "{name}");
                for x in 0..text.trim_end().chars().count() {
                    let how = cell_mismatch(&buffer[(x as u16, 0)], &want[x]);
                    assert_eq!(how, None, "{name}: column {x}");
                }
            }
        }
    }

    /// The `lanes/` run's status line while it builds, in `width`
    /// cells; `run`'s with a name.
    fn build_status_line(width: u16, run: Option<&str>) -> String {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let (_, screen, now) = build_lanes_flow_screen("build", None);
        let last = screen.last_finished.as_ref();
        let mut terminal = Terminal::new(TestBackend::new(width, 1)).unwrap();
        terminal
            .draw(|f| {
                let line = FinishedStepLine {
                    last,
                    run,
                    tokens: run.is_none(),
                    dialog_open: false,
                };
                draw_finished_step_line(f, f.area(), &line, &now, &ctx);
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        (0..width)
            .map(|x| buffer[(x, 0)].symbol())
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn a_status_line_too_narrow_for_the_step_cuts_its_folders_then_ends_with_a_mark() {
        let line = |width| build_status_line(width, None);
        assert_eq!(line(43), " ✓ ⋯ › src/orders/mapper.cs › edit finished");
        assert_eq!(line(42), " ✓ ⋯ › ⋯/mapper.cs › edit finished");
        assert_eq!(line(33), " ✓ ⋯ › ⋯/mapper.cs › edit finish⋯");
    }

    #[test]
    fn a_runs_name_is_cut_before_the_steps_item() {
        let line = |width| build_status_line(width, Some("Order status"));
        assert_eq!(
            line(58),
            " ✓ Order status · ⋯ › src/orders/mapper.cs › edit finished"
        );
        assert_eq!(
            line(50),
            " ✓ Ord⋯ · ⋯ › src/orders/mapper.cs › edit finished"
        );
        assert_eq!(line(46), " ✓ ⋯ › src/orders/mapper.cs › edit finished");
    }

    #[test]
    fn flow_build_187x61_matches_the_frame() {
        assert_lanes_frame("flow--build--187x61", ("build", None));
    }

    #[test]
    fn flow_check_187x61_matches_the_frame() {
        assert_lanes_frame("flow--check--187x61", ("check", None));
    }

    #[test]
    fn flow_verify_187x61_matches_the_frame() {
        assert_lanes_frame("flow--verify--187x61", ("verify", Some("prime.report")));
    }

    #[test]
    fn flow_build_120x30_matches_the_frame() {
        assert_lanes_frame("flow--build--120x30", ("build", None));
    }

    /// The lanes fixture's moment `which` as the Signal draws it.
    fn draw_lanes_signal(
        which: &str,
        (width, height): (u16, u16),
        theme: &Theme,
        app: &mut App,
    ) -> ratatui::buffer::Buffer {
        let moment = lanes_moment(which);
        // An ended run is the same however much later it is opened.
        let now = match which {
            "ended" => "2026-12-23T00:00:00.000Z",
            _ => &moment.now,
        };
        let flat = oscilloscope_core::model::flatten_state(&moment.state);
        let source = oscilloscope_core::spending::SpendingSource {
            rows: &moment.rendered.unfolded_rows,
            flat: &flat,
            plan: &moment.plan,
            header: &moment.rendered.header,
            state: Some(&moment.state),
            model: &moment.model,
            now,
        };
        let mut screen = oscilloscope_core::spending_screen::SpendingScreen::build(
            &source,
            &moment.rendered.rows,
            app.selected_path.as_deref(),
        );
        screen.spending.add_open_targets(&mut |transcript| {
            let file = std::path::Path::new(&transcript.path).file_name()?;
            let of_moment = lanes_fixture_dir().join("cof").join(which);
            let transcript = oscilloscope_core::transcript::StepTranscript {
                path: (of_moment.join("transcripts").join(file).to_str()?).to_string(),
                ..transcript.clone()
            };
            crate::running_agent_transcript(&transcript, &mut Default::default())
        });
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        app.screen = oscilloscope_core::screens::Screen::Signal;
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                draw(
                    f,
                    &moment.rendered,
                    None,
                    &[],
                    app,
                    None,
                    &ctx,
                    0,
                    &moment.now,
                    None,
                    None,
                    None,
                    Some(&screen),
                    None,
                )
            })
            .unwrap();
        terminal.backend().buffer().clone()
    }

    /// Compares the whole screen with a frame.
    fn assert_lanes_signal_frame(which: &str, size: &str) {
        let name = match which {
            "ended" => format!("signal--finished--{size}"),
            _ => format!("signal--{which}--{size}"),
        };
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let mock = parse_mock(&name, &theme);
        let mut app = App::new(false);
        let buffer = draw_lanes_signal(which, (mock.width, mock.height), &theme, &mut app);
        let pane_end = mock.height - 2;
        let mut wrong = Vec::new();
        for y in 0..buffer.area.height {
            for x in 0..mock.width {
                // The frames leave the bars' last column in the ground's
                // colour; osi fills both bars on every screen.
                let is_bar_end = x == mock.width - 1 && (y == 0 || y == pane_end + 1);
                // The column where an agent's last turn ends, `plan`'s in
                // `build` and `verify`'s in `finished`: the frames end
                // that turn at its reply in the transcript, osi at the
                // end of the call. So osi's column holds a little more
                // of the turn, which rounds up to one more `░`.
                let is_half_a_row =
                    matches!((which, x, y), ("build", 128, 14) | ("ended", 183, 14))
                        && size == "187x61";
                if is_bar_end || is_half_a_row {
                    continue;
                }
                let want = &mock.cells[y as usize][x as usize];
                if let Some(how) = cell_mismatch(&buffer[(x, y)], want) {
                    wrong.push(format!("({x},{y}): {how}"));
                }
            }
        }
        let rows: Vec<String> = (0..buffer.area.height)
            .map(|y| (0..mock.width).map(|x| buffer[(x, y)].symbol()).collect())
            .collect();
        assert!(
            wrong.is_empty(),
            "{name}: {} wrong\n{}\n{}",
            wrong.len(),
            wrong.join("\n"),
            rows.join("\n")
        );
    }

    #[test]
    fn signal_build_187x61_matches_the_frame() {
        assert_lanes_signal_frame("build", "187x61");
    }

    #[test]
    fn signal_verify_187x61_matches_the_frame() {
        assert_lanes_signal_frame("verify", "187x61");
    }

    #[test]
    fn signal_finished_187x61_matches_the_frame() {
        assert_lanes_signal_frame("ended", "187x61");
    }

    #[test]
    fn signal_build_120x30_matches_the_frame() {
        assert_lanes_signal_frame("build", "120x30");
    }

    #[test]
    fn signal_build_80x24_matches_the_frame() {
        assert_lanes_signal_frame("build", "80x24");
    }

    /// The rows of the Signal after `keys`, each pressed on the screen
    /// the one before it left, as in a run.
    fn signal_after(
        which: &str,
        size: (u16, u16),
        app: &mut App,
        keys: &[crossterm::event::KeyCode],
    ) -> Vec<String> {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        app.screen = oscilloscope_core::screens::Screen::Signal;
        let mut buffer = draw_lanes_signal(which, size, &theme, app);
        for code in keys {
            let key = crossterm::event::KeyEvent::from(*code);
            app.handle_key(key, &[], &[], which != "ended", false, None);
            buffer = draw_lanes_signal(which, size, &theme, app);
        }
        (0..size.1)
            .map(|y| (0..size.0).map(|x| buffer[(x, y)].symbol()).collect())
            .collect()
    }

    /// The words of the row with the mark.
    fn marked(rows: &[String]) -> String {
        let mut marked = rows.iter().filter(|row| row.contains("❯"));
        let row = marked.next().expect("a selected row");
        assert_eq!(marked.next(), None, "one mark");
        row.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn signal_tab_goes_to_biggest_calls_below_the_ledger() {
        use crossterm::event::KeyCode::*;
        let mut app = App::new(false);
        let size = (187, 61);
        let ledger = signal_after("build", size, &mut app, &[]);
        assert!(marked(&ledger).starts_with("│ ❯ ● build"));
        let calls = signal_after("build", size, &mut app, &[Tab]);
        assert!(marked(&calls).starts_with("│ ❯ ✓ plan › write_plan"));
        assert!(calls[60].contains("enter Open  tab Phases  ←→ Scrub"));
        // Only the mark and the key bar differ.
        let differ = (0..61).filter(|&y| ledger[y] != calls[y]).count();
        assert_eq!(differ, 3);
        let calls = signal_after("build", size, &mut app, &[Down, Down]);
        assert!(marked(&calls).starts_with("│ ❯ ╠═ repo-b ui/cart/window_picker.ts"));
        assert_eq!(signal_after("build", size, &mut app, &[Tab]), ledger);
        signal_after("build", size, &mut app, &[Tab, Enter]);
        assert!(app.tape_fullscreen_step);
        let opened = app.selected_path.as_deref().unwrap();
        assert!(opened.contains(".edit_files.iter_"), "{opened}");
    }

    #[test]
    fn signal_calls_take_the_ledgers_place_below_40_rows() {
        use crossterm::event::KeyCode::*;
        for size in [(120, 39), (120, 30), (80, 24)] {
            let mut app = App::new(false);
            let ledger = signal_after("ended", size, &mut app, &[]);
            let has = |rows: &[String], text: &str| rows.iter().any(|row| row.contains(text));
            assert!(has(&ledger, "PHASE") && !has(&ledger, "CONTEXT"));
            assert!(has(&ledger, "▰ Used"));
            let calls = signal_after("ended", size, &mut app, &[Tab]);
            assert!(has(&calls, "CONTEXT") && !has(&calls, "PHASE"));
            assert!(!has(&calls, "▰ Used"), "the ledger's key");
            assert!(marked(&calls).starts_with("│ ❯ ✓ build › edit_files ×22"));
            let calls = signal_after("ended", size, &mut app, &[Down]);
            assert!(!marked(&calls).contains("×22"));
            assert_eq!(signal_after("ended", size, &mut app, &[Tab]), ledger);
        }
    }

    #[test]
    fn signal_cursor_gives_its_columns_time_and_rate_in_place_of_now() {
        use crossterm::event::KeyCode::*;
        let mut app = App::new(false);
        let size = (187, 61);
        let label = |rows: &[String]| rows[19].trim_matches(['│', ' ']).to_string();
        let now = signal_after("build", size, &mut app, &[]);
        assert!(
            label(&now).ends_with(" Now 17:48:02 · 36.1s"),
            "{}",
            label(&now)
        );
        let moved = signal_after("build", size, &mut app, &[Left]);
        assert!(!label(&moved).contains("Now"), "{}", label(&moved));
        assert!(
            label(&moved).ends_with("17:48:01 · 35.7s · 220 kt/min"),
            "{}",
            label(&moved)
        );
        assert_eq!(signal_after("build", size, &mut app, &[Right]), now);
        // At the start the label is under the chart's first column.
        let start = signal_after("build", size, &mut app, &[Home]);
        assert!(
            label(&start).starts_with("17:47:26 · 0.1s · 0 t/min"),
            "{}",
            label(&start)
        );
        assert_eq!(start[18].chars().nth(52), Some('┃'));
        assert_eq!(signal_after("build", size, &mut app, &[Left]), start);
        assert_eq!(signal_after("build", size, &mut app, &[Char('n')]), now);
        // Once the run has ended its last column has the cursor too.
        let mut app = App::new(false);
        let end = signal_after("ended", size, &mut app, &[Left]);
        assert_eq!(end[18].chars().nth(184), Some('┃'));
        assert!(
            label(&end).contains("17:49:45 · 2m20s · "),
            "{}",
            label(&end)
        );
    }

    #[test]
    fn signal_zoom_shows_the_runs_last_columns_until_the_cursor_leaves_them() {
        use crossterm::event::KeyCode::*;
        let mut app = App::new(false);
        let size = (187, 61);
        let whole = signal_after("build", size, &mut app, &[]);
        let zoomed = signal_after("build", size, &mut app, &[Char('+')]);
        assert!(zoomed[1].contains("· 200 ms per Column ─"), "{}", zoomed[1]);
        assert!(zoomed[19].contains("Now 17:48:02"));
        // `plan` began left of the chart, and `intake` ended there.
        assert!(zoomed[20].contains("phases                                           ─ plan ─"));
        let start = signal_after("build", size, &mut app, &[Home]);
        assert!(start[20].contains("├ plan ─"), "{}", start[20]);
        // The run goes on past the right end.
        assert_eq!(start[20].chars().nth(184), Some('─'));
        assert_eq!(start[18].chars().nth(184), Some('─'));
        let back = signal_after("build", size, &mut app, &[Char('n'), Char('-')]);
        assert_eq!(back, whole);
    }

    /// §2.2's "What folds first", from the frame's height down.
    #[test]
    fn signal_rows_fold_in_the_designs_order() {
        let drawn = |which, height| {
            let rows = signal_after(which, (187, height), &mut App::new(false), &[]);
            move |text: &str| rows.iter().filter(|row| row.contains(text)).count()
        };
        // An ended run: the prompts opened in Biggest Calls, then the
        // steps and lanes of the finished phases.
        let opened = |height| {
            let count = drawn("ended", height);
            (
                count("more done, ") > 0,
                count("═ ✓ edit_files"),
                count("═ ✓ repo-"),
            )
        };
        assert_eq!(opened(61), (true, 2, 4));
        assert_eq!(opened(57), (false, 2, 4));
        assert_eq!(opened(47), (false, 2, 4));
        assert_eq!(opened(43), (false, 0, 2));
        // A running phase keeps its lanes. Its steps go with the calls'
        // pane and the rule, and the phases ahead come back in the room.
        let running = |height| {
            let count = drawn("build", height);
            (
                (count("═ ● repo-"), count("═ ● edit_files")),
                (count("Biggest Calls"), count("spending by phase")),
                (count("phases without tokens"), count("phases ahead")),
            )
        };
        assert_eq!(running(61), ((2, 2), (1, 1), (0, 0)));
        assert_eq!(running(46), ((2, 2), (1, 1), (0, 0)));
        assert_eq!(running(45), ((2, 2), (1, 1), (1, 0)));
        assert_eq!(running(40), ((2, 2), (1, 1), (1, 1)));
        assert_eq!(running(39), ((2, 0), (0, 0), (0, 0)));
        assert_eq!(running(24), ((2, 0), (0, 0), (1, 0)));
    }

    /// The keys against the screen they were pressed on, as in a run:
    /// each redraw tells them the rows and what `enter` does.
    #[test]
    fn signal_keys_move_over_the_ledger_and_fold_a_finished_phase() {
        use crossterm::event::KeyCode;
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let mock = parse_mock("signal--verify--187x61", &theme);
        let mut app = App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Signal;
        let mut press = |code: Option<KeyCode>| {
            if let Some(code) = code {
                let key = crossterm::event::KeyEvent::from(code);
                app.handle_key(key, &[], &[], true, false, None);
            }
            let buffer = draw_lanes_signal("verify", (mock.width, mock.height), &theme, &mut app);
            let rows: Vec<String> = (0..buffer.area.height)
                .map(|y| (0..mock.width).map(|x| buffer[(x, y)].symbol()).collect())
                .collect();
            let at = rows.iter().position(|row| row.contains("❯"));
            let at = at.expect("a selected row");
            let words = |row: &str| row.split_whitespace().take(5).collect::<Vec<_>>().join(" ");
            (words(&rows[at]), words(&rows[at + 1]))
        };
        assert!(press(None).0.starts_with("│ ❯ ● verify"));
        let build = (0..40)
            .map(|_| press(Some(KeyCode::Up)))
            .find(|(selected, _)| selected.starts_with("│ ❯ ✓ build"));
        let (_, below) = build.expect("`↑` gets to `build`");
        assert!(below.starts_with("│ ╠═ ✓ repo-a"), "{below}");
        // Folded, `build` stays selected, over the next phase.
        let (selected, below) = press(Some(KeyCode::Enter));
        assert!(selected.starts_with("│ ❯ ✓ build"), "{selected}");
        assert!(below.starts_with("│ ✓ check"), "{below}");
        let (selected, below) = press(Some(KeyCode::Enter));
        assert!(selected.starts_with("│ ❯ ✓ build"), "{selected}");
        assert!(below.starts_with("│ ╠═ ✓ repo-a"), "{below}");
        let (selected, _) = press(Some(KeyCode::Down));
        assert!(selected.starts_with("│ ❯ ╠═ ✓ repo-a"), "{selected}");
    }

    #[test]
    fn flow_build_80x24_matches_the_frame() {
        assert_lanes_frame("flow--build--80x24", ("build", None));
    }

    /// The whole screen of the `lanes/` run while it builds, opened on
    /// the Flow at this size.
    fn build_screen_rows(width: u16, height: u16) -> Vec<String> {
        drawn_flow_rows(build_lanes_flow_screen("build", None), (width, height))
    }

    fn drawn_flow_rows(
        screen: (RenderState, oscilloscope_core::screens::FlowScreen, String),
        size: (u16, u16),
    ) -> Vec<String> {
        drawn_flow_rows_with(screen, size, |_| {})
    }

    fn drawn_flow_rows_with(
        (rendered, screen, now): (RenderState, oscilloscope_core::screens::FlowScreen, String),
        (width, height): (u16, u16),
        set: impl FnOnce(&mut App),
    ) -> Vec<String> {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut app = App::new(false);
        app.follow = true;
        set(&mut app);
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                draw_flow(
                    f,
                    area,
                    &screen,
                    &rendered.header,
                    &mut app,
                    None,
                    &ctx,
                    0,
                    &now,
                );
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect())
            .collect()
    }

    #[test]
    fn the_flow_changes_its_layout_at_100_columns_and_at_30_rows() {
        for (width, height) in [(80, 24), (80, 30), (99, 24), (99, 61)] {
            let rows = build_screen_rows(width, height);
            let shown = rows.join("\n");
            let at = format!("{width}x{height}:\n{shown}");
            assert!(
                rows[2].starts_with("│ run  ✓✓✓●······ 4/10 build 13.9s of ~46s "),
                "{at}"
            );
            assert!(
                rows[3].starts_with("│ ahead  check ~24s · fix ~17s"),
                "{at}"
            );
            assert!(rows[4].starts_with("│ ╶─ build "), "{at}");
            for left_out in ["Following", "▾ Now", "Story", "↑↓", "+1 routine"] {
                assert!(!shown.contains(left_out), "{left_out} at {at}");
            }
        }
        for (width, height) in [(100, 24), (100, 29), (100, 30), (120, 29), (120, 30)] {
            let rows = build_screen_rows(width, height);
            let shown = rows.join("\n");
            let at = format!("{width}x{height}:\n{shown}");
            for kept in ["Following", "▾ Now", "● build ── ", "↑↓ Lane", "of ~46s"] {
                assert!(shown.contains(kept), "no {kept} at {at}");
            }
            assert!(!shown.contains("4/10 build"), "{at}");
            assert_eq!(shown.contains("Story · "), height >= 30, "{at}");
        }
        for (width, height) in [(80, 23), (100, 23)] {
            let shown = build_screen_rows(width, height).join("\n");
            assert!(shown.contains("osi --log"), "{shown}");
            assert!(!shown.contains("build"), "{shown}");
        }
    }

    /// Below 100 columns the Flow's Totals row leaves out the cached
    /// input, the rarer phases and the effects, on the timeline too, even
    /// where one of them would fit.
    #[test]
    fn the_flows_totals_row_is_short_below_100_columns() {
        let totals_of = |rows: Vec<String>| {
            let row = rows.iter().find(|row| row.starts_with("│ Totals "));
            let row = row.unwrap_or_else(|| panic!("no Totals row: {rows:#?}"));
            row.trim_matches('│').trim().to_string()
        };
        let totals = |screen, size| totals_of(drawn_flow_rows(screen, size));
        let short = "Totals ≈↑408k ↓3.4k · 411 kt  -2% Usual  ETA 17:49:29  Cost ≥$0.40";
        for size in [(80, 24), (99, 24), (99, 61)] {
            let row = totals(build_lanes_flow_screen("build", None), size);
            assert_eq!(row, short, "{size:?}");
            let build = build_lanes_flow_screen("build", None);
            let timeline = drawn_flow_rows_with(build, size, |app| app.flow_timeline = true);
            assert!(timeline[2].contains("› timeline"), "{timeline:#?}");
            assert_eq!(totals_of(timeline), short, "{size:?}");
        }
        let row = totals(build_lanes_flow_screen("build", None), (100, 24));
        assert!(row.contains("20/50 Effects"), "{row}");

        let host = "prime.rounds.iter_1.round.items.iter_1";
        let nested = || build_levels_flow_screen("nested", 17.5, &format!("{host}.check"), host);
        for (width, effects) in [(80, false), (99, false), (100, true)] {
            let row = totals(nested(), (width, 24));
            assert_eq!(row.contains("15/25 Effects"), effects, "{width}: {row}");
        }
    }

    /// The breadcrumb of a level deep in the run gives way to the track
    /// on its row, from the left.
    #[test]
    fn a_track_of_one_row_stands_beside_the_breadcrumb_of_a_level_inside_the_run() {
        let host = "prime.rounds.iter_1.round.items.iter_1";
        let build = || build_levels_flow_screen("nested", 17.5, &format!("{host}.check"), host);
        let rows = drawn_flow_rows(build(), (80, 24));
        let whole = "│ run › rounds 2 of ≤3 › items 2 of 3  ✓● 2/2 check 1.2s ";
        assert!(rows[2].starts_with(whole), "{rows:#?}");
        let mut deeper = build();
        let outermost = "a_container_with_a_long_name".to_string();
        deeper.1.breadcrumb.insert(0, outermost);
        let rows = drawn_flow_rows(deeper, (80, 24));
        let cut = "│ ⋯ › rounds 2 of ≤3 › items 2 of 3  ✓● 2/2 check 1.2s ";
        assert!(rows[2].starts_with(cut), "{rows:#?}");
    }

    /// A phase's long name gives way to its times and to the breadcrumb.
    #[test]
    fn a_track_of_one_row_cuts_a_phases_name_of_60_characters() {
        let long = "the_phase_".repeat(6);
        let whole = format!("{long} 13.9s of ~46s │");
        for (width, end) in [(80, "⋯ 13.9s of ~46s │"), (99, &whole)] {
            let mut build = build_lanes_flow_screen("build", None);
            let running = &mut build.1.track.phases[3];
            assert_eq!(running.name, "build");
            running.name.clone_from(&long);
            let row = &drawn_flow_rows(build, (width, 24))[2];
            let start = "│ run  ✓✓✓●······ 4/10 the_phase_the_phase_";
            assert!(row.starts_with(start), "{row}");
            assert!(row.ends_with(end), "{row}");
        }
        let host = "prime.rounds.iter_1.round.items.iter_1";
        let mut nested = build_levels_flow_screen("nested", 17.5, &format!("{host}.check"), host);
        nested.1.track.phases[1].name = long;
        let row = &drawn_flow_rows(nested, (80, 24))[2];
        let start = "│ ⋯ › items 2 of 3  ✓● 2/2 the_phase_";
        assert!(row.starts_with(start), "{row}");
        assert!(row.contains("⋯ 1.2s "), "{row}");
    }

    #[test]
    fn a_level_with_no_phases_yet_has_only_its_breadcrumb() {
        let mut build = build_lanes_flow_screen("build", None);
        build.1.track.phases.clear();
        build.1.track.opened.clear();
        let row = &drawn_flow_rows(build, (80, 24))[2];
        assert_eq!(row.trim_matches('│').trim(), "run", "{row}");
    }

    /// The other screens but the Tape need 80 columns.
    #[test]
    fn the_flow_gives_way_to_the_tape_below_80_columns() {
        let (rendered, screen, now) = build_lanes_flow_screen("build", None);
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        for (width, wanted) in [
            (79, oscilloscope_core::screens::Screen::Tape),
            (80, oscilloscope_core::screens::Screen::Flow),
        ] {
            let mut app = App::new(false);
            app.screen = oscilloscope_core::screens::Screen::Flow;
            let mut terminal = Terminal::new(TestBackend::new(width, 24)).unwrap();
            terminal
                .draw(|f| {
                    let area = f.area();
                    let header = &rendered.header;
                    draw_flow(f, area, &screen, header, &mut app, None, &ctx, 0, &now);
                })
                .unwrap();
            assert_eq!(app.screen, wanted, "{width} columns");
        }
    }

    #[test]
    fn a_quiet_lone_agents_pane_says_so_once() {
        let (_, screen, now) = build_lanes_flow_screen("verify", None);
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut agent = screen.track.lone_agent.unwrap();
        agent.doing = vec!["turn 4".to_string(), "quiet 41s".to_string()];
        let mut step = screen.selected_step.unwrap();
        if let oscilloscope_core::screens::FocusDetail::Agent { quiet_s, .. } = &mut step.detail {
            *quiet_s = Some(41.0);
        }
        let lines =
            flow_selected_step_lines(&step, Some(&agent), None, &ctx, &now, None, 90, false);
        let quiet: Vec<String> = lines
            .iter()
            .map(|line| line.to_string())
            .filter(|line| line.contains("quiet"))
            .collect();
        assert_eq!(
            quiet,
            ["doing    turn 4 · quiet 41s · 4 tool calls: 3 bash, 1 read"]
        );
    }

    /// While following, the agent is selected: its rows are in the pane
    /// and `ahead` is right below it. In a pane too low for all of them,
    /// however wide, they stay under the agent.
    #[test]
    fn a_followed_lone_agents_rows_are_in_the_pane_below() {
        let (rendered, screen, now) = build_lanes_flow_screen("verify", None);
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let rows_with = |width: u16, height: u16, start: bool| -> Vec<String> {
            let mut app = App::new(false);
            app.follow = !start;
            if start {
                app.selected_path = Some("prime".to_string());
            }
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal
                .draw(|f| {
                    let area = f.area();
                    draw_flow(
                        f,
                        area,
                        &screen,
                        &rendered.header,
                        &mut app,
                        None,
                        &ctx,
                        0,
                        &now,
                    );
                })
                .unwrap();
            let buffer = terminal.backend().buffer();
            (0..height)
                .map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect())
                .collect()
        };
        let rows_at = |width: u16, height: u16| rows_with(width, height, false);
        for (width, height) in [(187, 61), (187, 34), (90, 61)] {
            let rows = rows_at(width, height);
            let find = |what: &str| {
                rows.iter()
                    .position(|r| r.contains(what))
                    .unwrap_or_else(|| panic!("no {what:?} in {rows:#?}"))
            };
            let pane = find("walk_through · Selected");
            if width < 100 {
                assert_eq!(find("│ ahead  ship <1s · release <1s · report <1s"), 3);
            } else {
                assert_eq!(find("╶─ ahead"), find("╚═ ● walk_through") + 2);
            }
            let doing = pane
                + rows[pane..]
                    .iter()
                    .position(|r| r.contains("agent · pi · staged/verifier"))
                    .unwrap()
                + 1;
            assert_eq!(find("doing    turn 4 · bash task order"), doing);
            assert_eq!(find("said     The order shows its window."), doing + 1);
            assert_eq!(find("calls    ● 17:49:29    1.0s  bash"), doing + 2);
        }
        for (width, height) in [(187, 33), (120, 30), (80, 24)] {
            let rows = rows_at(width, height);
            let agent = rows.iter().position(|r| r.contains("╚═ ● walk_through"));
            let below = &rows[agent.unwrap() + 1];
            assert!(
                below.starts_with("│    doing    turn 4 · bash"),
                "{rows:#?}"
            );
        }
        // With `■ Start` selected the pane shows the run, so the agent's
        // rows stay under it on the track, however tall the pane.
        for (width, height) in [(187, 61), (90, 61)] {
            let rows = rows_with(width, height, true);
            assert!(
                rows.iter().any(|r| r.contains("Start · Selected")),
                "{rows:#?}"
            );
            let agent = rows.iter().position(|r| r.contains("╚═ ● walk_through"));
            let below = &rows[agent.unwrap() + 1];
            assert!(
                below.starts_with("│    doing    turn 4 · bash"),
                "{rows:#?}"
            );
        }
    }

    /// Issue #933: a run osi couldn't compile a plan for says so on
    /// the status line, in place of what it would otherwise read,
    /// and leaves the header row as it is.
    #[test]
    fn the_status_line_says_why_there_is_no_plan() {
        let (rendered, flow_screen, now) = build_levels_flow_screen(
            "nested",
            17.5,
            "prime.rounds.iter_1.round.items.iter_1.check",
            "prime.rounds.iter_1.round.items.iter_1",
        );
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let draw_rows = |notice: Option<&str>| {
            let mut app = App::new(false);
            app.follow = true;
            app.screen = oscilloscope_core::screens::Screen::Flow;
            app.plan_notice = notice.map(str::to_string);
            let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
            terminal
                .draw(|f| {
                    draw(
                        f,
                        &rendered,
                        None,
                        &[],
                        &mut app,
                        None,
                        &ctx,
                        0,
                        &now,
                        None,
                        None,
                        Some(&flow_screen),
                        None,
                        None,
                    )
                })
                .unwrap();
            let buffer = terminal.backend().buffer().clone();
            (0..30u16)
                .map(|y| {
                    (0..120u16)
                        .map(|x| buffer[(x, y)].symbol().to_string())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
        };
        let plain = draw_rows(None);
        let with_notice = draw_rows(Some(
            "couldn't compile a plan (required input 'name' missing); running from observations only",
        ));
        assert!(
            with_notice[28].starts_with(" ▸ couldn't compile a plan (required input 'name'"),
            "{:?}",
            with_notice[28]
        );
        assert_eq!(with_notice[0], plain[0]);
        assert_ne!(with_notice[28], plain[28]);
    }

    /// `yaml` compiled the way osi compiles the document it runs.
    fn plan_of(yaml: &str) -> oscilloscope_core::plan::PlanTree {
        let dir = tempfile::tempdir().unwrap();
        let doc = dir.path().join("demo.yml");
        std::fs::write(&doc, yaml).unwrap();
        let program = oscilloscope_core::plan::compile(&doc, None, &indexmap::IndexMap::new())
            .unwrap_or_else(|e| panic!("doesn't compile: {e}"));
        oscilloscope_core::plan::PlanTree::from_program(&program)
    }

    /// The whole Flow screen of a running run, as rows of text.
    fn flow_screen_rows(
        plan: &oscilloscope_core::plan::PlanTree,
        state: &serde_json::Value,
        now: &str,
        app: &mut App,
        (width, height): (u16, u16),
    ) -> Vec<String> {
        let history =
            crate::history_io::HistoryHandle::for_run(None, "demo.yml".to_string(), None, None);
        let (rendered, flow_screen) = build_flow_screen(
            plan,
            &history,
            state,
            &[],
            oscilloscope_core::model::ProcessState::Running,
            now,
            "cof 0.1.0",
        );
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        app.screen = oscilloscope_core::screens::Screen::Flow;
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|f| {
                draw(
                    f,
                    &rendered,
                    None,
                    &[],
                    app,
                    None,
                    &ctx,
                    0,
                    now,
                    None,
                    None,
                    Some(&flow_screen),
                    None,
                    None,
                )
            })
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect()
    }

    /// Issue #937: two lanes whose own step is a loop with a long name
    /// end inside the pane's edge at every terminal width, and read
    /// their `N of M` where it fits.
    #[test]
    fn lanes_with_a_long_named_loop_stay_inside_the_panes_edge() {
        let plan = plan_of(
            r#"
effects:
  - name: items
    type: tool
    provider: json
    params: {mode: parse, input: "[1, 2]"}
  - name: fan
    type: loop
    flow: tree
    max_concurrency: 2
    each: {in: "prime.items.value", as: item}
    body:
      - name: edit_every_file_in_the_repo
        type: loop
        each: {in: "prime.items.value", as: n}
        body:
          - name: edit
            type: tool
            provider: shell
            params: {command: sleep, args: ["1"], allowed_commands: [sleep]}
"#,
        );
        let start = "2026-01-01T00:00:00Z";
        let pass = |done: u64| {
            let step = serde_json::json!({"value": null, "meta": {"created_at": start, "provider": "shell"}});
            serde_json::json!({"edit_every_file_in_the_repo": {
                "value": null,
                "meta": {"created_at": start, "mode": "each", "progress": {"done": done, "total": 30}},
                format!("iter_{done}"): {"edit": step},
            }})
        };
        let state = serde_json::json!({"prime": {
            "value": null,
            "meta": {"created_at": start},
            "items": {"value": [1, 2], "meta": {"created_at": start, "completed_at": start}},
            "fan": {
                "value": null,
                "meta": {"created_at": start, "mode": "each", "progress": {"done": 0, "total": 2}},
                "iter_0": pass(16),
                "iter_1": pass(8),
            },
        }});
        for size in [(80, 30), (120, 30), (187, 61)] {
            let mut app = App::new(false);
            app.follow = true;
            let rows = flow_screen_rows(&plan, &state, "2026-01-01T00:00:05Z", &mut app, size);
            for (name, count) in [(" pass 1 ", "16 of 30"), (" pass 2 ", "8 of 30")] {
                let lane = rows
                    .iter()
                    .find(|r| r.contains(name))
                    .unwrap_or_else(|| panic!("no{name}lane: {rows:#?}"));
                assert!(lane.contains("\u{25cf} edit_"), "{lane}");
                assert_eq!(lane.chars().count(), size.0 as usize, "{lane}");
                assert!(lane.ends_with('\u{2502}'), "{lane}");
                assert_eq!(lane.contains(count), size.0 >= 120, "{lane}");
            }
        }
    }

    /// Issue #944: two finished passes of a running tree loop, each lane with
    /// the time from its first step's start to its last step's end.
    #[test]
    fn a_finished_passs_lane_reads_how_long_its_steps_took() {
        let plan = plan_of(
            r#"
effects:
  - name: names
    type: tool
    provider: json
    params: {mode: parse, input: "[1, 2, 3]"}
  - name: repos
    type: loop
    flow: tree
    max_concurrency: 2
    each: {in: "prime.names.value", as: repo}
    body:
      - name: edit
        type: tool
        provider: shell
        params: {command: sleep, args: ["1"], allowed_commands: [sleep]}
      - name: check
        type: tool
        provider: shell
        params: {command: sleep, args: ["1"], allowed_commands: [sleep]}
"#,
        );
        let at = |s: u64| format!("2026-01-01T00:{:02}:{:02}Z", s / 60, s % 60);
        let step = |from: u64, to: u64| {
            serde_json::json!({"value": "", "meta": {
                "created_at": at(from), "completed_at": at(to), "provider": "shell",
            }})
        };
        let state = serde_json::json!({"prime": {
            "value": null,
            "meta": {"created_at": at(0)},
            "names": {"value": [1, 2, 3], "meta": {
                "created_at": at(0), "completed_at": at(0), "provider": "json",
            }},
            "repos": {
                "value": null,
                "meta": {
                    "created_at": at(0), "mode": "each",
                    "progress": {"done": 2, "total": 3},
                },
                "iter_0": {"edit": step(0, 20), "check": step(20, 45)},
                "iter_1": {"edit": step(3, 30), "check": step(31, 50)},
                "iter_2": {"edit": {"value": null, "meta": {"created_at": at(46), "provider": "shell"}}},
            },
        }});
        let mut app = App::new(false);
        app.follow = true;
        let rows = flow_screen_rows(&plan, &state, &at(51), &mut app, (120, 30));
        for (name, time) in [(" pass 1 ", "45.0s "), (" pass 2 ", "47.0s ")] {
            let lane = rows
                .iter()
                .find(|r| r.contains(name))
                .unwrap_or_else(|| panic!("no{name}lane: {rows:#?}"));
            assert!(lane.contains(time), "{lane}");
        }
    }

    /// Issue #947: a long step name never runs into its value, and
    /// the pane's title names the pass once.
    #[test]
    fn the_pass_pane_keeps_two_cells_after_every_key_and_names_the_pass_once() {
        let long = "a_step_name_of_thirty_letters_";
        assert_eq!(long.len(), 30);
        let plan = plan_of(&format!(
            r#"
effects:
  - name: names
    type: tool
    provider: json
    params: {{mode: parse, input: "[1, 2]"}}
  - name: repos
    type: loop
    flow: tree
    max_concurrency: 2
    each: {{in: "prime.names.value", as: repo}}
    body:
      - name: plan_files
        type: prompt
        provider: ollama
        model: m
        template: "hi"
      - name: {long}
        type: prompt
        provider: ollama
        model: m
        template: "hi"
"#
        ));
        let at = |s: u64| format!("2026-01-01T00:00:{s:02}Z");
        let done = |from: u64, to: u64| {
            serde_json::json!({"value": "planned", "meta": {
                "created_at": at(from), "completed_at": at(to), "provider": "ollama",
                "tokens_sent": 29_900, "tokens_received": 162,
            }})
        };
        let state = |labels: serde_json::Value| {
            serde_json::json!({"prime": {
                "value": null,
                "meta": {"created_at": at(0)},
                "names": {"value": [1, 2], "meta": {
                    "created_at": at(0), "completed_at": at(0), "provider": "json",
                }},
                "repos": {
                    "value": null,
                    "meta": {"created_at": at(0), "mode": "each", "pass_labels": labels},
                    "iter_0": {"plan_files": done(0, 20), long: done(20, 45)},
                },
            }})
        };
        for size in [(80, 60), (120, 60), (187, 61)] {
            for (labels, title) in [
                (serde_json::json!([]), "─ Pass 1 · Selected ─"),
                (serde_json::json!(["pass 1"]), "─ Pass 1 · Selected ─"),
                (
                    serde_json::json!(["repo-a"]),
                    "─ Pass 1 · repo-a · Selected ─",
                ),
            ] {
                let mut app = App::new(false);
                app.selected_path = Some("prime.repos.iter_0".to_string());
                let rows = flow_screen_rows(&plan, &state(labels), &at(46), &mut app, size);
                assert!(rows.iter().any(|r| r.contains(title)), "{title}: {rows:#?}");
                for key in ["Status", "Plan_files", "A_step_name_of_⋯", "Produced"] {
                    let row = rows
                        .iter()
                        .find(|r| r.starts_with(&format!("│ {key}")))
                        .unwrap_or_else(|| panic!("no {key} row: {rows:#?}"));
                    assert!(row.starts_with(&format!("│ {key}  ")), "{size:?} {row}");
                }
            }
        }
    }

    /// `←→`/`↑↓` with follow off, or once the run has ended,
    /// select only what the rail actually drew for this level
    /// (`screen.track`), never a station or a pass of some other
    /// level, which the whole-run rail (`screen.rail`) still names
    /// at a nested host.
    #[test]
    fn flow_lane_and_station_lists_come_from_the_level_the_rail_drew_not_the_whole_run() {
        let (rendered, flow_screen, now) = build_levels_flow_screen(
            "nested",
            17.5,
            "prime.rounds.iter_1.round.items.iter_1.check",
            "prime.rounds.iter_1.round.items.iter_1",
        );
        let app = flow_lists_drawn(&rendered, &flow_screen, &now, (187, 61));
        let whole_run_stations = oscilloscope_core::rail::lane_stations(&flow_screen.rail, None);
        assert_ne!(
            app.flow_phase_stations, whole_run_stations,
            "a nested level's own stations are a different, shorter list than the whole run's"
        );
        let level = "prime.rounds.iter_1.round.items.iter_1";
        for path in &app.flow_phase_stations {
            assert!(
                path == level || path.starts_with(&format!("{level}.")),
                "{path} is outside the level the rail drew"
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_store_screen(
        plan: &oscilloscope_core::plan::PlanTree,
        history: &crate::history_io::HistoryHandle,
        state: &serde_json::Value,
        events: &[serde_json::Value],
        process: oscilloscope_core::model::ProcessState,
        now: &str,
        engine: &str,
        selected_path: Option<&str>,
    ) -> (RenderState, oscilloscope_core::data_store::DataStoreScreen) {
        let mut model = oscilloscope_core::model::RunModel::new();
        observe_all_events(&mut model, events);
        let mut rendered = oscilloscope_core::render::build_folded(
            "demo.yml",
            engine,
            plan,
            &mut model,
            Some(state),
            process,
            0.0,
            now,
            &[],
            true,
            &Default::default(),
        );
        crate::history_io::apply_history(
            history,
            &mut rendered.header,
            Some(state),
            &model,
            plan,
            now,
        );
        let flat = oscilloscope_core::model::flatten_state(state);

        let store_screen = oscilloscope_core::data_store::build_data_store(
            &rendered.unfolded_rows,
            &rendered.header,
            &flat,
            plan,
            &model,
            Some(state),
            now,
            &Default::default(),
            oscilloscope_core::data_store::StoreView {
                selected: selected_path,
                ..Default::default()
            },
        );
        (rendered, store_screen)
    }

    /// The Store at a moment of the lanes fixture, whole, against its
    /// frame, the status line with it.
    fn assert_store_frame(name: &str, which: &str, selected: Option<&str>, opened: &[&str]) {
        let moment = lanes_moment(which);
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let mock = parse_mock(name, &theme);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut app = App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Store;
        app.follow = selected.is_none();
        app.selected_path = selected.map(str::to_string);
        app.store_groups = opened.iter().map(|p| (p.to_string(), true)).collect();
        let flat = oscilloscope_core::model::flatten_state(&moment.state);
        // The fixture's state has its transcripts' paths without the
        // directory they were in.
        let dir = lanes_fixture_dir().join("cof").join(which);
        let mut transcripts = crate::transcript_files::TranscriptFiles::default();
        let file_calls = oscilloscope_core::data_store::agent_transcripts(&flat)
            .into_iter()
            .map(|(step, transcript)| {
                let (_, name) = transcript.split_once("/transcripts/").unwrap();
                let path = dir.join("transcripts").join(name);
                (step, transcripts.file_calls(path.to_str().unwrap()))
            })
            .collect();
        let screen = oscilloscope_core::data_store::build_data_store(
            &moment.rendered.unfolded_rows,
            &moment.rendered.header,
            &flat,
            &moment.plan,
            &moment.model,
            Some(&moment.state),
            &moment.now,
            &file_calls,
            app.store_view(),
        );
        let mut terminal = Terminal::new(TestBackend::new(mock.width, mock.height)).unwrap();
        terminal
            .draw(|f| {
                draw(
                    f,
                    &moment.rendered,
                    None,
                    &[],
                    &mut app,
                    None,
                    &ctx,
                    0,
                    &moment.now,
                    None,
                    Some(&screen),
                    None,
                    None,
                    None,
                )
            })
            .unwrap();
        // The frames leave the last cell of both bars unpainted.
        let allowed = [(mock.width - 1, 0), (mock.width - 1, mock.height - 1)];
        assert_matches_mock(terminal.backend().buffer(), &mock, name, &allowed);
    }

    #[test]
    fn store_build_187x61_matches_the_frame() {
        assert_store_frame("store--build--187x61", "build", None, &[]);
    }

    #[test]
    fn store_build_120x30_matches_the_frame() {
        assert_store_frame("store--build--120x30", "build", None, &[]);
    }

    #[test]
    fn store_build_80x24_matches_the_frame() {
        assert_store_frame("store--build--80x24", "build", None, &[]);
    }

    #[test]
    fn store_verify_187x61_matches_the_frame() {
        assert_store_frame(
            "store--verify--187x61",
            "verify",
            Some("prime.check.sweep.checks.iter_1.each_check.iter_3.run_check"),
            &[
                "prime.check",
                "prime.check.sweep.checks",
                "prime.check.sweep.checks.iter_1",
            ],
        );
    }

    #[test]
    fn store_ended_187x61_matches_the_frame() {
        assert_store_frame(
            "store--ended--187x61",
            "ended",
            Some("prime.build.repos.iter_0.plan_files"),
            &["prime.build", "prime.build.repos.iter_0"],
        );
    }

    /// Issue #738: Select's, All's and the Combined Signal's own Help
    /// overlays each gained a Key (§3.7's shared `●` running glyph,
    /// `—`/`gone`, run colours, the shared scale and a run's own
    /// name) alongside their own keys.
    #[test]
    fn combined_signal_help_lists_a_key() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let render = |f: fn(&mut Frame, &DrawCtx)| {
            let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
            terminal.draw(|frame| f(frame, &ctx)).unwrap();
            terminal.backend().to_string()
        };
        let combined = render(draw_combined_signal_help);
        assert!(
            combined.contains("Key"),
            "expected a Key section:\n{combined}"
        );
        assert!(
            combined.contains("one colour per run") && combined.contains("one round top shared"),
            "expected the Combined Signal's own colour/scale Key lines:\n{combined}"
        );
    }

    fn lines_text(lines: &[Line<'static>]) -> String {
        lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// A screen's own Key rows, flattened for `lines_text` -- issue
    /// #738's own derived golden-symbol tests check against these
    /// (the §3.7 glyph legend) alone, never a screen's own keyboard
    /// shortcuts too, which can share a symbol (`↑ ↓`, say) with no
    /// bearing on whether the legend itself explains it.
    fn flatten_help_blocks(blocks: &[Vec<Line<'static>>]) -> Vec<Line<'static>> {
        blocks.iter().flatten().cloned().collect()
    }

    /// Every glyph [`tape_glyph`] can draw, across every `RowKind`
    /// and `StatusKind` it actually switches on -- issue #738's own
    /// derived test: a new symbol `tape_glyph` starts drawing with
    /// no Key line of its own fails this, rather than needing a
    /// human to notice.
    fn derived_tape_glyphs() -> std::collections::HashSet<char> {
        use oscilloscope_core::render::RowKind;
        const ROW_KINDS: &[RowKind] = &[
            RowKind::Tool,
            RowKind::Prompt,
            RowKind::Use,
            RowKind::Yield,
            RowKind::Reflector,
            RowKind::If,
            RowKind::Loop,
            RowKind::Dynamic,
            RowKind::TryFinally,
            RowKind::Pass,
            RowKind::Root,
            RowKind::Unknown,
            RowKind::QuickSteps,
            RowKind::Report,
        ];
        const STATUS_KINDS: &[StatusKind] = &[
            StatusKind::Pending,
            StatusKind::Running,
            StatusKind::LikelyRunning,
            StatusKind::RunningOrQueued,
            StatusKind::Done,
            StatusKind::Failed,
            StatusKind::FailedHandled,
            StatusKind::Skipped,
            StatusKind::Cancelled,
            StatusKind::Aborted,
        ];
        let mut set = std::collections::HashSet::new();
        for &kind in ROW_KINDS {
            for &status in STATUS_KINDS {
                set.insert(tape_glyph(kind, status));
            }
        }
        set
    }

    #[test]
    fn every_glyph_tape_glyph_can_draw_has_a_tape_key_line() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let key_text = lines_text(&flatten_help_blocks(&tape_help_key_rows(&ctx, Some(3), 72)));
        for ch in derived_tape_glyphs() {
            assert!(
                key_text.contains(ch),
                "tape_glyph can draw {ch:?} but the Tape's own Key never mentions it:\n{key_text}"
            );
        }
    }

    #[test]
    fn every_glyph_tape_glyph_can_draw_has_a_signal_key_line() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let key_text = lines_text(&flatten_help_blocks(&signal_help_key_rows(&ctx, 72)));
        for ch in derived_tape_glyphs() {
            assert!(
                key_text.contains(ch),
                "tape_glyph can draw {ch:?} but the Signal's own Key never mentions it:\n{key_text}"
            );
        }
    }

    #[test]
    fn every_glyph_tape_glyph_can_draw_has_a_flow_key_line() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let key_text = lines_text(&flatten_help_blocks(&flow_help_key_rows(&ctx, 50, 72)));
        for ch in derived_tape_glyphs() {
            assert!(
                key_text.contains(ch),
                "tape_glyph can draw {ch:?} but the Flow's own Key never mentions it:\n{key_text}"
            );
        }
    }

    /// Box-drawing chrome -- a screen's own border/rule drawing,
    /// never a symbol issue #738's Key owes a line of its own.
    const CHROME_GLYPHS: &[char] = &[
        '─', '│', '╭', '╮', '╰', '╯', '┬', '┴', '├', '┤', '═', '║', '⋯', '…', '└', '┘',
    ];

    /// Prose punctuation every screen's own text uses constantly --
    /// never, on its own, a symbol issue #738's Key owes a line to.
    const PROSE_PUNCTUATION: &[char] = &[
        '.', ',', ':', ';', '\'', '"', '`', '-', '+', '=', '(', ')', '[', ']', '{', '}', '/', '\\',
        '*', '#', '&', '$', '@', '!', '?', '<', '>', '|', '~', '_', '%', '—', '×', '←', '→', '−',
    ];

    /// Every non-alphanumeric glyph an already-committed `.mock`
    /// frame draws, minus pure chrome and prose punctuation -- issue
    /// #738's own second derived check: a real frame's own symbol
    /// with no Key line of its own fails whichever screen's test
    /// below includes that frame, rather than needing a human to
    /// notice.
    fn symbols_in_mock(name: &str, theme: &Theme) -> std::collections::HashSet<char> {
        let mock = parse_mock(name, theme);
        let mut set = std::collections::HashSet::new();
        for row in &mock.cells {
            for &(ch, _) in row {
                if ch.is_ascii_alphanumeric() || ch == ' ' {
                    continue;
                }
                if CHROME_GLYPHS.contains(&ch) || PROSE_PUNCTUATION.contains(&ch) {
                    continue;
                }
                set.insert(ch);
            }
        }
        set
    }

    #[test]
    fn every_symbol_in_the_tapes_own_frames_has_a_key_line() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut symbols = std::collections::HashSet::new();
        for name in [
            "tape--build--187x61",
            "tape--build--120x30",
            "tape--build--80x24",
            "tape--verify--187x61",
            "tape--ended--187x61",
        ] {
            symbols.extend(symbols_in_mock(name, &theme));
        }
        let key_text = lines_text(&flatten_help_blocks(&tape_help_key_rows(&ctx, Some(3), 72)));
        for ch in symbols {
            assert!(
                key_text.contains(ch),
                "{ch:?} is drawn in the Tape's own frames but the Key never mentions it:\n{key_text}"
            );
        }
    }

    #[test]
    fn every_symbol_in_the_signals_own_frames_has_a_key_line() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let symbols = symbols_in_mock("signal--build--120x30", &theme);
        let key_text = lines_text(&flatten_help_blocks(&signal_help_key_rows(&ctx, 72)));
        for ch in symbols {
            assert!(
                key_text.contains(ch),
                "{ch:?} is drawn in the Signal's own frame but the Key never mentions it:\n{key_text}"
            );
        }
    }

    #[test]
    fn every_symbol_in_the_flows_own_frames_has_a_key_line() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut symbols = std::collections::HashSet::new();
        for name in ["flow--build--120x30", "flow--check--187x61"] {
            symbols.extend(symbols_in_mock(name, &theme));
        }
        // A running run's cost isn't drawn (issue #956).
        symbols.remove(&'≥');
        // The selected call's own pane has `▸` before its reply.
        symbols.remove(&'▸');
        let key_text = lines_text(&flatten_help_blocks(&flow_help_key_rows(&ctx, 50, 72)));
        for ch in symbols {
            assert!(
                key_text.contains(ch),
                "{ch:?} is drawn in the Flow's own frames but the Key never mentions it:\n{key_text}"
            );
        }
    }

    #[test]
    fn every_symbol_in_the_stores_own_frames_has_a_key_line() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let symbols = ["store--build--187x61", "store--verify--187x61"]
            .iter()
            .flat_map(|name| symbols_in_mock(name, &theme))
            // The ends of a section's rule, and "no size" in its column.
            .filter(|ch| !['╶', '╴', '—'].contains(ch))
            .collect::<std::collections::BTreeSet<char>>();
        let key_text = lines_text(&flatten_help_blocks(&store_help_key_rows(&ctx, 72)));
        for ch in symbols {
            assert!(
                key_text.contains(ch),
                "{ch:?} is drawn in the Store's own frame but the Key never mentions it:\n{key_text}"
            );
        }
    }

    #[test]
    fn every_symbol_in_the_runs_frames_has_a_key_line() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let mut symbols = std::collections::HashSet::new();
        for size in ["187x61", "120x30", "80x24"] {
            symbols.extend(symbols_in_mock(&format!("runs--five--{size}"), &theme));
        }
        let help = RunsState {
            help_open: true,
            ..RunsState::default()
        };
        let key_text = draw_runs_text(&RunsScreen::default(), &help, true, 120, 30);
        for ch in symbols {
            assert!(
                key_text.contains(ch),
                "{ch:?} is drawn in the Runs frames but its Help never mentions it:\n{key_text}"
            );
        }
    }

    #[test]
    fn every_symbol_in_the_combined_signals_own_frame_has_a_key_line() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let symbols = symbols_in_mock("all--combined-signal--180x48", &theme);
        let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
        terminal
            .draw(|f| draw_combined_signal_help(f, &ctx))
            .unwrap();
        let key_text = terminal.backend().to_string();
        for ch in symbols {
            assert!(
                key_text.contains(ch),
                "{ch:?} is drawn in the Combined Signal's own frame but its Help never mentions it:\n{key_text}"
            );
        }
    }

    /// Issue #738: at 120x30 the Tape's own Help has the room to
    /// show every key and the Key together, on one page -- `←→`
    /// (`crate::keys::HelpPage`) draws the same merged content
    /// either way, since there is nothing else to switch to.
    #[test]
    fn the_tapes_help_overlay_merges_keys_and_key_at_120x30() {
        let plan = demo_plan();
        let (_history_dir, history) = demo_history();
        let now = RUN2_FROZEN_NOW;
        let (state, events) = run2_frozen_at_3_62s();
        let (rendered, tape_screen) = build_tape_screen(
            &plan,
            &history,
            &state,
            &events,
            oscilloscope_core::model::ProcessState::Running,
            now,
            "cof 0.1.0",
            Some("prime.gate.reply"),
            true,
        );
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let draw_at = |page: crate::keys::HelpPage| {
            let mut app = crate::keys::App::new(false);
            app.selected_path = Some("prime.gate.reply".to_string());
            app.dialog = Dialog::Help;
            app.help_page = page;
            let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
            terminal
                .draw(|f| {
                    draw(
                        f,
                        &rendered,
                        None,
                        &[],
                        &mut app,
                        None,
                        &ctx,
                        0,
                        now,
                        Some(&tape_screen),
                        None,
                        None,
                        None,
                        None,
                    )
                })
                .unwrap();
            terminal.backend().to_string()
        };
        for page in [0, 1] {
            let merged = draw_at(page);
            assert!(
                merged.contains("Help · Tape")
                    && !merged.contains("Help · Tape · Key")
                    && !merged.contains("Help · Tape · Keys"),
                "expected the merged page's own title, with no page suffix:\n{merged}"
            );
            assert!(
                merged.contains("select a row") && merged.contains("tokens: units or vs usual"),
                "expected §4's own Tape keys:\n{merged}"
            );
            assert!(
                merged.contains("same as ↑ ↓")
                    && merged.contains("filter rows")
                    && merged.contains("errors only"),
                "expected the movement aliases and /-e, settling issue #684's own frame-locked blank rows:\n{merged}"
            );
            assert!(
                merged.contains("follow Now") && merged.contains("unfold meta"),
                "expected the global f/m keys:\n{merged}"
            );
            assert!(
                merged.contains("done · failed") && merged.contains("running · ahead"),
                "expected §3.7's shared glyph legend:\n{merged}"
            );
            assert!(
                merged.contains("now band: clock · elapsed"),
                "expected the Now band's own Key line:\n{merged}"
            );
            assert!(
                merged.contains("passes waiting to run") && merged.contains("path separator"),
                "expected the loop-line/breadcrumb Key lines:\n{merged}"
            );
        }
    }

    /// Below the merged page's own room (issue #738), the Tape's
    /// Help falls back to its fixed-height overlay, paged between
    /// its own keys (§4's key bar keys plus the movement aliases,
    /// `/` and `e` the key bar itself does not show) and its Key
    /// (§3.7's glyph legend plus the Tape's own additions --
    /// breadcrumbs, previews, the Now band and a loop's slots/queue)
    /// with `←→`.
    #[test]
    fn the_tapes_help_overlay_pages_between_key_and_keys_at_80x24() {
        let plan = demo_plan();
        let (_history_dir, history) = demo_history();
        let now = RUN2_FROZEN_NOW;
        let (state, events) = run2_frozen_at_3_62s();
        let (rendered, tape_screen) = build_tape_screen(
            &plan,
            &history,
            &state,
            &events,
            oscilloscope_core::model::ProcessState::Running,
            now,
            "cof 0.1.0",
            Some("prime.gate.reply"),
            true,
        );
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let draw_at = |page: crate::keys::HelpPage| {
            let mut app = crate::keys::App::new(false);
            app.selected_path = Some("prime.gate.reply".to_string());
            app.dialog = Dialog::Help;
            app.help_page = page;
            let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
            terminal
                .draw(|f| {
                    draw(
                        f,
                        &rendered,
                        None,
                        &[],
                        &mut app,
                        None,
                        &ctx,
                        0,
                        now,
                        Some(&tape_screen),
                        None,
                        None,
                        None,
                        None,
                    )
                })
                .unwrap();
            terminal.backend().to_string()
        };
        let key_page = draw_at(1);
        assert!(
            key_page.contains("Help · Tape · Key") && !key_page.contains("Help · Tape · Keys"),
            "expected the Key page's own title:\n{key_page}"
        );
        assert!(
            key_page.contains("done · failed") && key_page.contains("running · ahead"),
            "expected §3.7's shared glyph legend:\n{key_page}"
        );
        assert!(
            key_page.contains("now band: clock · elapsed"),
            "expected the Now band's own Key line:\n{key_page}"
        );
        assert!(
            key_page.contains("passes waiting to run") && key_page.contains("path separator"),
            "expected the loop-line/breadcrumb Key lines:\n{key_page}"
        );
        assert!(
            !key_page.contains("select a row"),
            "the Key page must not show the Keys page's own rows:\n{key_page}"
        );

        let keys_page = draw_at(0);
        assert!(
            keys_page.contains("Help · Tape · Keys"),
            "expected the Keys page's own title:\n{keys_page}"
        );
        assert!(
            keys_page.contains("select a row") && keys_page.contains("tokens: units or vs usual"),
            "expected §4's own Tape keys:\n{keys_page}"
        );
        assert!(
            keys_page.contains("same as ↑ ↓")
                && keys_page.contains("filter rows")
                && keys_page.contains("errors only"),
            "expected the movement aliases and /-e, settling issue #684's own frame-locked blank rows:\n{keys_page}"
        );
        assert!(
            !keys_page.contains("done · failed"),
            "the Keys page must not show the Key page's own glyph legend:\n{keys_page}"
        );
    }

    /// Issue #738: below 74 columns a fixed 18-row overlay would cut
    /// the close row -- the only hint a second page exists -- and the
    /// Key's last line (the sparkline). At 60x24 every page the
    /// Tape's Help splits onto keeps its close row, and the last row
    /// of both the Keys and the Key reads in full on some page.
    #[test]
    fn the_tapes_help_overlay_keeps_its_close_row_at_60x24() {
        let plan = demo_plan();
        let (_history_dir, history) = demo_history();
        let now = RUN2_FROZEN_NOW;
        let (state, events) = run2_frozen_at_3_62s();
        let (rendered, tape_screen) = build_tape_screen(
            &plan,
            &history,
            &state,
            &events,
            oscilloscope_core::model::ProcessState::Running,
            now,
            "cof 0.1.0",
            Some("prime.gate.reply"),
            true,
        );
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let pages = render_help_pages(
            |app, terminal| {
                app.selected_path = Some("prime.gate.reply".to_string());
                terminal
                    .draw(|f| {
                        draw(
                            f,
                            &rendered,
                            None,
                            &[],
                            app,
                            None,
                            &ctx,
                            0,
                            now,
                            Some(&tape_screen),
                            None,
                            None,
                            None,
                            None,
                        )
                    })
                    .unwrap();
            },
            60,
        );
        assert!(
            pages.len() > 1,
            "expected more than one page at 60x24: {} page(s)",
            pages.len()
        );
        for (i, page) in pages.iter().enumerate() {
            assert!(
                page.contains("Close"),
                "page {i} of {} has no close row:\n{page}",
                pages.len()
            );
        }
        let all_pages = pages.join("\n");
        assert!(
            all_pages.contains("estimated · at least"),
            "the Key page's own last line is missing from every page:\n{all_pages}"
        );
        assert!(
            all_pages.contains("cancel · confirms"),
            "the Keys page's own last line is missing from every page:\n{all_pages}"
        );
    }

    /// The Help overlay on Signal lists its own keys (§4), not an
    /// older generic list that has none of them.
    #[test]
    fn the_signal_help_overlay_lists_signals_own_keys() {
        let plan = demo_plan();
        let (_history_dir, history) = demo_history();
        let now = RUN2_FROZEN_NOW;
        let (state, events) = run2_frozen_at_3_62s();
        let (rendered, signal_screen) = build_signal_screen(
            &plan,
            &history,
            &state,
            &events,
            oscilloscope_core::model::ProcessState::Running,
            now,
            "cof 0.1.0",
        );
        let mut app = crate::keys::App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Signal;
        app.dialog = Dialog::Help;
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut draw_page = |page: i64| {
            app.help_page = page;
            let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
            terminal
                .draw(|f| {
                    draw(
                        f,
                        &rendered,
                        None,
                        &[],
                        &mut app,
                        None,
                        &ctx,
                        0,
                        now,
                        None,
                        None,
                        None,
                        Some(&signal_screen),
                        None,
                    )
                })
                .unwrap();
            terminal.backend().to_string()
        };
        // At 120x30 the Signal's Keys and Key don't fit one page together:
        // `?` opens on Keys (page 0), the same order the merged page reads in.
        let text = draw_page(0);
        assert!(text.contains("Help") && text.contains("Signal"), "{text}");
        assert!(text.contains("select a phase or a lane"), "{text}");
        assert!(text.contains("fold a phase"), "{text}");
        assert!(
            !text.contains("fold on/off"),
            "not the generic list:\n{text}"
        );
        assert!(
            !text.contains("errors only"),
            "not the generic list:\n{text}"
        );
        let text = draw_page(1);
        assert!(text.contains("Key"), "expected a Key section:\n{text}");
        assert!(
            text.contains("new input per minute") && text.contains("tokens used"),
            "{text}"
        );
    }

    /// Issue #698: a watch owns no process of its own to confirm
    /// quitting or ever cancel, so its own Help says so, on every
    /// screen that would otherwise show the "confirms if running"/
    /// "cancel · confirms" pair a run `osi` launched itself gets.
    #[test]
    fn watch_only_help_text_replaces_confirm_and_cancel_with_quit_and_inert() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let to_text = |lines: Vec<Line<'static>>| {
            lines
                .iter()
                .map(|l| {
                    l.spans
                        .iter()
                        .map(|s| s.content.as_ref())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let to_blocks_text =
            |blocks: Vec<Vec<Line<'static>>>| to_text(flatten_help_blocks(&blocks));
        for (launched, watch) in [
            (
                to_blocks_text(signal_help_keys_rows(&ctx, false, 72)),
                to_blocks_text(signal_help_keys_rows(&ctx, true, 72)),
            ),
            (
                to_blocks_text(flow_help_keys_rows(&ctx, false, 72)),
                to_blocks_text(flow_help_keys_rows(&ctx, true, 72)),
            ),
            (
                to_blocks_text(store_help_keys_rows(&ctx, false, 72)),
                to_blocks_text(store_help_keys_rows(&ctx, true, 72)),
            ),
        ] {
            assert!(launched.contains("confirms if running"), "{launched}");
            assert!(launched.contains("cancel"), "{launched}");
            assert!(watch.contains("quit at once"), "{watch}");
            assert!(watch.contains("inert"), "{watch}");
            assert!(!watch.contains("confirms if running"), "{watch}");
            assert!(!watch.contains("cancel"), "{watch}");
        }
    }

    #[test]
    fn the_flow_help_overlay_lists_flows_own_keys() {
        let plan = demo_plan();
        let (_history_dir, history) = demo_history();
        let now = RUN2_FROZEN_NOW;
        let (state, events) = run2_frozen_at_3_62s();
        let (rendered, flow_screen) = build_flow_screen(
            &plan,
            &history,
            &state,
            &events,
            oscilloscope_core::model::ProcessState::Running,
            now,
            "cof 0.1.0",
        );
        let mut app = crate::keys::App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Flow;
        app.dialog = Dialog::Help;
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
        terminal
            .draw(|f| {
                draw(
                    f,
                    &rendered,
                    None,
                    &[],
                    &mut app,
                    None,
                    &ctx,
                    0,
                    now,
                    None,
                    None,
                    Some(&flow_screen),
                    None,
                    None,
                )
            })
            .unwrap();
        let text = terminal.backend().to_string();
        assert!(text.contains("Help") && text.contains("Flow"), "{text}");
        assert!(text.contains("select a phase"), "{text}");
        assert!(text.contains("select a lane or call"), "{text}");
        assert!(text.contains("previous · next pass"), "{text}");
        assert!(
            !text.contains("fold on/off"),
            "not the generic list:\n{text}"
        );
        assert!(
            !text.contains("errors only"),
            "not the generic list:\n{text}"
        );
        assert!(
            !text.contains("collapse / expand a row"),
            "not the old tree-era list:\n{text}"
        );
        // Issue #738: stations, lanes, the token bar and Now.
        assert!(text.contains("Key"), "expected a Key section:\n{text}");
        assert!(
            text.contains("decision · loop") && text.contains("side by side, a row each"),
            "expected the station and lane Key lines:\n{text}"
        );
        assert!(
            text.contains("token bar, fixed") && text.contains("Now: clock · elapsed"),
            "expected the token bar/Now Key lines:\n{text}"
        );
    }

    /// The Store's Help lists the keys it has, and none of another
    /// screen's.
    #[test]
    fn the_store_help_overlay_lists_stores_own_keys() {
        let plan = demo_plan();
        let (_history_dir, history) = demo_history();
        let now = RUN2_FROZEN_NOW;
        let (state, events) = run2_frozen_at_3_62s();
        let (rendered, store_screen) = build_store_screen(
            &plan,
            &history,
            &state,
            &events,
            oscilloscope_core::model::ProcessState::Running,
            now,
            "cof 0.1.0",
            Some("prime.gate.reply"),
        );
        let mut app = crate::keys::App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Store;
        app.dialog = Dialog::Help;
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
        terminal
            .draw(|f| {
                draw(
                    f,
                    &rendered,
                    None,
                    &[],
                    &mut app,
                    None,
                    &ctx,
                    0,
                    now,
                    None,
                    Some(&store_screen),
                    None,
                    None,
                    None,
                )
            })
            .unwrap();
        let text = terminal.backend().to_string();
        assert!(text.contains("Help") && text.contains("Store"), "{text}");
        assert!(text.contains("select a value"), "{text}");
        assert!(text.contains("open a group or step"), "{text}");
        assert!(
            !text.contains("measure"),
            "not Cost's own i/o/$ measures:\n{text}"
        );
        assert!(
            !text.contains("fold on/off"),
            "not the generic list:\n{text}"
        );
        assert!(
            !text.contains("errors only"),
            "not the generic list:\n{text}"
        );
        assert!(
            !text.contains("filter rows"),
            "not the generic list:\n{text}"
        );
        assert!(
            !text.contains("full value overlay"),
            "not the generic list:\n{text}"
        );
        assert!(text.contains("Key"), "expected a Key section:\n{text}");
        assert!(text.contains("a decision and its answer"), "{text}");
    }

    /// Renders `screen`'s own Help, every page `←`/`→` reaches
    /// (`App::help_page` wraps once it cycles back to the page it
    /// started on), at `width`x24 -- real backend, real pagination,
    /// so a cut or a missing page shows the same way it would in a
    /// real terminal.
    fn render_help_pages(
        draw_at: impl Fn(&mut App, &mut Terminal<TestBackend>),
        width: u16,
    ) -> Vec<String> {
        let mut app = App::new(false);
        app.dialog = Dialog::Help;
        let mut pages = Vec::new();
        let mut terminal = Terminal::new(TestBackend::new(width, 24)).unwrap();
        for page in 0..8 {
            app.help_page = page;
            draw_at(&mut app, &mut terminal);
            let text = terminal.backend().to_string();
            if pages.contains(&text) {
                break;
            }
            pages.push(text);
        }
        pages
    }

    /// Every row of every page, at every width this fails against
    /// `ccac5c9` (#748): a pair that overflowed its own
    /// column shifted the row's right pair instead of getting a
    /// line of its own (`help_row` there only ever checked the
    /// overlay's own width, never the pair's own fit), so e.g. the
    /// Store's `Home End`/`first / last row` row pushed `g G` two
    /// columns right of every other row's own second pair, and
    /// `path separator, in that step's name` ran past the border
    /// outright. Checks the right pair's own column (never shifted)
    /// and that no row is wider than the overlay's own content --
    /// `help_overlays_keep_every_phrase_at_every_width` below checks
    /// nothing is actually cut, the same way, through the real
    /// backend.
    fn assert_help_rows_fit(
        blocks: &[Vec<Line<'static>>],
        content_width: u16,
        screen: &str,
        width: u16,
    ) {
        let content_width = content_width as usize;
        for block in blocks {
            for line in block {
                let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
                let len = text.chars().count();
                assert!(
                    len <= content_width,
                    "{screen} at {width} cols: a row is {len} cells wide, past the overlay's own {content_width}-cell content width: {text:?}"
                );
            }
            if block.len() == 1 {
                let text: String = block[0].spans.iter().map(|s| s.content.as_ref()).collect();
                let chars: Vec<char> = text.chars().collect();
                if chars.len() > 35 {
                    assert_ne!(
                        chars.get(35),
                        Some(&' '),
                        "{screen} at {width} cols: the right-hand pair doesn't start at column 35, same as every other row's own: {text:?}"
                    );
                }
            }
        }
    }

    /// `help_page` (a free-running counter, keys.rs) always wraps
    /// into `0..page_count`, however far `←`/`→` have moved it --
    /// negative, past the last page, or (since nothing bounds it)
    /// several multiples around either way.
    #[test]
    fn help_page_index_wraps_a_free_running_counter_into_range() {
        assert_eq!(help_page_index(0, 3), 0);
        assert_eq!(help_page_index(1, 3), 1);
        assert_eq!(help_page_index(2, 3), 2);
        assert_eq!(help_page_index(3, 3), 0);
        assert_eq!(help_page_index(-1, 3), 2);
        assert_eq!(help_page_index(-3, 3), 0);
        assert_eq!(help_page_index(-4, 3), 2);
        assert_eq!(help_page_index(7, 3), 1);
        assert_eq!(help_page_index(0, 1), 0);
        assert_eq!(help_page_index(5, 1), 0);
        assert_eq!(help_page_index(5, 0), 0);
    }

    /// Issue #738's layout rule (like
    /// `the_tapes_help_overlay_pages_between_key_and_keys_at_80x24`,
    /// but for every screen's own rows, not just whether the pages
    /// split): at 60 (the Tape only -- #738's own floor), 72, 73,
    /// 74, 80, 120 and 187 columns, no key:meaning pair ever gets
    /// cut or shifts the row's own right-hand column.
    #[test]
    fn help_rows_never_cut_or_shift_at_every_required_width() {
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let content_width_at = |width: u16| -> u16 {
            HELP_OVERLAY_WIDTH
                .min(width.saturating_sub(2))
                .saturating_sub(3)
        };
        for width in [60u16, 72, 73, 74, 80, 120, 187] {
            let content_width = content_width_at(width);
            assert_help_rows_fit(
                &tape_help_keys_rows(&ctx, false, content_width),
                content_width,
                "Tape Keys",
                width,
            );
            assert_help_rows_fit(
                &tape_help_key_rows(&ctx, Some(3), content_width),
                content_width,
                "Tape Key",
                width,
            );
        }
        for width in [72u16, 73, 74, 80, 120, 187] {
            let content_width = content_width_at(width);
            assert_help_rows_fit(
                &signal_help_keys_rows(&ctx, false, content_width),
                content_width,
                "Signal Keys",
                width,
            );
            assert_help_rows_fit(
                &signal_help_key_rows(&ctx, content_width),
                content_width,
                "Signal Key",
                width,
            );
            assert_help_rows_fit(
                &flow_help_keys_rows(&ctx, false, content_width),
                content_width,
                "Flow Keys",
                width,
            );
            assert_help_rows_fit(
                &flow_help_key_rows(&ctx, 50, content_width),
                content_width,
                "Flow Key",
                width,
            );
            assert_help_rows_fit(
                &store_help_keys_rows(&ctx, false, content_width),
                content_width,
                "Store Keys",
                width,
            );
            assert_help_rows_fit(
                &store_help_key_rows(&ctx, content_width),
                content_width,
                "Store Key",
                width,
            );
        }
    }

    /// The same widths, through the real backend this time: every
    /// key and meaning in a screen's own list (every literal below,
    /// copied from its own row-building functions) reads in full on
    /// some page -- a cut would break one of these apart, same as a
    /// page `←→` never reaches would drop one outright.
    #[test]
    fn help_overlays_keep_every_phrase_at_every_width() {
        let plan = demo_plan();
        let (_history_dir, history) = demo_history();
        let now = RUN2_FROZEN_NOW;
        let (state, events) = run2_frozen_at_3_62s();
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };

        let (tape_rendered, tape_screen) = build_tape_screen(
            &plan,
            &history,
            &state,
            &events,
            oscilloscope_core::model::ProcessState::Running,
            now,
            "cof 0.1.0",
            Some("prime.gate.reply"),
            true,
        );
        const TAPE_PHRASES: &[&str] = &[
            "select a row",
            "same as ↑ ↓",
            "move a page",
            "first · last row",
            "same as Home · End",
            "Tape Signal Flow Store",
            "open the step",
            "focus the detail pane",
            "previews on or off",
            "tokens: units or vs usual",
            "filter rows",
            "errors only",
            "colour theme",
            "follow Now · unfold meta",
            "quit · confirms if running",
            "cancel · confirms",
            "done · failed",
            "running · ahead, queued",
            "decision · loop",
            "report · starting",
            "a handled failure",
            "below usual",
            "path separator, dim parents",
            "shown under a finished step, toggled with p",
            "now band: clock · elapsed",
            "steps folded: enter opens",
            "N of N Slots Busy at once",
            "passes waiting to run",
            "past runs",
            "above usual: amber · red",
            "Totals: sent · received",
            "estimated · at least",
        ];
        for width in [60u16, 72, 73, 74, 80, 120, 187] {
            let pages = render_help_pages(
                |app, terminal| {
                    terminal
                        .draw(|f| {
                            draw(
                                f,
                                &tape_rendered,
                                None,
                                &[],
                                app,
                                None,
                                &ctx,
                                0,
                                now,
                                Some(&tape_screen),
                                None,
                                None,
                                None,
                                None,
                            )
                        })
                        .unwrap();
                },
                width,
            );
            let all_pages = pages.join("\n");
            for phrase in TAPE_PHRASES {
                assert!(
                    all_pages.contains(phrase),
                    "Tape at {width} cols: {phrase:?} is missing from every page ({} pages):\n{all_pages}",
                    pages.len()
                );
            }
        }

        let (signal_rendered, signal_screen) = build_signal_screen(
            &plan,
            &history,
            &state,
            &events,
            oscilloscope_core::model::ProcessState::Running,
            now,
            "cof 0.1.0",
        );
        const SIGNAL_PHRASES: &[&str] = &[
            "select a phase or a lane",
            "fold a phase · open a step",
            "follow the running phase",
            "Tape Signal Flow Store",
            "this help",
            "close · back",
            "quit · confirms if running",
            "cancel · confirms",
            "colour theme",
            "new input per minute",
            "input read again from cache",
            "a tick of the time axis",
            "a phase's time, under the chart",
            "the selected row",
            "tokens used",
            "still to come, by earlier runs",
            "the lanes and steps of a phase",
            "no tokens",
            "done · failed",
            "running · ahead",
            "the usual of earlier runs",
            "a part has no price yet",
            "below usual: accent colour",
            "amber · red, above usual",
            "Totals: tokens sent · received",
            "a part is estimated",
            "a decision · a loop",
            "the run's end · path separator",
        ];
        for width in [80u16, 120, 187] {
            let pages = render_help_pages(
                |app, terminal| {
                    app.screen = oscilloscope_core::screens::Screen::Signal;
                    terminal
                        .draw(|f| {
                            draw(
                                f,
                                &signal_rendered,
                                None,
                                &[],
                                app,
                                None,
                                &ctx,
                                0,
                                now,
                                None,
                                None,
                                None,
                                Some(&signal_screen),
                                None,
                            )
                        })
                        .unwrap();
                },
                width,
            );
            let all_pages = pages.join("\n");
            for phrase in SIGNAL_PHRASES {
                assert!(
                    all_pages.contains(phrase),
                    "Signal at {width} cols: {phrase:?} is missing from every page ({} pages):\n{all_pages}",
                    pages.len()
                );
            }
        }

        let (flow_rendered, flow_screen) = build_flow_screen(
            &plan,
            &history,
            &state,
            &events,
            oscilloscope_core::model::ProcessState::Running,
            now,
            "cof 0.1.0",
        );
        const FLOW_PHRASES: &[&str] = &[
            "scroll · select a phase",
            "select a lane or call",
            "go in · open full-screen",
            "go out · close",
            "previous · next pass",
            "follow Now",
            "Tape Signal Flow Store",
            "this help",
            "quit · confirms if running",
            "cancel · confirms",
            "colour theme",
            "a phase or step: done · failed",
            "running · ahead",
            "decision · loop",
            "run start / end",
            "the running phase, opened below",
            "Now: clock · elapsed",
            "side by side, a row each",
            "without a row of their own",
            "the branch a decision took",
            "a name cut short",
            "token bar, fixed",
            "sent · received",
            "path separator",
            "an estimate so far",
        ];
        for width in [80u16, 120, 187] {
            let pages = render_help_pages(
                |app, terminal| {
                    app.screen = oscilloscope_core::screens::Screen::Flow;
                    terminal
                        .draw(|f| {
                            draw(
                                f,
                                &flow_rendered,
                                None,
                                &[],
                                app,
                                None,
                                &ctx,
                                0,
                                now,
                                None,
                                None,
                                Some(&flow_screen),
                                None,
                                None,
                            )
                        })
                        .unwrap();
                },
                width,
            );
            let all_pages = pages.join("\n");
            for phrase in FLOW_PHRASES {
                assert!(
                    all_pages.contains(phrase),
                    "Flow at {width} cols: {phrase:?} is missing from every page ({} pages):\n{all_pages}",
                    pages.len()
                );
            }
        }

        let (store_rendered, store_screen) = build_store_screen(
            &plan,
            &history,
            &state,
            &events,
            oscilloscope_core::model::ProcessState::Running,
            now,
            "cof 0.1.0",
            Some("prime.gate.reply"),
        );
        const STORE_PHRASES: &[&str] = &[
            "select a value",
            "into the value, back",
            "follow the newest value",
            "copy the reference",
            "out of the value",
            "open a group or step",
            "same as ↑ ↓",
            "move a page",
            "first / last row",
            "same as Home/End",
            "Tape Signal Flow Store",
            "this help",
            "close · back",
            "quit · confirms if running",
            "cancel · confirms",
            "colour theme",
            "still running",
            "failed, and why",
            "a decision and its answer",
            "a group, folded and open",
            "the selected value",
            "stored just now",
            "calls with no value yet",
            "tokens sent · received",
            "a finished step",
            "1000 bytes",
        ];
        for width in [80u16, 120, 187] {
            let pages = render_help_pages(
                |app, terminal| {
                    app.screen = oscilloscope_core::screens::Screen::Store;
                    terminal
                        .draw(|f| {
                            draw(
                                f,
                                &store_rendered,
                                None,
                                &[],
                                app,
                                None,
                                &ctx,
                                0,
                                now,
                                None,
                                Some(&store_screen),
                                None,
                                None,
                                None,
                            )
                        })
                        .unwrap();
                },
                width,
            );
            let all_pages = pages.join("\n");
            for phrase in STORE_PHRASES {
                assert!(
                    all_pages.contains(phrase),
                    "Store at {width} cols: {phrase:?} is missing from every page ({} pages):\n{all_pages}",
                    pages.len()
                );
            }
        }
    }

    /// Issue #704 rule 5: the full-screen step's own key bar, shared
    /// by every screen, lists `[ ]`/scroll/`m`/`esc` -- never a
    /// screen's own ordinary key bar, whose keys (the Store's own
    /// table navigation here) do not fire while it is open.
    #[test]
    fn the_fullscreen_step_key_bar_lists_its_own_keys_not_the_screens() {
        let plan = demo_plan();
        let (_history_dir, history) = demo_history();
        let now = RUN2_FROZEN_NOW;
        let (state, events) = run2_frozen_at_3_62s();
        let (rendered, store_screen) = build_store_screen(
            &plan,
            &history,
            &state,
            &events,
            oscilloscope_core::model::ProcessState::Running,
            now,
            "cof 0.1.0",
            Some("prime.gate.reply"),
        );
        let mut app = crate::keys::App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Store;
        app.tape_fullscreen_step = true;
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
        terminal
            .draw(|f| {
                draw(
                    f,
                    &rendered,
                    None,
                    &[],
                    &mut app,
                    None,
                    &ctx,
                    0,
                    now,
                    None,
                    Some(&store_screen),
                    None,
                    None,
                    None,
                )
            })
            .unwrap();
        let text = terminal.backend().to_string();
        assert!(text.contains("Step"), "{text}");
        assert!(text.contains("Scroll"), "{text}");
        assert!(text.contains("Meta"), "{text}");
        assert!(text.contains("Close"), "{text}");
        // Issue #704 rule 4: `enter` opens a pass here, never the
        // Store's own ↑↓ "Select" wording.
        assert!(text.contains("Open pass"), "{text}");
        assert!(
            !text.contains("↑↓ Select"),
            "not the Store's own ordinary key bar:\n{text}"
        );
    }

    /// Issue #704 rule 5: `?` while the full-screen step is open
    /// lists its own keys (`[ ]`/`enter`/`m`), never the Store's own
    /// -- whichever screen opened it, its own keys don't work right
    /// now at all.
    #[test]
    fn the_help_overlay_lists_the_fullscreen_steps_own_keys_while_its_open() {
        let plan = demo_plan();
        let (_history_dir, history) = demo_history();
        let now = RUN2_FROZEN_NOW;
        let (state, events) = run2_frozen_at_3_62s();
        let (rendered, store_screen) = build_store_screen(
            &plan,
            &history,
            &state,
            &events,
            oscilloscope_core::model::ProcessState::Running,
            now,
            "cof 0.1.0",
            Some("prime.gate.reply"),
        );
        let mut app = crate::keys::App::new(false);
        app.screen = oscilloscope_core::screens::Screen::Store;
        app.tape_fullscreen_step = true;
        app.dialog = Dialog::Help;
        let theme = Theme::for_name(ThemeName::CatppuccinMocha);
        let zone = frame_zone();
        let ctx = DrawCtx {
            theme: &theme,
            theme_banner: None,
            zone: &zone,
            no_animation: true,
        };
        let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
        terminal
            .draw(|f| {
                draw(
                    f,
                    &rendered,
                    None,
                    &[],
                    &mut app,
                    None,
                    &ctx,
                    0,
                    now,
                    None,
                    Some(&store_screen),
                    None,
                    None,
                    None,
                )
            })
            .unwrap();
        let text = terminal.backend().to_string();
        assert!(text.contains("Help") && text.contains("Step"), "{text}");
        assert!(text.contains("previous / next effect"), "{text}");
        assert!(text.contains("unfold Meta"), "{text}");
        assert!(text.contains("open a pass"), "{text}");
        assert!(
            !text.contains("open a group or step"),
            "not the Store's own ordinary Help:\n{text}"
        );
    }

    /// Issue #704's own key-sequence test: the same effect selected
    /// on the Tape stays selected switching to the Flow
    /// and the Store -- one shared selection, not each screen's own.
    #[test]
    fn the_same_selected_effect_is_reachable_from_every_screen() {
        let plan = demo_plan();
        let (_history_dir, history) = demo_history();
        let now = RUN2_FROZEN_NOW;
        let (state, events) = run2_frozen_at_3_62s();
        let selected = "prime.gate.reply";

        let (_rendered, tape_screen) = build_tape_screen(
            &plan,
            &history,
            &state,
            &events,
            oscilloscope_core::model::ProcessState::Running,
            now,
            "cof 0.1.0",
            Some(selected),
            true,
        );
        assert_eq!(
            tape_screen.selected.as_ref().map(|s| s.path.as_str()),
            Some(selected)
        );

        let mut model = oscilloscope_core::model::RunModel::new();
        observe_all_events(&mut model, &events);
        let mut rendered = oscilloscope_core::render::build_folded(
            "demo.yml",
            "cof 0.1.0",
            &plan,
            &mut model,
            Some(&state),
            oscilloscope_core::model::ProcessState::Running,
            0.0,
            now,
            &[],
            true,
            &Default::default(),
        );
        crate::history_io::apply_history(
            &history,
            &mut rendered.header,
            Some(&state),
            &model,
            &plan,
            now,
        );
        let flat = oscilloscope_core::model::flatten_state(&state);
        let flow_screen = oscilloscope_core::screens::build_flow(
            &rendered.unfolded_rows,
            &rendered.rows,
            &flat,
            &plan,
            &model,
            &rendered.header,
            Some(&state),
            &[],
            Some(selected),
            &frame_zone(),
            rendered.header.run_end_ts.as_deref(),
            now,
            rendered
                .unfolded_rows
                .first()
                .map(|r| r.path.as_str())
                .unwrap_or_default(),
            oscilloscope_core::rail::build_level_track(
                &rendered.unfolded_rows,
                &flat,
                &plan,
                &rendered.header,
                Some(&state),
                &frame_zone(),
                &model,
                now,
                rendered
                    .unfolded_rows
                    .first()
                    .map(|r| r.path.as_str())
                    .unwrap_or_default(),
            ),
        );
        assert_eq!(
            flow_screen.selected_step.as_ref().map(|s| s.path.as_str()),
            Some(selected)
        );

        let store_screen = oscilloscope_core::data_store::build_data_store(
            &rendered.unfolded_rows,
            &rendered.header,
            &flat,
            &plan,
            &model,
            Some(&state),
            now,
            &Default::default(),
            oscilloscope_core::data_store::StoreView {
                selected: Some(selected),
                ..Default::default()
            },
        );
        assert_eq!(
            store_screen.step.as_ref().map(|s| s.path.as_str()),
            Some(selected)
        );
    }
}

#[cfg(test)]
mod per_run_label_tests {
    use super::per_run_label;

    #[test]
    fn a_short_document_and_name_stay_whole() {
        assert_eq!(
            per_run_label("a.yml", Some("amber-falcon"), 31),
            "a.yml amber-falcon"
        );
    }

    #[test]
    fn a_long_document_gives_way_and_the_name_stays_whole() {
        let label = per_run_label("orchestrations/ticket.v3.yml", Some("amber-falcon"), 31);
        assert!(label.ends_with(" amber-falcon"), "{label}");
        assert!(label.contains('\u{22ef}'), "{label}");
        assert!(label.chars().count() < 31, "{label}");
    }

    #[test]
    fn an_unnamed_run_cuts_its_document() {
        let label = per_run_label("orchestrations/ticket-pipeline.v3.yml", None, 31);
        assert!(
            label.ends_with('\u{22ef}') && label.chars().count() < 31,
            "{label}"
        );
    }

    #[test]
    fn a_cjk_label_is_measured_by_display_width_not_char_count() {
        // 20 CJK characters is 40 display cells (two apiece) but
        // only 20 chars -- a char-counting fit check would wrongly
        // keep this whole at width 31.
        let name = "注".repeat(20);
        let label = per_run_label("a.yml", Some(&name), 31);
        assert!(label.ends_with('\u{22ef}'), "{label}");
        assert!(
            oscilloscope_core::names::display_width(&label) < 31,
            "{label}"
        );
    }
}
