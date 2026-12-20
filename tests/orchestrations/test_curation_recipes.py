"""Tests for curation/recipes/*.yml — each recipe says what it does and runs as written.

The run tests run the bundled document the way a host runs it (one whole run
through the runtime shim) with a model that answers by what the prompt asks,
and read what each step was sent and wrote off the run's state.
"""

from __future__ import annotations

import json
import threading
from collections.abc import Iterator
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

import pytest
import yaml

from circuitry.adapters.base import GenerateResult
from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import RunRequest, RunResult, run
from circuitry.plugins import factory
from circuitry.plugins.base import ToolResult

RECIPES_DIR = Path("src/circuitry/curation/recipes").resolve()
RECIPE_PATHS = sorted(RECIPES_DIR.glob("*.yml"))


class PromptKeyedModel:
    """Answers each call with the reply of the first key its prompt contains,
    and keeps every prompt it was sent."""

    name = "keyed"

    def __init__(self, replies: list[tuple[str, str]]) -> None:
        self.replies = replies
        self.prompts: list[str] = []

    def generate(
        self, *, model: str, prompt: str, timeout_seconds: int = 120
    ) -> GenerateResult:
        self.prompts.append(prompt)
        for key, reply in self.replies:
            if key in prompt:
                return GenerateResult(text=reply, raw={"model": model})
        raise AssertionError(f"no reply for prompt: {prompt[:200]!r}")


def _load(path: Path) -> dict[str, Any]:
    return yaml.safe_load(path.read_text(encoding="utf-8"))


def _run(
    path: Path, inputs: dict[str, Any], model: PromptKeyedModel, *, by_path: bool = False
) -> RunResult:
    """Run *path* as ``cof run <library name>`` does (a limited document), or
    with *by_path* as ``cof run <file>`` does."""
    return run(
        RunRequest(
            orchestration_path=path,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            initial_state=inputs,
            adapter=model,
            config=CircuitryConfig(default_adapter="keyed", default_model="test"),
            skip_preflight=True,
            trust_document=by_path,
        )
    )


def _at(state: dict[str, Any], path: str) -> Any:
    node: Any = state
    for part in path.split("."):
        node = node[part]
    return node


def _interface_outputs(path: Path, state: dict[str, Any]) -> dict[str, Any]:
    outputs = _load(path)["interface"]["outputs"]
    return {key: _at(state, spec["path"]) for key, spec in outputs.items()}


@pytest.mark.parametrize("path", RECIPE_PATHS, ids=lambda p: p.stem)
def test_recipe_carries_a_name_and_a_description(path: Path) -> None:
    document = _load(path)
    assert isinstance(document.get("name"), str) and document["name"].strip()
    assert isinstance(document.get("description"), str) and document["description"].strip()


# ── research_brief [REDACTED]

RESEARCH_BRIEF = RECIPES_DIR / "research_brief.yml"


def _research_model() -> PromptKeyedModel:
    return PromptKeyedModel(
        [
            ("subtasks", '["When are tides highest?", "What causes them?"]'),
            ('"score"', '{"score": 8, "issues": [], "strengths": ["Clear"]}'),
            ("Synthesise", "The brief."),
            ("Sub-question:", "An answer."),
        ]
    )


class _Pages(BaseHTTPRequestHandler):
    """Serves ``page at <path>``; ``/flaky`` answers 203 the first time and
    ``/missing`` always answers 404."""

    flaky_seen = False

    def do_GET(self) -> None:
        status = 200
        if self.path == "/flaky" and not type(self).flaky_seen:
            type(self).flaky_seen = True
            status = 203
        elif self.path == "/missing":
            status = 404
        body = f"page at {self.path}".encode()
        self.send_response(status)
        self.send_header("Content-Type", "text/plain")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, format: str, *args: Any) -> None:
        pass


@pytest.fixture
def pages() -> Iterator[str]:
    _Pages.flaky_seen = False
    server = ThreadingHTTPServer(("127.0.0.1", 0), _Pages)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{server.server_address[1]}"
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=10)


