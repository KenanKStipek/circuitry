use super::*;

/// The roles of the built-in themes that have a colour of their own
/// where [`FOLLOWS`] says how it would be made. A theme that starts
/// from one keeps it until the role it follows changes.
const OWN_COLOURS: &[(&str, Role)] = &[
    ("solarized-dark", Role::SelectionBg),
    ("solarized-light", Role::BgInset),
    ("catppuccin-mocha", Role::FgMuted),
    ("catppuccin-mocha", Role::SelectionBg),
    ("catppuccin-mocha", Role::StatusbarFg),
];

fn palette(name: &str) -> &'static Palette {
    builtin().iter().find(|p| p.name == name).unwrap()
}

fn file(name: &str, base: &str, colors: &[(Role, &str)]) -> ThemeFile {
    ThemeFile {
        name: name.to_string(),
        base: base.to_string(),
        colors: colors
            .iter()
            .map(|(role, color)| (*role, Rgb::parse(color).unwrap()))
            .collect(),
    }
}

fn resolved(base: &str, colors: &[(Role, &str)]) -> Palette {
    let file = file("mine", base, colors);
    file.resolve(&[], Path::new("mine.toml")).unwrap()
}

/// The one problem of a file with this text, as osi prints it.
fn problem(text: &str) -> String {
    let path = Path::new("themes/mine.toml");
    ThemeFile::parse(text, path).unwrap_err().to_string()
}

#[test]
fn a_colour_is_written_as_six_hex_digits() {
    assert_eq!(Rgb::parse("#1e1E2e"), Some(Rgb(0x1e, 0x1e, 0x2e)));
    assert_eq!(Rgb(0x0a, 0, 0xff).to_string(), "#0a00ff");
    for text in [
        "1e1e2e",
        "#1e1",
        "#1e1e2e00",
        "#+e1e2e",
        "#1é1e2",
        "red",
        "",
    ] {
        assert_eq!(Rgb::parse(text), None, "{text}");
    }
}

/// Every colour of the ten, as osi has always drawn them.
#[test]
fn the_built_in_themes_have_their_colours() {
    insta::assert_snapshot!(serde_json::to_string_pretty(builtin()).unwrap());
}

#[test]
fn a_theme_is_light_or_dark_by_its_background() {
    let light: Vec<&str> = builtin()
        .iter()
        .filter(|p| !p.dark)
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(
        light,
        ["solarized-light", "gruvbox-light", "catppuccin-latte"]
    );
    assert!(!resolved("nord", &[(Role::Background, "#ffff00")]).dark);
}

/// The tables say how each built-in theme is made: from its main roles
/// alone they give all of its colours, but for [`OWN_COLOURS`].
#[test]
fn the_tables_make_every_built_in_theme_from_its_main_roles() {
    let mut differ = Vec::new();
    for theme in builtin() {
        for role in Role::ALL {
            let Some(follow) = follow(&theme.name, *role) else {
                continue;
            };
            let factor = if theme.dark {
                follow.dark
            } else {
                follow.light
            };
            if theme.color(follow.role).shade(factor) != theme.color(*role) {
                differ.push((theme.name.as_str(), *role));
            }
        }
    }
    let mut expected = OWN_COLOURS.to_vec();
    differ.sort();
    expected.sort();
    assert_eq!(differ, expected);
}

/// A built-in theme written as a file with its main roles only, and
/// read back, is the same theme.
#[test]
fn a_built_in_theme_as_a_file_of_its_main_roles_is_unchanged() {
    for theme in builtin() {
        let main = Role::ALL
            .iter()
            .filter(|role| follow(&theme.name, **role).is_none());
        let copy = ThemeFile {
            name: "copy".to_string(),
            base: theme.name.clone(),
            colors: main.map(|role| (*role, theme.color(*role))).collect(),
        };
        let path = Path::new("copy.toml");
        let read = ThemeFile::parse(&copy.to_toml(), path).unwrap();
        assert_eq!(read, copy);
        let expected = Palette {
            name: "copy".to_string(),
            origin: Origin::File(path.to_path_buf()),
            ..theme.clone()
        };
        assert_eq!(read.resolve(&[], path).unwrap(), expected);
    }
}

