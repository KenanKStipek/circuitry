"""Tests for the validate_yaml tool plugin.

The plugin is the deterministic half of any orchestration that writes
orchestrations, so what matters is not just the ok/not-ok verdict but that the
errors it returns are specific enough for a model to act on.
"""

from __future__ import annotations

import json
from pathlib import Path

import pytest

from circuitry.plugins import build_plugin
from circuitry.plugins.base import validate_tool_result
from circuitry.plugins.validate_yaml import ValidateYamlPlugin

VALID = """\
effects:
  - type: prompt
    name: greet
    template: "Say hello."
"""


def _verdict(**params: object) -> dict:
    return ValidateYamlPlugin().execute(params=params).value


def test_factory_builds_the_plugin() -> None:
    plugin = build_plugin(plugin_name="validate_yaml", runtime={})
    assert isinstance(plugin, ValidateYamlPlugin)
    assert plugin.name == "validate_yaml"


def test_check_is_satisfied_by_core_dependencies() -> None:
    result = ValidateYamlPlugin().check()
    assert result.ok is True
    assert result.missing == []


def test_result_conforms_to_the_tool_contract() -> None:
    result = ValidateYamlPlugin().execute(params={"yaml": VALID})
    assert validate_tool_result(result, plugin_name="validate_yaml") == []
    assert result.exit_code is None
    assert result.ok is True


def test_valid_orchestration_passes() -> None:
    verdict = _verdict(yaml=VALID)
    assert verdict["ok"] is True
    assert verdict["errors"] == []
    assert verdict["yaml"].startswith("effects:")


def test_echoes_the_document_it_validated() -> None:
    """The echo is what a revision prompt feeds back to the model, so it must be
    the cleaned text — not the raw string it was handed."""
    verdict = _verdict(yaml=f"```yaml\n{VALID}```")
    assert "```" not in verdict["yaml"]
    assert verdict["ok"] is True


def test_fences_can_be_held_against_the_model() -> None:
    verdict = _verdict(yaml=f"```yaml\n{VALID}```", strip_fences=False)
    assert verdict["ok"] is False


def test_empty_document_is_invalid_not_an_exception() -> None:
    verdict = _verdict(yaml="   ")
    assert verdict["ok"] is False
    assert "Empty document" in verdict["errors"][0]


def test_missing_param_is_treated_as_empty() -> None:
    verdict = _verdict()
    assert verdict["ok"] is False


def test_non_string_input_raises() -> None:
    with pytest.raises(ValueError, match=r"params\['yaml'\] as a string"):
        _verdict(yaml=["effects"])


def test_unparseable_yaml_reports_a_parse_error() -> None:
    verdict = _verdict(yaml="effects:\n  - type: prompt\n   name: bad\n")
    assert verdict["ok"] is False
    assert "YAML parse error" in verdict["errors"][0]


def test_non_mapping_document_is_rejected() -> None:
    verdict = _verdict(yaml="- just\n- a\n- list\n")
    assert verdict["ok"] is False
    assert "must be a YAML mapping" in verdict["errors"][0]


def test_missing_effects_key_is_named_explicitly() -> None:
    verdict = _verdict(yaml="adapter: ollama\n")
    assert verdict["ok"] is False
    assert "'effects'" in verdict["errors"][0]


def test_schema_errors_carry_a_json_path_and_the_underlying_cause() -> None:
    """A bare "is not valid under any of the given schemas" is unactionable;
    the deepest sub-error is the part a model can fix."""
    verdict = _verdict(yaml="effects:\n  - type: prompt\n    name: no_body\n")
    assert verdict["ok"] is False
    (error,) = verdict["errors"]
    assert error.startswith("effects[0]")
    assert "'template' is a required property" in error


def test_duplicate_keys_are_rejected_with_their_line() -> None:
    """The runtime refuses a repeated key, so the draft must fail here too —
    otherwise a repair loop stops on a document ``use: inline`` rejects."""
    verdict = _verdict(
        yaml='effects:\n  - type: prompt\n    name: a\n    template: "x"\n    template: "y"\n'
    )
    assert verdict["ok"] is False
    (error,) = verdict["errors"]
    assert "duplicate key 'template' at line 5" in error


