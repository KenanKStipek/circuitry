"""The last-run stash: where ``cof run`` records what to replay for ``--last``.

``cof run`` writes its arguments to ``~/.config/circuitry/last-run.json``
after every run, successful or not (credential-shaped ``-e`` and ``--set`` values
redacted first — see :mod:`circuitry.cli.redaction`) so ``cof run --last``
can repeat it and ``cof run --resume last`` can find the failed run's own
``--out`` to resume from (#270). A dry run is no run to repeat, and is left out. A
command that was refused before its first step is kept, for ``--last``, with the last
run that began beside it (:data:`LAST_BEGUN`), for ``--resume last``. The TUI's Runs
view offers the same replay from a keypress, so the *location* of that file and the
rules for reading it back live here rather than inside the CLI command that happens
to write it.

Reading is total: a missing stash is ``None`` and an unreadable one is a
:class:`LastRun` carrying ``error``, because a corrupt file must render as an
error state in a view, not raise inside a repaint.
"""

from __future__ import annotations

import json
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from .config import GLOBAL_CONFIG_DIR
from .redaction import REDACTED

__all__ = [
    "LAST_BEGUN",
    "LAST_RUN_PATH",
    "LastRun",
    "arguments_last_begun",
    "read_last_run",
    "state_from_env_pairs",
]

#: Where ``cof run`` stashes the arguments ``--last`` replays.
LAST_RUN_PATH = GLOBAL_CONFIG_DIR / "last-run.json"

#: The arguments of the last run that began, or null, if the stashed one never did.
LAST_BEGUN = "last_begun"

#: What a replay refuses to do, and why, when the stash holds redacted values.
REDACTED_REFUSAL = (
    "The last run passed secrets via -e or --set, so they were redacted before being "
    "stashed. Replaying would send the literal redaction marker — re-run it "
    "with the secret supplied through an environment variable or config file."
)


