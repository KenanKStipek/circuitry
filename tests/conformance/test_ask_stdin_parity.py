"""Answers over stdin, the same on both engines (#1052).

Every run here that waits has a deadline: `Engines.ended` ends one that hangs.
"""

from __future__ import annotations

import json
import os
import select
import signal
import subprocess
import sys
import time
from collections.abc import Callable, Iterator, Sequence
from contextlib import suppress
from pathlib import Path
from typing import Any

import pytest

from .test_ask_parity import (
    ENGINES,
    GO,
    ITEMS,
    NOTES,
    OF_ANOTHER,
    SOON_NOTHING,
    WITH_DEFAULT,
    Engines,
    Files,
    X,
    ask,
    assert_same,
    deep,
    document,
    electricity_binary,  # noqa: F401  (the fixture)
    loop,
    planned,
    profiled,
    shell,
)

pytestmark = pytest.mark.skipif(os.name == "nt", reason="its programs are those of a Unix")

AGAIN = {**GO, "name": "again"}
#: A program that would take every line.
READS = shell("reads", "cat", "-")
#: One that takes a line, and leaves the rest.
TAKES_ONE = {
    "type": "tool",
    "name": "one",
    "provider": "shell",
    "params": {"command": "sh", "args": ["-c", "read x; echo got $x"], "allowed_commands": ["sh"]},
}
FORM = ask(fields={"what": {"options": ["publish", "stop"]}, "n": {"type": "integer", "default": 1}})
MIB = 1024 * 1024
ANY_TEXT = ask(question="Which?")


def goes_on(step: dict[str, Any]) -> dict[str, Any]:
    return {**step, "on_error": "continue"}