def test_research_brief_without_sources_answers_from_the_model_and_says_so() -> None:
    model = _research_model()

    result = _run(RESEARCH_BRIEF, {"topic": "Tides"}, model)

    assert result.ok, result.error
    prime = result.state["prime"]
    assert prime["grounded"]["value"] is False
    assert prime["fetch"]["collected"]["value"] == []
    answers = [p for p in model.prompts if "Sub-question:" in p]
    assert len(answers) == 2
    for prompt in answers:
        assert "No source pages are available: answer from your own knowledge" in prompt
        assert "Sources:" not in prompt
    brief = prime["brief"]["meta"]["prompt_sent"]
    assert "addressed to: informed general reader." in brief
    assert (
        "No source pages were available; this brief comes from the model's own knowledge."
        in brief
    )
    assert _interface_outputs(RESEARCH_BRIEF, result.state) == {
        "brief": "The brief.",
        "review": {"score": 8, "issues": [], "strengths": ["Clear"]},
    }


def test_research_brief_grounds_every_answer_in_the_fetched_sources(pages: str) -> None:
    model = _research_model()
    sources = [f"{pages}/a", f"{pages}/b"]

    result = _run(RESEARCH_BRIEF, {"topic": "Tides", "sources": sources}, model)

    assert result.ok, result.error
    assert result.state["prime"]["grounded"]["value"] is True
    answers = [p for p in model.prompts if "Sub-question:" in p]
    assert len(answers) == 2
    for prompt in answers:
        assert "Use only the sources below. After each claim, cite the URL" in prompt
        assert "No source pages" not in prompt
        for url in sources:
            path = url.removeprefix(pages)
            assert f"Source: {url}\npage at {path}" in prompt
    brief = result.state["prime"]["brief"]["meta"]["prompt_sent"]
    assert "Keep every [URL] citation the answers give" in brief
    assert "No source pages" not in brief


def test_research_brief_fetches_a_source_again_when_it_does_not_answer_200(
    pages: str,
) -> None:
    result = _run(
        RESEARCH_BRIEF, {"topic": "Tides", "sources": [f"{pages}/flaky"]}, _research_model()
    )

    assert result.ok, result.error
    page = result.state["prime"]["fetch"]["iter_0"]["page"]
    assert page["meta"]["retries_used"] == 1
    assert page["meta"]["expect"]["result"] is True
    assert page["value"] == "page at /flaky"


def test_research_brief_fetches_a_url_with_a_query_string_as_written(pages: str) -> None:
    model = _research_model()
    url = f"{pages}/search?q=tides&lang=en"

    result = _run(RESEARCH_BRIEF, {"topic": "Tides", "sources": [url]}, model)

    assert result.ok, result.error
    assert result.state["prime"]["fetch"]["iter_0"]["page"]["value"] == (
        "page at /search?q=tides&lang=en"
    )
    answers = [p for p in model.prompts if "Sub-question:" in p]
    assert answers
    for prompt in answers:
        assert f"Source: {url}\npage at /search?q=tides&lang=en" in prompt


def test_research_brief_skips_a_source_that_cannot_be_fetched(pages: str) -> None:
    model = _research_model()
    sources = [f"{pages}/missing", f"{pages}/a"]

    result = _run(RESEARCH_BRIEF, {"topic": "Tides", "sources": sources}, model)

    assert result.ok, result.error
    fetch = result.state["prime"]["fetch"]
    assert fetch["collected"]["value"] == [f"Source: {pages}/a\npage at /a\n"]
    assert fetch["meta"]["failed_passes"] == [0]
    assert result.state["prime"]["grounded"]["value"] is True
    answers = [p for p in model.prompts if "Sub-question:" in p]
    assert len(answers) == 2
    for prompt in answers:
        assert "Use only the sources below." in prompt
        assert f"Source: {pages}/a\npage at /a" in prompt
        assert "/missing" not in prompt


