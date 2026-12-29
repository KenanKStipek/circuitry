"""XML tool plugin via lxml.

Optional dep: ``lxml``. Install with ``pip install circuitry-cof[xml]``.

Returns:
  - parse → tag/attrib/text dict tree.
  - xpath → list of matched nodes (each as tag/attrib/text dict, or
    string for attribute / text() results).
  - to_string → serialised XML as a string.
"""

from __future__ import annotations

import importlib.util
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from ..preflight import CheckResult
from .base import ToolResult, _as_bool
from .tool_params import Mode, Param, ToolParams


def _node_to_dict(node: Any) -> dict[str, Any]:
    return {
        "tag": str(node.tag),
        "attrib": dict(node.attrib.items()),
        "text": node.text or "",
        "children": [_node_to_dict(c) for c in list(node)],
    }


def _parser(etree: Any) -> Any:
    """A parser that opens nothing the text names. By default lxml before 5.0
    reads the file behind an external entity into the document (#1004)."""

    class Nothing(etree.Resolver):  # type: ignore[misc]
        def resolve(self, url: str, public_id: str, context: Any) -> Any:
            # Not `resolve_empty`: 4.9 then goes on to open the file.
            return self.resolve_string("", context)

    parser = etree.XMLParser(no_network=True, load_dtd=False)
    parser.resolvers.add(Nothing())
    return parser


PARAMS = ToolParams(
    group="Pictures, sound and documents",
    about="Reads and queries XML.",
    modes=(
        Mode("parse", "Gives the whole document as data: each element with its `tag`, `attrib`, `text` and `children`."),
        Mode("xpath", "Gives the parts that an XPath expression finds."),
        Mode("to_string", "Gives the document as text again."),
    ),
    default_mode="parse",
    takes=(
        Param("input", "text", "The XML, or the path of a file (see `from_path`).", needed=True),
        Param("from_path", "bool", "`input` is the path of a file to read.", default=False),
        Param("xpath", "text", "Which parts, such as `//item/title`.", modes=("xpath",), needed=True),
        Param("namespaces", "mapping", "The namespaces that `xpath` uses: each prefix, and its address.", modes=("xpath",), default_about="none"),
        Param("pretty", "bool", "Puts each element on a line of its own.", modes=("to_string",), default=False),
    ),
    extra="xml",
    example="""
- type: tool
  name: titles
  provider: xml
  params:
    mode: xpath
    input: "<list><item><title>One</title></item></list>"
    xpath: //item/title
""",
)


@dataclass(frozen=True)
class XmlPlugin:
    name: str = "xml"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        del timeout_seconds
        try:
            from lxml import etree  # type: ignore[import-not-found]
        except ImportError as exc:
            raise RuntimeError(
                "xml: lxml not installed. Install with: pip install lxml"
            ) from exc

        mode = str(params.get("mode") or "parse").lower()
        from_path = _as_bool(params.get("from_path"))
        text = params.get("input")
        if not isinstance(text, str):
            raise ValueError("xml requires params['input'] as a string.")
        if from_path:
            xml_bytes = Path(text).expanduser().read_bytes()
        else:
            xml_bytes = text.encode("utf-8")

        try:
            tree = etree.fromstring(xml_bytes, _parser(etree))
        except etree.XMLSyntaxError as exc:
            raise ValueError(f"xml: parse failed: {exc}") from exc

        if mode == "parse":
            value: Any = _node_to_dict(tree)
        elif mode == "xpath":
            xpath_expr = params.get("xpath")
            if not isinstance(xpath_expr, str) or not xpath_expr:
                raise ValueError("xml: xpath mode requires params['xpath'].")
            namespaces = params.get("namespaces") or {}
            try:
                results = tree.xpath(xpath_expr, namespaces=namespaces)
            except etree.XPathEvalError as exc:
                raise ValueError(f"xml: invalid xpath: {exc}") from exc
            value = []
            for r in results:
                if hasattr(r, "tag"):
                    value.append(_node_to_dict(r))
                else:
                    value.append(str(r))
        elif mode == "to_string":
            pretty = _as_bool(params.get("pretty"))
            value = etree.tostring(tree, pretty_print=pretty).decode("utf-8")
        else:
            raise ValueError(f"xml: unknown mode {mode!r}")

        return ToolResult(
            value=value,
            raw={"mode": mode},
            stdout=None, stderr=None, exit_code=None,
        )

    def check(self) -> CheckResult:
        if importlib.util.find_spec("lxml") is None:
            return CheckResult(
                ok=False,
                missing=["library:lxml"],
                message="pip install lxml",
            )
        return CheckResult(ok=True, missing=[])
