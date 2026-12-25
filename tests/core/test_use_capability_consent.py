"""The run-time half of capability consent (#275): `UseRuntime` re-checks a
`ref:` child as it loads (never interactively — a `ref:` nested inside a
generated/inline document is invisible to the static walk in
`circuitry.cli.document_consent.enforce_consent`, which skips `inline:`
content entirely since it isn't known until it renders), and a
`path:`/`inline:` child is held to whatever ceiling the run already carries.
"""

from __future__ import annotations

from pathlib import Path

import pytest
import yaml

from circuitry.capability_gate import (
    CAPABILITY_CEILING_KEY,
    CapabilityConsentError,
    install_capability_ceiling,
)
from circuitry.cli.config import trust_store_path
from circuitry.cli.document_consent import (
    DocumentConsentError,
    document_approval,
    document_digest,
    record_consent,
)
from circuitry.cli.orchestration_loader import load_orchestration_file
from circuitry.core.prompt_compose import document_content_digest
from circuitry.core.store import Store
from circuitry.core.use import UseDefinition, UseRuntime


def _write_yaml(path: Path, orch: dict) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(yaml.safe_dump(orch), encoding="utf-8")
    return path


def _folder_runtime(folder: Path) -> dict:
    return {"library": {"sources": [{"type": "folder", "name": "local", "path": str(folder)}]}}


# ── what a child may do ──────────────────────────────────────────────────────

SHELL = {"type": "tool", "name": "t", "provider": "shell", "params": {"command": "true"}}
HTTP = {"type": "tool", "name": "t", "provider": "http", "params": {"url": "http://localhost"}}


def _child(tmp_path: Path, *effects: dict) -> Path:
    return _write_yaml(tmp_path / "child.yml", {"effects": list(effects)})


def _limits(child: Path, *, ref: bool = False, runtime_config: dict | None = None) -> dict | None:
    """What a `use` of *child* installs for it, or raises."""
    defn = UseDefinition(name="u", **({"ref": "helper"} if ref else {"path": str(child)}))
    runtime = UseRuntime(defn, adapter=None, model=None, runtime_config=runtime_config)
    return runtime._limits_of_child(
        load_orchestration_file(child),
        str(child),
        str(child.resolve()),
        document_content_digest(child, load_orchestration_file(child)),
        file_cache={},
    )


def _record(child: Path, *capabilities: str) -> None:
    approval = document_approval(child, load_orchestration_file(child), runtime=None)
    record_consent(approval.digest, frozenset(capabilities), store_path=trust_store_path())


def _under(*ceiling: str, approved: Path | None = None) -> dict:
    """The `runtime_config` of a library document that may use *ceiling*."""
    config: dict = {}
    files = (
        {str(approved.resolve()): document_content_digest(approved, load_orchestration_file(approved))}
        if approved
        else {}
    )
    install_capability_ceiling(config, frozenset(ceiling), files)
    return config


def test_ref_child_refuses_without_consent(tmp_path: Path) -> None:
    with pytest.raises(DocumentConsentError, match="shell"):
        _limits(_child(tmp_path, SHELL), ref=True)


def test_ref_child_passes_once_its_own_digest_is_consented(tmp_path: Path) -> None:
    child = _child(tmp_path, SHELL)
    _record(child, "shell")
    limits = _limits(child, ref=True)
    assert limits is not None
    assert limits[CAPABILITY_CEILING_KEY] == ["shell"]


def test_ref_child_honors_the_installed_allow_capabilities_override(tmp_path: Path) -> None:
    config = {"_capability_allow": ["shell"]}
    limits = _limits(_child(tmp_path, SHELL), ref=True, runtime_config=config)
    assert limits is not None
    assert limits[CAPABILITY_CEILING_KEY] == ["shell"]


def test_path_child_with_no_ceiling_is_unrestricted(tmp_path: Path) -> None:
    assert _limits(_child(tmp_path, SHELL)) is None


def test_path_child_refuses_beyond_an_installed_ceiling(tmp_path: Path) -> None:
    child = _child(tmp_path, SHELL)
    with pytest.raises(CapabilityConsentError, match="shell"):
        _limits(child, runtime_config=_under("network", approved=child))