def test_research_brief_answers_from_the_model_when_no_source_can_be_fetched(
    pages: str,
) -> None:
    model = _research_model()

    result = _run(
        RESEARCH_BRIEF, {"topic": "Tides", "sources": [f"{pages}/missing"]}, model
    )

    assert result.ok, result.error
    assert result.state["prime"]["fetch"]["collected"]["value"] == []
    assert result.state["prime"]["grounded"]["value"] is False
    answers = [p for p in model.prompts if "Sub-question:" in p]
    assert len(answers) == 2
    for prompt in answers:
        assert "No source pages are available: answer from your own knowledge" in prompt
        assert "Sources:" not in prompt


# ── code_review [REDACTED]

CODE_REVIEW = RECIPES_DIR / "code_review.yml"


def test_code_review_counts_the_diffs_lines_without_the_model_and_sends_the_counts() -> None:
    diff = (
        "--- a/x.py\n+++ b/x.py\n@@ -1,2 +1,3 @@\n"
        "-a = 1\n+a = 2\n+b = 3\n c = 4\n+d = 5\n"
        "--- a/y.py\n+++ b/y.py\n@@ -1,2 +1 @@\n-e = 6\n-f = 7\n"
    )
    model = PromptKeyedModel([("senior engineer", "[]")])

    result = _run(CODE_REVIEW, {"diff": diff}, model)

    assert result.ok, result.error
    assert result.state["prime"]["line_counts"]["value"] == {"added": 3, "removed": 3}
    assert len(model.prompts) == 1
    assert "The diff adds 3 lines and removes 3 lines." in model.prompts[0]


@pytest.mark.parametrize(
    ("diff", "added", "removed"),
    [
        # `diff -u` headers carry a timestamp, not an a/ or b/ prefix.
        (
            (
                "--- old.txt\t2026-12-19 10:00:00\n+++ new.txt\t2026-12-19 10:01:00\n"
                "@@ -1,2 +1,2 @@\n-a\n-b\n+c\n+d\n"
            ),
            2,
            2,
        ),
        # An added line `++i;` reads `+++i;`; a removed `-- note` reads `--- note`.
        (
            "--- a/f.c\n+++ b/f.c\n@@ -1,3 +1,3 @@\n-int a;\n+int b;\n+++i;\n--- note\n ctx\n",
            2,
            2,
        ),
        # A new file: its `---` header is /dev/null.
        ("--- /dev/null\n+++ b/new.c\n@@ -0,0 +1,2 @@\n+one\n+two\n", 2, 0),
    ],
    ids=["diff-u-headers", "lines-that-start-like-headers", "new-file"],
)
def test_code_review_counts_only_the_changed_lines_not_the_file_headers(
    diff: str, added: int, removed: int
) -> None:
    model = PromptKeyedModel([("senior engineer", "[]")])

    result = _run(CODE_REVIEW, {"diff": diff}, model)

    assert result.ok, result.error
    assert result.state["prime"]["line_counts"]["value"] == {"added": added, "removed": removed}


def test_code_review_is_one_model_call_that_reads_the_diff() -> None:
    diff = "--- a/x.py\n+++ b/x.py\n@@ -1 +1 @@\n-a = 1\n+a = 2\n"
    issue = {
        "severity": "minor",
        "line": 1,
        "category": "style",
        "message": "Name the constant.",
        "suggestion": "",
    }
    model = PromptKeyedModel([("senior engineer", json.dumps([issue]))])

    result = _run(CODE_REVIEW, {"diff": diff}, model)

    assert result.ok, result.error
    assert len(model.prompts) == 1
    assert diff.strip() in model.prompts[0]
    assert _interface_outputs(CODE_REVIEW, result.state) == {"issues": [issue]}


# ── meeting_notes [REDACTED]

MEETING_NOTES = RECIPES_DIR / "meeting_notes.yml"


