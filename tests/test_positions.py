"""``core.positions``: a node covers its own characters, and a scalar's text
leads back to them. ``electricity``'s ``positions_corpus.rs`` compares the
same places over many more texts and every bundled document."""

from __future__ import annotations

import pytest
import yaml

from circuitry.core.positions import compose_with_positions


def test_a_key_and_a_value_cover_their_own_characters_in_the_file_as_it_is():
    given = "\ufeffé: x # c\r\nb: |\r\n  one\r\n\r\nc: [1, 2]\r\n"
    document = compose_with_positions(given)
    raw = given.encode()
    found = []
    for pair in document.root.pairs:
        for node in pair:
            span = document.span(node)
            found.append(
                (
                    span.start.line,
                    span.start.column,
                    raw[span.start.offset : span.end.offset].decode(),
                )
            )
    assert found == [
        (0, 0, "é"),
        (0, 3, "x"),
        (1, 0, "b"),
        (1, 3, "|\r\n  one"),
        (4, 0, "c"),
        (4, 3, "[1, 2]"),
    ]


def test_an_alias_is_where_it_is_used_and_leads_to_what_it_stands_for():
    document = compose_with_positions("a: &x {k: 1}\nb: *x\nc:\n  <<: *x\n")
    alias = document.root.pairs[1][1]
    assert document.text[alias.start : alias.end] == "*x"
    assert alias.resolved.pairs[0][1].text == "1"
    assert document.root.pairs[2][1].pairs[0][0].is_merge_key


@pytest.mark.parametrize(
    ("text", "words"),
    [
        ("a: |\n\n    one\n      two é\n\n    three\n", ["one", "  two é", "three"]),
        ("a: >-\n  one\n  two\n\n\n  three\n    four\n", ["one", "two", "three", "  four"]),
        ("a: 'it''s one\n  two'\n", ["s one", "two"]),
        ('a: "\\u00e9 one\\n \\"two\\\n   \\ three\n\n  four"\n', [" one", "two", "three", "four"]),
    ],
)
def test_a_place_in_a_scalars_text_leads_back_to_the_file(text, words):
    document = compose_with_positions(text)
    node = document.root.pairs[0][1]
    for word in words:
        at = node.text.index(word)
        start, end = document.text_map(node).source(at, at + len(word))
        assert document.text[start:end] == word


def test_an_empty_text_has_no_root_and_a_broken_one_raises():
    assert compose_with_positions("# nothing\n").root is None
    with pytest.raises(yaml.YAMLError):
        compose_with_positions("a: [1, 2")
