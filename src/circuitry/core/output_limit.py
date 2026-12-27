"""How much one tool step may bring back (#1093): ``max_output_mb``.

A step's own ``params.max_output_mb`` wins, then
``runtime.plugins.<tool>.max_output_mb``, then ``runtime.plugins.max_output_mb``,
then :data:`DEFAULT_MAX_OUTPUT_MB`. It holds for each stream of a program
(``core.cancellation.run_tracked``) and for a body or a file a tool keeps in
memory (:func:`read_limited`, :func:`read_file_limited`), which read the limit
of the step that runs now (:func:`step_output_limit`). There is none outside a
tool step: a model's reply has its own limits.
"""

from __future__ import annotations

import http.client
import io
import math
import re
from collections.abc import Callable, Iterator, Mapping
from contextlib import contextmanager
from contextvars import ContextVar
from dataclasses import dataclass
from pathlib import Path
from typing import Any

MAX_OUTPUT_MB = "max_output_mb"
DEFAULT_MAX_OUTPUT_MB = 10
BYTES_PER_MB = 1024 * 1024

#: Ends the ``meta.stdout``/``meta.stderr`` of a program stopped at the limit.
CUT_MARK = "\n[cut here: more than {limit} came]"

_READ_CHUNK_BYTES = 64 * 1024

#: Counts as no limit: what a larger number of megabytes is held to.
_MOST_MB = 1 << 40

#: A number a template rendered.
_NUMBER_TEXT = re.compile(r"[0-9]+(?:\.[0-9]+)?")


@dataclass(frozen=True)
class OutputLimit:
    """The limit of one step: :attr:`mb` as it was written, and the setting
    that raises it."""

    mb: int | float = DEFAULT_MAX_OUTPUT_MB
    raised_with: str = f"params.{MAX_OUTPUT_MB}"

    @property
    def max_bytes(self) -> int:
        return max(1, int(min(self.mb, _MOST_MB) * BYTES_PER_MB))

    def __str__(self) -> str:
        whole = isinstance(self.mb, int) or self.mb.is_integer()
        return f"{int(self.mb) if whole else self.mb} MB"


class OutputLimitExceeded(RuntimeError):
    """A step brought back more than its limit. ``core.tool`` never retries it:
    it would be the same again. *printed* is what a stopped program had printed,
    by stream, the one that went over (*cut*) cut at the limit."""

    def __init__(
        self,
        what: str,
        limit: OutputLimit,
        *,
        ending: str = "",
        printed: Mapping[str, str] | None = None,
        cut: str | None = None,
    ) -> None:
        super().__init__(
            f"{what} more than {limit}, the limit for one step{ending}. "
            f"Bring back less, or raise the limit with {limit.raised_with}."
        )
        self.limit = limit
        self.printed = printed or {}
        self.cut = cut

    def recorded(self, stream: str, scrub: Callable[[str], str]) -> str | None:
        """``meta.<stream>`` of the failed step, with a sign where it was cut."""
        text = self.printed.get(stream)
        if text is None:
            return None
        return scrub(text) + (CUT_MARK.format(limit=self.limit) if stream == self.cut else "")


_step_limit: ContextVar[OutputLimit | None] = ContextVar("step_output_limit", default=None)


def step_output_limit() -> OutputLimit | None:
    """The limit of the tool step that runs now, or ``None`` outside one."""
    return _step_limit.get()


@contextmanager
def output_limited_to(limit: OutputLimit | None) -> Iterator[None]:
    """Hold what runs inside to *limit*; ``None`` holds it to none."""
    token = _step_limit.set(limit)
    try:
        yield
    finally:
        _step_limit.reset(token)


def _megabytes(value: Any, where: str) -> int | float:
    number: Any = value
    if isinstance(value, str) and _NUMBER_TEXT.fullmatch(value.strip()):
        text = value.strip()
        number = float(text) if "." in text else int(text)
    if (
        isinstance(number, bool)
        or not isinstance(number, (int, float))
        or (isinstance(number, float) and not math.isfinite(number))
        or number <= 0
    ):
        raise ValueError(f"{where} must be a number of megabytes over 0, got {value!r}.")
    return number