def test_near_miss_keys_are_rejected_as_cof_check_rejects_them() -> None:
    verdict = _verdict(
        yaml=(
            "effects:\n"
            "  - type: loop\n    name: l\n    while: \"true\"\n    max_iteration: 3\n"
            '    body:\n      - type: prompt\n        name: p\n        template: "x"\n'
        )
    )
    assert verdict["ok"] is False
    assert any(
        "'max_iteration'" in error and "did you mean 'max_iterations'" in error
        for error in verdict["errors"]
    )


def test_reserved_iteration_names_are_rejected() -> None:
    verdict = _verdict(yaml='effects:\n  - type: prompt\n    name: iter_0\n    template: "x"\n')
    assert verdict["ok"] is False


def test_compiler_catches_what_the_schema_cannot() -> None:
    duplicate = (
        "effects:\n"
        '  - type: prompt\n    name: same\n    template: "a"\n'
        '  - type: prompt\n    name: same\n    template: "b"\n'
    )
    verdict = _verdict(yaml=duplicate)
    assert verdict["ok"] is False
    assert "Duplicate effect name" in verdict["errors"][0]

    # ...and the compiler pass can be turned off when only shape matters.
    assert _verdict(yaml=duplicate, compile=False)["ok"] is True


def test_errors_are_capped_so_they_can_fit_in_a_prompt() -> None:
    many = "effects:\n" + "".join(
        f"  - type: prompt\n    name: bad{i}\n" for i in range(30)
    )
    verdict = _verdict(yaml=many, max_errors=5)
    assert len(verdict["errors"]) == 6
    assert verdict["errors"][-1].startswith("... and ")


def test_error_cap_must_be_a_positive_integer() -> None:
    with pytest.raises(ValueError, match="max_errors"):
        _verdict(yaml=VALID, max_errors=0)
    with pytest.raises(ValueError, match="max_errors"):
        _verdict(yaml=VALID, max_errors="lots")


@pytest.mark.parametrize("flag", ["false", "no", "0", False])
def test_boolean_params_survive_mustache_rendering(flag: object) -> None:
    """Tool params are Mustache-rendered, which can turn a YAML boolean into the
    string "false" — both spellings must mean the same thing."""
    verdict = _verdict(yaml=f"```yaml\n{VALID}```", strip_fences=flag)
    assert verdict["ok"] is False


# ── What is no error: the warnings of `cof check` ──


def _prompt(template: str, extra: str = "") -> str:
    return f"effects:\n  - type: prompt\n    name: a\n    template: {template!r}\n{extra}"


@pytest.mark.parametrize(
    ("document", "said"),
    [
        (_prompt("{{prime.nothing.value}}"), "'prime.nothing' has no value"),
        (_prompt("hi", "    max_tokenz: 3\n"), "unknown key 'max_tokenz'"),
        (_prompt("hi", "    provider: olama\n"), "'ollama'"),
        (
            "flow: tree\n"
            + _prompt("hi", "  - type: prompt\n    name: b\n    template: '{{> a}}'\n"),
            "'a'",
        ),
    ],
    ids=["a path that no step writes", "an ignored key", "an adapter", "a tree's sibling"],
)
def test_a_warning_is_told_and_changes_no_verdict(document: str, said: str) -> None:
    verdict = _verdict(yaml=document)
    assert verdict["ok"] is True
    assert verdict["errors"] == []
    (warning,) = verdict["warnings"]
    assert said in warning


def test_it_says_what_cof_check_says(tmp_path: Path) -> None:
    """The same verdict, in the same sentences."""
    from circuitry.cli.runtime_shim import validate

    broken = _prompt("{{prime.nothing.value}}", "    max_tokenz: 3\n    provider: olama\n")
    path = tmp_path / "broken.yml"
    path.write_text(broken, encoding="utf-8")
    verdict = _verdict(yaml=broken)
    report = validate(path, skip_preflight=True)
    assert len(verdict["warnings"]) == 3
    assert (verdict["ok"], verdict["warnings"]) == (report["ok"], report["warnings"])


