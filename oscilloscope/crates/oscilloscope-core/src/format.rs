//! The one duration formatter and the one token formatter (issue
//! #613): every site that used to format a duration or a token count
//! on its own now calls here instead, so rows, the state pane,
//! details, the header, the log's `end` lines, the ETA, the token
//! bar and the treemap labels can never disagree about how either
//! looks.
//!
//! Also the one place a clock time (`HH:MM:SS`) is ever formatted
//! (issue #613's "clock times"): always through an explicitly passed
//! [`ClockZone`], never the machine's own zone read directly, so a
//! test can pin UTC or a fixed offset and still get byte-identical
//! output on any machine. The binary is the only thing that
//! implements one with the real local zone.

/// `0.4s` / `42.0s` under a minute, `6m12s` under an hour, `2h05m`
/// under a day, `3d04h` beyond that. Each level rounds `secs` itself
/// to its own unit once -- never the already-rounded value from the
/// level below -- so a value never rounds twice on its way to its
/// final shape (`61.46s` -> `1m01s`, not `1m02s`; `3629.5s` ->
/// `1h00m`, not `1h01m`).
pub fn format_duration(secs: f64) -> String {
    let secs = secs.max(0.0);
    // Rounded to the tenth of a second up front, so a value like
    // `59.96` (which rounds to a whole `60.0s`) is decided by that
    // rounded value, not by the unrounded one still being under 60.
    let tenths = (secs * 10.0).round() as u64;
    if tenths < 600 {
        return format!("{}.{}s", tenths / 10, tenths % 10);
    }
    let total_seconds = secs.round() as u64;
    if total_seconds < 3600 {
        let minutes = total_seconds / 60;
        let seconds = total_seconds % 60;
        return format!("{minutes}m{seconds:02}s");
    }
    // Rounded directly from `secs` to whole minutes, not from
    // `total_seconds`: rounding an already-rounded value again is
    // how the hours branch used to round twice.
    let minutes_total = (secs / 60.0).round() as u64;
    if minutes_total < 1440 {
        return format!("{}h{:02}m", minutes_total / 60, minutes_total % 60);
    }
    // Same rule one level up: rounded directly from `secs` to whole
    // hours, not from `minutes_total`.
    let hours_total = (secs / 3600.0).round() as u64;
    format!("{}d{:02}h", hours_total / 24, hours_total % 24)
}

/// A phase's usual time, rounded as a usual figure is: `<1s`, `24s`
/// below a minute, `31m` below an hour, then `1h26m`.
pub fn format_usual_time(secs: f64) -> String {
    let seconds = secs.max(0.0).round() as u64;
    if secs < 1.0 {
        return "<1s".to_string();
    }
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let minutes = (secs / 60.0).round() as u64;
    if minutes < 60 {
        return format!("{minutes}m");
    }
    format!("{}h{:02}m", minutes / 60, minutes % 60)
}

/// A usual time that stands on its own: `~24s`, or `<1s`.
pub fn format_about_usual_time(secs: f64) -> String {
    let text = format_usual_time(secs);
    if text.starts_with('<') {
        return text;
    }
    format!("~{text}")
}

/// The shortest and the longest of some usual times: `14s–20s`, or one
/// figure when both round to the same.
pub fn format_usual_range((shortest_s, longest_s): (f64, f64)) -> String {
    let (shortest, longest) = (format_usual_time(shortest_s), format_usual_time(longest_s));
    if shortest == longest {
        return shortest;
    }
    format!("{shortest}–{longest}")
}

/// The share of a run's tokens from which calls without a price are
/// named beside its cost.
pub const MIN_UNPRICED_SHARE: f64 = 0.01;

/// A run's cost, `$1.91`, or `<$0.01` below a cent. `≥$0.40` while it
/// is only a lower bound, `≥<$0.01` below a cent.
pub fn format_cost(usd: f64, is_lower_bound: bool) -> String {
    let bound = if is_lower_bound { "≥" } else { "" };
    if usd < 0.01 {
        return format!("{bound}<$0.01");
    }
    format!("{bound}${usd:.2}")
}

