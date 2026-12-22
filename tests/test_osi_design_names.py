"""osi's documents name code that its crates have."""

import re
from pathlib import Path

import pytest

OSI = Path(__file__).parent.parent / "oscilloscope"


def _words(text: str) -> set[str]:
    return set(re.findall(r"\w+", text))


@pytest.mark.parametrize("document", ["DESIGN.md", "README.md"])
def test_every_path_in_backticks_names_something_in_the_crates(document: str) -> None:
    sources = [*OSI.glob("crates/**/*.rs"), *OSI.glob("../electricity/crates/**/*.rs")]
    known = set().union(*(_words(p.read_text(encoding="utf-8")) for p in sources))
    text = (OSI / document).read_text(encoding="utf-8")
    text = re.sub(r"^```.*?^```", "", text, flags=re.DOTALL | re.MULTILINE)
    paths = {re.sub(r"\s", "", p) for p in re.findall(r"`([^`]*\w::\s*\w[^`]*)`", text)}
    gone = sorted(p for p in paths if _words(p) - known)
    assert not gone, f"{document} names code that is gone: {gone}"
