"""`adapter_reply_limit`: what a running prompt says about when its call ends."""

from __future__ import annotations

from typing import Any
from unittest.mock import MagicMock

import pytest

from circuitry.adapters.base import adapter_reply_limit
from circuitry.adapters.factory import ADAPTER_REGISTRY, build_adapter
from circuitry.reply_limit import SetTimeout

#: One has no model behind it, and the other's model is somebody else's to watch.
WITHOUT_A_LIMIT = {"scripted", "host_claude"}


@pytest.mark.parametrize("name", sorted(set(ADAPTER_REGISTRY) - WITHOUT_A_LIMIT))
def test_every_adapter_that_ends_a_call_says_when(name: str) -> None:
    adapter = build_adapter(adapter_name=name, runtime={})
    unset = adapter_reply_limit(adapter, None)
    assert unset is not None
    told = unset.as_live()
    if getattr(adapter, "streams", False):
        assert told == {"first_byte_s": 600, "silence_s": 1800 if name in ("pi", "claude_code") else 300}
    else:
        assert told == {"whole_s": 600}
    chosen = adapter_reply_limit(adapter, SetTimeout(7, "the setting"))
    assert chosen is not None and chosen.as_live() == {"whole_s": 7, "set_by": "the setting"}


def test_an_adapter_that_cant_say_has_none() -> None:
    class Strangers:
        name = "theirs"

        def generate(self, **_: Any) -> None: ...

    assert adapter_reply_limit(Strangers(), 7) is None
    assert adapter_reply_limit(MagicMock(), 7) is None
    assert adapter_reply_limit(build_adapter(adapter_name="scripted", runtime={}), 7) is None
