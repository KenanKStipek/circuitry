//! The ten built-in themes, each from the named project's own
//! published colour specification (cited above each one).

use super::{Origin, Palette, Rgb};

const BLACK: Rgb = Rgb(0, 0, 0);

/// Every built-in theme, in the order osi lists them.
pub(super) fn all() -> Vec<Palette> {
    vec![
        dracula(),
        nord(),
        solarized_dark(),
        solarized_light(),
        gruvbox_dark(),
        gruvbox_light(),
        catppuccin_mocha(),
        catppuccin_latte(),
        tokyo_night(),
        one_dark(),
    ]
}

/// Source: Dracula's own published colour specification
/// (the "Dracula" theme project's palette table — Background,
/// Foreground, Comment, Red, Green, Yellow, Selection). Every
/// value below is that published palette unchanged; none needed
/// a contrast adjustment.
fn dracula() -> Palette {
    let bg = Rgb(0x28, 0x2a, 0x36);
    let text = Rgb(0xf8, 0xf8, 0xf2);
    let dim = Rgb(0x62, 0x72, 0xa4);
    let red = Rgb(0xff, 0x55, 0x55);
    let green = Rgb(0x50, 0xfa, 0x7b);
    let yellow = Rgb(0xf1, 0xfa, 0x8c);
    let purple = Rgb(0xbd, 0x93, 0xf9);
    let cyan = Rgb(0x8b, 0xe9, 0xfd);
    let selection = Rgb(0x44, 0x47, 0x5a);
    let accent = cyan;
    Palette {
        name: "dracula".to_string(),
        origin: Origin::BuiltIn,
        dark: bg.is_dark(),
        background: bg,
        text,
        border: dim,
        border_focused: accent.shade(1.1),
        dim,
        status_pending: dim,
        status_running: accent,
        warning: yellow,
        status_done: green,
        status_failed: red,
        status_failed_handled: yellow,
        status_skipped: dim,
        status_cancelled: red,
        status_aborted: red,
        error: red,
        token_in: accent,
        token_out: green,
        on_accent: BLACK,
        highlight: selection,
        icon_trace_ok: green,
        icon_trace_failed: red,
        icon_trace_cancelled: yellow,
        bg_inset: bg.shade(0.8),
        bg_surface: selection,
        fg_muted: text.shade(0.81),
        accent_primary: accent,
        accent_secondary: purple,
        selection_bg: selection.shade(1.15),
        selection_fg: text,
        status_info: accent,
        statusbar_bg: bg.shade(0.8),
        statusbar_fg: text.shade(0.91),
        keyhint_key: accent,
        keyhint_desc: text,
    }
}

/// Source: the Nord theme's own published palette (nord0-nord15:
/// Polar Night, Snow Storm, Frost and Aurora). `status_failed`,
/// `dim` and `status_cancelled` are adjusted from nord11/nord3/
/// nord15 to clear this crate's own contrast floor against nord0
/// (osi's own `theme::tests::every_named_theme_clears_its_own_contrast_
/// floor`); every other value is the published palette unchanged.
fn nord() -> Palette {
    let bg = Rgb(0x2e, 0x34, 0x40);
    let text = Rgb(0xd8, 0xde, 0xe9);
    let dim = Rgb(0x6f, 0x7d, 0x98); // adjusted from nord3 #4c566a
    let red = Rgb(0xcf, 0x88, 0x8f); // adjusted from nord11 #bf616a
    let green = Rgb(0xa3, 0xbe, 0x8c);
    let yellow = Rgb(0xeb, 0xcb, 0x8b);
    let purple = Rgb(0xb7, 0x90, 0xaf); // adjusted from nord15 #b48ead
    let cyan = Rgb(0x88, 0xc0, 0xd0);
    let blue = Rgb(0x81, 0xa1, 0xc1); // nord9
    let border = Rgb(0x43, 0x4c, 0x5e);
    Palette {
        name: "nord".to_string(),
        origin: Origin::BuiltIn,
        dark: bg.is_dark(),
        background: bg,
        text,
        border,
        border_focused: cyan,
        dim,
        status_pending: dim,
        status_running: blue,
        warning: yellow,
        status_done: green,
        status_failed: red,
        status_failed_handled: yellow,
        status_skipped: dim,
        status_cancelled: red,
        status_aborted: red,
        error: red,
        token_in: blue,
        token_out: green,
        on_accent: BLACK,
        highlight: border,
        icon_trace_ok: green,
        icon_trace_failed: red,
        icon_trace_cancelled: yellow,
        bg_inset: bg.shade(0.8),
        bg_surface: border,
        fg_muted: text.shade(0.81),
        accent_primary: blue,
        accent_secondary: purple,
        selection_bg: border.shade(1.15),
        selection_fg: text,
        status_info: cyan,
        statusbar_bg: bg.shade(0.8),
        statusbar_fg: text.shade(0.91),
        keyhint_key: blue,
        keyhint_desc: text,
    }
}

