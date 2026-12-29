#!/usr/bin/env python3
"""Copy Circuitry's reflector prime, and what a planner is asked when its plan was
refused, byte for byte into electricity-compiler.

`core.primes.REFLECTOR_PRIME_V1` is `ReflectorDefinition.prime_template`'s
default (issue #408's Scope section: "`prime_template` defaults to
Circuitry's reflector prime, copied byte for byte by a generator with
`--check`"). electricity-compiler reads it through
`electricity_compiler::reflector_prime::REFLECTOR_PRIME`
(`include_str!("reflector_prime.txt")`) for a `reflector` effect that
omits `prime_template:`.

Usage: python3 generate_reflector_prime.py [--check]
"""

from __future__ import annotations

import sys
from pathlib import Path

from circuitry.core.primes import REFLECTOR_PRIME_V1, REFLECTOR_REPAIR_V1

SRC = Path(__file__).resolve().parent.parent / "crates" / "electricity-compiler" / "src"
OUTPUTS = {
    SRC / "reflector_prime.txt": REFLECTOR_PRIME_V1,
    SRC / "reflector_repair.txt": REFLECTOR_REPAIR_V1,
}


def main() -> int:
    stale = False
    for output, text in OUTPUTS.items():
        # Bytes, not `read_text`/`write_text`: those translate newlines and
        # decode/encode with the locale's encoding, not a byte-for-byte
        # copy -- the prime contains non-ASCII (em dashes), and this
        # crate's `include_str!` demands UTF-8 regardless of locale.
        data = text.encode("utf-8")
        if "--check" in sys.argv[1:]:
            if not output.exists() or output.read_bytes() != data:
                print(f"{output} is stale; run without --check to regenerate", file=sys.stderr)
                stale = True
            continue
        output.write_bytes(data)
        print(f"wrote {output}")
    return int(stale)


if __name__ == "__main__":
    raise SystemExit(main())
