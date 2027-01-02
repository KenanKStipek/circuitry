"""``cof eval`` as a program, with a server that stands in for the models (#1319)."""

from __future__ import annotations

import json
import os
import re
import signal
import subprocess
import sys
import threading
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest
from conformance.on_terminal import OnTerminal

from .documents import ask, prompt, shell, write
from .model_server import Answer, ModelServer

COF = [sys.executable, "-m", "circuitry.cli.app"]
SECONDS = 120

#: A case asks its own name, and is right if the answer is yes.
DOCUMENT = {
    "interface": {"inputs": {"text": {"type": "string", "required": True}}},
    "effects": [prompt("look", template="{{input.text}}")],
}


class Here:
    """A folder with a document, its cases and a config that leads to a server."""

    def __init__(self, folder: Path) -> None:
        self.folder = folder
        self.servers: list[ModelServer] = []
        (folder / "home").mkdir()
        self.env = {key: value for key, value in os.environ.items() if not _is_private(key)}
        self.env |= {"HOME": str(folder / "home"), "COLUMNS": "200"}
        self.document(DOCUMENT)
        self.config({})

    def document(self, document: dict[str, Any]) -> None:
        write(self.folder, "doc.yml", document)

    def server(self, answer: Answer = lambda question, model, before: "yes") -> ModelServer:
        server = ModelServer(answer)
        self.servers.append(server)
        self.config({"base_url": f"{server.address}/v1"})
        return server

    def config(self, adapter: dict[str, Any], **runtime: Any) -> None:
        config = {
            "default_adapter": "lmstudio",
            "default_model": "small",
            "runtime": {"adapters": {"lmstudio": adapter}, **runtime},
        }
        write(self.folder, "config.json", json.dumps(config))

    def cases(self, *names: str, expect: str = "state.prime.look.value == 'yes'", **more: Any) -> None:
        cases = [{"name": name, "inputs": {"text": name}, "expect": expect} for name in names]
        self.evals({"of": "doc.yml", "cases": cases, **more})

    def evals(self, evals: dict[str, Any]) -> None:
        write(self.folder, "doc.evals.yml", evals)

    def command(self, *options: str) -> list[str]:
        return [*COF, "eval", "doc.evals.yml", "--config", "config.json", *options]

    def start(self, *options: str) -> subprocess.Popen[str]:
        return subprocess.Popen(
            self.command(*options), cwd=self.folder, env=self.env, text=True,
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )  # fmt: skip

    def eval(self, *options: str) -> Ended:
        process = self.start(*options)
        return Ended(process)

    def on_terminal(self, *options: str, width: int = 120) -> OnTerminal:
        env = {key: value for key, value in self.env.items() if key != "COLUMNS"}
        env |= {"TERM": "xterm-256color"}
        return OnTerminal(
            self.command(*options), cwd=self.folder, env=env, size=(width, 50)
        )


class Ended:
    def __init__(self, process: subprocess.Popen[str]) -> None:
        out, self.err = process.communicate(timeout=SECONDS)
        self.out = re.sub(r"\x1b\[[0-9;]*m", "", out)
        self.err = re.sub(r"\x1b\[[0-9;]*m", "", self.err)
        self.code = process.returncode
        assert "Traceback" not in self.err, self.err

    def row(self, label: str) -> list[str]:
        """The cells of this row of the table."""
        (line,) = [each for each in self.out.splitlines() if each.startswith(f"{label}  ")]
        return re.split(r" {3,}", line)[1:]

    @property
    def json(self) -> dict[str, Any]:
        found: dict[str, Any] = json.loads(self.out)
        return found


def _is_private(key: str) -> bool:
    return bool(re.search(r"KEY|TOKEN|EXPO_URL|CIRCUITRY_|_proxy|_PROXY", key))


@pytest.fixture
def here(tmp_path: Path) -> Iterator[Here]:
    found = Here(tmp_path)
    yield found
    for server in found.servers:
        server.stop()