/// Source: the Solarized specification's dark variant (base03
/// background, base0 default text, the accent column). `text`,
/// `red`, `violet` and the highlight tint are adjusted to clear
/// this crate's own contrast floor against base03; every other
/// value is the published palette unchanged.
fn solarized_dark() -> Palette {
    let bg = Rgb(0x00, 0x2b, 0x36); // base03
    let text = Rgb(0x83, 0x94, 0x96); // base0, already clears 4.5:1
    let dim = Rgb(0x5c, 0x74, 0x7b); // adjusted from base01 #586e75
    let red = Rgb(0xe4, 0x64, 0x62); // adjusted from #dc322f
    let green = Rgb(0x85, 0x99, 0x00);
    let yellow = Rgb(0xb5, 0x89, 0x00);
    let violet = Rgb(0x7e, 0x84, 0xe5); // adjusted from #6c71c4
    let cyan = Rgb(0x2a, 0xa1, 0x98);
    let blue = Rgb(0x45, 0x9c, 0xd6); // adjusted from #268bd2
    let highlight = Rgb(0x06, 0x2f, 0x3a); // adjusted from base02 #073642
    Palette {
        name: "solarized-dark".to_string(),
        origin: Origin::BuiltIn,
        dark: bg.is_dark(),
        background: bg,
        text,
        border: highlight,
        border_focused: cyan,
        dim,
        status_pending: dim,
        status_running: blue,
        warning: yellow,
        status_done: green,
        status_failed: red,
        status_failed_handled: yellow,
        status_skipped: dim,
        status_cancelled: red,
        status_aborted: red,
        error: red,
        token_in: blue,
        token_out: green,
        on_accent: BLACK,
        highlight,
        icon_trace_ok: green,
        icon_trace_failed: red,
        icon_trace_cancelled: yellow,
        bg_inset: bg.shade(0.8),
        bg_surface: highlight,
        fg_muted: text.shade(0.81),
        accent_primary: blue,
        accent_secondary: violet,
        selection_bg: highlight.shade(1.5),
        selection_fg: text,
        status_info: cyan,
        statusbar_bg: bg.shade(0.8),
        statusbar_fg: text.shade(0.91),
        keyhint_key: blue,
        keyhint_desc: text,
    }
}

