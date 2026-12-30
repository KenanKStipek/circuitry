"""The drawn form (``ask/drawn.py``), its texts in cells and its drafts, beside the
corpus ``drawn.json`` that both engines are held to."""

from __future__ import annotations

import importlib.util
import json
import unicodedata
from datetime import date
from pathlib import Path
from types import ModuleType
from typing import Any

import pytest

from circuitry.ask.cells import clusters, cut, cut_before, rows, width, wrapped
from circuitry.ask.draft import first_drafts, look_at_drafts
from circuitry.ask.drawn import Clock, Did, DrawnForm, Key
from circuitry.ask.form import check_answer, default_answer, read_form

ROOT = Path(__file__).resolve().parents[2]
CLOCK = Clock(1)


@pytest.fixture(scope="module")
def generator() -> ModuleType:
    path = ROOT / "electricity" / "scripts" / "generate_drawn_ask_forms.py"
    spec = importlib.util.spec_from_file_location("generate_drawn_ask_forms", path)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def drawn(size: tuple[int, int] = (80, 22), **params: Any) -> DrawnForm:
    form = read_form(params, step="go").form
    assert form is not None
    question = {"path": "prime.go", "document": "doc.yml", "by_model": False, "form": form.data}
    return DrawnForm(question, size=size, today=date(2026, 12, 28))


def screen(form: DrawnForm) -> str:
    return "\n".join("".join(text for text, _style in line) for line in form.lines(CLOCK))


def test_the_corpus_is_what_cof_draws(generator: ModuleType) -> None:
    assert generator.DRAWN.read_text(encoding="utf-8") == generator.recorded()


def test_random_keys_in_random_forms_look_the_same(generator: ModuleType) -> None:
    assert generator.GOLDEN.read_text(encoding="utf-8") == generator.at_random(1052, 300)


def test_what_one_sees_as_a_character_is_one() -> None:
    text = "é👩🏽‍🚀🇨🇭✌️漢a"
    assert clusters(text) == ["é", "👩🏽‍🚀", "🇨🇭", "✌️", "漢", "a"]
    assert width(text) == 1 + 2 + 2 + 2 + 2 + 1
    assert (cut(text, 6), cut_before(text, 6)) == ("é👩🏽‍🚀🇨🇭…", "…✌️漢a")
    assert (cut("abc", 3), cut("abc", 0)) == ("abc", "")


def test_a_letter_that_takes_two_cells_is_known_whatever_the_python() -> None:
    for code in (*range(0xA0, 0x3400), *range(0x1F300, 0x1F650)):
        char = chr(code)
        if unicodedata.east_asian_width(char) in "WF" and unicodedata.category(char) not in ("Mn", "Cn"):
            assert width(char) == 2, hex(code)


def test_lines_break_at_words_and_every_character_is_in_one() -> None:
    text = "one two  threeeeeee four\n\nlast"
    found = rows(text, 8)
    assert [text[start:end] for start, end in found] == ["one two  ", "threeeee", "ee four", "", "last"]
    assert wrapped("\ta\x1b[2J b\u202e", 20) == ["    a[2J b"]


def test_the_first_drafts_are_the_defaults() -> None:
    corpus = json.loads((ROOT / "tests/ask/forms.json").read_text(encoding="utf-8"))
    forms = [entry["form"] for entry in corpus["forms"] if "form" in entry]
    assert len(forms) > 30
    for form in forms:
        looked = look_at_drafts(form, first_drafts(form))
        defaults = default_answer(form)
        assert bool(looked.problems) is bool(defaults[1])
        if not looked.problems:
            assert check_answer(form, looked.answer) == defaults


def test_a_whole_form_with_the_keys_of_the_last_line() -> None:
    options = ["publish", "change"]
    fields = {
        "what": {"options": options, "page": "What Now"},
        "why": {"when": "what == 'change'", "page": "Why"},
    }
    form = drawn(title="Notes", fields=fields)
    assert "Why" not in screen(form)
    form.key(Key("text", "2"))
    assert " ■ What Now   □ Why   ✓ Submit " in screen(form)
    form.key(Key("enter"))
    assert "This needs an answer." in screen(form)
    form.key(Key("paste", "It is\nlong"))
    form.key(Key("enter"))
    assert "Your answers" in screen(form)
    assert form.key(Key("enter")) == Did("answer", {"what": "change", "why": "It is long"})
    # What isn't asked any more isn't sent.
    form.key(Key("shift+tab"))
    form.key(Key("shift+tab"))
    form.key(Key("text", "1"))
    assert form.key(Key("enter")) == Did("answer", {"what": "publish"})


def test_a_text_can_be_of_any_length() -> None:
    form = drawn(question="Which?", lines=3)
    form.key(Key("paste", "word " * 20_000))
    form.key(Key("text", "x"))
    assert "x" in screen(form)
    assert form.key(Key("enter")) == Did("answer", "word " * 20_000 + "x")


@pytest.mark.parametrize("lines", [1, 3])
def test_a_long_text_is_the_answer_as_it_was_typed(lines: int) -> None:
    """Only texts that are shown are cut, with a line that says so."""
    text = "word " * 50_000 + "end"
    form = drawn(question="Which?", lines=lines)
    form.key(Key("paste", text))
    assert form.text_to_edit() == text
    form.edited(f"{text}\x1b[2J{text}\n")
    assert form.key(Key("enter")) == Did("answer", f"{text}[2J{text}")


def test_typing_in_a_long_list_chooses_what_it_finds() -> None:
    names = [f"name {number}" for number in range(10)]
    form = drawn(fields={"a": {"options": names, "default": "name 0"}, "b": {"required": False}})
    form.key(Key("text", "7"))
    form.key(Key("tab"))
    form.key(Key("enter"))
    assert form.key(Key("enter")).answer == {"a": "name 7", "b": ""}


