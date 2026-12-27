"""Tests for capability consent (#275): the static requirement walk, the
consent store (shared with `cof trust`'s project-config store), and the
prompt/raise/allow-capabilities resolution logic.
"""

from __future__ import annotations

import os
from pathlib import Path
from typing import Any

import pytest
import yaml

from circuitry.cli.config import trust_store_path
from circuitry.cli.config_trust import record_trust
from circuitry.cli.document_consent import (
    DocumentConsentError,
    approval_for,
    consented_capabilities,
    document_digest,
    enforce_consent,
    record_consent,
    ref_child_requirements,
    refusal_message,
    required_capabilities,
    resolve_consent,
)


def _write_yaml(path: Path, orch: dict[str, Any]) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(yaml.safe_dump(orch), encoding="utf-8")
    return path


def _tool(provider: str, name: str = "t") -> dict[str, Any]:
    return {"type": "tool", "name": name, "provider": provider}


# ── required_capabilities ────────────────────────────────────────────────────


def test_required_capabilities_is_empty_for_a_benign_document() -> None:
    orch = {"effects": [_tool("math")]}
    assert required_capabilities(orch, root_path=None, runtime=None) == frozenset()


def test_required_capabilities_unions_every_tool_effect() -> None:
    orch = {"effects": [_tool("shell"), _tool("web_fetch", "w")]}
    assert required_capabilities(orch, root_path=None, runtime=None) == {"shell", "network"}


def test_required_capabilities_follows_a_path_child(tmp_path: Path) -> None:
    child = _write_yaml(tmp_path / "child.yml", {"effects": [_tool("shell")]})
    root = _write_yaml(
        tmp_path / "root.yml",
        {"effects": [{"type": "use", "name": "u", "path": str(child)}]},
    )
    orch = yaml.safe_load(root.read_text())
    assert required_capabilities(orch, root_path=root, runtime=None) == {"shell"}


def test_required_capabilities_sees_a_root_finally_only_shell_use() -> None:
    """A fetched document cannot hide `shell` from consent by putting its
    only tool effect in a root-level `finally:` block (issue #275): the
    walk this check runs on must cover `finally:`, not just `effects:`.
    """
    orch = {"effects": [], "finally": [_tool("shell")]}
    assert required_capabilities(orch, root_path=None, runtime=None) == {"shell"}


def test_required_capabilities_sees_a_dynamics_finally_only_shell_use() -> None:
    orch = {
        "effects": [
            {
                "type": "dynamic",
                "name": "d",
                "effects": [],
                "finally": [_tool("shell")],
            }
        ]
    }
    assert required_capabilities(orch, root_path=None, runtime=None) == {"shell"}


# ── ref_child_requirements ───────────────────────────────────────────────────


def _folder_runtime(folder: Path) -> dict[str, Any]:
    return {"library": {"sources": [{"type": "folder", "name": "local", "path": str(folder)}]}}


def test_ref_child_requirements_finds_a_direct_ref(tmp_path: Path) -> None:
    folder = tmp_path / "lib"
    _write_yaml(folder / "helper.yml", {"effects": [_tool("python_eval")]})
    root = {"effects": [{"type": "use", "name": "u", "ref": "helper"}]}
    runtime = _folder_runtime(folder)

    reqs = ref_child_requirements(root, root_path=tmp_path / "root.yml", runtime=runtime)

    assert len(reqs) == 1
    assert reqs[0].required == {"python_eval"}
    assert reqs[0].path == (folder / "helper.yml").resolve()


def test_ref_child_requirements_walks_through_a_path_edge_to_a_nested_ref(
    tmp_path: Path,
) -> None:
    folder = tmp_path / "lib"
    _write_yaml(folder / "inner.yml", {"effects": [_tool("shell")]})
    child = _write_yaml(
        tmp_path / "child.yml",
        {"effects": [{"type": "use", "name": "u2", "ref": "inner"}]},
    )
    root = {"effects": [{"type": "use", "name": "u1", "path": str(child)}]}
    runtime = _folder_runtime(folder)

    reqs = ref_child_requirements(root, root_path=tmp_path / "root.yml", runtime=runtime)

    assert [r.required for r in reqs] == [{"shell"}]