/// Source: the Solarized specification's light variant (base3
/// background, base00 default text). `text`, `red`, `green`,
/// `yellow`, `dim`, `violet` and the highlight tint are adjusted
/// to clear this crate's own contrast floor against base3 —
/// Solarized's own accent column is tuned to read against *both*
/// variants at once, which this crate's floor is stricter than.
fn solarized_light() -> Palette {
    let bg = Rgb(0xfd, 0xf6, 0xe3); // base3
    let text = Rgb(0x60, 0x74, 0x7c); // adjusted from base00 #657b83
    let dim = Rgb(0x82, 0x92, 0x92); // adjusted from base1 #93a1a1
    let red = Rgb(0xda, 0x29, 0x25); // adjusted from #dc322f
    let green = Rgb(0x69, 0x78, 0x00); // adjusted from #859900
    let yellow = Rgb(0x8f, 0x6c, 0x00); // adjusted from #b58900
    let violet = Rgb(0x65, 0x6a, 0xb7); // adjusted from #6c71c4
    let cyan = Rgb(0x2a, 0xa1, 0x98);
    let blue = Rgb(0x1f, 0x74, 0xb2); // adjusted from #268bd2
    let highlight = Rgb(0xf8, 0xf6, 0xee); // adjusted from base2 #eee8d5
    Palette {
        name: "solarized-light".to_string(),
        origin: Origin::BuiltIn,
        dark: bg.is_dark(),
        background: bg,
        text,
        border: highlight,
        border_focused: cyan,
        dim,
        status_pending: dim,
        status_running: blue,
        warning: yellow,
        status_done: green,
        status_failed: red,
        status_failed_handled: yellow,
        status_skipped: dim,
        status_cancelled: red,
        status_aborted: red,
        error: red,
        token_in: blue,
        token_out: green,
        on_accent: BLACK,
        highlight,
        icon_trace_ok: green,
        icon_trace_failed: red,
        icon_trace_cancelled: yellow,
        // `bg.shade(0.96)` read 4.16:1 against `text`, below
        // this crate's own 4.5 floor (#730): darkening a light
        // theme's own near-white background pulls it *toward*
        // `text`'s own luminance, lowering the contrast between
        // them rather than raising it. Lightening clears the
        // floor instead, but only barely at a small factor (1.02
        // reads 4.72:1 and differs from `bg` by at most 5 per
        // channel, close enough to read as the same fill) --
        // white itself both clears the floor by more (4.90:1)
        // and reads as a plainly different area from `bg`'s own
        // cream (differing by up to 28 per channel), while
        // staying distinct from `bg_surface` too.
        bg_inset: Rgb(0xff, 0xff, 0xff),
        bg_surface: highlight,
        fg_muted: text.shade(1.19),
        accent_primary: blue,
        accent_secondary: violet,
        selection_bg: highlight.shade(0.9),
        selection_fg: text,
        status_info: cyan,
        statusbar_bg: bg.shade(0.96),
        statusbar_fg: text.shade(1.09),
        keyhint_key: blue,
        keyhint_desc: text,
    }
}

/// Source: the Gruvbox specification's dark/hard variant (bg0,
/// fg, and the bright accent column). `status_failed` is
/// adjusted from the bright red to clear this crate's own
/// contrast floor against bg0; every other value is the
/// published palette unchanged.
fn gruvbox_dark() -> Palette {
    let bg = Rgb(0x28, 0x28, 0x28);
    let text = Rgb(0xeb, 0xdb, 0xb2);
    let dim = Rgb(0x92, 0x83, 0x74);
    let red = Rgb(0xfb, 0x53, 0x3f); // adjusted from bright red #fb4934
    let green = Rgb(0xb8, 0xbb, 0x26);
    let yellow = Rgb(0xfa, 0xbd, 0x2f);
    let purple = Rgb(0xd3, 0x86, 0x9b);
    let aqua = Rgb(0x8e, 0xc0, 0x7c);
    let blue = Rgb(0x83, 0xa5, 0x98); // bright blue
    let border = Rgb(0x3c, 0x38, 0x36);
    Palette {
        name: "gruvbox-dark".to_string(),
        origin: Origin::BuiltIn,
        dark: bg.is_dark(),
        background: bg,
        text,
        border,
        border_focused: aqua,
        dim,
        status_pending: dim,
        status_running: blue,
        warning: yellow,
        status_done: green,
        status_failed: red,
        status_failed_handled: yellow,
        status_skipped: dim,
        status_cancelled: red,
        status_aborted: red,
        error: red,
        token_in: blue,
        token_out: green,
        on_accent: BLACK,
        highlight: border,
        icon_trace_ok: green,
        icon_trace_failed: red,
        icon_trace_cancelled: yellow,
        bg_inset: bg.shade(0.8),
        bg_surface: border,
        fg_muted: text.shade(0.81),
        accent_primary: blue,
        accent_secondary: purple,
        selection_bg: border.shade(1.15),
        selection_fg: text,
        status_info: aqua,
        statusbar_bg: bg.shade(0.8),
        statusbar_fg: text.shade(0.91),
        keyhint_key: blue,
        keyhint_desc: text,
    }
}