#: What a run is of, its stdin, and its options.
RUNS: dict[str, tuple[Files, bytes, Sequence[str]]] = {
    "one question": ({"doc.yml": document(GO)}, b"publish\n", ()),
    "a label in other letters": ({"doc.yml": document(GO)}, b"PUBLISH", ()),
    "a loop until the answer is publish": (
        {"doc.yml": NOTES},
        b'{"what": "change", "change": "Shorter"}\n{"what": "change", "change": "Longer"}\n{"what": "publish"}\n',
        (),
    ),
    "with what Windows adds": (
        {"doc.yml": document(ANY_TEXT, {**ANY_TEXT, "name": "again"})}, b"\xef\xbb\xbfK\xc3\xbcrzer\r\n\xe2\x82\xac\r\n", (),
    ),
    "nothing but a byte order mark": ({"doc.yml": document(SOON_NOTHING)}, b"\xef\xbb\xbf", ()),
    "a byte order mark in the second line": (
        {"doc.yml": document(ANY_TEXT, {**ANY_TEXT, "name": "again"})}, b"a\n\xef\xbb\xbfb\n", (),
    ),
    "other line breaks in a line": ({"doc.yml": document(ANY_TEXT)}, b"a\rb\x0bc\x0cd\xe2\x80\xa8e\x00f\r\r\n", ()),
    "nothing at all": ({"doc.yml": document(SOON_NOTHING)}, b"", ()),
    "an empty line": ({"doc.yml": document(goes_on(GO), AGAIN)}, b"\nstop\n", ()),
    "an empty line where nothing may be chosen": (
        {"doc.yml": document(ask(question="Which?", required=False))}, b"\n", (),
    ),
    "one line less than questions": ({"doc.yml": document(GO, goes_on({**SOON_NOTHING, "name": "again"}))}, b"stop\n", ()),
    "a line that is no answer": ({"doc.yml": document(goes_on(GO), AGAIN)}, b"maybe\nstop\n", ()),
    "a line that isn't UTF-8": ({"doc.yml": document(goes_on(GO), AGAIN)}, b"\xff\xfe\nstop\n", ()),
    "a line of a mebibyte": ({"doc.yml": document(ANY_TEXT)}, b"x" * MIB + b"\nstop\n", ()),
    "a line of more than a mebibyte": (
        {"doc.yml": document(goes_on(ANY_TEXT), AGAIN)}, b"x" * (2 * MIB) + b"\nstop\n", (),
    ),
    "a list in one line": (
        {"doc.yml": document(ask(question="Which?", type="array", options=["New", "Fixed", "Old"]))}, b"fixed, New\n", (),
    ),
    "a number": ({"doc.yml": document(ask(question="How many?", type="integer"))}, b"12\n", ()),
    "a form": ({"doc.yml": document(FORM)}, b'{"what": "stop", "n": "4"}\n', ()),
    "a form with a default": ({"doc.yml": document(FORM)}, b'{"what": "Stop"}\n', ()),
    "a key twice": ({"doc.yml": document(FORM)}, b'{"what": "x", "what": "stop"}\n', ()),
    "a form that isn't JSON": ({"doc.yml": document(goes_on(FORM), AGAIN)}, b"stop\nstop\n", ()),
    "a form that is a list": ({"doc.yml": document(FORM)}, b'["stop", 4]\n', ()),
    "a form with two mistakes": ({"doc.yml": document(FORM)}, b'{"waht": "stop", "n": "x"}\n', ()),
    "a form with NaN": ({"doc.yml": document(FORM)}, b'{"what": "stop", "n": NaN}\n', ()),
    "a form that is too deep": ({"doc.yml": document(FORM)}, b"[" * 100_000 + b"\n", ()),
    "--answers counts first": (
        {"doc.yml": document(GO, AGAIN), "a.json": {"prime.again": "publish"}}, b"stop\n", ["--answers", "a.json"],
    ),
    "--no-ask counts first": ({"doc.yml": document(WITH_DEFAULT)}, b"publish\n", ["--no-ask"]),
    "a mistake in the form": (
        {"doc.yml": document(goes_on(ask(question="Which?", options={"from": "input.nothing"})), AGAIN)}, b"stop\n", (),
    ),
    # What reads stdin before the question takes nothing away from it.
    "a program before it": ({"doc.yml": document(READS, GO)}, b"stop\n", ()),
    "a program before it, in a finally": (
        {"doc.yml": document(READS, **{"finally": [READS | {"name": "too"}, GO]})}, b"stop\n", (),
    ),
    "a program before it, two documents higher": (
        {**deep(GO), "doc.yml": document(READS, {"type": "use", "name": "middle", "path": "sub/middle.yml"})}, b"stop\n", (),
    ),
    "a program before a plan that may ask": (
        planned(own=[READS], plan=[GO], allow_tools=["ask"]), b"stop\n", (),
    ),
    "a program before a plan that may ask, in a document that is used": (
        {
            **planned(plan=[GO], allow_tools=["ask"]),
            "doc.yml": document(READS, {"type": "use", "name": "deeper", "path": "deeper.yml"}, adapter="scripted", model="m"),
            "deeper.yml": planned(plan=[GO], allow_tools=["ask"])["doc.yml"],
            "replies.yml": {
                path.replace("prime.", "prime.deeper."): replies
                for path, replies in planned(plan=[GO])["replies.yml"].items()
            },
        },
        b"stop\n",
        (),
    ),
    "a program before a step that a profile makes ask": (
        {
            "doc.yml": document(READS, OF_ANOTHER),
            "profiles/p.yml": {"effects": {"go": {"provider": "ask"}}},
        },
        b"stop\n",
        ["--profile", "p"],
    ),
    "a program before a question that isn't reached": (
        {"doc.yml": document(READS, {"type": "if", "name": "no", "if": {"mode": "cel", "expr": "false"}, "then": [GO]})},
        b"stop\n",
        (),
    ),
    "a program in a document that asks, with --no-ask": (
        {"doc.yml": document(READS, WITH_DEFAULT)}, b"publish\n", ["--no-ask"],
    ),
    # Nobody asks: a program has the stdin of the run.
    "no question": ({"doc.yml": document(TAKES_ONE, TAKES_ONE | {"name": "next"}, READS)}, b"a\nb\nc\nd\n", ()),
    "a plan that may not ask": (
        planned(own=[READS], plan=[X], allow_tools=["shell"]), b"a\n", (),
    ),
    "a step that a profile switches from ask to another tool": (
        profiled(
            {**ask(question="Go?"), "provider": "ask"}, provider="json",
        ),
        b"a\n",
        ["--profile", "p"],
    ),
}  # fmt: skip


