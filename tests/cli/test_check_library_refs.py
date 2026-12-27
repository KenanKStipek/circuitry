"""`cof check` and `cof run` look a `use: ref:` up before the first step
(#1056), and say what the step itself would say: an entry that is in none of
the configured libraries is refused, a failure that an `on_error` absorbs is a
warning, and a name with a template in it is left to the run.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest
import yaml

from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import RunRequest, RunResult, run, validate
from circuitry.tui.diagnostics import validate_report

FIRST = {"type": "yield", "name": "first", "template": "ran"}
NOWHERE = "ref 'utilities/nothere' did not resolve in any configured library source (curation)"


@pytest.fixture(autouse=True)
def _no_network(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    def refuse(*args: Any, **kwargs: Any) -> Any:
        raise AssertionError("the check reached for the network")

    monkeypatch.setattr("urllib.request.urlopen", refuse)
    monkeypatch.setenv("CIRCUITRY_CACHE_DIR", str(tmp_path / "cache"))


def _document(path: Path, *effects: dict[str, Any], **root: Any) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(yaml.safe_dump({**root, "effects": [FIRST, *effects]}), encoding="utf-8")
    return path


def _use(name: str = "later", **fields: Any) -> dict[str, Any]:
    return {"type": "use", "name": name, **fields}


def _config(*sources: dict[str, Any]) -> CircuitryConfig:
    return CircuitryConfig(runtime={"library": {"sources": list(sources)}} if sources else {})


def _folder(path: Path) -> dict[str, Any]:
    return {"type": "folder", "name": "mine", "path": str(path)}


HUB = {"type": "github", "name": "hub", "repo": "owner/name"}


class _Unasked:
    """Stands in for the model, which a `use` makes a run need."""

    name = "stand-in"

    def generate(self, **_: Any) -> Any:
        raise AssertionError("no document here has a prompt")


def _run(path: Path, config: CircuitryConfig | None) -> RunResult:
    return run(
        RunRequest(
            orchestration_path=path,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            config=config,
            trust_document=True,
            adapter=_Unasked(),
        )
    )


def _check(path: Path, config: CircuitryConfig) -> dict[str, Any]:
    return validate(path, config=config, trust_document=True)


def test_a_ref_in_no_library_fails_the_check_and_the_run_before_the_first_step(
    tmp_path: Path,
) -> None:
    doc = _document(tmp_path / "doc.yml", _use(ref="utilities/nothere"))
    checked = _check(doc, _config())
    assert not checked["ok"]
    assert f"Use effect 'later': {NOWHERE}" in " ".join(checked["errors"])

    result = _run(doc, _config())
    assert not result.ok
    assert f"Use effect 'later': {NOWHERE}" in (result.error or "")
    assert "first" not in result.state.get("prime", {})

    shown = validate_report(doc, config=_config(), trust_document=True)
    assert [NOWHERE in issue.message for issue in shown.issues] == [True]


def test_the_check_and_the_step_use_the_same_words(tmp_path: Path) -> None:
    doc = _document(tmp_path / "doc.yml", _use(ref="utilities/nothere"))
    (error,) = _check(doc, _config())["errors"]
    # Without a config there is no preflight: this one is the step's.
    step = _run(doc, None)
    words = error.split(" — ", 1)[1]
    assert words.startswith("Use effect 'later': ref 'utilities/nothere'")
    assert (step.error or "").endswith(words)
    assert step.state["prime"]["first"]["value"] == "ran"


@pytest.mark.parametrize(
    "effect",
    [
        _use(ref="utilities/nothere", on_error="skip"),
        _use(ref="utilities/nothere", on_error="continue"),
        {
            "type": "dynamic", "name": "group", "on_error": "continue",
            "effects": [_use(ref="utilities/nothere")],
        },
    ],
)  # fmt: skip
def test_an_absorbed_failure_is_a_warning(tmp_path: Path, effect: dict[str, Any]) -> None:
    doc = _document(tmp_path / "doc.yml", effect)
    checked = _check(doc, _config())
    assert checked["ok"], checked["errors"]
    assert [w for w in checked["warnings"] if NOWHERE in w]

    result = _run(doc, _config())
    assert result.ok, result.error
    assert result.state["prime"]["first"]["value"] == "ran"


def test_a_ref_that_one_use_absorbs_and_another_doesnt_is_an_error(tmp_path: Path) -> None:
    uses = [_use(ref="utilities/nothere", on_error=how) for how in ("skip", "fail")]
    for order in (uses, uses[::-1]):
        group = {"type": "dynamic", "name": "group", "effects": [order[0]]}
        doc = _document(tmp_path / "doc.yml", group, order[1])
        checked = _check(doc, _config())
        assert not checked["ok"]
        assert len(checked["errors"]) == 1


def test_a_name_with_a_template_in_it_is_left_to_the_run(tmp_path: Path) -> None:
    doc = _document(tmp_path / "doc.yml", _use(ref="{{input.which}}"))
    assert _check(doc, _config())["ok"]
    result = _run(doc, _config())
    assert not result.ok
    assert result.state["prime"]["first"]["value"] == "ran"


@pytest.mark.parametrize("field", ["ref", "path"])
def test_a_document_that_another_one_uses_is_looked_into(tmp_path: Path, field: str) -> None:
    middle = _document(tmp_path / "shelf" / "middle.yml", _use("deep", ref="utilities/nothere"))
    config = _config({"type": "curation"}, _folder(middle.parent))
    named = {"ref": "mine:middle"} if field == "ref" else {"path": str(middle)}
    doc = _document(tmp_path / "doc.yml", _use(**named))
    checked = _check(doc, config)
    assert not checked["ok"]
    assert "Use effect 'deep': ref 'utilities/nothere' did not" in " ".join(checked["errors"])

    # The `on_error` of a `use` covers all that its document does.
    doc = _document(tmp_path / "doc.yml", _use(**named, on_error="skip"))
    checked = _check(doc, config)
    assert checked["ok"], checked["errors"]
    assert [w for w in checked["warnings"] if "Use effect 'deep'" in w]


def test_a_library_that_was_never_fetched_is_a_warning_where_it_is_absorbed(
    tmp_path: Path,
) -> None:
    doc = _document(tmp_path / "doc.yml", _use(ref="hub:thing", on_error="skip"))
    checked = _check(doc, _config(HUB))
    assert checked["ok"], checked["errors"]
    assert [w for w in checked["warnings"] if "`cof library refresh hub`" in w]
    assert _run(doc, _config(HUB)).ok


def test_the_documents_own_libraries_are_looked_in(tmp_path: Path) -> None:
    """The run looks in the `runtime.library.sources` of a document that is
    named by its path."""
    _document(tmp_path / "shelf" / "there.yml")
    doc = _document(
        tmp_path / "doc.yml",
        _use(ref="mine:there"),
        runtime={"library": {"sources": [_folder(tmp_path / "shelf")]}},
    )
    checked = _check(doc, _config())
    assert checked["ok"], checked["errors"]
    assert not validate_report(doc, config=_config(), trust_document=True).issues
    result = _run(doc, _config())
    assert result.ok, result.error
