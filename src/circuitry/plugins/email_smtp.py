"""SMTP email tool plugin — send a message via stdlib smtplib.

Returns ``value`` = number of recipients accepted by the SMTP server.
"""

from __future__ import annotations

import smtplib
import ssl
from dataclasses import dataclass
from email.mime.multipart import MIMEMultipart
from email.mime.text import MIMEText
from typing import Any

from ..preflight import CheckResult
from .base import ToolResult, _as_bool
from .tool_params import WRITTEN_AS_TEXT, Param, ToolParams, When


def _coerce_addr_list(value: Any, *, field: str) -> list[str]:
    if value is None or value == "":
        return []
    if isinstance(value, str):
        return [value]
    if isinstance(value, list) and all(isinstance(v, str) for v in value):
        return list(value)
    raise ValueError(
        f"email_smtp: params['{field}'] must be a string or list of strings."
    )


CONTENT_TYPES = ("text/plain", "text/html")

PARAMS = ToolParams(
    group="Messages and services",
    about="Sends an email.",
    takes=(
        Param("host", "text", "The mail server to send it with.", needed=True),
        Param("port", "int", "The port of the mail server.", default=587),
        Param("username", "text", "The name to log in with.", default_about="doesn't log in", takes_too=WRITTEN_AS_TEXT, strict=True),
        Param("password", "text", "The password to log in with.", only_with=When("username"), needed_with=When("username"), takes_too=WRITTEN_AS_TEXT, strict=True),
        Param("use_tls", "bool", "Encrypts the connection.", default=True),
        Param("from_addr", "text", "Whose email it is.", needed=True),
        Param("to", "text | list[text]", "Who gets it: one address, or a list.", needed=True),
        Param("cc", "text | list[text]", "Who gets a copy.", default_about="nobody"),
        Param("bcc", "text | list[text]", "Who gets a copy that the others don't see.", default_about="nobody"),
        Param("subject", "text", "The line above the email.", default="", takes_too=WRITTEN_AS_TEXT, strict=True),
        Param("body", "text", "The email itself.", needed=True),
        Param("content_type", "text", "What the `body` is: plain text, or HTML.", values=CONTENT_TYPES, default="text/plain"),
    ),
    example="""
- type: tool
  name: send
  provider: email_smtp
  params:
    host: smtp.example.com
    username: "{{{input.user}}}"
    password: "{{{input.password}}}"
    from_addr: reports@example.com
    to: [ann@example.com]
    subject: The weekly report
    body: "{{{prime.report.value}}}"
""",
)


@dataclass(frozen=True)
class EmailSmtpPlugin:
    name: str = "email_smtp"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        host = params.get("host")
        if not isinstance(host, str) or not host:
            raise ValueError("email_smtp requires params['host'].")
        port = int(params.get("port") or 587)
        from_addr = params.get("from_addr")
        if not isinstance(from_addr, str) or not from_addr:
            raise ValueError("email_smtp requires params['from_addr'].")
        subject = str(params.get("subject") or "")
        body = params.get("body")
        if not isinstance(body, str):
            raise ValueError("email_smtp requires params['body'] as str.")
        content_type = str(params.get("content_type") or "text/plain")
        if content_type not in CONTENT_TYPES:
            raise ValueError(
                "email_smtp: content_type must be 'text/plain' or 'text/html'."
            )

        to_list = _coerce_addr_list(params.get("to"), field="to")
        cc_list = _coerce_addr_list(params.get("cc"), field="cc")
        bcc_list = _coerce_addr_list(params.get("bcc"), field="bcc")
        if not to_list:
            raise ValueError("email_smtp requires at least one params['to'] address.")

        msg = MIMEMultipart("alternative")
        msg["Subject"] = subject
        msg["From"] = from_addr
        msg["To"] = ", ".join(to_list)
        if cc_list:
            msg["Cc"] = ", ".join(cc_list)
        msg.attach(MIMEText(body, content_type.split("/", 1)[1], "utf-8"))

        all_recipients = to_list + cc_list + bcc_list
        username = params.get("username")
        password: Any = params.get("password")
        if username and not password:
            raise ValueError(
                "email_smtp: params['username'] needs params['password'] too: without it "
                "the email would be sent without logging in."
            )
        use_tls = _as_bool(params.get("use_tls"), default=True)

        # smtplib accepts a single timeout for connect; honour the
        # tool's timeout_seconds budget there.
        with smtplib.SMTP(host, port, timeout=int(timeout_seconds)) as server:
            if use_tls:
                server.starttls(context=ssl.create_default_context())
            if username:
                server.login(username, password)
            refused = server.sendmail(from_addr, all_recipients, msg.as_string())
            accepted = len(all_recipients) - len(refused)

        return ToolResult(
            value=accepted,
            raw={
                "host": host,
                "port": port,
                "to": to_list,
                "cc": cc_list,
                "bcc": bcc_list,
                "refused": list(refused.keys()) if isinstance(refused, dict) else [],
            },
            stdout=None,
            stderr=None,
            exit_code=None,
        )

    def check(self) -> CheckResult:
        return CheckResult(
            ok=True,
            missing=[],
            message="email_smtp uses stdlib smtplib; SMTP host reachability "
                    "is validated when a message is sent.",
        )