#: After the last line a person is asked, here with a countdown.
NOBODY = "the countdown is over, and the defaults are no answer: needs an answer"
REFUSED = "the line on stdin can't be taken: "

#: The values of steps, or how their errors begin.
COMES_TO: dict[str, dict[str, Any]] = {
    "one question": {"go": "publish"},
    "a label in other letters": {"go": "publish"},
    "with what Windows adds": {"go": "K\u00fcrzer", "again": "\u20ac"},
    "nothing but a byte order mark": {"go": NOBODY},
    "a byte order mark in the second line": {"go": "a", "again": "\ufeffb"},
    "other line breaks in a line": {"go": "a\rb\x0bc\x0cd\u2028e\0f\r"},
    "nothing at all": {"go": NOBODY},
    "an empty line": {"go": REFUSED + "needs an answer", "again": "stop"},
    "an empty line where nothing may be chosen": {"go": None},
    "one line less than questions": {"go": "stop", "again": NOBODY},
    "a line that is no answer": {"go": REFUSED + "'maybe' isn't one of", "again": "stop"},
    "a line that isn't UTF-8": {"go": REFUSED + "it isn't UTF-8 text", "again": "stop"},
    "a line of a mebibyte": {"go": "x" * MIB},
    "a line of more than a mebibyte": {"go": REFUSED + "it is longer than 1 MiB", "again": "stop"},
    "a list in one line": {"go": ["New", "Fixed"]},
    "a number": {"go": 12},
    "a form": {"go": {"what": "stop", "n": 4}},
    "a form with a default": {"go": {"what": "stop", "n": 1}},
    "a form that isn't JSON": {"go": REFUSED + "it must be a JSON object", "again": "stop"},
    "a form that is a list": {"go": REFUSED + "the answer must have a value for each field"},
    "a form that is too deep": {"go": REFUSED + "it must be a JSON object"},
    "--answers counts first": {"go": "stop", "again": "publish"},
    "--no-ask counts first": {"go": "stop"},
    "a mistake in the form": {"again": "stop"},
    "a program before it": {"reads": "", "go": "stop"},
    "a program before it, in a finally": {"reads": "", "too": "", "go": "stop"},
    "a program before it, two documents higher": {"reads": "", "middle.last.go": "stop"},
    "a program before a plan that may ask": {"reads": "", "plan.generated.iter_0.go": "stop"},
    "a program before a plan that may ask, in a document that is used": {
        "reads": "",
        "deeper.plan.generated.iter_0.go": "stop",
    },
    "a program before a step that a profile makes ask": {"reads": "", "go": "stop"},
    "a program before a question that isn't reached": {"reads": ""},
    "a program in a document that asks, with --no-ask": {"reads": "", "go": "stop"},
    "no question": {"one": "got a\n", "next": "got b\n", "reads": "c\nd\n"},
    "a plan that may not ask": {"reads": "a\n"},
}


def node_at(told: dict[str, Any], path: str) -> dict[str, Any]:
    node = told["state"]["prime"]
    for part in path.split("."):
        node = node[part]
    return dict(node)


@pytest.mark.parametrize("name", RUNS)
def test_both_engines_take_the_same_lines(
    tmp_path: Path, electricity_binary: Path, name: str  # noqa: F811
) -> None:
    files, stdin, options = RUNS[name]
    told = Engines(tmp_path, electricity_binary, files).both(*options, stdin=stdin)
    for path, wanted in COMES_TO.get(name, {}).items():
        node = node_at(told, path)
        if isinstance(wanted, str) and wanted.startswith((NOBODY, REFUSED)):
            assert node["meta"]["error"].startswith(wanted)
        else:
            assert (node["value"], node["meta"]["error"]) == (wanted, None)


