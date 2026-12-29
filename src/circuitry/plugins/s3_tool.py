"""S3 tool plugin via boto3 — distinct from the s3 *runtime plugin* (which
persists run state). This one is the LLM-callable surface for object
storage operations within an orchestration.

Optional dep: ``boto3``. Install with ``pip install circuitry-cof[s3-tool]``.

Auth: standard AWS credentials chain (env, profile, instance role, etc).
"""

from __future__ import annotations

import importlib.util
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from ..core.output_limit import read_limited
from ..preflight import CheckResult
from .base import LIMITED_WRITE_FIX, ToolResult
from .tool_params import Mode, OneOf, Param, ToolParams

#: Why a limited document may never use ``s3``'s ``get`` mode with a
#: ``path`` to write locally (#604): the same gap `http`'s `save_to`
#: closed (#602), under `s3`'s `network` capability tag alone.
_LIMITED_GET_PATH = (
    "only a document run by path may download an s3 object to a local file "
    "(a limited document, a library entry or a generated plan cannot)" + LIMITED_WRITE_FIX
)


def _get_mode_writes_locally(params: dict[str, Any]) -> bool:
    """Whether *params* (as rendered) is an ``s3`` ``get`` that names a
    local ``path`` to write the object's body to. ``mode`` defaults to
    ``list``, which never writes, so only a literal ``get`` counts."""
    mode = str(params.get("mode") or "list").strip().lower()
    return mode == "get" and "path" in params


def static_param_errors(params: dict[str, Any], *, trusted: bool) -> list[str]:
    """Problems ``cof check`` can see in an ``s3`` effect's params (#604):
    only a trusted document may use ``mode: get`` with ``path`` to save an
    object locally. A dynamic ``mode`` (a template or ``{from: ...}``) is
    not statically known, so this only catches the literal case —
    :func:`reject_limited_get_path` is the dispatch-time gate that always
    sees the actual, rendered value."""
    if trusted:
        return []
    if _get_mode_writes_locally(params):
        return [f"params.path: {_LIMITED_GET_PATH}"]
    return []


def reject_limited_get_path(params: dict[str, Any]) -> None:
    """A limited document's ``s3`` effect never saves an object locally,
    whatever the fully rendered ``mode``/``path`` (``params_json``, or a
    profile that switched the provider to ``s3``); checked at dispatch."""
    if _get_mode_writes_locally(params):
        raise ValueError(f"S3ToolPlugin: params['path']: {_LIMITED_GET_PATH}.")


def _client(timeout_seconds: int, region: str | None = None) -> Any:
    import boto3  # type: ignore[import-not-found]
    from botocore.config import Config  # type: ignore[import-not-found]

    cfg = Config(
        connect_timeout=min(60, int(timeout_seconds)),
        read_timeout=int(timeout_seconds),
        retries={"max_attempts": 3, "mode": "standard"},
    )
    kwargs: dict[str, Any] = {"config": cfg}
    if region:
        kwargs["region_name"] = region
    return boto3.client("s3", **kwargs)


PARAMS = ToolParams(
    group="Databases and storage",
    about="Lists, gets and puts objects in S3.",
    modes=(
        Mode("list", "Gives the names and sizes of what is in a bucket, 1000 at most."),
        Mode("get", "Gives the text of an object, or saves it as a file."),
        Mode("put", "Stores a text or a file."),
        Mode("delete", "Deletes an object."),
    ),
    default_mode="list",
    takes=(
        Param("bucket", "text", "Which bucket.", needed=True),
        Param("key", "text", "The name of the object, such as `reports/may.pdf`.", modes=("get", "put", "delete"), needed=True),
        Param("prefix", "text", "Only objects whose name starts like this.", modes=("list",), default_about="all of them", leaves_out=True),
        Param("content", "text", "The text to store.", modes=("put",), takes_too=("number", "bool", "list")),
        Param("path", "text", "The path of the file to store, or, with `get`, to save the object at.", modes=("get", "put"), default_about="with `get`, the object is the `value`", trusted_only="With `get`, a document from a library, and a plan that a model makes during a run, can't save a file.", takes_too=("any",)),
        Param("content_type", "text", "What kind of object it is, such as `text/html`.", modes=("put",), default_about="S3's own choice", leaves_out=True),
        Param("region", "text", "The AWS region of the bucket, such as `eu-central-1`.", default_about="the one in your AWS settings", takes_too=("any",)),
    ),
    one_of=(OneOf(("content", "path"), modes=("put",)),),
    extra="s3-tool",
    setup="It logs in as the `aws` command does: with `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`, or with your AWS profile.",
    example="""
- type: tool
  name: store
  provider: s3
  params:
    mode: put
    bucket: my-reports
    key: may.txt
    content: "{{{prime.report.value}}}"
""",
)