/// Source: the Gruvbox specification's light/hard variant (bg0,
/// fg, and the neutral accent column — the light variant's own
/// *faint* column is for UI chrome, not text, so the table's
/// neutral column is the right comparison). `status_done`,
/// `status_running` and `status_cancelled` are adjusted to clear
/// this crate's own contrast floor against bg0; every other
/// value is the published palette unchanged.
fn gruvbox_light() -> Palette {
    let bg = Rgb(0xfb, 0xf1, 0xc7);
    let text = Rgb(0x3c, 0x38, 0x36);
    let dim = Rgb(0x7c, 0x6f, 0x64);
    let red = Rgb(0x9d, 0x00, 0x06);
    let green = Rgb(0x75, 0x70, 0x0e); // adjusted from #79740e
    let yellow = Rgb(0x97, 0x63, 0x11); // adjusted from #b57614
    let purple = Rgb(0x9d, 0x57, 0x77); // adjusted from #b16286
    let aqua = Rgb(0x42, 0x7b, 0x58);
    let blue = Rgb(0x07, 0x66, 0x78);
    let border = Rgb(0xeb, 0xdb, 0xb2);
    Palette {
        name: "gruvbox-light".to_string(),
        origin: Origin::BuiltIn,
        dark: bg.is_dark(),
        background: bg,
        text,
        border,
        border_focused: aqua,
        dim,
        status_pending: dim,
        status_running: blue,
        warning: yellow,
        status_done: green,
        status_failed: red,
        status_failed_handled: yellow,
        status_skipped: dim,
        status_cancelled: red,
        status_aborted: red,
        error: red,
        token_in: blue,
        token_out: green,
        on_accent: BLACK,
        highlight: border,
        icon_trace_ok: green,
        icon_trace_failed: red,
        icon_trace_cancelled: yellow,
        bg_inset: bg.shade(0.96),
        bg_surface: border,
        fg_muted: text.shade(1.19),
        accent_primary: blue,
        accent_secondary: purple,
        selection_bg: border.shade(0.9),
        selection_fg: text,
        status_info: aqua,
        statusbar_bg: bg.shade(0.96),
        statusbar_fg: text.shade(1.09),
        keyhint_key: blue,
        keyhint_desc: text,
    }
}