@pytest.fixture
def pipe() -> Iterator[tuple[int, int]]:
    """A pipe's two ends, which stay open until the test is over."""
    ends = os.pipe()
    yield ends
    for end in ends:
        with suppress(OSError):
            os.close(end)


def wait_until(is_so: Callable[[], bool], process: subprocess.Popen[str], what: str) -> None:
    deadline = time.monotonic() + 60
    while not is_so():
        if time.monotonic() > deadline or process.poll() is not None:
            process.kill()
            pytest.fail(f"never: {what}")
        time.sleep(0.05)


def events_of(engines: Engines, kind: str) -> list[str]:
    """The paths of the steps that have had an event of *kind*."""
    file = engines.folder / "events.jsonl"
    lines = file.read_text(encoding="utf-8").splitlines() if file.exists() else []
    events = [json.loads(line) for line in lines if line.endswith("}")]
    return [event["path"] for event in events if event["ev"] == kind]


@pytest.mark.parametrize("engine", ENGINES)
@pytest.mark.parametrize(
    ("steps", "rest"),
    [
        ((GO, X), b"rest\nof it"),
        ((X,), b"stop\nrest\nof it"),
        (({"type": "if", "name": "no", "if": {"mode": "cel", "expr": "false"}, "then": [GO]},), b"stop\nrest\nof it"),
    ],
    ids=["one question", "none", "one that isn't reached"],
)
def test_what_a_run_does_not_need_stays_in_the_pipe(
    tmp_path: Path, electricity_binary: Path, pipe: tuple[int, int], engine: str, steps: Any, rest: bytes  # noqa: F811
) -> None:
    engines = Engines(tmp_path, electricity_binary, {"doc.yml": document(*steps)})
    reads, writes = pipe
    os.write(writes, b"stop\nrest\nof it")
    os.close(writes)
    assert engines.ended(engines.begun(engine, stdin=reads))["code"] == 0
    assert os.read(reads, 100) == rest


