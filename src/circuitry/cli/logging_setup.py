"""CLI logging: make the library's own warnings visible on stderr.

``circuitry/__init__.py`` attaches a ``NullHandler`` to the ``circuitry``
logger for embedding callers, which otherwise swallows every
``logger.warning()`` in the library (a malformed config, a failed template
render, a plugin hook failure, ...). The CLI adds a real handler on top.
"""

from __future__ import annotations

import logging
import sys
from typing import TYPE_CHECKING, TextIO

from ..output import others_write, without_controls

_LOGGER_NAME = "circuitry"
_handler: logging.Handler | None = None

if TYPE_CHECKING:
    _StreamHandler = logging.StreamHandler[TextIO]
else:
    # Python 3.10 can't subscript it.
    _StreamHandler = logging.StreamHandler


class _PlainFormatter(logging.Formatter):
    """A record as text that a terminal only shows."""

    def format(self, record: logging.LogRecord) -> str:
        return without_controls(super().format(record))


class _StderrHandler(_StreamHandler):
    def emit(self, record: logging.LogRecord) -> None:
        others_write()
        super().emit(record)


def configure_cli_logging(*, verbose: bool = False) -> None:
    """(Re-)attach a stderr handler to the ``circuitry`` logger.

    ``WARNING`` by default, ``INFO`` under ``--verbose``. Writes to stderr
    only, so ``--json``/``--print`` stdout stays machine-readable. Safe to
    call on every command invocation: replaces any handler from a previous
    call rather than flushing it, since a test runner (CliRunner) closes its
    captured stderr between invocations and flushing a closed stream raises.
    """
    global _handler
    logger = logging.getLogger(_LOGGER_NAME)
    if _handler is not None:
        logger.removeHandler(_handler)
    _handler = _StderrHandler(sys.stderr)
    _handler.setFormatter(_PlainFormatter("%(levelname)s: %(message)s"))
    logger.addHandler(_handler)
    logger.setLevel(logging.INFO if verbose else logging.WARNING)


def reset_cli_logging() -> None:
    """Undo `configure_cli_logging`: for a command (`cof mcp`) that wires up
    its own logging via `logging.basicConfig` on the root logger.

    Without this, a `circuitry.*` warning reaches both this handler and the
    root logger's (since `circuitry` still propagates) and prints twice; and
    the `circuitry` logger's own WARNING level, left in place, blocks an INFO
    record from ever being created, let alone reaching the root handler.
    """
    global _handler
    logger = logging.getLogger(_LOGGER_NAME)
    if _handler is not None:
        logger.removeHandler(_handler)
        _handler = None
    logger.setLevel(logging.NOTSET)
