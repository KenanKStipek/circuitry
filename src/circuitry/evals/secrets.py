"""What ``cof eval`` must not show, wherever it turns up."""

from __future__ import annotations

import os
from collections.abc import Mapping
from typing import Any

from ..cli.redaction import REDACTED, names_a_secret, redact
from ..secrets import SecretValues, variables_of_secrets

__all__ = ["Secrets"]


class Secrets:
    """What must not be shown: the inputs of a case whose names say that they are secret,
    and what ``runtime.secrets`` takes from the environment."""

    def __init__(
        self, inputs: Mapping[str, Any], runtime: Mapping[str, Any] | None = None
    ) -> None:
        self._numbers: list[int | float] = []
        self._texts: list[str] = []
        for name, value in inputs.items():
            if names_a_secret(name):
                self._collect(value)
        for name in variables_of_secrets(None, runtime or {}):
            self._collect(os.environ.get(name))
        self._values = SecretValues()
        for text in self._texts:
            self._values.add(text, REDACTED)

    def _collect(self, value: Any) -> None:
        if isinstance(value, Mapping):
            value = list(value.values())
        if isinstance(value, list):
            for each in value:
                self._collect(each)
        elif isinstance(value, (int, float)) and not isinstance(value, bool):
            self._numbers.append(value)
            self._texts.append(str(value))
        elif isinstance(value, str) and value.strip():
            self._texts.append(value)

    def join(self, other: Secrets) -> None:
        self._numbers += other._numbers
        for text in other._texts:
            self._values.add(text, REDACTED)

    def hidden(self, value: Any) -> Any:
        """*value* without them, and without what looks like the key of somebody."""
        return redact(self._without_mine(value))

    def hidden_at(self, path: str, value: Any) -> Any:
        """The same for what is at *path* in the state, which can say that it is a secret."""
        return REDACTED if value is not None and names_a_secret(path) else self.hidden(value)

    def _without_mine(self, value: Any) -> Any:
        if isinstance(value, Mapping):
            return {self._values.scrub(key): self._without_mine(each) for key, each in value.items()}
        if isinstance(value, list):
            return [self._without_mine(each) for each in value]
        if isinstance(value, (int, float)) and not isinstance(value, bool):
            return REDACTED if value in self._numbers else value
        return self._values.scrub(value)