@pytest.mark.parametrize(
    ("tool", "params"),
    [
        ("comfyui", "{prompt: an apple, image_dir: out}"),
        ("http", "{url: 'http://localhost', save_to: a.bin}"),
        ("http", "{url: 'http://localhost', headers: {X-Key: {secret: key}}}"),
        ("s3", "{mode: get, bucket: b, key: k, path: a.bin}"),
    ],
)
def test_it_judges_the_text_as_a_document_that_is_run_by_its_path(
    tmp_path: Path, tool: str, params: str
) -> None:
    """As `cof check` does (#1269). A plan runs limited, so the planner's own
    check still refuses it."""
    from circuitry.capability_gate import CHECKS_A_PLAN_KEY
    from circuitry.cli.runtime_shim import validate

    document = f"effects:\n  - {{type: tool, name: a, provider: {tool}, params: {params}}}\n"
    path = tmp_path / "document.yml"
    path.write_text(document, encoding="utf-8")
    report = validate(path, skip_preflight=True, trust_document=True)
    assert report["ok"], report["errors"]
    verdict = _verdict(yaml=document)
    assert (verdict["errors"], verdict["warnings"]) == (report["errors"], report["warnings"])
    [error] = _verdict_in_a_run(document, {CHECKS_A_PLAN_KEY: True})["errors"]
    assert "only a document run by path may" in error


@pytest.mark.parametrize("own", ["", "runtime: {complexity: {splitting: {enabled: false}}}\n"])
def test_the_settings_are_those_of_a_run_as_in_cof_check(tmp_path: Path, own: str) -> None:
    """The document's own `runtime:` goes over the configuration."""
    from circuitry.cli.config import CircuitryConfig
    from circuitry.cli.runtime_shim import validate

    runtime = {"complexity": {"splitting": {"enabled": True, "max_input_tokens": 9000}}}
    document = own + _prompt("hi", "    prompt_type: number\n")
    path = tmp_path / "document.yml"
    path.write_text(document, encoding="utf-8")
    report = validate(path, skip_preflight=True, config=CircuitryConfig(runtime=runtime))
    verdict = _verdict_in_a_run(document, runtime)
    assert len(verdict["warnings"]) == (0 if own else 1)
    assert (verdict["ok"], verdict["warnings"]) == (report["ok"], report["warnings"])


def test_a_document_without_a_warning_has_none() -> None:
    assert _verdict(yaml=VALID)["warnings"] == []
    assert _verdict(yaml="effects: [")["warnings"] == []


def test_warnings_are_capped_like_errors() -> None:
    template = " ".join(f"{{{{prime.nothing{i}.value}}}}" for i in range(8))
    warnings = _verdict(yaml=_prompt(template), max_errors=5)["warnings"]
    assert len(warnings) == 6
    assert warnings[-1].startswith("... and 3 more warning(s)")


def test_a_tool_that_does_not_exist_is_an_error() -> None:
    document = "effects:\n  - type: tool\n    name: a\n    provider: pdf_extrakt\n"
    for compile_too in (True, False):
        verdict = _verdict(yaml=document, compile=compile_too)
        assert verdict["ok"] is False
        assert "pdf_extrakt" in verdict["errors"][0]


def test_a_name_that_cannot_be_read_is_an_error() -> None:
    verdict = _verdict(yaml='name: "{{input.a"\n' + VALID)
    assert verdict["ok"] is False
    assert "name" in verdict["errors"][0]


def test_a_group_that_is_not_configured_is_an_error() -> None:
    """In the words of `cof check`. The configuration may have it, or the document."""
    document = _prompt("hi", "    group: gpu\n")
    (error,) = _verdict(yaml=document)["errors"]
    assert error.startswith("group 'gpu' is not defined in runtime.concurrency_groups")
    groups = {"concurrency_groups": {"gpu": 1}}
    assert _verdict_in_a_run(document, groups)["ok"] is True
    assert _verdict(yaml=f"runtime: {json.dumps(groups)}\n{document}")["ok"] is True
    # Without the compiler, nobody has collected them.
    assert _verdict(yaml=document, compile=False)["ok"] is True


def test_a_limit_that_is_wrong_is_an_error_and_that_of_the_run_is_not() -> None:
    verdict = _verdict(yaml="runtime: {limits: {tokens: many}}\n" + VALID)
    assert verdict["ok"] is False
    assert verdict["errors"][0].startswith("runtime.limits.tokens of the document must be")
    limits = {"limits": {"tokens": 5}}
    assert _verdict_in_a_run(f"runtime: {json.dumps(limits)}\n{VALID}", limits)["ok"] is True


# ── `use: {ref: ...}` ──


def _use(ref: str, extra: str = "") -> str:
    return f"effects:\n  - type: use\n    name: a\n    ref: {ref}\n{extra}"


