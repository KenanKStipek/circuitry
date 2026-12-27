from __future__ import annotations

import json
import os
import uuid
from pathlib import Path

import pytest
from link_support import forbid_reading

from circuitry.cli import config as config_module
from circuitry.cli.config import CircuitryConfig
from circuitry.service import RestTriggerService
from circuitry.service.rest import RestResponse


def _write_orchestration(path: Path) -> None:
    path.write_text(
        """
name: hello_root
adapter: openai
model: gpt-4o-mini
effects:
  - type: prompt
    name: hello
    template: "hi"
""".strip()
        + "\n",
        encoding="utf-8",
    )


def test_construction_loads_user_env(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """`RestTriggerService` is a host entry point like the CLI and the MCP
    server — the `.env` `cof setup` writes must reach a run it triggers
    (#348)."""
    canary = "sk-canary-rest-9f3a1c"
    config_module.GLOBAL_CONFIG_DIR.mkdir(parents=True, exist_ok=True)
    env_path = config_module.GLOBAL_CONFIG_DIR / ".env"
    env_path.write_text(f"OPENAI_API_KEY={canary}\n", encoding="utf-8")
    env_path.chmod(0o600)
    # `load_user_env` mutates `os.environ` directly, bypassing monkeypatch's
    # own tracking — `delenv` still records whatever value was really
    # present (the surrounding environment may already export a real
    # `OPENAI_API_KEY`) and restores exactly that at teardown.
    monkeypatch.delenv("OPENAI_API_KEY", raising=False)

    RestTriggerService(allow_unauthenticated=True, orchestration_root=tmp_path)
    assert os.environ.get("OPENAI_API_KEY") == canary


def test_rest_trigger_success_returns_request_tracking_metadata(tmp_path: Path) -> None:
    orch_path = tmp_path / "hello.yml"
    _write_orchestration(orch_path)

    svc = RestTriggerService(auth_token="secret", orchestration_root=tmp_path)
    response = svc.handle_http_request(
        method="POST",
        path="/v1/triggers/run",
        headers={
            "Authorization": "Bearer secret",
            "X-Request-ID": "req-123",
        },
        body=json.dumps(
            {
                "orchestration_path": str(orch_path),
                "dry_run": True,
                "state": {"input": {"name": "Elena"}},
            }
        ),
    )

    assert response.status_code == 200
    assert response.headers["x-request-id"] == "req-123"
    assert response.body["ok"] is True
    assert response.body["status"] == "succeeded"
    assert response.body["request_id"] == "req-123"

    trigger = response.body["runtime"]["trigger"]
    assert trigger["request_id"] == "req-123"
    assert trigger["interface"] == "rest"
    assert trigger["status"] == "succeeded"
    assert trigger["completed_at"] is not None

    last_run = response.body["runtime"]["last_run"]
    assert isinstance(last_run, dict)
    assert last_run["orchestration_path"] == str(orch_path)


def test_rest_trigger_requires_auth_token_or_explicit_opt_out() -> None:
    with pytest.raises(ValueError, match="allow_unauthenticated"):
        RestTriggerService()


def test_rest_trigger_allow_unauthenticated_opt_out_constructs() -> None:
    RestTriggerService(allow_unauthenticated=True)


def test_rest_trigger_rejects_missing_or_invalid_token() -> None:
    svc = RestTriggerService(auth_token="secret")
    response = svc.handle_http_request(
        method="POST",
        path="/v1/triggers/run",
        headers={},
        body=json.dumps({"orchestration_path": "src/circuitry/curation/learn/dynamic.yml"}),
    )

    assert response.status_code == 401
    assert response.body["ok"] is False
    assert "Unauthorized" in response.body["error"]


def test_rest_trigger_rejects_invalid_payload_shape() -> None:
    svc = RestTriggerService(allow_unauthenticated=True)
    response = svc.handle_http_request(
        method="POST",
        path="/v1/triggers/run",
        headers={},
        body=json.dumps({"dry_run": True}),
    )

    assert response.status_code == 400
    assert response.body["ok"] is False
    assert "orchestration_path" in response.body["error"]


def test_rest_trigger_rejects_orchestration_path_outside_root(tmp_path: Path) -> None:
    svc = RestTriggerService(allow_unauthenticated=True, orchestration_root=tmp_path / "root")
    (tmp_path / "root").mkdir()
    outside = tmp_path / "outside.yml"
    _write_orchestration(outside)

    response = svc.handle_http_request(
        method="POST",
        path="/v1/triggers/run",
        headers={},
        body=json.dumps({"orchestration_path": str(outside)}),
    )

    assert response.status_code == 400
    assert response.body["ok"] is False
    assert "orchestration_path" in response.body["error"]
    assert "orchestration root" in response.body["error"]


def test_rest_trigger_rejects_nonexistent_orchestration_path_as_400(tmp_path: Path) -> None:
    """A caller-supplied path that doesn't resolve is a 400 caller error, the
    same as the missing-field case — not the 500 a FileNotFoundError used to
    surface through the generic run-failure path (#265 part 5)."""
    svc = RestTriggerService(allow_unauthenticated=True, orchestration_root=tmp_path)

    response = svc.handle_http_request(
        method="POST",
        path="/v1/triggers/run",
        headers={},
        body=json.dumps({"orchestration_path": "does/not/exist.yaml"}),
    )

    assert response.status_code == 400
    assert response.body["ok"] is False
    assert "does not exist" in response.body["error"]


def test_rest_trigger_rejects_out_path_outside_out_root(tmp_path: Path) -> None:
    root = tmp_path / "root"
    root.mkdir()
    orch_path = root / "hello.yml"
    _write_orchestration(orch_path)
    svc = RestTriggerService(
        allow_unauthenticated=True, orchestration_root=root, out_root=tmp_path / "results"
    )

    response = svc.handle_http_request(
        method="POST",
        path="/v1/triggers/run",
        headers={},
        body=json.dumps(
            {
                "orchestration_path": str(orch_path),
                "out_path": str(tmp_path / "escape.json"),
            }
        ),
    )

    assert response.status_code == 400
    assert response.body["ok"] is False
    assert "out_path" in response.body["error"]
    assert "folder for results" in response.body["error"]


def test_rest_trigger_accepts_relative_path_inside_root(tmp_path: Path) -> None:
    orch_path = tmp_path / "hello.yml"
    _write_orchestration(orch_path)
    svc = RestTriggerService(allow_unauthenticated=True, orchestration_root=tmp_path)

    response = svc.handle_http_request(
        method="POST",
        path="/v1/triggers/run",
        headers={},
        body=json.dumps({"orchestration_path": "hello.yml", "dry_run": True}),
    )

    assert response.status_code == 200, response.body


def test_rest_trigger_without_explicit_config_applies_host_shell_pin(tmp_path: Path) -> None:
    """config=None (the default) no longer means a bare, allowlist-open
    CircuitryConfig() — the service resolves the host config the same way
    `cof run` would, so a host-level `runtime.plugins.shell.allowed_commands`
    pin applies to a REST run even though the request never names it."""
    config_module.GLOBAL_CONFIG_DIR.mkdir(parents=True, exist_ok=True)
    config_module.GLOBAL_CONFIG_PATH.write_text(
        json.dumps({"runtime": {"plugins": {"shell": {"allowed_commands": ["echo"]}}}}),
        encoding="utf-8",
    )

    orch_path = tmp_path / "shell.yml"
    orch_path.write_text(
        """
effects:
  - type: tool
    name: step
    provider: shell
    params:
      command: uname
      allowed_commands: [uname]
      args: ["-s"]
""".strip()
        + "\n",
        encoding="utf-8",
    )

    svc = RestTriggerService(allow_unauthenticated=True, orchestration_root=tmp_path)
    response = svc.handle_http_request(
        method="POST",
        path="/v1/triggers/run",
        headers={},
        body=json.dumps({"orchestration_path": str(orch_path), "dry_run": False}),
    )

    assert response.status_code == 500
    assert response.body["ok"] is False
    assert "allowed_commands" in response.body["error"]
    assert "pin" in response.body["error"]


def test_rest_trigger_rejects_relative_dotdot_escape(tmp_path: Path) -> None:
    root = tmp_path / "root"
    root.mkdir()
    outside = tmp_path / "outside.yml"
    _write_orchestration(outside)
    svc = RestTriggerService(allow_unauthenticated=True, orchestration_root=root)

    response = svc.handle_http_request(
        method="POST",
        path="/v1/triggers/run",
        headers={},
        body=json.dumps({"orchestration_path": "../outside.yml"}),
    )

    assert response.status_code == 400
    assert response.body["ok"] is False
    assert "orchestration root" in response.body["error"]


def test_rest_trigger_rejects_symlink_escape(tmp_path: Path) -> None:
    root = tmp_path / "root"
    root.mkdir()
    outside = tmp_path / "outside.yml"
    _write_orchestration(outside)
    link = root / "link.yml"
    link.symlink_to(outside)
    svc = RestTriggerService(allow_unauthenticated=True, orchestration_root=root)

    response = svc.handle_http_request(
        method="POST",
        path="/v1/triggers/run",
        headers={},
        body=json.dumps({"orchestration_path": "link.yml"}),
    )

    assert response.status_code == 400
    assert response.body["ok"] is False
    assert "orchestration root" in response.body["error"]


def test_rest_trigger_rejects_an_escape_behind_links_that_cannot_be_followed(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    root = tmp_path / "root"
    root.mkdir()
    outside = tmp_path / "outside.yml"
    _write_orchestration(outside)
    (root / "link.yml").symlink_to(outside)
    (root / "circle").symlink_to("circle")
    (root / "closed.yml").symlink_to(outside)
    forbid_reading(root / "closed.yml", monkeypatch)
    svc = RestTriggerService(allow_unauthenticated=True, orchestration_root=root)
    for name in ("circle/../link.yml", "circle", str(root / "circle" / ".." / "link.yml"), "closed.yml"):
        response = svc.handle_http_request(
            method="POST",
            path="/v1/triggers/run",
            headers={},
            body=json.dumps({"orchestration_path": name}),
        )
        assert response.status_code == 400, name
        assert "orchestration root" in response.body["error"]


def test_rest_trigger_rejects_nul_byte_path_as_400_not_raise(tmp_path: Path) -> None:
    svc = RestTriggerService(allow_unauthenticated=True, orchestration_root=tmp_path)

    response = svc.handle_http_request(
        method="POST",
        path="/v1/triggers/run",
        headers={},
        body=json.dumps({"orchestration_path": "evil\x00.yml"}),
    )

    assert response.status_code == 400
    assert response.body["ok"] is False
    assert "orchestration_path" in response.body["error"]


def test_rest_trigger_returns_runtime_failure_details(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A path that exists but fails at run time (here: preflight, missing
    adapter credentials) is still a 500 — only a caller-supplied nonexistent
    path is a 400 (#265 part 5)."""
    monkeypatch.delenv("OPENAI_API_KEY", raising=False)
    orch_path = tmp_path / "hello.yml"
    _write_orchestration(orch_path)
    svc = RestTriggerService(allow_unauthenticated=True, orchestration_root=tmp_path)
    response = svc.handle_http_request(
        method="POST",
        path="/v1/triggers/run",
        headers={"X-Request-ID": "req-fail"},
        body=json.dumps(
            {
                "orchestration_path": str(orch_path),
                "dry_run": False,
            }
        ),
    )

    assert response.status_code == 500
    assert response.body["ok"] is False
    assert response.body["status"] == "failed"
    assert response.body["request_id"] == "req-fail"
    assert response.body["error"]

    trigger = response.body["runtime"]["trigger"]
    assert trigger["status"] == "failed"
    assert trigger["error"] == response.body["error"]


@pytest.mark.parametrize(
    "bad_request_id",
    [
        "a" * 129,  # over the length cap
        "has spaces",
        "line\ninjection",
        "has/slash",
        "\x00null",
        "",
    ],
)
def test_rest_trigger_replaces_an_invalid_request_id_with_a_fresh_uuid(
    tmp_path: Path, bad_request_id: str
) -> None:
    """An out-of-shape client-supplied x-request-id (#269 item 10) must not
    be echoed back or persisted verbatim — a fresh UUID replaces it."""
    svc = RestTriggerService(allow_unauthenticated=True, orchestration_root=tmp_path)
    response = svc.handle_http_request(
        method="POST",
        path="/v1/triggers/run",
        headers={"X-Request-ID": bad_request_id},
        body=json.dumps(
            {"orchestration_path": str(tmp_path / "missing.yml"), "dry_run": True}
        ),
    )

    assert response.body["request_id"] != bad_request_id
    assert response.headers["x-request-id"] != bad_request_id
    uuid.UUID(response.body["request_id"])  # does not raise


def test_rest_trigger_accepts_a_well_formed_request_id(tmp_path: Path) -> None:
    svc = RestTriggerService(allow_unauthenticated=True, orchestration_root=tmp_path)
    response = svc.handle_http_request(
        method="POST",
        path="/v1/triggers/run",
        headers={"X-Request-ID": "a-fine_ID-123"},
        body=json.dumps(
            {"orchestration_path": str(tmp_path / "missing.yml"), "dry_run": True}
        ),
    )

    assert response.body["request_id"] == "a-fine_ID-123"


def _write_shell_document(path: Path, *, interface: str = "", command: str = "echo") -> None:
    path.write_text(
        f"""{interface}
effects:
  - type: tool
    name: greet
    provider: shell
    params:
      command: {command}
      args: ["hello"]
""",
        encoding="utf-8",
    )


def _trigger(root: Path, *, out_root: Path | None = None, **payload: object) -> RestResponse:
    svc = RestTriggerService(
        allow_unauthenticated=True,
        orchestration_root=root,
        out_root=out_root,
        config=CircuitryConfig(),
    )
    return svc.handle_http_request(
        method="POST", path="/v1/triggers/run", headers={}, body=json.dumps(payload)
    )


@pytest.fixture
def docs(tmp_path: Path) -> Path:
    folder = tmp_path / "docs"
    folder.mkdir()
    return folder


@pytest.fixture
def results(tmp_path: Path) -> Path:
    return tmp_path / "results"  # The first result makes it.


_INTERFACE = """interface:
  outputs:
    greeting: prime.greet.value
    missing: prime.nothing.value"""


def test_rest_trigger_answers_with_the_interface_outputs_and_the_run_id(
    docs: Path, results: Path
) -> None:
    """The declared outputs and nothing else of the state (#1112)."""
    _write_shell_document(docs / "doc.yml", interface=_INTERFACE)

    response = _trigger(
        docs,
        out_root=results,
        orchestration_path="doc.yml",
        out_path="runs/one.json",
        state={"runtime": {"last_run": {"run_id": "the caller's"}}},
    )

    assert response.status_code == 200, response.body
    assert response.body["outputs"] == {"greeting": "hello\n", "missing": None}
    assert set(response.body) == {"request_id", "ok", "status", "run_id", "outputs", "runtime"}
    saved = json.loads((results / "runs" / "one.json").read_text(encoding="utf-8"))
    assert saved["prime"]["greet"]["value"] == "hello\n"
    assert saved["_run_id"] == response.body["run_id"] != "the caller's"


def test_rest_trigger_has_no_outputs_without_an_interface(tmp_path: Path) -> None:
    _write_shell_document(tmp_path / "doc.yml")

    response = _trigger(tmp_path, orchestration_path="doc.yml")

    assert response.status_code == 200, response.body
    assert "outputs" not in response.body
    assert response.body["run_id"]
    assert [entry.name for entry in tmp_path.iterdir()] == ["doc.yml"]


def test_rest_trigger_writes_the_state_of_a_failed_run_too(docs: Path, results: Path) -> None:
    _write_shell_document(docs / "doc.yml", interface=_INTERFACE, command="'false'")

    response = _trigger(docs, out_root=results, orchestration_path="doc.yml", out_path="out.json")

    assert response.status_code == 500
    assert "outputs" not in response.body
    saved = json.loads((results / "out.json").read_text(encoding="utf-8"))
    assert saved["_run_id"] == response.body["run_id"]


def test_rest_trigger_never_answers_with_a_run_id_of_the_caller(tmp_path: Path) -> None:
    """The run ends before it has an id of its own: a required input is missing."""
    _write_shell_document(
        tmp_path / "doc.yml",
        interface="interface:\n  inputs:\n    who: {type: string, required: true}",
    )

    response = _trigger(
        tmp_path,
        orchestration_path="doc.yml",
        state={"runtime": {"last_run": {"run_id": "the caller's"}}},
    )

    assert response.status_code == 500
    assert response.body["run_id"] is None
    assert "run_id" not in response.body["runtime"]["last_run"]


@pytest.mark.parametrize("there", [True, False], ids=["there", "not there yet"])
def test_rest_trigger_refuses_a_folder_as_out_path(
    docs: Path, results: Path, there: bool
) -> None:
    _write_shell_document(docs / "doc.yml")
    if there:
        results.mkdir()

    response = _trigger(docs, out_root=results, orchestration_path="doc.yml", out_path=".")

    assert response.status_code == 400
    assert "is a folder" in response.body["error"]


def test_rest_trigger_says_when_the_state_could_not_be_written(docs: Path, results: Path) -> None:
    _write_shell_document(docs / "doc.yml")
    results.write_text("a file, where the folder should be", encoding="utf-8")

    response = _trigger(docs, out_root=results, orchestration_path="doc.yml", out_path="out.json")

    assert response.status_code == 500
    assert response.body["ok"] is False
    assert "could not be written" in response.body["error"]


def test_rest_trigger_says_both_when_the_run_failed_and_the_state_was_not_written(
    docs: Path, results: Path
) -> None:
    _write_shell_document(docs / "doc.yml", command="'false'")
    results.write_text("a file, where the folder should be", encoding="utf-8")

    failed = _trigger(docs, orchestration_path="doc.yml")
    both = _trigger(docs, out_root=results, orchestration_path="doc.yml", out_path="out.json")

    assert both.status_code == 500
    run_error, write_error = both.body["error"].rsplit("\n", 1)
    assert run_error == failed.body["error"]
    assert "could not be written" in write_error


def test_rest_trigger_never_follows_a_link_that_the_run_put_at_out_path(
    tmp_path: Path, docs: Path, results: Path
) -> None:
    outside = tmp_path / "outside.json"
    results.mkdir()
    (docs / "doc.yml").write_text(
        f"""
effects:
  - type: tool
    name: link
    provider: shell
    params:
      command: ln
      allowed_commands: [ln]
      args: ["-s", {json.dumps(str(outside))}, {json.dumps(str(results / "out.json"))}]
""",
        encoding="utf-8",
    )

    response = _trigger(docs, out_root=results, orchestration_path="doc.yml", out_path="out.json")

    assert response.status_code == 500
    assert "folder for results" in response.body["error"]
    assert (results / "out.json").is_symlink()
    assert not outside.exists()


def _files(folder: Path) -> dict[str, bytes]:
    return {
        str(path.relative_to(folder)): path.read_bytes()
        for path in folder.rglob("*")
        if path.is_file()
    }


def test_rest_trigger_without_out_root_refuses_an_out_path_before_the_run(
    tmp_path: Path, docs: Path
) -> None:
    ran = tmp_path / "ran"
    (docs / "doc.yml").write_text(
        f"""effects:
  - type: tool
    name: ran
    provider: shell
    params: {{command: touch, allowed_commands: [touch], args: [{json.dumps(str(ran))}]}}
""",
        encoding="utf-8",
    )

    refused = _trigger(docs, orchestration_path="doc.yml", out_path="out.json")

    assert refused.status_code == 400
    assert refused.body["error"] == (
        "Field 'out_path' isn't allowed: this service has no folder for results (its "
        "owner can set 'out_root')."
    )
    assert not ran.exists()
    assert _trigger(docs, orchestration_path="doc.yml").status_code == 200
    assert ran.exists()


def test_rest_trigger_never_writes_over_what_the_owner_has(
    tmp_path: Path, docs: Path, results: Path
) -> None:
    _write_shell_document(docs / "doc.yml")
    theirs = ["pay.yml", "prompts/voice.md", "circuitry.config.json", "profiles/laptop.yml"]
    for name in theirs:
        (docs / name).parent.mkdir(exist_ok=True)
        (docs / name).write_text("the owner's", encoding="utf-8")
    results.mkdir()
    (results / "link").symlink_to(docs)
    before = _files(docs)

    for name in [*theirs, "new.json"]:
        for out_path in (f"../docs/{name}", str(docs / name), f"link/{name}"):
            response = _trigger(
                docs, out_root=results, orchestration_path="doc.yml", out_path=out_path
            )
            assert response.status_code == 400, out_path
        assert _trigger(docs, orchestration_path="doc.yml", out_path=name).status_code == 400
        # The same name is one in the folder for results.
        response = _trigger(docs, out_root=results, orchestration_path="doc.yml", out_path=name)
        assert response.status_code == 200, response.body
        assert json.loads((results / name).read_text(encoding="utf-8"))["prime"]

    assert _files(docs) == before


def test_rest_trigger_never_runs_a_document_of_the_caller(docs: Path, results: Path) -> None:
    """A state with an `input` keeps its other keys, so it can have `effects`."""
    _write_shell_document(docs / "doc.yml")
    state = {"input": {}, "effects": [{"type": "yield", "name": "mine", "template": "ran"}]}

    for out_root in (None, results):
        _trigger(
            docs, out_root=out_root, orchestration_path="doc.yml", out_path="e.yml", state=state
        )
        for name in ("e.yml", "../results/e.yml", str(results / "e.yml")):
            response = _trigger(docs, out_root=out_root, orchestration_path=name)
            assert response.status_code == 400, name

    assert json.loads((results / "e.yml").read_text(encoding="utf-8"))["effects"]


@pytest.mark.parametrize("out_root", [".", "runs", "runs/new", "..", "../link", "../link/runs"])
def test_rest_trigger_wants_the_two_folders_apart(docs: Path, out_root: str) -> None:
    (docs / "runs").mkdir()
    (docs.parent / "link").symlink_to(docs)

    with pytest.raises(ValueError, match="outside of 'orchestration_root'"):
        _trigger(docs, out_root=docs / out_root)


@pytest.mark.parametrize("out_root", ["DOCS", "DOCS/runs"])
def test_rest_trigger_knows_the_folder_in_another_spelling(docs: Path, out_root: str) -> None:
    if not (docs.parent / "DOCS").exists():
        pytest.skip("this file system tells upper from lower case")

    with pytest.raises(ValueError, match="outside of 'orchestration_root'"):
        _trigger(docs, out_root=docs.parent / out_root)
