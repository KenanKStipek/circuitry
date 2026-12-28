"""The result that `cof run` shows on a terminal when a run ends well (#1040)."""

from __future__ import annotations

import contextlib
import json
import os
import re
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest

from circuitry.adapters.base import GenerateResult
from circuitry.cli.run_result import MAX_LINES, last_effect_value
from circuitry.cli.runtime_shim import RunRequest
from circuitry.cli.runtime_shim import run as execute

try:
    import pty
except ImportError:  # pragma: no cover - exercised only on non-POSIX platforms
    pty = None  # type: ignore[assignment]

requires_pty = pytest.mark.skipif(pty is None, reason="requires a POSIX pty")

Effect = dict[str, Any]


def says(name: str, text: str = "", **more: Any) -> Effect:
    return {"type": "yield", "name": name, "template": text or f"from {name}", **more}


def gives(name: str, value: Any, **more: Any) -> Effect:
    params = {"mode": "parse", "input": json.dumps(value)}
    return {"type": "tool", "name": name, "provider": "json", "params": params, **more}


def fails(name: str, **more: Any) -> Effect:
    params = {"mode": "parse", "input": "{"}
    return {"type": "tool", "name": name, "provider": "json", "params": params, **more}


def when(name: str | None, condition: str, then: list[Effect], other: list[Effect]) -> Effect:
    named = {"name": name} if name else {}
    return {
        "type": "if", **named, "if": {"mode": "cel", "expr": condition},
        "then": then, "else": other,
    }


def each(name: str, body: list[Effect], **more: Any) -> Effect:
    return {
        "type": "loop", "name": name, "each": {"in": "input.items", "as": "item"},
        "body": body, **more,
    }


# --- On a terminal ----------------------------------------------------------


def _command(tmp_path: Path, document: Path | str, *args: str, **variables: str) -> dict[str, Any]:
    home = tmp_path / "home"
    home.mkdir(exist_ok=True)
    config = tmp_path / "config.json"
    replies = tmp_path / "replies.yaml"
    adapters = {"scripted": {"replies_file": str(replies)}}
    config.write_text(
        json.dumps(
            {
                "default_adapter": "scripted",
                "default_model": "m",
                "runtime": {"adapters": adapters},
            }
        ),
        encoding="utf-8",
    )
    env = {
        name: value
        for name, value in os.environ.items()
        if not name.startswith("CIRCUITRY_") and name not in ("NO_COLOR", "FORCE_COLOR")
    }
    env.update(HOME=str(home), TERM="xterm-256color", COLUMNS="100", LINES="30")
    env.update(variables)
    command = [sys.executable, "-m", "circuitry.cli.app", "run", str(document)]
    return {
        "args": [*command, "-c", str(config), *args],
        "env": env,
        "cwd": tmp_path,
    }


def _document(tmp_path: Path, effects: list[Effect], **more: Any) -> Path:
    path = tmp_path / "doc.yml"
    path.write_text(json.dumps({"effects": effects, **more}), encoding="utf-8")
    return path


def _on_a_terminal(command: dict[str, Any], *, code: int = 0) -> str:
    """What the command writes to a terminal, escape sequences included."""
    ours, theirs = pty.openpty()
    running = subprocess.Popen(**command, stdin=theirs, stdout=theirs, stderr=theirs)
    os.close(theirs)
    shown = b""
    # (At the end, Linux gives an error and macOS nothing.)
    with contextlib.suppress(OSError):
        while more := os.read(ours, 65536):
            shown += more
    os.close(ours)
    text = shown.decode().replace("\r\n", "\n")
    assert running.wait(timeout=30) == code, text
    return text


def _plain(text: str) -> str:
    return re.sub(r"\x1b\[[0-9;?]*[a-zA-Z]", "", text)


def _result(text: str) -> str:
    """What is between the two lines that a run always ended with."""
    found = re.search(r"Run succeeded\n(.*)Totals: ", _plain(text), re.DOTALL)
    assert found, text
    return found[1]


def _run(tmp_path: Path, effects: list[Effect], *args: str, **more: Any) -> str:
    return _result(_on_a_terminal(_command(tmp_path, _document(tmp_path, effects, **more), *args)))


@requires_pty
def test_the_first_example_shows_what_the_model_said(tmp_path: Path) -> None:
    (tmp_path / "replies.yaml").write_text(
        json.dumps({"prime.greet": [{"text": "Ahoy, [bold]World[/bold] :wave:!\n\n\tBye"}]}),
        encoding="utf-8",
    )
    shown = _on_a_terminal(_command(tmp_path, "learn/hello", "-e", "name=World"))
    assert _result(shown).expandtabs() == (
        "\nprime.greet.value\nAhoy, [bold]World[/bold] :wave:!\n\n        Bye\n\n"
    )