#[test]
fn a_role_follows_the_one_the_file_changes() {
    let nord = palette("nord");
    let mine = resolved("nord", &[(Role::AccentPrimary, "#ffb454")]);
    let accent = Rgb(0xff, 0xb4, 0x54);
    for role in [Role::StatusRunning, Role::TokenIn, Role::KeyhintKey] {
        assert_eq!(mine.color(role), accent, "{role:?}");
    }
    assert_eq!(mine.text, nord.text);

    // The header's text is a shade of the text.
    let mine = resolved("nord", &[(Role::Text, "#c8c8c8")]);
    assert_eq!(mine.statusbar_fg, Rgb(182, 182, 182));
    assert_eq!(mine.keyhint_desc, mine.text);
}

#[test]
fn a_role_the_file_names_does_not_follow() {
    let mine = resolved(
        "nord",
        &[
            (Role::AccentPrimary, "#ffb454"),
            (Role::KeyhintKey, "#112233"),
        ],
    );
    assert_eq!(mine.keyhint_key, Rgb(0x11, 0x22, 0x33));
    assert_eq!(mine.status_running, mine.accent_primary);
}

#[test]
fn a_role_follows_what_it_follows_in_the_base() {
    // Dracula's borders are its dim text, not its surface.
    let mine = resolved("dracula", &[(Role::Dim, "#808080")]);
    assert_eq!(mine.border, mine.dim);
    // Its focused border goes by way of the accent, a shade lighter.
    let mine = resolved("dracula", &[(Role::AccentPrimary, "#646464")]);
    assert_eq!(mine.border_focused, Rgb(110, 110, 110));
    assert_eq!(mine.status_info, mine.accent_primary);
}

#[test]
fn a_colour_of_the_bases_own_stays_until_what_it_follows_changes() {
    let mocha = palette("catppuccin-mocha");
    let mine = resolved("catppuccin-mocha", &[(Role::Dim, "#808080")]);
    assert_eq!(mine.statusbar_fg, mocha.statusbar_fg);
    let mine = resolved("catppuccin-mocha", &[(Role::Text, "#c8c8c8")]);
    assert_eq!(mine.statusbar_fg, Rgb(182, 182, 182));
}

#[test]
fn a_light_background_on_a_dark_base_takes_the_light_shades() {
    let mine = resolved("nord", &[(Role::Background, "#c8c8c8")]);
    assert!(!mine.dark);
    assert_eq!(mine.bg_inset, Rgb(192, 192, 192));
}

#[test]
fn a_theme_can_start_from_another_file() {
    let parent = file("parent", "nord", &[(Role::AccentPrimary, "#ffb454")]);
    let child = file("child", "parent", &[(Role::Warning, "#112233")]);
    let others = [parent, child.clone()];
    let theme = child.resolve(&others, Path::new("child.toml")).unwrap();
    assert_eq!(theme.status_running, Rgb(0xff, 0xb4, 0x54));
    assert_eq!(theme.status_failed_handled, Rgb(0x11, 0x22, 0x33));
    assert_eq!(theme.text, palette("nord").text);
}

#[test]
fn a_mistake_is_one_sentence_with_its_line() {
    let cases = [
        (
            "base = \"nord\"\n\n[colors]\ntext = \"#ffffff\"\naccnt = \"#ffffff\"\n",
            "themes/mine.toml:5: there is no role \"accnt\"",
        ),
        (
            "base = \"nord\"\n[colors]\ntext = \"white\"\nfoo = 1\n",
            "themes/mine.toml:3: text needs a colour like \"#1e1e2e\"",
        ),
        (
            "base = \"nord\"\n[colors]\ntext = 7\n",
            "themes/mine.toml:3: text needs a colour like \"#1e1e2e\"",
        ),
        (
            "base = \"nord\"\ncolours = 1\n",
            "themes/mine.toml:2: a theme file has base and [colors], not \"colours\"",
        ),
        (
            "base = 3\n",
            "themes/mine.toml:1: base is the name of a theme, in quotes",
        ),
        (
            "\nbase = \"nord\"\ncolors = \"#ffffff\"\n",
            "themes/mine.toml:3: colors is a table, written [colors]",
        ),
        (
            "[colors]\n",
            "themes/mine.toml: base is missing, the name of the theme to start from",
        ),
    ];
    for (text, expected) in cases {
        assert_eq!(problem(text), expected);
    }
    let broken = problem("base = \"nord\"\n[colors\n");
    assert!(
        broken.starts_with("themes/mine.toml:2: this isn't valid TOML: "),
        "{broken}"
    );
    assert_eq!(broken.lines().count(), 1);
}

