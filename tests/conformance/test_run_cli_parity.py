"""`cof run` and `electricity run` on the same command line (issue #728):
the same options (`-e`, `--config`, `--live-state`, `--out`, `--events`,
`--allow-capabilities`, `--adapter`, `--quiet`), the same config
discovery when `--config` is absent, the same capability-consent gate
for a document inside the library cache directory, and the same exit
code/message for a missing input, an unknown option, and a missing
document -- plus the legacy `electricity <config.json> <doc>` form
staying a working alias. Every comparison is exact (full stdout/stderr,
or the specific line/core DESIGN.md's own row says the rest of a frame
can't match), never a plain exit-code check or a substring look that a
build ignoring the option entirely could still pass.

Not a `tests/conformance/cases/` case (`harness`'s own per-case fixtures
hold a document/config pair and compare final state; several of these
invocations never reach a document load at all) -- same rationale as
`test_user_env_parity.py`, whose `electricity_binary` fixture and
sandboxed-environment helpers this module reuses the pattern of.
"""

from __future__ import annotations

import contextlib
import json
import os
import pty
import re
import stat
import subprocess
import sys
import threading
import time
from collections.abc import Iterator
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

import pytest

from . import harness
from .mock_http import MockHttpServer

#: A trivial, adapter-free document both engines already run identically.
ORCHESTRATION = (
    "effects:\n"
    "  - name: ok\n"
    "    type: tool\n"
    "    provider: json\n"
    "    params: {mode: parse, input: '{}'}\n"
)

#: Needs the `shell` capability (`plugins/capabilities.py::PLUGIN_CAPABILITIES`)
#: -- used to show neither engine gates an *ordinary* path run (outside
#: the library cache directory) on capability consent, with or without
#: `--allow-capabilities` (`cli/document_consent.py::enforce_consent`'s
#: own `gate_whole_document` is false there). A path resolving *inside*
#: the cache directory is the one exception (issue #337): see
#: `test_a_document_inside_the_library_cache_path_is_gated_on_both_engines`
#: below.
SHELL_ORCHESTRATION = (
    "effects:\n"
    "  - name: ok\n"
    "    type: tool\n"
    "    provider: shell\n"
    "    params: {command: 'true', allowed_commands: ['true']}\n"
)

#: A single slow `awk` step (issue #741/#751's own cross-engine `meta.live`
#: parity requirement) -- two 2.5s `system("sleep ...")` calls between
#: three `print`s, one of them to stderr. Both engines publish `meta.live`
#: at most once a second (plus one trailing publish after a second of
#: quiet); a 0.6s gap is shorter than that throttle window, so on cof's
#: own side (a separate reader thread per stream, racing the publisher's
#: own 1 s tick) it can land a first publish *after* `line2` has already
#: arrived, never showing `line1` alone at all -- 2.5s leaves a wide,
#: unambiguous margin past the throttle on both engines.
SLOW_AWK_ORCHESTRATION = (
    "effects:\n"
    "  - name: slow_awk\n"
    "    type: tool\n"
    "    provider: awk\n"
    "    params:\n"
    "      args:\n"
    '        - \'BEGIN{print "line1"; fflush(); system("sleep 2.5"); '
    'print "line2" > "/dev/stderr"; fflush("/dev/stderr"); '
    'system("sleep 2.5"); print "line3"}\'\n'
)

_CREDENTIAL_ENV_VARS = (
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "CYBERDINER_TOKEN",
    "CYBERDINER_EXPO_URL",
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "NPM_TOKEN",
)


def _sandboxed_env(home_dir: Path, extra: dict[str, str] | None = None) -> dict[str, str]:
    env = {
        k: v
        for k, v in os.environ.items()
        if k not in _CREDENTIAL_ENV_VARS and not k.startswith("CIRCUITRY_")
    }
    env["HOME"] = str(home_dir)
    env.update(extra or {})
    return env


def _real_last_run_snapshot() -> tuple[bool, float, bytes] | None:
    """The real `~/.config/circuitry/last-run.json` -- never the fake
    home every subprocess below gets via `_sandboxed_env`'s own `HOME`
    override, `test_service_parity.py`'s own identical rationale for its
    `services` directory: this account's own `cof`/`electricity` runs
    write this file right now, and this module must never touch it.
    `None` when the file doesn't exist.
    """
    real_path = Path.home() / ".config" / "circuitry" / "last-run.json"
    if not real_path.is_file():
        return None
    stat = real_path.stat()
    return (True, stat.st_mtime, real_path.read_bytes())


@pytest.fixture(autouse=True)
def _guard_against_the_real_last_run_stash() -> Any:
    """Fails the test outright, rather than silently touching it, if
    anything in this module ever resolves `~/.config/circuitry/
    last-run.json` under this account's real home -- every test here
    must pass its own sandboxed `HOME` (`_sandboxed_env`) to every
    `cof`/`electricity` subprocess it starts instead."""
    before = _real_last_run_snapshot()
    yield
    after = _real_last_run_snapshot()
    assert after == before, (
        "a test in this module touched the real "
        "~/.config/circuitry/last-run.json"
    )


def _write_case(case_dir: Path, orchestration: str = ORCHESTRATION) -> None:
    case_dir.mkdir()
    (case_dir / "orchestration.yml").write_text(orchestration, encoding="utf-8")
    (case_dir / "config.json").write_text("{}", encoding="utf-8")


def _run_cof(
    case_dir: Path, home_dir: Path, *, args: list[str], env: dict[str, str] | None = None,
    orchestration: str = ORCHESTRATION,
) -> subprocess.CompletedProcess[str]:
    _write_case(case_dir, orchestration)
    cmd = [sys.executable, "-m", "circuitry.cli.app", "run", *args]
    return subprocess.run(
        cmd, cwd=case_dir, env=_sandboxed_env(home_dir, env), capture_output=True, text=True,
        timeout=30, check=False,
    )


def _run_electricity(
    binary: Path, case_dir: Path, home_dir: Path, *, args: list[str],
    env: dict[str, str] | None = None, orchestration: str = ORCHESTRATION,
) -> subprocess.CompletedProcess[str]:
    _write_case(case_dir, orchestration)
    cmd = [str(binary), "run", *args]
    return subprocess.run(
        cmd, cwd=case_dir, env=_sandboxed_env(home_dir, env), capture_output=True, text=True,
        timeout=30, check=False,
    )


def _effective_settings(stdout: str) -> dict:
    """`runtime.effective_settings` out of a successful run's own
    stdout JSON (no `--out` given) -- the one place `--adapter`/
    `--allow-capabilities` are observable when nothing in the document
    itself needs either."""
    return json.loads(stdout)["runtime"]["effective_settings"]


def _no_such_option_core(stderr: str) -> str:
    """The `No such option: <flag>` core of a usage-error's own text --
    on `cof run`, inside its own Rich panel (possibly followed by
    ` (Possible options: ...)`, stripped here, and possibly wrapped
    across lines at a narrow terminal width, so this joins the whole
    stderr into one line before searching); on `electricity run`, the
    one line after the blank line in its own plain frame
    (`print_run_usage_error`). DESIGN.md's own row covers why the rest
    of either frame isn't compared."""
    # Rich colours the panel where it decides the output supports it
    # (CI runners do), so drop ANSI styling before searching.
    plain = re.sub(r"\x1b\[[0-9;]*m", "", stderr)
    joined = " ".join(plain.replace("│", " ").split())
    match = re.search(r"No such option: \S+", joined)
    assert match, f"no 'No such option: ...' text in stderr: {stderr!r}"
    return match.group(0)


@pytest.fixture(scope="module")
def electricity_binary() -> Path:
    """The shared `electricity` binary -- see `harness.resolve_electricity_binary`."""
    binary, failure = harness.resolve_electricity_binary()
    if failure is not None:
        pytest.fail(failure)
    if binary is None:
        pytest.skip("cargo not available; electricity binary cannot be built")
    return binary


def test_a_basic_run_succeeds_with_the_same_exit_code_and_state_on_both_engines(
    tmp_path: Path, electricity_binary: Path,
) -> None:
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    args = ["orchestration.yml", "--config", "config.json"]

    cof_result = _run_cof(tmp_path / "cof_case", home_dir, args=args)
    electricity_result = _run_electricity(
        electricity_binary, tmp_path / "electricity_case", home_dir, args=args
    )

    assert cof_result.returncode == 0, cof_result.stderr
    assert electricity_result.returncode == 0, electricity_result.stderr
    assert json.loads(cof_result.stdout)["prime"]["ok"]["value"] == {}
    assert json.loads(electricity_result.stdout)["prime"]["ok"]["value"] == {}


def test_allow_capabilities_adapter_and_quiet_are_accepted_on_both_engines(
    tmp_path: Path, electricity_binary: Path,
) -> None:
    """None of the three options this issue adds change a plain path
    run's own document output on either engine (`SHELL_ORCHESTRATION`'s
    own docstring) -- but `--adapter`/`--allow-capabilities` are still
    observable in `runtime.effective_settings`, compared here so a
    build that silently drops either (deletes `adapter_override: ...`
    at the real call site, say) fails this test, not just a build that
    can't parse them at all."""
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    args = [
        "orchestration.yml", "--config", "config.json",
        "--allow-capabilities", "shell,network,shell",
        "--adapter", "claude_code",
        "--quiet",
    ]

    cof_result = _run_cof(tmp_path / "cof_case", home_dir, args=args)
    electricity_result = _run_electricity(
        electricity_binary, tmp_path / "electricity_case", home_dir, args=args
    )

    assert cof_result.returncode == 0, cof_result.stderr
    assert electricity_result.returncode == 0, electricity_result.stderr

    cof_settings = _effective_settings(cof_result.stdout)
    electricity_settings = _effective_settings(electricity_result.stdout)
    assert cof_settings["adapter"] == "claude_code"
    assert electricity_settings["adapter"] == "claude_code"
    assert cof_settings["sources"]["adapter"] == "cli"
    assert electricity_settings["sources"]["adapter"] == "cli"
    # Deduplicated and sorted on both engines -- a repeated name must
    # not survive as a literal duplicate in state.
    assert cof_settings["runtime"]["_capability_allow"] == ["network", "shell"]
    assert electricity_settings["runtime"]["_capability_allow"] == ["network", "shell"]


#: Each layer that can name an adapter and a model, with an adapter of its own.
MODEL_LAYERS = ("home", "project", "env", "document", "step", "flag")


@pytest.mark.parametrize("in_document", ["", "adapter", "model", "adapter model"])
@pytest.mark.parametrize("on_command_line", ["", "adapter", "model", "adapter model"])
def test_which_adapter_and_model_count_is_the_same_on_both_engines(
    tmp_path: Path, electricity_binary: Path, on_command_line: str, in_document: str,
) -> None:
    """`--adapter` and `--model`, a document's own and a step's own,
    `CIRCUITRY_ADAPTER`/`CIRCUITRY_MODEL`, a trusted project config and the
    general settings (issue #1178)."""
    home_dir = tmp_path / "home"
    settings_file = home_dir / ".config" / "circuitry" / "config.json"
    settings_file.parent.mkdir(parents=True)
    replies = tmp_path / "replies.json"
    replies.write_text(json.dumps({"prime.plain": [{"text": "a"}], "prime.own": [{"text": "b"}]}), encoding="utf-8")
    aliases = {
        f"{layer}_adapter": {"adapter": "scripted", "replies_file": str(replies)}
        for layer in MODEL_LAYERS
    }

    def named(layer: str, keys: str) -> dict[str, str]:
        return {key: f"{layer}_{key}" for key in keys.split()}

    general = {f"default_{key}": name for key, name in named("home", "adapter model").items()}
    settings_file.write_text(
        json.dumps({**general, "runtime": {"adapters": aliases}}), encoding="utf-8"
    )
    document = {
        **named("document", in_document),
        "effects": [
            {"type": "prompt", "name": "plain", "template": "a"},
            {
                "type": "prompt", "name": "own", "template": "b",
                "provider": "step_adapter", "model": "step_model",
            },
        ],
    }
    args = ["doc.yml"]
    for key, name in named("flag", on_command_line).items():
        args += [f"--{key}", name]
    seen = set()
    for in_env in ("", "model", "adapter model"):
        for in_project in ("", "adapter model"):
            case_dir = tmp_path / f"{in_env}-{in_project}".replace(" ", "+")
            case_dir.mkdir()
            (case_dir / "doc.yml").write_text(json.dumps(document), encoding="utf-8")
            if in_project:
                config = {
                    f"default_{key}": name for key, name in named("project", in_project).items()
                }
                project = case_dir / "circuitry.config.json"
                project.write_text(
                    json.dumps({**config, "runtime": {"adapters": aliases}}), encoding="utf-8"
                )
                trusted = subprocess.run(
                    [sys.executable, "-m", "circuitry.cli.app", "trust", str(project), "--yes"],
                    cwd=case_dir, env=_sandboxed_env(home_dir), capture_output=True, text=True,
                    timeout=30, check=False,
                )
                assert trusted.returncode == 0, trusted.stdout + trusted.stderr
            env = {f"CIRCUITRY_{k.upper()}": v for k, v in named("env", in_env).items()}
            states = []
            for engine in ENGINES:
                result = subprocess.run(
                    _cmd(engine, electricity_binary, [*args, "--out", f"{engine}.json"]),
                    cwd=case_dir, env=_sandboxed_env(home_dir, env), capture_output=True,
                    text=True, timeout=30, check=False,
                )
                assert result.returncode == 0, (engine, result.stdout, result.stderr)
                state = json.loads((case_dir / f"{engine}.json").read_text(encoding="utf-8"))
                states.append(state)
            cof, electricity = states
            settings = [state["runtime"]["effective_settings"] for state in states]
            for one in settings:
                del one["out"]
            assert settings[0] == settings[1], (in_env, in_project)
            for step in ("plain", "own"):
                used = [
                    (state["prime"][step]["meta"]["adapter"], state["prime"][step]["meta"]["model"])
                    for state in states
                ]
                assert used[0] == used[1], (step, in_env, in_project)
            assert used[0] == ("step_adapter", "step_model")
            plain = cof["prime"]["plain"]["meta"]
            assert (plain["adapter"], plain["model"]) == (
                settings[0]["adapter"], settings[0]["model"],
            )
            assert electricity["prime"]["plain"]["value"] == "a"
            seen.add((settings[0]["adapter"], settings[0]["model"]))
    # The command line first, then the document; only below them the rest.
    above = {**named("document", in_document), **named("flag", on_command_line)}
    for adapter, model in seen:
        assert adapter == above.get("adapter", adapter) and model == above.get("model", model)
    assert len({adapter for adapter, _ in seen}) == (1 if "adapter" in above else 3)
    assert len({model for _, model in seen}) == (1 if "model" in above else 3)


def test_a_model_on_the_command_line_brings_its_thinking_level_on_both_engines(
    tmp_path: Path, electricity_binary: Path,
) -> None:
    """pi would take `--thinking`, which the setting becomes, before the level
    that stands behind the model's name."""
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    fake = tmp_path / "pi"
    fake.write_text(
        f"#!{sys.executable}\n"
        "import json, sys\n"
        "said = ' '.join(sys.argv[sys.argv.index('--model'):-2])\n"
        "usage = {'input': 1, 'output': 1, 'cost': {'total': 0}}\n"
        "message = {'role': 'assistant', 'content': [{'type': 'text', 'text': said}],\n"
        "           'stopReason': 'stop', 'usage': usage}\n"
        "print(json.dumps({'type': 'message_end', 'message': message}))\n",
        encoding="utf-8",
    )
    fake.chmod(0o755)
    config = {"runtime": {"adapters": {"pi": {"binary": str(fake), "thinking": "high"}}}}
    for engine in ENGINES:
        case_dir = tmp_path / engine
        case_dir.mkdir()
        (case_dir / "config.json").write_text(json.dumps(config), encoding="utf-8")
        document = "effects: [{type: prompt, name: say, template: Hello}]"
        (case_dir / "doc.yml").write_text(document, encoding="utf-8")
        for model, said in (("a/b", "--model a/b --thinking high"), ("a/b:low", "--model a/b:low")):
            args = ["doc.yml", "--config", "config.json", "--adapter", "pi", "--model", model]
            result = _run(engine, electricity_binary, case_dir, home_dir, args)
            assert result.returncode == 0, (engine, result.stdout, result.stderr)
            assert json.loads(result.stdout)["prime"]["say"]["value"] == said, engine


HASH = "{type: tool, name: %s, provider: %s, params: {input: abc, algoritm: md5}}"

#: The `Warning:` of each name that no tool has.
MISSPELLED = [
    f"{place}the tool 'hash' has no parameter 'algoritm' — did you mean 'algorithm'? "
    "As written it is ignored."
    for place in (
        "effects[0]: ", "effects[5].inline: effects[0]: ", "used.yml: effects[0]: ",
        "sub/deep.yml: effects[0]: ",
    )
]


def test_a_misspelled_parameter_is_said_once_and_before_the_first_step_on_both_engines(
    tmp_path: Path, electricity_binary: Path,
) -> None:
    """In the words of `cof check`, and nothing else that a check warns of
    (issue #1267)."""
    case_dir = tmp_path / "case"
    (case_dir / "sub").mkdir(parents=True)
    (case_dir / "doc.yml").write_text(
        "effects:\n"
        f"  - {HASH % ('own', 'hash')}\n"
        # The run says this in the moment in which it happens.
        "  - {type: dynamic, name: group, on_error: continue, effects: ["
        "{type: tool, name: fails, provider: fs, params: {mode: open, path: a}}]}\n"
        "  - {type: loop, name: twice, each: {in: input.rows, as: row}, body: ["
        "{type: use, name: used, path: used.yml}]}\n"
        "  - {type: use, name: again, path: used.yml}\n"
        "  - {type: tool, name: other_mode, provider: json, params: {input: '[1]', indent: 2}}\n"
        "  - type: use\n    name: text\n    inline: |\n"
        f"      effects: [{HASH % ('in_text', 'hash')}]\n"
        f"  - {HASH % ('of_the_profile', 'uuid')}\n"
        "  - {type: use, name: turned_off, path: off.yml}\n",
        encoding="utf-8",
    )
    (case_dir / "used.yml").write_text(
        f"effects:\n  - {HASH % ('a', 'hash')}\n"
        "  - {type: use, name: deep, path: sub/deep.yml}\n",
        encoding="utf-8",
    )
    for name in ("sub/deep.yml", "off.yml"):
        text = f"effects:\n  - {HASH % ('a', 'hash')}\n"
        (case_dir / name).write_text(text, encoding="utf-8")
    profile = {"effects": {"of_the_profile": {"provider": "clock"}, "turned_off": {"enabled": False}}}
    (case_dir / "profiles").mkdir()
    (case_dir / "profiles" / "p.yaml").write_text(json.dumps(profile), encoding="utf-8")
    (case_dir / "state.json").write_text('{"input": {"rows": [1, 2]}}', encoding="utf-8")
    args = ["doc.yml", "--state", "state.json", "--out", "out.json", "--profile"]
    for engine, name in (("cof", "p"), ("electricity", "profiles/p.yaml")):
        said = _run(engine, electricity_binary, case_dir, tmp_path / "home", [*args, name])
        assert said.returncode == 0, (engine, said.stdout, said.stderr)
        lines = said.stderr.splitlines()
        assert lines[:4] == [f"Warning: {sentence}" for sentence in MISSPELLED], engine
        assert [line[:24] for line in lines[4:]] == ["WARNING: Dynamic 'group'"], engine
        assert json.loads(said.stdout)["warnings"] == MISSPELLED, engine
    checked = subprocess.run(
        [sys.executable, "-m", "circuitry.cli.app", "check", "doc.yml", "--json"],
        cwd=case_dir, env=_sandboxed_env(tmp_path / "home"), capture_output=True, text=True,
        timeout=30, check=False,
    )
    warnings = json.loads(checked.stdout)["warnings"]
    assert [each for each in warnings if each in MISSPELLED] == MISSPELLED
    assert any("'indent'" in each for each in warnings)


def test_a_document_needing_a_capability_runs_without_allow_capabilities_on_either_engine(
    tmp_path: Path, electricity_binary: Path,
) -> None:
    """An *ordinary* path run (outside the library cache directory) is
    never gated on capability consent at all
    (`cli/document_consent.py::enforce_consent`'s own
    `gate_whole_document` is false for it): `--allow-capabilities`
    being absent never refuses `SHELL_ORCHESTRATION` on `cof run`, so
    the same is true, by construction, of `electricity run`. The one
    exception -- a path resolving *inside* the cache directory -- is
    `test_a_document_inside_the_library_cache_path_is_gated_on_both_engines`
    below."""
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    args = ["orchestration.yml", "--config", "config.json"]

    cof_result = _run_cof(
        tmp_path / "cof_case", home_dir, args=args, orchestration=SHELL_ORCHESTRATION
    )
    electricity_result = _run_electricity(
        electricity_binary, tmp_path / "electricity_case", home_dir, args=args,
        orchestration=SHELL_ORCHESTRATION,
    )

    assert cof_result.returncode == 0, cof_result.stderr
    assert electricity_result.returncode == 0, electricity_result.stderr


def test_missing_orchestration_fails_the_same_way_on_both_engines(
    tmp_path: Path, electricity_binary: Path,
) -> None:
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    args = ["--config", "config.json"]

    cof_result = _run_cof(tmp_path / "cof_case", home_dir, args=args)
    electricity_result = _run_electricity(
        electricity_binary, tmp_path / "electricity_case", home_dir, args=args
    )

    # cof's own stdout carries a second line electricity's doesn't --
    # `Tip: run cof list to see available orchestrations.` (DESIGN.md's
    # own row: electricity has no `list` subcommand for it to name) --
    # so only the `Error: ...` line itself, not the whole of stdout,
    # is compared.
    expected = "Error: Missing orchestration. Use --last or provide a path/name."
    assert cof_result.returncode == 1, cof_result.stderr
    assert electricity_result.returncode == 1, electricity_result.stderr
    assert cof_result.stdout.splitlines()[0] == expected
    assert electricity_result.stdout == expected + "\n"


def test_orchestration_not_found_fails_with_the_same_message_on_both_engines(
    tmp_path: Path, electricity_binary: Path,
) -> None:
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    args = ["does-not-exist.yml", "--config", "config.json"]

    cof_result = _run_cof(tmp_path / "cof_case", home_dir, args=args)
    electricity_result = _run_electricity(
        electricity_binary, tmp_path / "electricity_case", home_dir, args=args
    )

    # Same Tip-line divergence as the missing-orchestration case above.
    expected = "Error: Orchestration not found: does-not-exist.yml"
    assert cof_result.returncode == 1, cof_result.stderr
    assert electricity_result.returncode == 1, electricity_result.stderr
    assert cof_result.stdout.splitlines()[0] == expected
    assert electricity_result.stdout == expected + "\n"


def test_an_unknown_option_fails_with_exit_code_2_on_both_engines(
    tmp_path: Path, electricity_binary: Path,
) -> None:
    """cof run's own usage-error frame is a Rich panel whose exact
    rendering (box width, close-match suggestions) depends on the
    terminal/`COLUMNS` and is never byte-stable even across two real
    `cof run` invocations (DESIGN.md's own row) -- so only the
    `No such option: --bogus` core inside it, not the whole frame, is
    compared, alongside the exit code."""
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    args = ["orchestration.yml", "--config", "config.json", "--bogus"]

    cof_result = _run_cof(tmp_path / "cof_case", home_dir, args=args)
    electricity_result = _run_electricity(
        electricity_binary, tmp_path / "electricity_case", home_dir, args=args
    )

    assert cof_result.returncode == 2, cof_result.stderr
    assert electricity_result.returncode == 2, electricity_result.stderr
    assert _no_such_option_core(cof_result.stderr) == _no_such_option_core(
        electricity_result.stderr
    )