@requires_pty
def test_declared_outputs_are_shown_with_their_names(tmp_path: Path) -> None:
    outputs = {
        "summary": {"path": "prime.a.value"},
        "count": "prime.b.value.count",
        "missing": "prime.nothing.value",
    }
    effects = [says("a", "Two\nlines"), gives("b", {"count": 3}), says("c")]
    assert _run(tmp_path, effects, interface={"outputs": outputs}) == (
        "\nsummary\nTwo\nlines\n\ncount\n3\n\nmissing\nnull\n\n"
    )


@requires_pty
def test_declared_outputs_without_a_value_show_nothing(tmp_path: Path) -> None:
    interface = {"outputs": {"missing": "prime.nothing.value"}}
    assert _run(tmp_path, [says("a")], interface=interface) == ""


@requires_pty
def test_a_long_text_is_cut_and_says_how_to_get_the_rest(tmp_path: Path) -> None:
    lines = [f"line {number}" for number in range(MAX_LINES + 3)]
    effects = [says("a", "\n".join(lines))]
    whole = "\n".join(lines[:MAX_LINES])
    assert _run(tmp_path, effects) == (
        f"\nprime.a.value\n{whole}\n"
        "… 3 more lines: --out <file> or --print gives everything\n\n"
    )
    assert "… 3 more lines: out.json has everything\n" in _run(
        tmp_path, effects, "--out", "out.json"
    )


@requires_pty
def test_a_text_as_long_as_the_limit_is_shown_whole(tmp_path: Path) -> None:
    text = "\n".join("x" for _ in range(MAX_LINES))
    assert _run(tmp_path, [says("a", text + "\n")]) == f"\nprime.a.value\n{text}\n\n"


@requires_pty
def test_a_list_is_shown_as_readable_yaml(tmp_path: Path) -> None:
    value = [{"title": "Café ☕", "body": "One  \nTwo", "tags": []}, "x" * 150]
    assert _run(tmp_path, [gives("a", value)]) == (
        "\nprime.a.value\n"
        "- title: Café ☕\n  body: |-\n    One\n    Two\n  tags: []\n"
        f"- {'x' * 150}\n\n"
    )


@requires_pty
def test_an_if_shows_the_branch_it_took(tmp_path: Path) -> None:
    effects = [when("check", "false", [says("yes")], [says("no")])]
    assert _run(tmp_path, effects) == "\nprime.check.no.value\nfrom no\n\n"


@requires_pty
def test_a_failed_run_shows_its_error_and_no_result(tmp_path: Path) -> None:
    document = _document(tmp_path, [says("a"), fails("b")])
    shown = _plain(_on_a_terminal(_command(tmp_path, document), code=1))
    assert "Run failed\nError: " in shown
    assert "from a" not in shown


@requires_pty
def test_no_color_shows_the_result_without_colours(tmp_path: Path) -> None:
    document = _document(tmp_path, [says("a", "\n".join("x" * (MAX_LINES + 1)))])
    shown = _on_a_terminal(_command(tmp_path, document, NO_COLOR="1"))
    assert "prime.a.value\nx\n" in _result(shown)
    after = shown[shown.index("Run succeeded"):]
    assert not re.search(r"\x1b\[[0-9;]*\b(3[0-8]|9[0-7])\b[0-9;]*m", after)


@requires_pty
def test_a_narrow_terminal_wraps_the_text_itself(tmp_path: Path) -> None:
    """No line break is added, and the lines are counted as it wraps them."""
    long = "0123456789" * 9
    document = _document(tmp_path, [says("a", f"{long}\nend")])
    shown = _on_a_terminal(_command(tmp_path, document, COLUMNS="20"))
    assert _result(shown) == f"\nprime.a.value\n{long}\nend\n\n"

    document = _document(tmp_path, [says("a", "x" * (20 * MAX_LINES + 30))])
    shown = _on_a_terminal(_command(tmp_path, document, COLUMNS="20"))
    assert f"\n{'x' * 20 * MAX_LINES}\n… 2 more lines: " in _result(shown)


@requires_pty
def test_control_characters_are_left_out(tmp_path: Path) -> None:
    controls = "\x1b]52;c;aGk=\x07\x9b31m\x7f\u202e"
    outputs = {"text": "prime.a.value", f"o{controls}": "prime.b.value"}
    document = _document(
        tmp_path,
        [says("a", f"A{controls}"), gives("b", {f"k{controls}": f"B{controls}"})],
        interface={"outputs": outputs},
    )
    shown = _result(_on_a_terminal(_command(tmp_path, document)))
    assert "\ntext\nA]52;c;aGk=31m\n" in shown
    assert "\no]52;c;aGk=31m\nk]52;c;aGk=31m: B]52;c;aGk=31m\n" in shown
    assert not {"\x1b", "\x07", "\x9b", "\x7f", "\u202e"} & set(shown)


