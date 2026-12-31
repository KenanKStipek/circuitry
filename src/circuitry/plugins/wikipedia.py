"""Wikipedia article fetch tool plugin via wikipedia-api.

Optional dep: ``wikipedia-api``. Install with
``pip install circuitry-cof[wikipedia]``.

The effect's ``timeout_seconds`` is forwarded to the underlying ``httpx``
client as its per-request timeout (its own default is 10s) — it bounds
each socket operation, not the call as a whole. Retries are disabled
(``max_retries=0``): wikipedia-api retries transient errors up to 3 times
with exponential backoff by default, which would let a single effect take
up to roughly 4x the budget plus backoff time; the effect's own
``on_error``/retry handling is the place to re-run a failed lookup.

A missing page is not a tool failure: ``ok`` stays ``True``, ``value`` is
``None``, and ``raw["exists"]`` is ``False`` — check that, not ``on_error``.
``exit_code`` is always ``None``; this plugin issues no process.
"""

from __future__ import annotations

import importlib.util
from dataclasses import dataclass
from typing import Any

from ..core.output_limit import held_to_limit
from ..preflight import CheckResult
from .base import ToolResult
from .tool_params import WRITTEN_AS_TEXT, Mode, Param, ToolParams


def _walk_sections(sections: Any) -> list[dict[str, Any]]:
    return [
        {
            "title": section.title,
            "text": section.text,
            "subsections": _walk_sections(section.sections),
        }
        for section in sections or []
    ]


_DEFAULT_UA = "circuitry/0.1 (https://github.com/kenankstipek/circuitry)"

PARAMS = ToolParams(
    group="The internet",
    about="Reads a Wikipedia article.",
    modes=(
        Mode("summary", "Gives the first paragraphs."),
        Mode("text", "Gives the whole article as text."),
        Mode("sections", "Gives the article section by section, each with its title."),
    ),
    default_mode="summary",
    takes=(
        Param("title", "text", "The title of the article. An article that isn't there gives `null`.", needed=True),
        Param("language", "text", "Which Wikipedia, by the code of its language, such as `de`.", default="en", takes_too=WRITTEN_AS_TEXT, strict=True),
        Param("user_agent", "text", "What to tell Wikipedia about who asks. Its rules want a name and an address.", default=_DEFAULT_UA, takes_too=WRITTEN_AS_TEXT, strict=True),
    ),
    extra="wikipedia",
    example="""
- type: tool
  name: about_bees
  provider: wikipedia
  params:
    title: Honey bee
""",
)


@dataclass(frozen=True)
class WikipediaPlugin:
    name: str = "wikipedia"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        try:
            import wikipediaapi  # type: ignore[import-not-found]
        except ImportError as exc:
            raise RuntimeError(
                "wikipedia: wikipedia-api not installed. "
                "Install with: pip install wikipedia-api"
            ) from exc

        title = params.get("title")
        if not isinstance(title, str) or not title.strip():
            raise ValueError("wikipedia requires params['title'].")
        language = str(params.get("language") or "en")
        mode = str(params.get("mode") or "summary").lower()
        if mode not in PARAMS.mode_names:
            raise ValueError(f"wikipedia: unknown mode {mode!r}")
        ua = str(params.get("user_agent") or _DEFAULT_UA)

        # Forwarded to the underlying httpx client; wikipedia-api defaults
        # this to 10s on its own, which the effect's budget should control.
        wiki = wikipediaapi.Wikipedia(
            user_agent=ua, language=language, timeout=timeout_seconds, max_retries=0
        )
        page = wiki.page(title.strip())
        if not page.exists():
            return ToolResult(
                value=None,
                raw={"title": title, "language": language, "exists": False},
                stdout=None, stderr=f"page not found: {title}", exit_code=None,
            )

        if mode == "summary":
            value: Any = held_to_limit(page.summary, "wikipedia: the summary")
        elif mode == "text":
            value = held_to_limit(page.text, "wikipedia: the page")
        else:
            value = _walk_sections(page.sections)

        return ToolResult(
            value=value,
            raw={
                "title": title,
                "language": language,
                "mode": mode,
                "url": page.fullurl,
            },
            stdout=None, stderr=None, exit_code=None,
        )

    def check(self) -> CheckResult:
        if importlib.util.find_spec("wikipediaapi") is None:
            return CheckResult(
                ok=False,
                missing=["library:wikipedia-api"],
                message="pip install wikipedia-api",
            )
        return CheckResult(ok=True, missing=[])