def _verdict_in_a_run(document: str, runtime: dict[str, object]) -> dict:
    plugin = build_plugin(plugin_name="validate_yaml", runtime=runtime)
    return plugin.execute(params={"yaml": document}).value


def test_a_ref_that_no_library_has_is_an_error() -> None:
    assert _verdict(yaml=_use("utilities/critique"))["ok"] is True

    verdict = _verdict(yaml=_use("utilities/critic"))
    assert verdict["ok"] is False
    (error,) = verdict["errors"]
    assert "ref 'utilities/critic' did not resolve in any configured library" in error


def test_a_ref_that_the_run_goes_on_without_is_a_warning() -> None:
    verdict = _verdict(yaml=_use("utilities/critic", "    on_error: skip\n"))
    assert verdict["ok"] is True
    (warning,) = verdict["warnings"]
    assert "utilities/critic" in warning


def _own_library(folder: Path) -> list[dict[str, str]]:
    """The sources of a library in *folder* that has `recipes/mine`."""
    (folder / "recipes").mkdir()
    (folder / "recipes" / "mine.yml").write_text(VALID, encoding="utf-8")
    entry = {
        "name": "recipes/mine", "file": "recipes/mine.yml", "category": "recipes", "intent": "Greet."
    }
    manifest = {"schema_version": "2.0.0", "entries": [entry]}
    (folder / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
    return [{"type": "folder", "name": "own", "path": str(folder)}]


def test_the_libraries_of_the_run_count(tmp_path: Path) -> None:
    sources = _own_library(tmp_path)
    assert _verdict(yaml=_use("recipes/mine"))["ok"] is False
    verdict = _verdict_in_a_run(_use("recipes/mine"), {"library": {"sources": sources}})
    assert (verdict["ok"], verdict["errors"]) == (True, [])


def test_the_libraries_that_the_document_names_count(tmp_path: Path) -> None:
    def verdict(ref: str, sources: object) -> dict:
        own = f"runtime: {json.dumps({'library': {'sources': sources}})}\n"
        return _verdict(yaml=own + _use(ref))

    sources = _own_library(tmp_path)
    assert verdict("recipes/mine", sources)["ok"] is True
    (error,) = verdict("recipes/other", sources)["errors"]
    assert "ref 'recipes/other' did not resolve in any configured library" in error
    (error,) = verdict("recipes/mine", 3)["errors"]
    assert error.startswith("runtime.library.sources must be")


@pytest.mark.parametrize("claimed", [{}, {"_library_root": None}])
def test_a_librarys_document_learns_nothing_of_a_folder_that_it_names(
    tmp_path: Path, claimed: dict[str, None]
) -> None:
    """Not even whether an entry is there, whatever the text says of where it is from."""
    from circuitry.capability_gate import LIBRARY_ROOT_KEY

    own = f"runtime: {json.dumps({**claimed, 'library': {'sources': _own_library(tmp_path)}})}\n"
    there, missing = (
        _verdict_in_a_run(own + _use(ref), {LIBRARY_ROOT_KEY: str(tmp_path / "lib")})
        for ref in ("recipes/mine", "recipes/other")
    )
    assert there["errors"] == missing["errors"] == []


def test_a_library_that_was_never_fetched_is_no_mistake_of_the_document(tmp_path: Path) -> None:
    """Whether it has the entry depends on this computer."""
    source = {"type": "github", "name": "hub", "repo": "someone/library", "cache_dir": str(tmp_path)}
    verdict = _verdict_in_a_run(_use("hub:recipes/a"), {"library": {"sources": [source]}})
    assert (verdict["ok"], verdict["errors"], verdict["warnings"]) == (True, [], [])


@pytest.mark.parametrize("claimed", ["", "runtime: {_library_root: null}\n"])
def test_a_librarys_document_is_not_told_which_libraries_there_are(
    tmp_path: Path, claimed: str
) -> None:
    from circuitry.capability_gate import LIBRARY_ROOT_KEY

    ref = _use("utilities/critic")
    (own,) = _verdict(yaml=ref)["errors"]
    (of_library,) = _verdict_in_a_run(claimed + ref, {LIBRARY_ROOT_KEY: str(tmp_path)})["errors"]
    assert "(curation)" in own
    assert "utilities/critic" in of_library
    assert "curation" not in of_library