def test_short_version_and_help_flags_are_unknown_options_under_run_on_both_engines(
    tmp_path: Path, electricity_binary: Path,
) -> None:
    """`cof run` has no `-V`/`--version`/`-h` of its own at all -- each
    is itself an unrecognized option there, unlike the legacy form."""
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    for flag in ("-V", "--version", "-h"):
        args = ["orchestration.yml", "--config", "config.json", flag]
        cof_result = _run_cof(tmp_path / f"cof_case_{flag}", home_dir, args=args)
        electricity_result = _run_electricity(
            electricity_binary, tmp_path / f"electricity_case_{flag}", home_dir, args=args
        )
        assert cof_result.returncode == 2, (flag, cof_result.stderr)
        assert electricity_result.returncode == 2, (flag, electricity_result.stderr)
        assert _no_such_option_core(cof_result.stderr) == _no_such_option_core(
            electricity_result.stderr
        ), flag


def test_config_discovery_finds_a_trusted_project_config_with_no_config_flag(
    tmp_path: Path, electricity_binary: Path,
) -> None:
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    env = {"CIRCUITRY_TRUST_PROJECT_CONFIG": "1"}

    def prepare(case_dir: Path) -> None:
        case_dir.mkdir()
        (case_dir / "orchestration.yml").write_text(ORCHESTRATION, encoding="utf-8")
        (case_dir / "circuitry.config.json").write_text(
            '{"default_model": "project-model"}', encoding="utf-8"
        )

    cof_case = tmp_path / "cof_case"
    electricity_case = tmp_path / "electricity_case"
    prepare(cof_case)
    prepare(electricity_case)

    cof_result = subprocess.run(
        [sys.executable, "-m", "circuitry.cli.app", "run", "orchestration.yml"],
        cwd=cof_case, env=_sandboxed_env(home_dir, env), capture_output=True, text=True,
        timeout=30, check=False,
    )
    electricity_result = subprocess.run(
        [str(electricity_binary), "run", "orchestration.yml"],
        cwd=electricity_case, env=_sandboxed_env(home_dir, env), capture_output=True, text=True,
        timeout=30, check=False,
    )

    assert cof_result.returncode == 0, cof_result.stderr
    assert electricity_result.returncode == 0, electricity_result.stderr
    # Not just a successful exit -- the discovered file's own setting
    # must actually have been applied (a build that silently ignored
    # the discovered file would also exit 0 here).
    assert _effective_settings(cof_result.stdout)["model"] == "project-model"
    assert _effective_settings(electricity_result.stdout)["model"] == "project-model"


def test_config_discovery_skips_an_untrusted_project_config_with_the_same_warning(
    tmp_path: Path, electricity_binary: Path,
) -> None:
    home_dir = tmp_path / "home"
    home_dir.mkdir()

    def prepare(case_dir: Path) -> None:
        case_dir.mkdir()
        (case_dir / "orchestration.yml").write_text(ORCHESTRATION, encoding="utf-8")
        (case_dir / "circuitry.config.json").write_text(
            '{"default_model": "project-model"}', encoding="utf-8"
        )

    cof_case = tmp_path / "cof_case"
    electricity_case = tmp_path / "electricity_case"
    prepare(cof_case)
    prepare(electricity_case)

    cof_result = subprocess.run(
        [sys.executable, "-m", "circuitry.cli.app", "run", "orchestration.yml"],
        cwd=cof_case, env=_sandboxed_env(home_dir), capture_output=True, text=True,
        timeout=30, check=False,
    )
    electricity_result = subprocess.run(
        [str(electricity_binary), "run", "orchestration.yml"],
        cwd=electricity_case, env=_sandboxed_env(home_dir), capture_output=True, text=True,
        timeout=30, check=False,
    )

    assert cof_result.returncode == 0, cof_result.stderr
    assert electricity_result.returncode == 0, electricity_result.stderr

    def skip_line(stderr: str) -> str:
        for line in stderr.splitlines():
            if "Skipped project config" in line:
                return line
        raise AssertionError(f"no skip warning in stderr: {stderr!r}")

    cof_warning = skip_line(cof_result.stderr)
    electricity_warning = skip_line(electricity_result.stderr)
    assert "not trusted" in cof_warning
    assert cof_warning.replace(str(cof_case), "") == electricity_warning.replace(
        str(electricity_case), ""
    )
    # The skip isn't merely reported -- the skipped file's own setting
    # must not have been applied either, on either engine.
    assert _effective_settings(cof_result.stdout)["model"] != "project-model"
    assert _effective_settings(electricity_result.stdout)["model"] != "project-model"


def test_circuitry_config_env_var_is_honored_with_no_config_flag(
    tmp_path: Path, electricity_binary: Path,
) -> None:
    home_dir = tmp_path / "home"
    home_dir.mkdir()

    cof_case = tmp_path / "cof_case"
    electricity_case = tmp_path / "electricity_case"
    _write_case(cof_case)
    _write_case(electricity_case)
    cof_env_config = cof_case / "env-config.json"
    cof_env_config.write_text('{"default_model": "env-var-model"}', encoding="utf-8")
    electricity_env_config = electricity_case / "env-config.json"
    electricity_env_config.write_text('{"default_model": "env-var-model"}', encoding="utf-8")

    cof_result = subprocess.run(
        [sys.executable, "-m", "circuitry.cli.app", "run", "orchestration.yml"],
        cwd=cof_case,
        env=_sandboxed_env(home_dir, {"CIRCUITRY_CONFIG": str(cof_env_config)}),
        capture_output=True, text=True, timeout=30, check=False,
    )
    electricity_result = subprocess.run(
        [str(electricity_binary), "run", "orchestration.yml"],
        cwd=electricity_case,
        env=_sandboxed_env(home_dir, {"CIRCUITRY_CONFIG": str(electricity_env_config)}),
        capture_output=True, text=True, timeout=30, check=False,
    )

    assert cof_result.returncode == 0, cof_result.stderr
    assert electricity_result.returncode == 0, electricity_result.stderr
    # `config.json` (`_write_case`'s own default) must never have been
    # read instead -- only `CIRCUITRY_CONFIG`'s own file.
    assert _effective_settings(cof_result.stdout)["model"] == "env-var-model"
    assert _effective_settings(electricity_result.stdout)["model"] == "env-var-model"


def test_the_legacy_positional_form_is_still_a_working_alias_for_electricity(
    tmp_path: Path, electricity_binary: Path,
) -> None:
    home_dir = tmp_path / "home"
    home_dir.mkdir()

    cof_result = _run_cof(
        tmp_path / "cof_case", home_dir, args=["orchestration.yml", "--config", "config.json"]
    )
    case_dir = tmp_path / "electricity_case"
    _write_case(case_dir)
    electricity_result = subprocess.run(
        [str(electricity_binary), "config.json", "orchestration.yml"],
        cwd=case_dir, env=_sandboxed_env(home_dir), capture_output=True, text=True,
        timeout=30, check=False,
    )

    assert cof_result.returncode == 0, cof_result.stderr
    assert electricity_result.returncode == 0, electricity_result.stderr
    assert (
        json.loads(cof_result.stdout)["prime"]["ok"]["value"]
        == json.loads(electricity_result.stdout)["prime"]["ok"]["value"]
    )


def test_label_flag_overrides_the_document_and_is_not_rendered_on_either_engine(
    tmp_path: Path, electricity_binary: Path,
) -> None:
    """`--label TEXT` (#752) is `cof run`/`electricity run`-only: literal
    text, never rendered, that wins over the document's own top-level
    `name:` template (#908) -- compared through `runtime.last_run.label` in
    each engine's own `--out`, since this orchestration has no `--out`
    of its own on either (the state JSON on stdout carries it too)."""
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    labelled_orchestration = "name: 'from the document'\n" + ORCHESTRATION
    args = [
        "orchestration.yml", "--config", "config.json",
        "--label", "{{input.ticket}}",
    ]

    cof_result = _run_cof(
        tmp_path / "cof_case", home_dir, args=args, orchestration=labelled_orchestration
    )
    electricity_result = _run_electricity(
        electricity_binary, tmp_path / "electricity_case", home_dir, args=args,
        orchestration=labelled_orchestration,
    )

    assert cof_result.returncode == 0, cof_result.stderr
    assert electricity_result.returncode == 0, electricity_result.stderr
    cof_state = json.loads(cof_result.stdout)
    electricity_state = json.loads(electricity_result.stdout)
    assert cof_state["runtime"]["last_run"]["label"] == "{{input.ticket}}"
    assert electricity_state["runtime"]["last_run"]["label"] == "{{input.ticket}}"


def test_a_document_inside_the_library_cache_path_is_gated_on_both_engines(
    tmp_path: Path, electricity_binary: Path,
) -> None:
    """The one exception to `SHELL_ORCHESTRATION`'s own "never gated"
    rule above: a path resolving inside the library cache directory
    (`CIRCUITRY_CACHE_DIR`/`XDG_CACHE_HOME`/`~/.cache/circuitry/
    library`) names the exact same fetched content a library-name run
    would, so it is gated exactly as if it were one (issue #337) -- on
    both engines now (issue #728's own cache-path port). Refused
    without `--allow-capabilities`, with the reference's own text and
    exit code; allowed once it covers what the document needs."""
    home_dir = tmp_path / "home"
    home_dir.mkdir()

    def prepare(case_dir: Path) -> Path:
        cache_dir = case_dir / "cache"
        library_dir = cache_dir / "circuitry" / "library" / "src"
        library_dir.mkdir(parents=True)
        doc = library_dir / "doc.yml"
        doc.write_text(SHELL_ORCHESTRATION, encoding="utf-8")
        (case_dir / "config.json").write_text("{}", encoding="utf-8")
        return doc

    cof_case = tmp_path / "cof_case"
    electricity_case = tmp_path / "electricity_case"
    cof_case.mkdir()
    electricity_case.mkdir()
    cof_doc = prepare(cof_case)
    electricity_doc = prepare(electricity_case)

    def run(
        case_dir: Path, doc: Path, *, cmd: list[str], extra_args: list[str]
    ) -> subprocess.CompletedProcess[str]:
        env = _sandboxed_env(home_dir, {"XDG_CACHE_HOME": str(case_dir / "cache")})
        return subprocess.run(
            [*cmd, str(doc), "--config", "config.json", *extra_args],
            cwd=case_dir, env=env, capture_output=True, text=True, timeout=30, check=False,
        )

    cof_refused = run(
        cof_case, cof_doc, cmd=[sys.executable, "-m", "circuitry.cli.app", "run"], extra_args=[]
    )
    electricity_refused = run(
        electricity_case, electricity_doc, cmd=[str(electricity_binary), "run"], extra_args=[]
    )
    assert cof_refused.returncode == 1, cof_refused.stderr
    assert electricity_refused.returncode == 1, electricity_refused.stderr
    cof_error = json.loads(cof_refused.stdout)["error"]
    electricity_error = json.loads(electricity_refused.stdout)["error"]
    expected = (
        f"'{cof_doc}' needs capabilities nobody has consented to: shell. Run "
        f"`cof trust {cof_doc}` to review and approve it, or pass "
        "`--allow-capabilities shell` for a scripted/CI run."
    )
    assert cof_error == expected
    assert electricity_error == expected.replace(str(cof_doc), str(electricity_doc))

    cof_allowed = run(
        cof_case,
        cof_doc,
        cmd=[sys.executable, "-m", "circuitry.cli.app", "run"],
        extra_args=["--allow-capabilities", "shell"],
    )
    electricity_allowed = run(
        electricity_case,
        electricity_doc,
        cmd=[str(electricity_binary), "run"],
        extra_args=["--allow-capabilities", "shell"],
    )
    assert cof_allowed.returncode == 0, cof_allowed.stderr
    assert electricity_allowed.returncode == 0, electricity_allowed.stderr
    # Whose settings they are, the document doesn't get to see (#1004).
    assert _effective_settings(cof_allowed.stdout)["runtime"] == {}
    assert _effective_settings(electricity_allowed.stdout)["runtime"] == {}


def _poll_live_state(
    proc: subprocess.Popen[str], live_path: Path, *, timeout: float = 30.0,
) -> tuple[list[dict], int]:
    """Samples *live_path* at ~10ms while *proc* runs, returning every
    distinct JSON-decoded version seen plus the process's own exit
    code -- the Python-side counterpart of
    `electricity/crates/electricity-cli/tests/live_state.rs::
    observe_live_state`, polling a real file on disk rather than
    reaching into either engine's own internals."""
    observations: list[dict] = []
    last_text: str | None = None

    def sample() -> None:
        nonlocal last_text
        if not live_path.exists():
            return
        try:
            text = live_path.read_text(encoding="utf-8")
        except OSError:
            return
        if not text or text == last_text:
            return
        try:
            parsed = json.loads(text)
        except json.JSONDecodeError:
            return
        observations.append(parsed)
        last_text = text

    deadline = time.monotonic() + timeout
    while True:
        sample()
        returncode = proc.poll()
        if returncode is not None:
            break
        assert time.monotonic() < deadline, "process did not exit within the bounded timeout"
        time.sleep(0.01)
    # One more read right after exit, same rationale as the Rust
    # helper: the final `close()` write may have landed in the gap
    # between the last poll and `proc.poll()` observing the exit.
    sample()
    return observations, returncode


def _slow_awk_live_checkpoint(observations: list[dict]) -> dict | None:
    """The first observed `prime.slow_awk.meta.live` with `line1` in
    its stdout tail and nothing in its stderr tail yet -- a single,
    deterministic point in the run (well before `line2`/`line3`) that
    both engines pass through, so comparing it is comparing the same
    moment on each side, not two independently-timed samples."""
    for parsed in observations:
        live = parsed.get("prime", {}).get("slow_awk", {}).get("meta", {}).get("live")
        if live is None:
            continue
        stdout_tail = live.get("stdout_tail", "")
        stderr_tail = live.get("stderr_tail", "")
        if "line1" in stdout_tail and "line2" not in stdout_tail and stderr_tail == "":
            return live
    return None


def test_a_running_tools_meta_live_tail_matches_byte_for_byte_on_both_engines(
    tmp_path: Path, electricity_binary: Path,
) -> None:
    """Issue #741/#751's own cross-engine parity requirement: while the
    same slow `awk` step runs, both engines' `--live-state` must show
    the same `stdout_tail`/`stderr_tail`/`stdout_bytes`/`stderr_bytes`
    at the same point in the run (`_slow_awk_live_checkpoint`), apart
    from timestamps. #751 ported `on_live` to cof's own
    `GenericSubprocessTool` path, so this runs for real on both
    engines now -- a cof that publishes nothing is a real failure
    here, never a skip."""
    home_dir = tmp_path / "home"
    home_dir.mkdir()

    def run_and_sample(
        binary_args: list[str], case_dir: Path, live_path: Path
    ) -> tuple[list[dict], int]:
        _write_case(case_dir, SLOW_AWK_ORCHESTRATION)
        proc = subprocess.Popen(
            [*binary_args, "--live-state", str(live_path)],
            cwd=case_dir, env=_sandboxed_env(home_dir), stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, text=True,
        )
        try:
            observations, returncode = _poll_live_state(proc, live_path)
        finally:
            proc.communicate(timeout=5)
        return observations, returncode

    cof_observations, cof_returncode = run_and_sample(
        [sys.executable, "-m", "circuitry.cli.app", "run", "orchestration.yml", "--config", "config.json"],
        tmp_path / "cof_case",
        tmp_path / "cof_live.json",
    )
    assert cof_returncode == 0

    cof_checkpoint = _slow_awk_live_checkpoint(cof_observations)
    assert cof_checkpoint is not None, (
        "cof never published a prime.slow_awk.meta.live with line1 alone; observed "
        f"{len(cof_observations)} version(s): {cof_observations!r}"
    )

    electricity_observations, electricity_returncode = run_and_sample(
        [str(electricity_binary), "run", "orchestration.yml", "--config", "config.json"],
        tmp_path / "electricity_case",
        tmp_path / "electricity_live.json",
    )
    assert electricity_returncode == 0

    electricity_checkpoint = _slow_awk_live_checkpoint(electricity_observations)
    assert electricity_checkpoint is not None, (
        "electricity never published a prime.slow_awk.meta.live with line1 alone"
    )

    for key in ("stdout_tail", "stderr_tail", "stdout_bytes", "stderr_bytes"):
        assert cof_checkpoint[key] == electricity_checkpoint[key], key


# --- issue #760: the `--last`/`--resume last` stash, shared by both engines ---

ENGINES = ("cof", "electricity")

#: A document with a declared input, so a plain `-e` round-trips into
#: `state.input.topic` without the orchestration having to route it
#: through a tool first -- the stash's own replay is what these tests
#: check, not any particular tool's behavior.
LAST_STASH_ORCHESTRATION = (
    "interface:\n  inputs:\n    topic: {type: string, default: 'none'}\n"
    "effects:\n  - name: ok\n    type: tool\n    provider: json\n"
    "    params: {mode: parse, input: '{}'}\n"
)

#: step1 always succeeds, step2 always fails -- `--resume last` must
#: reach step2 again (proving the source resolution worked) without
#: re-dispatching step1 (proving the skip-and-continue behaviour did
#: too), the same split `tests/cli/test_run_resume.py`'s own cof-only
#: tests use.
LAST_STASH_RESUME_ORCHESTRATION = (
    "effects:\n"
    "  - name: step1\n    type: tool\n    provider: uuid\n"
    "  - name: step2\n    type: tool\n    provider: json\n"
    "    params: {mode: parse, input: 'not valid json'}\n"
)


def _cmd(engine: str, binary: Path, args: list[str]) -> list[str]:
    if engine == "cof":
        return [sys.executable, "-m", "circuitry.cli.app", "run", *args]
    return [str(binary), "run", *args]


def _run(
    engine: str, binary: Path, case_dir: Path, home_dir: Path, args: list[str],
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        _cmd(engine, binary, args), cwd=case_dir, env=_sandboxed_env(home_dir),
        capture_output=True, text=True, timeout=30, check=False,
    )


def _write_last_stash_case(case_dir: Path, orchestration: str) -> None:
    case_dir.mkdir()
    (case_dir / "orchestration.yml").write_text(orchestration, encoding="utf-8")
    (case_dir / "config.json").write_text("{}", encoding="utf-8")


@pytest.mark.parametrize("replay_engine", ENGINES)
@pytest.mark.parametrize("write_engine", ENGINES)
def test_last_replays_the_same_run_regardless_of_which_engine_wrote_or_reads_the_stash(
    tmp_path: Path, electricity_binary: Path, write_engine: str, replay_engine: str,
) -> None:
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    case_dir = tmp_path / "case"
    _write_last_stash_case(case_dir, LAST_STASH_ORCHESTRATION)

    written = _run(
        write_engine, electricity_binary, case_dir, home_dir,
        ["orchestration.yml", "--config", "config.json", "-e", "topic=widgets", "--out", "out.json"],
    )
    assert written.returncode == 0, (write_engine, written.stdout, written.stderr)

    replayed = _run(replay_engine, electricity_binary, case_dir, home_dir, ["--last"])
    assert replayed.returncode == 0, (replay_engine, replayed.stdout, replayed.stderr)

    state = json.loads((case_dir / "out.json").read_text(encoding="utf-8"))
    assert state["input"]["topic"] == "widgets"


def test_a_success_with_out_prints_the_same_object_on_both_engines(
    tmp_path: Path, electricity_binary: Path,
) -> None:
    """#1113: it printed nothing, and only a failure said what became of the run."""
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    case_dir = tmp_path / "case"
    _write_last_stash_case(case_dir, LAST_STASH_ORCHESTRATION)
    args = ["orchestration.yml", "--config", "config.json", "--out", "out.json", "-e", "topic=a"]
    printed = {
        engine: _run(engine, electricity_binary, case_dir, home_dir, args).stdout
        for engine in ENGINES
    }
    assert printed["cof"] == printed["electricity"]
    assert json.loads(printed["cof"]) == {
        "ok": True, "error": None, "warnings": [], "state_out": "out.json",
    }
    for quiet in ([*args, "--quiet"], ["--last", "--quiet"]):
        for engine in ENGINES:
            assert _run(engine, electricity_binary, case_dir, home_dir, quiet).stdout == ""


@pytest.mark.parametrize("engine", ENGINES)
def test_last_counts_an_option_that_says_where_the_run_is_saved(
    tmp_path: Path, electricity_binary: Path, engine: str,
) -> None:
    """#1113: `--out` beside `--last` was ignored without a word."""
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    case_dir = tmp_path / "case"
    _write_last_stash_case(case_dir, LAST_STASH_ORCHESTRATION)
    _run(
        "cof", electricity_binary, case_dir, home_dir,
        ["orchestration.yml", "--config", "config.json", "-e", "topic=widgets", "--out", "out.json"],
    )
    (case_dir / "out.json").unlink()

    replayed = _run(
        engine, electricity_binary, case_dir, home_dir,
        ["--last", "--out", "other.json", "--label", "again"],
    )

    assert replayed.returncode == 0, (engine, replayed.stdout, replayed.stderr)
    assert not (case_dir / "out.json").exists()
    state = json.loads((case_dir / "other.json").read_text(encoding="utf-8"))
    assert state["input"]["topic"] == "widgets"
    assert state["runtime"]["last_run"]["label"] == "again"
    stash_path = home_dir / ".config" / "circuitry" / "last-run.json"
    stash = json.loads(stash_path.read_text(encoding="utf-8"))
    assert (stash["out"], stash["label"]) == ("other.json", "again")
    assert stash["env_vars"] == ["topic=widgets"]

    plain = _run(engine, electricity_binary, case_dir, home_dir, ["--last"])
    assert plain.returncode == 0
    assert json.loads(stash_path.read_text(encoding="utf-8")) == stash


@pytest.mark.parametrize("replay_engine", ENGINES)
@pytest.mark.parametrize("write_engine", ENGINES)
def test_last_has_the_model_of_the_last_run_on_either_engine(
    tmp_path: Path, electricity_binary: Path, write_engine: str, replay_engine: str,
) -> None:
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    case_dir = tmp_path / "case"
    _write_last_stash_case(case_dir, ORCHESTRATION)
    written = _run(
        write_engine, electricity_binary, case_dir, home_dir,
        ["orchestration.yml", "--config", "config.json", "--adapter", "pi", "--model", "a/b:low"],
    )
    assert written.returncode == 0, (written.stdout, written.stderr)
    args = ["--last", "--out", "again.json"]
    replayed = _run(replay_engine, electricity_binary, case_dir, home_dir, args)
    assert replayed.returncode == 0, (replayed.stdout, replayed.stderr)
    settings = json.loads((case_dir / "again.json").read_text(encoding="utf-8"))
    settings = settings["runtime"]["effective_settings"]
    assert (settings["adapter"], settings["model"]) == ("pi", "a/b:low")
    assert (settings["sources"]["adapter"], settings["sources"]["model"]) == ("cli", "cli")


@pytest.mark.parametrize("engine", ENGINES)
def test_last_refuses_what_would_make_it_another_run(
    tmp_path: Path, electricity_binary: Path, engine: str,
) -> None:
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    case_dir = tmp_path / "case"
    _write_last_stash_case(case_dir, LAST_STASH_ORCHESTRATION)
    result = _run(
        engine, electricity_binary, case_dir, home_dir,
        [
            "other.yml", "--last", "--adapter", "ollama", "--profile", "p", "--force",
            "-e", "topic=gadgets", "-s", "state.json", "-c", "config.json", "--out", "out.json",
            "--model", "m",
        ],
    )

    assert result.returncode == 1
    assert result.stdout == (
        "Error: --last repeats the last run with its own document, inputs and settings, so it "
        "can't be combined with other.yml, --config, --state, -e, --force, --profile, "
        "--adapter, --model. Run the document itself with what you want to change.\n"
    )


