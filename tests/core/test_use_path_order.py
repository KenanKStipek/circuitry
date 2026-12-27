"""Where the relative `path:` of a `use` is looked for: beside the document that
names it, then in the working directory, and the warning when both are there
(#1123). A library's document and both engines side by side are in
`tests/conformance/test_library_documents_parity.py`.
"""

from __future__ import annotations

import logging
from pathlib import Path
from typing import Any

import pytest

from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import RunRequest, run, validate
from circuitry.core.cycle_check import detect_cycles, iter_use_children
from circuitry.core.use import resolve_filesystem_use_path


@pytest.fixture
def project(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """The working directory."""
    monkeypatch.chdir(tmp_path)
    return tmp_path


def _says(text: str) -> str:
    return f"effects:\n  - {{type: yield, name: said, template: {text}}}\n"


def _uses(path: str, field: str = "path") -> str:
    return (
        f"effects:\n  - {{type: use, name: kid, {field}: {path}, "
        "outputs: {said: prime.said.value}}\n"
    )


def _write(folder: Path, **files: str) -> Path:
    """`a__b` is `a/b.yml`. Returns the last one."""
    for name, text in files.items():
        file = folder / (name.replace("__", "/") + ".yml")
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text, encoding="utf-8")
    return file


def _run(document: Path) -> Any:
    result = run(
        RunRequest(
            orchestration_path=document, state_path=None, out_path=None, dry_run=False,
            validate_only=False, config=CircuitryConfig(default_adapter="ollama", default_model="none"), trust_document=True,
        )
    )  # fmt: skip
    assert result.ok, result.error
    return result.state


def _said(document: Path) -> str:
    return _run(document)["prime"]["kid"]["value"]["said"]


def _problems(document: Path) -> list[dict[str, Any]]:
    return validate(document, skip_preflight=True, trust_document=True)["problems"]


@pytest.mark.parametrize("field", ["path", "orchestration"])
def test_the_file_beside_the_document_goes_before_the_one_in_the_working_directory(
    project: Path, caplog: pytest.LogCaptureFixture, field: str
) -> None:
    document = _write(
        project, agent__tests=_says("beside"), tests=_says("here"), agent__bug=_uses("tests.yml", field)
    )
    warning = (
        "use 'kid': 'tests.yml' is beside agent/bug.yml and in the working directory. "
        "The run takes agent/tests.yml."
    )
    assert _said(document) == "beside"
    assert [record.getMessage() for record in caplog.records] == [warning]
    [problem] = _problems(document)
    assert (problem["code"], problem["severity"]) == ("ambiguous-path", "warning")
    assert problem["message"] == warning
    assert problem["document_path"] == f"effects[0].{field}"


def test_one_file_is_found_in_either_place_without_a_warning(
    project: Path, caplog: pytest.LogCaptureFixture
) -> None:
    document = _write(project, near=_says("beside"), agent__bug=_uses("only.yml"))
    for folder in (project / "agent", project):
        file = _write(folder, only=_says(folder.name))
        assert _said(document) == folder.name
        assert _problems(document) == []
        file.unlink()
    assert caplog.records == []
    [problem] = _problems(document)
    assert "(checked absolute, parent-orchestration-relative, and cwd-relative)" in problem["message"]


def test_a_document_in_a_subfolder_reaches_the_folder_above_it(project: Path) -> None:
    document = _write(project, x=_says("above"), agent__deep__bug=_uses("../../x.yml"))
    assert _said(document) == "above"
    assert _problems(document) == []


def test_two_names_of_one_file_are_no_two_files(
    project: Path, caplog: pytest.LogCaptureFixture
) -> None:
    document = _write(project, agent__tests=_says("beside"), agent__bug=_uses("tests.yml"))
    (project / "tests.yml").symlink_to(project / "agent" / "tests.yml")
    assert _said(document) == "beside"
    assert _problems(document) == []
    assert caplog.records == []


def test_a_child_looks_beside_itself(project: Path) -> None:
    """Not beside the document that uses it, nor first where the run started."""
    document = _write(
        project,
        inner=_says("here"), agent__inner=_says("beside the document"),
        agent__parts__inner=_says("beside the child"), agent__parts__kid=_uses("inner.yml"),
        agent__bug="effects:\n  - {type: use, name: kid, path: parts/kid.yml, "
        "outputs: {said: prime.kid.value.said}}\n",
    )  # fmt: skip
    assert _said(document) == "beside the child"
    [problem] = _problems(document)
    assert "'inner.yml' is beside agent/parts/kid.yml and in" in problem["message"]
    assert problem["document_path"] == "effects[0]"


def test_a_check_from_another_folder_looks_at_the_file_that_a_run_there_takes(
    project: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    document = _write(
        project, away__tests=_uses("gone.yml"), agent__tests=_says("beside"), agent__bug=_uses("tests.yml")
    )
    monkeypatch.chdir(project / "agent")
    assert _problems(document) == []
    monkeypatch.chdir(project / "away")
    [problem] = _problems(document)
    # Neither is in the working directory, so both have their whole path.
    folder = project.resolve() / "agent"
    assert problem["message"] == (
        f"use 'kid': 'tests.yml' is beside {folder / 'bug.yml'} and in the working directory. "
        f"The run takes {folder / 'tests.yml'}."
    )


def test_a_mistake_in_the_file_that_is_taken_comes_with_the_warning(project: Path) -> None:
    document = _write(
        project, agent__tests=_uses("gone.yml"), tests=_says("here"), agent__bug=_uses("tests.yml")
    )
    codes = [problem["code"] for problem in _problems(document)]
    assert codes == ["child-document", "ambiguous-path"]


def test_every_walk_of_the_documents_takes_the_same_file(project: Path) -> None:
    """Of what consent covers, of the allowlists, and of cycles."""
    document = _write(
        project, agent__tests=_says("beside"), tests=_uses("agent/bug.yml"), agent__bug=_uses("tests.yml")
    )
    root = {"effects": [{"type": "use", "name": "kid", "path": "tests.yml"}]}
    [child] = iter_use_children(root, root_path=document)
    assert child.path == (project / "agent" / "tests.yml").resolve()
    assert detect_cycles(root, root_path=document) is None


def test_a_step_that_runs_often_warns_once(
    project: Path, caplog: pytest.LogCaptureFixture
) -> None:
    loop = (
        "flow: tree\neffects:\n  - type: loop\n    name: l\n    flow: tree\n"
        "    each: {in: input.xs, as: x}\n    body:\n"
        "      - {type: use, name: kid, path: tests.yml, retries: {max_attempts: 2, backoff_ms: 0}}\n"
        "interface: {inputs: {xs: {type: array, default: [1, 2, 3, 4]}}}\n"
    )
    document = _write(project, agent__tests=_says("beside"), tests=_says("here"), agent__bug=loop)
    caplog.set_level(logging.WARNING)
    _run(document)
    assert len([r for r in caplog.records if "is beside agent/bug.yml" in r.getMessage()]) == 1


def test_a_file_keeps_its_name_where_a_run_starts_beside_the_document(project: Path) -> None:
    _write(project, tests=_says("x"))
    assert resolve_filesystem_use_path("tests.yml", document_dir=project) == Path("tests.yml")
    beside = resolve_filesystem_use_path("tests.yml", document_dir=project / ".." / project.name)
    assert beside == Path("tests.yml")
    assert resolve_filesystem_use_path("tests.yml", document_dir=None) == Path("tests.yml")