CITIES = ["Zürich", "Genève", "Basel", "Bern", "Lausanne", "Winterthur", "Luzern", "St. Gallen", "Lugano", "Biel"]


def typed(form: DrawnForm, text: str) -> None:
    for char in text:
        form.key(Key("text", char))


@pytest.mark.parametrize(("several", "own"), [(False, "Lisbon"), (True, "my own"), (True, "Lisbon")])
def test_what_no_option_of_a_long_list_has_is_an_answer_of_ones_own(several: bool, own: str) -> None:
    form = drawn(question="Which?", options=CITIES, other=True, type="array" if several else "string")
    typed(form, own)
    assert form.key(Key("enter")) == Did("answer", [own] if several else own)


@pytest.mark.parametrize("several", [False, True])
def test_a_typo_in_a_long_list_can_be_taken_back(several: bool) -> None:
    form = drawn(question="Which?", options=CITIES, other=True, type="array" if several else "string")
    typed(form, "zürx")
    assert "10 of 10" in screen(form)
    for _ in range(4):
        form.key(Key("backspace"))
    form.key(Key("up"))
    typed(form, "zür")
    assert "1 of 10" in screen(form)
    if several:
        form.key(Key("text", " "))
    assert form.key(Key("enter")) == Did("answer", ["Zürich"] if several else "Zürich")


def test_the_filter_of_a_long_list_leaves_an_answer_of_ones_own_alone() -> None:
    form = drawn(question="Which?", options=CITIES, other=True, default="Lisbon")
    form.key(Key("up"))
    typed(form, "Paris")
    assert form.key(Key("enter")) == Did("answer", "Paris")
    # In a list with an order, it can stand before the options.
    form = drawn(question="Which?", options=CITIES, other=True, type="array", order=True, default=["Lisbon"])
    form.key(Key("down"))
    typed(form, "bern ")
    assert form.key(Key("enter")) == Did("answer", ["Lisbon", "Bern"])
    form = drawn(question="Which?", options=CITIES, other=True, type="array", default=["Lisbon"])
    typed(form, "Porto")
    assert form.key(Key("enter")) == Did("answer", ["Lisbon", "Porto"])


def test_a_tick_in_a_long_list_empties_the_filter() -> None:
    form = drawn(question="Which?", options=CITIES, type="array")
    typed(form, "gen ")
    assert "10 of 10" in screen(form) and "❯ ■ Genève" in screen(form)
    typed(form, "ber ")
    assert form.key(Key("enter")) == Did("answer", ["Genève", "Bern"])


def page_of_a_book(size: tuple[int, int], *, details: int = 70, lines: int = 20) -> DrawnForm:
    text = "\n".join(f"line {number}" for number in range(1, details + 1))
    fields = {"wrong": {"question": "What is wrong?", "lines": lines}, "why": {"options": ["a", "b"]}}
    return drawn(size, title="Page 12", details=text, fields=fields)


def shown_details(form: DrawnForm) -> int:
    return screen(form).count("│ line ")


@pytest.mark.parametrize(("high", "count"), [(58, 37), (38, 17), (22, 4)])
def test_the_details_have_the_lines_that_the_form_leaves_free(high: int, count: int) -> None:
    form = page_of_a_book((110, high))
    assert shown_details(form) == count
    assert "Read All" in screen(form)
    if high >= 38:
        # Two more stay free outside of its size.
        assert len(form.lines(CLOCK)) == high - 2
    # Never taller than the text.
    form = page_of_a_book((110, high), details=3)
    assert shown_details(form) == 3
    assert "Read All" not in screen(form)


def test_a_box_grows_with_its_text_and_takes_the_lines_from_the_details() -> None:
    def box(form: DrawnForm) -> int:
        lines = form.lines(CLOCK)
        return sum(1 for line in lines if any(style == "field" for _text, style in line))

    form = page_of_a_book((110, 38))
    looks = [(box(form), shown_details(form), len(form.lines(CLOCK)))]
    for _ in range(14):
        form.key(Key("text", "x"))
        form.key(Key("text", "y"))
        looks.append((box(form), shown_details(form), len(form.lines(CLOCK))))
        form.key(Key("newline"))
    assert [box for box, _details, _all in looks] == [4, 4, 4, 4, 5, 6, 7, 8, 9, 10, 11, 12, 12, 12, 12]
    assert {(box + details, high) for box, details, high in looks} == {(21, 36)}
    assert box(page_of_a_book((110, 38), lines=2)) == 2


def test_a_long_text_is_put_into_lines_once(monkeypatch: pytest.MonkeyPatch) -> None:
    """It is drawn again with every key, and with the clock."""
    wrapped_texts = []

    def counted(text: str, most: int) -> list[tuple[int, int]]:
        wrapped_texts.append(text)
        return rows(text, most)

    monkeypatch.setattr("circuitry.ask.drawn.rows", counted)
    form = drawn(question="Which?", lines=3)
    form.key(Key("paste", "only here " * 1000))
    for key in (Key("up"), Key("left"), Key("up")):
        screen(form)
        form.key(key)
    assert wrapped_texts == ["only here " * 1000]


def test_a_list_is_put_in_order() -> None:
    form = drawn(question="Which?", type="array", options=["a", "b", "c"], order=True)
    for key in (Key("text", "1"), Key("text", "3"), Key("alt+up"), Key("alt+up")):
        form.key(key)
    assert form.key(Key("enter")) == Did("answer", ["c", "a"])