/// The run's deviation from its usual tokens, `+12%`. One that rounds to
/// zero reads `+0%` from either side.
pub fn format_usual_deviation(pct: f64) -> String {
    let text = format!("{pct:+.0}%");
    if text == "-0%" {
        return "+0%".to_string();
    }
    text
}

/// The share of the run's tokens its cost leaves out, `90% unpriced`:
/// shown from 1%, and never as the whole of a run that has a cost.
pub fn format_unpriced_share(share: f64) -> Option<String> {
    (share >= MIN_UNPRICED_SHARE).then(|| format!("{:.0}% unpriced", (share * 100.0).min(99.0)))
}

/// A Signal chart's own second mark (issue #734): every second
/// shown, never a raw count past a minute -- `0s`/`0.5s` (a decimal
/// only when `secs` itself isn't a whole second, the same as
/// `format_duration` already shows under a minute), `13m33s` from a
/// minute, `1h02m03s` from an hour, with the hour count never
/// padded or rolled into a further day unit the way
/// `format_duration` does. Rounds `secs` to whole seconds once,
/// directly, the same "never round an already-rounded value again"
/// rule `format_duration` follows.
pub fn format_signal_elapsed(secs: f64) -> String {
    let secs = secs.max(0.0);
    let tenths = (secs * 10.0).round() as u64;
    if tenths < 600 {
        return if tenths % 10 == 0 {
            format!("{}s", tenths / 10)
        } else {
            format!("{}.{}s", tenths / 10, tenths % 10)
        };
    }
    format_signal_elapsed_minutes_and_up(secs)
}

/// The Combined Totals' own `Peak … at` (issue #734): the same
/// `MMmSSs`/`HhMMmSSs` text from a minute on, but under a minute it
/// always keeps its own decimal (`3.0s`, `at 0.5s`), the reading
/// Peak has always shown -- unlike the second marks, which drop the
/// decimal on a whole second.
pub fn format_signal_elapsed_with_decimal(secs: f64) -> String {
    let secs = secs.max(0.0);
    let tenths = (secs * 10.0).round() as u64;
    if tenths < 600 {
        return format!("{}.{}s", tenths / 10, tenths % 10);
    }
    format_signal_elapsed_minutes_and_up(secs)
}

/// The minute-and-up tail both of the above share: rounds `secs` to
/// whole seconds once, directly, the same "never round an
/// already-rounded value again" rule `format_duration` follows.
fn format_signal_elapsed_minutes_and_up(secs: f64) -> String {
    let total_seconds = secs.round() as u64;
    if total_seconds < 3600 {
        let minutes = total_seconds / 60;
        let seconds = total_seconds % 60;
        return format!("{minutes}m{seconds:02}s");
    }
    let hours = total_seconds / 3600;
    let minutes = (total_seconds % 3600) / 60;
    let seconds = total_seconds % 60;
    format!("{hours}h{minutes:02}m{seconds:02}s")
}

/// One unit's own value, formatted by the "below 100: one decimal,
/// 100 or more: no decimal" rule -- `None` means the rounded value
/// crossed 1000 in this unit and belongs one unit up instead (a
/// carry the caller resolves by re-formatting at the next scale).
fn format_unit_value(value: f64) -> Option<String> {
    if value < 100.0 {
        let tenths = (value * 10.0).round();
        let rounded = tenths / 10.0;
        if rounded >= 100.0 {
            Some(format!("{rounded:.0}"))
        } else {
            Some(format!("{rounded:.1}"))
        }
    } else {
        let rounded = value.round();
        if rounded >= 1000.0 {
            None
        } else {
            Some(format!("{rounded:.0}"))
        }
    }
}

/// Letters for 1,000-token scaling (issue #715), shared by every
/// count that carries a unit (`kt`/`Mt`/`Gt`/`Tt`, [`format_tokens`])
/// and by the arrows' own unit-less form (`k`/`M`/`G`/`T`,
/// [`format_tokens_arrow`]) -- lower `k` for kilo, as SI has it,
/// upper for the rest.
const TOKEN_SCALE: [(f64, &str); 4] = [(1e12, "T"), (1e9, "G"), (1e6, "M"), (1e3, "k")];

