"""Vector search tool plugin via chromadb.

Optional dep: ``chromadb``. Install with
``pip install circuitry-cof[vector_search]``.

Persistent storage is on by default — collections survive across runs.
Override ``persist_path`` to share the store across orchestrations or
point at an existing index.
"""

from __future__ import annotations

import importlib.util
import uuid
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from ..preflight import CheckResult
from .base import ToolResult, _as_int
from .tool_params import Mode, OneOf, Param, ToolParams

_DEFAULT_PERSIST = "./.chromadb"


def _client(persist_path: str) -> Any:
    import chromadb  # type: ignore[import-not-found]

    persist_dir = Path(persist_path).expanduser()
    persist_dir.mkdir(parents=True, exist_ok=True)
    return chromadb.PersistentClient(path=str(persist_dir))


def _given(params: dict[str, Any], name: str, kind: type, *, mode: str) -> Any:
    """``params[name]``, a list or a mapping as *kind* says, or ``None`` where it
    isn't there. One of another kind is an error: without a filter, more would be
    found or deleted than was meant."""
    value = params.get(name)
    if value is not None and not isinstance(value, kind):
        wanted = "list" if kind is list else "mapping"
        raise ValueError(
            f"vector_search {mode}: params[{name!r}] must be a {wanted}, got "
            f"{type(value).__name__}. A template gives a text; "
            f"{{from: <path>}} passes a {wanted} as it is."
        )
    return value


def _request(mode: str, params: dict[str, Any]) -> dict[str, Any]:
    """What to give the collection's method of the same name as *mode*."""
    if mode == "add":
        documents = params.get("documents")
        if not isinstance(documents, list) or not all(isinstance(d, str) for d in documents):
            raise ValueError("vector_search add: params['documents'] must be list[str].")
        request: dict[str, Any] = {"documents": list(documents)}
        for name in ("ids", "embeddings", "metadatas"):
            entries = _given(params, name, list, mode=mode)
            if entries is None:
                continue
            if name == "embeddings" and entries and not isinstance(entries[0], list):
                entries = [entries]  # The vector of the one document.
            if len(entries) != len(documents):
                raise ValueError(
                    f"vector_search add: params[{name!r}] needs one entry for each of the "
                    f"{len(documents)} documents, got {len(entries)}."
                )
            request[name] = [str(i) for i in entries] if name == "ids" else entries
        request.setdefault("ids", [str(uuid.uuid4()) for _ in documents])
        return request

    if mode == "query":
        top_k = _as_int(params.get("top_k"), param="vector_search: params['top_k']")
        request = {"n_results": top_k or 5}
        where = _given(params, "where", dict, mode=mode)
        if where is not None:
            request["where"] = where
        if isinstance(params.get("query_text"), str):
            request["query_texts"] = [params["query_text"]]
        elif isinstance(params.get("query_embedding"), list):
            request["query_embeddings"] = [params["query_embedding"]]
        else:
            raise ValueError(
                "vector_search query: provide params['query_text'] or "
                "params['query_embedding']."
            )
        return request

    if mode == "delete":
        request = {}
        ids = _given(params, "ids_to_delete", list, mode=mode)
        where = _given(params, "where", dict, mode=mode)
        if ids is not None:
            request["ids"] = [str(i) for i in ids]
        if where is not None:
            request["where"] = where
        if not request:
            raise ValueError(
                "vector_search delete: provide params['ids_to_delete'] or ['where']."
            )
        return request

    if mode == "count":
        return {}
    raise ValueError(f"vector_search: unknown mode {mode!r}")


