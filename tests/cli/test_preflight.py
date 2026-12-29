"""Tests for Story 1 — preflight dependency checks."""

from __future__ import annotations

import json
import shutil
from pathlib import Path

import pytest
import typer.testing

from circuitry.cli.app import app
from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import (
    RunRequest,
    classify_preflight_results,
    format_preflight_errors,
    format_preflight_warnings,
    preflight,
    run,
    validate,
)
from circuitry.preflight import CheckResult, call_check


def _write(tmp_path: Path, name: str, content: str) -> Path:
    p = tmp_path / name
    p.write_text(content, encoding="utf-8")
    return p


# ---------- CheckResult shape ----------


def test_check_result_default_is_ok() -> None:
    """Required for AC 1.7 — extensions w/o explicit check() should default ok."""

    class StubAdapter:
        pass

    r = call_check(StubAdapter())
    assert r.ok is True
    assert r.missing == []


def test_check_result_handles_exceptions() -> None:
    class Exploder:
        def check(self) -> CheckResult:
            raise RuntimeError("boom")

    r = call_check(Exploder())
    assert r.ok is False
    assert "boom" in (r.message or "")


def test_check_result_rejects_wrong_return_type() -> None:
    class Liar:
        def check(self):
            return "ok"

    r = call_check(Liar())
    assert r.ok is False
    assert "expected CheckResult" in (r.message or "")


# ---------- adapter check() impls ----------


def test_openai_adapter_reports_missing_env(monkeypatch: pytest.MonkeyPatch) -> None:
    """AC 1.1: env var unset → CheckResult with env:VAR_NAME marker."""
    monkeypatch.delenv("OPENAI_API_KEY", raising=False)
    from circuitry.adapters.openai import OpenAIAdapter

    r = OpenAIAdapter().check()
    assert r.ok is False
    assert "env:OPENAI_API_KEY" in r.missing


