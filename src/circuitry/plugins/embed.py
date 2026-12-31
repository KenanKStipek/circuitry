"""Text embedding tool plugin via sentence-transformers.

Optional dep: ``sentence-transformers``. Install with
``pip install circuitry-cof[embed]``.

The first call with a given ``model`` triggers a model download
(hundreds of MB; cached under ``~/.cache/huggingface``). For latency-
sensitive paths, warm the model with a no-op call at startup.

Returns ``value`` = list of float lists. When ``input`` is a single
string, returns a single embedding (still wrapped in a list of length 1
to keep the type stable for downstream consumers).
"""

from __future__ import annotations

import importlib.util
from dataclasses import dataclass
from typing import Any

from ..preflight import CheckResult
from .base import ToolResult, _as_bool
from .tool_params import WRITTEN_AS_TEXT, Param, ToolParams

_DEFAULT_MODEL = "sentence-transformers/all-MiniLM-L6-v2"

# Tiny in-process cache: model name → SentenceTransformer instance.
# Avoids reloading the same model across plugin invocations within a run.
_MODEL_CACHE: dict[str, Any] = {}


def _resolve_model(model_name: str, device: str | None) -> Any:
    cache_key = f"{model_name}@{device or 'auto'}"
    if cache_key not in _MODEL_CACHE:
        from sentence_transformers import (
            SentenceTransformer,  # type: ignore[import-not-found]
        )

        _MODEL_CACHE[cache_key] = SentenceTransformer(
            model_name, device=device
        )
    return _MODEL_CACHE[cache_key]


PARAMS = ToolParams(
    group="Meaning and decisions",
    about="Turns text into vectors.",
    takes=(
        Param("input", "text | list[text]", "The text, or several of them. The result is always a list with one vector for each.", needed=True),
        Param("model", "text", "Which model, by its name on Hugging Face. It is downloaded the first time.", default=_DEFAULT_MODEL, takes_too=WRITTEN_AS_TEXT, strict=True),
        Param("normalize", "bool", "Makes all vectors equally long, so that they can be compared.", default=True),
        Param("device", "text", "Where to compute: `cpu`, `cuda` (a graphics card from NVIDIA) or `mps` (a Mac's).", default_about="the fastest that is there", leaves_out=True),
    ),
    extra="embed",
    example="""
- type: tool
  name: vectors
  provider: embed
  params:
    input: ["a cat on the sofa", "a dog in the garden"]
""",
)


@dataclass(frozen=True)
class EmbedPlugin:
    name: str = "embed"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        del timeout_seconds
        try:
            import sentence_transformers  # type: ignore[import-not-found]
            del sentence_transformers
        except ImportError as exc:
            raise RuntimeError(
                "embed: sentence-transformers not installed. "
                "Install with: pip install sentence-transformers"
            ) from exc

        text_input = params.get("input")
        if isinstance(text_input, str):
            texts = [text_input]
            single = True
        elif isinstance(text_input, list) and all(
            isinstance(t, str) for t in text_input
        ):
            texts = list(text_input)
            single = False
        else:
            raise ValueError(
                "embed: params['input'] must be a string or list of strings."
            )
        model_name = str(params.get("model") or _DEFAULT_MODEL)
        normalize = _as_bool(params.get("normalize"), default=True)
        device = params.get("device")

        model = _resolve_model(
            model_name, device if isinstance(device, str) else None
        )
        embeddings = model.encode(
            texts, normalize_embeddings=normalize, convert_to_numpy=True
        )
        # numpy arrays don't JSON-serialize cleanly — coerce to list[list[float]].
        vectors = [list(map(float, row)) for row in embeddings]

        return ToolResult(
            value=vectors,
            raw={
                "model": model_name,
                "count": len(vectors),
                "dimensions": len(vectors[0]) if vectors else 0,
                "single_input": single,
            },
            stdout=None, stderr=None, exit_code=None,
        )

    def check(self) -> CheckResult:
        if importlib.util.find_spec("sentence_transformers") is None:
            return CheckResult(
                ok=False,
                missing=["library:sentence-transformers"],
                message="pip install sentence-transformers",
            )
        return CheckResult(ok=True, missing=[])