#[test]
fn a_bad_file_never_stops_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| std::fs::write(dir.path().join(name), text).unwrap();
    write("good.toml", "base = \"nord\"\n");
    write("child.toml", "base = \"good\"\n");
    write("bad.toml", "base = \"nord\"\nnonsense\n");
    write("lost.toml", "\nbase = \"nowhere\"\n");
    write("loop.toml", "base = \"round\"\n");
    write("round.toml", "base = \"loop\"\n");
    write("Dracula.toml", "base = \"nord\"\n");
    std::fs::write(dir.path().join("latin.toml"), b"base = \"nord\"\n# \xe9\n").unwrap();
    std::fs::create_dir(dir.path().join("folder.toml")).unwrap();
    write(".hidden.toml", "nonsense");
    write("notes.txt", "nonsense");

    let loaded = load_dir(dir.path());
    let names: Vec<&str> = loaded.themes.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["child", "good"]);
    assert_eq!(
        loaded.themes[1].origin,
        Origin::File(dir.path().join("good.toml"))
    );
    let problems: Vec<(String, Option<usize>)> = loaded
        .problems
        .iter()
        .map(|p| {
            let name = p.path.file_name().unwrap().to_str().unwrap();
            (name.to_string(), p.line)
        })
        .collect();
    let expected = [
        ("Dracula.toml", None),
        ("bad.toml", Some(2)),
        ("folder.toml", None),
        ("latin.toml", Some(2)),
        ("loop.toml", Some(1)),
        ("lost.toml", Some(2)),
        ("round.toml", Some(1)),
    ];
    let expected = expected.map(|(name, line)| (name.to_string(), line));
    assert_eq!(problems, expected);
}

#[test]
fn a_folder_that_is_not_there_has_no_themes_and_no_problem() {
    let dir = tempfile::tempdir().unwrap();
    let loaded = load_dir(&dir.path().join("themes"));
    assert!(loaded.themes.is_empty());
    assert!(loaded.problems.is_empty());
}

#[test]
fn a_saved_theme_is_read_back_and_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let themes = dir.path().join("circuitry").join("themes");
    let first = file("mine", "nord", &[(Role::Text, "#ffffff")]);
    let path = save(&themes, &first).unwrap();
    assert_eq!(path, themes.join("mine.toml"));
    let second = file("mine", "nord", &[(Role::Text, "#eeeeee")]);
    save(&themes, &second).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(text, "base = \"nord\"\n\n[colors]\ntext = \"#eeeeee\"\n");
    assert_eq!(ThemeFile::parse(&text, &path), Ok(second));
    // Nothing is left beside it.
    assert_eq!(std::fs::read_dir(&themes).unwrap().count(), 1);
    assert_eq!(load_dir(&themes).themes[0].name, "mine");
}

#[cfg(unix)]
#[test]
fn a_saved_theme_that_is_a_link_stays_one() {
    let dir = tempfile::tempdir().unwrap();
    let kept = dir.path().join("kept.toml");
    std::fs::write(&kept, "base = \"nord\"\n").unwrap();
    let themes = dir.path().join("themes");
    std::fs::create_dir(&themes).unwrap();
    std::os::unix::fs::symlink(&kept, themes.join("mine.toml")).unwrap();
    save(&themes, &file("mine", "dracula", &[])).unwrap();
    assert!(themes.join("mine.toml").is_symlink());
    let text = std::fs::read_to_string(&kept).unwrap();
    assert!(text.starts_with("base = \"dracula\""), "{text}");
}