def test_the_table(here: Here) -> None:
    def answer(question: str, model: str, before: int) -> str:
        return "no" if (question, model) == ("b", "small") or (question == "c" and before < 2) else "yes"

    server = here.server(answer)
    here.cases("a", "b", "c", repeat=10)
    ended = here.eval("--model", "lmstudio/small", "--model", "lmstudio/large")
    assert ended.code == 1, ended.err
    first, *_ = ended.out.splitlines()
    assert first == (
        "doc.yml: 3 cases, 10 times each, with 2 models. At least 60 prompts, all on this computer."
    )
    assert ended.row("") == ["small", "large"]
    assert ended.row("a") == ["✓ 10/10", "✓ 10/10"]
    assert ended.row("b") == ["✗ 0/10", "✓ 10/10"]
    assert ended.row("c") == ["✗ 8/10", "✗ 8/10"]
    assert [cell.split()[0] for cell in ended.row("right")] == ["60%", "93%"]
    assert [cell.split(",")[0] for cell in ended.row("tokens, time")] == ["3.3k", "3.3k"]
    assert 'b, small: 10 of 10 had state.prime.look.value = "no"' in ended.out
    assert 'c, large: 2 of 10 had state.prime.look.value = "no"' in ended.out
    assert "Right often enough (90%): large." in ended.out
    assert len(server.asked) == 60
    assert server.most_at_once == 1


def test_it_ends_well_if_every_model_is_right_often_enough(here: Here) -> None:
    here.server(lambda question, model, before: "no" if before == 0 else "yes")
    here.cases("a", repeat=4, enough=0.75)
    ended = here.eval()
    assert (ended.code, ended.row("a")) == (0, ["✓ 3/4"])
    assert here.eval("--repeat", "3").row("a") == ["✓ 3/3"]


def test_every_case_runs_once_before_any_runs_again(here: Here) -> None:
    server = here.server()
    here.cases("a", "b", repeat=2, models=["lmstudio/one", "lmstudio/two"])
    assert here.eval().code == 0
    once = [("a", "one"), ("b", "one"), ("a", "two"), ("b", "two")]
    assert server.asked == [*once, *once]


def test_several_runs_at_once(here: Here) -> None:
    together = threading.Barrier(3, timeout=60)

    def answer(question: str, model: str, before: int) -> str:
        together.wait()
        return "yes"

    server = here.server(answer)
    here.cases("a", "b", "c", repeat=2)
    assert here.eval("--at-once", "3").code == 0
    assert server.most_at_once == 3


def test_a_run_that_fails_is_no_wrong_answer(here: Here) -> None:
    here.server(lambda question, model, before: 500 if before == 1 else "yes")
    here.cases("a", repeat=3)
    ended = here.eval()
    assert ended.code == 1
    assert ended.row("a") == ["✓ 2/2, 1 failed"]
    assert ended.row("right")[0].startswith("100%")
    assert re.search(r"a: 1 of 3 failed: .*500", ended.out)


def test_a_server_that_goes_away_in_the_middle(here: Here) -> None:
    gone = threading.Event()

    def answer(question: str, model: str, before: int) -> str:
        if before == 1:
            gone.set()
        return "yes"

    server = here.server(answer)
    here.servers.remove(server)
    here.cases("a", repeat=6)
    process = here.start()
    assert gone.wait(60)
    server.stop()
    ended = Ended(process)
    assert ended.code == 1
    (cell,) = ended.row("a")
    right, failed = map(int, re.findall(r"(\d)/\d, (\d) failed", cell)[0])
    assert right + failed == 6 and failed >= 1
    assert "failed: " in ended.out


def test_a_condition_that_cant_be_answered_is_a_failure(here: Here) -> None:
    here.server()
    here.cases("a", expect="int(state.prime.look.value) == 1", repeat=1)
    ended = here.eval()
    assert ended.row("a") == ["✗ 1 failed"]
    assert "CEL evaluation failed" in ended.out


def test_no_step_with_a_stand_in_begins_and_nothing_stays(here: Here) -> None:
    here.server()
    effects = [*DOCUMENT["effects"], ask("approve"), shell("pay", "touch", "paid")]
    saves = {"persistence": {"enabled": True, "backend": "jsonl", "path": "saved/runs.jsonl"}}
    here.document({**DOCUMENT, "effects": effects, "runtime": saves})
    here.cases("a", repeat=2, stand_ins={"approve": "yes", "pay": {"sum": 3}})
    before = _files(here.folder)
    ended = here.eval()
    assert ended.code == 0, ended.err
    assert "Stand-ins: approve, pay." in ended.out
    assert _files(here.folder) == before