PARAMS = ToolParams(
    group="Meaning and decisions",
    about="Searches by meaning.",
    modes=(
        Mode("add", "Puts texts into a collection."),
        Mode("query", "Gives the texts whose meaning is closest."),
        Mode("delete", "Takes texts out of a collection."),
        Mode("count", "Says how many texts there are."),
    ),
    default_mode="query",
    takes=(
        Param("collection", "text", "The name of the collection. It is made when it isn't there.", needed=True),
        Param("persist_path", "text", "The folder that the collections are kept in.", default=_DEFAULT_PERSIST, takes_too=("any",)),
        Param("documents", "list[text]", "The texts to add.", modes=("add",), needed=True),
        Param("ids", "list[text]", "A name for each of the `documents`, in the same order and as many.", modes=("add",), default_about="made up", any_entries=True),
        Param("embeddings", "list", "The vector of each of the `documents`, for instance from `embed`.", modes=("add",), default_about="computed with a small model, which is downloaded the first time"),
        Param("metadatas", "list[mapping]", "Facts about each of the `documents`, which `where` can then ask for.", modes=("add",), default_about="none", any_entries=True),
        Param("query_text", "text", "What to look for.", modes=("query",)),
        Param("query_embedding", "list[number]", "What to look for, as a vector.", modes=("query",), any_entries=True),
        Param("top_k", "int", "How many to give at most, the closest first.", modes=("query",), default=5),
        Param("where", "mapping", "Only texts with these facts, such as `{year: 2026}`.", modes=("query", "delete"), default_about="all of them"),
        Param("ids_to_delete", "list[text]", "The names of the texts to take out.", modes=("delete",), any_entries=True),
    ),
    one_of=(
        OneOf(("query_text", "query_embedding"), modes=("query",), more="first"),
        OneOf(("ids_to_delete", "where"), modes=("delete",), more="all"),
    ),
    extra="vector_search",
    example="""
- type: tool
  name: closest
  provider: vector_search
  params:
    mode: query
    collection: notes
    query_text: "how to reset a password"
    top_k: 3
""",
)


@dataclass(frozen=True)
class VectorSearchPlugin:
    name: str = "vector_search"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        del timeout_seconds
        try:
            import chromadb  # type: ignore[import-not-found]
            del chromadb
        except ImportError as exc:
            raise RuntimeError(
                "vector_search: chromadb not installed. "
                "Install with: pip install chromadb"
            ) from exc

        collection_name = params.get("collection")
        if not isinstance(collection_name, str) or not collection_name:
            raise ValueError("vector_search requires params['collection'].")
        persist_path = str(params.get("persist_path") or _DEFAULT_PERSIST)
        mode = str(params.get("mode") or "query").lower()
        request = _request(mode, params)
        # From here on there is a folder with the collection in it.
        collection = _client(persist_path).get_or_create_collection(name=collection_name)

        value: Any
        if mode == "add":
            collection.add(**request)
            value = {"added": len(request["documents"]), "ids": request["ids"]}

        elif mode == "query":
            response = collection.query(**request)
            # chromadb returns parallel lists wrapped in outer lists; flatten
            # the single-query case for friendlier consumption.
            ids = (response.get("ids") or [[]])[0]
            documents = (response.get("documents") or [[None] * len(ids)])[0]
            metadatas = (response.get("metadatas") or [[None] * len(ids)])[0]
            distances = (response.get("distances") or [[None] * len(ids)])[0]
            value = [
                {
                    "id": ids[i],
                    "document": documents[i],
                    "metadata": metadatas[i],
                    "distance": distances[i],
                }
                for i in range(len(ids))
            ]

        elif mode == "delete":
            collection.delete(**request)
            value = {"deleted": request.get("ids") or "via_where"}

        else:
            value = {"count": collection.count()}

        return ToolResult(
            value=value,
            raw={"collection": collection_name, "mode": mode, "persist_path": persist_path},
            stdout=None, stderr=None, exit_code=None,
        )

    def check(self) -> CheckResult:
        if importlib.util.find_spec("chromadb") is None:
            return CheckResult(
                ok=False,
                missing=["library:chromadb"],
                message="pip install chromadb",
            )
        return CheckResult(ok=True, missing=[])
