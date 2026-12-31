"""DNS lookup tool plugin via dnspython.

Optional dep: ``dnspython``. Install with ``pip install circuitry-cof[dns]``.

Returns ``value`` = list of records as strings (preserving native
representation: A → IPv4, MX → "10 mail.example.com", etc.).

NXDOMAIN / no-answer is not a tool failure: ``ok`` stays ``True``, ``value``
is ``[]``, and ``raw["error"]`` names which — check that, not ``on_error``.
``exit_code`` is always ``None``; this plugin issues no process.
"""

from __future__ import annotations

import importlib.util
from dataclasses import dataclass
from typing import Any

from ..preflight import CheckResult
from .base import ToolResult
from .tool_params import WRITTEN_AS_TEXT, Param, ToolParams

PARAMS = ToolParams(
    group="This computer and the network",
    about="Looks up a name.",
    takes=(
        Param("domain", "text", "The name, such as `example.com`. One that isn't there gives an empty list.", needed=True),
        Param("type", "text", "What to ask for: `A` and `AAAA` are addresses, `MX` the mail servers, `TXT` notes, and there are `CNAME`, `NS`, `SOA`, `SRV`, `PTR` and `CAA`.", default="A", takes_too=WRITTEN_AS_TEXT, strict=True),
        Param("nameservers", "list[text]", "Who to ask, by their addresses, such as `1.1.1.1`.", default_about="the ones your computer uses", leaves_out=True, any_entries=True),
    ),
    extra="dns",
    example="""
- type: tool
  name: mail_servers
  provider: dns
  params:
    domain: example.com
    type: MX
""",
)


@dataclass(frozen=True)
class DnsPlugin:
    name: str = "dns"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        try:
            import dns.resolver  # type: ignore[import-not-found]
        except ImportError as exc:
            raise RuntimeError(
                "dns: dnspython not installed. "
                "Install with: pip install dnspython"
            ) from exc

        domain = params.get("domain")
        if not isinstance(domain, str) or not domain.strip():
            raise ValueError("dns requires params['domain'].")
        rdtype = str(params.get("type") or "A").upper()
        nameservers = params.get("nameservers")

        resolver = dns.resolver.Resolver()
        resolver.lifetime = float(timeout_seconds)
        if isinstance(nameservers, list) and nameservers:
            resolver.nameservers = [str(n) for n in nameservers]

        try:
            answer = resolver.resolve(domain.strip(), rdtype)
        except dns.resolver.NXDOMAIN:
            return ToolResult(
                value=[],
                raw={"domain": domain, "type": rdtype, "error": "NXDOMAIN"},
                stdout=None, stderr="NXDOMAIN", exit_code=None,
            )
        except dns.resolver.NoAnswer:
            return ToolResult(
                value=[],
                raw={"domain": domain, "type": rdtype, "error": "NoAnswer"},
                stdout=None, stderr="NoAnswer", exit_code=None,
            )

        records = [str(r) for r in answer]
        return ToolResult(
            value=records,
            raw={
                "domain": domain,
                "type": rdtype,
                "ttl": int(answer.rrset.ttl) if answer.rrset is not None else None,
            },
            stdout=None, stderr=None, exit_code=None,
        )

    def check(self) -> CheckResult:
        # ``find_spec`` raises ModuleNotFoundError when probing a
        # submodule whose parent doesn't exist, so check the top-level
        # ``dns`` package first.
        try:
            present = importlib.util.find_spec("dns") is not None
        except ModuleNotFoundError:
            present = False
        if not present:
            return CheckResult(
                ok=False,
                missing=["library:dnspython"],
                message="pip install dnspython",
            )
        return CheckResult(ok=True, missing=[])