def test_no_recorder_hears_of_an_eval(here: Here) -> None:
    """Nor does one that couldn't write anything keep it from starting."""
    here.server()
    module = "circuitry.runtime_plugins.sqlite"
    recorders = {"record_to": ["jsonl", {"kind": "loki"}, {"module": "not_there_1327"}]}
    here.document({**DOCUMENT, "runtime": recorders, "plugins": [module]})
    here.cases("a", repeat=2)
    before = _files(here.folder)
    ended = here.eval()
    assert ended.code == 0, ended.err
    assert _files(here.folder) == before


def _files(folder: Path) -> set[str]:
    # The caches of other programs aren't ours.
    return {str(path.relative_to(folder)) for path in folder.rglob("*") if "Library" not in path.parts}


def test_what_is_missing_is_said_before_anything_runs(here: Here) -> None:
    server = here.server()
    here.document({**DOCUMENT, "effects": [*DOCUMENT["effects"], shell("pay", "touch", "paid")]})
    here.cases("a")
    ended = here.eval()
    assert ended.code == 2
    assert 'pay: ""' in ended.err
    assert not server.asked and not (here.folder / "paid").exists()


def test_a_step_that_is_named_runs_for_real(here: Here) -> None:
    here.server()
    here.document({**DOCUMENT, "effects": [*DOCUMENT["effects"], shell("pay", "touch", "paid")]})
    here.cases("a", runs=["pay"], repeat=1)
    ended = here.eval()
    assert ended.code == 0, ended.err
    assert "These steps run for real, each time: pay." in ended.out
    assert (here.folder / "paid").exists()


def test_a_question_that_runs_for_real_takes_its_default(here: Here) -> None:
    here.server()
    here.document({**DOCUMENT, "effects": [ask("sure", default="no"), *DOCUMENT["effects"]]})
    here.cases("a", runs=["sure"], repeat=1, expect="state.prime.sure.value == 'no'")
    assert here.eval().code == 0
    here.document({**DOCUMENT, "effects": [ask("sure"), *DOCUMENT["effects"]]})
    ended = here.eval()
    assert ended.code == 2
    assert "runs[0]: 'sure' asks a person. Nobody is asked in an eval" in ended.err


def test_a_wrong_input_is_said_with_its_case(here: Here) -> None:
    server = here.server()
    here.evals({"of": "doc.yml", "cases": [{"name": "empty", "expect": "true"}]})
    ended = here.eval()
    assert ended.code == 2
    assert "doc.evals.yml:3: cases[0].inputs: missing required input 'text'" in ended.err
    assert not server.asked


def test_without_a_prompt_once_is_enough(here: Here) -> None:
    here.server()
    here.cases("a", stand_ins={"look": "yes"}, repeat=7)
    ended = here.eval("--model", "lmstudio/one", "--model", "lmstudio/two")
    assert ended.code == 0, ended.err
    assert "1 case, once. No prompt can run in what is measured" in ended.out
    assert ended.row("a") == ["✓ 1/1"]


def test_a_prompt_that_nobody_measures_is_said(here: Here) -> None:
    server = here.server()
    here.document({**DOCUMENT, "finally": [prompt("reply")]})
    here.cases("a", until="look", repeat=2)
    ended = here.eval()
    assert "At least 4 prompts" in ended.out
    assert "reply runs every time, as it is in a finally:." in ended.out
    assert 'stand_ins: {reply: ""}' in ended.out
    assert len(server.asked) == 4
    here.cases("a", until="look", repeat=2, stand_ins={"reply": ""})
    ended = here.eval()
    assert "At least 2 prompts" in ended.out and "every time" not in ended.out
    assert len(server.asked) == 6


def test_a_step_with_a_model_of_its_own_keeps_it(here: Here) -> None:
    server = here.server()
    document = {**DOCUMENT, "effects": [*DOCUMENT["effects"], prompt("judge", model="own")]}
    here.document(document)
    here.cases("a", repeat=1)
    ended = here.eval("--model", "lmstudio/one")
    assert "With a model of their own, whatever is compared: judge (own)." in ended.out
    assert server.asked == [("a", "one"), ("judge?", "own")]