def resolve_output_limit(
    params: Mapping[str, Any],
    *,
    provider: str,
    runtime_config: Mapping[str, Any],
    limited: bool,
) -> OutputLimit:
    """The limit of a step of tool *provider*. The *params* of a *limited*
    document may lower what the config says, never raise it."""
    plugins = runtime_config.get("plugins")
    plugins = plugins if isinstance(plugins, Mapping) else {}
    of_tool = plugins.get(provider)
    of_tool = of_tool if isinstance(of_tool, Mapping) else {}
    if of_tool.get(MAX_OUTPUT_MB) is not None:
        where = f"runtime.plugins.{provider}.{MAX_OUTPUT_MB}"
        configured = _megabytes(of_tool[MAX_OUTPUT_MB], where)
    elif plugins.get(MAX_OUTPUT_MB) is not None:
        configured = _megabytes(plugins[MAX_OUTPUT_MB], f"runtime.plugins.{MAX_OUTPUT_MB}")
    else:
        configured = DEFAULT_MAX_OUTPUT_MB
    of_step = params.get(MAX_OUTPUT_MB)
    own = configured if of_step is None else _megabytes(of_step, f"params.{MAX_OUTPUT_MB}")
    if limited and own >= configured:
        return OutputLimit(configured, f"runtime.plugins.{provider}.{MAX_OUTPUT_MB} in the config")
    return OutputLimit(own)


def read_limited(stream: Any, what: str, *, declared: Any = None) -> bytes:
    """All of *stream*'s ``read(size)``, up to the step's limit: *declared* (a
    ``Content-Length`` or a file's size) over it is refused before anything is
    read. *what* starts the error: ``the response body``."""
    limit = step_output_limit()
    if limit is None:
        return bytes(stream.read())
    text = str(declared).strip() if declared is not None else ""
    if text.isascii() and text.isdigit() and int(text) > limit.max_bytes:
        raise OutputLimitExceeded(f"{what} has {int(text)} bytes,", limit)
    kept = bytearray()
    while chunk := stream.read(min(_READ_CHUNK_BYTES, limit.max_bytes + 1 - len(kept))):
        kept += chunk
        if len(kept) > limit.max_bytes:
            raise OutputLimitExceeded(f"{what} has", limit)
    return bytes(kept)


def read_limited_body(response: Any, what: str = "the response body") -> bytes:
    """An ``http.client`` *response*'s body, up to the step's limit. Its
    ``length`` is the ``Content-Length`` of a body that comes, so not the one
    in the answer to a ``HEAD``."""
    declared = getattr(response, "length", None)
    body = read_limited(response, what, declared=declared)
    if isinstance(declared, int) and len(body) < declared:
        # What a read without a size raises for a connection cut short.
        raise http.client.IncompleteRead(body, declared - len(body))
    return body


def limited_requests() -> dict[str, Any]:
    """What a call of the ``requests`` library is given beside its own
    arguments to hold each body to the step's limit. A hook reads them, since
    ``requests`` reads a redirect's body whole before it follows it, and runs
    the hooks before that."""
    if step_output_limit() is None:
        return {}
    return {"stream": True, "hooks": {"response": _read_requests_body}}


def _read_requests_body(response: Any, **_: Any) -> None:
    """Read *response*'s body, up to the step's limit: what it unpacks to, not
    what came over the wire."""
    from requests.exceptions import ChunkedEncodingError, ContentDecodingError

    limit = step_output_limit()
    if limit is None:
        return
    declared = getattr(response.raw, "length_remaining", None)
    kept = bytearray()
    try:
        if isinstance(declared, int) and declared > limit.max_bytes:
            raise OutputLimitExceeded(f"the response body has {declared} bytes,", limit)
        for chunk in response.iter_content(_READ_CHUNK_BYTES):
            kept += chunk
            if len(kept) > limit.max_bytes:
                raise OutputLimitExceeded("the response body has", limit)
    except OutputLimitExceeded:
        # Nothing else closes a connection whose body is not read to its end.
        response.close()
        raise
    except (ChunkedEncodingError, ContentDecodingError):
        # As ``requests`` does itself, a redirect with a broken body is followed.
        if not response.is_redirect:
            raise
    response._content = bytes(kept)


def held_to_limit(text: str, what: str) -> str:
    """*text*, which a library read whole, unless it is over the step's limit."""
    limit = step_output_limit()
    if limit is not None and len(text.encode("utf-8", "replace")) > limit.max_bytes:
        raise OutputLimitExceeded(f"{what} has", limit)
    return text


def read_file_limited(path: Path, tool: str) -> bytes:
    """The bytes of the file at *path*, up to the step's limit."""
    with open(path, "rb") as handle:
        return read_limited(handle, f"{tool}: {path}", declared=path.stat().st_size)


def decode_text(data: bytes, encoding: str) -> str:
    """*data* as ``Path.read_text`` gives a file with those bytes."""
    return io.TextIOWrapper(io.BytesIO(data), encoding=encoding).read()
