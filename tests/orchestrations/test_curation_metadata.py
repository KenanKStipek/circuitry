"""Tests that the curation manifest matches what's on disk and conforms to its schema."""

from __future__ import annotations

import json
import re
from pathlib import Path

import jsonschema
import pytest

CURATION_DIR = Path("src/circuitry/curation")
MANIFEST_PATH = CURATION_DIR / "manifest.json"
SCHEMA_PATH = Path("src/circuitry/schema/curation-manifest.schema.json")


@pytest.fixture(scope="module")
def manifest() -> dict:
    return json.loads(MANIFEST_PATH.read_text(encoding="utf-8"))


@pytest.fixture(scope="module")
def schema() -> dict:
    return json.loads(SCHEMA_PATH.read_text(encoding="utf-8"))


# ── AC 14: Manifest schema enforced ─────────────────────────────────────────


def test_manifest_validates_against_schema(manifest: dict, schema: dict) -> None:
    validator = jsonschema.Draft7Validator(schema)
    errors = sorted(validator.iter_errors(manifest), key=str)
    assert not errors, "\n".join(e.message for e in errors)


def test_every_yaml_has_a_manifest_entry(manifest: dict) -> None:
    """No orphan YAML files on disk (every YAML must be listed in manifest)."""
    on_disk = {
        str(p.relative_to(CURATION_DIR))
        for p in CURATION_DIR.rglob("*.yml")
        if p.is_file()
    }
    listed = {entry["file"] for entry in manifest["entries"]}
    orphans = on_disk - listed
    assert not orphans, f"YAML files on disk but missing from manifest: {sorted(orphans)}"


def test_every_manifest_entry_resolves_to_a_file(manifest: dict) -> None:
    """No stale manifest entries (every listed file must exist)."""
    missing = []
    for entry in manifest["entries"]:
        path = CURATION_DIR / entry["file"]
        if not path.exists():
            missing.append(entry["file"])
    assert not missing, f"Manifest entries with no file on disk: {missing}"


def test_manifest_entry_categories_match_subdirs(manifest: dict) -> None:
    """The category field must match the subdirectory the file lives in."""
    for entry in manifest["entries"]:
        first_segment = entry["file"].split("/", 1)[0]
        assert entry["category"] == first_segment, (
            f"Entry {entry['name']} has category={entry['category']!r} "
            f"but file is in subdir {first_segment!r}"
        )


def test_manifest_entry_name_matches_file_stem(manifest: dict) -> None:
    """The slash-name should be `<category>/<stem>`."""
    for entry in manifest["entries"]:
        file_path = Path(entry["file"])
        expected = f"{file_path.parent.as_posix()}/{file_path.stem}"
        assert entry["name"] == expected, (
            f"Entry name {entry['name']!r} doesn't match file path {entry['file']!r} "
            f"(expected {expected!r})"
        )


def test_readme_category_table_lists_every_file_on_disk() -> None:
    """The library README's category table names each category's files
    (#915): every row lists exactly the files in that subdirectory, so a
    file added or removed without its row is caught here."""

    readme = (CURATION_DIR / "README.md").read_text(encoding="utf-8")
    row = re.compile(r"^\| \*\*`(?P<category>[a-z_]+)/`\*\* \|.*\| (?P<files>[^|]+) \|$", re.MULTILINE)
    in_table = {
        match["category"]: set(re.findall(r"`([a-z_]+)`", match["files"]))
        for match in row.finditer(readme)
    }
    on_disk: dict[str, set[str]] = {}
    for path in CURATION_DIR.rglob("*.yml"):
        on_disk.setdefault(path.parent.name, set()).add(path.stem)
    assert in_table == on_disk