def test_an_adapter_that_isnt_one_is_said(here: Here) -> None:
    server = here.server()
    here.cases("a", repeat=1)
    ended = here.eval("--model", "opnai/gpt")
    line = "'opnai' is no adapter, so opnai/gpt is taken as a model of lmstudio."
    assert line in ended.out.splitlines()
    assert server.asked == [("a", "opnai/gpt")]
    assert "is no adapter" not in here.eval("--model", "lmstudio/opnai/gpt").out
    assert "is no adapter" not in here.eval("--model", "gpt").out


def test_only_some_cases(here: Here) -> None:
    server = here.server()
    here.cases("a", "b", "c", repeat=1)
    assert here.eval("--case", "c", "--case", "a").code == 0
    assert [question for question, _ in server.asked] == ["a", "c"]
    ended = here.eval("--case", "d")
    assert ended.code == 2 and "there is no case 'd'" in ended.err


def test_the_results_in_a_file_and_as_json(here: Here) -> None:
    here.server(lambda question, model, before: "no" if before else "yes")
    here.cases("a", repeat=2)
    ended = here.eval("--json", "--out", "results.json")
    assert ended.code == 1
    assert ended.json == json.loads((here.folder / "results.json").read_text())
    (model,) = ended.json["models"]
    assert model["model"] == "lmstudio/small"
    assert (model["right"], model["ended"], model["failed"], model["tokens"]) == (1, 2, 0, 220)
    runs = model["cases"][0]["runs"]
    assert [run["right"] for run in runs] == [True, False]
    assert runs[1]["values"] == {"state.prime.look.value": "no"}
    assert "At least 2 prompts" in ended.err


def test_against_an_earlier_result(here: Here) -> None:
    server = here.server(lambda question, model, before: "no" if question == "b" else "yes")
    here.cases("a", "b", "c", "d", repeat=10)
    assert here.eval("--out", "results.json").code == 1
    server.answer = lambda question, model, before: (
        "no" if question == "a" or (question == "c" and before == 12) else "yes"
    )
    here.cases("a", "b", "c", "e", repeat=10)
    ended = here.eval("--against", "results.json", "--out", "results.json")
    assert ended.row("a") == ["✗ 10 → 0", "worse"] or ended.row("a") == ["✗ 10 → 0  worse"]
    assert ended.row("b") == ["✓ 0 → 10  better"]
    assert ended.row("c") == ["✓ 10 → 9  could be chance"]
    assert ended.row("e") == ["✓ 10/10"]
    assert ended.row("right, compared") == ["67% → 63%"]
    assert "Not compared, as new: e." in ended.out
    assert "Not compared, as no longer there: d." in ended.out
    # It has been read before it was written.
    written = json.loads((here.folder / "results.json").read_text())
    assert [case["name"] for case in written["models"][0]["cases"]] == ["a", "b", "c", "e"]


@pytest.mark.parametrize(
    "text", ["", "[]", "{}", "{", '{"version": 1, "models": [3]}', '{"version": 1, "models": null}',
             '{"version": 1, "models": [{"model": "x", "cases": [{"name": "a", "content": "", "right": 3, "ended": 1}]}]}'],
)  # fmt: skip
def test_against_something_else(here: Here, text: str) -> None:
    here.cases("a")
    write(here.folder, "other.json", text)
    ended = here.eval("--against", "other.json")
    assert ended.code == 2 and "hasn't written this file" in ended.err


def test_what_leaves_this_computer_needs_a_yes(here: Here) -> None:
    server = here.server()
    here.config({"base_url": "http://models.invalid/v1"})
    here.cases("a", "b", "c", "d", repeat=1)
    ended = here.eval()
    assert ended.code == 2
    assert "They leave this computer: lmstudio sends them to models.invalid." in ended.out
    assert "--yes says that they may" in ended.err
    assert not server.asked
    here.env["http_proxy"] = server.address
    together = threading.Barrier(4, timeout=60)

    def answer(question: str, model: str, before: int) -> str:
        together.wait()
        return "yes"

    server.answer = answer
    assert here.eval("--yes").code == 0
    assert server.most_at_once == 4


