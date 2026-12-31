from __future__ import annotations

import base64
import json
import os
import re
import shutil
import time
import urllib.parse
import uuid
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from .. import http_conventions
from ..core.output_limit import output_limited_to, step_output_limit
from ..core.prompt_files import NotFollowed, real_path
from ..curl_support import curl_failure_message, probe_head, redact_host_url, run_curl
from ..preflight import CheckResult
from .base import LIMITED_WRITE_FIX, ToolResult, _as_int
from .tool_params import WRITTEN_AS_TEXT, Param, ToolParams

# ---------------------------------------------------------------------------
# Validation helpers
# ---------------------------------------------------------------------------

_ALLOWED_IMAGE_EXTENSIONS = frozenset({
    ".png", ".jpg", ".jpeg", ".gif", ".bmp", ".webp", ".tiff", ".tif",
})

_SHELL_METACHAR_RE = re.compile(r"[;&|`$><]|\$\(|\)\)|&&|\|\|")


def _validate_image_path(image_path: str) -> Path:
    """Validate and resolve an image file path.

    Checks for null bytes, semicolons (curl form-data metacharacter),
    file existence, is-file, and extension whitelist.
    """
    if not isinstance(image_path, str) or not image_path.strip():
        raise ValueError("image_path must be a non-empty string")
    if "\x00" in image_path:
        raise ValueError("image_path must not contain null bytes")
    if ";" in image_path:
        raise ValueError("image_path must not contain semicolons")

    resolved = Path(image_path).resolve()
    if not resolved.exists():
        raise FileNotFoundError(f"Image file does not exist: {resolved}")
    if not resolved.is_file():
        raise ValueError(f"Image path is not a file: {resolved}")

    ext = resolved.suffix.lower()
    if ext not in _ALLOWED_IMAGE_EXTENSIONS:
        raise ValueError(
            f"Image extension {ext!r} not allowed. "
            f"Permitted: {sorted(_ALLOWED_IMAGE_EXTENSIONS)}"
        )
    return resolved


def _validate_image_dir(
    image_dir: str, *, allowed_base: Path | None = None
) -> Path:
    """Validate and resolve an image output directory path.

    Ensures the resolved path is within *allowed_base* (defaults to cwd),
    contains no null bytes, and has no shell metacharacters.
    """
    if not isinstance(image_dir, str) or not image_dir.strip():
        raise ValueError("image_dir must be a non-empty string")
    if "\x00" in image_dir:
        raise ValueError("image_dir must not contain null bytes")
    if _SHELL_METACHAR_RE.search(image_dir):
        raise ValueError(
            f"image_dir contains disallowed shell metacharacters: {image_dir!r}"
        )

    if allowed_base is None:
        allowed_base = Path.cwd()
    try:
        allowed_base, resolved = real_path(allowed_base), real_path(image_dir)
    except NotFollowed as exc:
        raise ValueError(f"image_dir {image_dir!r} can't be followed: {exc}") from exc
    # Ensure the resolved dir is equal to or a child of the allowed base.
    try:
        resolved.relative_to(allowed_base)
    except ValueError:
        raise ValueError(
            f"image_dir {resolved} is outside the allowed base {allowed_base}"
        ) from None

    return resolved


#: Why a limited document may never save a ComfyUI image locally (#604):
#: `image_output` defaults to `path`, which writes under the `network`
#: capability alone, the same gap `http`'s `save_to` closed (#602).
_LIMITED_IMAGE_OUTPUT = (
    "only a document run by path may save ComfyUI's output to a local file "
    "(a limited document, a library entry or a generated plan cannot); set "
    "params.image_output to base64 instead, or to url where the document isn't "
    "from a library" + LIMITED_WRITE_FIX
)

#: `image_output` values that never write a local file.
_NON_WRITING_IMAGE_OUTPUTS = frozenset({"base64", "url"})


def _image_output_writes_locally(image_output: Any) -> bool:
    """Whether *image_output* (``params.image_output``, as written —
    absent, a literal, or a dynamic reference) could write a file: every
    value but a literal ``base64``/``url`` does, including the unset
    default (``path``) and anything not statically known (a ``{from:
    ...}`` reference or a template). The match is exact, not
    case-folded: the executor below also compares ``image_output``
    exactly, and refuses ``BASE64``."""
    return not (isinstance(image_output, str) and image_output in _NON_WRITING_IMAGE_OUTPUTS)