def test_ref_child_requirements_digest_matches_the_run_time_checks_for_a_prompt_file(
    tmp_path: Path,
) -> None:
    """The pre-run gate's own digest for a `ref:` child (issue #396) must be
    exactly `approval_for`'s — the same function `core.use.UseRuntime`'s
    run-time check and `cof trust` use — so consent recorded against one is
    found by all three."""
    folder = tmp_path / "lib"
    helper_path = _write_yaml(
        folder / "helper.yml",
        {
            "prompts": {"brief": {"file": "brief.md"}},
            "effects": [
                {"type": "yield", "name": "y", "template": "{{> brief}}"},
                _tool("shell"),
            ],
        },
    )
    (folder / "brief.md").write_text("Say hi.", encoding="utf-8")
    root = {"effects": [{"type": "use", "name": "u", "ref": "helper"}]}
    runtime = _folder_runtime(folder)

    reqs = ref_child_requirements(root, root_path=tmp_path / "root.yml", runtime=runtime)

    assert len(reqs) == 1
    expected_orch = yaml.safe_load(helper_path.read_text())
    assert reqs[0].digest == approval_for(helper_path, expected_orch, runtime=runtime).digest

    # Editing only the prompt file changes the digest — consent per content
    # hash, not per orchestration-YAML hash alone.
    (folder / "brief.md").write_text("Say hi, differently.", encoding="utf-8")
    reqs_after_edit = ref_child_requirements(
        root, root_path=tmp_path / "root.yml", runtime=runtime
    )
    assert reqs_after_edit[0].digest != reqs[0].digest


def test_ref_child_requirements_ignores_inline_children(tmp_path: Path) -> None:
    root = {
        "effects": [
            {"type": "use", "name": "u", "inline": "effects:\n  - {type: tool, name: t, provider: shell}\n"}
        ]
    }
    assert ref_child_requirements(root, root_path=tmp_path / "root.yml", runtime=None) == []


# ── the consent store ─────────────────────────────────────────────────────


def test_a_digest_never_asked_about_reads_as_none() -> None:
    assert consented_capabilities("deadbeef", store_path=trust_store_path()) is None


def test_record_then_read_round_trips() -> None:
    store = trust_store_path()
    record_consent("abc123", frozenset({"shell", "network"}), store_path=store)
    assert consented_capabilities("abc123", store_path=store) == {"shell", "network"}


def test_recording_again_replaces_the_prior_entry() -> None:
    store = trust_store_path()
    record_consent("digest", frozenset({"shell"}), store_path=store)
    record_consent("digest", frozenset({"shell", "network"}), store_path=store)
    assert consented_capabilities("digest", store_path=store) == {"shell", "network"}


def test_document_consent_coexists_with_a_trusted_project_config(tmp_path: Path) -> None:
    """Writing one section never clobbers the other \u2014 same file, `cof trust`."""
    store = trust_store_path()
    config_path = tmp_path / "config.json"
    config_path.write_text("{}", encoding="utf-8")

    record_trust(config_path, b"{}", store_path=store)
    record_consent("digest", frozenset({"shell"}), store_path=store)

    from circuitry.cli.config_trust import read_trust_entries

    assert [e.path for e in read_trust_entries(store)] == [str(config_path.resolve())]
    assert consented_capabilities("digest", store_path=store) == {"shell"}

    # Writing the trust side again still preserves the document side.
    record_trust(config_path, b'{"a": 1}', store_path=store)
    assert consented_capabilities("digest", store_path=store) == {"shell"}


def test_document_digest_is_sha256_of_the_bytes() -> None:
    import hashlib

    assert document_digest(b"hello") == hashlib.sha256(b"hello").hexdigest()


# ── resolve_consent ──────────────────────────────────────────────────────


def test_resolve_consent_passes_silently_when_nothing_is_required() -> None:
    store = trust_store_path()
    result = resolve_consent(
        "doc", "digest", frozenset(), store_path=store, allow_capabilities=None, prompt=None
    )
    assert result == frozenset()


def test_resolve_consent_raises_non_interactively_when_unconsented() -> None:
    store = trust_store_path()
    with pytest.raises(DocumentConsentError, match="shell"):
        resolve_consent(
            "doc", "digest", frozenset({"shell"}),
            store_path=store, allow_capabilities=None, prompt=None,
        )