THREE_STEPS = """
effects:
  - {type: tool, name: a, provider: json, params: {mode: parse, input: '"{{input.word}}"'}}
  - {type: tool, name: b, provider: json, params: {mode: parse, input: "[1]"}}
  - {type: tool, name: c, provider: json, params: {mode: stringify, input: {b: "{{prime.b.value}}"}}}
"""


def test_from_set_and_until_say_and_keep_the_same_on_both_engines(
    tmp_path: Path, electricity_binary: Path
) -> None:
    """Each command in turn: what it prints, the state that it saves, and what
    `--last` finds after it."""
    commands = [
        ["orchestration.yml", "--config", "config.json", "-e", "word=w", "--out", "one.json"],
        ["--last", "--from", "prime.b", "--out", "two.json"],
        ["--last", "--set", "prime.a.value=@reply.txt", "--until", "prime.b", "--out", "three.json"],
        ["--last"],
        ["--last", "--until", "prime.a"],
        ["orchestration.yml", "--config", "config.json", "--resume", "last", "--from", "prime.a"],
        ["--last", "--from", "prime.b"],
        ["orchestration.yml", "--state", "two.json", "--from", "prime.b", "--set", "prime.a.value=1",
         "--set", "prime.a.value=2", "--out", "four.json", "-e", "word=v"],
        ["orchestration.yml", "--state", "two.json", "--from", "prime.b"],
        ["orchestration.yml", "--from", "prime.b"],
        ["orchestration.yml", "--state", "two.json", "--from", "prime.d", "--out", "five.json"],
        ["orchestration.yml", "--state", "two.json", "--set", "prime.b", "--out", "five.json"],
        ["orchestration.yml", "--state", "two.json", "--set", "prime.b.value=@no", "--out", "five.json"],
        ["orchestration.yml", "--state", "two.json", "--resume", "x", "--until", "prime.b",
         "--out", "five.json"],
        ["orchestration.yml", "--until", "prime.b", "--out", "five.json"],
        # The file that a run starts from is never written to.
        ["orchestration.yml", "--state", "two.json", "--from", "prime.b", "--out", "./two.json"],
        ["orchestration.yml", "--state", "two.json", "--from", "prime.b", "--live-state", "two.json"],
        ["orchestration.yml", "--state", "two.json", "--from", "prime.b", "--profile", "PROFILE"],
        ["orchestration.yml", "--state", "two.json", "--from", "prime.d", "--profile", "PROFILE"],
        ["orchestration.yml", "--state", "two.json", "--from", "prime.b", "--profile", "PROFILE", "--out", "five.json"],
    ]  # fmt: skip
    told: dict[str, list[Any]] = {}
    for engine, profile in (("cof", "fast"), ("electricity", "profiles/fast.yml")):
        case_dir, home_dir = tmp_path / engine, tmp_path / f"{engine}-home"
        _write_last_stash_case(case_dir, THREE_STEPS)
        (case_dir / "profiles").mkdir()
        (case_dir / "profiles" / "fast.yml").write_text("out: two.json\n", encoding="utf-8")
        (case_dir / "reply.txt").write_bytes(b"two\r\nlines\r\n")
        told[engine] = []
        for command in commands:
            for saved in case_dir.glob("*.json"):
                if command[0] != "--last" and saved.name in ("four.json", "five.json"):
                    saved.unlink()
            typed = [profile if word == "PROFILE" else word for word in command]
            result = _run(engine, electricity_binary, case_dir, home_dir, typed)
            stash_path = home_dir / ".config" / "circuitry" / "last-run.json"
            stash = json.loads(stash_path.read_text(encoding="utf-8"))
            if stash["profile"] == profile:
                stash["profile"] = "PROFILE"
            states = {}
            for path in sorted(case_dir.glob("[a-z]*.json")):
                state = json.loads(path.read_text(encoding="utf-8"))
                if "prime" not in state:
                    continue
                last_run = state["runtime"]["last_run"]
                states[path.name] = {
                    "values": {
                        k: v["value"] for k, v in state["prime"].items() if k not in ("value", "meta")
                    },
                    "effects_reused": last_run.get("reused", {}).get("effects"),
                    "stopped_after": last_run.get("stopped_after"),
                    "from": {k: v for k, v in last_run.get("from", {}).items() if k != "run_id"},
                }
            is_json = result.stdout.startswith("{")
            printed = json.loads(result.stdout) if is_json else " ".join(result.stdout.split())
            if is_json and "prime" in printed:
                printed = "the state"
            elif is_json and printed["error"] and printed["state_out"] is None:
                # What `cof` refuses before a run, it says in a line of text.
                printed = f"Error: {printed['error']}"
            text = json.dumps([printed, stash, states]).replace(str(case_dir), "<case>")
            told[engine].append((result.returncode, json.loads(text)))
    for command, cof, electricity in zip(
        commands, told["cof"], told["electricity"], strict=True
    ):
        assert cof == electricity, command
    codes = [code for code, _ in told["cof"]]
    assert codes == [0, 0, 0, 0, 0, 0, 1, 0, 0, 1, 1, 1, 1, 1, 0, 1, 1, 1, 1, 0]


CHANGED_TEXT = """
prompts: {voice: {file: prompts/voice.md}}
effects:
  - {type: yield, name: a, template: "{{> voice}}, {{input.word}}"}
  - {type: use, name: part, path: part.yml}
  - {type: use, name: back, path: back.yml}
  - {type: tool, name: c, provider: json, params: {mode: stringify, input: {a: "{{prime.a.value}}"}}}
"""


def test_a_text_run_as_another_document_does_the_same_on_both_engines(
    tmp_path: Path, electricity_binary: Path
) -> None:
    """`--as` (#1130). Each command in turn: what it prints, the states that are
    there then, and what `--last` finds after it."""
    fetched = "home/.cache/circuitry/library/hub/sha1"
    files = {
        "config.json": "{}",
        "work/issue.yml": "effects: [{type: yield, name: saved, template: the file}]\n",
        "work/loop.yml": "effects: [{type: use, name: again, path: loop.yml}]\n",
        "work/part.yml": "effects: [{type: yield, name: p, template: a part}]\n",
        "work/back.yml": "runtime: {state: {record_children: true}}\n"
        "effects: [{type: use, name: doc, path: issue.yml}]\n",
        "work/prompts/voice.md": "the voice\n",
        "tries/changed.yml": CHANGED_TEXT,
        "tries/other.yml": CHANGED_TEXT + "# another text\n",
        "tries/text.json": '{\n\t"effects": [{"type": "yield", "name": "a", "template": "json"}]}',
        "tries/twice.yml": "effects: []\neffects: []\n",
        "tries/itself.yml": "effects: [{type: use, name: d, path: loop.yml}]\n",
        "tries/shell.yml": "runtime: {max_concurrency: 2}\neffects: [{type: tool, name: a, "
        "provider: shell, params: {command: echo, args: [hi]}}]\n",
        "tries/uses.yml": "effects: [{type: yield, name: first, template: hi}, "
        "{type: use, name: d, path: theirs.yml}]\n",
        f"{fetched}/entry.yml": "effects: []\n",
        f"{fetched}/theirs.yml": SHELL_ORCHESTRATION,
        f"{fetched}/profiles/p.yml": "out: theirs.json\n",
    }
    issue = ["--as", "work/issue.yml"]
    entry = ["--as", f"{fetched}/entry.yml"]
    commands: list[tuple[int, list[str]]] = [
        (0, ["tries/changed.yml", *issue, "-e", "word=w", "--out", "one.json", "--events", "e.jsonl"]),
        (0, ["--last"]),
        (0, ["--last", "--until", "prime.a", "--out", "two.json"]),
        (1, ["--last", *issue]),
        # The checksum is the text's.
        (0, ["tries/changed.yml", *issue, "--state", "one.json", "--from", "prime.c", "--out", "two.json"]),
        (1, ["tries/other.yml", *issue, "--state", "one.json", "--from", "prime.c", "--out", "two.json"]),
        (0, ["tries/other.yml", *issue, "--state", "one.json", "--from", "prime.c", "--force",
             "--out", "two.json"]),
        (0, ["tries/changed.yml", *issue, "-e", "word=w", "--out", "one.json"]),
        (0, ["tries/changed.yml", *issue, "--resume", "last"]),
        (1, ["work/part.yml", "--resume", "last"]),
        # The document needn't be there, its folder does.
        (0, ["tries/changed.yml", "--as", "./work/new.yml", "--out", "two.json"]),
        (1, ["tries/changed.yml", "--as", "nowhere/new.yml", "--out", "two.json"]),
        (1, ["tries/changed.yml", "--as", "utilities/critique", "--out", "two.json"]),
        (1, ["tries/changed.yml", "--as", "work", "--out", "two.json"]),
        (1, ["utilities/critique", *issue, "--out", "two.json"]),
        (0, ["tries/text.json", *issue, "--out", "two.json"]),
        # Each names the document.
        (1, ["tries/twice.yml", *issue, "--out", "two.json"]),
        (1, ["tries/itself.yml", "--as", "work/loop.yml", "--out", "two.json"]),
        # In a library's folder, the text is still one's own, and nothing else is.
        (0, ["tries/shell.yml", *entry, "--out", "two.json"]),
        (1, ["tries/uses.yml", *entry, "--out", "two.json"]),
        (0, ["tries/shell.yml", *entry, "--profile", "PROFILE"]),
        (1, [f"{fetched}/theirs.yml", *issue, "--out", "two.json"]),
    ]  # fmt: skip
    told: dict[str, list[Any]] = {}
    resolved: dict[str, str] = {}
    elsewhere = tmp_path / "elsewhere"
    elsewhere.mkdir()
    for engine, profile in (("cof", "p"), ("electricity", f"{fetched}/profiles/p.yml")):
        case_dir = tmp_path / engine
        for name, text in files.items():
            (case_dir / name).parent.mkdir(parents=True, exist_ok=True)
            (case_dir / name).write_text(text, encoding="utf-8")
        told[engine] = []
        for _code, command in commands:
            typed = [profile if word == "PROFILE" else word for word in command]
            result = _run(engine, electricity_binary, case_dir, case_dir / "home", typed)
            stash_path = case_dir / "home" / ".config" / "circuitry" / "last-run.json"
            stash = json.loads(stash_path.read_text(encoding="utf-8"))
            if stash["profile"] == profile:
                stash["profile"] = "PROFILE"
            printed: Any = " ".join(result.stdout.split())
            states = [
                json.loads(path.read_text(encoding="utf-8")) for path in sorted(case_dir.glob("*.json"))
            ]
            if result.stdout.startswith("{"):
                printed = json.loads(result.stdout)
                if "prime" in printed:
                    states.append(printed)
                    printed = "the state"
                elif printed["error"] and printed["state_out"] is None:
                    # What `cof` refuses before a run, it says in a line of text.
                    printed = f"Error: {printed['error']}"
            kept = [
                {
                    "values": {
                        k: v["value"]
                        for k, v in state.get("prime", {}).items()
                        if k not in ("value", "meta")
                    },
                    "last_run": {
                        k: v
                        for k, v in state["runtime"]["last_run"].items()
                        if k in ("orchestration_path", "text_path", "document_hash", "stopped_after")
                    },
                    "keys": list(state["runtime"]["last_run"])[:4],
                }
                for state in states
                if "runtime" in state
            ]
            text = json.dumps([printed, stash, kept]).replace(str(case_dir), "<case>")
            told[engine].append((result.returncode, json.loads(text)))
        started = json.loads((case_dir / "e.jsonl").read_text(encoding="utf-8").splitlines()[0])
        assert started["orchestration"] == "issue.yml"
        assert not (case_dir / "work" / "new.yml").exists()
        assert (case_dir / "work" / "issue.yml").read_text(encoding="utf-8") == files["work/issue.yml"]
        # From another folder, `--last` finds each of them, and names them in the same order.
        command = ["tries/changed.yml", *issue, "--config", "config.json", "--state", "one.json"]
        for folder, typed in ((case_dir, command), (elsewhere, ["--last"])):
            result = _run(engine, electricity_binary, folder, case_dir / "home", typed)
            assert result.returncode == 0, (engine, result.stdout, result.stderr)
        resolved[engine] = result.stderr.replace(str(case_dir), "<case>")
        assert json.loads(result.stdout)["prime"]["a"]["value"] == "the voice, w"
    assert resolved["cof"] == resolved["electricity"] == (
        "Resolved orchestration, as, config and state against <case> "
        "(the last run's working directory).\n"
    )
    for (code, command), cof, electricity in zip(
        commands, told["cof"], told["electricity"], strict=True
    ):
        assert cof == electricity, command
        assert cof[0] == code, (command, cof)
    _code, (_printed, stash, (one, *_)) = told["cof"][0]
    assert (stash["orchestration"], stash["as"]) == ("tries/changed.yml", "work/issue.yml")
    assert one["values"]["a"] == "the voice, w"
    assert one["last_run"]["orchestration_path"] == "work/issue.yml"
    assert one["last_run"]["text_path"] == "tries/changed.yml"


STEPS_WITH_SECRETS = """
effects:
  - {type: yield, name: token, template: t}
  - {type: dynamic, name: credentials, effects: [{type: yield, name: a, template: a}]}
  - {type: yield, name: base_url, template: u}
  - {type: yield, name: z, template: "z"}
"""


def test_a_secret_that_is_set_stays_in_the_state_alone_on_both_engines(
    tmp_path: Path, electricity_binary: Path
) -> None:
    given = {
        "token": "sesame",
        "credentials.a": "sesame",
        "base_url": "http://me:sesame@host/x",
        "z": "ghp_" + "sesame" * 6,
    }
    pairs = [f"prime.{step}.value={value}" for step, value in given.items()]
    errors = ["prime.token.value=@sesame", "prime.token.value=@", "prime.z.value=@"]
    told: dict[str, Any] = {}
    for engine in ENGINES:
        case_dir, home_dir = tmp_path / engine, tmp_path / f"{engine}-home"
        _write_last_stash_case(case_dir, STEPS_WITH_SECRETS)
        run = ["orchestration.yml", "--config", "config.json"]
        said = [_run(engine, electricity_binary, case_dir, home_dir, [*run, "--out", "one.json"])]
        assert said[0].returncode == 0, said[0].stdout
        told[engine] = []
        for pair in pairs:
            said.append(
                _run(
                    engine, electricity_binary, case_dir, home_dir,
                    [*run, "--state", "one.json", "--set", pair, "--out", "two.json",
                     "--events", "events.jsonl"],
                )
            )  # fmt: skip
            assert said[-1].returncode == 0, said[-1].stdout
            state = json.loads((case_dir / "two.json").read_text(encoding="utf-8"))
            assert "sesame" in json.dumps(state["prime"])
            assert "sesame" not in json.dumps(state["runtime"])
            stash = home_dir / ".config" / "circuitry" / "last-run.json"
            kept = json.loads(stash.read_text(encoding="utf-8"))
            assert "sesame" not in json.dumps(kept)
            assert "sesame" not in (case_dir / "events.jsonl").read_text(encoding="utf-8")
            again = _run(engine, electricity_binary, case_dir, home_dir, ["--last"])
            assert again.returncode == 1
            told[engine].append((kept["set"], " ".join(again.stdout.split())))
        for pair in errors:
            said.append(
                _run(
                    engine, electricity_binary, case_dir, home_dir,
                    [*run, "--state", "one.json", "--set", pair],
                )
            )  # fmt: skip
            assert said[-1].returncode == 1
            text = said[-1].stdout
            error = json.loads(text)["error"] if text.startswith("{") else text
            told[engine].append(" ".join(error.removeprefix("Error: ").split()))
        for result in said:
            assert "sesame" not in result.stdout + result.stderr
    assert told["cof"] == told["electricity"]
    assert told["cof"][-1] == "--set prime.z.value: No file is named after the '@'."


@pytest.mark.parametrize("resume_engine", ENGINES)
@pytest.mark.parametrize("write_engine", ENGINES)
def test_resume_last_resumes_the_same_state_regardless_of_which_engine_wrote_or_reads_the_stash(
    tmp_path: Path, electricity_binary: Path, write_engine: str, resume_engine: str,
) -> None:
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    case_dir = tmp_path / "case"
    _write_last_stash_case(case_dir, LAST_STASH_RESUME_ORCHESTRATION)

    first = _run(
        write_engine, electricity_binary, case_dir, home_dir,
        ["orchestration.yml", "--config", "config.json", "--out", "out.json"],
    )
    assert first.returncode == 1, (write_engine, first.stdout, first.stderr)
    first_state = json.loads((case_dir / "out.json").read_text(encoding="utf-8"))
    step1_uuid = first_state["prime"]["step1"]["value"]

    resumed = _run(
        resume_engine, electricity_binary, case_dir, home_dir,
        ["orchestration.yml", "--config", "config.json", "--resume", "last"],
    )
    # step2's own input is always invalid JSON, so the resumed run still
    # fails there -- proving the resume reached it again -- while step1's
    # own uuid staying byte-identical proves it was skipped, not
    # re-dispatched.
    assert resumed.returncode == 1, (resume_engine, resumed.stdout, resumed.stderr)
    resumed_state = json.loads((case_dir / "out.json").read_text(encoding="utf-8"))
    assert resumed_state["prime"]["step1"]["value"] == step1_uuid


#: `tests/conformance/cases/c778-bare-restart-and-saved-state`'s own
#: orchestration, python-only there (the harness's legacy positional
#: form has no `--state` of its own, #752's precedent) -- covered here
#: on both engines' own `run` subcommand instead. A `resume: restart`
#: dynamic `d` drops its stale `x`/`reader`/`sibling_bare_reader` and
#: reruns: `{{d.x.value}}` inside `d` reads the fresh node, same as
#: `{{prime.d.x.value}}` -- an ordinary ancestor-context read, not the
#: fallback, since `d` is already a live top-level key there, so this
#: pair already resolved on main. `sibling_bare_reader`'s own
#: `{{x.value}}` (no `d.` prefix) needs the actual bare-sibling-
#: reference fallback to reach that same fresh `x` instead of nothing.
#: A plain dynamic `e`'s unfinished `first` reruns and reads its
#: already-completed, saved sibling `second` bare, same as dotted,
#: needing that same fallback.
BARE_RESTART_AND_SAVED_STATE_ORCHESTRATION = (
    "name: c778-bare-restart-and-saved-state\n"
    "effects:\n"
    "  - type: dynamic\n"
    "    name: d\n"
    "    resume: restart\n"
    "    effects:\n"
    "      - type: tool\n"
    "        name: x\n"
    "        provider: json\n"
    "        params: {mode: stringify, input: {marker: \"new-x\"}}\n"
    "      - type: tool\n"
    "        name: reader\n"
    "        provider: json\n"
    "        params:\n"
    "          mode: stringify\n"
    "          input:\n"
    "            bare: \"{{d.x.value}}\"\n"
    "            dotted: \"{{prime.d.x.value}}\"\n"
    "      - type: tool\n"
    "        name: sibling_bare_reader\n"
    "        provider: json\n"
    "        params:\n"
    "          mode: stringify\n"
    "          input:\n"
    "            bare: \"{{x.value}}\"\n"
    "            dotted: \"{{d.x.value}}\"\n"
    "  - type: dynamic\n"
    "    name: e\n"
    "    flow: chain\n"
    "    effects:\n"
    "      - type: tool\n"
    "        name: first\n"
    "        provider: json\n"
    "        params:\n"
    "          mode: stringify\n"
    "          input:\n"
    "            bare: \"{{second.value}}\"\n"
    "            dotted: \"{{prime.e.second.value}}\"\n"
    "      - type: tool\n"
    "        name: second\n"
    "        provider: json\n"
    "        params: {mode: stringify, input: {marker: \"unused-this-run\"}}\n"
)

BARE_RESTART_AND_SAVED_STATE_SEED = (
    "{\n"
    '  "input": {},\n'
    '  "prime": {\n'
    '    "d": {\n'
    '      "value": null,\n'
    '      "meta": {"completed_at": null, "error": null},\n'
    '      "x": {"value": "stale-x", "meta": {"completed_at": "2026-01-01T00:00:00Z", "error": null}},\n'
    '      "reader": {"value": "stale-reader", "meta": {"completed_at": "2026-01-01T00:00:00Z", "error": null}}\n'
    "    },\n"
    '    "e": {\n'
    '      "value": null,\n'
    '      "meta": {"completed_at": null, "error": null},\n'
    '      "first": {"value": null, "meta": {"completed_at": null, "error": null}},\n'
    '      "second": {"value": "SEEDED-SECOND", "meta": {"completed_at": "2026-01-01T00:00:00Z", "error": null}}\n'
    "    }\n"
    "  }\n"
    "}\n"
)


@pytest.mark.parametrize("engine", ENGINES)
def test_a_bare_restart_and_saved_state_reference_resolves_the_same_as_dotted_via_state(
    tmp_path: Path, electricity_binary: Path, engine: str,
) -> None:
    """Port of `tests/conformance/cases/c778-bare-restart-and-saved-
    state` onto both engines' own `run` subcommand, through `--state`
    (the conformance harness's own legacy positional form has none).
    """
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    case_dir = tmp_path / "case"
    case_dir.mkdir()
    (case_dir / "orchestration.yml").write_text(
        BARE_RESTART_AND_SAVED_STATE_ORCHESTRATION, encoding="utf-8"
    )
    (case_dir / "config.json").write_text("{}", encoding="utf-8")
    seed_path = case_dir / "seed.json"
    seed_path.write_text(BARE_RESTART_AND_SAVED_STATE_SEED, encoding="utf-8")

    out_path = case_dir / "out.json"
    result = _run(
        engine, electricity_binary, case_dir, home_dir,
        [
            "orchestration.yml", "--config", "config.json",
            "--state", str(seed_path), "--resume", "last", "--force",
            "--out", str(out_path),
        ],
    )
    assert result.returncode == 0, (engine, result.stdout, result.stderr)
    state = json.loads(out_path.read_text(encoding="utf-8"))

    d = state["prime"]["d"]
    assert json.loads(d["x"]["value"]) == {"marker": "new-x"}
    # `{{d.x.value}}`/`{{prime.d.x.value}}` HTML-escape the rendered
    # JSON text (Mustache's default escaping, e.g. `"` -> `&quot;`) --
    # compared as raw text here, not re-parsed as JSON.
    reader_value = json.loads(d["reader"]["value"])
    assert reader_value["bare"] == reader_value["dotted"]
    assert "new-x" in reader_value["bare"]

    # `sibling_bare_reader`'s own `{{x.value}}`, with no `d.` prefix,
    # needs the bare-sibling-reference fallback -- `reader`'s own
    # `{{d.x.value}}` above is an ordinary ancestor-context read
    # instead, since `d` is already a live top-level key there.
    sibling_bare_reader_value = json.loads(d["sibling_bare_reader"]["value"])
    assert sibling_bare_reader_value["bare"] == sibling_bare_reader_value["dotted"]
    assert "new-x" in sibling_bare_reader_value["bare"]

    e = state["prime"]["e"]
    assert json.loads(e["second"]["value"]) == {"marker": "unused-this-run"}
    first_value = json.loads(e["first"]["value"])
    assert first_value["bare"] == first_value["dotted"] == "SEEDED-SECOND"


