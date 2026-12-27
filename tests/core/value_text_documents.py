"""Random `inline:` children with values that look like tags once YAML has read
them (#1096). `test_child_templates.py` runs them, and electricity's tests the
same ones (`electricity/scripts/generate_value_text_corpus.py`)."""

from __future__ import annotations

import random
from typing import Any

#: What the child's first step has. A value that reads it was run as a template.
SECRET = "SECRET"

_TAGS = (
    "{{prime.a.value}}",
    "{{{a.value}}}",
    "{{&a.value}}",
    "{{> a}}",
    "{{#prime.a}}{{value}}{{/prime.a}}",
    "{{=<% %>=}}<%prime.a.value%>",
)
_BRACES = ("{", "{", "{", r"\x7b", r"\x7B", r"\u007b", r"\U0000007b", "{\\\n" + 40 * " ")
_AROUND = (
    "{0}",
    "{0}",
    "text {0} {0}",
    '"{0}"',
    "'{0}'",
    '" {0}',
    "{0}\n" + 40 * " " + "{0}",
    "{0}\"}}\n" + 40 * " " + "- {{type: yield, name: z, template: \"{0}",
)
#: The five styles of a scalar; `%s` is what the author writes in it.
_STYLES = ("%s", "'%s'", '"%s"', "|\n    %s", ">-\n    %s")
_BEFORE = ("", "", "Facts: ", "{", "{ ", r"\x7b")
_AFTER = ("", "", " {{prime.a.meta.none}}", "{{prime.k.value}}", "{{k.value}}", "}", " {{{input.v0}}}")


def _value(rand: random.Random) -> str:
    tag = rand.choice(_TAGS)
    spelled = "".join(rand.choice(_BRACES) if one == "{" else one for one in tag)
    return rand.choice(_AROUND).format(spelled)


def _indented(text: str, by: int) -> str:
    return text.replace("\n", "\n" + by * " ")


def _child(rand: random.Random, depth: int) -> tuple[str, dict[str, str]]:
    """The text of a child, and what of it can be read from outside."""
    steps = [
        f"{{type: yield, name: a, template: {SECRET}}}",
        "{type: yield, name: k, template: K}",
    ]
    outputs = {}
    for number in range(rand.randint(1, 2)):
        style = rand.choice(_STYLES)
        # Without quotes around it, `&quot;` would be an anchor.
        tag = rand.choice(("{{input.v%d}}", "{{{input.v%d}}}")[style == "%s" :])
        scalar = style % (rand.choice(_BEFORE) + tag % rand.randrange(3) + rand.choice(_AFTER))
        kind = rand.randrange(3)
        head = f"type: yield\n  name: s{number}\n  template: "
        if kind == 1:
            head = (
                f"type: tool\n  name: s{number}\n  provider: json\n"
                "  params:\n    mode: stringify\n    input: "
            )
            scalar = _indented(scalar, 2)
        elif kind == 2:
            head = (
                f"type: if\n  name: s{number}\n  if: {{mode: cel, expr: 'true'}}\n"
                "  then:\n  - type: yield\n    name: t\n    template: "
            )
            scalar = _indented(scalar, 2)
            outputs[f"t{number}"] = f"prime.s{number}.t.value"
        steps.append(head + scalar)
        outputs[f"s{number}"] = f"prime.s{number}.value"
    if depth:
        inner, below = _child(rand, depth - 1)
        text = f"|\n    {_indented(inner, 4)}\n  outputs: {_flow(below)}"
        steps.append(f"type: use\n  name: u\n  inline: {text}")
        outputs |= {f"u_{name}": f"prime.u.value.{name}" for name in below}
    return "effects:\n" + "\n".join(f"- {step}" for step in steps), outputs


def _flow(outputs: dict[str, str]) -> str:
    return "{" + ", ".join(f"{name}: {path}" for name, path in outputs.items()) + "}"


def value_text_document(seed: int) -> dict[str, Any]:
    """Ten children beside each other. One whose text is no document any more,
    with the values in it, fails by itself."""
    rand = random.Random(seed)
    effects = []
    for number in range(10):
        inline, outputs = _child(rand, rand.choice((0, 0, 1, 2)))
        effects.append(
            {
                "type": "use",
                "name": f"c{number}",
                "on_error": "continue",
                "allow_tools": ["json"],
                "inline": inline,
                "outputs": outputs,
            }
        )
    inputs = {f"v{n}": {"type": "string", "default": _value(rand)} for n in range(3)}
    return {"interface": {"inputs": inputs}, "effects": effects}