@pytest.mark.parametrize("engine", ENGINES)
def test_a_stream_without_an_end_holds_nothing_up(
    tmp_path: Path, electricity_binary: Path, engine: str  # noqa: F811
) -> None:
    engines = Engines(tmp_path, electricity_binary, {"doc.yml": document(GO, AGAIN)})
    with subprocess.Popen(["yes", "stop"], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as endless:
        try:
            assert endless.stdout is not None
            process = engines.begun(engine, stdin=endless.stdout)
            endless.stdout.close()
            told = engines.ended(process)
            # Nobody has the other end any more.
            endless.wait(timeout=60)
        finally:
            endless.kill()
    assert (told["code"], node_at(told, "again")["value"]) == (0, "stop")


@pytest.mark.parametrize("engine", ENGINES)
@pytest.mark.parametrize("blocks", [True, False])
def test_a_question_waits_for_its_line_and_other_branches_go_on(
    tmp_path: Path, electricity_binary: Path, pipe: tuple[int, int], engine: str, blocks: bool  # noqa: F811
) -> None:
    others = {"type": "dynamic", "name": "others", "effects": [shell("a", "echo", "a"), X]}
    tree = {"type": "dynamic", "name": "both", "flow": "tree", "effects": [GO, others]}
    engines = Engines(tmp_path, electricity_binary, {"doc.yml": document(tree)})
    reads, writes = pipe
    os.set_blocking(reads, blocks)
    process = engines.begun(engine, stdin=reads)
    wait_until(
        lambda: "prime.both.others" in events_of(engines, "end"), process, "the other branch ended"
    )
    time.sleep(0.3)
    assert events_of(engines, "answer") == []
    # Its other end stays open.
    os.write(writes, b"stop\n")
    told = engines.ended(process)
    assert (told["code"], node_at(told, "both.go")["value"]) == (0, "stop")


def hears(process: subprocess.Popen[str], end: str) -> str:
    """What it says on stderr, up to *end*."""
    assert process.stderr is not None
    heard, deadline = b"", time.monotonic() + 60
    while not heard.decode().endswith(end):
        if select.select([process.stderr], [], [], 0.1)[0]:
            read = os.read(process.stderr.fileno(), 1000)
            heard += read
            assert read, f"it ended, and said: {heard.decode()}"
        assert time.monotonic() < deadline, f"it never said {end!r}, only: {heard.decode()}"
    return heard.decode()


def test_a_question_that_gets_no_line_says_so_once(
    tmp_path: Path, electricity_binary: Path  # noqa: F811
) -> None:
    form = ask("form", title="Two things", fields={"a": {"question": "A?"}})
    engines = Engines(tmp_path, electricity_binary, {"doc.yml": document(GO, form, AGAIN)})
    told = []
    for engine in ENGINES:
        reads, writes = os.pipe()
        process = engines.begun(engine, stdin=reads)
        try:
            assert hears(process, "--answers.\n") == (
                "prime.go waits for an answer on stdin: Publish?\n"
                "Give it there as one line, or start the run with --answers.\n"
            ), engine
            time.sleep(1.5)
            os.write(writes, b"stop\n")
            assert hears(process, "--answers.\n") == (
                "prime.form waits for an answer on stdin: Two things\n"
                "Give it there as one line of JSON, or start the run with --answers.\n"
            ), engine
            # The last question has its line at once.
            os.write(writes, b'{"a": "x"}\nstop\n')
            said, more = process.communicate(timeout=60)
            assert more == "", engine
            told.append(engines.saved(process.returncode, said))
        finally:
            process.kill()
            os.close(reads)
            os.close(writes)
    assert_same(*told)
    assert told[0]["code"] == 0


@pytest.mark.parametrize("engine", ENGINES)
def test_questions_get_their_lines_in_the_order_in_which_they_ask(
    tmp_path: Path, electricity_binary: Path, pipe: tuple[int, int], engine: str  # noqa: F811
) -> None:
    later = [
        {"type": "dynamic", "name": f"d{n}", "effects": [shell("waits", "sleep", str(n * 0.7)), ANY_TEXT]}
        for n in (2, 0, 1)
    ]
    tree = {"type": "dynamic", "name": "all", "flow": "tree", "effects": later}
    engines = Engines(tmp_path, electricity_binary, {"doc.yml": document(tree)})
    reads, writes = pipe
    process = engines.begun(engine, stdin=reads)

    def asked() -> list[str]:
        return [path for path in events_of(engines, "start") if path.endswith(".go")]

    wait_until(lambda: len(asked()) == 3, process, "all three asked")
    order = asked()
    time.sleep(0.3)
    os.write(writes, b"first\nsecond\nthird\n")
    told = engines.ended(process)
    values = [node_at(told, path.removeprefix("prime."))["value"] for path in order]
    assert values == ["first", "second", "third"]


@pytest.mark.parametrize("engine", ENGINES)
def test_each_line_goes_to_one_of_the_passes_at_the_same_time(
    tmp_path: Path, electricity_binary: Path, engine: str  # noqa: F811
) -> None:
    engines = Engines(tmp_path, electricity_binary, {"doc.yml": document(loop(ANY_TEXT, flow="tree"))})
    told = engines.told(engine, *ITEMS, stdin=b"a\nb\nc\nd\n")
    assert sorted(node_at(told, f"all.iter_{n}.go")["value"] for n in range(3)) == ["a", "b", "c"]


@pytest.mark.parametrize("in_a_branch", [False, True])
@pytest.mark.parametrize("sent", [signal.SIGINT, signal.SIGTERM, signal.SIGHUP])
def test_a_stop_ends_a_question_that_waits(
    tmp_path: Path, electricity_binary: Path, pipe: tuple[int, int], sent: signal.Signals, in_a_branch: bool  # noqa: F811
) -> None:
    step = {"type": "dynamic", "name": "both", "flow": "tree", "effects": [GO, AGAIN]} if in_a_branch else GO
    engines = Engines(tmp_path, electricity_binary, {"doc.yml": document(step, X)})
    ends = []
    for engine in ENGINES:
        process = engines.begun(engine, stdin=pipe[0])
        paths = {"prime.both.go", "prime.both.again"} if in_a_branch else {"prime.go"}
        wait_until(lambda: paths <= {*events_of(engines, "start")}, process, f"{engine} asked")  # noqa: B023
        time.sleep(0.3)
        process.send_signal(sent)
        begin = time.monotonic()
        told = engines.ended(process)
        assert time.monotonic() - begin < 30, engine
        ends.append(told)
    assert_same(*ends)
    assert ends[0]["code"] == 128 + sent
    assert "x" not in ends[0]["state"]["prime"]


def test_a_stop_while_a_finally_waits_takes_the_default(
    tmp_path: Path, electricity_binary: Path, pipe: tuple[int, int]  # noqa: F811
) -> None:
    last = {**GO, "name": "last"}
    engines = Engines(
        tmp_path, electricity_binary, {"doc.yml": document(X, **{"finally": [WITH_DEFAULT, last]})}
    )
    ends = []
    for engine in ENGINES:
        process = engines.begun(engine, stdin=pipe[0])
        wait_until(lambda: "prime.go" in events_of(engines, "start"), process, f"{engine} asked")
        time.sleep(0.3)
        process.send_signal(signal.SIGINT)
        ends.append(engines.ended(process))
    assert_same(*ends)
    assert ends[0]["code"] == 130
    assert node_at(ends[0], "go")["value"] == "stop"
    assert node_at(ends[0], "go")["meta"]["question"]["from"] == "default"
    assert "the defaults are no answer" in node_at(ends[0], "last")["meta"]["error"]


@pytest.mark.parametrize("engine", ENGINES)
def test_nothing_is_read_from_a_terminal(
    tmp_path: Path, electricity_binary: Path, engine: str  # noqa: F811
) -> None:
    engines = Engines(tmp_path, electricity_binary, {"doc.yml": document(SOON_NOTHING)})
    controls, terminal = os.openpty()
    try:
        os.write(controls, b"stop\n")
        told = engines.ended(engines.begun(engine, stdin=terminal))
        assert node_at(told, "go")["meta"]["error"].startswith(NOBODY)
    finally:
        os.close(controls)
        os.close(terminal)


def test_a_closed_stdin_has_no_answers(tmp_path: Path, electricity_binary: Path) -> None:  # noqa: F811
    engines = Engines(tmp_path, electricity_binary, {"doc.yml": document(READS, SOON_NOTHING)})
    programs = {"cof": [sys.executable, "-m", "circuitry.cli.app"], "electricity": [str(electricity_binary)]}
    for engine, program in programs.items():
        ended = subprocess.run(
            ["sh", "-c", 'exec "$@" <&-', "sh", *program, "run", "doc.yml", "--config", "config.json"],
            cwd=tmp_path,
            env={"PATH": os.environ["PATH"], "HOME": str(engines.folder / "home")},
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )
        assert f"prime.go: {NOBODY}" in ended.stdout, engine


def test_a_document_that_a_step_writes_counts_from_when_it_starts(
    tmp_path: Path, electricity_binary: Path  # noqa: F811
) -> None:
    written = json.dumps(document(READS, GO))
    writes = {"type": "tool", "name": "writes", "provider": "fs", "params": {"mode": "write", "path": "new.yml", "content": written}}
    uses = {"type": "use", "name": "new", "path": "new.yml", "on_error": "continue"}
    engines = Engines(tmp_path, electricity_binary, {"doc.yml": document(writes, uses)})
    for engine in ENGINES:
        (tmp_path / "new.yml").unlink(missing_ok=True)
        told = engines.told(engine, stdin=b"stop\n")
        assert told["said"].get("error") is None, engine
        assert [node_at(told, path)["value"] for path in ("new.reads", "new.go")] == ["", "stop"]