@pytest.mark.parametrize("says", ["y", "n"])
def test_on_a_terminal_it_asks(here: Here, says: str) -> None:
    server = here.server()
    here.config({"base_url": "http://models.invalid/v1"})
    here.env["http_proxy"] = server.address
    here.cases("a", repeat=1)
    terminal = here.on_terminal()
    terminal.answer("Go on? [y/N]", says)
    assert terminal.ends() == (0 if says == "y" else 2)
    assert len(server.asked) == (says == "y")
    assert ("✓ 1/1" in terminal.screen) is (says == "y")


def _inline(*effects: dict[str, Any]) -> dict[str, Any]:
    """A child that is rendered for each run, as most are."""
    return {"name": "child", "type": "use", "inline": json.dumps({"effects": list(effects)})}


def test_a_child_with_a_tag_says_where_its_prompts_go(here: Here) -> None:
    server = here.server()
    config = json.loads((here.folder / "config.json").read_text())
    far = {"adapter": "lmstudio", "base_url": "http://models.invalid/v1"}
    config["runtime"]["adapters"]["far"] = far
    write(here.folder, "config.json", json.dumps(config))
    here.env["http_proxy"] = server.address
    here.document({**DOCUMENT, "effects": [_inline(prompt("look", provider="far", template="{{input.text}}"))]})
    here.cases("a", repeat=2, expect="state.prime.child.look.value == 'yes'")
    ended = here.eval()
    assert ended.code == 2
    assert "At least 2 prompts." in ended.out
    assert "They leave this computer: far sends them to models.invalid." in ended.out
    assert "prompts would leave this computer" in ended.err
    assert not server.asked
    ended = here.eval("--yes")
    assert ended.code == 0, ended.err
    assert server.asked == [("a", "small")] * 2


def test_a_child_with_a_tag_says_what_needs_a_stand_in(here: Here) -> None:
    server = here.server()
    pay = shell("pay", "touch", "{{input.text}}")
    here.document({**DOCUMENT, "effects": [*DOCUMENT["effects"], _inline(pay)]})
    here.cases("paid")
    ended = here.eval("--yes")
    assert ended.code == 2
    assert 'pay: ""' in ended.err
    assert not server.asked and not (here.folder / "paid").exists()


_PLANS = {"name": "plans", "type": "reflector", "effects": [prompt("propose_steps")]}


@pytest.mark.parametrize(
    ("step", "name"), [(_inline(prompt("look", template="{{input.text}}")), "child"), (_PLANS, "plans")]
)
def test_what_only_the_run_knows_can_leave(here: Here, step: dict[str, Any], name: str) -> None:
    server = here.server()
    here.document({**DOCUMENT, "effects": [*DOCUMENT["effects"], step]})
    here.cases("a", repeat=1)
    ended = here.eval()
    assert ended.code == 2
    assert f"Only a run knows all that is in {name}, and so where the prompts of that go: they can" in ended.out
    assert "all on this computer" not in ended.out
    assert "prompts can leave this computer" in ended.err
    assert not server.asked
    # With a stand-in, nothing of it runs.
    here.cases("a", repeat=1, stand_ins={name: 1})
    ended = here.eval()
    assert ended.code == 0, ended.err
    assert "At least 1 prompt, all on this computer." in ended.out


def test_on_a_terminal_it_asks_about_what_only_the_run_knows(here: Here) -> None:
    server = here.server()
    here.document({**DOCUMENT, "effects": [_inline(prompt("look", template="{{input.text}}"))]})
    here.cases("a", repeat=1, expect="true")
    terminal = here.on_terminal()
    terminal.answer("Go on? [y/N]", "n")
    assert terminal.ends() == 2
    assert not server.asked


def test_how_a_model_splits_a_prompt_is_only_known_by_the_run(here: Here) -> None:
    server = here.server()
    complexity = {"scoring": {"enabled": True}, "decomposition": {"enabled": True}}
    here.config({"base_url": f"{server.address}/v1"}, complexity=complexity)
    here.cases("a", repeat=1)
    ended = here.eval()
    assert ended.code == 2
    assert "Only a run knows how a model splits up a prompt" in ended.out
    assert "all on this computer" not in ended.out
    assert not server.asked