def test_path_child_within_the_ceiling_passes(tmp_path: Path) -> None:
    child = _child(tmp_path, SHELL)
    assert _limits(child, runtime_config=_under("shell", "network", approved=child)) is None


def test_a_file_that_was_not_approved_with_the_document_uses_nothing_that_was(
    tmp_path: Path,
) -> None:
    child = _child(tmp_path, SHELL)
    as_approved = _under("shell", approved=child)
    _child(tmp_path, SHELL, {**SHELL, "name": "again"})
    for config in (as_approved, _under("shell")):
        with pytest.raises(CapabilityConsentError) as refusal:
            _limits(child, runtime_config=config)
        assert str(refusal.value) == (
            f"use 'u': child {child}, not approved with the document as it is now, needs shell, "
            "beyond this document's consented capabilities (none)."
        )

    # What this one run was given holds for it, and only that.
    given = {**_under("shell", "network"), "_capability_allow": ["shell"]}
    limits = _limits(child, runtime_config=given)
    assert limits is not None
    assert limits[CAPABILITY_CEILING_KEY] == ["shell"]

    # One that needs nothing runs, and what it goes on to use is held to that.
    plain = _child(tmp_path, {"type": "yield", "name": "y", "template": "x"})
    limits = _limits(plain, runtime_config=_under("shell"))
    assert limits is not None
    assert limits[CAPABILITY_CEILING_KEY] == []


def test_a_library_document_cannot_borrow_what_another_entry_was_approved_for(
    tmp_path: Path,
) -> None:
    child = _child(tmp_path, HTTP)
    _record(child, "network", "shell")
    with pytest.raises(CapabilityConsentError) as refusal:
        _limits(child, ref=True, runtime_config=_under("shell"))
    assert "needs network, beyond this document's consented capabilities (shell)." in str(refusal.value)
    limits = _limits(child, ref=True, runtime_config=_under("network", "env"))
    assert limits is not None
    assert limits[CAPABILITY_CEILING_KEY] == ["network"]
    limits = _limits(child, ref=True)
    assert limits is not None
    assert limits[CAPABILITY_CEILING_KEY] == ["network", "shell"]


def test_ref_child_with_no_own_gated_tools_still_carries_its_consent_forward(
    tmp_path: Path,
) -> None:
    """A `ref:` child whose own effects need nothing must not collapse to an
    empty ceiling that discards what was already consented for it — the
    consented set (plus any `--allow-capabilities` override) has to carry
    forward as the ceiling installed for this child's own `use` children,
    or a networked path grandchild gets walled off even though the wrapper
    itself was already approved for that capability (#275).
    """
    grandchild = _write_yaml(tmp_path / "fetch.yml", {"effects": [HTTP]})
    # The wrapper's own effects are only a nested `use:`; nothing of its own
    # needs a capability (`walk_orchestration_refs` never crosses `use:`).
    wrapper = _child(tmp_path, {"type": "use", "name": "inner", "path": "fetch.yml"})
    _record(wrapper, "network")

    limits = _limits(wrapper, ref=True)
    assert limits is not None
    assert limits[CAPABILITY_CEILING_KEY] == ["network"]
    # The networked path grandchild passes under it, as the file it was.
    assert _limits(grandchild, runtime_config=limits) is None


# ── a templated ref:, end to end ─────────────────────────────────────────────


def test_a_ref_reached_only_through_an_inline_child_still_needs_consent(
    tmp_path: Path,
) -> None:
    """`ref_child_requirements`'s static walk skips `inline:` content (its
    text isn't known until it renders), so a `use: ref:` nested inside a
    generated/inline document (reflector, decompose) is invisible to the
    up-front gate. The run-time check closes that gap: every `use` effect,
    an inline child's own nested ones included, goes through the same
    `_limits_of_child` as it loads.
    """
    folder = tmp_path / "lib"
    _write_yaml(
        folder / "helper.yml",
        {"effects": [{"type": "tool", "name": "t", "provider": "shell"}]},
    )
    inline_yaml = yaml.safe_dump(
        {"effects": [{"type": "use", "name": "inner", "ref": "helper"}]}
    )
    outer = UseDefinition(name="outer", inline=inline_yaml, validate=False)
    runtime = UseRuntime(
        outer, adapter=None, model=None, runtime_config=_folder_runtime(folder)
    )
    store = Store(state={})

    with pytest.raises(RuntimeError, match=r"needs capabilities.*shell"):
        runtime.execute(store=store, ctx=store.state)