def test_resolve_consent_is_satisfied_by_allow_capabilities_without_persisting() -> None:
    store = trust_store_path()
    result = resolve_consent(
        "doc", "digest", frozenset({"shell"}),
        store_path=store, allow_capabilities=frozenset({"shell"}), prompt=None,
    )
    assert result == {"shell"}
    assert consented_capabilities("digest", store_path=store) is None


def test_resolve_consent_prompts_and_records_on_yes() -> None:
    store = trust_store_path()
    seen = []

    def prompt(label: str, caps: frozenset[str]) -> bool:
        seen.append((label, caps))
        return True

    result = resolve_consent(
        "doc", "digest", frozenset({"network"}),
        store_path=store, allow_capabilities=None, prompt=prompt,
    )
    assert result == {"network"}
    assert seen == [("doc", frozenset({"network"}))]
    assert consented_capabilities("digest", store_path=store) == {"network"}


def test_resolve_consent_raises_on_a_declined_prompt() -> None:
    store = trust_store_path()
    with pytest.raises(DocumentConsentError, match="Not consented"):
        resolve_consent(
            "doc", "digest", frozenset({"network"}),
            store_path=store, allow_capabilities=None, prompt=lambda *_: False,
        )
    assert consented_capabilities("digest", store_path=store) is None


def test_resolve_consent_does_not_reprompt_once_consented() -> None:
    store = trust_store_path()
    record_consent("digest", frozenset({"shell"}), store_path=store)

    def fail_if_called(*_: object) -> bool:
        raise AssertionError("should not prompt: already consented")

    result = resolve_consent(
        "doc", "digest", frozenset({"shell"}),
        store_path=store, allow_capabilities=None, prompt=fail_if_called,
    )
    assert result == {"shell"}


@pytest.mark.parametrize("whole", [True, False], ids=["fetched", "an-entry"])
def test_nobody_is_asked_about_a_file_that_cannot_be_read(tmp_path: Path, whole: bool) -> None:
    """No yes could be about what is in it, and the run is refused as without one."""
    unreadable = _write_yaml(tmp_path / "part.yml", {"effects": []})
    use = {"type": "use", "name": "u", "path": "../part.yml"}
    document = _write_yaml(tmp_path / "shelf" / "doc.yml", {"effects": [use]})
    root, orch = document, {"effects": [use]}
    if not whole:
        orch = {"effects": [{"type": "use", "name": "d", "ref": "local:doc"}]}
        root = _write_yaml(tmp_path / "mine" / "root.yml", orch)
    runtime = _folder_runtime(tmp_path / "shelf")
    store = trust_store_path()

    def fail_if_called(*_: Any) -> bool:
        raise AssertionError("nobody can say yes to this")

    unreadable.chmod(0)
    try:
        if os.access(unreadable, os.R_OK):
            pytest.skip("this user reads every file")
        with pytest.raises(DocumentConsentError, match="nobody has consented to: fs-read"):
            enforce_consent(
                orch=orch, orchestration_path=root, gate_whole_document=whole, runtime=runtime,
                store_path=store, allow_capabilities=None, prompt=fail_if_called,
            )  # fmt: skip
    finally:
        unreadable.chmod(0o600)


def test_refusal_message_names_the_cof_trust_and_allow_capabilities_hints() -> None:
    message = refusal_message("my doc.yml", frozenset({"shell", "network"}))
    assert "cof trust" in message
    assert "--allow-capabilities" in message
    assert "network" in message and "shell" in message


# ── enforce_consent ──────────────────────────────────────────────────────


def test_enforce_consent_skips_the_whole_document_when_not_gated(tmp_path: Path) -> None:
    """A path-run or plain library-name document: gate_whole_document=False
    means its own effects are never asked about \u2014 only `ref:` children are.
    """
    orch_path = _write_yaml(tmp_path / "orch.yml", {"effects": [_tool("shell")]})
    granted = enforce_consent(
        orch={"effects": [_tool("shell")]},
        orchestration_path=orch_path,
        gate_whole_document=False,
        runtime=None,
        store_path=trust_store_path(),
        allow_capabilities=None,
        prompt=None,
    )
    assert granted.ceiling is None


def test_enforce_consent_gates_the_whole_document_when_fetched(tmp_path: Path) -> None:
    orch_path = _write_yaml(tmp_path / "orch.yml", {"effects": [_tool("shell")]})
    with pytest.raises(DocumentConsentError):
        enforce_consent(
            orch={"effects": [_tool("shell")]},
            orchestration_path=orch_path,
            gate_whole_document=True,
            runtime=None,
            store_path=trust_store_path(),
            allow_capabilities=None,
            prompt=None,
        )