def test_a_question_of_an_if_is_never_split_up(here: Here) -> None:
    server = here.server()
    complexity = {"scoring": {"enabled": True}, "decomposition": {"enabled": True}}
    here.config({"base_url": f"{server.address}/v1"}, complexity=complexity)
    asks = {"mode": "model", "template": "Is this urgent? {{input.text}}"}
    then = [{"name": "made", "type": "yield", "template": "yes"}]
    here.document({**DOCUMENT, "effects": [{"name": "urgent", "type": "if", "if": asks, "then": then}]})
    here.cases("a", repeat=1, expect="state.prime.urgent.value.result == true")
    ended = here.eval()
    assert ended.code == 0, ended.err
    assert "At least 1 prompt, all on this computer." in ended.out
    assert len(server.asked) == 1


def test_an_agent_that_runs_for_real_sends_prompts_too(here: Here) -> None:
    server = here.server()
    review = {"name": "review", "type": "tool", "provider": "agent", "params": {"prompt": "Look."}}
    here.document({**DOCUMENT, "effects": [*DOCUMENT["effects"], review]})
    here.cases("a", runs=["review"])
    ended = here.eval("--skip-preflight")
    assert ended.code == 2
    assert "review is an agent: its program sends prompts wherever it is set up to." in ended.out
    assert "all on this computer" not in ended.out
    assert not server.asked


def test_an_agent_is_all_that_asks_a_model(here: Here) -> None:
    here.server()
    review = {"name": "review", "type": "tool", "provider": "agent", "params": {"prompt": "Look."}}
    here.document({**DOCUMENT, "effects": [review]})
    here.cases("a", runs=["review"], expect="true")
    ended = here.eval("--skip-preflight")
    assert ended.code == 2
    assert "1 case, 5 times each.\nreview is an agent: its program sends prompts" in ended.out
    assert "No prompt" not in ended.out


def test_a_step_that_runs_for_real_runs_each_time(here: Here) -> None:
    """Without a prompt, too: an agent doesn't always answer the same."""
    here.server()
    here.document({**DOCUMENT, "effects": [shell("made", "mktemp", "made.XXXXXX")]})
    here.cases("a", runs=["made"], expect="true")
    ended = here.eval("--repeat", "4")
    assert ended.code == 0, ended.err
    assert "1 case, 4 times each. No prompt can run in what is measured, but steps" in ended.out
    assert ended.row("a") == ["✓ 4/4"]
    assert len(list(here.folder.glob("made.*"))) == 4


def test_a_model_that_ollama_hands_on_leaves(here: Here) -> None:
    here.server()
    here.cases("a")
    ended = here.eval("--model", "ollama/big:120b-cloud", "--skip-preflight")
    assert ended.code == 2
    assert "ollama sends them to ollama.com" in ended.out


@pytest.mark.parametrize("number", [signal.SIGINT, signal.SIGTERM])
def test_a_signal_ends_all_runs_and_shows_what_there_is(here: Here, number: int) -> None:
    never = threading.Event()

    def answer(question: str, model: str, before: int) -> str:
        if before:
            never.wait(60)
        return "yes"

    server = here.server(answer)
    here.cases("a", "b", "c", "d", "e", repeat=5)
    process = here.start("--at-once", "4", "--out", "results.json")
    server.wait_for(lambda: len(server.asked) == 9, "four runs wait for an answer")
    process.send_signal(number)
    ended = Ended(process)
    never.set()
    assert ended.code == 128 + number
    assert [ended.row(name) for name in "abcde"] == [["✓ 1/1"]] * 5
    assert "5 of 25 runs came to their end. It was interrupted." in ended.out
    written = json.loads((here.folder / "results.json").read_text())
    assert written["models"][0]["ended"] == 5 and not written["ok"]


def test_a_limit_is_for_all_runs_together(here: Here) -> None:
    server = here.server()
    here.cases("a", "b", repeat=5)
    ended = here.eval("--max-tokens", "300")
    assert ended.code == 1
    assert len(server.asked) == 3
    assert "3 of 10 runs came to their end." in ended.out
    assert "--max-tokens 300" in ended.out and "--resume" not in ended.out + ended.err
    ended = here.eval("--max-time", "soon")
    assert ended.code == 2 and "--max-time" in ended.err