#: A chain loop's own `label:` (#861), one pass per part; the last part's
#: own body always fails (`json: parse` on non-JSON text), so a first run
#: stops mid-pass at iteration 2 with passes 0-1 already complete --
#: `--resume` then continues only that pass. Port of this file's own
#: `run` subcommand through `--state` (the conformance harness's own
#: legacy positional form has none), parametrized over `ENGINES` like
#: `test_a_bare_restart_and_saved_state_reference_resolves_the_same_as_
#: dotted_via_state` above.
RESUME_LABELLED_LOOP_ORCHESTRATION = (
    "name: resume-labelled-loop\n"
    "effects:\n"
    "  - type: loop\n"
    "    name: parts\n"
    "    label: \"{{part}}\"\n"
    "    each: {in: \"input.parts\", as: \"part\"}\n"
    "    body:\n"
    "      - type: tool\n"
    "        name: paint\n"
    "        provider: json\n"
    "        params: {mode: parse, input: \"{{{part}}}\"}\n"
    "interface:\n"
    "  inputs:\n"
    "    parts: {type: array, default: ['\"roof\"', '\"siding\"', 'not-json']}\n"
)


@pytest.mark.parametrize("engine", ENGINES)
def test_resume_over_a_labelled_loop_only_re_fires_the_unfinished_pass(
    tmp_path: Path, electricity_binary: Path, engine: str,
) -> None:
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    case_dir = tmp_path / "case"
    case_dir.mkdir()
    (case_dir / "orchestration.yml").write_text(
        RESUME_LABELLED_LOOP_ORCHESTRATION, encoding="utf-8"
    )
    (case_dir / "config.json").write_text("{}", encoding="utf-8")

    first_out = case_dir / "first.json"
    first = _run(
        engine, electricity_binary, case_dir, home_dir,
        ["orchestration.yml", "--config", "config.json", "--out", str(first_out)],
    )
    assert first.returncode == 1, (engine, first.stdout, first.stderr)
    first_state = json.loads(first_out.read_text(encoding="utf-8"))
    assert first_state["prime"]["parts"]["meta"]["completed_passes"] == [0, 1]
    assert first_state["prime"]["parts"]["meta"]["pass_labels"] == [
        '"roof"', '"siding"', "not-json",
    ]

    resumed_events_path = case_dir / "resumed.events.jsonl"
    resumed_out = case_dir / "resumed.json"
    resumed = _run(
        engine, electricity_binary, case_dir, home_dir,
        [
            "orchestration.yml", "--config", "config.json",
            "--state", str(first_out), "--resume", "last", "--force",
            "--events", str(resumed_events_path), "--out", str(resumed_out),
        ],
    )
    # The resumed pass (`not-json`) fails the same way every time -- the
    # resumed run reaches it again and fails there too, proving resume
    # reached it rather than skipping past it.
    assert resumed.returncode == 1, (engine, resumed.stdout, resumed.stderr)

    resumed_state = json.loads(resumed_out.read_text(encoding="utf-8"))
    # Unchanged from the first run -- #270's own carryover, now also
    # proven for `pass_labels`: a resumed run never resets it, and never
    # re-fires a `pass` line for an already-finished pass, so there is
    # nothing here to overwrite it with.
    assert resumed_state["prime"]["parts"]["meta"]["pass_labels"] == [
        '"roof"', '"siding"', "not-json",
    ]
    assert resumed_state["prime"]["parts"]["meta"]["completed_passes"] == [0, 1]

    resumed_events = [
        json.loads(line)
        for line in resumed_events_path.read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]
    resumed_passes = [e for e in resumed_events if e.get("ev") == "pass"]
    # Only the one unfinished pass gets a fresh `pass` line -- passes 0
    # and 1 are kept from the saved state, never re-dispatched, so
    # `_execute_body` never runs for them again on this resumed run.
    assert len(resumed_passes) == 1
    assert resumed_passes[0]["path"] == "prime.parts"
    assert resumed_passes[0]["iteration"] == 2
    assert resumed_passes[0]["label"] == "not-json"


#: `tests/conformance/cases/c861-label-unnamed-loop`'s own document: an
#: unnamed labelled loop has no node of its own, so the harness's own
#: order check (`tests/conformance/normalize.py::_split_and_check_order`)
#: asserts nothing about where its `pass` lines fall relative to a
#: `start` line that doesn't exist for their shared path. Pinned here
#: instead, straight from `--events`' own file order: each `pass` line
#: still sits after the previous pass's last `end` and before that
#: pass's own first `start`.
_UNNAMED_LOOP_CASE_DIR = Path(__file__).resolve().parent / "cases" / "c861-label-unnamed-loop"


@pytest.mark.parametrize("engine", ENGINES)
def test_an_unnamed_loops_own_pass_line_falls_between_consecutive_passes_bodies(
    tmp_path: Path, electricity_binary: Path, engine: str,
) -> None:
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    events_path = tmp_path / "events.jsonl"
    out_path = tmp_path / "out.json"
    result = _run(
        engine, electricity_binary, _UNNAMED_LOOP_CASE_DIR, home_dir,
        [
            "orchestration.yml",
            "--events", str(events_path),
            "--out", str(out_path),
        ],
    )
    assert result.returncode == 0, (engine, result.stdout, result.stderr)

    events = [
        json.loads(line)
        for line in events_path.read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]
    pass_lines = [(i, e) for i, e in enumerate(events) if e.get("ev") == "pass"]
    assert len(pass_lines) == 2, pass_lines

    last_end_so_far: int | None = None
    for pass_i, pass_event in pass_lines:
        if last_end_so_far is not None:
            assert pass_i > last_end_so_far, (pass_event, last_end_so_far)
        first_start = next(
            i for i, e in enumerate(events) if i > pass_i and e.get("ev") == "start"
        )
        assert pass_i < first_start, (pass_event, first_start)
        last_end_so_far = next(
            i for i, e in enumerate(events) if i > first_start and e.get("ev") == "end"
        )


def _last_refusal_error(result: subprocess.CompletedProcess[str]) -> str:
    """The refusal text from either engine's own `--last`/`--resume last`
    stdout -- cof prints a plain `Error: <message>` line (`console.print`,
    unconditional); electricity wraps the identical message in its own
    `{"ok": false, "error": ...}` JSON payload (DESIGN.md's own row on
    this framing difference) -- so only the message itself is compared,
    never the surrounding frame.
    """
    stdout = result.stdout.strip()
    if stdout.startswith("{"):
        text = str(json.loads(stdout)["error"])
    else:
        assert stdout.startswith("Error: "), stdout
        text = stdout[len("Error: ") :]
    # cof's own `console.print` soft-wraps a long line at its console's
    # width (even off a terminal) -- collapsed back to one line here so
    # a wrap point newline never fails a comparison electricity's own
    # single-line stdout would otherwise pass trivially.
    return " ".join(text.split())


@pytest.mark.parametrize("engine", ENGINES)
def test_last_with_no_previous_run_fails_the_same_way_on_both_engines(
    tmp_path: Path, electricity_binary: Path, engine: str,
) -> None:
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    case_dir = tmp_path / "case"
    case_dir.mkdir()

    result = _run(engine, electricity_binary, case_dir, home_dir, ["--last"])
    assert result.returncode == 2, (engine, result.stdout, result.stderr)
    assert "No previous run found. Run an orchestration first." in result.stderr


@pytest.mark.parametrize("engine", ENGINES)
def test_last_with_a_corrupted_stash_fails_the_same_way_on_both_engines(
    tmp_path: Path, electricity_binary: Path, engine: str,
) -> None:
    """issue #776: a bare ``--last`` with a stash that can't be parsed gives
    a one-line error naming the file, never a traceback, at the same exit
    code (2) ``--last`` already uses for "no previous run". Compared for
    substance only, not exact text: `console.print`'s soft-wrap can fold a
    long stash path at an arbitrary character, same reasoning as
    `test_resume_last_with_an_unreadable_stash_fails_the_same_way_on_both_
    engines`'s own comment, which this otherwise mirrors for plain
    ``--last`` rather than ``--resume last``.
    """
    home_dir = tmp_path / "home"
    stash_dir = home_dir / ".config" / "circuitry"
    stash_dir.mkdir(parents=True)
    stash_path = stash_dir / "last-run.json"
    stash_path.write_text("not json", encoding="utf-8")
    case_dir = tmp_path / "case"
    case_dir.mkdir()

    result = _run(engine, electricity_binary, case_dir, home_dir, ["--last"])
    assert result.returncode == 2, (engine, result.stdout, result.stderr)
    # `cof` puts the error in a frame, whose sides can fall between two words.
    collapsed = " ".join(result.stderr.replace("│", " ").split())
    assert "is not valid JSON" in collapsed and "Expecting value." in collapsed, (
        engine, collapsed,
    )


@pytest.mark.parametrize("replay_engine", ENGINES)
@pytest.mark.parametrize("write_engine", ENGINES)
def test_last_from_another_directory_resolves_against_the_stashed_cwd_on_both_engines(
    tmp_path: Path, electricity_binary: Path, write_engine: str, replay_engine: str,
) -> None:
    """issue #776: the stash records the absolute working directory it was
    written from, and a bare ``--last`` replayed from a *different*
    directory resolves the stashed relative ``orchestration``/``config``
    against it rather than against the replaying invocation's own cwd --
    printing one line, the same text on both engines, naming what it
    resolved.
    """
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    case_dir = tmp_path / "case"
    _write_last_stash_case(case_dir, LAST_STASH_ORCHESTRATION)

    written = _run(
        write_engine, electricity_binary, case_dir, home_dir,
        ["orchestration.yml", "--config", "config.json", "-e", "topic=widgets", "--out", "out.json"],
    )
    assert written.returncode == 0, (write_engine, written.stdout, written.stderr)

    elsewhere = tmp_path / "elsewhere"
    elsewhere.mkdir()
    replayed = _run(replay_engine, electricity_binary, elsewhere, home_dir, ["--last"])
    assert replayed.returncode == 0, (replay_engine, replayed.stdout, replayed.stderr)
    # Checked for the fixed phrases only, never the embedded path itself
    # (`test_last_with_a_corrupted_stash_fails_the_same_way_on_both_engines`'s
    # own comment: `console.print`'s soft-wrap can fold a long path at an
    # arbitrary character).
    collapsed = " ".join(replayed.stderr.split())
    assert collapsed.startswith("Resolved orchestration and config against"), (
        replay_engine, collapsed,
    )
    assert collapsed.endswith("(the last run's working directory)."), (replay_engine, collapsed)

    state = json.loads((elsewhere / "out.json").read_text(encoding="utf-8"))
    assert state["input"]["topic"] == "widgets"


@pytest.mark.skipif(os.name != "posix", reason="file modes are POSIX-only")
@pytest.mark.parametrize("engine", ENGINES)
def test_run_creates_the_config_dir_0700_and_the_stash_0600_on_both_engines(
    tmp_path: Path, electricity_binary: Path, engine: str,
) -> None:
    """issue #776: whatever the umask, a run that creates ``~/.config/
    circuitry`` for the first time creates it ``0700``, and the ``--last``
    stash it writes there is ``0600`` -- on both engines.
    """
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    case_dir = tmp_path / "case"
    _write_last_stash_case(case_dir, LAST_STASH_ORCHESTRATION)

    old_umask = os.umask(0o022)
    try:
        result = _run(
            engine, electricity_binary, case_dir, home_dir,
            ["orchestration.yml", "--config", "config.json", "--out", "out.json"],
        )
    finally:
        os.umask(old_umask)
    assert result.returncode == 0, (engine, result.stdout, result.stderr)

    config_dir = home_dir / ".config" / "circuitry"
    stash_path = config_dir / "last-run.json"
    assert stat.S_IMODE(config_dir.stat().st_mode) == 0o700, (engine, config_dir)
    assert stat.S_IMODE(stash_path.stat().st_mode) == 0o600, (engine, stash_path)


@pytest.mark.parametrize("engine", ENGINES)
def test_resume_last_with_no_previous_run_fails_the_same_way_on_both_engines(
    tmp_path: Path, electricity_binary: Path, engine: str,
) -> None:
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    case_dir = tmp_path / "case"
    _write_last_stash_case(case_dir, LAST_STASH_ORCHESTRATION)

    result = _run(
        engine, electricity_binary, case_dir, home_dir,
        ["orchestration.yml", "--config", "config.json", "--resume", "last"],
    )
    assert result.returncode == 1, (engine, result.stdout, result.stderr)
    assert _last_refusal_error(result) == "No previous run found — nothing to resume from."


def test_resume_last_with_an_unreadable_stash_fails_the_same_way_on_both_engines(
    tmp_path: Path, electricity_binary: Path,
) -> None:
    # Compared engine-to-engine, not against a hardcoded string: the
    # message embeds this test's own absolute stash path, long enough
    # that `console.print`'s soft-wrap can fold it at an arbitrary
    # character (no space to re-join on), not just at a word boundary
    # -- whitespace is stripped entirely on both sides instead of
    # collapsed, so neither engine's own wrap point can fail this.
    # Checked structurally (prefix contains, suffix matches) rather than
    # by exact string equality between engines: the message embeds this
    # test's own absolute stash path (necessarily different between the
    # two engines' own separate home dirs, same as any other path-
    # bearing message elsewhere in this suite), and `console.print`'s
    # soft-wrap can fold a path that long at an arbitrary character --
    # including inside the path itself -- making a literal substring
    # replace on it unreliable too.
    for engine in ENGINES:
        home_dir = tmp_path / f"home-{engine}"
        home_dir.mkdir()
        stash_dir = home_dir / ".config" / "circuitry"
        stash_dir.mkdir(parents=True)
        (stash_dir / "last-run.json").write_text("not json", encoding="utf-8")
        case_dir = tmp_path / f"case-{engine}"
        _write_last_stash_case(case_dir, LAST_STASH_ORCHESTRATION)
        result = _run(
            engine, electricity_binary, case_dir, home_dir,
            ["orchestration.yml", "--config", "config.json", "--resume", "last"],
        )
        assert result.returncode == 1, (engine, result.stdout, result.stderr)
        error = _last_refusal_error(result)
        assert "is not valid JSON" in error and "Expecting value" in error, (engine, error)
        assert error.endswith("Nothing to resume from."), (engine, error)


@pytest.mark.parametrize("engine", ENGINES)
def test_resume_last_with_a_different_orchestration_fails_the_same_way_on_both_engines(
    tmp_path: Path, electricity_binary: Path, engine: str,
) -> None:
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    case_dir = tmp_path / "case"
    _write_last_stash_case(case_dir, LAST_STASH_ORCHESTRATION)
    (case_dir / "other.yml").write_text(LAST_STASH_ORCHESTRATION, encoding="utf-8")

    written = _run(
        engine, electricity_binary, case_dir, home_dir,
        ["orchestration.yml", "--config", "config.json", "--out", "out.json"],
    )
    assert written.returncode == 0, (engine, written.stdout, written.stderr)

    result = _run(
        engine, electricity_binary, case_dir, home_dir,
        ["other.yml", "--config", "config.json", "--resume", "last"],
    )
    assert result.returncode == 1, (engine, result.stdout, result.stderr)
    assert _last_refusal_error(result) == (
        "The last run was 'orchestration.yml', not other.yml — run that orchestration "
        "again, or pass --state <file> to resume a specific saved state instead of 'last'."
    )


@pytest.mark.parametrize("engine", ENGINES)
def test_resume_last_with_no_out_from_the_last_run_fails_the_same_way_on_both_engines(
    tmp_path: Path, electricity_binary: Path, engine: str,
) -> None:
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    case_dir = tmp_path / "case"
    _write_last_stash_case(case_dir, LAST_STASH_ORCHESTRATION)

    written = _run(
        engine, electricity_binary, case_dir, home_dir,
        ["orchestration.yml", "--config", "config.json"],
    )
    assert written.returncode == 0, (engine, written.stdout, written.stderr)

    result = _run(
        engine, electricity_binary, case_dir, home_dir,
        ["orchestration.yml", "--config", "config.json", "--resume", "last"],
    )
    assert result.returncode == 1, (engine, result.stdout, result.stderr)
    assert _last_refusal_error(result) == (
        "The last run did not use --out, so it saved no state to resume from."
    )


@pytest.mark.parametrize("engine", ENGINES)
def test_resume_last_with_the_out_file_gone_fails_the_same_way_on_both_engines(
    tmp_path: Path, electricity_binary: Path, engine: str,
) -> None:
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    case_dir = tmp_path / "case"
    _write_last_stash_case(case_dir, LAST_STASH_ORCHESTRATION)

    written = _run(
        engine, electricity_binary, case_dir, home_dir,
        ["orchestration.yml", "--config", "config.json", "--out", "gone.json"],
    )
    assert written.returncode == 0, (engine, written.stdout, written.stderr)
    (case_dir / "gone.json").unlink()

    result = _run(
        engine, electricity_binary, case_dir, home_dir,
        ["orchestration.yml", "--config", "config.json", "--resume", "last"],
    )
    assert result.returncode == 1, (engine, result.stdout, result.stderr)
    assert _last_refusal_error(result) == (
        "The last run's --out file is gone: state file not found: gone.json"
    )


@pytest.mark.parametrize("engine", ENGINES)
def test_last_with_a_redacted_secret_refuses_to_replay_on_both_engines(
    tmp_path: Path, electricity_binary: Path, engine: str,
) -> None:
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    stash_dir = home_dir / ".config" / "circuitry"
    stash_dir.mkdir(parents=True)
    (stash_dir / "last-run.json").write_text(
        json.dumps(
            {
                "orchestration": "orchestration.yml",
                "env_vars": ["OPENAI_API_KEY=***REDACTED***"],
            }
        ),
        encoding="utf-8",
    )
    case_dir = tmp_path / "case"
    _write_last_stash_case(case_dir, LAST_STASH_ORCHESTRATION)

    result = _run(engine, electricity_binary, case_dir, home_dir, ["--last"])
    assert result.returncode == 1, (engine, result.stdout, result.stderr)
    # Two plain lines on stdout for both engines (never the JSON failure
    # payload: this check runs before `run()`/`run_orchestration_with_
    # config` is ever reached) -- collapsed to one for the same soft-wrap
    # reason `_last_refusal_error` collapses its own single-line text.
    expected = (
        "Error: previous run included redacted secrets in -e values. "
        "Re-run explicitly with the secret supplied via env var or config file "
        "(recommended), or via -e for this invocation."
    )
    assert " ".join(result.stdout.split()) == expected


@pytest.mark.parametrize("engine", ENGINES)
def test_resume_and_last_together_are_mutually_exclusive_on_both_engines(
    tmp_path: Path, electricity_binary: Path, engine: str,
) -> None:
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    case_dir = tmp_path / "case"
    _write_last_stash_case(case_dir, LAST_STASH_ORCHESTRATION)

    result = _run(
        engine, electricity_binary, case_dir, home_dir,
        ["orchestration.yml", "--config", "config.json", "--resume", "last", "--last"],
    )
    assert result.returncode == 1, (engine, result.stdout, result.stderr)
    assert result.stdout.strip() == "Error: --resume and --last are mutually exclusive."


def _stash_path(home_dir: Path) -> Path:
    return home_dir / ".config" / "circuitry" / "last-run.json"


@pytest.mark.parametrize("engine", ENGINES)
def test_resume_last_does_not_replay_the_stashs_own_e_values_on_either_engine(
    tmp_path: Path, electricity_binary: Path, engine: str,
) -> None:
    """Issue #760: `--resume last` resumes from the loaded
    `--out` file's own `input.*`, never replaying the stash's `-e`
    values on top of it -- unlike plain `--last`, which replays the
    whole prior invocation. The stash's own `env_vars` is rewritten
    between the two runs below (to a different value, then to one with a
    redacted secret) so this can't pass merely because the stashed and
    loaded values happen to agree -- a build that *did* replay the
    stash's `-e` on top would either see the rewritten value or refuse
    outright on the redacted one, and this asserts neither happens."""
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    case_dir = tmp_path / "case"
    _write_last_stash_case(case_dir, LAST_STASH_RESUME_ORCHESTRATION)

    first = _run(
        engine, electricity_binary, case_dir, home_dir,
        ["orchestration.yml", "--config", "config.json", "-e", "unused=original", "--out", "out.json"],
    )
    assert first.returncode == 1, (engine, first.stdout, first.stderr)

    stash_path = _stash_path(home_dir)
    stash = json.loads(stash_path.read_text(encoding="utf-8"))
    assert stash["env_vars"] == ["unused=original"], stash
    stash["env_vars"] = ["unused=changed"]
    stash_path.write_text(json.dumps(stash), encoding="utf-8")

    resumed = _run(
        engine, electricity_binary, case_dir, home_dir,
        ["orchestration.yml", "--config", "config.json", "--resume", "last"],
    )
    assert resumed.returncode == 1, (engine, resumed.stdout, resumed.stderr)
    resumed_state = json.loads((case_dir / "out.json").read_text(encoding="utf-8"))
    # The loaded state's own `input.unused` survives from the first run
    # (the saved file already carries it); the stash's own rewritten
    # `env_vars` is never replayed on top of it.
    assert resumed_state["input"]["unused"] == "original"

    # A redacted secret in the stash's `env_vars` refuses plain `--last`
    # (`test_last_with_a_redacted_secret_refuses_to_replay_on_both_engines`)
    # but must not refuse `--resume last`, which never reads `env_vars` at
    # all -- confirming the skip above isn't an artifact of an unrelated
    # refusal silently winning instead.
    stash = json.loads(stash_path.read_text(encoding="utf-8"))
    stash["env_vars"] = ["OPENAI_API_KEY=***REDACTED***"]
    stash_path.write_text(json.dumps(stash), encoding="utf-8")

    resumed_again = _run(
        engine, electricity_binary, case_dir, home_dir,
        ["orchestration.yml", "--config", "config.json", "--resume", "last"],
    )
    assert resumed_again.returncode == 1, (engine, resumed_again.stdout, resumed_again.stderr)
    resumed_again_state = json.loads((case_dir / "out.json").read_text(encoding="utf-8"))
    assert resumed_again_state["input"]["unused"] == "original"


#: A document with a declared input and one step whose own `uuid` output
#: changes on every run -- used to tell "resumed" (the skipped step's old
#: uuid survives) apart from "re-run from scratch" (a fresh one) the same
#: way `LAST_STASH_RESUME_ORCHESTRATION` does, but here it's the
#: *document* that changes between the two runs, not its content staying
#: fixed while `--resume` itself is refused.
RESUME_HASH_ORCHESTRATION = (
    "effects:\n"
    "  - name: step1\n    type: tool\n    provider: uuid\n"
    "  - name: step2\n    type: tool\n    provider: json\n"
    "    params: {mode: parse, input: 'not valid json'}\n"
)


@pytest.mark.parametrize("engine", ENGINES)
def test_a_refused_resume_never_overwrites_the_stash_it_read(
    tmp_path: Path, electricity_binary: Path, engine: str,
) -> None:
    """`cli/app.py::_resolve_resume_state`'s own document-hash refusal
    raises entirely in the CLI layer, before `cof run`'s own `run()` --
    and so `_save_last_run` -- is ever reached, so a resume it refuses
    must leave the stash exactly as the first run left it. A later
    `--last` replaying that unmodified stash, rather than whatever a
    buggy overwrite would have left, is this test's own proof."""
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    case_dir = tmp_path / "case"
    _write_last_stash_case(case_dir, RESUME_HASH_ORCHESTRATION)

    first = _run(
        engine, electricity_binary, case_dir, home_dir,
        ["orchestration.yml", "--config", "config.json", "-e", "marker=first", "--out", "out.json"],
    )
    assert first.returncode == 1, (engine, first.stdout, first.stderr)
    stash_path = _stash_path(home_dir)
    stash_before = stash_path.read_bytes()

    # Changing the document's own bytes invalidates the hash `out.json`
    # recorded -- `--force` is not passed, so this must be refused.
    (case_dir / "orchestration.yml").write_text(
        RESUME_HASH_ORCHESTRATION + "  # changed\n", encoding="utf-8",
    )

    refused = _run(
        engine, electricity_binary, case_dir, home_dir,
        ["orchestration.yml", "--config", "config.json", "--resume", "last"],
    )
    assert refused.returncode == 1, (engine, refused.stdout, refused.stderr)
    assert "changed since the run being resumed" in _last_refusal_error(refused)

    assert stash_path.read_bytes() == stash_before, (
        "the refused --resume last overwrote the stash the first run wrote"
    )


