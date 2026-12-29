"""The Studio names each adapter in words, and offers one whose key is there
(``KNOWN`` in ``studio-core/src/models.rs``). It has to know the same ones as
cof, with the same variable for the key, and the same address on this computer."""

from __future__ import annotations

import re
from pathlib import Path

from circuitry.adapters.factory import ADAPTER_REGISTRY

MODELS = Path(__file__).parents[1] / "studio/crates/studio-core/src/models.rs"

#: The first answers with what a file says. The second is there only for a run inside of a
#: coding agent, and the Studio has only its name in words.
NOT_OFFERED = {"scripted", "host_claude"}


def _known() -> dict[str, tuple[str | None, str | None]]:
    source = MODELS.read_text(encoding="utf-8")
    table = source.split("const KNOWN: &[Known] = &[", 1)[1].split("\n];", 1)[0]
    calls = re.findall(r'(keyed|here|other)\(\s*"([^"]+)",\s*"[^"]+"(?:,\s*"([^"]+)")?', table)
    return {
        name: (last if kind == "keyed" else None, last if kind == "here" else None)
        for kind, name, last in calls
    }


def test_the_studio_knows_each_adapter_of_cof_and_where_its_key_or_its_server_is() -> None:
    expected = {}
    for name, build in ADAPTER_REGISTRY.items():
        if name in NOT_OFFERED:
            continue
        adapter = build({"base_url": "http://x"} if name == "litellm" else {}, name)
        address = str(getattr(adapter, "base_url", "") or "").rstrip("/")
        expected[name] = (
            getattr(adapter, "api_key_env", None) or None,
            address if address.startswith("http://localhost") else None,
        )
    known = _known()
    known.pop("host_claude")
    assert known == expected