@dataclass(frozen=True)
class LastRun:
    """The stashed arguments of the most recent ``cof run``, successful or not."""

    path: Path
    args: dict[str, Any] = field(default_factory=dict)
    #: Set when the file exists but could not be read; ``args`` is then empty.
    error: str = ""

    @property
    def ok(self) -> bool:
        return not self.error

    @property
    def never_began(self) -> bool:
        """Whether this command was refused before its first step."""
        return LAST_BEGUN in self.args

    @property
    def begun(self) -> LastRun | None:
        """The last run that got to its first step, the one that ``--resume last``
        means: this one, or the one that is kept in it."""
        if not self.never_began:
            return self
        args = self.args[LAST_BEGUN]
        return LastRun(path=self.path, args=args) if isinstance(args, dict) else None

    @property
    def command(self) -> dict[str, Any]:
        """The arguments of what was typed last, whether it began or not."""
        return {key: value for key, value in self.args.items() if key != LAST_BEGUN}

    @property
    def orchestration(self) -> str:
        raw = str(self.args.get("orchestration") or "")
        return str(self.resolve(Path(raw))) if raw else raw

    @property
    def document(self) -> str:
        """The document that the run was a run of: the one that its text stood
        for, with ``--as``, and otherwise :attr:`orchestration`."""
        stands_for = self.resolve(self._path_arg("as"))
        return str(stands_for) if stands_for is not None else self.orchestration

    @property
    def adapter(self) -> str:
        return str(self.args.get("adapter") or "")

    @property
    def model(self) -> str:
        return str(self.args.get("model") or "")

    @property
    def profile(self) -> str:
        return str(self.args.get("profile") or "")

    @property
    def trust_document(self) -> bool:
        """Whether the run named its orchestration by path (a trusted file).

        The stash records the resolved file even for a library name, so this
        can't be re-derived from ``orchestration``; a stash without it is
        replayed limited.
        """
        return self.args.get("trust_document") is True

    @property
    def remote_library_source(self) -> bool:
        """Whether the stashed run resolved from a remote (refreshable)
        library source by bare name — replayed with the same capability
        consent gate (#275, #334) the original run applied."""
        return self.args.get("remote_library_source") is True

    @property
    def dry_run(self) -> bool:
        return bool(self.args.get("dry_run"))

    @property
    def skip_preflight(self) -> bool:
        return bool(self.args.get("skip_preflight"))

    @property
    def scoring(self) -> bool | None:
        value = self.args.get("scoring")
        return value if isinstance(value, bool) else None

    @property
    def routing(self) -> bool | None:
        value = self.args.get("routing")
        return value if isinstance(value, bool) else None

    @property
    def decompose(self) -> bool | None:
        value = self.args.get("decompose")
        return value if isinstance(value, bool) else None

    @property
    def split(self) -> bool | None:
        value = self.args.get("split")
        return value if isinstance(value, bool) else None

    @property
    def limits(self) -> dict[str, Any] | None:
        """``--max-time`` and the others, by the keys of ``runtime.limits``."""
        value = self.args.get("limits")
        return value if isinstance(value, dict) else None

    @property
    def env_pairs(self) -> list[str]:
        pairs = self.args.get("env_vars")
        if not isinstance(pairs, list):
            return []
        return [pair for pair in pairs if isinstance(pair, str)]

    def _path_arg(self, key: str) -> Path | None:
        value = self.args.get(key)
        return Path(str(value)) if value else None

    @property
    def cwd(self) -> Path | None:
        """The absolute working directory the stashed run itself ran
        from (#776), or ``None`` for an older stash written before this
        field existed."""
        value = self.args.get("cwd")
        return Path(str(value)) if value else None

    def resolve(self, path: Path | None) -> Path | None:
        """Resolve *path* against this stash's own working directory
        when it's relative and that directory differs from this
        process's own — the same rule ``cli/app.py::_resolve_last_run_cwd``
        applies to ``cof run --last``, reused here for a TUI replay
        (#776). A stash with no ``cwd`` key, or one read from the same
        directory it was written in, is left exactly as given.
        """
        if path is None or path.is_absolute():
            return path
        base = self.cwd
        if base is None:
            return path
        try:
            if base == Path.cwd():
                return path
        except OSError:
            pass
        return base / path

    @property
    def config_path(self) -> Path | None:
        return self.resolve(self._path_arg("config"))

    @property
    def state_path(self) -> Path | None:
        return self.resolve(self._path_arg("state"))

    @property
    def out_path(self) -> Path | None:
        return self._path_arg("out")

    @property
    def live_state_path(self) -> Path | None:
        return self._path_arg("live_state")

    @property
    def profile_from_state(self) -> Path | None:
        """The recorded-state file a ``--profile-from-state`` run was
        reconstructed from, if this run used it — mutually exclusive with
        :attr:`profile` (see ``run_cmd``'s own check)."""
        return self.resolve(self._path_arg("profile_from_state"))

    @property
    def has_redacted_secrets(self) -> bool:
        """True when replaying would pass a redaction marker as a real value.

        The marker isn't always the whole value: a URL-shaped value keeps
        its scheme/host around the cut (``url=http://***REDACTED***@host``),
        so this checks for the marker anywhere past the first ``=``, not
        just an exact ``=***REDACTED***`` suffix.
        """
        given = [*self.env_pairs, *(self.args.get("set") or ())]
        return any(REDACTED in pair.partition("=")[2] for pair in given)

    @property
    def blocked_reason(self) -> str:
        """Why this run must not be replayed, or ``""`` when it may be."""
        if self.error:
            return self.error
        if not self.orchestration:
            return "The stashed run names no orchestration."
        if self.has_redacted_secrets:
            return REDACTED_REFUSAL
        if self.args.get("as"):
            return "This run took its text from another file. `cof run --last` repeats it."
        if any(self.args.get(key) for key in ("from", "set", "until")):
            return "This run began or ended at a step. `cof run --last` repeats it."
        if self.args.get("answers"):
            return "This run took answers from a file. `cof run --last` repeats it."
        return ""

    def initial_state(self) -> dict[str, Any]:
        """The ``-e`` values as a state mapping (empty when there were none)."""
        return state_from_env_pairs(self.env_pairs)

    def summary_rows(self) -> list[tuple[str, str]]:
        """Label/value rows describing the stashed run, for a detail panel."""
        if self.error:
            return [("error", self.error)]
        rows = [("orchestration", self.orchestration or "—")]
        for label, value in (
            ("adapter", self.adapter),
            ("model", self.model),
            ("profile", self.profile),
        ):
            if value:
                rows.append((label, value))
        inputs = self.initial_state()
        if inputs:
            rows.append(("inputs", ", ".join(sorted(inputs))))
        for label, path in (("state in", self.state_path), ("state out", self.out_path)):
            if path is not None:
                rows.append((label, str(path)))
        if self.dry_run:
            rows.append(("dry run", "yes"))
        return rows


def read_last_run(path: Path | None = None) -> LastRun | None:
    """The stashed run, ``None`` when nothing was ever stashed.

    Never raises: an unreadable or malformed stash comes back as a
    :class:`LastRun` whose ``error`` explains what is wrong with it.
    """
    target = LAST_RUN_PATH if path is None else path
    try:
        raw = target.read_text(encoding="utf-8")
    except FileNotFoundError:
        return None
    except OSError as exc:
        return LastRun(path=target, error=f"Could not read {target}: {exc.strerror or exc}")
    try:
        args = json.loads(raw)
    except json.JSONDecodeError as exc:
        return LastRun(path=target, error=f"{target} is not valid JSON — {exc.msg}.")
    if not isinstance(args, dict):
        return LastRun(path=target, error=f"{target} does not hold a JSON object.")
    return LastRun(path=target, args=args)


def arguments_last_begun(stash: LastRun | None) -> dict[str, Any] | None:
    """What a refused run keeps of *stash*, which it replaces."""
    begun = stash.begun if stash is not None and stash.ok else None
    return begun.args if begun is not None else None


def state_from_env_pairs(pairs: list[str] | None) -> dict[str, Any]:
    """Parse stashed ``KEY=VALUE`` pairs into initial state, JSON where it parses.

    Tolerant on purpose — this reads a file written by an earlier run, so a
    malformed entry is skipped rather than raised. The CLI's own parser is
    strict because it is reading what the user just typed.
    """
    state: dict[str, Any] = {}
    for entry in pairs or []:
        if not isinstance(entry, str) or "=" not in entry:
            continue
        key, _, value = entry.partition("=")
        try:
            state[key] = json.loads(value)
        except (json.JSONDecodeError, ValueError):
            state[key] = value
    return state
