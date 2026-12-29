"""The form of an ``ask`` step (``circuitry.ask.form``), beside the corpus
``forms.json`` that both engines are held to."""

from __future__ import annotations

import importlib.util
from datetime import date
from pathlib import Path
from types import ModuleType
from typing import Any

import pytest

from circuitry.ask.form import MAX_TEXT, check_answer, default_answer, read_form

ROOT = Path(__file__).resolve().parents[2]


def _generator() -> ModuleType:
    path = ROOT / "scripts" / "generate-ask-forms.py"
    spec = importlib.util.spec_from_file_location("generate_ask_forms", path)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _form(params: dict[str, Any]) -> dict[str, Any]:
    reading = read_form(params, step="go")
    assert reading.problems == []
    assert reading.form is not None
    return reading.form.data


def _sentences(params: dict[str, Any]) -> list[str]:
    return [problem.sentence("params") for problem in read_form(params, step="go").problems]


def test_the_corpus_is_what_cof_makes_of_its_forms() -> None:
    generator = _generator()
    assert generator.CORPUS.read_text(encoding="utf-8") == generator.corpus()


def test_a_mistake_names_its_place() -> None:
    options = ["publish", {"value": None}, {"value": "stop", "lable": "Stop"}]
    assert _sentences({"fields": {"what": {"options": options, "requird": True}}}) == [
        "params.fields.what: unknown key 'requird'. Did you mean 'required'?",
        "params.fields.what.options[1]: needs a 'value'",
        "params.fields.what.options[2]: unknown key 'lable'. Did you mean 'label'?",
    ]


def test_yes_no_and_a_text_ask_for_quotes() -> None:
    (sentence,) = _sentences({"question": "Now?", "options": [True, False, "later"]})
    assert "put quotes around all of them, such as 'yes' and 'no'" in sentence


@pytest.mark.parametrize("value", [date(2026, 12, 30), 870])
def test_a_date_or_time_that_yaml_read_asks_for_quotes(value: Any) -> None:
    (sentence,) = _sentences({"question": "When?", "format": "date", "default": value})
    assert sentence.startswith("params.default: must be a text, not a ")
    assert sentence.endswith(": put quotes around it")


def test_one_true_and_one_point_zero_are_three_values() -> None:
    form = _form({"question": "How many?", "options": [1, 1.0, 2]})
    for answer in (1, 1.0):
        value, problems = check_answer(form, answer)
        assert (type(value), problems) == (type(answer), [])
    assert check_answer(form, True)[1] != []


def test_long_details_say_how_much_is_missing() -> None:
    form = _form({"question": "Fine?", "details": "é" * (MAX_TEXT + 3)})
    assert form["details"] == "é" * MAX_TEXT + "\n… and 3 more characters"


def test_a_value_keeps_the_characters_that_its_label_loses() -> None:
    value = "a\x1b[31m\u202eb"
    form = _form({"question": "Which?", "options": [value]})
    assert form["fields"][0]["options"] == [{"value": value, "label": "a[31mb"}]
    assert check_answer(form, value) == (value, [])


def test_the_defaults_are_an_answer() -> None:
    fields = {"a": {"default": "x"}, "b": {"when": "a == 'y'"}, "c": {"required": False}}
    assert default_answer(_form({"fields": fields})) == ({"a": "x", "b": None, "c": None}, [])
    assert default_answer(_form({"question": "?", "default": "x"})) == ("x", [])
    assert read_form({"fields": {**fields, "d": {}}}, step="go").without_default == ["d"]