/// Source: the Catppuccin Mocha specification's own palette
/// table (base, text, subtext0, red, green, yellow, mauve, teal,
/// surface0). Every value below is that published palette
/// unchanged; none needed a contrast adjustment.
fn catppuccin_mocha() -> Palette {
    let bg = Rgb(0x1e, 0x1e, 0x2e);
    let text = Rgb(0xcd, 0xd6, 0xf4);
    let dim = Rgb(0xa6, 0xad, 0xc8);
    let red = Rgb(0xf3, 0x8b, 0xa8);
    let green = Rgb(0xa6, 0xe3, 0xa1);
    let yellow = Rgb(0xf9, 0xe2, 0xaf);
    let mauve = Rgb(0xcb, 0xa6, 0xf7);
    let teal = Rgb(0x94, 0xe2, 0xd5);
    let surface0 = Rgb(0x31, 0x32, 0x44);
    // osi design v1 (`design/theme-catppuccin-mocha.rs`, issue
    // #678): the generated reference pins every value below that
    // differs from the palette comment above -- `border`/
    // `border_focused`/`on_accent`/`dim`/`token_in`/`token_out`
    // all take the design's own BORDER_DEFAULT/BORDER_FOCUS/
    // FG_ON_ACCENT/FG_FAINT/ACCENT_PRIMARY/STATUS_SUCCESS values,
    // not Mocha's old ones -- `theme::tests::mocha_matches_the_
    // design_reference` checks every field here against that
    // file directly.
    let border_default = Rgb(0x6c, 0x70, 0x86);
    let border_focus = Rgb(0xb4, 0xbe, 0xfe);
    let fg_faint = Rgb(0x7f, 0x84, 0x9c);
    let accent_primary = Rgb(0x89, 0xb4, 0xfa);
    Palette {
        name: "catppuccin-mocha".to_string(),
        origin: Origin::BuiltIn,
        dark: bg.is_dark(),
        background: bg,
        text,
        border: border_default,
        border_focused: border_focus,
        dim: fg_faint,
        status_pending: fg_faint,
        status_running: accent_primary,
        warning: yellow,
        status_done: green,
        status_failed: red,
        status_failed_handled: yellow,
        status_skipped: fg_faint,
        status_cancelled: red,
        status_aborted: red,
        error: red,
        token_in: accent_primary,
        token_out: green,
        on_accent: bg,
        highlight: surface0,
        icon_trace_ok: green,
        icon_trace_failed: red,
        icon_trace_cancelled: yellow,
        bg_inset: Rgb(0x18, 0x18, 0x25),
        bg_surface: surface0,
        fg_muted: dim,
        accent_primary,
        accent_secondary: mauve,
        selection_bg: Rgb(0x3b, 0x3d, 0x4f),
        selection_fg: text,
        status_info: teal,
        statusbar_bg: Rgb(0x18, 0x18, 0x25),
        statusbar_fg: Rgb(0xba, 0xc2, 0xde),
        keyhint_key: accent_primary,
        keyhint_desc: text,
    }
}

/// Source: the Catppuccin Latte specification's own palette
/// table (base, text, subtext0, red, green, yellow, mauve,
/// surface0). `status_done` and `status_running` are adjusted to
/// clear this crate's own contrast floor against base; every
/// other value is the published palette unchanged.
fn catppuccin_latte() -> Palette {
    let bg = Rgb(0xef, 0xf1, 0xf5);
    let text = Rgb(0x4c, 0x4f, 0x69);
    let dim = Rgb(0x6c, 0x6f, 0x85);
    let red = Rgb(0xd2, 0x0f, 0x39);
    let green = Rgb(0x32, 0x7d, 0x22); // adjusted from #40a02b
    let yellow = Rgb(0x99, 0x62, 0x13); // adjusted from #df8e1b
    let mauve = Rgb(0x88, 0x39, 0xef);
    let blue = Rgb(0x1a, 0x56, 0xcf); // adjusted from #1e66f5
    let surface0 = Rgb(0xcc, 0xd0, 0xda);
    Palette {
        name: "catppuccin-latte".to_string(),
        origin: Origin::BuiltIn,
        dark: bg.is_dark(),
        background: bg,
        text,
        border: surface0,
        border_focused: mauve,
        dim,
        status_pending: dim,
        status_running: blue,
        warning: yellow,
        status_done: green,
        status_failed: red,
        status_failed_handled: yellow,
        status_skipped: dim,
        status_cancelled: red,
        status_aborted: red,
        error: red,
        token_in: blue,
        token_out: green,
        on_accent: BLACK,
        highlight: surface0,
        icon_trace_ok: green,
        icon_trace_failed: red,
        icon_trace_cancelled: yellow,
        bg_inset: bg.shade(0.96),
        bg_surface: surface0,
        fg_muted: text.shade(1.19),
        accent_primary: blue,
        accent_secondary: mauve,
        selection_bg: surface0.shade(0.9),
        selection_fg: text,
        status_info: Rgb(0x17, 0x92, 0x8c),
        statusbar_bg: bg.shade(0.96),
        statusbar_fg: text.shade(1.09),
        keyhint_key: blue,
        keyhint_desc: text,
    }
}

