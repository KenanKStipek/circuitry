//! What a document from a library names by a path: which of it is its own, what
//! it may read, and the digest that a yes to it is recorded under. The digest
//! has to be the same on every system, or a yes would not be one elsewhere.

use electricity_compiler::library::approval_for;
use electricity_compiler::use_children::find_file;
use electricity_compiler::{CheckOptions, InspectOptions, check_report, inspect, load_document};
use electricity_platform::paths::canonical;
use electricity_value::Value;
use std::fs;
use std::path::{Path, PathBuf};

/// A library cache with one document in it, and the config that says where.
struct Library {
    root: PathBuf,
    runtime: Value,
}

impl Library {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("e-library-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("cache/hub/abc/sub")).unwrap();
        let root = canonical(&root).unwrap();
        let cache = Value::from(root.join("cache").to_str().unwrap()).py_str();
        let cache =
            electricity_json::dumps(&Value::Str(cache), electricity_json::WriteMode::COMPACT);
        let runtime = electricity_json::loads(&format!(
            r#"{{"library": {{"sources": [
                {{"type": "github", "repo": "o/hub", "name": "hub", "cache_dir": {}}}
            ]}}}}"#,
            cache.unwrap()
        ));
        let library = Library {
            root,
            runtime: runtime.unwrap(),
        };
        library.write("index.json", r#"{"sha": "abc"}"#, "cache/hub");
        library
    }

    fn write(&self, name: &str, text: &str, folder: &str) -> PathBuf {
        let path = self.root.join(folder).join(name);
        fs::write(&path, text).unwrap();
        path
    }

    /// The document's file.
    fn document(&self, text: &str) -> PathBuf {
        self.write("doc.yml", text, "cache/hub/abc")
    }

    fn digest(&self, path: &Path) -> String {
        let document = load_document(path).unwrap();
        approval_for(path, &document, Some(&self.runtime))
            .unwrap()
            .digest
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn a_consent_digest_is_the_same_on_every_system() {
    let library = Library::new("digest");
    let part = "effects:\n  - {type: prompt, name: q, template: {file: ../ask.md}}\n";
    library.write("part.yml", part, "cache/hub/abc/sub");
    library.write("ask.md", "What is it?\n", "cache/hub/abc");
    let path = library.document("effects:\n  - {type: use, name: a, path: sub/part.yml}\n");
    assert_eq!(
        library.digest(&path),
        "46a85490d5ce81c30a966c6953f5f7d5a3f6039e9ae6dd4794b8a5dfb376f4d9"
    );
}

/// A Unix finds nothing by `gone/..` without a folder `gone`. Windows, and
/// Python there, take both off the name before they look. A yes covers the files
/// that a run opens on the system that it is on.
#[test]
fn a_yes_covers_a_file_named_through_a_missing_folder_where_a_run_opens_it() {
    let library = Library::new("missing-folder");
    let part = library.write("part.yml", "effects: []\n", "cache/hub/abc");
    let part = canonical(&part).unwrap();
    let path = library.document("effects:\n  - {type: use, name: a, path: gone/../part.yml}\n");
    let folder = path.parent();
    let opened = find_file("gone/../part.yml", folder, folder);
    assert_eq!(opened.is_some(), cfg!(windows));
    let document = load_document(&path).unwrap();
    let approval = approval_for(&path, &document, Some(&library.runtime)).unwrap();
    let covered = approval.files.contains_key(part.to_str().unwrap());
    assert_eq!(covered, opened.is_some(), "{:?}", approval.files);
}

/// Not in the project that a config file somewhere above the cache makes.
#[test]
fn a_check_reads_only_files_that_came_with_a_cached_document() {
    let library = Library::new("check");
    library.write("circuitry.config.json", "{}", "");
    library.write("ask.md", "What is it?\n", "cache/hub/abc");
    library.write("ask.md", "What is it?\n", "");
    let errors = |file: &str| {
        let text = format!("effects:\n  - {{type: prompt, name: q, template: {{file: {file}}}}}\n");
        let path = library.document(&text);
        let found = inspect(
            &text,
            &InspectOptions {
                path: Some(path.clone()),
                read_files: true,
                config_runtime: Some(library.runtime.clone()),
                ..InspectOptions::default()
            },
        );
        let found: Vec<_> = found.problems.into_iter().map(|it| it.message).collect();
        let options = CheckOptions {
            config_runtime: Some(library.runtime.clone()),
            ..CheckOptions::default()
        };
        assert_eq!(check_report(&path, &options).errors, found);
        found
    };
    assert_eq!(errors("ask.md"), [""; 0]);
    let refused = errors("../../../ask.md");
    assert_eq!(refused.len(), 1);
    assert!(refused[0].contains("outside"), "{refused:?}");
}

#[cfg(windows)]
mod on_windows {
    use super::*;
    use electricity_compiler::compile::compile_document;
    use electricity_compiler::library::is_cached;
    use electricity_compiler::use_children::own_file;
    use electricity_compiler::{DocumentOrigin, prompt_files};
    use electricity_platform::test_support::junction;

    /// Names of a file that is there, or can be, and that the system would
    /// read as something else, or that lie elsewhere.
    fn names_that_are_refused(library: &Library) -> Vec<String> {
        let there = library.root.join("cache/hub/abc/part.yml");
        let there = there.to_str().unwrap().replace('/', "\\");
        let on_drive = &there[2..];
        let secret = library.root.join("secret.yml");
        let secret = secret.to_str().unwrap()[2..].replace('/', "\\");
        [
            "part.yml:stream",
            "part.yml::$DATA",
            "part.yml.",
            "part.yml ",
            r"sub.\..\part.yml",
            "NUL",
            "nul.yml",
            "COM1",
            r"\\.\pipe\part.yml",
            r"..\..\..\..\secret.yml",
            r"../..\../..\secret.yml",
            r"out\secret.yml",
            r"out\..\part.yml",
            r"..\gone\..\abc\part.yml",
        ]
        .map(String::from)
        .into_iter()
        .chain([
            format!(r"\\localhost\{}${on_drive}", &there[..1]),
            format!(r"//localhost/{}${on_drive}", &there[..1]),
            format!(r"\\?\UNC\localhost\{}${on_drive}", &there[..1]),
            format!(r"\\?\GLOBALROOT{on_drive}"),
            // Through the library that is a part of the program, and out again.
            format!(r"\(circuitry)\..{secret}"),
            format!(r"/(circuitry)/curation/../..{secret}"),
            format!(r"\(circuitry)\curation\learn\..\..\..{secret}"),
        ])
        .collect()
    }

    fn library_with_files(tag: &str) -> Library {
        let library = Library::new(tag);
        library.write("part.yml", "effects: []\n", "cache/hub/abc");
        library.write("secret.yml", "effects: []\n", "");
        junction(&library.root, &library.root.join("cache/hub/abc/out"));
        library
    }

    #[test]
    fn only_a_file_that_came_along_is_the_librarys_own() {
        let library = library_with_files("own");
        let folder = library.root.join(r"cache\hub\abc");
        let own = |name: &str| own_file(name, Some(&folder), Some(&folder));
        for name in ["part.yml", r".\sub\..\part.yml", "sub/../PART.YML"] {
            assert!(own(name).is_some(), "{name}");
        }
        for name in names_that_are_refused(&library) {
            assert_eq!(own(&name), None, "{name}");
        }
    }

    /// Whoever's document it is, as `cof` has it.
    #[test]
    fn a_name_with_a_drive_only_is_looked_for_beside_the_document() {
        let library = library_with_files("drive");
        let folder = library.root.join(r"cache\hub\abc");
        let name = format!("{}part.yml", &folder.to_str().unwrap()[..2]);
        for came_in in [None, Some(folder.as_path())] {
            let found = find_file(&name, Some(&folder), came_in);
            assert_eq!(found, Some(folder.join("part.yml")), "{name}");
        }
    }

    #[test]
    fn a_prompt_is_read_from_the_librarys_own_folder_only() {
        let library = library_with_files("prompt");
        let folder = library.root.join(r"cache\hub\abc");
        let origin = DocumentOrigin::LimitedFile {
            document_dir: folder.clone(),
            confinement_root: folder.clone(),
        };
        let read = |name: &str| {
            let name = Value::from(name).py_repr();
            let text = format!(
                "effects:\n  - type: prompt\n    name: q\n    template: {{file: {}}}\n",
                match name.contains('"') {
                    true => name,
                    false => name.replace("\\\\", "\\"),
                }
            );
            compile_document(&electricity_yaml::load_yaml(&text).unwrap(), &origin)
        };
        read("part.yml").unwrap();
        read(r"sub\..\part.yml").unwrap();
        for name in names_that_are_refused(&library) {
            // (Through a link and back, or past what isn't there, it would be the
            // library's own file: that is read by its name alone here.)
            if name.starts_with("out\\..") || name.starts_with(r"..\gone") {
                continue;
            }
            assert!(read(&name).is_err(), "{name}");
        }
        let root = folder.to_str().unwrap();
        for name in [root[2..].to_string(), format!("{}part.yml", &root[..2])] {
            let refused = read(&name).unwrap_err().0;
            assert!(refused.contains("must be a relative path"), "{refused}");
        }
    }

    #[test]
    fn a_file_named_by_a_run_stays_inside_within() {
        let library = library_with_files("within");
        let folder = library.root.join(r"cache\hub\abc");
        let within = folder.to_str().unwrap().to_string();
        let source = electricity_bytecode::DispatchFile {
            path_from: "input.path".to_string(),
            within: Some(within.clone()),
            within_from: None,
            confine_to: Some(within.clone()),
        };
        let read = |name: &str| {
            let name = Value::from(name);
            prompt_files::read_dispatch_file(&source, Some(&name), None, "template", "x")
        };
        for name in [
            "part.yml".to_string(),
            format!(r"{within}\PART.yml"),
            within.replace('\\', "/") + "/part.yml",
            format!(r"\\?\{within}\part.yml"),
        ] {
            assert_eq!(read(&name).unwrap().text, "effects: []\n", "{name}");
        }
        for name in names_that_are_refused(&library) {
            if name.starts_with("out\\..") || name.starts_with(r"..\gone") {
                continue;
            }
            assert!(read(&name).is_err(), "{name}");
        }
    }

    /// By whatever name it is run, a document in the cache is a library's.
    #[test]
    fn a_cached_document_is_one_by_every_name() {
        let library = library_with_files("cached");
        let path = library.document("effects: []\n");
        let text = path.to_str().unwrap().replace('/', "\\");
        junction(path.parent().unwrap(), &library.root.join("link"));
        let cached = |path: &str| is_cached(Path::new(path), Some(&library.runtime));
        for name in [
            text.clone(),
            text.to_uppercase(),
            text.replace('\\', "/"),
            format!(r"\\?\{text}"),
            format!(r"\\.\{text}"),
            format!("{text}."),
            format!("{text}::$DATA"),
            format!(
                r"{}\..\doc.yml",
                library.root.join("cache/hub/abc/sub").display()
            ),
            library
                .root
                .join(r"link\doc.yml")
                .to_str()
                .unwrap()
                .to_string(),
            format!(r"\\localhost\{}${}", &text[..1], &text[2..]),
            format!(r"\(circuitry)\..{}", &text[2..]),
            format!(r"\(circuitry)\curation\..\..{}", &text[2..]),
        ] {
            assert!(!Path::new(&name).is_file() || cached(&name), "{name}");
        }
        assert!(cached(&text));
        assert!(cached(library.root.join(r"link\doc.yml").to_str().unwrap()));
        assert!(!cached(library.root.join("secret.yml").to_str().unwrap()));
    }

    /// A variable has one name however it is spelled, for the system and for
    /// `cof`, which keeps the library's documents where this one says.
    #[test]
    fn the_cache_is_where_a_variable_in_any_letter_case_says() {
        let library = library_with_files("variable");
        let elsewhere = library.root.join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        let path = elsewhere.join("doc.yml");
        fs::write(&path, "effects: []\n").unwrap();
        assert!(!is_cached(&path, None));
        // SAFETY: only this test looks at a cache without a config of its own.
        unsafe { std::env::set_var("Circuitry_Cache_Dir", &elsewhere) };
        let cached = is_cached(&path, None);
        // SAFETY: as above.
        unsafe { std::env::remove_var("Circuitry_Cache_Dir") };
        assert!(cached);
    }
}