@requires_pty
def test_a_secret_redacted_in_the_state_is_redacted_here(tmp_path: Path) -> None:
    params = {"mode": "parse", "input": "{}", "api_key": "hunter2"}
    effect = {"type": "tool", "name": "a", "provider": "json", "params": params}
    interface = {"outputs": {"sent": "prime.a.meta.params_rendered"}}
    shown = _run(tmp_path, [effect], interface=interface)
    assert "api_key: '***REDACTED***'" in shown
    assert "hunter2" not in shown


@requires_pty
@pytest.mark.parametrize("flag", ["--print", "--json", "--quiet", "--tail", "--dry-run"])
def test_a_flag_that_asks_for_something_else_shows_no_result(tmp_path: Path, flag: str) -> None:
    shown = _plain(_on_a_terminal(_command(tmp_path, _document(tmp_path, [says("a")]), flag)))
    assert "\nprime.a.value\n" not in shown
    assert ("from a" in shown) == (flag in ("--print", "--json", "--tail"))


@requires_pty
def test_the_last_run_again_shows_its_result(tmp_path: Path) -> None:
    command = _command(tmp_path, _document(tmp_path, [says("a")]))
    _on_a_terminal(command)
    command["args"] = [sys.executable, "-m", "circuitry.cli.app", "run", "--last"]
    assert _result(_on_a_terminal(command)) == "\nprime.a.value\nfrom a\n\n"


def test_piped_output_is_for_a_program_and_nothing_else(tmp_path: Path) -> None:
    command = _command(tmp_path, _document(tmp_path, [says("a")]))
    piped = subprocess.run(**command, capture_output=True, text=True, timeout=30, check=True)
    assert json.loads(piped.stdout)["prime"]["a"]["value"] == "from a"
    command["args"] += ["--out", "out.json"]
    piped = subprocess.run(**command, capture_output=True, text=True, timeout=30, check=True)
    assert json.loads(piped.stdout) == {
        "ok": True, "error": None, "warnings": [], "state_out": "out.json",
    }
    command["args"][-2:] = ["--tail"]
    piped = subprocess.run(**command, capture_output=True, text=True, timeout=30, check=True)
    assert piped.stdout == "from a\n"


