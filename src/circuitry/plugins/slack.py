"""Slack tool plugin via slack-sdk.

Optional dep: ``slack-sdk``. Install with ``pip install circuitry-cof[slack]``.

Auth: ``SLACK_BOT_TOKEN`` (xoxb-...) — bot tokens have stable scopes;
xoxp user tokens also work.
"""

from __future__ import annotations

import importlib.util
import os
from dataclasses import dataclass
from typing import Any

from ..preflight import CheckResult
from .base import ToolResult, _as_int, _of_kind
from .tool_params import Mode, Param, ToolParams

PARAMS = ToolParams(
    group="Messages and services",
    about="Posts to Slack.",
    modes=(
        Mode("post_message", "Posts a message."),
        Mode("list_channels", "Gives the channels."),
        Mode("history", "Gives the last messages of a channel."),
    ),
    default_mode="post_message",
    takes=(
        Param("channel", "text", "Which channel: its id, such as `C0123456`. To post, its name (`#general`) is enough.", modes=("post_message", "history"), needed=True),
        Param("text", "text", "The message.", modes=("post_message",), needed=True),
        Param("thread_ts", "text", "Answers in the thread of the message with this `ts`.", modes=("post_message",), default_about="a new message"),
        Param("blocks", "list[mapping]", "The message with a layout, in the form that Slack's Block Kit has for it.", modes=("post_message",), default_about="only `text`", any_entries=True),
        Param("limit", "int", "How many to give at most.", modes=("list_channels", "history"), default_about="100 with `list_channels`, 50 with `history`"),
    ),
    extra="slack",
    keys=("SLACK_BOT_TOKEN",),
    setup="The key belongs to an app of yours in Slack, which has to be in the channel.",
    example="""
- type: tool
  name: tell
  provider: slack
  params:
    channel: "#general"
    text: "The report is ready."
""",
)


@dataclass(frozen=True)
class SlackPlugin:
    name: str = "slack"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        try:
            from slack_sdk import WebClient  # type: ignore[import-not-found]
        except ImportError as exc:
            raise RuntimeError(
                "slack: slack-sdk not installed. "
                "Install with: pip install slack-sdk"
            ) from exc

        token = os.environ.get("SLACK_BOT_TOKEN", "")
        if not token:
            raise RuntimeError("slack: SLACK_BOT_TOKEN not set.")
        client = WebClient(token=token, timeout=int(timeout_seconds))

        mode = str(params.get("mode") or "post_message").lower()
        if mode == "post_message":
            channel = params.get("channel")
            text = params.get("text")
            if not isinstance(channel, str) or not channel:
                raise ValueError("slack post_message requires params['channel'].")
            if not isinstance(text, str):
                raise ValueError("slack post_message requires params['text'].")
            kwargs: dict[str, Any] = {"channel": channel, "text": text}
            thread_ts = _of_kind(params.get("thread_ts"), str, param="slack: params['thread_ts']")
            if thread_ts is not None:
                kwargs["thread_ts"] = thread_ts
            blocks = _of_kind(
                params.get("blocks"), list, param="slack: params['blocks']", empty_text=True
            )
            if blocks is not None:
                kwargs["blocks"] = blocks
            response = client.chat_postMessage(**kwargs)
            data = dict(response.data) if hasattr(response, "data") else dict(response)
            return ToolResult(
                value={"ts": data.get("ts"), "channel": data.get("channel")},
                raw=data, stdout=None, stderr=None, exit_code=None,
            )

        if mode == "list_channels":
            limit = _as_int(params.get("limit"), param="slack: params['limit']") or 100
            response = client.conversations_list(limit=limit)
            data = dict(response.data) if hasattr(response, "data") else dict(response)
            return ToolResult(
                value=data.get("channels") or [],
                raw={"count": len(data.get("channels") or [])},
                stdout=None, stderr=None, exit_code=None,
            )

        if mode == "history":
            channel = params.get("channel")
            if not isinstance(channel, str) or not channel:
                raise ValueError("slack history requires params['channel'].")
            limit = _as_int(params.get("limit"), param="slack: params['limit']") or 50
            response = client.conversations_history(channel=channel, limit=limit)
            data = dict(response.data) if hasattr(response, "data") else dict(response)
            return ToolResult(
                value=data.get("messages") or [],
                raw={"count": len(data.get("messages") or [])},
                stdout=None, stderr=None, exit_code=None,
            )

        raise ValueError(f"slack: unknown mode {mode!r}")

    def check(self) -> CheckResult:
        missing: list[str] = []
        if importlib.util.find_spec("slack_sdk") is None:
            missing.append("library:slack-sdk")
        if not os.environ.get("SLACK_BOT_TOKEN"):
            missing.append("env:SLACK_BOT_TOKEN")
        if missing:
            return CheckResult(ok=False, missing=missing)
        return CheckResult(ok=True, missing=[])