#[test]
fn a_theme_never_replaces_one_whose_name_differs_in_case_alone() {
    let dir = tempfile::tempdir().unwrap();
    for (first, second) in [("ink", "Ink"), ("Größe", "GRÖßE")] {
        let path = save(dir.path(), &file(first, "nord", &[])).unwrap();
        let problem = save(dir.path(), &file(second, "dracula", &[])).unwrap_err();
        assert!(problem.message.contains(first), "{}", problem.message);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("base = \"nord\""), "{text}");
        // Its own name still replaces it.
        save(dir.path(), &file(first, "nord", &[])).unwrap();
    }
}

#[test]
fn a_name_that_cannot_be_a_theme_file_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let names = [
        "", ".", "..", ".mine", "mine.", "mine ", "a/b", "a\\b", "a:b", "what?", "a\nb", "con",
        "NUL.old", "Com1", "lpt9", "dracula", "Nord", "terminal",
    ];
    for name in names {
        let err = save(dir.path(), &file(name, "nord", &[])).unwrap_err();
        assert_eq!(err.message.lines().count(), 1, "{name:?}");
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    for name in [
        "mine", "my theme", "größe", "nord-2", "console", "com10", "a.b",
    ] {
        save(dir.path(), &file(name, "nord", &[])).unwrap();
    }
}

#[test]
fn a_new_theme_never_replaces_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = create(dir.path(), &file("ink", "nord", &[])).unwrap();
    let again = create(dir.path(), &file("ink", "dracula", &[])).unwrap_err();
    assert_eq!(again.message, "there is a theme \"ink\" already");
    let other = create(dir.path(), &file("Ink", "dracula", &[])).unwrap_err();
    assert!(other.message.contains("tells the two names apart"));
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.starts_with("base = \"nord\""), "{text}");
}

#[test]
fn a_renamed_theme_keeps_what_is_in_its_file() {
    let dir = tempfile::tempdir().unwrap();
    let text = "# mine\nbase = \"nord\"\n";
    std::fs::write(dir.path().join("ink.toml"), text).unwrap();
    std::fs::write(dir.path().join("paper.toml"), "base = \"dracula\"\n").unwrap();
    for (to, sentence) in [
        ("paper", "already"),
        ("Paper", "tells the two names apart"),
        ("nord", "built-in"),
        ("../ink", "every system"),
    ] {
        let problem = rename(dir.path(), "ink", to).unwrap_err();
        assert!(problem.message.contains(sentence), "{}", problem.message);
    }
    assert!(rename(dir.path(), "gone", "found").is_err());
    let path = rename(dir.path(), "ink", "sepia").unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), text);
    rename(dir.path(), "sepia", "Sepia").unwrap();
    let names: Vec<String> = load_dir(dir.path())
        .themes
        .into_iter()
        .map(|p| p.name)
        .collect();
    assert_eq!(names, ["Sepia", "paper"]);
}

/// The README's example is a theme, and its table has every role.
#[test]
fn the_readme_shows_a_theme_file_and_every_role() {
    let readme = include_str!("../../../../README.md");
    let section = readme.split("### Your own themes").nth(1).unwrap();
    let section = section.split("\n### ").next().unwrap();
    let example = section.split("```toml\n").nth(1).unwrap();
    let example = example.split("```").next().unwrap();
    let ink = ThemeFile::parse(example, Path::new("ink.toml")).unwrap();
    assert!(ink.resolve(&[], Path::new("ink.toml")).unwrap().dark);

    let row = |role: &Role| {
        let name = format!("`{}`", role.as_str());
        let mut rows = section.lines().filter(|line| line.starts_with("| `"));
        rows.find(|line| line.contains(&name))
            .unwrap_or_else(|| panic!("{name} isn't in the table"))
    };
    for role in Role::ALL {
        let main = FOLLOWS
            .iter()
            .find(|f| f.0 == *role)
            .map_or(*role, |f| f.1.role);
        let expected = format!("| `{}` |", main.as_str());
        assert!(row(role).starts_with(&expected), "{role:?}");
    }
}
