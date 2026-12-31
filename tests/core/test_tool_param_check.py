"""Wrong ``params`` of a tool step, before the tool is called (#1179). That the
check says what each tool really does is in ``tests/plugins/test_tool_params.py``."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest
import yaml
from problem_cases import ABSORBED, LEFT_OUT, NOT_WRONG, REFUSED, steps

from circuitry.cli.redaction import _SENSITIVE_KEY_RE
from circuitry.cli.runtime_shim import RunRequest, RunResult, run, validate
from circuitry.core.tool_param_check import param_problems, tool_param_findings
from circuitry.core.yaml_load import load_yaml
from circuitry.plugins.factory import PLUGIN_REGISTRY
from circuitry.plugins.tool_params import params_of
from circuitry.plugins.validate_yaml import ValidateYamlPlugin


def said(tool: str, params: dict[Any, Any], **more: Any) -> list[str]:
    return [
        ("error: " if problem.is_error else "warning: ") + problem.sentence
        for problem in param_problems(tool, params, **more)
    ]


@pytest.mark.parametrize(
    ("tool", "params", "expected"),
    [
        (
            "notion",
            {"mode": "create_page", "parent_id": "a", "title": "b"},
            [
                ("warning: the tool 'notion' has no parameter 'title': it is ignored. In mode "
                "'create_page' it takes 'mode', 'parent_id', 'data_source_id' and 'properties'."),
                "error: the tool 'notion' needs 'properties', a mapping, in mode 'create_page'.",
            ],
        ),
        (
            "fs",
            {"mode": "open", "file": "a"},
            [
                ("error: 'mode' of the tool 'fs' can't be 'open'. It can be 'read', 'write', "
                "'append', 'list', 'stat', 'exists' or 'delete'."),
                ("warning: the tool 'fs' has no parameter 'file': it is ignored. It takes 'mode', "
                "'path', 'content', 'encoding', 'create_dirs' and 'recursive'."),
                "error: the tool 'fs' needs 'path', a text.",
            ],
        ),
        ("fs", {"pth": "a"}, ["error: the tool 'fs' has no parameter 'pth' — did you mean 'path', which it needs?"]),
        (
            "fs",
            {"path": "a", "encodng": "b"},
            ["warning: the tool 'fs' has no parameter 'encodng' — did you mean 'encoding'? As written it is ignored."],
        ),
        (
            "s3",
            {"mode": "put", "bucket": "a", "key": "b"},
            ["error: the tool 's3' needs 'content' or 'path' in mode 'put'."],
        ),
        ("html_extract", {"input": "a", "selector": "b", "limit": "many"},
         ["error: 'limit' of the tool 'html_extract' has to be a whole number, not a text."]),
        ("dns", {"domain": "a", "nameservers": "9.9.9.9"},
         ["warning: 'nameservers' of the tool 'dns' has to be a list of texts, not a text: it is ignored."]),
        ("gpg", {"recipient": "a"}, ["error: the tool 'gpg' needs 'input', a text, in mode 'encrypt'."]),
        ("gpg", {"mode": "verify", "signature": "a"},
         ["error: the tool 'gpg' needs 'input', a text, when 'from_path' is false."]),
        ("html_extract", {"input": "a", "selector": ["b"]},
         ["error: 'selector' of the tool 'html_extract' has to be a text, not a list."]),
        ("agent", {"prompt": "a", "extra_args": ["-n", 5]},
         ["error: 'extra_args' of the tool 'agent' has to be a list of texts, and entry 2 is a number."]),
        ("fs", {"path": "a", "content": "b"},
         ["warning: the tool 'fs' doesn't use 'content' in mode 'read', only in 'write' and 'append': it is ignored."]),
        ("uuid", {"version": 5, "namespace": "dns"},
         ["error: the tool 'uuid' needs 'name', a text, when 'version' is 5."]),
    ],
)  # fmt: skip
def test_what_it_says(tool: str, params: dict[str, Any], expected: list[str]) -> None:
    assert said(tool, params) == expected


def test_each_document_has_the_problems_that_it_is_there_for() -> None:
    def places(findings: list[Any]) -> set[str]:
        return {finding.path.partition(".")[0] for finding in findings}

    refused = tool_param_findings(load_yaml(steps(REFUSED)))
    # With `json: false`, `weather` has only one of the two.
    without = {REFUSED.index(step) for step in REFUSED if "json: false" in step[1] or step[0] == "systemone"}
    assert places(refused.errors) == {f"effects[{i}]" for i in range(len(REFUSED)) if i not in without}
    left_out = tool_param_findings(load_yaml(steps(LEFT_OUT)))
    assert not left_out.errors
    assert places(left_out.warnings) == {f"effects[{i}]" for i in range(len(LEFT_OUT))}
    assert tool_param_findings(load_yaml(steps(NOT_WRONG))) == ([], [])


def test_where_the_run_goes_on_it_is_a_warning() -> None:
    errors, warnings = tool_param_findings(load_yaml(ABSORBED))
    assert not errors
    assert sum("needs 'path'" in warning for warning in warnings) == 5


def test_nothing_is_said_of_what_the_run_fills_in() -> None:
    assert said("fs", {}, has_params_json=True) == []
    assert said("fs", {"mode": "nope", "path": 1}, has_params_json=True) == []
    assert said("comfyui", {}, beside=["prompt"]) == []
    assert said("own_tool", {"a": 1}) == []
    # They look at their parameters themselves.
    assert said("cel", {}) == said("ask", {}) == []


def test_nothing_is_said_of_what_goes_with_a_value_that_the_run_fills_in() -> None:
    email = {"host": "a", "from_addr": "b", "to": "c", "body": "d"}
    needs = "error: the tool 'email_smtp' needs 'password', a text, with 'username'."
    assert said("email_smtp", email | {"username": "ada"}) == [needs]
    # Without a name, the email is sent without a login.
    for username in ("{{input.user}}", {"from": "input.user", "default": None}):
        assert said("email_smtp", email | {"username": username}) == []


def test_a_sentence_never_shows_a_secret() -> None:
    secret = "hunter2"
    for tool in PLUGIN_REGISTRY:
        for param in params_of(tool).params:
            assert not (param.values and _SENSITIVE_KEY_RE.match(param.name)), (tool, param.name)
            if param.values:
                continue
            for value in (secret, [secret], {secret: secret}, [[secret]], [{"a": secret}]):
                for mode in params_of(tool).mode_names or ("",):
                    params = {params_of(tool).mode_param: mode, param.name: value}
                    assert not [s for s in said(tool, params) if secret in s], (tool, param.name)


# A run


def run_it(tmp_path: Path, document: dict[str, Any], **more: Any) -> RunResult:
    path = tmp_path / "root.yml"
    path.write_text(yaml.safe_dump(document, sort_keys=False), encoding="utf-8")
    request: dict[str, Any] = {
        "orchestration_path": path, "state_path": None, "out_path": None,
        "dry_run": False, "validate_only": False,
    }  # fmt: skip
    return run(RunRequest(**request | more))


def write(name: str, tmp_path: Path, **more: Any) -> dict[str, Any]:
    params = {"mode": "write", "path": str(tmp_path / f"{name}.txt"), "content": "x"}
    return {"type": "tool", "name": name, "provider": "fs", "params": params, **more}


WRONG = {"type": "tool", "name": "wrong", "provider": "fs", "params": {"mode": "open", "path": "a"}}
SENTENCE = (
    "'mode' of the tool 'fs' can't be 'open'. It can be 'read', 'write', 'append', 'list', "
    "'stat', 'exists' or 'delete'."
)


def test_a_run_stops_before_its_first_step(tmp_path: Path) -> None:
    document = {"effects": [write("first", tmp_path), WRONG]}
    for more in ({}, {"validate_only": True}, {"dry_run": True}):
        result = run_it(tmp_path, document, **more)
        assert result.error == f"Orchestration validation failed:\n  - effects[1]: {SENTENCE}"
        assert not (tmp_path / "first.txt").exists()


def test_a_run_goes_on_where_the_document_says_so(tmp_path: Path) -> None:
    result = run_it(tmp_path, {"effects": [{**WRONG, "on_error": "skip"}, write("after", tmp_path)]})
    assert result.ok, result.error
    assert result.state["prime"]["wrong"]["meta"]["error"] == "fs: unknown mode 'open'"
    assert (tmp_path / "after.txt").exists()


def test_a_check_and_validate_yaml_say_it_too(tmp_path: Path) -> None:
    path = tmp_path / "doc.yml"
    path.write_text(yaml.safe_dump({"effects": [WRONG, {**WRONG, "name": "b", "on_error": "skip"}]}), encoding="utf-8")
    expected = [f"effects[0]: {SENTENCE}"], [f"effects[1]: {SENTENCE}"]
    report = validate(path)
    assert (report["errors"], report["warnings"]) == expected
    for compiled in (True, False):
        value = ValidateYamlPlugin().execute(params={"yaml": path.read_text(encoding="utf-8"), "compile": compiled}).value
        assert (value["errors"], value["warnings"]) == expected


def test_the_words_that_a_tool_has_itself_stay(tmp_path: Path) -> None:
    path = tmp_path / "doc.yml"
    params = {"model": "m", "questions": {}, "state": "x", "base_url": "http://a", "zz": 1}
    step = {"type": "tool", "name": "a", "provider": "systemone", "params": params}
    path.write_text(yaml.safe_dump({"effects": [step]}), encoding="utf-8")
    report = validate(path)
    assert len(report["errors"]) == 1
    assert "params.base_url is a host setting" in report["errors"][0]
    assert report["warnings"] == []


@pytest.mark.parametrize("effects", [{"wrong": {"provider": "json"}}, {"wrong": {"enabled": False}}])
def test_a_profile_that_changes_the_step_is_heard(tmp_path: Path, effects: dict[str, Any]) -> None:
    (tmp_path / "profiles").mkdir()
    profile = {"effects": effects}
    (tmp_path / "profiles" / "own.yml").write_text(yaml.safe_dump(profile), encoding="utf-8")
    document = {"effects": [{**WRONG, "params": {"mode": "stringify", "input": "x"}}]}
    assert not run_it(tmp_path, document).ok
    result = run_it(tmp_path, document, profile_name="own")
    assert result.ok, result.error


# What `params_json` brings


def test_what_params_json_brings_is_checked_before_the_tool_is_called(tmp_path: Path) -> None:
    step = {**write("first", tmp_path), "params_json": '{"mode": "{{input.mode}}"}'}
    step["retries"] = {"max_attempts": 3, "backoff_ms": 1}
    result = run_it(tmp_path, {"effects": [step]}, initial_state={"input": {"mode": "open"}})
    assert result.error == f"prime.first: Tool effect 'first': {SENTENCE}"
    assert "retries_used" not in result.state["prime"]["first"]["meta"]
    assert not (tmp_path / "first.txt").exists()


def test_what_params_json_brings_in_vain_is_a_warning(
    tmp_path: Path, caplog: pytest.LogCaptureFixture
) -> None:
    step = write("first", tmp_path, params_json='{"pages": 1, "recursive": true}')
    step["params"]["old"] = 1  # The check of the document has said this.
    result = run_it(tmp_path, {"effects": [step]})
    assert result.ok, result.error
    warnings = result.state["prime"]["first"]["meta"]["warnings"]
    assert warnings == [
        (
            "the tool 'fs' has no parameter 'pages': it is ignored. In mode 'write' it takes "
            "'mode', 'path', 'content', 'encoding' and 'create_dirs'."
        ),
        "the tool 'fs' doesn't use 'recursive' in mode 'write', only in 'delete': it is ignored.",
    ]
    assert f"tool 'first': {warnings[0]}" in caplog.text


# Documents that a step uses


def test_a_plan_is_refused_before_its_first_step(tmp_path: Path) -> None:
    plan = yaml.safe_dump({"effects": [write("first", tmp_path), {"type": "dynamic", "name": "d", "effects": [WRONG]}]})
    document = {
        "effects": [
            {
                "type": "reflector",
                "name": "r",
                "allow_tools": ["fs"],
                "max_iterations": 1,
                "plan_from_step": "plan",
                "effects": [{"type": "yield", "name": "plan", "template": plan}],
            }
        ]
    }
    result = run_it(tmp_path, document)
    assert f"prime.d.wrong: {SENTENCE}" in str(result.error)
    assert not (tmp_path / "first.txt").exists()


def test_a_used_document_is_refused_before_its_first_step(tmp_path: Path) -> None:
    child = tmp_path / "child.yml"
    child.write_text(yaml.safe_dump({"effects": [write("first", tmp_path), WRONG]}), encoding="utf-8")
    use = {"type": "use", "name": "u", "path": str(child)}
    result = run_it(tmp_path, {"adapter": "scripted", "model": "m", "effects": [use]})
    assert f"validation failed:\n  - effects[1]: {SENTENCE}" in str(result.error)
    assert not (tmp_path / "first.txt").exists()
    path = tmp_path / "root.yml"
    [error] = validate(path)["errors"]
    assert f"  - effects[1]: {SENTENCE}" in error
    path.write_text(yaml.safe_dump({"effects": [{**use, "on_error": "skip"}]}), encoding="utf-8")
    report = validate(path)
    assert report["ok"]
    assert [error] == report["warnings"]


def test_a_run_says_a_misspelled_name_before_its_first_step(tmp_path: Path) -> None:
    """And in the result (#1267). What else a check warns of stays with the check."""
    params = {"input": "[1]", "indent": 2, "inputt": "x"}
    step = {"type": "tool", "name": "a", "provider": "json", "params": params}
    (tmp_path / "used.yml").write_text(yaml.safe_dump({"effects": [step]}), encoding="utf-8")
    document = {
        "adapter": "scripted", "model": "m",
        "effects": [step, {"type": "use", "name": "u", "path": "used.yml"}],
    }  # fmt: skip
    happened: list[str] = []
    result = run_it(
        tmp_path,
        document,
        on_warning=happened.append,
        effect_observer=lambda name, _node: happened.append(name),
    )
    assert result.ok, result.error
    sentence = (
        "effects[0]: the tool 'json' has no parameter 'inputt': it is ignored. "
        "In mode 'parse' it takes 'mode' and 'input'."
    )
    assert happened[:2] == result.warnings == [sentence, f"used.yml: {sentence}"]
    assert len(happened) > 2 and sentence not in happened[2:]
    assert set(result.warnings) < set(validate(tmp_path / "root.yml")["warnings"])