/// Source: the Tokyo Night specification's own palette table
/// (bg, fg, comment, red, green, yellow, magenta, cyan). `dim` is
/// adjusted to clear this crate's own contrast floor against bg;
/// every other value is the published palette unchanged.
fn tokyo_night() -> Palette {
    let bg = Rgb(0x1a, 0x1b, 0x26);
    let text = Rgb(0xc0, 0xca, 0xf5);
    let dim = Rgb(0x5b, 0x65, 0x91); // adjusted from #565f89
    let red = Rgb(0xf7, 0x76, 0x8e);
    let green = Rgb(0x9e, 0xce, 0x6a);
    let yellow = Rgb(0xe0, 0xaf, 0x68);
    let magenta = Rgb(0xbb, 0x9a, 0xf7);
    let cyan = Rgb(0x7d, 0xcf, 0xff);
    let blue = Rgb(0x7a, 0xa2, 0xf7);
    let border = Rgb(0x29, 0x2e, 0x42);
    Palette {
        name: "tokyo-night".to_string(),
        origin: Origin::BuiltIn,
        dark: bg.is_dark(),
        background: bg,
        text,
        border,
        border_focused: cyan,
        dim,
        status_pending: dim,
        status_running: blue,
        warning: yellow,
        status_done: green,
        status_failed: red,
        status_failed_handled: yellow,
        status_skipped: dim,
        status_cancelled: red,
        status_aborted: red,
        error: red,
        token_in: blue,
        token_out: green,
        on_accent: BLACK,
        highlight: border,
        icon_trace_ok: green,
        icon_trace_failed: red,
        icon_trace_cancelled: yellow,
        bg_inset: bg.shade(0.8),
        bg_surface: border,
        fg_muted: text.shade(0.81),
        accent_primary: blue,
        accent_secondary: magenta,
        selection_bg: border.shade(1.15),
        selection_fg: text,
        status_info: cyan,
        statusbar_bg: bg.shade(0.8),
        statusbar_fg: text.shade(0.91),
        keyhint_key: blue,
        keyhint_desc: text,
    }
}

/// Source: the One Dark (Atom) specification's own palette table
/// (bg, fg, gray/comment, red, green, yellow, purple, cyan).
/// `dim` and `status_failed` are adjusted to clear this crate's
/// own contrast floor against bg; every other value is the
/// published palette unchanged.
fn one_dark() -> Palette {
    let bg = Rgb(0x28, 0x2c, 0x34);
    let text = Rgb(0xab, 0xb2, 0xbf);
    let dim = Rgb(0x6c, 0x75, 0x84); // adjusted from #5c6370
    let red = Rgb(0xe1, 0x70, 0x78); // adjusted from #e06c75
    let green = Rgb(0x98, 0xc3, 0x79);
    let yellow = Rgb(0xe5, 0xc0, 0x7b);
    let purple = Rgb(0xc6, 0x78, 0xdd);
    let cyan = Rgb(0x56, 0xb6, 0xc2);
    let blue = Rgb(0x61, 0xaf, 0xef);
    let border = Rgb(0x3b, 0x40, 0x48);
    Palette {
        name: "one-dark".to_string(),
        origin: Origin::BuiltIn,
        dark: bg.is_dark(),
        background: bg,
        text,
        border,
        border_focused: cyan,
        dim,
        status_pending: dim,
        status_running: blue,
        warning: yellow,
        status_done: green,
        status_failed: red,
        status_failed_handled: yellow,
        status_skipped: dim,
        status_cancelled: red,
        status_aborted: red,
        error: red,
        token_in: blue,
        token_out: green,
        on_accent: BLACK,
        highlight: border,
        icon_trace_ok: green,
        icon_trace_failed: red,
        icon_trace_cancelled: yellow,
        bg_inset: bg.shade(0.8),
        bg_surface: border,
        fg_muted: text.shade(0.81),
        accent_primary: blue,
        accent_secondary: purple,
        selection_bg: border.shade(1.15),
        selection_fg: text,
        status_info: cyan,
        statusbar_bg: bg.shade(0.8),
        statusbar_fg: text.shade(0.91),
        keyhint_key: blue,
        keyhint_desc: text,
    }
}