def test_a_limit_of_the_document_is_for_each_run(here: Here) -> None:
    here.server()
    here.document({**DOCUMENT, "runtime": {"limits": {"tokens": 200}}, "effects": [
        *DOCUMENT["effects"], prompt("again"), prompt("never")]})  # fmt: skip
    here.cases("a", repeat=2)
    ended = here.eval()
    assert ended.row("a") == ["✗ 2 failed"]


def test_no_secret_is_shown(here: Here) -> None:
    secret = "hunter2 and more"
    server = here.server(lambda question, model, before: f"It is {secret}, {before}")
    here.env["MY_VARIABLE"] = "another-one"
    here.config({"base_url": f"{server.address}/v1"}, secrets={"mine": {"env": "MY_VARIABLE"}})
    here.document(
        {
            "interface": {"inputs": {"password": {"type": "string"}, "text": {"type": "string"}}},
            "effects": [prompt("look", template="{{input.text}} {{input.password}}")],
        }
    )
    expect = ["state.prime.look.value == 'x'", "state.input.password == state.input.text"]
    inputs = {"password": secret, "text": "say another-one"}
    here.evals({"of": "doc.yml", "repeat": 2, "cases": [{"name": "a", "inputs": inputs, "expect": expect}]})
    for options in ([], ["--json"], ["--out", "results.json"]):
        ended = here.eval(*options)
        assert ended.code == 1
        assert "It is" in ended.out
        assert "hunter2" not in ended.out + ended.err
        assert "another-one" not in ended.out + ended.err
    written = (here.folder / "results.json").read_text()
    assert "hunter2" not in written and "another-one" not in written


def test_no_secret_is_in_an_error(here: Here) -> None:
    here.server(lambda question, model, before: 500)
    secret = "hunter2"
    document = {"interface": {"inputs": {"password": {"type": "integer"}}}, "effects": [
        prompt("look", template="{{input.password}}")]}  # fmt: skip
    here.document(document)
    here.evals({"of": "doc.yml", "cases": [{"name": "a", "inputs": {"password": secret}, "expect": "true"}]})
    ended = here.eval()
    assert ended.code == 2 and "cases[0].inputs: " in ended.err
    assert secret not in ended.out + ended.err


def test_a_warning_of_every_run_is_said_once(here: Here) -> None:
    here.server()
    here.document({**DOCUMENT, "effects": [
        *DOCUMENT["effects"],
        {"name": "if_so", "type": "if", "if": {"mode": "cel", "expr": "state.input.nothing == 'x'"}, "then": []},
    ]})  # fmt: skip
    here.cases("a", "b", repeat=3)
    ended = here.eval()
    assert ended.err.count("reads unset state path") == 1, ended.err


@pytest.mark.parametrize("width", [120, 44])
def test_on_a_terminal_no_cell_is_broken(here: Here, width: int) -> None:
    here.server(lambda question, model, before: "no")
    here.cases("a case with a name that is rather long", "b", repeat=2)
    terminal = here.on_terminal("-m", "lmstudio/a-model:7b-instruct", "-m", "lmstudio/other", width=width)
    assert terminal.ends() == 1
    lines = terminal.screen.splitlines()
    assert sum("✗ 0/2" in line for line in lines) == (4 if width == 44 else 2)
    assert all(len(line.rstrip()) <= width for line in lines if "✗" in line or "right" in line)
    assert "\x1b[31m" in terminal.written
    headers = [line for line in lines if "a-model:7b-instruct" in line and "had" not in line]
    assert ("other" in headers[-1]) is (width == 120)


def test_the_mistakes_in_the_file_are_said_at_their_lines(here: Here) -> None:
    here.cases("a", untill="look")
    ended = here.eval()
    assert ended.code == 2
    assert re.search(r"doc\.evals\.yml:\d+: .*'untill'", ended.err)
    ended = here.eval("--json")
    assert ended.code == 2 and ended.json["ok"] is False and "'untill'" in ended.json["errors"][0]