def test_meeting_notes_fills_every_interface_output_from_two_model_calls() -> None:
    notes = {
        "attendees": ["Ann", "Bob"],
        "decisions": [{"topic": "Launch", "outcome": "Ship Friday"}],
        "action_items": [{"owner": "Bob", "task": "Tag the release", "due": "Friday"}],
    }
    model = PromptKeyedModel(
        [("extract three arrays", json.dumps(notes)), ("words or fewer", "They ship Friday.")]
    )

    result = _run(
        MEETING_NOTES, {"transcript": "Ann: we ship Friday. Bob: I'll tag it."}, model
    )

    assert result.ok, result.error
    assert len(model.prompts) == 2
    assert _interface_outputs(MEETING_NOTES, result.state) == {
        "summary": "They ship Friday.",
        **notes,
    }


# ── comic_strip [REDACTED]

COMIC_STRIP = RECIPES_DIR / "comic_strip.yml"

_CHARACTERS = [
    {"name": "Mia", "description": "d", "anchor": "Mia anchor"},
    {"name": "Rex", "description": "d", "anchor": "Rex anchor"},
]


def _comic_model(panel_count: int, leads: list[str]) -> PromptKeyedModel:
    concept = {
        "title": "Gravity Cat",
        "genre": "dark comedy",
        "panel_count": panel_count,
        "setting": "a kitchen",
        "tone": "deadpan",
        "art_style": "crude webcomic",
    }
    roles = ["setup", "escalation", "twist", "punchline"][-panel_count:]
    scenes = [
        {"index": i, "role": roles[i], "character": lead, "scene": "s", "dialogue": "Hi."}
        for i, lead in enumerate(leads)
    ]
    image_prompts = [
        {"index": i, "image_prompt_characters": f"chars {i}", "image_prompt_backdrop": f"bg {i}"}
        for i in range(panel_count)
    ]
    drawtext = {
        "text": "Hi",
        "fontcolor": "black",
        "boxcolor": "white@0.92",
        "y": "10",
        "fontsize": 24,
        "box": 1,
        "boxborderw": 10,
    }
    overlays = [
        {**prompt, "character": lead, "drawtext": drawtext}
        for prompt, lead in zip(image_prompts, leads, strict=True)
    ]
    return PromptKeyedModel(
        [
            ("planning a short comic strip", json.dumps(concept)),
            ("character designer", json.dumps({"characters": _CHARACTERS})),
            ("Write the scenes", json.dumps({"panels": scenes})),
            ("art director", json.dumps({"panels": image_prompts})),
            ("text overlays", json.dumps({"panels": overlays})),
            ("words or fewer", "A cat meets gravity."),
        ]
    )


class FakeComfyUI:
    """Writes an empty image into ``image_dir`` and returns its path."""

    name = "comfyui"

    def __init__(self, calls: list[dict[str, Any]]) -> None:
        self.calls = calls

    def execute(self, *, params: dict[str, Any], timeout_seconds: int = 300) -> ToolResult:
        self.calls.append(params)
        image_dir = Path(params["image_dir"])
        image_dir.mkdir(parents=True, exist_ok=True)
        image = image_dir / f"render_{len(self.calls)}.png"
        image.write_bytes(b"")
        return ToolResult(value=str(image), raw={})


class FakeFfmpeg:
    """Writes an empty ``output`` file and returns its path; fails instead
    when ``fail`` is set."""

    name = "ffmpeg"

    def __init__(self, calls: list[dict[str, Any]], *, fail: bool = False) -> None:
        self.calls = calls
        self.fail = fail

    def execute(self, *, params: dict[str, Any], timeout_seconds: int = 300) -> ToolResult:
        self.calls.append(params)
        if self.fail:
            raise RuntimeError("ffmpeg failed")
        Path(params["output"]).write_bytes(b"")
        return ToolResult(value=params["output"], raw={})