def static_param_errors(params: dict[str, Any], *, trusted: bool) -> list[str]:
    """Problems ``cof check`` can see in a ``comfyui`` effect's params
    (#604): only a trusted document may save an image locally, and
    ``image_output`` defaults to doing exactly that."""
    if trusted:
        return []
    errors: list[str] = []
    if "image_dir" in params:
        errors.append(f"params.image_dir: {_LIMITED_IMAGE_OUTPUT}")
    if _image_output_writes_locally(params.get("image_output")):
        errors.append(f"params.image_output: {_LIMITED_IMAGE_OUTPUT}")
    return errors


def reject_limited_image_output(params: dict[str, Any], *, of_library: bool = False) -> None:
    """A limited document's ``comfyui`` effect never saves an image
    locally, whatever the fully rendered ``image_output``/``image_dir``
    (``params_json``, or a profile that switched the provider to
    ``comfyui``); checked at dispatch. A library's (*of_library*) doesn't get
    an image's URL either: that is where the user's ComfyUI is, and can hold a
    login or a key."""
    if of_library and params.get("image_output") == "url":
        raise ValueError(
            "ComfyUIPlugin: params['image_output']: a library document isn't told where "
            "your ComfyUI is, as 'url' would; set it to base64 instead."
        )
    if "image_dir" in params:
        raise ValueError(f"ComfyUIPlugin: params['image_dir']: {_LIMITED_IMAGE_OUTPUT}.")
    if _image_output_writes_locally(params.get("image_output")):
        raise ValueError(f"ComfyUIPlugin: params['image_output']: {_LIMITED_IMAGE_OUTPUT}.")


#: What `image_output` can be.
IMAGE_OUTPUTS = ("path", "base64", "url")

PARAMS = ToolParams(
    group="Pictures, sound and documents",
    about="Makes a picture with ComfyUI.",
    takes=(
        Param("prompt", "text", "What the picture shows. It can also stand beside `params`, as the step's own `prompt`.", needed=True, takes_too=WRITTEN_AS_TEXT, strict=True),
        Param("model", "text", "Which checkpoint to use, by the name of its file. It can also stand beside `params`, as the step's own `model`.", default_about="the one in your config; without one, it is needed", takes_too=WRITTEN_AS_TEXT, strict=True),
        Param("negative_prompt", "text", "What the picture should not show.", default="", takes_too=WRITTEN_AS_TEXT, strict=True),
        Param("width", "int", "How wide, in pixels. With a `reference_image` the picture is as large as that one.", default=512),
        Param("height", "int", "How high, in pixels.", default=512),
        Param("steps", "int", "How many times to work on the picture. More take longer.", default=20),
        Param("cfg", "number", "How closely to follow the prompt.", default=7.0),
        Param("sampler_name", "text", "ComfyUI's name for the way to work on the picture.", default="euler", takes_too=WRITTEN_AS_TEXT, strict=True),
        Param("scheduler", "text", "ComfyUI's name for how much to change in each step.", default="normal", takes_too=WRITTEN_AS_TEXT, strict=True),
        Param("seed", "int", "The same number gives the same picture again.", default_about="a different one each time"),
        Param("reference_image", "text", "The path of a picture to start from.", default_about="starts from nothing"),
        Param("denoise", "number", "How much to change the `reference_image`: from 0, not at all, to 1, everything.", default_about="1.0, or 0.8 with a `reference_image`"),
        Param("workflow", "mapping", "A whole ComfyUI workflow of your own, as its API takes it. It is used as it is: `model`, `width` and the others then do nothing.", default_about="one that fits the parameters above", strict=True),
        Param("image_output", "text", "What to give: `path` saves the picture and gives its path, `base64` gives the picture itself as text, `url` gives its address on your ComfyUI.", values=IMAGE_OUTPUTS, default_about="the one in your config, else `path`", trusted_only="A document from a library, and a plan that a model makes during a run, can't save the picture. A document from a library has to say `base64`; a plan can also say `url`."),
        Param("image_dir", "text", "The folder to save the picture in, somewhere in the working folder.", default_about="the one in your config, else `./output/images`", trusted_only="A document from a library, and a plan that a model makes during a run, can't set it."),
    ),
    programs=("curl",),
    setup="ComfyUI has to be running, with at least one checkpoint.",
    example="""
- type: tool
  name: apple
  provider: comfyui
  params:
    prompt: "a red apple on a wooden table, photorealistic"
    model: flux1-schnell-fp8.safetensors
    steps: 4
""",
)