/// The value and scale letter both [`format_tokens`] and
/// [`format_tokens_arrow`] print, so the two can never round or
/// carry differently -- an empty letter means `n` is under 1,000
/// and prints plain.
fn scale_tokens(n: u64) -> (String, &'static str) {
    let value = n as f64;
    for (i, &(scale, letter)) in TOKEN_SCALE.iter().enumerate() {
        if value < scale {
            continue;
        }
        if let Some(formatted) = format_unit_value(value / scale) {
            return (formatted, letter);
        }
        // Carried past this unit's own top -- one unit up from here
        // always exists when this branch can be reached (`i == 0`,
        // `Tt`, which no real token count ever reaches: it would
        // take over a quadrillion tokens).
        let (up_scale, up_letter) = TOKEN_SCALE[i.saturating_sub(1)];
        let up = format_unit_value(value / up_scale)
            .unwrap_or_else(|| format!("{:.0}", value / up_scale));
        return (up, up_letter);
    }
    (n.to_string(), "")
}

/// `369 t`, `18.0 kt`, `142 kt`, `2.1 Mt`, `412 kt`, `1.0 Tt`.
/// Rounding carries into the next unit (999,960 tokens -> `1.0 Mt`,
/// not `1000 kt`).
pub fn format_tokens(n: u64) -> String {
    let (value, letter) = scale_tokens(n);
    if letter.is_empty() {
        format!("{value} t")
    } else {
        format!("{value} {letter}t")
    }
}

/// A size in bytes as the Store shows it: exact below 1,000 (`725 B`),
/// then in steps of 1,000 with one decimal below 100 of its unit
/// (`1.1 kB`, `13.2 kB`, `142 kB`).
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["kB", "MB", "GB", "TB", "PB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64;
    let mut text = String::new();
    for unit in UNITS {
        size /= 1000.0;
        text = if size < 99.95 {
            format!("{size:.1} {unit}")
        } else {
            format!("{size:.0} {unit}")
        };
        if size < 999.5 {
            break;
        }
    }
    text
}

/// `1 pass`, `3 passes` (issue #885: a loop that ran exactly one
/// pass must not read "1 passes" wherever a count of its passes is
/// written out).
pub fn format_pass_count(n: u64) -> String {
    if n == 1 {
        "1 pass".to_string()
    } else {
        format!("{n} passes")
    }
}

/// A Tokens line's own cached-input parenthetical (issue #627/#780):
/// `(24.6 Mt cached)`, right after the sent figure -- `None` for
/// `None` or `Some(0)`, since a line with nothing cached draws
/// exactly as it did before this existed.
pub fn format_cached_suffix(cached_in: Option<u64>) -> Option<String> {
    let n = cached_in.filter(|&n| n > 0)?;
    Some(format!("({} cached)", format_tokens(n)))
}

/// A standalone `Cached` field's own value (issue #627/#780), for a
/// key/value pane that shows it on its own line right under its
/// Tokens field rather than as [`format_cached_suffix`]'s own
/// parenthetical -- `None` for `None` or `Some(0)`, same rule.
pub fn format_cached_value(cached_in: Option<u64>) -> Option<String> {
    cached_in.filter(|&n| n > 0).map(format_tokens)
}

/// The arrows' own unit-less form (issue #715, `design/tui-design.md`
/// §3.5's "Arrows carry no unit"): `212`, `1.2k`, `35.4M`, `1.2G` --
/// the same scale and rounding as [`format_tokens`], just without
/// its trailing ` t`/` kt`/... unit.
pub fn format_tokens_arrow(n: u64) -> String {
    let (value, letter) = scale_tokens(n);
    format!("{value}{letter}")
}

/// `41k`, `200k`, `900` -- the agent block's own compact context
/// figure (issue #703: `ctx 41k`, `/200k`), rounded to the nearest
/// thousand once `n` reaches one; below that, the plain number with
/// no suffix at all, since a context window never runs that small
/// in practice but a count of zero or a few tokens must still read
/// as itself, not as `0k`.
pub fn format_tokens_k(n: u64) -> String {
    if n >= 1000 {
        format!("{}k", (n as f64 / 1000.0).round() as u64)
    } else {
        n.to_string()
    }
}