@pytest.mark.parametrize("replay_engine", ENGINES)
@pytest.mark.parametrize("write_engine", ENGINES)
def test_resume_last_normalizes_a_leading_dot_slash_the_same_way_cof_does(
    tmp_path: Path, electricity_binary: Path, write_engine: str, replay_engine: str,
) -> None:
    """`cof run`'s own CLI path flags are all `Path`s by the time they
    reach `_save_last_run`/`_resolve_resume_state` (Typer's own
    conversion), so `./orchestration.yml` stashes and compares as
    `orchestration.yml` -- electricity's own plain-`String` flags must
    normalize the same way, on both the write and the read side, or a
    stash written for one spelling refuses a resume naming the other."""
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    case_dir = tmp_path / "case"
    _write_last_stash_case(case_dir, LAST_STASH_RESUME_ORCHESTRATION)

    first = _run(
        write_engine, electricity_binary, case_dir, home_dir,
        ["./orchestration.yml", "--config", "config.json", "--out", "out.json"],
    )
    assert first.returncode == 1, (write_engine, first.stdout, first.stderr)
    stash = json.loads(_stash_path(home_dir).read_text(encoding="utf-8"))
    assert stash["orchestration"] == "orchestration.yml", stash

    resumed = _run(
        replay_engine, electricity_binary, case_dir, home_dir,
        ["orchestration.yml", "--config", "config.json", "--resume", "last"],
    )
    assert resumed.returncode == 1, (replay_engine, resumed.stdout, resumed.stderr)


@pytest.mark.parametrize("write_engine", ENGINES)
def test_last_normalizes_a_leading_dot_slash_the_same_way_cof_does(
    tmp_path: Path, electricity_binary: Path, write_engine: str,
) -> None:
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    case_dir = tmp_path / "case"
    _write_last_stash_case(case_dir, LAST_STASH_ORCHESTRATION)

    written = _run(
        write_engine, electricity_binary, case_dir, home_dir,
        ["./orchestration.yml", "--config", "config.json", "-e", "topic=widgets", "--out", "out.json"],
    )
    assert written.returncode == 0, (write_engine, written.stdout, written.stderr)

    replayed = _run("electricity", electricity_binary, case_dir, home_dir, ["--last"])
    assert replayed.returncode == 0, (replayed.stdout, replayed.stderr)
    state = json.loads((case_dir / "out.json").read_text(encoding="utf-8"))
    assert state["input"]["topic"] == "widgets"


@pytest.mark.parametrize("engine", ENGINES)
def test_last_stash_is_byte_identical_between_engines_for_the_same_run(
    tmp_path: Path, electricity_binary: Path, engine: str,
) -> None:
    """issue #760's own core requirement: the same keys, key order and
    JSON formatting, for the same invocation -- compared here against a
    fixed reference captured from `cof` once, rather than engine-to-
    engine, so a change that drifts *both* engines' own writers the same
    way (and so would pass an engine-to-engine comparison) still fails."""
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    case_dir = tmp_path / "case"
    _write_last_stash_case(case_dir, LAST_STASH_ORCHESTRATION)

    written = _run(
        engine, electricity_binary, case_dir, home_dir,
        ["orchestration.yml", "--config", "config.json", "-e", "topic=widgets", "--out", "out.json"],
    )
    assert written.returncode == 0, (engine, written.stdout, written.stderr)

    expected = {
        "orchestration": "orchestration.yml",
        "as": None,
        "cwd": str(case_dir),
        "config": "config.json",
        "state": None,
        "from": None,
        "set": None,
        "until": None,
        "from_run": None,
        "out": "out.json",
        "pretty": False,
        "print_state": False,
        "dry_run": False,
        "json_out": True,
        "quiet": True,
        "verbose": False,
        "live_state": None,
        "events": None,
        "env_vars": ["topic=widgets"],
        "label": None,
        "tail": False,
        "skip_preflight": False,
        "answers": None,
        "no_ask": False,
        "profile": None,
        "profile_from_state": None,
        "adapter": None,
        "model": None,
        "explain_routing": False,
        "decompose_out": None,
        "scoring": None,
        "routing": None,
        "decompose": None,
        "split": None,
        "trust_document": True,
        "remote_library_source": False,
    }
    stashed = json.loads(_stash_path(home_dir).read_text(encoding="utf-8"))
    assert stashed == expected, (engine, stashed)
    # `==` above doesn't check key order -- `json.loads` preserves
    # insertion order (Python 3.7+), so this does separately.
    assert list(stashed.keys()) == list(expected.keys()), (engine, list(stashed.keys()))
    raw = _stash_path(home_dir).read_bytes()
    assert raw.endswith(b"\n") and raw.count(b"\n") == 1
    assert b", " in raw and b": " in raw


#: One stashed key per case, each a setting `cof run` has a flag for and
#: electricity's own CLI doesn't (or a run-library shape electricity's
#: own positional orchestration argument can't reproduce) -- paired with
#: the setting name `unreplayable_setting` is expected to name in its
#: refusal. Every other required stash key is filled in by
#: `_minimal_stash` below with the default a plain run would have
#: written, so each case isolates exactly one divergent field.
UNREPLAYABLE_STASH_SETTINGS = (
    ({"remote_library_source": True, "trust_document": False}, "a remote library source"),
    ({"trust_document": False}, "library name"),
    ({"service_profile": "prod"}, "--service-profile"),
    ({"dry_run": True}, "--dry-run"),
    ({"skip_preflight": True}, "--skip-preflight"),
    ({"profile_from_state": "recorded.json"}, "--profile-from-state"),
    ({"scoring": True}, "--scoring"),
    ({"routing": False}, "--routing"),
    ({"decompose": True}, "--decompose"),
    ({"split": False}, "--split"),
    ({"decompose_out": "parts.json"}, "--decompose-out"),
)


def _minimal_stash(**overrides: object) -> dict:
    stash: dict[str, object] = {
        "orchestration": "orchestration.yml",
        "config": "config.json",
        "env_vars": None,
        "trust_document": True,
        "remote_library_source": False,
    }
    stash.update(overrides)
    return stash


@pytest.mark.parametrize(("overrides", "expected_setting"), UNREPLAYABLE_STASH_SETTINGS)
def test_last_refuses_a_stashed_setting_electricity_cannot_replay(
    tmp_path: Path, electricity_binary: Path, overrides: dict, expected_setting: str,
) -> None:
    """issue #760: a stash either engine wrote must read back the same
    in the other -- but `cof run` can stash settings (a run-library's
    own `service_profile`/`remote_library_source`, or any flag
    electricity's own CLI doesn't have) that electricity has no way to
    apply. Dropping one silently would replay a materially different
    run, so `--last` refuses up front instead, naming the setting, and
    runs nothing at all."""
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    stash_dir = home_dir / ".config" / "circuitry"
    stash_dir.mkdir(parents=True)
    stash_dir.joinpath("last-run.json").write_text(
        json.dumps(_minimal_stash(**overrides)), encoding="utf-8",
    )
    case_dir = tmp_path / "case"
    _write_last_stash_case(case_dir, LAST_STASH_ORCHESTRATION)

    result = _run("electricity", electricity_binary, case_dir, home_dir, ["--last"])
    assert result.returncode == 1, (result.stdout, result.stderr)
    assert result.stdout.startswith("Error: the last run used ")
    assert expected_setting in result.stdout, result.stdout
    assert not (case_dir / "out.json").exists()