def test_an_orchestration_is_no_file_with_cases(here: Here) -> None:
    ended = Ended(
        subprocess.Popen(
            [*COF, "eval", "doc.yml"], cwd=here.folder, env=here.env, text=True,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )
    )  # fmt: skip
    assert ended.code == 2 and "doc.yml is an orchestration" in ended.err


def test_a_config_that_cant_be_read(here: Here) -> None:
    here.cases("a")
    write(here.folder, "config.json", "{")
    assert here.eval().code == 2


def test_nothing_runs_after_the_last_step(here: Here) -> None:
    server = here.server()
    here.document({**DOCUMENT, "effects": [*DOCUMENT["effects"], prompt("later"), shell("pay")]})
    here.cases("a", until="prime.look", repeat=2)
    ended = here.eval()
    assert ended.code == 0, ended.err
    assert server.asked == [("a", "small")] * 2


def test_what_only_the_run_knows_doesnt_begin_either(here: Here) -> None:
    here.server()
    child = {
        "name": "child", "type": "use", "inline": "{{&input.text}}", "on_error": "skip",
        "allow_tools": ["shell"],
    }  # fmt: skip
    # A text can only have commands that the document has as well.
    here.document({**DOCUMENT, "effects": [shell("other"), child]})
    pay = json.dumps({"effects": [shell("pay", "touch", "paid")]})
    case = {"name": "a", "inputs": {"text": pay}, "expect": "true"}
    evals = {"of": "doc.yml", "repeat": 1, "stand_ins": {"other": 1}, "cases": [case]}
    here.evals(evals)
    ended = here.eval("--yes")
    assert "Only the runs know how many prompts there are." in ended.out
    assert ended.row("a") == ["✗ 1 failed"]
    assert "child.pay can do something outside of a run, and has no stand-in" in ended.out
    assert not (here.folder / "paid").exists()
    here.evals({**evals, "stand_ins": {"other": 1, "child.pay": 1}})
    assert here.eval("--yes").row("a") == ["✓ 1/1"]
    assert not (here.folder / "paid").exists()
    here.evals({**evals, "runs": ["child.pay"]})
    assert here.eval("--yes").row("a") == ["✓ 1/1"]
    assert (here.folder / "paid").exists()


#: Notes each time that the rules of a document are proven.
COUNTS = """
import sys
from circuitry.core import document_rules

prove = document_rules.prove_rules

def prove_rules(orch, *args, **kwargs):
    if orch.get("rules"):
        with open("proven", "a") as file:
            file.write("once\\n")
    return prove(orch, *args, **kwargs)

document_rules.prove_rules = prove_rules
from circuitry.cli.app import app
app(sys.argv[1:])
"""


@pytest.mark.parametrize("rule", ["holds", "can't be proven", "can be broken"])
def test_the_rules_of_the_document_are_proven_once(here: Here, rule: str) -> None:
    well = {"mode": "cel", "expr": "state.prime.look.meta.attempts == 1"}
    later = [{"type": "if", "if": well, "then": [{"type": "yield", "name": name, "template": "x"}]}
             for name in ("first", "last")]  # fmt: skip
    rules = {
        "holds": {"step": "look", "at_most": 1},
        "can't be proven": {"step": "last", "only_after": "first"},
        "can be broken": {"step": "last", "always": True},
    }
    here.document({**DOCUMENT, "effects": [*DOCUMENT["effects"], *later], "rules": [rules[rule]]})
    server = here.server()
    here.cases("a", "b", "c", repeat=4)
    write(here.folder, "counts.py", COUNTS)
    process = subprocess.Popen(
        [sys.executable, "counts.py", *here.command()[len(COF) :]], cwd=here.folder, env=here.env,
        text=True, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    )  # fmt: skip
    ended = Ended(process)
    assert (here.folder / "proven").read_text() == "once\n"
    assert ended.err.count("this rule") == (0 if rule == "holds" else 1), ended.err
    if rule == "can be broken":
        assert ended.code == 2
        assert "this rule can be broken: last always runs" in ended.err
        assert server.asked == []
    else:
        assert ended.code == 0, ended.err
        assert len(server.asked) == 12