/// The step, in seconds, between a Signal chart's own second marks
/// (issue #734) -- the smallest of `1, 2, 5, 10, 30, 60, 300, 600,
/// 1800, 3600` wide enough that two consecutive marks' own labels
/// (`format_signal_elapsed`'s own text, at its widest for the
/// farthest mark this row will ever draw) never run into each
/// other at `cols_per_second` columns per second -- tried in
/// increasing order since a finer step always reads better once it
/// fits. `max_elapsed_s` is the farthest mark's own time, not the
/// one about to be drawn: a label only grows wider as the run goes
/// on, so the step has to fit the widest one the row will ever show,
/// not just the current one, or a later, wider label would overlap
/// a step chosen for an earlier, narrower one.
pub fn signal_mark_step_s(cols_per_second: f64, max_elapsed_s: f64) -> u64 {
    let label_len = format_signal_elapsed(max_elapsed_s).chars().count() as f64;
    const CANDIDATES: [u64; 10] = [1, 2, 5, 10, 30, 60, 300, 600, 1800, 3600];
    let cols_per_second = cols_per_second.max(f64::MIN_POSITIVE);
    CANDIDATES
        .into_iter()
        .find(|&step| step as f64 * cols_per_second > label_len)
        .unwrap_or(3600)
}

/// A store's own share of a total, as a percentage (issue #641):
/// `{share:.0}%` alone reads a share under 0.5% back as a plain
/// `0%`, indistinguishable from one that is actually zero -- any
/// share that rounds to zero but is not itself zero reads `<1%`
/// instead.
pub fn format_share_pct(share_pct: f64) -> String {
    if share_pct > 0.0 && share_pct < 1.0 {
        "<1%".to_string()
    } else {
        format!("{share_pct:.0}%")
    }
}

/// A real dotted path, relative to `ancestor_path`, as a " › "-joined
/// breadcrumb (`reviews › iter_1 › review`) -- the Store screen's own
/// table row label (relative to the whole run, issue #695) and the
/// Signal's own step breadcrumb (`screens::signal_breadcrumb`), both
/// built by calling this with a different `ancestor_path` rather than
/// a second, possibly-diverging copy of the stripping rule. `path`
/// unchanged if it doesn't actually start with `ancestor_path` (never
/// expected, since every path this is called with always descends
/// from the tree it was read out of).
pub fn path_breadcrumb_relative_to(path: &str, ancestor_path: &str) -> String {
    let prefix = format!("{ancestor_path}.");
    let relative = path.strip_prefix(prefix.as_str()).unwrap_or(path);
    relative.replace('.', " \u{203a} ")
}

/// Resolves a UTC instant to a local calendar time (DESIGN.md's
/// "clock times" section, issue #613). A per-timestamp method, not a
/// single fixed offset held once, so an implementation backed by the
/// system's real zone (`chrono::Local`) resolves DST correctly for
/// each instant rather than for whenever the zone was read.
pub trait ClockZone {
    fn local(&self, utc: chrono::DateTime<chrono::Utc>) -> chrono::DateTime<chrono::FixedOffset>;
}

impl ClockZone for chrono::FixedOffset {
    fn local(&self, utc: chrono::DateTime<chrono::Utc>) -> chrono::DateTime<chrono::FixedOffset> {
        utc.with_timezone(self)
    }
}

