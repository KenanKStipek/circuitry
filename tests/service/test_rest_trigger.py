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


def _trigger(root: Path, **payload: object) -> RestResponse:
    svc = RestTriggerService(
        allow_unauthenticated=True, orchestration_root=root, config=CircuitryConfig()
    )
    return svc.handle_http_request(
        method="POST", path="/v1/triggers/run", headers={}, body=json.dumps(payload)
    )


_INTERFACE = """interface:
  outputs:
    greeting: prime.greet.value
    missing: prime.nothing.value"""


def test_rest_trigger_answers_with_the_interface_outputs_and_the_run_id(tmp_path: Path) -> None:
    """The declared outputs and nothing else of the state (#1112)."""
    _write_shell_document(tmp_path / "doc.yml", interface=_INTERFACE)

    response = _trigger(
        tmp_path,
        orchestration_path="doc.yml",
        state={"runtime": {"last_run": {"run_id": "the caller's"}}},
    )

    assert response.status_code == 200, response.body
    assert response.body["outputs"] == {"greeting": "hello\n", "missing": None}
    assert set(response.body) == {"request_id", "ok", "status", "run_id", "outputs", "runtime"}
    uuid.UUID(response.body["run_id"])  # The run's own, not the caller's.


def test_rest_trigger_has_no_outputs_without_an_interface(tmp_path: Path) -> None:
    _write_shell_document(tmp_path / "doc.yml")

    response = _trigger(tmp_path, orchestration_path="doc.yml")

    assert response.status_code == 200, response.body
    assert "outputs" not in response.body
    assert response.body["run_id"]
    assert [entry.name for entry in tmp_path.iterdir()] == ["doc.yml"]


def test_rest_trigger_answers_a_failed_run_with_its_id_and_no_outputs(tmp_path: Path) -> None:
    _write_shell_document(tmp_path / "doc.yml", interface=_INTERFACE, command="'false'")

    response = _trigger(tmp_path, orchestration_path="doc.yml")

    assert response.status_code == 500
    assert "outputs" not in response.body
    uuid.UUID(response.body["run_id"])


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


def test_rest_trigger_keeps_a_failed_run_whatever_the_caller_says(tmp_path: Path) -> None:
    """`load_failed` is what the run itself notes when it can't read the backend,
    and then it saves nothing there."""
    _write_shell_document(
        tmp_path / "doc.yml",
        interface="interface:\n  inputs:\n    who: {type: string, required: true}",
    )
    kept = tmp_path / "kept.jsonl"
    persistence = {"enabled": True, "backend": "jsonl-file", "path": str(kept)}
    svc = RestTriggerService(
        allow_unauthenticated=True,
        orchestration_root=tmp_path,
        config=CircuitryConfig(runtime={"persistence": persistence}),
    )
    state = {"runtime": {"persistence": {"status": "load_failed"}}}

    response = svc.handle_http_request(
        method="POST",
        path="/v1/triggers/run",
        headers={},
        body=json.dumps({"orchestration_path": "doc.yml", "state": state}),
    )

    assert response.status_code == 500
    assert [json.loads(line)["ok"] for line in kept.read_text().splitlines()] == [False]


@pytest.mark.parametrize(
    "out_path", ["out.json", "runs/out.json", "doc.yml", "../out.json", ".", "", None, 1, {}]
)
def test_rest_trigger_refuses_any_out_path_before_the_run(
    tmp_path: Path, out_path: object
) -> None:
    """A caller names a document, and no file that is written: the state of a run
    has the caller's own keys, so it could be a document of theirs (#1112)."""
    root = tmp_path / "docs"
    root.mkdir()
    ran = tmp_path / "ran"
    (root / "doc.yml").write_text(
        f"""effects:
  - type: tool
    name: ran
    provider: shell
    params: {{command: touch, allowed_commands: [touch], args: [{json.dumps(str(ran))}]}}
""",
        encoding="utf-8",
    )
    before = {path: path.is_file() and path.read_bytes() for path in tmp_path.rglob("*")}
    state = {"input": {}, "effects": [{"type": "yield", "name": "mine", "template": "ran"}]}

    refused = _trigger(root, orchestration_path="doc.yml", out_path=out_path, state=state)

    assert refused.status_code == 400
    assert refused.body["error"] == (
        "Field 'out_path' isn't supported: the answer has the run's outputs, and the "
        "service's owner can keep every run with 'runtime.persistence'."
    )
    assert {p: p.is_file() and p.read_bytes() for p in tmp_path.rglob("*")} == before
    assert _trigger(root, orchestration_path="doc.yml", state=state).status_code == 200
    assert ran.exists()


@pytest.mark.parametrize("name", ["a" * 300, "a/" * 3000], ids=["name", "path"])
def test_rest_trigger_takes_a_name_that_is_too_long_for_no_document(
    tmp_path: Path, name: str
) -> None:
    response = _trigger(tmp_path, orchestration_path=name)

    assert response.status_code == 400
    assert "does not exist" in response.body["error"]


@pytest.mark.parametrize("runtime", ["x", None, [], 3])
@pytest.mark.parametrize("rest", [{}, {"input": {}}], ids=["bare", "with input"])
def test_rest_trigger_refuses_a_runtime_that_is_no_object(
    tmp_path: Path, runtime: object, rest: dict[str, object]
) -> None:
    _write_shell_document(tmp_path / "doc.yml")

    response = _trigger(
        tmp_path, orchestration_path="doc.yml", state={**rest, "runtime": runtime}
    )

    assert response.status_code == 400
    assert response.body["error"] == (
        "Field 'state.runtime' must be a JSON object when provided."
    )


@pytest.mark.parametrize(
    "body",
    [b"\xff\xfe{}", '{"state": ' + "9" * 5000 + "}", '{"state": ' + "[" * 200_000],
    ids=["not UTF-8", "too many digits", "too deep"],
)
def test_rest_trigger_refuses_a_body_that_python_cannot_read(
    tmp_path: Path, body: bytes | str
) -> None:
    svc = RestTriggerService(allow_unauthenticated=True, orchestration_root=tmp_path)

    response = svc.handle_http_request(
        method="POST", path="/v1/triggers/run", headers={}, body=body
    )

    assert response.status_code == 400


def test_rest_trigger_answers_when_a_state_is_too_deep_for_the_run(tmp_path: Path) -> None:
    """Python reads it as JSON, and then can't copy it."""
    _write_shell_document(tmp_path / "doc.yml")
    svc = RestTriggerService(
        allow_unauthenticated=True, orchestration_root=tmp_path, config=CircuitryConfig()
    )
    for depth in (500, 1000, 1500, 2000, 3000):
        body = '{"orchestration_path": "doc.yml", "state": {"x": ' + "[" * depth + "]" * depth
        response = svc.handle_http_request(
            method="POST", path="/v1/triggers/run", headers={}, body=body + "}}"
        )
        assert response.status_code in (200, 400, 500), depth
        assert response.body["ok"] or response.body["error"], depth