def test_comic_strip_eject_example_writes_the_named_file(
    manifest: dict, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The manifest's own eject-first example for comic_strip (#604) must
    actually produce the file its ``cof run`` half names: parsed from the
    manifest text itself, not hardcoded here, so a stale edit to one command
    without the other fails this test rather than only being caught by eye."""
    import shlex

    from typer.testing import CliRunner

    from circuitry.cli.app import app as cli_app

    entry = next(e for e in manifest["entries"] if e["name"] == "recipes/comic_strip")
    eject_command, run_command = entry["example"].split(" && ", 1)
    eject_args = shlex.split(eject_command)
    run_args = shlex.split(run_command)
    assert eject_args[:2] == ["cof", "eject"]
    assert run_args[:2] == ["cof", "run"]

    out_name = eject_args[eject_args.index("--out") + 1]
    assert run_args[2] == out_name, "the run command must target the eject's --out file"

    monkeypatch.chdir(tmp_path)
    result = CliRunner().invoke(cli_app, eject_args[1:])
    assert result.exit_code == 0, result.output
    assert (tmp_path / out_name).exists()


def test_every_manifest_example_parses_and_passes_its_required_inputs(
    manifest: dict,
) -> None:
    """Each command of an entry's ``example`` is shell-quoted correctly; a
    ``cof run`` passes every input the document requires (unless it reads a
    ``--state`` file) and, when the document declares its inputs, only
    declared ones."""
    import shlex
    from itertools import pairwise

    import yaml

    failures = []
    for entry in manifest["entries"]:
        example = entry.get("example")
        if example is None:
            continue
        for command in example.split(" && "):
            try:
                args = shlex.split(command)
            except ValueError as exc:
                failures.append(f"{entry['name']}: {command!r}: {exc}")
                continue
            if args[:2] != ["cof", "run"]:
                continue
            document = yaml.safe_load((CURATION_DIR / entry["file"]).read_text(encoding="utf-8"))
            declared = (document.get("interface") or {}).get("inputs") or {}
            passed = {
                value.split("=", 1)[0] for flag, value in pairwise(args) if flag == "-e"
            }
            required = {name for name, spec in declared.items() if spec.get("required")}
            if "--state" not in args and not required <= passed:
                failures.append(f"{entry['name']}: missing {sorted(required - passed)}")
            if declared and not passed <= set(declared):
                failures.append(f"{entry['name']}: undeclared {sorted(passed - set(declared))}")
    assert not failures, "\n".join(failures)


def test_learn_hello_header_names_the_real_invocation_path() -> None:
    """learn/hello.yml's own header comment must name a runnable command
    (`cof run learn/hello`), not the nonexistent `orchestrations/hello.yml`
    (#269 item 4)."""
    text = (CURATION_DIR / "learn" / "hello.yml").read_text(encoding="utf-8")
    assert "orchestrations/hello.yml" not in text
    assert "cof run learn/hello" in text


def test_every_learn_and_pattern_entry_says_when_to_use_it_what_it_writes_and_how_to_run_it(
    manifest: dict,
) -> None:
    """Each `learn/` and `patterns/` file names and describes itself, and its
    manifest entry carries `when_to_use`, `outputs` and an `example`, with the
    same inputs as the file's own interface (#917)."""
    import yaml

    failures = []
    for entry in manifest["entries"]:
        if entry["category"] not in ("learn", "patterns"):
            continue
        doc = yaml.safe_load((CURATION_DIR / entry["file"]).read_text(encoding="utf-8"))
        failures.extend(
            f"{entry['file']}: no top-level {key}:"
            for key in ("name", "description")
            if not isinstance(doc.get(key), str) or not doc[key].strip()
        )
        failures.extend(
            f"{entry['name']}: manifest entry has no {key}"
            for key in ("when_to_use", "outputs", "example")
            if not entry.get(key)
        )
        declared = (doc.get("interface") or {}).get("inputs") or {}
        if set(entry.get("inputs", {})) != set(declared):
            failures.append(
                f"{entry['name']}: manifest inputs {sorted(entry.get('inputs', {}))} "
                f"!= interface inputs {sorted(declared)}"
            )
    assert not failures, "\n".join(failures)


# ---------------------------------------------------------------------------
# Trust (#604): `cof run <name>` by library name is a limited document.
# ---------------------------------------------------------------------------

#: Entries that write a local file as part of what they do (comic_strip's
#: `comfyui` outputs) and so can never run as a limited document -- `cof
#: run <name>` fails there by design; the documented way to run one is to
#: `cof eject <name>` first and run the ejected copy by path, which is
#: trusted. A new entry needing the same exception must be added here
#: deliberately, not discovered by this test silently going green.
_EJECT_FIRST_ENTRIES = frozenset({"recipes/comic_strip"})


def test_every_entry_either_compiles_as_a_limited_document_or_is_eject_first(
    manifest: dict,
) -> None:
    """A library name's own document is a limited one (#604): every
    bundled entry's compile-time checks must pass that way, or the entry
    must be on `_EJECT_FIRST_ENTRIES` and fail there with the
    trusted-only-write refusal -- `scripts/smoke-curation.sh` only ever
    runs `cof check` by path (trusted), so it alone would never have
    caught comic_strip's own local writes."""
    from circuitry.cli.runtime_shim import validate

    failures = []
    for entry in manifest["entries"]:
        name = entry["name"]
        path = CURATION_DIR / entry["file"]
        report = validate(path, trust_document=False)
        if name in _EJECT_FIRST_ENTRIES:
            if report["ok"] or not any(
                "only a document run by path" in error for error in report["errors"]
            ):
                failures.append(
                    f"{name}: expected to fail as a limited document (eject-first) "
                    f"with the trusted-only-write refusal, got: {report}"
                )
        elif not report["ok"]:
            failures.append(f"{name}: failed to compile as a limited document: {report['errors']}")
    assert not failures, "\n\n".join(failures)