@dataclass(frozen=True)
class S3ToolPlugin:
    name: str = "s3"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        try:
            import boto3  # type: ignore[import-not-found]
            del boto3
        except ImportError as exc:
            raise RuntimeError(
                "s3: boto3 not installed. Install with: pip install boto3"
            ) from exc

        bucket = params.get("bucket")
        if not isinstance(bucket, str) or not bucket:
            raise ValueError("s3 requires params['bucket'].")
        mode = str(params.get("mode") or "list").lower()
        region = params.get("region") if isinstance(params.get("region"), str) else None
        client = _client(int(timeout_seconds), region=region)

        if mode == "list":
            kwargs: dict[str, Any] = {"Bucket": bucket}
            if isinstance(params.get("prefix"), str):
                kwargs["Prefix"] = params["prefix"]
            response = client.list_objects_v2(**kwargs)
            value: Any = [
                {
                    "key": obj.get("Key"),
                    "size": obj.get("Size"),
                    "etag": obj.get("ETag"),
                    "last_modified": str(obj.get("LastModified")),
                }
                for obj in response.get("Contents") or []
            ]

        elif mode == "get":
            key = params.get("key")
            if not isinstance(key, str) or not key:
                raise ValueError("s3 get requires params['key'].")
            response = client.get_object(Bucket=bucket, Key=key)
            destination = params.get("path")
            saved = isinstance(destination, str) and destination
            body = response["Body"]
            body_bytes = (
                body.read()
                if saved
                else read_limited(body, f"s3: {key}", declared=response.get("ContentLength"))
            )
            if isinstance(destination, str) and destination:
                dst = Path(destination).expanduser()
                dst.parent.mkdir(parents=True, exist_ok=True)
                dst.write_bytes(body_bytes)
                value = {"path": str(dst), "bytes": len(body_bytes)}
            else:
                # Best-effort decode for text payloads; fall back to byte length.
                try:
                    value = body_bytes.decode("utf-8")
                except UnicodeDecodeError:
                    value = {"bytes": len(body_bytes)}

        elif mode == "put":
            key = params.get("key")
            if not isinstance(key, str) or not key:
                raise ValueError("s3 put requires params['key'].")
            content = params.get("content")
            path = params.get("path")
            if (content is None) == (path is None):
                raise ValueError(
                    "s3 put: provide exactly one of params['content'] / ['path']."
                )
            kwargs = {"Bucket": bucket, "Key": key}
            if isinstance(params.get("content_type"), str):
                kwargs["ContentType"] = params["content_type"]
            if path is not None:
                with open(Path(str(path)).expanduser(), "rb") as fh:
                    kwargs["Body"] = fh.read()
            else:
                # ``content`` was validated above to be exactly one of
                # ``str``/``bytes``-compatible; the validation prevents
                # None at this point.
                if isinstance(content, str):
                    kwargs["Body"] = content.encode("utf-8")
                else:
                    kwargs["Body"] = bytes(content)  # type: ignore[arg-type]
            client.put_object(**kwargs)
            value = {"bucket": bucket, "key": key}

        elif mode == "delete":
            key = params.get("key")
            if not isinstance(key, str) or not key:
                raise ValueError("s3 delete requires params['key'].")
            client.delete_object(Bucket=bucket, Key=key)
            value = {"deleted": key}

        else:
            raise ValueError(f"s3: unknown mode {mode!r}")

        return ToolResult(
            value=value, raw={"mode": mode, "bucket": bucket},
            stdout=None, stderr=None, exit_code=None,
        )

    def check(self) -> CheckResult:
        if importlib.util.find_spec("boto3") is None:
            return CheckResult(
                ok=False,
                missing=["library:boto3"],
                message="pip install boto3",
            )
        return CheckResult(ok=True, missing=[])