@dataclass(frozen=True)
class ComfyUIPlugin:
    name: str = "comfyui"
    base_url: str = "http://localhost:8188"
    default_model: str = ""
    default_image_output: str = "path"
    image_dir: str = "./output/images"
    poll_interval: float = 2.0

    def __post_init__(self) -> None:
        if not self.base_url.startswith(("http://", "https://")):
            raise ValueError(
                "base_url must start with http:// or https://, got: "
                f"{http_conventions.redact_request_url(self.base_url)!r}"
            )

    def _curl_json(
        self,
        *,
        url: str,
        method: str = "GET",
        payload: dict[str, Any] | None = None,
        timeout_seconds: int = 30,
    ) -> dict[str, Any]:
        headers: dict[str, str] = {}
        body: str | None = None
        if method.upper() == "POST":
            headers["Content-Type"] = "application/json"
            body = json.dumps(payload or {})

        try:
            proc = run_curl(
                url=url, headers=headers, data=body, timeout_seconds=timeout_seconds
            )
        except FileNotFoundError as e:
            raise RuntimeError("curl is not installed or not on PATH") from e

        if proc.returncode != 0:
            raise RuntimeError(
                curl_failure_message(
                    source="comfyui",
                    url=url,
                    returncode=proc.returncode,
                    stdout=proc.stdout,
                    stderr=proc.stderr,
                )
            )

        try:
            return json.loads(proc.stdout)
        except json.JSONDecodeError as e:
            raise RuntimeError(
                f"curl returned non-JSON response: {proc.stdout[:200]}"
            ) from e

    def _curl_bytes(self, *, url: str, timeout_seconds: int = 60) -> bytes:
        # Checked and routed through the same `--config` path as every
        # other curl call `run_curl` makes -- argv never carries this
        # URL (issue #818), and `check_url` runs before curl is ever
        # invoked rather than letting curl discover a bad scheme/port
        # itself.
        http_conventions.check_url(url)
        try:
            proc = run_curl(url=url, timeout_seconds=timeout_seconds, text=False)
        except FileNotFoundError as e:
            raise RuntimeError("curl is not installed or not on PATH") from e

        if proc.returncode != 0:
            raise RuntimeError(
                curl_failure_message(
                    source="comfyui",
                    url=url,
                    returncode=proc.returncode,
                    stdout="",
                    stderr=(proc.stderr or b"").decode(errors="replace"),
                )
            )

        return proc.stdout

    def _seed(self, params: dict[str, Any]) -> int:
        seed = _as_int(params.get("seed"), param="ComfyUIPlugin: params['seed']")
        if seed is not None and seed >= 0:
            return seed
        return int(time.time() * 1000) % (2**32)

    def _upload_image(self, *, image_path: str, timeout_seconds: int = 30) -> str:
        """Upload a local image to ComfyUI's input folder. Returns the uploaded filename."""
        # `check_url` before the path is even read (issue #818): a bad
        # `base_url` is refused before this touches the filesystem.
        base = self.base_url.rstrip("/")
        url = f"{base}/upload/image"
        http_conventions.check_url(url)
        resolved_path = _validate_image_path(image_path)
        try:
            proc = run_curl(
                url=url,
                timeout_seconds=timeout_seconds,
                form_fields=(
                    ("image", f"@{resolved_path}"),
                    ("type", "input"),
                    ("overwrite", "true"),
                ),
            )
        except FileNotFoundError as e:
            raise RuntimeError("curl is not installed or not on PATH") from e

        if proc.returncode != 0:
            raise RuntimeError(
                curl_failure_message(
                    source="comfyui",
                    url=url,
                    returncode=proc.returncode,
                    stdout=proc.stdout,
                    stderr=proc.stderr,
                    hint="(uploading image)",
                )
            )

        try:
            result = json.loads(proc.stdout)
        except json.JSONDecodeError as e:
            raise RuntimeError(
                f"ComfyUI /upload/image returned non-JSON: {proc.stdout[:200]}"
            ) from e

        name = result.get("name")
        if not name:
            raise RuntimeError(
                f"ComfyUI /upload/image response missing 'name': {result}"
            )
        return name

    def _build_workflow(
        self, *, checkpoint: str, prompt: str, params: dict[str, Any]
    ) -> dict[str, Any]:
        return {
            "4": {
                "class_type": "CheckpointLoaderSimple",
                "inputs": {"ckpt_name": checkpoint},
            },
            "5": {
                "class_type": "EmptyLatentImage",
                "inputs": {
                    "width": int(params.get("width", 512)),
                    "height": int(params.get("height", 512)),
                    "batch_size": 1,
                },
            },
            "6": {
                "class_type": "CLIPTextEncode",
                "inputs": {"text": prompt, "clip": ["4", 1]},
            },
            "7": {
                "class_type": "CLIPTextEncode",
                "inputs": {
                    "text": params.get("negative_prompt", ""),
                    "clip": ["4", 1],
                },
            },
            "3": {
                "class_type": "KSampler",
                "inputs": {
                    "model": ["4", 0],
                    "positive": ["6", 0],
                    "negative": ["7", 0],
                    "latent_image": ["5", 0],
                    "seed": self._seed(params),
                    "steps": int(params.get("steps", 20)),
                    "cfg": float(params.get("cfg", 7.0)),
                    "sampler_name": params.get("sampler_name", "euler"),
                    "scheduler": params.get("scheduler", "normal"),
                    "denoise": float(params.get("denoise", 1.0)),
                },
            },
            "8": {
                "class_type": "VAEDecode",
                "inputs": {"samples": ["3", 0], "vae": ["4", 2]},
            },
            "9": {
                "class_type": "SaveImage",
                "inputs": {"filename_prefix": "circuitry", "images": ["8", 0]},
            },
        }

    def _build_workflow_img2img(
        self,
        *,
        checkpoint: str,
        prompt: str,
        params: dict[str, Any],
        uploaded_filename: str,
    ) -> dict[str, Any]:
        """img2img workflow: load reference image → VAEEncode → KSampler with denoise < 1."""
        return {
            "4": {
                "class_type": "CheckpointLoaderSimple",
                "inputs": {"ckpt_name": checkpoint},
            },
            # Load the uploaded reference image
            "10": {
                "class_type": "LoadImage",
                "inputs": {"image": uploaded_filename, "upload": "image"},
            },
            # Encode reference image into latent space
            "11": {
                "class_type": "VAEEncode",
                "inputs": {"pixels": ["10", 0], "vae": ["4", 2]},
            },
            "6": {
                "class_type": "CLIPTextEncode",
                "inputs": {"text": prompt, "clip": ["4", 1]},
            },
            "7": {
                "class_type": "CLIPTextEncode",
                "inputs": {
                    "text": params.get("negative_prompt", ""),
                    "clip": ["4", 1],
                },
            },
            "3": {
                "class_type": "KSampler",
                "inputs": {
                    "model": ["4", 0],
                    "positive": ["6", 0],
                    "negative": ["7", 0],
                    "latent_image": ["11", 0],
                    "seed": self._seed(params),
                    "steps": int(params.get("steps", 20)),
                    "cfg": float(params.get("cfg", 7.0)),
                    "sampler_name": params.get("sampler_name", "euler"),
                    "scheduler": params.get("scheduler", "normal"),
                    "denoise": float(params.get("denoise", 0.80)),
                },
            },
            "8": {
                "class_type": "VAEDecode",
                "inputs": {"samples": ["3", 0], "vae": ["4", 2]},
            },
            "9": {
                "class_type": "SaveImage",
                "inputs": {"filename_prefix": "circuitry", "images": ["8", 0]},
            },
        }

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        prompt_text = params.get("prompt")
        if not prompt_text:
            raise ValueError("ComfyUIPlugin requires 'prompt' in params.")

        checkpoint = params.get("model") or self.default_model
        if not checkpoint:
            raise RuntimeError(
                "ComfyUIPlugin requires a checkpoint name via params['model'] "
                "or 'default_model' in plugin config."
            )

        # What the picture becomes is looked at before anything is sent.
        image_output = params.get("image_output") or self.default_image_output or "path"
        if image_output not in IMAGE_OUTPUTS:
            where = (
                "params['image_output']"
                if params.get("image_output")
                else "runtime.plugins.comfyui.default_image_output"
            )
            raise ValueError(
                f"ComfyUIPlugin: {where} must be one of {IMAGE_OUTPUTS}, got {image_output!r}."
            )
        image_dir = params.get("image_dir") or self.image_dir or "./output/images"
        _validate_image_dir(image_dir)

        base = self.base_url.rstrip("/")
        reference_image: str | None = params.get("reference_image")
        if params.get("workflow"):
            workflow = params["workflow"]
        elif reference_image:
            # Built first, as it looks at the numbers in *params*.
            workflow = self._build_workflow_img2img(
                checkpoint=checkpoint, prompt=prompt_text, params=params, uploaded_filename=""
            )
            uploaded_filename = self._upload_image(image_path=reference_image)
            workflow["10"]["inputs"]["image"] = uploaded_filename
        else:
            workflow = self._build_workflow(
                checkpoint=checkpoint, prompt=prompt_text, params=params
            )

        # Queue the prompt
        client_id = str(uuid.uuid4())
        queue_resp = self._curl_json(
            url=f"{base}/prompt",
            method="POST",
            payload={"prompt": workflow, "client_id": client_id},
            timeout_seconds=30,
        )
        prompt_id: str = queue_resp["prompt_id"]

        # Poll /history until complete
        deadline = time.monotonic() + timeout_seconds
        history: dict[str, Any] = {}
        while time.monotonic() < deadline:
            history = self._curl_json(
                url=f"{base}/history/{prompt_id}", timeout_seconds=10
            )
            if prompt_id in history:
                break
            time.sleep(self.poll_interval)
        else:
            raise RuntimeError(
                f"ComfyUI prompt {prompt_id!r} did not complete within {timeout_seconds}s"
            )

        # Find the first SaveImage output
        outputs = history[prompt_id].get("outputs", {})
        img_info: dict[str, Any] | None = None
        for node_output in outputs.values():
            images = node_output.get("images")
            if images:
                img_info = images[0]
                break

        if img_info is None:
            raise RuntimeError(
                f"ComfyUI prompt {prompt_id!r} completed but produced no image output"
            )

        # Download image bytes
        view_url = (
            f"{base}/view?"
            + urllib.parse.urlencode({
                "filename": img_info["filename"],
                "subfolder": img_info.get("subfolder", ""),
                "type": img_info.get("type", "output"),
            })
        )

        # An image that goes to a file, or is only named, isn't brought back.
        with output_limited_to(step_output_limit() if image_output == "base64" else None):
            image_bytes = self._curl_bytes(
                url=view_url, timeout_seconds=min(60, timeout_seconds)
            )

        if image_output == "base64":
            value: Any = base64.b64encode(image_bytes).decode()
        elif image_output == "url":
            value = view_url
        else:
            # Again: a folder on the way can have become a link since.
            validated_image_dir = _validate_image_dir(image_dir)
            os.makedirs(validated_image_dir, exist_ok=True)
            timestamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S")
            filename = f"comfyui_{timestamp}.png"
            filepath = os.path.join(str(validated_image_dir), filename)
            with open(filepath, "wb") as f:
                f.write(image_bytes)
            value = filepath

        return ToolResult(
            value=value,
            raw=history[prompt_id],
            stdout=None,
            stderr=None,
            exit_code=None,
        )

    def check(self) -> CheckResult:
        missing: list[str] = []
        if shutil.which("curl") is None:
            missing.append("binary:curl")
        else:
            # Routed through the same `--config` path as every other
            # curl call here, so argv never carries `base_url` and the
            # shared proxy rule applies (issue #818) -- `probe_head`
            # (the same helper ollama's own `check()` uses) treats any
            # HTTP response, even a 401/404/405, as reachable.
            try:
                proc = probe_head(
                    self.base_url.rstrip("/") + "/system_stats", timeout_seconds=2
                )
                if proc.returncode != 0:
                    missing.append(f"host:{redact_host_url(self.base_url)}")
            except Exception:
                missing.append(f"host:{redact_host_url(self.base_url)}")
        return CheckResult(ok=not missing, missing=missing)