def _run_comic(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
    panel_count: int,
    leads: list[str],
    *,
    ffmpeg_fails: bool = False,
) -> tuple[RunResult, list[dict[str, Any]], list[dict[str, Any]], Path]:
    comfy_calls: list[dict[str, Any]] = []
    ffmpeg_calls: list[dict[str, Any]] = []
    real_build_plugin = factory.build_plugin

    def build_plugin(*, plugin_name: str, **kwargs: Any) -> Any:
        if plugin_name == "comfyui":
            return FakeComfyUI(comfy_calls)
        if plugin_name == "ffmpeg":
            return FakeFfmpeg(ffmpeg_calls, fail=ffmpeg_fails)
        return real_build_plugin(plugin_name=plugin_name, **kwargs)

    monkeypatch.setattr(factory, "build_plugin", build_plugin)
    monkeypatch.chdir(tmp_path)
    # Its manifest example ejects it and runs the copy by path: a bundled
    # document is a limited one, which may not save ComfyUI's output.
    ejected = tmp_path / "comic_strip.yml"
    ejected.write_text(COMIC_STRIP.read_text(encoding="utf-8"), encoding="utf-8")
    result = _run(ejected, {}, _comic_model(panel_count, leads), by_path=True)
    (out_dir,) = (tmp_path / "output" / "comics").iterdir()
    return result, comfy_calls, ffmpeg_calls, out_dir


def test_comic_strip_defaults_its_genre_and_draws_text_in_ffmpegs_default_font(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    result, _, ffmpeg_calls, _ = _run_comic(monkeypatch, tmp_path, 2, ["Mia", "Rex"])

    assert result.ok, result.error
    concept = result.state["prime"]["write_concept"]["meta"]["prompt_sent"]
    assert "\nGenre: dark comedy\n" in concept
    drawtexts = [call["vf_drawtext"] for call in ffmpeg_calls if "vf_drawtext" in call]
    assert len(drawtexts) >= 2
    for drawtext in drawtexts:
        assert "fontfile" not in drawtext


@pytest.mark.parametrize(("panel_count", "width"), [(2, 896), (3, 768), (4, 640)])
def test_comic_strip_sizes_its_panels_with_the_cel_tool(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, panel_count: int, width: int
) -> None:
    leads = (["Mia", "Rex"] * 2)[:panel_count]

    result, comfy_calls, _, _ = _run_comic(monkeypatch, tmp_path, panel_count, leads)

    assert result.ok, result.error
    assert result.state["prime"]["resolve_dimensions"]["value"] == {"width": width, "height": 768}
    panel_renders = [call for call in comfy_calls if call["image_dir"].endswith("/work")]
    assert len(panel_renders) == 2 * panel_count
    for call in panel_renders:
        assert (int(call["width"]), int(call["height"])) == (width, 768)


def test_comic_strip_renders_each_panel_from_its_own_characters_sheet(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    result, comfy_calls, _, out_dir = _run_comic(
        monkeypatch, tmp_path, 3, ["Rex", "Mia", "Nobody"]
    )

    assert result.ok, result.error
    sheets = {
        sheet["name"]: sheet["image"]
        for sheet in result.state["prime"]["gen_characters"]["collected"]["value"]
    }
    assert set(sheets) == {"Mia", "Rex"}
    references = [call["reference_image"] for call in comfy_calls if "reference_image" in call]
    # A lead whose name matches no character falls back to the first one's sheet.
    assert references == [sheets["Rex"], sheets["Mia"], sheets["Mia"]]
    assert (out_dir / "strip.png").exists()


@pytest.mark.parametrize("ffmpeg_fails", [False, True], ids=["finished", "failed"])
def test_comic_strip_removes_its_work_directory_when_the_run_ends(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, ffmpeg_fails: bool
) -> None:
    result, comfy_calls, ffmpeg_calls, out_dir = _run_comic(
        monkeypatch, tmp_path, 2, ["Mia", "Rex"], ffmpeg_fails=ffmpeg_fails
    )

    assert result.ok is not ffmpeg_fails, result.error
    assert any("/work" in call["image_dir"] for call in comfy_calls)
    assert any("/work/" in call["output"] for call in ffmpeg_calls)
    assert not (out_dir / "work").exists()
    assert result.state["prime"]["remove_work"]["value"] is True