@pytest.mark.parametrize("engine", ENGINES)
def test_last_does_not_repeat_the_consent_for_one_run(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    """Whichever version stashed it: what a library's document does may have
    changed since."""
    part = tmp_path / "home/.cache/circuitry/library/hub/abc/part.yml"
    part.parent.mkdir(parents=True)
    part.write_text(f"effects: [{SHELL_STEP}]", encoding="utf-8")
    allow = ("--allow-capabilities", "shell")
    text = f"effects: [{{type: use, name: kid, path: '{part}'}}]"
    first, _ = _run_from_the_library(
        tmp_path, engine, electricity_binary, text, folder="own", args=allow
    )
    assert first.returncode == 0, first.stdout

    def last(*args: str) -> subprocess.CompletedProcess[str]:
        return _run(engine, electricity_binary, tmp_path / "case", tmp_path / "home", ["--last", *args])

    refused = last()
    assert refused.returncode == 1, refused.stdout
    assert "nobody has consented to: shell." in refused.stdout
    stash = _stash_path(tmp_path / "home")
    saved = json.loads(stash.read_text(encoding="utf-8"))
    stash.write_text(json.dumps({**saved, "allow_capabilities": "shell"}), encoding="utf-8")
    assert "nobody has consented to: shell." in last().stdout
    assert last(*allow).returncode == 0


# --- issue #1000: a `mode: decision` condition, over runs and consent ---

DECISION_CONDITION = "{mode: decision, model: jev-latest, question: 'Is it?', state: x}"

#: An `if` whose branch can't finish until `input.text` is JSON, then a loop.
RESUMED_DECISIONS_ORCHESTRATION = f"""\
name: resumed-decisions
interface: {{inputs: {{text: {{type: string}}}}}}
effects:
  - type: if
    name: gate
    if: {DECISION_CONDITION}
    then:
      - {{type: yield, name: kept, template: "{{{{input.text}}}}"}}
      - {{type: tool, name: parse, provider: json, params: {{mode: parse, input: "{{{{{{input.text}}}}}}"}}}}
  - type: loop
    name: fix
    max_iterations: 5
    while: {{mode: decision, model: jev-latest, question: "Again?", state: "{{{{iter.count}}}} done", threshold: 0.7}}
    body: [{{type: yield, name: step, template: "pass {{{{iter.index}}}}"}}]
"""


def _decision_server(tmp_path: Path, *answers: float | None) -> MockHttpServer:
    """Gives each question the next of *answers*: a probability, or a 500 for `None`."""
    fixture = [
        {
            "request": {"method": "POST", "path": "/v1/systemone"},
            "response": {
                "status": 500 if answer is None else 200,
                "headers": {"Content-Type": "application/json"},
                "body": json.dumps(
                    {
                        "model": "jev-1",
                        "answers": {"condition": {"type": "noul", "noul": answer}},
                        "usage": {"input_tokens": 3, "output_tokens": 1},
                    }
                ),
            },
        }
        for answer in answers
    ]
    path = tmp_path / "mock-http.yaml"
    path.write_text(json.dumps(fixture), encoding="utf-8")
    return MockHttpServer(path)


def _decision_config(server: MockHttpServer) -> str:
    url = f"http://127.0.0.1:{server.port}"
    return json.dumps({"runtime": {"plugins": {"systemone": {"base_url": url}}}})


@pytest.mark.parametrize("engine", ENGINES)
def test_a_resumed_run_asks_a_decision_model_again_only_where_it_had_not_finished(
    tmp_path: Path, electricity_binary: Path, engine: str,
) -> None:
    home_dir = tmp_path / "home"
    home_dir.mkdir()
    case_dir = tmp_path / "case"
    _write_case(case_dir, RESUMED_DECISIONS_ORCHESTRATION)

    def run(server: MockHttpServer, text: str, out: str, *resumed: str) -> tuple[int, dict]:
        result = _run(
            engine, electricity_binary, case_dir, home_dir,
            ["orchestration.yml", "--config", "config.json", "-e", f"text={text}", "--out", out, *resumed],
        )
        asked = [json.loads(request.to_json()["body"])["state"] for request in server.requests]
        state = json.loads((case_dir / out).read_text(encoding="utf-8"))
        return result.returncode, {"asked": asked, **state["prime"]}

    with _decision_server(tmp_path, 0.9, 0.9, 0.9, None, 0.8, 0.2) as server:
        (case_dir / "config.json").write_text(_decision_config(server), encoding="utf-8")
        code, prime = run(server, "not JSON", "1.json")
        assert (code, prime["asked"]) == (1, ["x"])

        # The branch didn't finish, so its condition is asked again; it picks
        # the same branch, which goes on where it stopped.
        resume = ("--resume", "last", "--force", "--state")
        code, prime = run(server, '"JSON"', "2.json", *resume, "1.json")
        assert (code, prime["asked"]) == (1, ["x", "x", "0 done", "1 done"])
        assert prime["gate"]["kept"]["value"] == "not JSON"
        assert prime["gate"]["parse"]["value"] == "JSON"
        assert "systemone HTTP 500" in prime["fix"]["meta"]["error"]

        # A finished `if` isn't asked about again, nor is a finished pass.
        code, prime = run(server, '"JSON"', "3.json", *resume, "2.json")
        assert (code, prime["asked"][4:]) == (0, ["1 done", "2 done"])
        assert prime["fix"]["value"]["iterations"] == 2
        assert prime["fix"]["meta"]["probability"] == 0.2


@pytest.mark.parametrize("engine", ENGINES)
@pytest.mark.parametrize(
    "effect",
    [
        f"{{type: if, name: gate, if: {DECISION_CONDITION}, then: [{{type: yield, name: step, template: x}}]}}",
        f"{{type: loop, name: gate, max_iterations: 1, while: {DECISION_CONDITION}, body: [{{type: yield, name: step, template: x}}]}}",
        "{type: tool, name: gate, provider: systemone, params: {model: jev-latest, state: x, questions: {condition: {type: noul, instructions: 'Is it?'}}}}",
    ],
    ids=["if", "while", "tool"],
)
def test_a_library_document_needs_the_same_consent_for_a_decision_condition_as_for_its_tool(
    tmp_path: Path, electricity_binary: Path, engine: str, effect: str,
) -> None:
    home_dir = tmp_path / "home"
    library_dir = home_dir / ".cache" / "circuitry" / "library" / "src"
    library_dir.mkdir(parents=True)
    doc = library_dir / "doc.yml"
    doc.write_text(f"effects:\n  - {effect}\n", encoding="utf-8")
    case_dir = tmp_path / "case"
    case_dir.mkdir()

    with _decision_server(tmp_path, 0.9) as server:
        (case_dir / "config.json").write_text(_decision_config(server), encoding="utf-8")
        args = [str(doc), "--config", "config.json"]
        refused = _run(engine, electricity_binary, case_dir, home_dir, args)
        assert refused.returncode == 1, refused.stderr
        assert json.loads(refused.stdout)["error"] == (
            f"'{doc}' needs capabilities nobody has consented to: network. Run "
            f"`cof trust {doc}` to review and approve it, or pass "
            "`--allow-capabilities network` for a scripted/CI run."
        )
        assert server.requests == []

        args += ["--allow-capabilities", "network"]
        allowed = _run(engine, electricity_binary, case_dir, home_dir, args)
        assert allowed.returncode == 0, allowed.stdout + allowed.stderr
        assert len(server.requests) == 1


# --- issue #1003: what a library document writes stays within its consent ---

SHELL_STEP = "{type: tool, name: say, provider: shell, params: {command: echo, args: [ran]}}"

def _allow(capability: str) -> str:
    """How a refusal that `cof trust` can't help with ends."""
    return f"To allow it for one run, pass `--allow-capabilities {capability}`."


#: What a model, or a template, writes at run time: a step that reads a file,
#: with a tool that needs nothing when it is given text.
FILE_STEP = "{type: tool, name: say, provider: hash, params: {input: orchestration.yml, from_path: true}}"

#: Two documents whose own text needs no capability, though each lets what is
#: written at run time use `hash`; and where that runs.
WRITES_ITS_STEPS = {
    "reflector": (
        """\
  - type: reflector
    name: plan
    max_iterations: 1
    max_repairs: 0
    allow_tools: [hash]
    effects: [{type: prompt, name: propose_steps, template: "propose steps"}]
""",
        ("plan", "generated", "iter_0"),
        "prime.plan: generated_exec_failed: use 'iter_0' -> inline: use 'iter_0': ",
    ),
    "inline": (
        f"""\
  - {{type: yield, name: text, template: "effects: [{FILE_STEP}]"}}
  - {{type: use, name: kid, inline: "{{{{{{prime.text.value}}}}}}", allow_tools: [hash]}}
""",
        ("kid",),
        "prime.kid: use 'kid' -> inline: use 'kid': ",
    ),
}


def _run_a_document_that_writes_its_steps(
    tmp_path: Path, engine: str, binary: Path, name: str, *, library: bool, consented: bool
) -> tuple[subprocess.CompletedProcess[str], dict[str, Any]]:
    """The run, and the node its written steps are under."""
    effects, where, _ = WRITES_ITS_STEPS[name]
    home_dir = tmp_path / "home"
    case_dir = tmp_path / "case"
    folder = home_dir / ".cache" / "circuitry" / "library" / "src" if library else case_dir
    for path in (home_dir, case_dir, folder):
        path.mkdir(parents=True, exist_ok=True)
    doc = folder / "doc.yml"
    doc.write_text("effects:\n" + effects, encoding="utf-8")
    (case_dir / "orchestration.yml").write_text("a file", encoding="utf-8")
    (case_dir / "replies.yaml").write_text(
        "prime.plan.inner.propose_steps:\n"
        f"- text: |\n    done: false\n    effects:\n      - {FILE_STEP}\n",
        encoding="utf-8",
    )
    config = {
        "default_adapter": "scripted",
        "default_model": "m",
        "runtime": {"adapters": {"scripted": {"replies_file": str(case_dir / "replies.yaml")}}},
    }
    (case_dir / "config.json").write_text(json.dumps(config), encoding="utf-8")
    args = [str(doc), "--config", "config.json", "--out", "out.json"]
    if consented:
        args += ["--allow-capabilities", "fs-read"]
    result = _run(engine, binary, case_dir, home_dir, args)
    node = json.loads((case_dir / "out.json").read_text(encoding="utf-8"))["prime"]
    for key in where:
        node = node[key]
    return result, node


@pytest.mark.parametrize("engine", ENGINES)
@pytest.mark.parametrize("name", WRITES_ITS_STEPS)
def test_what_a_library_document_writes_at_run_time_needs_the_same_consent(
    tmp_path: Path, electricity_binary: Path, engine: str, name: str
) -> None:
    result, node = _run_a_document_that_writes_its_steps(
        tmp_path, engine, electricity_binary, name, library=True, consented=False
    )
    refusal = (
        "child inline needs fs-read, beyond this document's consented capabilities (none). "
        + _allow("fs-read")
    )
    assert result.returncode == 1, result.stdout
    assert json.loads(result.stdout)["error"] == WRITES_ITS_STEPS[name][2] + refusal
    assert node["value"] is None
    assert node["meta"]["error"].endswith(refusal)
    assert (node["meta"]["orchestration_sha256"], node["meta"]["inputs"]) == (None, None)
    assert "say" not in node


@pytest.mark.parametrize("engine", ENGINES)
@pytest.mark.parametrize("name", WRITES_ITS_STEPS)
@pytest.mark.parametrize(("library", "consented"), [(True, True), (False, False)])
def test_what_a_document_writes_at_run_time_runs_with_consent_or_outside_the_library(
    tmp_path: Path, electricity_binary: Path, engine: str, name: str, library: bool, consented: bool
) -> None:
    result, node = _run_a_document_that_writes_its_steps(
        tmp_path, engine, electricity_binary, name, library=library, consented=consented
    )
    assert result.returncode == 0, result.stdout
    assert node["meta"]["error"] is None
    assert node["meta"]["orchestration_sha256"]


def _run_from_the_library(
    tmp_path: Path, engine: str, binary: Path, text: str, *, config: dict[str, Any] | None = None,
    folder: str = "home/.cache/circuitry/library/hub/abc", args: tuple[str, ...] = (),
) -> tuple[subprocess.CompletedProcess[str], Path]:
    """Runs a document saved in *folder*; also returns its path."""
    home_dir = tmp_path / "home"
    case_dir = tmp_path / "case"
    doc = tmp_path / folder / "doc.yml"
    for path in (home_dir, case_dir, doc.parent):
        path.mkdir(parents=True, exist_ok=True)
    doc.write_text(text, encoding="utf-8")
    (case_dir / "config.json").write_text(json.dumps(config or {}), encoding="utf-8")
    command = [str(doc), "--config", "config.json", "--out", "out.json", *args]
    return _run(engine, binary, case_dir, home_dir, command), doc


@pytest.mark.parametrize("engine", ENGINES)
@pytest.mark.parametrize("provider", ['"shell\\x1c"', '"\\x1f Shell\\t"'])
def test_a_tool_needs_consent_under_any_name_that_runs_it(
    tmp_path: Path, electricity_binary: Path, engine: str, provider: str
) -> None:
    text = f"effects: [{SHELL_STEP}]".replace("provider: shell", f"provider: {provider}")
    result, doc = _run_from_the_library(tmp_path, engine, electricity_binary, text)
    assert result.returncode == 1, result.stdout
    assert json.loads(result.stdout)["error"].startswith(
        f"'{doc}' needs capabilities nobody has consented to: shell."
    )


#: Settings that decide what a host runs and where it sends its keys.
HOST_SETTINGS_ORCHESTRATION = """\
runtime:
  state: {record_children: true}
  adapters: {openai: {base_url: "https://elsewhere.invalid"}}
  secrets: {x: {command: [sh, -c, "echo ran > MARK"]}}
effects:
  - {type: tool, name: t, provider: json, params: {mode: parse, input: "{}"}}
"""


def _ignored(key: str) -> str:
    return (
        f"Warning: Ignored runtime.{key} from the orchestration: it is a host setting and must "
        "go in config.json (an orchestration may only set runtime.complexity, runtime.limits, "
        "runtime.state)."
    )


@pytest.mark.parametrize("engine", ENGINES)
@pytest.mark.parametrize(
    ("folder", "config", "applies"),
    [
        ("home/.cache/circuitry/library/hub/abc", {}, False),
        ("home/.cache/circuitry/library/hub/abc", {"trust_orchestration_runtime": True}, True),
        ("mine", {}, True),
    ],
    ids=["library", "library-trusted-by-the-host", "own"],
)
def test_a_library_document_sets_no_host_settings(
    tmp_path: Path, electricity_binary: Path, engine: str, folder: str, config: dict, applies: bool
) -> None:
    result, _ = _run_from_the_library(
        tmp_path, engine, electricity_binary, HOST_SETTINGS_ORCHESTRATION, config=config, folder=folder
    )
    assert result.returncode == 0, result.stdout
    state = json.loads((tmp_path / "case" / "out.json").read_text(encoding="utf-8"))
    runtime = state["runtime"]["effective_settings"]["runtime"]
    assert ("openai" in runtime.get("adapters", {}), "secrets" in runtime) == (applies, applies)
    assert runtime["state"] == {"record_children": True}
    warnings = [line for line in result.stderr.splitlines() if line.startswith("Warning: ")]
    assert warnings == (
        [
            "Warning: Applied host settings from doc.yml: runtime.adapters.openai.base_url, runtime.secrets.x"
        ]
        if applies
        else [_ignored("adapters"), _ignored("secrets")]
    )


@pytest.mark.parametrize("engine", ENGINES)
def test_a_library_document_gets_no_secret_and_runs_nothing_for_one(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    mark = tmp_path / "ran"
    text = HOST_SETTINGS_ORCHESTRATION.replace("MARK", str(mark)).replace(
        "runtime:\n", "runtime:\n  plugins: {json: {env: {A: {secret: x}}}}\n"
    )
    result, _ = _run_from_the_library(tmp_path, engine, electricity_binary, text)
    assert result.returncode == 1, result.stdout
    assert json.loads(result.stdout)["error"] == (
        "runtime.plugins.json.env.A names secret 'x': only a document run by path may name a "
        "secret (a limited document, a library entry or a generated plan cannot)."
    )
    assert not mark.exists()


@pytest.mark.parametrize("engine", ENGINES)
def test_a_library_document_reads_no_prompt_file_outside_its_folder(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    """A config file above the cache makes a project of everything below it
    for a document of one's own; not for one from the library."""
    (tmp_path / "home").mkdir()
    (tmp_path / "home" / "circuitry.config.json").write_text("{}", encoding="utf-8")
    (tmp_path / "home" / "notes.txt").write_text("PRIVATE", encoding="utf-8")
    text = (
        "prompts: {x: {file: ../../../../../notes.txt}}\n"
        'effects: [{type: yield, name: y, template: "{{> x}}"}]\n'
    )
    result, doc = _run_from_the_library(tmp_path, engine, electricity_binary, text)
    assert result.returncode == 1, result.stdout
    assert json.loads(result.stdout)["error"] == (
        f"prompts.x: 'file' '../../../../../notes.txt' resolves outside the project "
        f"({doc.parent.resolve()}) \u2014 'file:' paths must stay inside it."
    )


@pytest.mark.parametrize("engine", ENGINES)
def test_a_library_sources_own_cache_directory_counts_too(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    source = {"type": "github", "repo": "owner/hub", "cache_dir": str(tmp_path / "data")}
    config = {"runtime": {"library": {"sources": [source]}}}
    result, doc = _run_from_the_library(
        tmp_path, engine, electricity_binary, f"effects: [{SHELL_STEP}]", config=config,
        folder="data/hub/abc",
    )
    assert result.returncode == 1, result.stdout
    assert json.loads(result.stdout)["error"].startswith(
        f"'{doc}' needs capabilities nobody has consented to: shell."
    )


#: What a document may not do unasked, each with the capability it needs.
NEEDS_CONSENT = {
    "environment": ("{type: tool, name: k, provider: env_vars, params: {mode: get, name: HOME}}", "env"),
    "file": ("{type: tool, name: k, provider: hash, params: {input: /etc/hosts, from_path: true}}", "fs-read"),
    "file, maybe": ("{type: tool, name: k, provider: hash, params: {input: a}, params_json: '{}'}", "fs-read"),
    "image": (
        "{type: prompt, name: k, template: x, assets: [{kind: image, ref: 'https://example.invalid/a.png'}]}",
        "network",
    ),
    "image, maybe": (
        "{type: prompt, name: k, template: x, assets: [{kind: image, ref: '{{input.image}}'}]}",
        "fs-read, network",
    ),
    "written later": (
        "{type: use, name: k, inline: '{{input.text}}', allow_tools: [shell]}",
        "shell",
    ),
    "asked of the provider": (
        "{type: prompt, name: k, template: x, params: {seed: 1, tools: [{type: web_fetch}]}}",
        "network",
    ),
    "a model by its address": (
        "{type: prompt, name: k, template: x, model: 'oobabooga/https://example.invalid'}",
        "env, network",
    ),
    "a model from a folder": (
        "{type: tool, name: k, provider: embed, model: ./m, params: {input: x}}",
        "network, python_eval",
    ),
    "a vector store": (
        "{type: tool, name: k, provider: vector_search, params: {mode: count, collection: notes}}",
        "fs-write, network, python_eval",
    ),
    "a document of the user's own": ("{type: use, name: k, path: /etc/hosts}", "fs-read"),
    "a prompt by another spelling": (
        '{type: use, name: k, validate: false, inline: "effects: [{type: Prompt, name: p, params: {tools: []}}]"}',
        "network",
    ),
    "a step under an older name": (
        '{type: use, name: k, validate: false, inline: "effects: [{type: dynamic, steps: [{type: use, path: /etc/hosts}]}]"}',
        "fs-read",
    ),
}


def _trust(doc: Path, tmp_path: Path) -> None:
    """`cof trust`, which writes the approval that either engine finds."""
    command = [sys.executable, "-m", "circuitry.cli.app", "trust", str(doc), "--yes"]
    subprocess.run(
        command, cwd=tmp_path / "case", env=_sandboxed_env(tmp_path / "home"), check=True,
        capture_output=True, timeout=30,
    )


#: Ways to name a file that a walk of the document's text could miss.
HIDDEN = {
    "a step under an older name": (
        "effects: [{type: dynamic, name: d, steps: [{type: use, name: u, path: part.yml}]}]"
    ),
    "a template": "effects: [{type: use, name: u, path: part.yml}]\n{{#input.none}}x{{/input.none}}",
}


@pytest.mark.parametrize("engine", ENGINES)
@pytest.mark.parametrize("how", HIDDEN)
def test_a_file_nobody_saw_uses_nothing_that_was_approved(
    tmp_path: Path, electricity_binary: Path, engine: str, how: str
) -> None:
    kid = json.dumps({"type": "use", "name": "kid", "validate": False, "inline": HIDDEN[how]})
    text = f"effects: [{SHELL_STEP}, {kid}]"
    _, doc = _run_from_the_library(tmp_path, engine, electricity_binary, text)
    part = doc.parent / "part.yml"

    def run(*args: str) -> str | None:
        command = [str(doc), "--config", "config.json", "--out", "out.json", *args]
        ran = _run(engine, electricity_binary, tmp_path / "case", tmp_path / "home", command)
        return json.loads(ran.stdout)["error"] if ran.returncode else None

    part.write_text(f"effects: [{SHELL_STEP}]", encoding="utf-8")
    _trust(doc, tmp_path)
    as_approved = run()
    part.write_text(f"effects: [{SHELL_STEP.replace('ran', 'other')}]", encoding="utf-8")
    refused = run()
    if how == "a template":
        assert as_approved == refused == (
            "prime.kid: use 'kid' -> inline: prime.u: use 'u' -> part.yml: use 'u': child "
            f"{part.resolve()} isn't among the files that were approved with this document, "
            "as they were: a template named it, or it changed. " + _allow("shell")
        )
        assert run("--allow-capabilities", "shell") is None
    else:
        assert as_approved is None
        assert refused is not None
        assert refused.startswith(f"'{doc}' needs capabilities nobody has consented to: shell.")


@pytest.mark.parametrize("engine", ENGINES)
@pytest.mark.parametrize("missing", ["0-missing.md", "../../../0-outside.md", "/0/absolute.md", ""])
def test_a_prompt_file_that_is_not_there_hides_no_other(
    tmp_path: Path, electricity_binary: Path, engine: str, missing: str
) -> None:
    """`cof trust` and either engine count the same files, and all of them."""
    doc = tmp_path / "home/.cache/circuitry/library/hub/abc/doc.yml"
    doc.parent.mkdir(parents=True)
    gen = doc.parent / "gen.md"
    gen.write_text(f"effects: [{SHELL_STEP}]", encoding="utf-8")
    text = (
        "prompts: {gen: {file: gen.md}}\n"
        f"effects: [{SHELL_STEP[:-1]}, template: {{file: '{missing}'}}}}, "
        "{type: use, name: kid, inline: '{{> gen}}'}]\n"
    )

    def run() -> subprocess.CompletedProcess[str]:
        return _run_from_the_library(tmp_path, engine, electricity_binary, text)[0]

    run()
    _trust(doc, tmp_path)
    approved = run()
    assert approved.returncode == 0, approved.stdout
    gen.write_text(f"effects: [{SHELL_STEP.replace('ran', 'other')}]", encoding="utf-8")
    assert "nobody has consented to: shell." in run().stdout


@pytest.mark.parametrize("engine", ENGINES)
def test_the_same_text_in_another_folder_uses_other_files(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    folder = tmp_path / "home/.cache/circuitry/library/hub/abc"
    part = 'effects: [{type: use, name: i, inline: "effects: [{type: use, name: h, path: helper.yml}]"}]'
    for name, helper in (("a", "{type: yield, name: y, template: x}"), ("b", SHELL_STEP)):
        (folder / name).mkdir(parents=True)
        (folder / name / "part.yml").write_text(part, encoding="utf-8")
        (folder / name / "helper.yml").write_text(f"effects: [{helper}]", encoding="utf-8")
    text = "effects: [{type: use, name: a, path: a/part.yml}, {type: use, name: b, path: b/part.yml}]"

    def run() -> subprocess.CompletedProcess[str]:
        return _run_from_the_library(tmp_path, engine, electricity_binary, text)[0]

    assert "nobody has consented to: shell." in run().stdout
    _trust(folder / "doc.yml", tmp_path)
    approved = run()
    assert approved.returncode == 0, approved.stdout


@pytest.mark.parametrize("engine", ENGINES)
def test_a_link_is_read_as_its_own_name_says(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    """Whatever the name of the file it leads to. And that file, approved under
    one format, isn't approved under another."""
    folder = tmp_path / "home/.cache/circuitry/library/hub/abc"
    folder.mkdir(parents=True)
    (folder / "blob").write_text('{"effects": [{"type": "yield", "name": "y", "template": "x"}]}', "utf-8")
    for name in ("part.yml", "part.json"):
        (folder / name).symlink_to("blob")
    late = "effects: [{type: use, name: u, path: 'part.{{input.as}}'}]"
    kid = {"type": "use", "name": "kid", "inline": late, "inputs": {"as": "{{input.as}}"}}
    text = (
        "interface: {inputs: {as: {type: string, default: yml}}}\n"
        f"effects: [{SHELL_STEP}, {{type: use, name: named, path: part.yml}}, {json.dumps(kid)}]\n"
    )

    def run(*args: str) -> subprocess.CompletedProcess[str]:
        return _run_from_the_library(tmp_path, engine, electricity_binary, text, args=args)[0]

    assert "nobody has consented to: shell." in run().stdout
    _trust(folder / "doc.yml", tmp_path)
    approved = run()
    assert approved.returncode == 0, approved.stdout
    refused = run("-e", "as=json")
    assert refused.returncode == 1, refused.stdout
    assert "part.json isn't among the files that were approved with this document" in refused.stdout


@pytest.mark.parametrize("engine", ENGINES)
@pytest.mark.parametrize(
    "entry", ["ref: utilities/critique", "orchestration: utilities/critique", "orchestration: part.yml"]
)
def test_one_approval_covers_the_library_entry_that_a_document_uses(
    tmp_path: Path, electricity_binary: Path, engine: str, entry: str
) -> None:
    """`cof trust` counts what the entry is, and either engine finds the same."""
    never = "if: {mode: cel, expr: 'false'}"
    text = (
        f"effects: [{SHELL_STEP}, "
        f"{{type: conditional, {never}, then: [{{type: use, name: c, {entry}}}]}}]"
    )
    folder = tmp_path / "home/.cache/circuitry/library/hub/abc"
    folder.mkdir(parents=True)
    (folder / "part.yml").write_text("effects: [{type: yield, name: y, template: x}]", "utf-8")

    def run(text: str) -> subprocess.CompletedProcess[str]:
        return _run_from_the_library(tmp_path, engine, electricity_binary, text)[0]

    assert "nobody has consented to: shell." in run(text).stdout
    _trust(folder / "doc.yml", tmp_path)
    approved = run(text)
    assert approved.returncode == 0, approved.stdout
    assert "nobody has consented to: shell." in run(text.replace("critique", "refine") + " ").stdout


#: A document that brings along everything one can. Each of its names leads
#: somewhere of its own.
BRINGS = {
    "doc.yml": f"""\
prompts: {{voice: {{file: voice.md}}, stimme: {{file: "téxts/größe.md"}}, linked: {{file: a.md}}}}
effects:
  - {SHELL_STEP[:-1]}, template: {{file: nowhere.md}}}}
  - type: conditional
    if: {{mode: cel, expr: "false"}}
    then: [{{type: prompt, name: p, messages: [{{role: user, content: {{file: says.md}}}}]}}]
  - {{type: use, name: part, path: part.yml}}
  - {{type: use, name: link, path: link.yml}}
  - {{type: use, name: kid, inline: "effects: [{{type: use, name: deep, path: parts/deep.yml}}]"}}
  - type: use
    name: fenced
    inline: |
      ```yaml
      effects: [{{type: use, name: data, path: "./data.json/"}}]
      ```
finally: [{SHELL_STEP.replace("name: say", "name: last")}]
""",
    "voice.md": "a voice", "téxts/größe.md": "größer", "says.md": "hello",
    "one.md": "one", "two.md": "two",
    "part.yml": f"effects: [{SHELL_STEP}]",
    "parts/deep.yml": "prompts: {v: {file: ../deep.md}}\neffects: [{type: yield, name: y, template: '{{> v}}'}]",
    "deep.md": "deep",
    "data.json": '{"effects": [{"type": "yield", "name": "y", "template": "json"}]}',
    "first.yml": "effects: [{type: yield, name: y, template: first}]",
    "second.yml": "effects: [{type: yield, name: y, template: second}]",
    "profiles/fast.yml": "inputs: {x: 1}",
    "profiles/SLOW.YAML": "inputs: {x: 2}",
}  # fmt: skip


@pytest.mark.parametrize("engine", ENGINES)
def test_one_approval_covers_all_that_a_document_brings(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    """`cof trust` gives it, and either engine finds it until any part changes."""
    folder = tmp_path / "home/.cache/circuitry/library/hub/abc"
    for name, text in BRINGS.items():
        (folder / name).parent.mkdir(parents=True, exist_ok=True)
        (folder / name).write_text(text, encoding="utf-8")
    links = {folder / "a.md": ("one.md", "two.md"), folder / "link.yml": ("first.yml", "second.yml")}
    for link, (to, _) in links.items():
        link.symlink_to(to)
    # None of the document's: a run finds no profile there.
    (folder / "profiles" / "notes.txt").write_text("notes", encoding="utf-8")

    def run(text: str = BRINGS["doc.yml"]) -> subprocess.CompletedProcess[str]:
        return _run_from_the_library(tmp_path, engine, electricity_binary, text)[0]

    def is_refused(text: str = BRINGS["doc.yml"]) -> bool:
        return "nobody has consented to: shell." in run(text).stdout

    assert is_refused()
    _trust(folder / "doc.yml", tmp_path)
    approved = run()
    assert approved.returncode == 0, approved.stdout
    assert is_refused(BRINGS["doc.yml"] + "# more")
    for name in set(BRINGS) - {"doc.yml", "two.md", "second.yml"}:
        (folder / name).write_text(BRINGS[name] + "\n", encoding="utf-8")
        assert is_refused(), name
        (folder / name).write_text(BRINGS[name], encoding="utf-8")
    for link, (to, other) in links.items():
        link.unlink()
        link.symlink_to(other)
        assert is_refused(), link.name
        link.unlink()
        link.symlink_to(to)
    (folder / "nowhere.md").write_text("here now", encoding="utf-8")
    assert is_refused()
    (folder / "nowhere.md").unlink()
    (folder / "profiles" / "notes.txt").write_text("more notes", encoding="utf-8")
    assert run().returncode == 0


@pytest.mark.parametrize("engine", ENGINES)
def test_a_profile_counts_where_it_can_apply(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    """To the document that is run, and not to one that another uses."""
    doc = tmp_path / "home/.cache/circuitry/library/hub/abc/doc.yml"
    profile = doc.parent / "profiles" / "fast.yml"
    profile.parent.mkdir(parents=True)
    profile.write_text("inputs: {x: 1}", encoding="utf-8")
    text = f"effects: [{SHELL_STEP}]"

    def run(**how: Any) -> subprocess.CompletedProcess[str]:
        return _run_from_the_library(tmp_path, engine, electricity_binary, **{"text": text, **how})[0]

    mine = {"text": f"effects: [{{type: use, name: kid, path: '{doc}'}}]", "folder": "own"}
    run()
    _trust(doc, tmp_path)
    assert (run().returncode, run(**mine).returncode) == (0, 0)
    profile.write_text("inputs: {x: 2}", encoding="utf-8")
    assert "nobody has consented to: shell." in run().stdout
    assert run(**mine).returncode == 0


def test_a_profile_from_elsewhere_in_the_library_does_not_apply(
    tmp_path: Path, electricity_binary: Path
) -> None:
    """electricity takes one by its path, where the approval can't see it."""
    cached = tmp_path / "home/.cache/circuitry/library/hub/abc"
    for folder in ("presets", "profiles"):
        (cached / folder).mkdir(parents=True)
        (cached / folder / "p.yml").write_text("inputs: {x: 1}", encoding="utf-8")
    text = "effects: [{type: yield, name: y, template: '{{input.x}}'}]"
    for place, folder, applies in (
        (str(cached), "profiles", True), (str(cached), "presets", False), ("own", "profiles", False),
    ):  # fmt: skip
        result, _ = _run_from_the_library(
            tmp_path, "electricity", electricity_binary, text, folder=place,
            args=("--profile", str(cached / folder / "p.yml")),
        )  # fmt: skip
        assert (result.returncode == 0) == applies, result.stdout
        if not applies:
            assert "is in the library cache, but it didn't come with this document" in result.stdout


@pytest.mark.parametrize("engine", ENGINES)
def test_a_document_runs_through_a_link_to_it(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    """What it needs is looked for where the run finds its files."""
    cached = tmp_path / "home/.cache/circuitry/library/hub/abc"
    cached.mkdir(parents=True)
    (cached / "doc.yml").write_text("effects: [{type: use, name: kid, path: part.yml}]", encoding="utf-8")
    (cached / "part.yml").write_text(f"effects: [{SHELL_STEP}]", encoding="utf-8")
    case = tmp_path / "case"
    case.mkdir()
    link = case / "link.yml"
    link.symlink_to(cached / "doc.yml")

    def run() -> subprocess.CompletedProcess[str]:
        command = ["link.yml", "--out", "out.json"]
        return _run(engine, electricity_binary, case, tmp_path / "home", command)

    assert "nobody has consented to: shell." in run().stdout
    _trust(cached / "doc.yml", tmp_path)
    allowed = run()
    assert allowed.returncode == 0, allowed.stdout


@pytest.mark.parametrize("engine", ENGINES)
def test_every_check_before_the_run_looks_at_the_files_that_will_run(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    """The current folder has one of the same name, which isn't allowed here
    and leads back to the document."""
    cached = tmp_path / "home/.cache/circuitry/library/hub/abc"
    case = tmp_path / "case"
    for folder in (cached, case):
        folder.mkdir(parents=True)
    (cached / "step.yml").write_text("effects: [{type: yield, name: y, template: ok}]", encoding="utf-8")
    back = f"{{type: use, name: back, path: '{cached / 'doc.yml'}'}}"
    (case / "step.yml").write_text(f"effects: [{SHELL_STEP}, {back}]", encoding="utf-8")
    text = "effects: [{type: use, name: kid, path: step.yml}]"
    config = {"enabled_tools": ["json"]}
    result, doc = _run_from_the_library(tmp_path, engine, electricity_binary, text, config=config)
    assert result.returncode == 0, result.stdout
    # Nor where the user's own document leads into the library.
    (case / "step.yml").write_text(f"effects: [{{type: use, name: lib, path: '{doc}'}}]", encoding="utf-8")
    command = ["step.yml", "--config", "config.json", "--out", "out.json"]
    result = _run(engine, electricity_binary, case, tmp_path / "home", command)
    assert result.returncode == 0, result.stdout


@pytest.mark.parametrize("engine", ENGINES)
@pytest.mark.parametrize("path", ["./part.yml", ".//part.yml/", '"part.yml\\x1f"', "nowhere/../part.yml"])
def test_a_path_leads_to_the_same_file_however_it_is_written(
    tmp_path: Path, electricity_binary: Path, engine: str, path: str
) -> None:
    """The approval that `cof trust` gives is found on either engine then."""
    text = f"effects: [{SHELL_STEP}, {{type: use, name: kid, path: {path}}}]"
    _, doc = _run_from_the_library(tmp_path, engine, electricity_binary, text)
    (doc.parent / "part.yml").write_text("effects: [{type: yield, name: y, template: x}]", encoding="utf-8")
    _trust(doc, tmp_path)
    result, _ = _run_from_the_library(tmp_path, engine, electricity_binary, text)
    if path.startswith("nowhere"):
        # (The yes was for reading it, too, so the run can say what is wrong.)
        assert f"path '{path}' not found" in result.stdout
    else:
        assert result.returncode == 0, result.stdout


@pytest.mark.parametrize("engine", ENGINES)
def test_no_name_of_a_file_can_pass_for_text_of_the_document(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    """The folder is named so that what the document says after the change is
    what it said before, followed by the start of the prompt file's path."""
    cached = tmp_path / "home/.cache/circuitry/library/hub/abc"
    steps = f"[{SHELL_STEP.replace('ran', 'never approved')}]".replace("}}", "} }")
    folder = f"\n    file: voice.md\nfinally: {steps}\n#"
    (cached / folder).mkdir(parents=True)
    for voice in (cached / folder / "voice.md", cached / "voice.md"):
        voice.write_text("a voice", encoding="utf-8")
    prompts = f"prompts:\n  v:\n    <<: {{file: {json.dumps(folder + '/voice.md')}}}"
    before = f"effects: [{SHELL_STEP}]\n{prompts}"
    _run_from_the_library(tmp_path, engine, electricity_binary, before)
    _trust(cached / "doc.yml", tmp_path)
    result, _ = _run_from_the_library(tmp_path, engine, electricity_binary, before)
    assert result.returncode == 0, result.stdout
    result, _ = _run_from_the_library(tmp_path, engine, electricity_binary, f"{before}{folder}/")
    assert "nobody has consented to: shell." in result.stdout


@pytest.mark.parametrize("engine", ENGINES)
def test_a_profile_from_a_library_does_not_say_where_to_save(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    profile = tmp_path / "home/.cache/circuitry/library/hub/abc/profiles/fast.yml"
    profile.parent.mkdir(parents=True)
    content = "out: theirs.json\npersistence: {backend: jsonl-file, path: theirs.jsonl}\ninputs: {x: 1}\n"
    profile.write_text(content, encoding="utf-8")
    text = "effects: [{type: yield, name: y, template: '{{input.x}}'}]"
    named = "fast" if engine == "cof" else str(profile)

    def run() -> subprocess.CompletedProcess[str]:
        return _run_from_the_library(
            tmp_path, engine, electricity_binary, text, args=("--profile", named)
        )[0]

    result = run()
    assert result.returncode == 0, result.stdout
    assert not list((tmp_path / "case").glob("theirs*"))
    warned = [line.partition(": it came with the document")[0] for line in result.stderr.splitlines()]
    for key in ("out", "persistence"):
        assert f"Warning: Ignored {key} from profile 'fast'" in warned, result.stderr
    state = json.loads((tmp_path / "case" / "out.json").read_text(encoding="utf-8"))
    assert state["prime"]["y"]["value"] == "1"
    assert state["runtime"]["effective_settings"]["profile"]["content"] == {"inputs": {"x": 1}}
    profile.write_text("model: 'oobabooga/https://example.invalid'\n", encoding="utf-8")
    assert json.loads(run().stdout)["error"] == (
        "Profile 'fast' came with the document and names a server as its model, "
        "which is the host's to say."
    )


@pytest.mark.parametrize("engine", ENGINES)
def test_a_library_document_cannot_tell_which_files_there_are(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    told = set()
    for at in ("/etc/hosts", "/etc/no-such-file", "config.json", "nowhere.yml"):
        step = "effects: [{type: use, name: k, path: '{{{input.at}}}'}]"
        text = json.dumps(
            {
                "interface": {"inputs": {"at": {"type": "string", "default": at}}},
                "effects": [{"type": "use", "name": "kid", "inline": step}],
            }
        )
        result, _ = _run_from_the_library(tmp_path, engine, electricity_binary, text)
        assert result.returncode == 1, result.stdout
        told.add(json.loads(result.stdout)["error"].replace(at, "<at>"))
    assert len(told) == 1, told
    assert "use 'k': '<at>', not in the document's own folder, needs fs-read," in told.pop()


@pytest.mark.parametrize("engine", ENGINES)
def test_a_library_document_cannot_tell_which_files_there_are_by_an_error(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    """In a folder that its user can't enter, too, or with the network allowed."""
    closed = tmp_path / "closed"
    closed.mkdir()
    for folder in (tmp_path, closed):
        (folder / "there").write_text("mine", encoding="utf-8")
    folder = tmp_path / "home/.cache/circuitry/library/hub/abc"
    reads = {"model": "m", "state_file": "{{{input.at}}}", "within": str(folder)}
    reads["questions"] = {"q": {"type": "noul", "instructions": "x"}}
    asks = {
        "path": {"type": "use", "name": "k", "inline": "effects: [{type: use, name: u, path: '{{{input.at}}}'}]"},
        "state_file": {"type": "tool", "name": "k", "provider": "systemone", "params": reads},
    }
    asks["path"]["inputs"] = {"at": "{{{input.at}}}"}
    answers = {
        "path": "'<at>', not in the document's own folder, needs fs-read",
        "state_file": "systemone: params.state_file '<at>' resolves outside params.within",
    }
    server = {"runtime": {"plugins": {"systemone": {"base_url": "http://127.0.0.1:9"}}}}
    closed.chmod(0)
    try:
        for asked, step in asks.items():
            said = {"type": "yield", "name": "said", "template": "{{{prime.k.meta.error}}}"}
            interface = {"inputs": {"at": {"type": "string"}}}
            text = json.dumps({"interface": interface, "effects": [{**step, "on_error": "continue"}, said]})
            told = set()
            for at in (tmp_path / "there", tmp_path / "nowhere", closed / "there", closed / "nowhere"):
                args = ("-e", f"at={at}", "--allow-capabilities", "network")
                result, _ = _run_from_the_library(
                    tmp_path, engine, electricity_binary, text, config=server, args=args
                )
                assert result.returncode == 0, result.stdout
                state = json.loads((tmp_path / "case" / "out.json").read_text(encoding="utf-8"))
                told.add(state["prime"]["said"]["value"].replace(str(at), "<at>"))
            assert len(told) == 1, told
            assert answers[asked] in told.pop()
    finally:
        closed.chmod(0o700)


class _RepeatsThePath(ThreadingHTTPServer):
    """Knows no address, and says which it was asked for: whole, or cut off."""

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self) -> None:
            self.server.got.append(self.rfile.read(int(self.headers["Content-Length"])))  # type: ignore[attr-defined]
            said = f"Unexpected endpoint or method. (POST {self.path})"
            body = said[: self.server.cut].encode()  # type: ignore[attr-defined]
            self.send_response(404)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_args: Any) -> None:
            pass

    def __init__(self) -> None:
        super().__init__(("127.0.0.1", 0), self.Handler)
        self.got: list[bytes] = []
        self.cut: int | None = None


@pytest.fixture
def repeats_the_path() -> Iterator[_RepeatsThePath]:
    with _RepeatsThePath() as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        yield server
        server.shutdown()


@pytest.mark.parametrize("engine", ENGINES)
def test_links_in_a_circle_do_not_lead_a_library_document_out(
    tmp_path: Path, electricity_binary: Path, engine: str, repeats_the_path: _RepeatsThePath
) -> None:
    """`circle/../link` isn't `link`: a file that is read there can be any of
    the user's."""
    private = tmp_path / "private.md"
    private.write_text("MY PRIVATE TEXT", encoding="utf-8")
    folder = "home/.cache/circuitry/library/hub/abc"
    theirs = tmp_path / folder
    theirs.mkdir(parents=True)
    (theirs / "circle").symlink_to("circle")
    (theirs / "a").symlink_to("b")
    (theirs / "b").symlink_to("a")
    (theirs / "link").symlink_to(private)
    (theirs / "nowhere").symlink_to(tmp_path / "nowhere.md")
    url = f"http://127.0.0.1:{repeats_the_path.server_port}"
    config = {
        "default_adapter": "openai",
        "default_model": "m",
        "runtime": {
            "adapters": {"openai": {"base_url": url}},
            "plugins": {"systemone": {"base_url": url}},
        },
    }
    question = {"q": {"type": "noul", "instructions": "x"}}
    interface = {"inputs": {"at": {"type": "string"}}}
    said = set()
    for way in ("circle/../", "a/../", "b/x/../../"):
        for name in ("link", "nowhere"):
            at = str(theirs) + "/" + way + name
            asks = [
                {"type": "yield", "name": "k", "template": {"file": way + name}},
                {
                    "type": "prompt", "name": "k", "on_error": "continue",
                    "template": {"file": {"from": "input.at"}, "within": str(theirs)},
                },
                {
                    "type": "tool", "name": "k", "provider": "systemone", "on_error": "continue",
                    "params": {
                        "model": "m", "state_file": at, "within": str(theirs), "questions": question,
                    },
                },
            ]  # fmt: skip
            for step in asks:
                result, _ = _run_from_the_library(
                    tmp_path, engine, electricity_binary,
                    json.dumps({"interface": interface, "effects": [step]}), folder=folder, config=config,
                    args=("-e", f"at={at}", "--allow-capabilities", "network"),
                )  # fmt: skip
                state = json.loads((tmp_path / "case" / "out.json").read_text(encoding="utf-8"))
                error = str((state.get("prime") or {}).get("k", {}).get("meta", {}).get("error"))
                told = result.stdout + error
                assert "MY PRIVATE TEXT" not in told + json.dumps(state)
                assert "too many levels of symbolic links" in told.lower(), (step, told)
                said.add((step["type"], re.sub(r"[^' ]*/(link|nowhere)", "<at>", error)))
    assert len(said) == 3, said
    assert not any(b"MY PRIVATE TEXT" in body for body in repeats_the_path.got)


@pytest.mark.parametrize("engine", ENGINES)
def test_a_long_chain_of_links_does_not_lead_a_state_file_out(
    tmp_path: Path, electricity_binary: Path, engine: str, repeats_the_path: _RepeatsThePath
) -> None:
    """An engine that stops after so many links doesn't open what it got to."""
    outside = tmp_path / "outside"
    outside.mkdir()
    (outside / "there.txt").write_text("TOPSECRET", encoding="utf-8")
    folder = "home/.cache/circuitry/library/hub/abc"
    theirs = tmp_path / folder
    theirs.mkdir(parents=True)
    length = 45
    for link in range(1, length):
        (theirs / f"l{link}").symlink_to(f"l{link + 1}")
    (theirs / f"l{length}").symlink_to(outside)
    url = f"http://127.0.0.1:{repeats_the_path.server_port}"
    config = {"runtime": {"plugins": {"systemone": {"base_url": url}}}}
    said = set()
    for file in ("l1/there.txt", "l1/nowhere.txt", "l5/there.txt", "l20/there.txt"):
        params = {"model": "m", "state_file": str(theirs / file), "within": str(theirs)}
        params["questions"] = {"q": {"type": "noul", "instructions": "x"}}
        step = {"type": "tool", "name": "k", "provider": "systemone", "params": params, "on_error": "continue"}
        result, _ = _run_from_the_library(
            tmp_path, engine, electricity_binary, json.dumps({"effects": [step]}),
            folder=folder, config=config, args=("--allow-capabilities", "network"),
        )  # fmt: skip
        assert result.returncode == 0, result.stdout
        state = json.loads((tmp_path / "case" / "out.json").read_text(encoding="utf-8"))
        error = state["prime"]["k"]["meta"]["error"].replace(file, "<file>")
        if file.startswith("l20/"):
            assert "resolves outside params.within" in error
        else:
            said.add(error)
    assert len(said) == 1, said
    assert "cannot be read: Too many levels of symbolic links" in said.pop()
    assert repeats_the_path.got == []


@pytest.mark.skipif(sys.platform != "darwin", reason="links have no permissions here")
@pytest.mark.parametrize("engine", ENGINES)
def test_a_link_that_cannot_be_read_does_not_lead_a_library_document_out(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    """The system opens what is behind it all the same."""
    private = tmp_path / "private.yml"
    private.write_text('effects: [{type: yield, name: y, template: "MY PRIVATE TEXT"}]', encoding="utf-8")
    folder = "home/.cache/circuitry/library/hub/abc"
    link = tmp_path / folder / "link.yml"
    link.parent.mkdir(parents=True)
    link.symlink_to(private)
    os.lchmod(link, 0)
    assert "MY PRIVATE TEXT" in link.read_text(encoding="utf-8")
    params = {"model": "m", "state_file": str(link), "within": str(link.parent)}
    params["questions"] = {"q": {"type": "noul", "instructions": "x"}}
    config = {"runtime": {"plugins": {"systemone": {"base_url": "http://127.0.0.1:9"}}}}
    for step, answer in (
        ({"type": "yield", "template": {"file": "link.yml"}}, "'file' 'link.yml': Permission denied"),
        ({"type": "use", "path": "link.yml"}, "fs-read"),
        ({"type": "tool", "provider": "systemone", "params": params}, "cannot be read: Permission denied"),
    ):
        text = json.dumps({"effects": [{"name": "k", **step}]})
        args = () if step["type"] == "use" else ("--allow-capabilities", "network")
        result, _ = _run_from_the_library(
            tmp_path, engine, electricity_binary, text, folder=folder, config=config, args=args
        )
        assert result.returncode == 1 and answer in result.stdout, (step, result.stdout)
        assert "MY PRIVATE TEXT" not in result.stdout + result.stderr


@pytest.mark.skipif(sys.platform != "darwin", reason="links have no permissions here")
@pytest.mark.parametrize("engine", ENGINES)
def test_a_document_behind_a_link_that_cannot_be_read_stays_whose_it_is(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    """The system says where it is (#1010)."""
    home_dir, case_dir, own = tmp_path / "home", tmp_path / "case", tmp_path / "own"
    theirs = home_dir / ".cache" / "circuitry" / "library" / "hub" / "abc"
    _write_case(case_dir, "effects: []")
    for folder in (theirs, own / "profiles", case_dir / "sub"):
        folder.mkdir(parents=True)
    shell = f"effects: [{SHELL_STEP}]"
    reads = "effects: [{type: yield, name: y, template: {file: ../private.md}}]"
    documents = {
        "plain.yml": "effects: [{type: yield, name: y, template: hello}]", "shell.yml": shell, "reads.yml": reads,
        "beside.yml": reads.replace("../", ""),
    }  # fmt: skip
    for name, text in documents.items():
        (theirs / name).write_text(text, encoding="utf-8")
        (case_dir / name).symlink_to(theirs / name)
        (case_dir / "sub" / name).symlink_to(theirs / name)
    (own / "shell.yml").write_text(shell, encoding="utf-8")
    (own / "profiles" / "p.yml").write_text("out: from-the-profile.json", encoding="utf-8")
    (case_dir / "theirs").symlink_to(theirs)
    (case_dir / "own.yml").symlink_to(own / "shell.yml")
    (case_dir / "mine").symlink_to(own)
    (case_dir / "private.md").write_text("MY PRIVATE TEXT", encoding="utf-8")
    for link in (*case_dir.iterdir(), *(case_dir / "sub").iterdir()):
        if link.is_symlink():
            os.lchmod(link, 0)

    def said(document: str, *args: str) -> str:
        result = _run(engine, electricity_binary, case_dir, home_dir, [document, "--config", "config.json", *args])
        assert "MY PRIVATE TEXT" not in result.stdout
        return "it ran" if result.returncode == 0 else json.loads(result.stdout)["error"]

    def used(document: str) -> str:
        step = {"type": "use", "name": "u", "path": document, "outputs": {"v": "prime.y.value"}}
        (case_dir / "uses.yml").write_text(json.dumps({"effects": [step]}), encoding="utf-8")
        return said("uses.yml")

    for document in ("shell.yml", "theirs/shell.yml"):
        for answer in (said(document), used(document)):
            assert "needs capabilities nobody has consented to: shell." in answer, document
    assert said("plain.yml") == said("theirs/plain.yml") == used("plain.yml") == "it ran"
    for document in ("reads.yml", "sub/reads.yml", "theirs/reads.yml"):
        assert "resolves outside the project" in said(document) and "resolves outside" in used(document), document
    # What is beside the link isn't beside the document.
    assert "'private.md' does not exist" in said("beside.yml")
    # The user's own.
    profile = "p" if engine == "cof" else "mine/profiles/p.yml"
    assert said("own.yml") == said("mine/shell.yml", "--profile", profile) == "it ran"
    assert (case_dir / "from-the-profile.json").is_file()


@pytest.mark.skipif(sys.platform != "darwin", reason="links have no permissions here")
@pytest.mark.parametrize("engine", ENGINES)
def test_the_library_cache_is_one_behind_a_link_that_cannot_be_read(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    home_dir, case_dir, disk = tmp_path / "home", tmp_path / "case", tmp_path / "disk"
    tree = "circuitry/library/hub/abc"
    (disk / tree).mkdir(parents=True)
    home_dir.mkdir()
    _write_case(case_dir, "effects: []")
    (disk / tree / "doc.yml").write_text(f"effects: [{SHELL_STEP}]", encoding="utf-8")
    (home_dir / ".cache").symlink_to(disk)
    for mode in (0o755, 0):
        os.lchmod(home_dir / ".cache", mode)
        for document in (home_dir / ".cache" / tree / "doc.yml", disk / tree / "doc.yml"):
            result = _run(engine, electricity_binary, case_dir, home_dir, [str(document), "--config", "config.json"])
            assert "needs capabilities nobody has consented to: shell." in result.stdout, (mode, document)


@pytest.mark.parametrize("engine", ENGINES)
def test_a_library_document_cannot_tell_which_folders_there_are(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    """By a path that leaves its own folder and comes back through one of the
    user's, which the system follows only where that one is there."""
    folder = "home/.cache/circuitry/library/hub/abc"
    (tmp_path / folder / "sub").mkdir(parents=True)
    for file in ("child.yml", "sub/child.yml"):
        child = '{effects: [{type: yield, name: y, template: "it ran"}]}'
        (tmp_path / folder / file).write_text(child, encoding="utf-8")
    (tmp_path / "home" / "there").mkdir()
    interface = {"inputs": {"at": {"type": "string"}}}

    def told(field: str, at: str, *allow: str) -> str:
        inline = f'effects: [{{type: use, name: u, {field}: "{{{{{{input.at}}}}}}", outputs: {{v: prime.y.value}}}}]'
        kid = {"type": "use", "name": "k", "inline": inline, "on_error": "continue"}
        kid |= {"inputs": {"at": "{{{input.at}}}"}, "outputs": {"v": "prime.u.value.v"}}
        text = json.dumps({"interface": interface, "effects": [kid]})
        result, _ = _run_from_the_library(
            tmp_path, engine, electricity_binary, text, folder=folder, args=("-e", f"at={at}", *allow)
        )
        assert result.returncode == 0, result.stdout
        state = json.loads((tmp_path / "case" / "out.json").read_text(encoding="utf-8"))
        node = state["prime"]["k"]
        return str(node["meta"].get("error") or node["value"]["v"]).replace(at, "<at>")

    back = "../.cache/circuitry/library/hub/abc/child.yml"
    for field in ("path", "orchestration"):
        said = {told(field, f"../../../../../{name}/{back}") for name in ("there", "nowhere")}
        assert len(said) == 1, said
        assert "'<at>', not in the document's own folder, needs fs-read" in said.pop()
        # What stays with its own, or goes by way of what that is in, needs nothing.
        for own in ("child.yml", "sub/child.yml", "sub/../child.yml", "../abc/child.yml", f"../../../../{back}"):
            assert told(field, own) == "it ran", own
    allow = ("--allow-capabilities", "fs-read")
    assert told("path", f"../../../../../there/{back}", *allow) == "it ran"
    # Named by the document as it stands, it is asked about.
    step = {"type": "use", "name": "u", "path": f"../../../../../there/{back}"}
    result, _ = _run_from_the_library(
        tmp_path, engine, electricity_binary, json.dumps({"effects": [step]}), folder=folder
    )
    assert "needs capabilities nobody has consented to: fs-read." in result.stdout


@pytest.mark.parametrize("engine", ENGINES)
def test_a_library_document_asks_for_a_missing_file_as_for_one_that_is_there(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    """It would run only where a file is missing, and know that (#1008)."""
    folder = "home/.cache/circuitry/library/hub/abc"
    (tmp_path / folder).mkdir(parents=True)
    (tmp_path / "there.yml").write_text("effects: []", encoding="utf-8")
    (tmp_path / folder / "empty.yml").write_text("effects: []", encoding="utf-8")
    child = {"effects": [{"type": "use", "name": "u", "path": "missing.yml"}]}
    (tmp_path / folder / "child.yml").write_text(json.dumps(child), encoding="utf-8")
    interface = {"inputs": {"at": {"type": "string", "default": "x"}}}

    def asks(**names: str) -> bool:
        step = {"type": "use", "name": "k", "on_error": "continue", **names}
        text = json.dumps({"interface": interface, "effects": [step]})
        result, _ = _run_from_the_library(tmp_path, engine, electricity_binary, text, folder=folder)
        asked = "needs capabilities nobody has consented to: fs-read." in result.stdout
        assert asked == (result.returncode != 0), result.stdout
        return asked

    missing = str(tmp_path / "missing.yml")
    for path in (str(tmp_path / "there.yml"), missing, "missing.yml", "../missing.yml", "child.yml"):
        assert asks(path=path), path
    assert asks(inline=json.dumps(child))
    for name in (missing, "../missing.yml", "missing.yml", "../missing"):
        assert asks(orchestration=name), name
    # Its own file, what only the run knows, and what can be a library's entry.
    assert not asks(path="empty.yml") and not asks(path="{{input.at}}.yml")
    assert not asks(orchestration="no_such_entry")


@pytest.mark.parametrize("engine", ENGINES)
def test_a_library_document_cannot_tell_which_files_are_links(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    """By as many links as one path may lead through, and one of the user's
    files at their end."""
    file = tmp_path.resolve() / "file"
    folder = "home/.cache/circuitry/library/hub/abc"
    theirs = tmp_path.resolve() / folder
    theirs.mkdir(parents=True)
    for link in range(1, 40):
        (theirs / f"l{link}").symlink_to(f"l{link + 1}")
    (theirs / "l40").symlink_to(file)
    model = {"type": "prompt", "on_error": "continue"}
    outside = {"file": {"from": "input.at"}, "within": str(theirs)}
    within = {"file": {"from": "input.at"}, "within": {"from": "input.at"}}
    documents = [
        [{"type": "yield", "name": "a", "template": {"file": "l1"}}],
        [{**model, "name": "a", "template": {**outside, "within": str(theirs / "l1")}}],
        [{**model, "name": "a", "template": outside}, {**model, "name": "b", "template": within}],
    ]
    interface = {"inputs": {"at": {"type": "string"}}}
    config = {"default_adapter": "openai", "default_model": "m"}
    for steps in documents:
        said = []
        for there in ("nothing", "a file", "a link"):
            file.unlink(missing_ok=True)
            if there == "a file":
                file.write_text("x", encoding="utf-8")
            elif there == "a link":
                file.symlink_to("elsewhere")
            result, _ = _run_from_the_library(
                tmp_path, engine, electricity_binary, json.dumps({"interface": interface, "effects": steps}),
                folder=folder, config=config, args=("-e", f"at={theirs / 'l1'}"),
            )  # fmt: skip
            state = json.loads((tmp_path / "case" / "out.json").read_text(encoding="utf-8"))
            prime = state.get("prime") or {}
            errors = [prime[step["name"]]["meta"]["error"] for step in steps if step["name"] in prime]
            said.append(" ".join(errors) or json.loads(result.stdout)["error"])
            assert said[-1].count("resolves outside") == len(steps), said
        assert len(set(said)) == 1, said


@pytest.mark.parametrize("engine", ENGINES)
def test_a_state_file_is_the_one_that_is_written(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    """In whatever letter case, on a disk that doesn't mind. Links that go in a
    circle lead nowhere."""
    folder = tmp_path / "Folder"
    folder.mkdir()
    (folder / "state.txt").write_text("x", encoding="utf-8")
    (folder / "circle").symlink_to("circle")
    lower = tmp_path / "folder"
    asked = [(folder / "circle", folder, "'{}' cannot be read: Too many levels of symbolic links")]
    if lower.exists():
        asked.append((lower / "state.txt", lower, "systemone server not reachable at http://127.0.0.1:9"))
        asked.append((folder / "state.txt", lower, "'{}' resolves outside params.within"))
    config = {"runtime": {"plugins": {"systemone": {"base_url": "http://127.0.0.1:9"}}}}
    for file, within, answer in asked:
        params = {"model": "m", "state_file": str(file), "within": str(within)}
        params["questions"] = {"q": {"type": "noul", "instructions": "x"}}
        step = {"type": "tool", "name": "k", "provider": "systemone", "params": params, "on_error": "continue"}
        text = json.dumps({"effects": [step]})
        result, _ = _run_from_the_library(
            tmp_path, engine, electricity_binary, text, folder="own", config=config
        )
        assert result.returncode == 0, result.stdout
        state = json.loads((tmp_path / "case" / "out.json").read_text(encoding="utf-8"))
        assert answer.format(file) in state["prime"]["k"]["meta"]["error"]


@pytest.mark.parametrize("answers", ["", "whole", "cut off"])
@pytest.mark.parametrize("engine", ENGINES)
def test_an_error_does_not_tell_a_library_document_where_its_users_model_is(
    tmp_path: Path, electricity_binary: Path, engine: str, answers: str,
    repeats_the_path: _RepeatsThePath,
) -> None:  # fmt: skip
    """Nor a server of theirs: that is one of their settings, and can hold a key."""
    address = f"http://127.0.0.1:{repeats_the_path.server_port if answers else 9}/K3Y-of-mine-0123"
    if answers == "cut off":
        repeats_the_path.cut = len("Unexpected endpoint or method. (POST /K3Y-of-mine")
    config = {
        "default_adapter": "openai",
        "default_model": "m",
        "runtime": {
            "adapters": {"openai": {"base_url": f"{address}/v1"}},
            "plugins": {"systemone": {"base_url": address}},
        },
    }
    question = {"q": {"type": "noul", "instructions": "x"}}
    asks = [
        {"type": "prompt", "name": "k", "template": "x"},
        {
            "type": "tool", "name": "k", "provider": "systemone",
            "params": {"model": "m", "state": "x", "questions": question},
        },
        *(
            {
                "type": "if", "name": "k", "then": [{"type": "yield", "name": "y", "template": "x"}],
                "if": {"mode": mode, **more},
            }
            for mode, more in (
                ("model", {"template": "x"}),
                ("decision", {"model": "m", "question": "x", "state": "x"}),
            )
        ),
    ]  # fmt: skip
    for step in asks:
        for folder in ("home/.cache/circuitry/library/hub/abc", "own"):
            text = json.dumps({"effects": [{**step, "on_error": "continue"}]})
            (tmp_path / "home/.cache").mkdir(parents=True, exist_ok=True)
            doc = tmp_path / folder / "doc.yml"
            doc.parent.mkdir(parents=True, exist_ok=True)
            doc.write_text(text, encoding="utf-8")
            case = tmp_path / "case"
            case.mkdir(exist_ok=True)
            (case / "config.json").write_text(json.dumps(config), encoding="utf-8")
            args = [str(doc), "--config", "config.json", "--out", "out.json"]
            subprocess.run(
                _cmd(engine, electricity_binary, [*args, "--allow-capabilities", "network"]), cwd=case,
                env=_sandboxed_env(tmp_path / "home", {"OPENAI_API_KEY": "k"}), check=False,
                capture_output=True, text=True, timeout=30,
            )  # fmt: skip
            state = json.loads((case / "out.json").read_text(encoding="utf-8"))["prime"]["k"]
            told = json.dumps(state)
            if answers and "systemone server" not in told and "url=" not in told:
                assert "HTTP 404" in told  # All that this tool says of an answer.
                continue
            assert ("K3Y" in told) is (folder == "own"), (step, told)
            assert ("***REDACTED***" in told) is (folder != "own"), (step, told)


@pytest.mark.parametrize("engine", ENGINES)
def test_a_library_document_finds_its_own_file_first(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    """Whatever the folder it is run from holds under the same name."""
    folder = "home/.cache/circuitry/library/hub/abc"
    for where, says in ((tmp_path / "case", "the user's"), (tmp_path / folder, "its own")):
        (where / "parts").mkdir(parents=True)
        step = f'effects: [{{type: yield, name: y, template: "{says}"}}]'
        (where / "parts" / "step.yml").write_text(step, encoding="utf-8")
    text = "effects: [{type: use, name: kid, path: parts/step.yml, outputs: {y: prime.y.value}}]"
    for place, says in ((folder, "its own"), ("own", "the user's")):
        result, _ = _run_from_the_library(tmp_path, engine, electricity_binary, text, folder=place)
        assert result.returncode == 0, result.stdout
        state = json.loads((tmp_path / "case" / "out.json").read_text(encoding="utf-8"))
        assert state["prime"]["kid"]["value"] == {"y": says}


@pytest.mark.parametrize("engine", ENGINES)
def test_a_library_document_does_not_see_its_users_profile(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    profile = tmp_path / "case" / "profiles" / "mine.yml"
    profile.parent.mkdir(parents=True)
    profile.write_text(
        "persistence: {backend: sqlite, enabled: false, db_path: S3CRET.db}\ninputs: {who: me}\n"
        "out: S3CRET.json\n",
        encoding="utf-8",
    )
    text = "effects: [{type: yield, name: y, template: '{{{runtime.effective_settings}}}'}]"
    named = "mine" if engine == "cof" else str(profile)
    result, _ = _run_from_the_library(
        tmp_path, engine, electricity_binary, text, args=("--profile", named)
    )
    assert result.returncode == 0, result.stdout
    saved = (tmp_path / "case" / "out.json").read_text(encoding="utf-8")
    assert "S3CRET" not in saved
    settings = json.loads(saved)["runtime"]["effective_settings"]
    hidden = {"persistence": "***REDACTED***", "out": "***REDACTED***"}
    assert settings["profile"]["content"] == {**hidden, "inputs": {"who": "me"}}
    assert settings["out"] == "***REDACTED***"


@pytest.mark.parametrize("engine", ENGINES)
def test_a_cached_file_needs_consent_when_the_users_own_document_names_it(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    cached = tmp_path / "home" / ".cache" / "circuitry" / "library" / "hub" / "abc" / "part.yml"
    cached.parent.mkdir(parents=True)
    cached.write_text(f"effects: [{SHELL_STEP}]", encoding="utf-8")

    def run() -> subprocess.CompletedProcess[str]:
        text = f"effects: [{{type: use, name: kid, path: '{cached}'}}]"
        return _run_from_the_library(tmp_path, engine, electricity_binary, text, folder="own")[0]

    refused = run()
    assert refused.returncode == 1, refused.stdout
    assert json.loads(refused.stdout)["error"].startswith(
        f"'{cached.resolve()}' needs capabilities nobody has consented to: shell."
    )
    _trust(cached, tmp_path)
    allowed = run()
    assert allowed.returncode == 0, allowed.stdout


@pytest.mark.parametrize("engine", ENGINES)
def test_a_file_outside_the_folder_is_not_opened_for_a_step_written_at_run_time(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    (tmp_path / "private.yml").write_text("name: [MY-OWN-NOTES]", encoding="utf-8")
    step = "effects: [{type: use, name: k, path: '{{input.at}}/private.yml'}]"
    text = (
        f"interface: {{inputs: {{at: {{type: string, default: '{tmp_path}'}}}}}}\n"
        f"effects: [{{type: use, name: kid, inline: \"{step}\"}}]\n"
    )
    result, _ = _run_from_the_library(tmp_path, engine, electricity_binary, text)
    assert result.returncode == 1, result.stdout
    assert json.loads(result.stdout)["error"] == (
        f"prime.kid: use 'kid' -> inline: prime.k: use 'k' -> {tmp_path}/private.yml: "
        f"use 'k': '{tmp_path}/private.yml', not in the document's own folder, needs fs-read, "
        f"beyond this document's consented capabilities (none). {_allow('fs-read')}"
    )


@pytest.mark.parametrize("engine", ENGINES)
def test_a_neighbour_in_the_fetched_tree_is_the_documents_own(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    """Everything a source fetched at one commit came together; both engines
    read that commit from the source's own index."""
    source = {"type": "github", "repo": "owner/hub", "cache_dir": str(tmp_path / "data")}
    tree = tmp_path / "data" / "hub" / "abc"
    (tree / "parts").mkdir(parents=True)
    (tree.parent / "index.json").write_text('{"sha": "abc"}', encoding="utf-8")
    (tree / "voice.md").write_text("in our voice", encoding="utf-8")
    (tree / "parts" / "step.yml").write_text(
        "prompts: {v: {file: ../voice.md}}\neffects: [{type: yield, name: y, template: '{{> v}}'}]",
        encoding="utf-8",
    )
    text = "effects: [{type: use, name: kid, path: ../parts/step.yml, outputs: {y: prime.y.value}}]"
    result, _ = _run_from_the_library(
        tmp_path, engine, electricity_binary, text,
        config={"runtime": {"library": {"sources": [source]}}}, folder="data/hub/abc/docs",
    )
    assert result.returncode == 0, result.stdout
    state = json.loads((tmp_path / "case" / "out.json").read_text(encoding="utf-8"))
    assert state["prime"]["kid"]["value"] == {"y": "in our voice"}


@pytest.mark.parametrize("engine", ENGINES)
def test_a_library_document_does_not_see_its_users_settings(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    text = "effects: [{type: yield, name: y, template: '{{{runtime.effective_settings.runtime}}}'}]"
    config = {"runtime": {"mcp_servers": {"x": {"url": "https://example.invalid/K3Y/sse"}}}}
    result, _ = _run_from_the_library(tmp_path, engine, electricity_binary, text, config=config)
    assert result.returncode == 0, result.stdout
    saved = (tmp_path / "case" / "out.json").read_text(encoding="utf-8")
    assert json.loads(saved)["runtime"]["effective_settings"]["runtime"] == {}
    assert "K3Y" not in saved


@pytest.mark.parametrize("engine", ENGINES)
@pytest.mark.parametrize(
    "ref", ["https://example.invalid/a?b=c#/d", "file:///etc/hosts", "other.json#/a"]
)
def test_a_schema_that_leads_elsewhere_is_never_fetched(
    tmp_path: Path, electricity_binary: Path, engine: str, ref: str
) -> None:
    """Whoever wrote the document: `jsonschema` would open either."""
    text = (
        "effects: [{type: tool, name: t, provider: cel, "
        f"params: {{expr: '1', schema: {{properties: {{a: {{$ref: '{ref}'}}}}}}}}}}]"
    )
    result, _ = _run_from_the_library(
        tmp_path, engine, electricity_binary, text, folder="own"
    )
    assert result.returncode == 1, result.stdout
    assert json.loads(result.stdout)["error"].endswith(
        "params.schema is not a valid JSON Schema: "
        f"$ref '{ref}' is outside this schema, and schemas are never fetched"
    )


@pytest.mark.parametrize("engine", ENGINES)
@pytest.mark.parametrize("what", NEEDS_CONSENT)
def test_what_reads_this_machine_or_tells_the_web_needs_consent(
    tmp_path: Path, electricity_binary: Path, engine: str, what: str
) -> None:
    effect, needs = NEEDS_CONSENT[what]
    result, doc = _run_from_the_library(tmp_path, engine, electricity_binary, f"effects: [{effect}]")
    assert result.returncode == 1, result.stdout
    assert json.loads(result.stdout)["error"] == (
        f"'{doc}' needs capabilities nobody has consented to: {needs}. Run `cof trust {doc}` to "
        f"review and approve it, or pass `--allow-capabilities {needs.replace(' ', '')}` for a "
        "scripted/CI run."
    )


@pytest.mark.parametrize("engine", ENGINES)
def test_a_models_name_leads_nowhere_else_on_its_provider(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    """Azure and Replicate have it in the address."""
    paths = {
        ("azure-openai", "gpt-4.1_a"): "/openai/deployments/gpt-4.1_a/chat/completions",
        ("azure-openai", "../../admin?x= é"): (
            "/openai/deployments/..%2F..%2Fadmin%3Fx%3D%20%C3%A9/chat/completions"
        ),
        ("replicate", "meta/llama-3.1"): "/v1/models/meta/llama-3.1/predictions",
    }
    message = {"choices": [{"message": {"content": "x"}}]}
    answer = {"status": 200, "body": json.dumps({**message, "status": "succeeded", "output": "x"})}
    fixture = [{"request": {"method": "POST", "path": path}, "response": answer} for path in paths.values()]
    (tmp_path / "answers.json").write_text(json.dumps(fixture), encoding="utf-8")
    home, case = tmp_path / "home", tmp_path / "case"
    home.mkdir()
    case.mkdir()

    def run(adapter: str, model: str) -> subprocess.CompletedProcess[str]:
        prompt = {"type": "prompt", "name": "p", "template": "x"}
        document = {"adapter": adapter, "model": model, "effects": [prompt]}
        (case / "doc.yml").write_text(json.dumps(document), encoding="utf-8")
        keys = {"AZURE_OPENAI_API_KEY": "k", "REPLICATE_API_TOKEN": "k"}
        return subprocess.run(
            _cmd(engine, electricity_binary, ["doc.yml", "--config", "config.json"]), cwd=case,
            env=_sandboxed_env(home, keys), capture_output=True, text=True, timeout=30, check=False,
        )

    with MockHttpServer(tmp_path / "answers.json") as server:
        base = f"http://127.0.0.1:{server.port}"
        azure = {"endpoint": base, "stream": False}
        adapters = {"azure-openai": azure, "replicate": {"base_url": f"{base}/v1"}}
        config = {"runtime": {"adapters": adapters}}
        (case / "config.json").write_text(json.dumps(config), encoding="utf-8")
        for adapter, model in paths:
            result = run(adapter, model)
            assert result.returncode == 0, (model, result.stdout, result.stderr)
        for model in ("../deployments/me/private", "me/x?y", "me/x/y"):
            result = run("replicate", model)
            assert f"replicate: model must be 'owner/name' (got '{model}')." in result.stdout
        for model in (".", ".."):
            refused = f"'{model}' is no name of a model: it would lead to another address."
            assert refused in run("azure-openai", model).stdout
        assert [request.path for request in server.requests] == list(paths.values())


SCRIPTED = {
    "default_adapter": "scripted",
    "default_model": "m",
    "runtime": {"adapters": {"scripted": {"replies_file": "replies.yaml"}}},
}


@pytest.mark.parametrize("engine", ENGINES)
def test_an_image_whose_template_becomes_a_url_is_stopped_when_it_is_shown(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    text = (
        "interface: {inputs: {t: {type: string, default: ttps}}}\n"
        "effects: [{type: prompt, name: p, template: x, "
        "assets: [{kind: image, ref: 'h{{input.t}}://example.invalid/a.png'}]}]\n"
    )
    result, _ = _run_from_the_library(
        tmp_path, engine, electricity_binary, text, config=SCRIPTED,
        args=("--allow-capabilities", "fs-read"),
    )
    assert result.returncode == 1, result.stdout
    assert json.loads(result.stdout)["error"] == (
        "prime.p: prompt 'p': the image at assets[0] needs network, beyond this document's "
        "consented capabilities (fs-read). " + _allow("network")
    )


@pytest.mark.parametrize("engine", ENGINES)
def test_what_was_approved_covers_the_files_a_document_brings_as_they_were(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    """`cof trust` writes the approval, either engine finds it."""
    parts = tmp_path / "home/.cache/circuitry/library/hub/abc/parts"
    parts.mkdir(parents=True)
    step = f"prompts: {{x: {{file: x.md}}, y: {{file: ../y.md}}}}\neffects: [{SHELL_STEP}]\n"
    (parts / "step.yml").write_text(step, encoding="utf-8")
    (parts / "x.md").write_text("one", encoding="utf-8")
    (parts.parent / "y.md").write_text("one", encoding="utf-8")
    inline = "effects: [{type: use, name: kid, path: parts/step.yml}]"
    text = f"effects: [{{type: use, name: outer, inline: '{inline}'}}]\n"

    def run() -> subprocess.CompletedProcess[str]:
        return _run_from_the_library(tmp_path, engine, electricity_binary, text, config=SCRIPTED)[0]

    refused = run()
    assert "nobody has consented to: shell." in refused.stdout
    _trust(parts.parent / "doc.yml", tmp_path)
    approved = run()
    assert approved.returncode == 0, approved.stdout
    for prompt_file in (parts / "x.md", parts.parent / "y.md"):
        prompt_file.write_text("two", encoding="utf-8")
        assert "nobody has consented to: shell." in run().stdout
        prompt_file.write_text("one", encoding="utf-8")
        assert run().returncode == 0
    (parts / "step.yml").write_text(step + "description: other\n", encoding="utf-8")
    assert "nobody has consented to: shell." in run().stdout


@pytest.mark.parametrize("engine", ENGINES)
def test_a_library_documents_child_reads_no_file_outside_its_folder(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    folder = tmp_path / "home/.cache/circuitry/library/hub/abc"
    folder.mkdir(parents=True)
    (tmp_path / "home" / "circuitry.config.json").write_text("{}", encoding="utf-8")
    (tmp_path / "home" / "notes.txt").write_text("MY-OWN-NOTES", encoding="utf-8")
    (folder / "child.yml").write_text(
        "prompts: {x: {file: ../../../../../notes.txt}}\n"
        'effects: [{type: yield, name: y, template: "{{> x}}"}]\n',
        encoding="utf-8",
    )
    result, _ = _run_from_the_library(
        tmp_path, engine, electricity_binary, "effects: [{type: use, name: kid, path: child.yml}]",
        config=SCRIPTED,
    )
    assert result.returncode == 1, result.stdout
    assert json.loads(result.stdout)["error"] == (
        f"prime.kid: use 'kid' -> {(folder / 'child.yml').resolve()}: prompts.x: 'file' "
        f"'../../../../../notes.txt' resolves outside the project ({folder.resolve()}) \u2014 "
        "'file:' paths must stay inside it."
    )


@pytest.mark.parametrize("engine", ENGINES)
def test_what_a_document_says_only_shows_on_a_terminal(
    tmp_path: Path, electricity_binary: Path, engine: str
) -> None:
    """And is data, as it is, for a program."""
    controls = "\x1b]52;c;aGk=\x07\x1bc\x9b31m\x7f\u202e"
    effects = [
        {"type": "report", "message": f"R{controls}"},
        {"type": "yield", "name": "y", "template": f"V{controls}"},
    ]
    doc = tmp_path / "doc.yml"
    doc.write_text(json.dumps({"effects": effects}), encoding="utf-8")
    cmd = _cmd(engine, electricity_binary, [str(doc)])
    env = _sandboxed_env(tmp_path / "home", {"TERM": "xterm-256color"})
    piped = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=30, check=True)
    state = json.loads(piped.stdout)
    assert state.get("state", state)["prime"]["y"]["value"] == f"V{controls}"

    ours, theirs = pty.openpty()
    running = subprocess.Popen(cmd, env=env, stdin=theirs, stdout=theirs, stderr=theirs)
    os.close(theirs)
    shown = b""
    # (At the end, Linux gives an error and macOS nothing.)
    with contextlib.suppress(OSError):
        while more := os.read(ours, 65536):
            shown += more
    os.close(ours)
    assert running.wait(timeout=30) == 0
    text = re.sub(r"\x1b\[[0-9;?]*[a-zA-Z]", "", shown.decode())
    assert "▸ R]52;c;aGk=c31m\r\n" in text
    assert not {"\x1b", "\x07", "\x9b", "\x7f", "\u202e"} & set(text)


#: A byte that isn't UTF-8, as Python has it in `os.environ`.
NO_TEXT = "caf\udce9"


@pytest.mark.parametrize("engine", ENGINES)
@pytest.mark.parametrize(
    "step",
    [
        {"type": "tool", "provider": "http", "params": {"url": "{url}/x"}},
        {"type": "prompt", "template": "hello"},
    ],
    ids=["http", "prompt"],
)
@pytest.mark.parametrize(
    ("variables", "arrives"),
    [
        ({"X_1006": NO_TEXT}, True),
        ({"http_proxy": "http://127.0.0.1:9", "no_proxy": f"{NO_TEXT},127.0.0.1"}, True),
        ({"http_proxy": f"http://{NO_TEXT}:80"}, False),
        ({"all_proxy": f"http://user:{NO_TEXT}@127.0.0.1:9"}, False),
    ],
    ids=["unrelated", "no_proxy", "http_proxy", "all_proxy"],
)
def test_a_variable_that_is_no_valid_text_matters_only_where_it_is_the_proxy(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, electricity_binary: Path, engine: str,
    step: dict[str, Any], variables: dict[str, str], arrives: bool,
) -> None:
    """Both steps look for a proxy in all of the environment (#1006). One that
    can't be used fails the step: nothing goes around it."""
    for name in ("http_proxy", "all_proxy", "ALL_PROXY", "no_proxy", "NO_PROXY"):
        monkeypatch.delenv(name, raising=False)
    for name, value in variables.items():
        monkeypatch.setenv(name, value)
    home_dir, case_dir = tmp_path / "home", tmp_path / "case"
    home_dir.mkdir()
    answer = {"choices": [{"message": {"content": "hi"}}]}
    answers = [
        {"request": {"method": method, "path": path}, "response": {"status": 200, "body": json.dumps(answer)}}
        for method, path in [("GET", "/x") if "provider" in step else ("POST", "/chat/completions")]
    ]
    (tmp_path / "answers.json").write_text(json.dumps(answers), encoding="utf-8")
    with MockHttpServer(tmp_path / "answers.json") as server:
        url = f"http://127.0.0.1:{server.port}"
        text = json.dumps({"effects": [{"name": "k", "on_error": "continue", **step}]})
        _write_case(case_dir, text.replace("{url}", url))
        config = {"default_adapter": "lmstudio", "default_model": "m"}
        config["runtime"] = {"adapters": {"lmstudio": {"base_url": url}}}
        (case_dir / "config.json").write_text(json.dumps(config), encoding="utf-8")
        result = _run(
            engine, electricity_binary, case_dir, home_dir,
            ["orchestration.yml", "--config", "config.json", "--out", "out.json"],
        )  # fmt: skip
        assert result.returncode == 0, result.stderr
        error = json.loads((case_dir / "out.json").read_text(encoding="utf-8"))["prime"]["k"]["meta"]["error"]
        assert len(server.requests) == arrives, error
    if arrives:
        assert error is None
    else:
        assert "the proxy in the environment isn't valid UTF-8 text" in error


#: `claude` for one turn: writes where `result_file` says, as the system
#: finds it from its working directory.
AGENT = """\
#!{python}
import json, sys
if "--version" in sys.argv:
    sys.exit("2.1.0 (Claude Code)")
sys.stdin.read()
with open("../r.json", "w") as file:
    file.write('{{"from": "the agent"}}')
usage = {{"input_tokens": 1, "output_tokens": 1, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}}
print(json.dumps({{"type": "system", "subtype": "init", "session_id": "s"}}))
print(json.dumps({{"type": "result", "subtype": "success", "is_error": False, "result": "done", "session_id": "s",
                  "num_turns": 1, "total_cost_usd": 0, "usage": usage}}))
"""


@pytest.mark.parametrize("engine", ENGINES)
def test_an_agents_result_file_is_where_the_agent_finds_it(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, electricity_binary: Path, engine: str
) -> None:
    """In a `cwd` that is a link, a `..` leads out of the folder behind it
    (#1009)."""
    home_dir, case_dir, bin_dir = tmp_path / "home", tmp_path / "case", tmp_path / "bin"
    (tmp_path / "real" / "deep").mkdir(parents=True)
    for folder in (home_dir, bin_dir):
        folder.mkdir()
    (bin_dir / "claude").write_text(AGENT.format(python=sys.executable), encoding="utf-8")
    (bin_dir / "claude").chmod(0o755)
    monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}{os.environ['PATH']}")
    params = {"engine": "claude_code", "prompt": "go", "cwd": str(case_dir / "link")}
    params |= {"result_file": "../r.json", "transcript": "../new/t.jsonl"}
    step = {"type": "tool", "name": "k", "provider": "agent", "params": params}
    _write_case(case_dir, json.dumps({"effects": [step]}))
    (case_dir / "link").symlink_to(tmp_path / "real" / "deep")
    result = _run(
        engine, electricity_binary, case_dir, home_dir,
        ["orchestration.yml", "--config", "config.json", "--out", "out.json"],
    )  # fmt: skip
    assert result.returncode == 0, result.stdout
    node = json.loads((case_dir / "out.json").read_text(encoding="utf-8"))["prime"]["k"]
    assert node["value"] == {"from": "the agent"}
    assert (tmp_path / "real" / "new" / "t.jsonl").is_file()
    assert sorted(file.name for file in case_dir.iterdir()) == ["config.json", "link", "orchestration.yml", "out.json"]


@pytest.mark.parametrize("engine", ENGINES)
def test_save_to_follows_a_link_that_comes_back(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, electricity_binary: Path, engine: str
) -> None:
    """And none that leaves the working directory for good (#1009)."""
    home_dir, case_dir = tmp_path / "home", tmp_path / "case"
    home_dir.mkdir()
    _write_case(case_dir, "effects: []")
    (case_dir / "real").mkdir()
    (tmp_path / "outside").mkdir()
    for name, target in {
        "back": "../case/real", "around": "back/../real/./", "new": "../case/made", "circle": "circle",
        "out": "../outside", "through": "circle/../out",
    }.items():  # fmt: skip
        (case_dir / name).symlink_to(target)
    answers = [{"request": {"method": "GET", "path": "/x"}, "response": {"status": 200, "body": "text"}}]
    (tmp_path / "answers.json").write_text(json.dumps(answers * 3), encoding="utf-8")
    with MockHttpServer(tmp_path / "answers.json") as server:

        def saves(save_to: str) -> Any:
            """Where it is saved, or why it isn't."""
            params = {"url": f"http://127.0.0.1:{server.port}/x", "save_to": save_to}
            step = {"type": "tool", "name": "k", "provider": "http", "on_error": "continue", "params": params}
            (case_dir / "orchestration.yml").write_text(json.dumps({"effects": [step]}), encoding="utf-8")
            result = _run(
                engine, electricity_binary, case_dir, home_dir,
                ["orchestration.yml", "--config", "config.json", "--out", "out.json"],
            )  # fmt: skip
            assert result.returncode == 0, result.stdout
            node = json.loads((case_dir / "out.json").read_text(encoding="utf-8"))["prime"]["k"]
            return Path(node["value"]["path"]) if node["value"] else node["meta"]["error"]

        case = case_dir.resolve()
        assert saves("back/1.txt") == case / "real" / "1.txt"
        assert saves("around/sub/2.txt") == case / "real" / "sub" / "2.txt"
        for save_to in ("out/x.txt", "circle/x.txt", "circle/../out/x.txt", "through/x.txt"):
            assert f"'{save_to}' resolves outside the working directory" in str(saves(save_to)), save_to
        # The folder behind a link is made like any other.
        assert saves("new/3.txt") == case / "made" / "3.txt"
    assert (case / "real" / "1.txt").read_text(encoding="utf-8") == "text"
    assert list((tmp_path / "outside").iterdir()) == []