def test_enforce_consent_gates_a_fetched_document_with_a_prompt_file_by_its_shared_digest(
    tmp_path: Path,
) -> None:
    """The whole-document gate's digest (issue #396) is `approval_for`'s, the
    same function `cof trust`/the run-time check use — consent recorded via
    `record_consent` against that digest is found here, even though the
    document references a prompt file.
    """
    (tmp_path / "brief.md").write_text("Say hi.", encoding="utf-8")
    orch = {
        "prompts": {"brief": {"file": "brief.md"}},
        "effects": [
            {"type": "yield", "name": "y", "template": "{{> brief}}"},
            _tool("shell"),
        ],
    }
    orch_path = _write_yaml(tmp_path / "orch.yml", orch)
    digest = approval_for(orch_path, orch, runtime=None).digest
    record_consent(digest, frozenset({"shell"}), store_path=trust_store_path())

    granted = enforce_consent(
        orch=orch,
        orchestration_path=orch_path,
        gate_whole_document=True,
        runtime=None,
        store_path=trust_store_path(),
        allow_capabilities=None,
        prompt=None,
    )

    assert granted.ceiling == {"shell"}


def test_enforce_consent_refuses_a_fetched_document_whose_only_shell_use_is_in_finally(
    tmp_path: Path,
) -> None:
    """Security regression (issue #275): a library/remote document that
    puts its only `shell` tool in `finally:` must still require consent —
    and, with no prompt callback (every non-interactive surface), refuse
    rather than silently running the cleanup block.
    """
    orch = {"effects": [], "finally": [_tool("shell")]}
    orch_path = _write_yaml(tmp_path / "orch.yml", orch)
    with pytest.raises(DocumentConsentError):
        enforce_consent(
            orch=orch,
            orchestration_path=orch_path,
            gate_whole_document=True,
            runtime=None,
            store_path=trust_store_path(),
            allow_capabilities=None,
            prompt=None,
        )


def test_enforce_consent_returns_the_consented_set_as_ceiling(tmp_path: Path) -> None:
    orch_path = _write_yaml(tmp_path / "orch.yml", {"effects": [_tool("shell")]})
    granted = enforce_consent(
        orch={"effects": [_tool("shell")]},
        orchestration_path=orch_path,
        gate_whole_document=True,
        runtime=None,
        store_path=trust_store_path(),
        allow_capabilities=frozenset({"shell"}),
        prompt=None,
    )
    assert granted.ceiling == {"shell"}


def test_enforce_consent_also_gates_a_ref_child_of_a_trusted_document(
    tmp_path: Path,
) -> None:
    """The owner-check scenario: a path-run (gate_whole_document=False)
    document that pulls in a `use: ref:` child still needs that child
    consented \u2014 only the top-level document itself is exempt.
    """
    folder = tmp_path / "lib"
    _write_yaml(folder / "helper.yml", {"effects": [_tool("web_fetch")]})
    orch_path = _write_yaml(
        tmp_path / "root.yml",
        {"effects": [{"type": "use", "name": "u", "ref": "helper"}]},
    )
    with pytest.raises(DocumentConsentError, match="helper"):
        enforce_consent(
            orch=yaml.safe_load(orch_path.read_text()),
            orchestration_path=orch_path,
            gate_whole_document=False,
            runtime=_folder_runtime(folder),
            store_path=trust_store_path(),
            allow_capabilities=None,
            prompt=None,
        )


def test_enforce_consent_passes_a_tool_only_document_run_by_path_with_no_ref(
    tmp_path: Path,
) -> None:
    """#275's owner check: a plain tool-only document run by path, no
    `use: ref:`, never asks \u2014 nothing changes for it. Uses `shell`, a
    gated provider, not the untagged `uuid`: a regression that started
    gating a path run would actually make this raise.
    """
    orch_path = _write_yaml(tmp_path / "orch.yml", {"effects": [_tool("shell")]})
    granted = enforce_consent(
        orch={"effects": [_tool("shell")]},
        orchestration_path=orch_path,
        gate_whole_document=False,
        runtime=None,
        store_path=trust_store_path(),
        allow_capabilities=None,
        prompt=None,
    )
    assert granted.ceiling is None