def test_a_ref_reached_only_through_an_inline_child_runs_once_pre_consented(
    tmp_path: Path,
) -> None:
    folder = tmp_path / "lib"
    helper = _write_yaml(
        folder / "helper.yml",
        {"effects": [{"type": "tool", "name": "t", "provider": "uuid"}]},
    )
    record_consent(
        document_digest(helper.read_bytes()), frozenset(), store_path=trust_store_path()
    )
    inline_yaml = yaml.safe_dump(
        {"effects": [{"type": "use", "name": "inner", "ref": "helper"}]}
    )
    outer = UseDefinition(name="outer", inline=inline_yaml, validate=False)
    runtime = UseRuntime(
        outer, adapter=None, model=None, runtime_config=_folder_runtime(folder)
    )
    store = Store(state={})

    runtime.execute(store=store, ctx=store.state)

    assert store.state["outer"]["meta"]["error"] is None


# ── one shared content digest across cof trust and the run-time check (#396) ─


def test_a_ref_child_with_a_prompt_file_runs_once_trusted_by_its_shared_digest(
    tmp_path: Path,
) -> None:
    """`cof trust`/the pre-run gate (`cli.document_consent`) and the run-time
    check (`UseRuntime._limits_of_child`) must hash a `ref:` child
    identically — both now go through `core.prompt_compose.document_content_digest`
    — or a child that uses a prompt file and needs a gated capability can
    never run: whichever surface is consulted last finds nothing under its
    own, differently-computed digest (issue #396).
    """
    folder = tmp_path / "lib"
    helper_path = _write_yaml(
        folder / "helper.yml",
        {
            "prompts": {"brief": {"file": "brief.md"}},
            "effects": [
                {"type": "yield", "name": "y", "template": "{{> brief}}"},
                {"type": "tool", "name": "t", "provider": "shell", "params": {"command": "echo", "args": ["hi"]}},
            ],
        },
    )
    (folder / "brief.md").write_text("Say hi.", encoding="utf-8")

    helper_orch = load_orchestration_file(helper_path)
    digest = document_content_digest(helper_path, helper_orch)
    record_consent(digest, frozenset({"shell"}), store_path=trust_store_path())

    outer = UseDefinition(name="outer", ref="helper")
    runtime = UseRuntime(
        outer, adapter=None, model=None, runtime_config=_folder_runtime(folder)
    )
    store = Store(state={})

    runtime.execute(store=store, ctx=store.state)

    assert store.state["outer"]["meta"]["error"] is None
    assert store.state["outer"]["y"]["value"] == "Say hi."


def test_editing_only_the_prompt_file_asks_for_consent_again(tmp_path: Path) -> None:
    """Consent is per content hash (#396): a ``ref:`` child trusted before a
    referenced prompt file changed must ask again, exactly as an edit to the
    orchestration YAML itself already does.
    """
    folder = tmp_path / "lib"
    helper_path = _write_yaml(
        folder / "helper.yml",
        {
            "prompts": {"brief": {"file": "brief.md"}},
            "effects": [{"type": "tool", "name": "t", "provider": "shell", "params": {"command": "echo", "args": ["hi"]}}],
        },
    )
    brief_path = folder / "brief.md"
    brief_path.write_text("Say hi.", encoding="utf-8")

    helper_orch = load_orchestration_file(helper_path)
    digest = document_content_digest(helper_path, helper_orch)
    record_consent(digest, frozenset({"shell"}), store_path=trust_store_path())

    # The prompt file changes; the orchestration YAML does not.
    brief_path.write_text("Say hi, differently.", encoding="utf-8")

    outer = UseDefinition(name="outer", ref="helper")
    runtime = UseRuntime(
        outer, adapter=None, model=None, runtime_config=_folder_runtime(folder)
    )
    store = Store(state={})

    with pytest.raises(RuntimeError, match=r"needs capabilities.*shell"):
        runtime.execute(store=store, ctx=store.state)