def test_run_library_shows_the_result_too(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    from types import SimpleNamespace

    from circuitry.cli import app as cli
    from circuitry.cli.config import CircuitryConfig

    asset = SimpleNamespace(
        file_path=_document(tmp_path, [says("a")]), metadata={}, source="s",
        asset_id="x", version="1", library_type="local",
    )
    monkeypatch.setattr(cli, "resolve_config", lambda **_: CircuitryConfig())
    monkeypatch.setattr(cli, "fetch_shared_orchestration", lambda **_: asset)
    monkeypatch.setattr(cli, "_save_last_run", lambda _args: None)
    monkeypatch.setattr(sys.stdout, "isatty", lambda: True, raising=False)
    with contextlib.suppress(SystemExit):
        cli.app(["run-library", "x"])
    assert "Run succeeded\n\nprime.a.value\nfrom a\n\nTotals: " in _plain(capsys.readouterr().out)


# --- Which effect is the last -----------------------------------------------


class Planner:
    name = "planner"

    def generate(self, **_: Any) -> GenerateResult:
        plan = json.dumps({"effects": [says("one"), says("two")]})
        return GenerateResult(text=plan, raw={}, tokens_sent=1, tokens_received=1)


def _last(tmp_path: Path, effects: list[Effect], **request: Any) -> tuple[str, Any] | None:
    more = request.pop("document", {})
    state = {"input": {"items": ["x", "y"]}, **request.pop("state", {})}
    result = execute(
        RunRequest(
            orchestration_path=_document(tmp_path, effects, **more), state_path=None,
            out_path=None, dry_run=False, validate_only=False, initial_state=state,
            trust_document=True, adapter=Planner(), model_override="m", **request,
        )
    )
    assert result.ok, result.error
    return last_effect_value(
        result.state, cleanup=result.cleanup_effects, resumed=request.get("resume", False)
    )


REPORT = {"type": "report", "name": "told", "message": "Done"}
GROUP = {"type": "dynamic", "name": "group", "effects": [says("in"), says("out")]}


@pytest.mark.parametrize(
    ("effects", "path"),
    [
        ([says("a"), says("b")], "b"),
        ([says("a"), REPORT], "a"),
        ([REPORT], None),
        ([says("a"), fails("b", on_error="skip")], "a"),
        ([says("a"), says("b", "{{input.nothing}}")], "a"),
        ([says("a"), GROUP], "group.out"),
        ([says("a"), when(None, "true", [says("b")], [])], "b"),
        ([says("a"), when("check", "false", [says("b")], [])], "a"),
        ([each("loop", [says("one"), says("two", "{{item}}")])], "loop.iter_1.two"),
        ([each("loop", [when("c", "state.item == 'x'", [says("b")], [])])], "loop.iter_0.c.b"),
        ([says("a"), each("loop", [says("b")], each={"in": "input.none", "as": "i"})], "a"),
    ],
)
def test_the_last_effect_that_ran_and_has_a_value(
    tmp_path: Path, effects: list[Effect], path: str | None
) -> None:
    last = _last(tmp_path, effects)
    assert (last and last[0]) == (path and f"prime.{path}.value")


def test_a_value_of_false_or_zero_is_one(tmp_path: Path) -> None:
    assert _last(tmp_path, [says("a"), gives("b", False)]) == ("prime.b.value", False)
    assert _last(tmp_path, [says("a"), gives("b", 0)]) == ("prime.b.value", 0)


def test_the_order_is_that_of_the_run_not_of_the_document(tmp_path: Path) -> None:
    slow = {
        "type": "tool", "name": "slow", "provider": "shell",
        "params": {
            "command": "sh", "args": ["-c", "sleep 0.5; echo slow"], "allowed_commands": ["sh"],
        },
    }
    last = _last(tmp_path, [slow, says("fast")], document={"flow": "tree"})
    assert last and last[0] == "prime.slow.value"


def test_what_cleans_up_is_the_result_only_when_nothing_else_is(tmp_path: Path) -> None:
    stops = {"finally": [says("stop")]}
    assert _last(tmp_path, [says("a")], document=stops) == ("prime.a.value", "from a")
    # In a `dynamic`, and with a container around what cleans up.
    group = {**GROUP, "finally": [each("again", [says("stop")])]}
    assert _last(tmp_path, [says("a"), group]) == ("prime.group.out.value", "from out")
    # A name that another effect has too doesn't hide that one.
    other = {**GROUP, "effects": [says("stop")]}
    assert _last(tmp_path, [says("a"), other], document={"finally": [REPORT]}) == (
        "prime.group.stop.value", "from stop",
    )
    assert _last(tmp_path, [REPORT], document=stops) == ("prime.stop.value", "from stop")


def test_a_disabled_effect_did_not_run(tmp_path: Path) -> None:
    profile = {"name": "p", "content": {"effects": {"b": {"enabled": False}}}}
    assert _last(tmp_path, [says("a"), says("b")], profile_record=profile) == (
        "prime.a.value", "from a",
    )


@requires_pty
def test_an_effect_that_ran_after_it_was_disabled_is_the_result(tmp_path: Path) -> None:
    effects = [says("draft", "the text")]
    (tmp_path / "profiles").mkdir()
    (tmp_path / "profiles" / "off.yml").write_text("effects: {draft: {enabled: false}}\n")
    assert "the text" not in _run(tmp_path, effects, "--profile", "off", "--out", "first.json")
    assert "the text" in _run(tmp_path, effects, "--state", "first.json")


def test_a_use_has_its_outputs_or_its_childs_effects(tmp_path: Path) -> None:
    child = json.dumps({"effects": [says("x"), says("y")]})
    use = {"type": "use", "name": "kid", "inline": child}
    assert _last(tmp_path, [use]) == ("prime.kid.y.value", "from y")
    use["outputs"] = {"first": "prime.x.value"}
    assert _last(tmp_path, [use]) == ("prime.kid.value", {"first": "from x"})


def test_a_reflector_has_its_last_generated_step(tmp_path: Path) -> None:
    plan = {"type": "prompt", "name": "plan", "template": "Plan"}
    reflector = {
        "type": "reflector", "name": "think", "plan_from_step": "plan", "effects": [plan],
    }
    assert _last(tmp_path, [says("a"), reflector]) == ("prime.think.generated.iter_0.two.value", "from two")


def test_what_a_state_file_brought_along_did_not_run(tmp_path: Path) -> None:
    ended = "2020-01-01T00:00:00+00:00"
    old = {"value": "old", "meta": {"completed_at": ended, "error": None}}
    state = {"prime": {"before": old}}
    assert _last(tmp_path, [REPORT], state=state) is None
    # But what a resumed run kept is part of it.
    state["prime"] = {"a": old}
    assert _last(tmp_path, [says("a"), REPORT], state=state, resume=True) == (
        "prime.a.value", "old",
    )