/// `HH:MM:SS`, in `zone`'s own local time, parsed from an RFC-3339
/// timestamp in any source format this crate sees (state's
/// microsecond-plus-offset, or `--events`' millisecond-plus-`Z`).
/// `None` only when `ts` fails to parse at all, which no real source
/// here ever produces.
pub fn format_clock_time(ts: &str, zone: &dyn ClockZone) -> Option<String> {
    let parsed = chrono::DateTime::parse_from_rfc3339(ts).ok()?;
    let utc = parsed.with_timezone(&chrono::Utc);
    Some(zone.local(utc).format("%H:%M:%S").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_usual_deviation_that_rounds_to_zero_has_a_plus() {
        let text: Vec<String> = [-0.6, -0.5, -0.2, -0.0, 0.0, 0.4, 5.8]
            .into_iter()
            .map(format_usual_deviation)
            .collect();
        assert_eq!(text, ["-1%", "+0%", "+0%", "+0%", "+0%", "+0%", "+6%"]);
    }

    #[test]
    fn usual_time_has_no_fraction() {
        let text: Vec<String> = [0.35, 1.0, 17.05, 59.4, 59.6, 1_860.0, 5_160.0]
            .into_iter()
            .map(format_usual_time)
            .collect();
        assert_eq!(text, ["<1s", "1s", "17s", "59s", "1m", "31m", "1h26m"]);
    }

    #[test]
    fn cost_reads_as_dollars_and_cents() {
        assert_eq!(format_cost(1.906, false), "$1.91");
        assert_eq!(format_cost(0.004, false), "<$0.01");
        assert_eq!(format_cost(0.4, true), "≥$0.40");
        assert_eq!(format_cost(0.004, true), "≥<$0.01");
        assert_eq!(format_unpriced_share(0.009), None);
        assert_eq!(format_unpriced_share(0.9).as_deref(), Some("90% unpriced"));
        assert_eq!(
            format_unpriced_share(0.999).as_deref(),
            Some("99% unpriced")
        );
    }

    #[test]
    fn duration_under_a_minute() {
        assert_eq!(format_duration(0.4), "0.4s");
        assert_eq!(format_duration(42.0), "42.0s");
    }

    #[test]
    fn duration_under_an_hour() {
        assert_eq!(format_duration(372.0), "6m12s");
    }

    /// Issue #641: a share that rounds to zero but isn't reads
    /// `<1%`, never a plain `0%` indistinguishable from an actual
    /// zero.
    #[test]
    fn share_pct_marks_a_small_nonzero_share_distinct_from_zero() {
        assert_eq!(format_share_pct(0.4), "<1%");
        assert_eq!(format_share_pct(0.0), "0%");
        assert_eq!(format_share_pct(54.0), "54%");
        assert_eq!(format_share_pct(99.6), "100%");
    }

    #[test]
    fn duration_under_a_day() {
        assert_eq!(format_duration(7500.0), "2h05m");
    }

    #[test]
    fn duration_a_day_or_longer() {
        assert_eq!(format_duration(273_600.0), "3d04h");
    }

    #[test]
    fn duration_carries_seconds_into_minutes() {
        assert_eq!(format_duration(59.96), "1m00s");
        assert_eq!(format_duration(119.7), "2m00s");
        assert_eq!(format_duration(119.4), "1m59s");
        assert_eq!(format_duration(65.0), "1m05s");
    }

    #[test]
    fn duration_carries_minutes_into_hours() {
        assert_eq!(format_duration(3599.6), "1h00m");
    }

    #[test]
    fn duration_rounds_leftover_seconds_into_the_next_minute() {
        // 7170s is 1h59m30s; truncating the leftover 30s would show
        // `1h59m` instead of carrying it into `2h00m`.
        assert_eq!(format_duration(7170.0), "2h00m");
    }

    #[test]
    fn duration_rounds_leftover_minutes_into_a_day() {
        // 86370s is 23h59m30s; rounding the leftover minutes up to a
        // full 24h carries into the next day rather than showing
        // `24h00m`.
        assert_eq!(format_duration(86_370.0), "1d00h");
    }

    #[test]
    fn duration_rounds_only_once() {
        // 61.46 rounds to 61s directly; rounding the tenths (615)
        // again would give 62s and show `1m02s` instead of `1m01s`.
        assert_eq!(format_duration(61.46), "1m01s");
    }

    #[test]
    fn duration_hours_round_only_once() {
        // 3629.5s is 60.49 minutes; rounding seconds to 3630 first
        // and then that to minutes would carry an extra minute and
        // show `1h01m` instead of `1h00m`.
        assert_eq!(format_duration(3629.5), "1h00m");
    }

    #[test]
    fn duration_days_round_only_once() {
        // 91799.5s is 25.4999 hours; rounding seconds or minutes
        // first and then that to hours would carry an extra hour and
        // show `1d02h` instead of `1d01h`.
        assert_eq!(format_duration(91_799.5), "1d01h");
    }

    #[test]
    fn duration_just_under_a_minute() {
        assert_eq!(format_duration(59.94), "59.9s");
    }

    #[test]
    fn duration_carries_hours_into_days() {
        assert_eq!(format_duration(86_399.6), "1d00h");
    }

    #[test]
    fn cached_suffix_reads_none_for_none_or_zero() {
        assert_eq!(format_cached_suffix(None), None);
        assert_eq!(format_cached_suffix(Some(0)), None);
    }

    #[test]
    fn cached_suffix_formats_through_format_tokens() {
        assert_eq!(
            format_cached_suffix(Some(24_600_000)),
            Some("(24.6 Mt cached)".to_string())
        );
    }

    #[test]
    fn cached_value_reads_none_for_none_or_zero() {
        assert_eq!(format_cached_value(None), None);
        assert_eq!(format_cached_value(Some(0)), None);
    }

    #[test]
    fn cached_value_formats_through_format_tokens() {
        assert_eq!(
            format_cached_value(Some(24_600_000)),
            Some("24.6 Mt".to_string())
        );
    }

    #[test]
    fn tokens_below_a_thousand_are_whole() {
        assert_eq!(format_tokens(0), "0 t");
        assert_eq!(format_tokens(369), "369 t");
        assert_eq!(format_tokens(999), "999 t");
    }

    #[test]
    fn tokens_below_a_hundred_of_a_unit_show_one_decimal() {
        assert_eq!(format_tokens(18_000), "18.0 kt");
        assert_eq!(format_tokens(2_100_000), "2.1 Mt");
    }

    #[test]
    fn tokens_a_hundred_or_more_of_a_unit_show_no_decimal() {
        assert_eq!(format_tokens(142_000), "142 kt");
        assert_eq!(format_tokens(412_000), "412 kt");
    }

    #[test]
    fn tokens_carry_into_the_next_unit() {
        assert_eq!(format_tokens(999_960), "1.0 Mt");
        assert_eq!(format_tokens(999_960_000), "1.0 Gt");
    }

    #[test]
    fn tokens_round_up_to_a_whole_unit() {
        assert_eq!(format_tokens(99_950), "100 kt");
    }

    #[test]
    fn tokens_at_a_unit_boundary() {
        assert_eq!(format_tokens(1_000), "1.0 kt");
        assert_eq!(format_tokens(1_000_000), "1.0 Mt");
        assert_eq!(format_tokens(1_000_000_000), "1.0 Gt");
        assert_eq!(format_tokens(1_000_000_000_000), "1.0 Tt");
    }

    #[test]
    fn tokens_scale_into_tt() {
        assert_eq!(format_tokens(2_100_000_000_000), "2.1 Tt");
        assert_eq!(format_tokens(142_000_000_000_000), "142 Tt");
    }

    #[test]
    fn tokens_tt_carries_from_gt() {
        assert_eq!(format_tokens(999_960_000_000), "1.0 Tt");
    }

    /// Issue #715's own arrow examples: no unit at all below 1,000,
    /// then the same scale and rounding as `format_tokens` with a
    /// one-letter suffix and no space.
    #[test]
    fn arrow_tokens_carry_no_unit() {
        assert_eq!(format_tokens_arrow(212), "212");
        assert_eq!(format_tokens_arrow(3), "3");
        assert_eq!(format_tokens_arrow(1_200), "1.2k");
        assert_eq!(format_tokens_arrow(56), "56");
        assert_eq!(format_tokens_arrow(35_400_000), "35.4M");
        assert_eq!(format_tokens_arrow(203_000), "203k");
        assert_eq!(format_tokens_arrow(1_200_000_000), "1.2G");
        assert_eq!(format_tokens_arrow(98_800), "98.8k");
    }

    #[test]
    fn arrow_tokens_carry_into_the_next_unit() {
        assert_eq!(format_tokens_arrow(999_960), "1.0M");
    }

    #[test]
    fn clock_time_in_utc() {
        let utc = chrono::FixedOffset::east_opt(0).unwrap();
        assert_eq!(
            format_clock_time("2026-10-08T11:04:58Z", &utc).unwrap(),
            "11:04:58"
        );
    }

    #[test]
    fn clock_time_at_a_nonzero_offset() {
        let plus_530 = chrono::FixedOffset::east_opt(5 * 3600 + 30 * 60).unwrap();
        assert_eq!(
            format_clock_time("2026-10-08T11:04:58Z", &plus_530).unwrap(),
            "16:34:58"
        );
    }

    #[test]
    fn clock_time_rejects_unparseable_timestamps() {
        let utc = chrono::FixedOffset::east_opt(0).unwrap();
        assert_eq!(format_clock_time("not a timestamp", &utc), None);
    }

    /// Issue #734's own pinned boundaries: `0`, `59`, `59.5`, `60`,
    /// `3599` and `3600` seconds.
    #[test]
    fn signal_elapsed_pinned_boundaries() {
        assert_eq!(format_signal_elapsed(0.0), "0s");
        assert_eq!(format_signal_elapsed(59.0), "59s");
        assert_eq!(format_signal_elapsed(59.5), "59.5s");
        assert_eq!(format_signal_elapsed(60.0), "1m00s");
        assert_eq!(format_signal_elapsed(3599.0), "59m59s");
        assert_eq!(format_signal_elapsed(3600.0), "1h00m00s");
    }

    #[test]
    fn signal_elapsed_keeps_a_decimal_under_a_minute_only_when_fractional() {
        assert_eq!(format_signal_elapsed(0.5), "0.5s");
        assert_eq!(format_signal_elapsed(42.0), "42s");
    }

    #[test]
    fn signal_elapsed_past_an_hour_always_shows_its_own_seconds() {
        assert_eq!(format_signal_elapsed(3723.0), "1h02m03s");
    }

    /// Peak's own reading (#734): a decimal under
    /// a minute even on a whole second, unlike the plain second
    /// marks above -- the same boundaries, `0`, `59`, `59.5`, `60`,
    /// `3599` and `3600` seconds.
    #[test]
    fn signal_elapsed_with_decimal_pinned_boundaries() {
        assert_eq!(format_signal_elapsed_with_decimal(0.0), "0.0s");
        assert_eq!(format_signal_elapsed_with_decimal(59.0), "59.0s");
        assert_eq!(format_signal_elapsed_with_decimal(59.5), "59.5s");
        assert_eq!(format_signal_elapsed_with_decimal(60.0), "1m00s");
        assert_eq!(format_signal_elapsed_with_decimal(3599.0), "59m59s");
        assert_eq!(format_signal_elapsed_with_decimal(3600.0), "1h00m00s");
    }

    /// At the default 100 ms per column (ten columns a second), an
    /// 8-cell label like `1h02m03s` still fits a mark every second
    /// -- the example #734 gives.
    #[test]
    fn signal_mark_step_fits_every_second_at_100ms_per_column() {
        assert_eq!(signal_mark_step_s(10.0, 3723.0), 1);
    }

    /// A one-second-per-column zoom can't fit even a short label
    /// (`16s`) every second, so the step widens to the next
    /// candidate that does.
    #[test]
    fn signal_mark_step_widens_at_a_coarse_zoom() {
        assert_eq!(signal_mark_step_s(1.0, 16.0), 5);
    }

    /// A long elapsed time's own wider label (`100h00m00s`, ten
    /// cells) still resolves to a step that fits it, never panics
    /// or loops forever.
    #[test]
    fn signal_mark_step_widens_further_for_a_very_long_run() {
        assert_eq!(signal_mark_step_s(1.0, 360_000.0), 30);
    }

    /// At 5 s per column (`cols_per_second` under 1, issue #862: the
    /// ticks and the Now label must agree at every zoom step, not
    /// only the sub-second ones), a short label still fits a mark
    /// every step without ever flooring `cols_per_second` to a whole
    /// column.
    #[test]
    fn signal_mark_step_works_below_one_column_per_second() {
        let step = signal_mark_step_s(1.0 / 5.0, 100.0);
        assert!(step >= 5, "{step}");
    }

    /// At 1 min per column, `cols_per_second` is `1/60` -- the step
    /// still resolves (never panics on a value far below 1) and is
    /// wide enough that the label fits at that resolution.
    #[test]
    fn signal_mark_step_works_at_one_minute_per_column() {
        let step = signal_mark_step_s(1.0 / 60.0, 3_600.0);
        assert!(step >= 60, "{step}");
    }
}