def test_openai_adapter_ok_with_env(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("OPENAI_API_KEY", "sk-test")
    if shutil.which("curl") is None:
        pytest.skip("curl not available")
    from circuitry.adapters.openai import OpenAIAdapter

    r = OpenAIAdapter().check()
    assert r.ok is True
    assert r.missing == []


def test_anthropic_adapter_reports_missing_env(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.delenv("ANTHROPIC_API_KEY", raising=False)
    from circuitry.adapters.anthropic import AnthropicAdapter

    r = AnthropicAdapter().check()
    assert r.ok is False
    assert "env:ANTHROPIC_API_KEY" in r.missing


def test_litellm_adapter_reports_missing_library(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """AC 1.1 / library variant."""
    import importlib.util

    real = importlib.util.find_spec

    def fake_find_spec(name: str, *args, **kwargs):
        if name == "litellm":
            return None
        return real(name, *args, **kwargs)

    monkeypatch.setattr("importlib.util.find_spec", fake_find_spec)
    from circuitry.adapters.litellm import LiteLLMAdapter

    r = LiteLLMAdapter().check()
    assert r.ok is False
    assert "library:litellm" in r.missing


def test_ollama_adapter_reports_unreachable_host() -> None:
    """AC 1.3: unreachable endpoint → CheckResult with host:url marker."""
    from circuitry.adapters.ollama import OllamaAdapter

    # Port 9 is the discard service — actively refuses connections in most envs.
    r = OllamaAdapter(base_url="http://127.0.0.1:9").check()
    assert r.ok is False
    assert any(m.startswith("host:http://127.0.0.1:9") for m in r.missing)


def test_ollama_adapter_masks_userinfo_in_the_host_text() -> None:
    from circuitry.adapters.ollama import OllamaAdapter

    r = OllamaAdapter(base_url="http://user:secret@127.0.0.1:9").check()
    assert r.ok is False
    assert any(m.startswith("host:http://127.0.0.1:9") for m in r.missing)
    assert not any("secret" in m for m in r.missing)


def test_ollama_adapter_masks_a_password_hidden_behind_a_slash_in_the_host_text() -> None:
    """Issue #778: `check()`'s `host:` text must never echo a password
    hidden behind a `/` in `base_url` -- `redact_host_url` now routes
    through `http_conventions.redact_request_url`, not `redact_url`,
    which otherwise leaves it untouched (the netloc `urlsplit` reads is
    `user:pa`, with no `@` of its own to strip)."""
    from circuitry.adapters.ollama import OllamaAdapter

    r = OllamaAdapter(base_url="http://user:pa/ss@127.0.0.1:9").check()
    assert r.ok is False
    assert any(m.startswith("host:http://127.0.0.1:9") for m in r.missing)
    assert not any("pa" in m or "ss" in m for m in r.missing)


# ---------- tool plugin check() impls ----------


def test_ffmpeg_plugin_reports_missing_binary(monkeypatch: pytest.MonkeyPatch) -> None:
    """AC 1.2: binary missing → CheckResult with binary:name marker."""
    monkeypatch.setattr("shutil.which", lambda _name: None)
    from circuitry.plugins.ffmpeg import FfmpegPlugin

    r = FfmpegPlugin().check()
    assert r.ok is False
    assert "binary:ffmpeg" in r.missing


def test_comfyui_plugin_reports_unreachable_host() -> None:
    from circuitry.plugins.comfyui import ComfyUIPlugin

    r = ComfyUIPlugin(base_url="http://127.0.0.1:9").check()
    assert r.ok is False
    assert any(m.startswith("host:http://127.0.0.1:9") for m in r.missing)


# ---------- preflight walker ----------


def test_preflight_walker_reports_per_extension(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.delenv("OPENAI_API_KEY", raising=False)
    p = _write(
        tmp_path,
        "orch.yml",
        "adapter: openai\neffects:\n  - {type: prompt, name: g, template: x}\n",
    )
    cfg = CircuitryConfig()
    results = preflight(p, cfg)
    labels = {label for label, _ in results}
    assert labels == {"adapter:openai"}
    by_label = dict(results)
    assert by_label["adapter:openai"].ok is False


def test_preflight_walker_handles_host_claude_deferred(tmp_path: Path) -> None:
    """host_claude can't be built without a request_handler — must surface as
    deferred (ok=True), not a hard preflight failure."""
    p = _write(
        tmp_path,
        "orch.yml",
        "adapter: host_claude\neffects:\n  - {type: prompt, name: g, template: x}\n",
    )
    cfg = CircuitryConfig()
    results = preflight(p, cfg)
    by_label = dict(results)
    r = by_label["adapter:host_claude"]
    assert r.ok is True
    assert "deferred" in (r.message or "")


def test_format_preflight_errors_skips_ok() -> None:
    rs = [
        ("adapter:ollama", CheckResult(ok=True)),
        (
            "adapter:openai",
            CheckResult(ok=False, missing=["env:OPENAI_API_KEY"]),
        ),
    ]
    errors = format_preflight_errors(rs)
    assert len(errors) == 1
    assert "adapter:openai" in errors[0]
    assert "env:OPENAI_API_KEY" in errors[0]


# ---------- validate() integration ----------


def test_validate_runs_preflight_when_config_supplied(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.delenv("OPENAI_API_KEY", raising=False)
    p = _write(
        tmp_path,
        "orch.yml",
        "adapter: openai\neffects:\n  - {type: prompt, name: g, template: x}\n",
    )
    result = validate(p, config=CircuitryConfig())
    assert result["ok"] is False
    assert any("OPENAI_API_KEY" in e for e in result["errors"])


def test_validate_no_preflight_when_config_none(tmp_path: Path) -> None:
    """Programmatic callers without config get default-open behavior."""
    p = _write(
        tmp_path,
        "orch.yml",
        "adapter: openai\neffects:\n  - {type: prompt, name: g, template: x}\n",
    )
    result = validate(p)  # no config
    assert result["ok"] is True


# ---------- run() gating ----------


def test_run_aborts_on_preflight_failure(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """AC 1.4: missing dep → run aborts with actionable error."""
    monkeypatch.delenv("OPENAI_API_KEY", raising=False)
    p = _write(
        tmp_path,
        "orch.yml",
        "adapter: openai\nmodel: gpt-4o-mini\neffects:\n  - {type: prompt, name: g, template: x}\n",
    )
    cfg = CircuitryConfig()
    result = run(
        RunRequest(
            orchestration_path=p,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            initial_state={},
            config=cfg,
        )
    )
    assert result.ok is False
    assert "Preflight failed" in (result.error or "")
    assert "env:OPENAI_API_KEY" in (result.error or "")


def test_run_skip_preflight_bypasses_gate(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """AC 1.5: --skip-preflight allows the run to proceed past preflight."""
    monkeypatch.delenv("OPENAI_API_KEY", raising=False)
    p = _write(
        tmp_path,
        "orch.yml",
        "adapter: openai\nmodel: gpt-4o-mini\neffects:\n  - {type: prompt, name: g, template: x}\n",
    )
    cfg = CircuitryConfig()
    result = run(
        RunRequest(
            orchestration_path=p,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            initial_state={},
            config=cfg,
            skip_preflight=True,
        )
    )
    # Preflight didn't gate it — instead the actual call attempt failed.
    # We assert the error doesn't come from preflight.
    assert result.ok is False
    assert "Preflight failed" not in (result.error or "")


def test_run_dry_run_skips_preflight(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv("OPENAI_API_KEY", raising=False)
    p = _write(
        tmp_path,
        "orch.yml",
        "adapter: openai\nmodel: gpt-4o-mini\neffects:\n  - {type: prompt, name: g, template: x}\n",
    )
    cfg = CircuitryConfig()
    result = run(
        RunRequest(
            orchestration_path=p,
            state_path=None,
            out_path=None,
            dry_run=True,
            validate_only=False,
            initial_state={},
            config=cfg,
        )
    )
    assert result.ok is True


# ---------- soft (on_error: skip/continue) adapter dependencies ----------


def test_classify_preflight_downgrades_skippable_adapter_to_warning(
    tmp_path: Path,
) -> None:
    """AC: single skippable prompt effect, adapter unavailable → soft warning,
    not a hard error."""
    p = _write(
        tmp_path,
        "orch.yml",
        "adapter: cyberdiner\nmodel: cheap\n"
        "effects:\n"
        "  - {type: prompt, name: annotate, template: x, on_error: skip}\n",
    )
    cfg = CircuitryConfig()
    results = preflight(p, cfg)
    hard, soft = classify_preflight_results(p, results)
    assert format_preflight_errors(hard) == []
    warnings = format_preflight_warnings(soft)
    assert len(warnings) == 1
    assert "cyberdiner" in warnings[0]
    assert "annotate" in warnings[0]
    assert "will skip" in warnings[0]


def test_validate_passes_with_warning_for_skippable_adapter(tmp_path: Path) -> None:
    """AC: preflight passes with a WARNING when the only user of the adapter
    tolerates failure."""
    p = _write(
        tmp_path,
        "orch.yml",
        "adapter: cyberdiner\nmodel: cheap\n"
        "effects:\n"
        "  - {type: prompt, name: annotate, template: x, on_error: skip}\n",
    )
    result = validate(p, config=CircuitryConfig())
    assert result["ok"] is True
    assert result["errors"] == []
    assert any("cyberdiner" in w and "annotate" in w for w in result["warnings"])


# A prompt's attempts are its own adapter, the run's adapter, then its
# `provider_fallbacks` (#920): the soft warning names where it falls back.


def test_validate_says_an_optional_provider_falls_back_to_the_run_adapter(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.delenv("ANTHROPIC_API_KEY", raising=False)
    p = _write(
        tmp_path,
        "orch.yml",
        "model: m\n"
        "effects:\n"
        "  - {type: prompt, name: draft, template: x}\n"
        "  - {type: prompt, name: headline, provider: anthropic, on_error: skip, template: y}\n",
    )
    result = validate(p, config=CircuitryConfig(default_adapter="scripted"))
    assert result["ok"] is True
    assert (
        "adapter 'anthropic' unavailable; effects ['headline'] will fall back to "
        "'scripted' (missing ['env:ANTHROPIC_API_KEY'])"
    ) in result["warnings"]


def _classify_soft_warnings(
    tmp_path: Path,
    effects_yaml: str,
    results: list[tuple[str, CheckResult]],
    run_adapter: str | None,
) -> list[str]:
    p = _write(
        tmp_path, "orch.yml", f"adapter: {run_adapter}\nmodel: m\neffects:\n" + effects_yaml
    )
    hard, soft = classify_preflight_results(p, results, run_adapter=run_adapter)
    assert format_preflight_errors(hard) == []
    return format_preflight_warnings(soft)


def test_classify_says_an_effect_with_no_other_attempt_will_skip(tmp_path: Path) -> None:
    warnings = _classify_soft_warnings(
        tmp_path,
        "  - {type: prompt, name: greeting, provider: groq, on_error: skip, template: x}\n",
        [("adapter:groq", CheckResult(ok=False, missing=["env:GROQ_API_KEY"]))],
        run_adapter="groq",
    )
    assert warnings == [
        (
            "adapter 'groq' unavailable; effects ['greeting'] will skip "
            "(missing ['env:GROQ_API_KEY'])"
        )
    ]


def test_classify_names_effects_that_fall_back_and_effects_that_skip_in_one_warning(
    tmp_path: Path,
) -> None:
    warnings = _classify_soft_warnings(
        tmp_path,
        "  - {type: prompt, name: greeting, on_error: skip, template: x}\n"
        "  - type: prompt\n"
        "    name: headline\n"
        "    provider_fallbacks: [scripted]\n"
        "    on_error: continue\n"
        "    template: y\n",
        [
            ("adapter:groq", CheckResult(ok=False, missing=["env:GROQ_API_KEY"])),
            ("adapter:scripted", CheckResult(ok=True)),
        ],
        run_adapter="groq",
    )
    assert warnings == [
        (
            "adapter 'groq' unavailable; effects ['headline'] will fall back to 'scripted'; "
            "effects ['greeting'] will skip (missing ['env:GROQ_API_KEY'])"
        )
    ]


def test_classify_passes_over_an_unavailable_fallback(tmp_path: Path) -> None:
    warnings = _classify_soft_warnings(
        tmp_path,
        "  - type: prompt\n"
        "    name: summary\n"
        "    provider: groq\n"
        "    provider_fallbacks: [openai, scripted]\n"
        "    on_error: skip\n"
        "    template: x\n"
        "  - type: prompt\n"
        "    name: tagline\n"
        "    provider: groq\n"
        "    provider_fallbacks: [openai]\n"
        "    on_error: skip\n"
        "    template: y\n",
        [
            ("adapter:groq", CheckResult(ok=False, message="down")),
            ("adapter:openai", CheckResult(ok=False, message="off")),
            ("adapter:scripted", CheckResult(ok=True)),
        ],
        run_adapter="groq",
    )
    assert warnings == [
        (
            "adapter 'groq' unavailable; effects ['summary'] will fall back to 'scripted'; "
            "effects ['tagline'] will skip (down)"
        ),
        (
            "adapter 'openai' unavailable; effects ['summary'] will fall back to 'scripted'; "
            "effects ['tagline'] will skip (off)"
        ),
    ]


# An adapter a prompt reaches only after an attempt on an adapter preflight
# did not report unavailable is a spare for that prompt (#931): it warns, it
# never blocks.

_SPARE_OPENAI_WARNING = (
    "adapter 'openai' unavailable; effects ['headline'] lose it as a fallback "
    "(missing ['env:OPENAI_API_KEY'])"
)


@pytest.mark.parametrize("on_error", [None, "skip"])
def test_validate_passes_a_prompt_that_reaches_an_unavailable_adapter_only_as_a_spare(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, on_error: str | None
) -> None:
    monkeypatch.delenv("OPENAI_API_KEY", raising=False)
    p = _write(
        tmp_path,
        "orch.yml",
        "adapter: scripted\nmodel: m\n"
        "effects:\n"
        "  - type: prompt\n"
        "    name: headline\n"
        "    provider_fallbacks: [openai]\n"
        + (f"    on_error: {on_error}\n" if on_error else "")
        + "    template: Suggest a headline.\n",
    )
    replies = _write(tmp_path, "replies.yaml", "prime.headline:\n  - text: A headline\n")
    config = CircuitryConfig(
        default_adapter="scripted",
        runtime={"adapters": {"scripted": {"replies_file": str(replies)}}},
    )
    result = validate(p, config=config)
    assert result["ok"] is True
    assert result["errors"] == []
    assert result["warnings"] == [_SPARE_OPENAI_WARNING]


def test_run_answers_a_prompt_from_its_first_choice_when_its_spare_is_unavailable(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.delenv("OPENAI_API_KEY", raising=False)
    _write(tmp_path, "replies.yaml", "prime.headline:\n  - text: A headline from scripted\n")
    p = _write(
        tmp_path,
        "orch.yml",
        "adapter: scripted\nmodel: m\n"
        "effects:\n"
        "  - type: prompt\n"
        "    name: headline\n"
        "    provider_fallbacks: [openai]\n"
        "    template: Suggest a headline.\n",
    )
    config = _write(
        tmp_path,
        "config.json",
        json.dumps(
            {
                "default_adapter": "scripted",
                "default_model": "m",
                "runtime": {
                    "adapters": {
                        "scripted": {"replies_file": str(tmp_path / "replies.yaml")}
                    }
                },
            }
        ),
    )
    out = tmp_path / "out.json"
    result = typer.testing.CliRunner().invoke(
        app, ["run", str(p), "--config", str(config), "--out", str(out)]
    )
    assert result.exit_code == 0, result.output
    assert _SPARE_OPENAI_WARNING in " ".join(result.output.split())
    state = json.loads(out.read_text())
    assert state["prime"]["headline"]["value"] == "A headline from scripted"
    assert state["prime"]["headline"]["meta"]["adapter"] == "scripted"


def _classify(
    tmp_path: Path,
    effects_yaml: str,
    results: list[tuple[str, CheckResult]],
    run_adapter: str,
) -> tuple[list[str], list[str]]:
    p = _write(tmp_path, "orch.yml", "model: m\neffects:\n" + effects_yaml)
    hard, soft = classify_preflight_results(p, results, run_adapter=run_adapter)
    return format_preflight_errors(hard), format_preflight_warnings(soft)


_OPENAI_DOWN = ("adapter:openai", CheckResult(ok=False, message="off"))
_ANTHROPIC_DOWN = ("adapter:anthropic", CheckResult(ok=False, message="down"))
_SCRIPTED_READY = ("adapter:scripted", CheckResult(ok=True))


def test_classify_keeps_an_unavailable_first_choice_required(tmp_path: Path) -> None:
    errors, warnings = _classify(
        tmp_path,
        "  - {type: prompt, name: headline, provider: openai, template: x}\n",
        [_OPENAI_DOWN, _SCRIPTED_READY],
        run_adapter="scripted",
    )
    assert errors == [
        (
            "adapter:openai: not ready — adapter 'openai' unavailable; "
            "required by effects ['headline'] (off)"
        )
    ]
    assert warnings == []


def test_classify_says_an_optional_unavailable_first_choice_falls_back_or_skips(
    tmp_path: Path,
) -> None:
    errors, warnings = _classify(
        tmp_path,
        "  - {type: prompt, name: headline, provider: openai, on_error: skip, template: x}\n",
        [_OPENAI_DOWN, _SCRIPTED_READY],
        run_adapter="scripted",
    )
    assert errors == []
    assert warnings == [
        "adapter 'openai' unavailable; effects ['headline'] will fall back to 'scripted' (off)"
    ]
    errors, warnings = _classify(
        tmp_path,
        "  - {type: prompt, name: headline, provider: openai, on_error: skip, template: x}\n",
        [_OPENAI_DOWN],
        run_adapter="openai",
    )
    assert errors == []
    assert warnings == ["adapter 'openai' unavailable; effects ['headline'] will skip (off)"]


def test_classify_keeps_a_fallback_behind_only_unavailable_attempts_required(
    tmp_path: Path,
) -> None:
    errors, warnings = _classify(
        tmp_path,
        "  - type: prompt\n"
        "    name: headline\n"
        "    provider: anthropic\n"
        "    provider_fallbacks: [openai]\n"
        "    template: x\n",
        [_ANTHROPIC_DOWN, _OPENAI_DOWN],
        run_adapter="anthropic",
    )
    assert errors == [
        (
            "adapter:anthropic: not ready — adapter 'anthropic' unavailable; "
            "required by effects ['headline'] (down)"
        ),
        (
            "adapter:openai: not ready — adapter 'openai' unavailable; "
            "required by effects ['headline'] (off)"
        ),
    ]
    assert warnings == []


def test_classify_finds_a_spare_behind_an_unavailable_first_choice(tmp_path: Path) -> None:
    errors, warnings = _classify(
        tmp_path,
        "  - type: prompt\n"
        "    name: headline\n"
        "    provider: anthropic\n"
        "    provider_fallbacks: [openai]\n"
        "    on_error: skip\n"
        "    template: x\n",
        [_ANTHROPIC_DOWN, _OPENAI_DOWN, _SCRIPTED_READY],
        run_adapter="scripted",
    )
    assert errors == []
    assert warnings == [
        "adapter 'anthropic' unavailable; effects ['headline'] will fall back to 'scripted' (down)",
        "adapter 'openai' unavailable; effects ['headline'] lose it as a fallback (off)",
    ]


def test_classify_puts_the_spare_group_last_in_one_warning(tmp_path: Path) -> None:
    errors, warnings = _classify(
        tmp_path,
        "  - {type: prompt, name: greeting, provider: openai, on_error: skip, template: x}\n"
        "  - type: prompt\n"
        "    name: headline\n"
        "    provider: scripted\n"
        "    provider_fallbacks: [openai]\n"
        "    template: y\n"
        "  - type: prompt\n"
        "    name: summary\n"
        "    provider: openai\n"
        "    provider_fallbacks: [scripted]\n"
        "    on_error: continue\n"
        "    template: z\n",
        [_OPENAI_DOWN, _SCRIPTED_READY],
        run_adapter="openai",
    )
    assert errors == []
    assert warnings == [
        (
            "adapter 'openai' unavailable; effects ['summary'] will fall back to 'scripted'; "
            "effects ['greeting'] will skip; effects ['headline'] lose it as a fallback (off)"
        )
    ]


def test_classify_names_only_the_prompts_that_require_an_adapter_with_a_spare_too(
    tmp_path: Path,
) -> None:
    errors, warnings = _classify(
        tmp_path,
        "  - {type: prompt, name: greeting, provider: openai, template: x}\n"
        "  - type: prompt\n"
        "    name: headline\n"
        "    provider: scripted\n"
        "    provider_fallbacks: [openai]\n"
        "    template: y\n",
        [_OPENAI_DOWN, _SCRIPTED_READY],
        run_adapter="openai",
    )
    assert errors == [
        (
            "adapter:openai: not ready — adapter 'openai' unavailable; "
            "required by effects ['greeting'] (off)"
        )
    ]
    assert warnings == []


# A prompt without `provider:` tries the run's adapter first, so with a run
# adapter other than the document's `adapter:`, an attempt the run never
# makes does not make a later one a spare.

_RUN_ADAPTER_FIRST_DOCUMENT = (
    "adapter: scripted\nmodel: m\n"
    "effects:\n"
    "  - {type: prompt, name: greeting, provider: openai, on_error: skip, template: x}\n"
    "  - type: prompt\n"
    "    name: headline\n"
    "    provider_fallbacks: [anthropic]\n"
)


@pytest.mark.parametrize(
    ("headline_on_error", "expected_errors", "expected_anthropic_warnings"),
    [
        (
            None,
            [
                (
                    "adapter:anthropic: not ready — adapter 'anthropic' unavailable; "
                    "required by effects ['headline'] (down)"
                )
            ],
            [],
        ),
        (
            "skip",
            [],
            ["adapter 'anthropic' unavailable; effects ['headline'] will skip (down)"],
        ),
    ],
)
def test_classify_starts_a_prompt_without_provider_on_the_run_adapter(
    tmp_path: Path,
    headline_on_error: str | None,
    expected_errors: list[str],
    expected_anthropic_warnings: list[str],
) -> None:
    p = _write(
        tmp_path,
        "orch.yml",
        _RUN_ADAPTER_FIRST_DOCUMENT
        + (f"    on_error: {headline_on_error}\n" if headline_on_error else "")
        + "    template: y\n",
    )
    hard, soft = classify_preflight_results(
        p,
        [_SCRIPTED_READY, _OPENAI_DOWN, _ANTHROPIC_DOWN],
        run_adapter="openai",
    )
    assert format_preflight_errors(hard) == expected_errors
    assert format_preflight_warnings(soft) == [
        "adapter 'openai' unavailable; effects ['greeting'] will skip (off)",
        *expected_anthropic_warnings,
    ]


def test_run_with_adapter_flag_requires_the_fallback_behind_it(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.delenv("OPENAI_API_KEY", raising=False)
    monkeypatch.delenv("ANTHROPIC_API_KEY", raising=False)
    _write(tmp_path, "replies.yaml", "prime.headline:\n  - text: A headline from scripted\n")
    p = _write(
        tmp_path, "orch.yml", _RUN_ADAPTER_FIRST_DOCUMENT + "    template: y\n"
    )
    config = _write(
        tmp_path,
        "config.json",
        json.dumps(
            {
                "default_adapter": "scripted",
                "default_model": "m",
                "runtime": {
                    "adapters": {
                        "scripted": {"replies_file": str(tmp_path / "replies.yaml")}
                    }
                },
            }
        ),
    )
    out = tmp_path / "out.json"
    result = typer.testing.CliRunner().invoke(
        app,
        ["run", str(p), "--config", str(config), "--adapter", "openai", "--out", str(out)],
    )
    output = " ".join(result.output.split())
    assert result.exit_code != 0, result.output
    assert "Preflight failed" in output, result.output
    assert (
        "adapter 'anthropic' unavailable; required by effects ['headline']" in output
    ), result.output


def test_validate_fails_without_on_error_same_orchestration(tmp_path: Path) -> None:
    """AC: same orchestration minus on_error: skip → preflight fails as today."""
    p = _write(
        tmp_path,
        "orch.yml",
        "adapter: cyberdiner\nmodel: cheap\n"
        "effects:\n"
        "  - {type: prompt, name: annotate, template: x}\n",
    )
    result = validate(p, config=CircuitryConfig())
    assert result["ok"] is False
    assert any("cyberdiner" in e for e in result["errors"])


def test_validate_mixed_effects_hard_failure_names_effect(tmp_path: Path) -> None:
    """AC: two effects on the same unavailable adapter, one skippable and one
    not → hard failure naming the non-skippable effect."""
    p = _write(
        tmp_path,
        "orch.yml",
        "adapter: cyberdiner\nmodel: cheap\n"
        "effects:\n"
        "  - {type: prompt, name: annotate, template: x, on_error: skip}\n"
        "  - {type: prompt, name: decide, template: y}\n",
    )
    result = validate(p, config=CircuitryConfig())
    assert result["ok"] is False
    assert any("decide" in e for e in result["errors"])
    # The skippable effect must not be blamed for the hard failure.
    assert not any(
        "required by effects" in e and "annotate" in e and "decide" not in e
        for e in result["errors"]
    )


def test_validate_fails_for_unknown_adapter_even_when_skippable(
    tmp_path: Path,
) -> None:
    """An unknown/typo'd adapter name is a configuration mistake, not a
    missing credential — it must stay hard even when every effect using it
    tolerates failure, so ``cof check`` can't pass while ``cof run`` fails."""
    p = _write(
        tmp_path,
        "orch.yml",
        "effects:\n"
        "  - {type: prompt, name: annotate, provider: nosuchadapter, "
        "template: x, on_error: skip}\n",
    )
    result = validate(p, config=CircuitryConfig())
    assert result["ok"] is False
    assert any("nosuchadapter" in e for e in result["errors"])


# ---------- tools that every step can do without (#1081) ----------

_NO_AWK = {"plugins": {"awk": {"binary": "/no-awk-here"}}}
_AWK = "{type: tool, name: %s, provider: awk, params: {args: ['1'], stdin: x}%s}"


def test_a_missing_tool_that_the_step_can_do_without_is_a_warning(tmp_path: Path) -> None:
    p = _write(
        tmp_path,
        "orch.yml",
        f"effects:\n  - {_AWK % ('related', ', on_error: skip')}\n"
        "  - {type: yield, name: done, template: went on}\n",
    )
    config = CircuitryConfig(runtime=_NO_AWK)
    checked = validate(p, config=config)
    assert checked["ok"] is True
    (warning,) = checked["warnings"]
    assert warning.startswith(
        "tool 'awk' unavailable; effects ['related'] will fail and the run goes on"
    )
    assert warning.endswith("(missing ['binary:awk'])")
    result = run(
        RunRequest(
            orchestration_path=p,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            initial_state={},
            config=config,
        )
    )
    assert result.ok is True
    assert "no-awk-here" in result.state["prime"]["related"]["meta"]["error"]
    assert result.state["prime"]["done"]["value"] == "went on"


@pytest.mark.parametrize(
    ("effects", "required_by"),
    [
        (f"- {{type: dynamic, name: g, on_error: skip, effects: [{_AWK % ('a', '')}]}}", None),
        (
            ("- {type: dynamic, name: g, on_error: skip, effects: [], "
            f"finally: [{_AWK % ('a', '')}]}}"),
            None,
        ),
        (
            ("- {type: loop, name: l, on_error: break, each: {in: input.x, as: y}, "
            f"body: [{_AWK % ('a', '')}]}}"),
            None,
        ),
        (
            ("- {type: if, name: i, on_error: skip, if: {mode: cel, expr: 'true'}, "
            f"then: [{_AWK % ('a', '')}]}}\n- {_AWK % ('b', ', on_error: skip')}"),
            ["a"],
        ),
        (f"- {_AWK % ('a', ', on_error: continue')}\n- {_AWK % ('b', '')}", ["b"]),
        (f"- {_AWK % ('a', ', on_error: fail')}", []),
    ],
)
def test_which_steps_make_a_missing_tool_required(
    tmp_path: Path, effects: str, required_by: list[str] | None
) -> None:
    p = _write(tmp_path, "orch.yml", f"effects:\n{effects}\n")
    results = preflight(p, CircuitryConfig(runtime=_NO_AWK))
    hard, soft = classify_preflight_results(p, results, _NO_AWK)
    if required_by is None:
        assert (format_preflight_errors(hard), len(soft)) == ([], 1)
        return
    (error,) = format_preflight_errors(hard)
    assert soft == []
    assert (f"required by effects {required_by}" in error) is bool(required_by)


@pytest.mark.parametrize("provider", ["no_such_tool", "rest_api"])
def test_a_tool_that_is_a_mistake_is_never_optional(tmp_path: Path, provider: str) -> None:
    """No such name, or settings that are wrong."""
    runtime = {"plugins": {"rest_api": {"timeout_seconds": "soon"}}}
    p = _write(
        tmp_path,
        "orch.yml",
        f"effects:\n- {{type: tool, name: a, provider: {provider}, on_error: skip}}\n",
    )
    failed = [(f"tool:{provider}", CheckResult(ok=False, message="broken"))]
    hard, soft = classify_preflight_results(p, failed, runtime)
    assert (hard, soft) == (failed, [])


def test_only_the_steps_that_ask_a_search_engine_need_it(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.delenv("BRAVE_API_KEY", raising=False)
    p = _write(
        tmp_path,
        "orch.yml",
        "effects:\n"
        "- {type: tool, name: a, provider: web_search, on_error: skip, "
        "params: {query: x, engine: brave}}\n"
        "- {type: tool, name: b, provider: web_search, "
        "params: {query: x, engine: duckduckgo}}\n",
    )
    hard, soft = classify_preflight_results(p, preflight(p, CircuitryConfig()))
    assert format_preflight_errors(hard) == []
    assert "effects ['a'] will fail" in format_preflight_warnings(soft)[0]


def test_run_completes_ok_when_skippable_adapter_unavailable(
    tmp_path: Path,
) -> None:
    """AC: run completes ok=true with the effect skipped."""
    p = _write(
        tmp_path,
        "orch.yml",
        "adapter: cyberdiner\nmodel: cheap\n"
        "effects:\n"
        "  - {type: prompt, name: annotate, template: x, on_error: skip}\n",
    )
    cfg = CircuitryConfig()
    result = run(
        RunRequest(
            orchestration_path=p,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            initial_state={},
            config=cfg,
        )
    )
    assert result.ok is True
    assert result.state["prime"]["annotate"]["value"] is None
    assert any("cyberdiner" in w for w in result.warnings)


def test_run_aborts_when_mixed_hard_effect_present(tmp_path: Path) -> None:
    """The non-skippable effect in a mixed pair still hard-fails the run."""
    p = _write(
        tmp_path,
        "orch.yml",
        "adapter: cyberdiner\nmodel: cheap\n"
        "effects:\n"
        "  - {type: prompt, name: annotate, template: x, on_error: skip}\n"
        "  - {type: prompt, name: decide, template: y}\n",
    )
    cfg = CircuitryConfig()
    result = run(
        RunRequest(
            orchestration_path=p,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            initial_state={},
            config=cfg,
        )
    )
    assert result.ok is False
    assert "Preflight failed" in (result.error or "")
    assert "decide" in (result.error or "")


def test_validate_fails_for_if_condition_on_unavailable_adapter(tmp_path: Path) -> None:
    """A model-mode `if` condition is a usage of the default adapter just
    like a `prompt` effect (#254): no `on_error` means hard, naming the
    condition's own effect name."""
    p = _write(
        tmp_path,
        "orch.yml",
        "adapter: cyberdiner\nmodel: cheap\n"
        "effects:\n"
        "  - {type: if, name: gate, if: {mode: model, template: x}, "
        "then: [{type: tool, name: t, provider: json, params: {input: '1'}}]}\n",
    )
    result = validate(p, config=CircuitryConfig())
    assert result["ok"] is False
    assert any("gate" in e for e in result["errors"])


def test_validate_passes_with_warning_for_skippable_if_condition(tmp_path: Path) -> None:
    """The same condition with `on_error: skip` degrades to a warning, the
    same as a skippable `prompt` effect's dependency."""
    p = _write(
        tmp_path,
        "orch.yml",
        "adapter: cyberdiner\nmodel: cheap\n"
        "effects:\n"
        "  - {type: if, name: gate, if: {mode: model, template: x}, on_error: skip, "
        "then: [{type: tool, name: t, provider: json, params: {input: '1'}}]}\n",
    )
    result = validate(p, config=CircuitryConfig())
    assert result["ok"] is True
    assert any("cyberdiner" in w and "gate" in w for w in result["warnings"])


def test_run_with_unknown_default_adapter_fails_with_preflight_message(tmp_path: Path) -> None:
    """A typo'd default adapter (#235): `cof run`'s preflight gate now runs before the run-default adapter is built, so this fails with the same structured preflight message `cof check` gives, not the factory's raw `ValueError`."""
    p = _write(
        tmp_path,
        "orch.yml",
        "adapter: opneai\nmodel: gpt-4\neffects:\n  - {type: prompt, name: greet, template: x}\n",
    )
    cfg = CircuitryConfig()
    check_result = validate(p, config=cfg)
    assert check_result["ok"] is False
    assert any("opneai" in e for e in check_result["errors"])

    run_result = run(
        RunRequest(
            orchestration_path=p,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            config=cfg,
        )
    )
    assert run_result.ok is False
    assert run_result.error is not None and run_result.error.startswith("Preflight failed")
    assert "opneai" in run_result.error


def test_preflight_skip_adapter_check_still_runs_tool_preflight(tmp_path: Path) -> None:
    """An injected adapter must only skip the ``adapter:<name>`` check — tool
    preflight still runs so a broken tool config is still caught (#265 part 4)."""
    p = _write(
        tmp_path,
        "orch.yml",
        "adapter: openai\n"
        "effects:\n"
        "  - {type: prompt, name: g, template: x}\n"
        "  - {type: tool, name: t, provider: ffmpeg, params: {input: a.wav, output: b.mp3}}\n",
    )
    cfg = CircuitryConfig()
    results = preflight(p, cfg, skip_adapter_check=True)
    labels = {label for label, _ in results}
    assert labels == {"tool:ffmpeg"}


def test_run_with_injected_adapter_still_runs_tool_preflight(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """An injected ``RunRequest.adapter`` (e.g. MCP's HostClaudeAdapter) must
    not disable tool/library-ref preflight along with the adapter check it
    can't exercise (#265 part 4)."""
    from circuitry.adapters.base import Adapter, GenerateResult

    class _StubAdapter(Adapter):
        name = "stub"

        def generate(self, *, model, prompt, timeout_seconds=120, **kwargs):
            return GenerateResult(text="ok", raw={})

    p = _write(
        tmp_path,
        "orch.yml",
        "effects:\n"
        "  - {type: prompt, name: g, template: x}\n"
        "  - {type: tool, name: t, provider: ffmpeg, params: {input: a.wav, output: b.mp3}}\n",
    )
    cfg = CircuitryConfig()
    monkeypatch.setattr("shutil.which", lambda _n: None)
    result = run(
        RunRequest(
            orchestration_path=p,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            initial_state={},
            config=cfg,
            adapter=_StubAdapter(),
        )
    )
    assert result.ok is False
    assert "Preflight failed" in (result.error or "")
    assert "ffmpeg" in (result.error or "")


def test_optional_inference_passes_preflight_with_warning() -> None:
    """A document whose only prompt is ``on_error: skip`` passes preflight
    with a warning naming that prompt's missing adapter, instead of
    failing on it."""
    path = Path(__file__).parent / "_fixtures" / "optional_inference.yml"
    result = validate(path, config=CircuitryConfig())
    assert result["ok"] is True
    assert any("cyberdiner" in w and "annotate" in w for w in result["warnings"])


# ---------- doctor exit codes ----------


def test_doctor_exits_nonzero_on_missing_deps(monkeypatch: pytest.MonkeyPatch) -> None:
    """AC 1.6: doctor exits 1 when any check fails."""
    # Force the openai adapter to report missing env, and also force the
    # allowlist so we don't spend time on every adapter or hit a working host.
    monkeypatch.delenv("OPENAI_API_KEY", raising=False)
    monkeypatch.setenv("CIRCUITRY_ENABLED_ADAPTERS", "openai")
    monkeypatch.setenv("CIRCUITRY_ENABLED_TOOLS", "")  # lockdown tools to skip
    monkeypatch.setenv("CIRCUITRY_ENABLED_PLUGINS", "")
    runner = typer.testing.CliRunner()
    result = runner.invoke(app, ["doctor"])
    assert result.exit_code == 1


def test_doctor_warns_on_group_world_readable_secrets_files(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """#264 part 4 — cof doctor flags a loosely-permissioned config.json/.env."""
    from circuitry.cli import config as config_module

    config_module.GLOBAL_CONFIG_DIR.mkdir(parents=True, exist_ok=True)
    config_module.GLOBAL_CONFIG_PATH.write_text("{}", encoding="utf-8")
    config_module.GLOBAL_CONFIG_PATH.chmod(0o644)

    monkeypatch.setenv("CIRCUITRY_ENABLED_ADAPTERS", "")
    monkeypatch.setenv("CIRCUITRY_ENABLED_TOOLS", "")
    monkeypatch.setenv("CIRCUITRY_ENABLED_PLUGINS", "")
    runner = typer.testing.CliRunner()
    result = runner.invoke(app, ["doctor"])

    assert "WARN" in result.output
    assert "chmod 600" in result.output
    assert "config.json" in result.output


def test_doctor_does_not_warn_on_private_secrets_files(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from circuitry.cli import config as config_module

    config_module.GLOBAL_CONFIG_DIR.mkdir(parents=True, exist_ok=True)
    config_module.GLOBAL_CONFIG_PATH.write_text("{}", encoding="utf-8")
    config_module.GLOBAL_CONFIG_PATH.chmod(0o600)

    monkeypatch.setenv("CIRCUITRY_ENABLED_ADAPTERS", "")
    monkeypatch.setenv("CIRCUITRY_ENABLED_TOOLS", "")
    monkeypatch.setenv("CIRCUITRY_ENABLED_PLUGINS", "")
    runner = typer.testing.CliRunner()
    result = runner.invoke(app, ["doctor"])

    assert "Secrets file mode" not in result.output
