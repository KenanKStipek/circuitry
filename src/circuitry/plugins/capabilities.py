"""Capability tags for tool plugins — what a document's use of one can do
to the host. A plugin's own tags hold for every use of it; a few plugins
need one more when their params ask for it (:func:`tool_capabilities`).

Read by the capability-consent gate (:mod:`circuitry.cli.document_consent`)
to work out, statically, which capabilities a document's tool effects need
before any of it runs. The tag lives here, next to
:data:`circuitry.plugins.factory.PLUGIN_REGISTRY`, keyed by the same plugin
name — one registry, so the two can never drift apart.

Seven capabilities, the ones a consent prompt can meaningfully explain to a
user:

* ``shell`` — runs an external binary with effect-supplied arguments
  (covers the dedicated ``shell`` plugin and every "subprocess wrapper"
  plugin in :mod:`circuitry.plugins.factory` — a fixed binary with
  structured args is still a general-purpose execution surface, and most of
  these can write arbitrary files as a side effect of running).
* ``python_eval`` — evaluates Python source the document supplies, or that a
  local folder it loads brings along (a model, a vector store).
* ``fs-write`` — writes or deletes arbitrary local paths without shelling
  out (the stdlib-only archive/filesystem plugins).
* ``fs-read`` — reads a local file the document names. Only asked for on its
  own: ``shell``, ``python_eval`` and ``fs-write`` can read one too.
* ``network`` — reaches a remote host: an HTTP(S) API, a cloud/SaaS SDK, a
  DNS/whois/ping-style probe, or a download. What a prompt has whoever runs
  the model do there counts (:func:`prompt_capabilities`): an image by its
  URL, which is fetched and can carry anything the document knows, or tools
  of the provider's own.
* ``env`` — reads this process's environment variables, where API keys live,
  or has one of those keys sent to an address that the document names.
* ``ask`` — asks you questions while it runs.

Many plugins carry more than one tag (``git`` writes to the working tree
*and* can push over the network; ``ffmpeg`` shells out *and* writes its
output file) — the consent prompt lists the union for the whole document.
A plugin absent from :data:`PLUGIN_CAPABILITIES` needs none: it only reads
its own parameters and returns a value (``math``, ``regex``, ``json``, ...).
"""

from __future__ import annotations

import os.path
import re
from collections.abc import Mapping
from typing import Any

SHELL = "shell"
PYTHON_EVAL = "python_eval"
FS_WRITE = "fs-write"
FS_READ = "fs-read"
NETWORK = "network"
ENV = "env"
ASK = "ask"

#: Every capability the consent gate understands, in the order a prompt
#: lists them.
CAPABILITIES: tuple[str, ...] = (SHELL, PYTHON_EVAL, FS_WRITE, FS_READ, NETWORK, ENV, ASK)

#: Tool-plugin registry name -> the capabilities using it requires. Keyed
#: the same as :data:`circuitry.plugins.factory.PLUGIN_REGISTRY`; a name
#: absent here needs none (see module docstring).
PLUGIN_CAPABILITIES: dict[str, frozenset[str]] = {
    # The dedicated shell-execution and Python-evaluation plugins.
    "shell": frozenset({SHELL}),
    "python_eval": frozenset({PYTHON_EVAL}),
    # A delegated coding-agent session: runs the CLI and whatever the agent
    # decides to run, edits files, and calls its model over the network.
    "agent": frozenset({SHELL, FS_WRITE, NETWORK}),
    # Subprocess wrappers: a binary on PATH, run with effect-supplied args.
    "docker": frozenset({SHELL, NETWORK}),
    "kubectl": frozenset({SHELL, NETWORK}),
    "gh": frozenset({SHELL, NETWORK}),
    "git": frozenset({SHELL, NETWORK}),
    "yt_dlp": frozenset({SHELL, NETWORK}),
    "ripgrep": frozenset({SHELL}),
    "pytest": frozenset({SHELL}),
    "awk": frozenset({SHELL}),
    "sed": frozenset({SHELL}),
    "pandoc": frozenset({SHELL}),
    "mediainfo": frozenset({SHELL}),
    "imagemagick": frozenset({SHELL}),
    "exiftool": frozenset({SHELL}),
    "7z": frozenset({SHELL}),
    "ping": frozenset({SHELL, NETWORK}),
    "traceroute": frozenset({SHELL, NETWORK}),
    "linter": frozenset({SHELL}),
    "ocr": frozenset({SHELL}),
    "gpg": frozenset({SHELL}),
    "diff_patch": frozenset({SHELL}),
    "pdf_render": frozenset({SHELL}),
    "ffmpeg": frozenset({SHELL}),
    # Starts a long-running process; an http(s) readiness check reaches a URL.
    "service": frozenset({SHELL, NETWORK}),
    # Stdlib-only filesystem writers (no subprocess).
    "fs": frozenset({FS_WRITE}),
    "tar": frozenset({FS_WRITE}),
    "zip": frozenset({FS_WRITE}),
    "gzip": frozenset({FS_WRITE}),
    # Downloads a model to work with when it is given text without vectors, and
    # runs what its store holds: chromadb before 1.0 unpickles the index.
    "vector_search": frozenset({PYTHON_EVAL, FS_WRITE, NETWORK}),
    # Network-reaching plugins: HTTP family, cloud/SaaS SDKs, probes.
    "comfyui": frozenset({NETWORK}),
    "http": frozenset({NETWORK}),
    "email_smtp": frozenset({NETWORK}),
    "port_check": frozenset({NETWORK}),
    "dns": frozenset({NETWORK}),
    "whois": frozenset({NETWORK}),
    "rss": frozenset({NETWORK}),
    "wikipedia": frozenset({NETWORK}),
    "webhook": frozenset({NETWORK}),
    "web_fetch": frozenset({NETWORK}),
    "web_search": frozenset({NETWORK}),
    "weather": frozenset({NETWORK}),
    "s3": frozenset({NETWORK}),
    "surrealdb": frozenset({NETWORK}),
    "postgres": frozenset({NETWORK}),
    # By its kind, which its params say (:func:`tool_capabilities`): a server, a
    # file, or both. This is what it is without them.
    "sql": frozenset({FS_WRITE, FS_READ, NETWORK}),
    "systemone": frozenset({NETWORK}),
    "mcp": frozenset({NETWORK}),
    "linear": frozenset({NETWORK}),
    "slack": frozenset({NETWORK}),
    "discord": frozenset({NETWORK}),
    "github": frozenset({NETWORK}),
    "jira": frozenset({NETWORK}),
    "notion": frozenset({NETWORK}),
    "gcalendar": frozenset({NETWORK}),
    "gdrive": frozenset({NETWORK, FS_WRITE}),
    "playwright": frozenset({NETWORK}),
    "screenshot": frozenset({NETWORK, FS_WRITE}),
    # Both load a model by the name the document gives, and download it first
    # when it isn't here yet. (From a local folder: `_loads_a_folder`.)
    "embed": frozenset({NETWORK}),
    "rerank": frozenset({NETWORK}),
    # Readers of this machine.
    "pdf_extract": frozenset({FS_READ}),
    "env_vars": frozenset({ENV}),
    "ask": frozenset({ASK}),
}

#: Every :data:`circuitry.plugins.factory.PLUGIN_REGISTRY` name *not* in
#: :data:`PLUGIN_CAPABILITIES` — a deliberate "needs nothing" classification,
#: not the absence of one. ``test_every_plugin_registry_entry_is_classified``
#: (``tests/plugins/test_capabilities.py``) asserts every registry key is in
#: exactly one of this set and :data:`PLUGIN_CAPABILITIES`, so a newly added
#: plugin fails CI until someone puts it in one or the other — the tag table
#: can drift by omission (a plugin nobody classified) as easily as by a typo,
#: and only this closes that half.
NO_CAPABILITIES: frozenset[str] = frozenset(
    {
        "clock",
        "cel",
        "math",
        "regex",
        "json",
        "csv",
        "hash",
        "base64",
        "hex",
        "uuid",
        "validate_yaml",
        "xml",
        "html_extract",
        "system_info",
        "process_list",
    }
)

#: Tools that read a local file only when their ``from_path`` says so.
_FROM_PATH_READERS = frozenset({"csv", "xml", "html_extract", "hash"})

#: Tools that open what their ``url`` names: a web page, or a local file
#: (``file://``; a plain path for ``rss``).
_PAGE_OPENERS = frozenset({"playwright", "screenshot", "rss"})

#: Tools that load the model that their ``model`` names.
_MODEL_LOADERS = frozenset({"embed", "rerank"})

#: The keys of a prompt's ``params:`` that say how a model answers. All of
#: ``params`` goes to the provider as it is, so any other key (``tools``,
#: ``messages``, ``mcp_servers``, a web search switch) may have it reach the
#: network for the document. A setting missing here is only asked about.
_ANSWER_SETTINGS = frozenset(
    {
        # how to pick the next token
        "temperature", "top_p", "top_k", "top_a", "min_p", "typical_p", "typical",
        "tfs_z", "seed", "random_seed", "logit_bias", "bad_words", "bad_words_ids",
        "presence_penalty", "frequency_penalty", "repetition_penalty", "repeat_penalty",
        "repeat_last_n", "penalize_newline", "penalize_nl", "no_repeat_ngram_size",
        "encoder_repetition_penalty", "dry_multiplier", "dry_base",
        "dry_allowed_length", "dry_penalty_last_n", "xtc_probability", "xtc_threshold",
        "dynatemp_range", "dynatemp_exponent", "mirostat", "mirostat_mode",
        "mirostat_tau", "mirostat_eta", "epsilon_cutoff", "eta_cutoff", "min_keep",
        "samplers", "do_sample", "use_beam_search", "num_beams", "length_penalty",
        "early_stopping", "allowed_token_ids", "watermark",
        # how much to say, and when to stop
        "max_tokens", "max_completion_tokens", "max_output_tokens", "max_new_tokens",
        "min_tokens", "min_new_tokens", "num_predict", "n_predict", "n", "best_of",
        "stop", "stop_sequences", "stop_token_ids", "ignore_eos", "truncate",
        "truncate_prompt_tokens", "t_max_predict_ms", "include_stop_str_in_output",
        # how much to think
        "reasoning", "reasoning_effort", "reasoning_format", "reasoning_budget",
        "include_reasoning", "thinking", "thinking_budget", "think",
        "enable_thinking", "effort", "verbosity",
        # the form of the answer
        "response_format", "format", "output_config", "grammar", "json_schema",
        "guided_json", "guided_regex", "guided_choice", "guided_grammar",
        "structured_outputs", "logprobs", "top_logprobs", "n_probs", "echo", "details",
        "decoder_input_details", "top_n_tokens", "return_full_text", "stream",
        "stream_options", "skip_special_tokens", "spaces_between_special_tokens",
        # the text around the prompt
        "system", "suffix", "template", "raw", "chat_template_kwargs",
        "add_generation_prompt", "continue_final_message", "add_special_tokens",
        "transforms", "prediction", "safe_prompt", "safety_settings",
        # which model, and how it is served
        "model", "models", "provider", "route", "service_tier", "keep_alive", "store",
        "user", "metadata", "cache_control", "cache_prompt", "prompt_cache_key",
        "prompt_cache_retention", "num_ctx", "num_batch", "num_gpu", "main_gpu",
        "num_thread", "num_keep", "n_keep", "n_discard", "id_slot",
        "draft_num_predict", "numa", "use_mmap", "use_mlock", "low_vram",
        "vocab_only", "f16_kv",
    }
)  # fmt: skip

#: JSON Schema's own addresses: a schema names one as its version.
_METASCHEMAS = ("http://json-schema.org/", "https://json-schema.org/")


def capabilities_of(plugin_name: str) -> frozenset[str]:
    """The capabilities referencing tool plugin *plugin_name* requires.

    An unrecognized or untagged name needs none — the empty set, never an
    error; the consent gate cares only about the ones it names. For one use
    of the plugin, with its params, see :func:`tool_capabilities`.
    """
    return PLUGIN_CAPABILITIES.get((plugin_name or "").strip().lower(), frozenset())


def _reads_a_file(
    plugin_name: str, params: Mapping[str, Any], *, overlaid: bool, final: bool
) -> bool:
    """Whether this use of *plugin_name* reads a local file that its tags
    don't tell of. *overlaid*: ``params_json`` can set any param at run time.
    *final*: this is what the tool runs with, so a ``{{`` in it is only text.
    """
    from .base import _as_bool

    def templated(value: str) -> bool:
        return not final and "{{" in value

    if plugin_name in _FROM_PATH_READERS:
        return overlaid or _as_bool(params.get("from_path"))
    if plugin_name == "s3":
        if overlaid:
            return True
        mode = params.get("mode") or "list"
        puts = not isinstance(mode, str) or templated(mode) or mode.lower() == "put"
        return puts and params.get("path") is not None
    if plugin_name == "comfyui":
        return overlaid or bool(params.get("reference_image"))
    if plugin_name in _PAGE_OPENERS:
        # What a template renders to is checked when the tool runs: asking
        # for this up front would ask it of every page a user names.
        url = params.get("url")
        return (
            isinstance(url, str)
            and not templated(url)
            and not url.strip().lower().startswith(("http://", "https://"))
        )
    return False


def _loads_a_folder(
    plugin_name: str, params: Mapping[str, Any], *, final: bool
) -> bool:
    """Whether this use of *plugin_name* loads a model from a local folder.
    One can name Python in it for the loader to run (sentence-transformers
    before 6.0). *final* as for :func:`_reads_a_file`: a name that isn't known
    yet is looked at when the tool runs, or it would be asked of every model a
    user names."""
    model = params.get("model")
    if plugin_name not in _MODEL_LOADERS or not model:
        return False
    name = str(model)
    if not final and "{{" in name:
        return False
    # (A model's name is `name` or `owner/name`. Only for one of those is it
    # looked at what is here, or a document could ask about any file.)
    is_name = re.fullmatch(r"\w[\w.-]*(/\w[\w.-]*)?", name, re.ASCII)
    return is_name is None or os.path.exists(name)


def written_params(effect: Mapping[str, Any]) -> dict[str, Any]:
    """What a ``tool`` effect gives its tool, as written: its ``params``, and
    the ``model`` beside them where they have none."""
    params = effect.get("params")
    return {"model": effect.get("model"), **(params if isinstance(params, Mapping) else {})}


def tool_capabilities(
    plugin_name: str, params: Any = None, *, overlaid: bool = False, final: bool = False
) -> frozenset[str]:
    """What one use of tool *plugin_name* needs: its tags, ``fs-read`` when its
    *params* have it read a local file, and ``python_eval`` when they have it
    load a model from a local folder. For ``sql`` it is what its ``kind`` needs.

    *params* are the document's own (:func:`written_params`), before a template
    renders, or, when *final*, the ones it is about to run with. *overlaid* says that
    ``params_json`` can still change them. What can't be known counts as a
    yes, but for a page's or a model's templated name: that is looked at when
    the tool runs.
    """
    needed = capabilities_of(plugin_name)
    name = (plugin_name or "").strip().lower()
    given = params if isinstance(params, Mapping) else {}
    if name == "sql":
        from .sql import capabilities

        return capabilities(given, overlaid=overlaid, final=final)
    if _reads_a_file(name, given, overlaid=overlaid, final=final):
        needed |= {FS_READ}
    if _loads_a_folder(name, given, final=final):
        needed |= {PYTHON_EVAL}
    return needed


def image_capabilities(ref: Any) -> frozenset[str]:
    """What showing a model the image at *ref* needs: ``network`` for a URL,
    ``fs-read`` for a local path, both for a template that could be either.
    """
    if not isinstance(ref, str) or not ref.strip():
        return frozenset()
    if ref.strip().startswith(("http://", "https://")):
        return frozenset({NETWORK})
    if ref.strip().startswith("{{"):
        return frozenset({FS_READ, NETWORK})
    return frozenset({FS_READ})


def _names_a_server(value: Any) -> bool:
    """Whether any text in *value* holds an address (``://``) other than JSON
    Schema's own."""
    if isinstance(value, str):
        for known in _METASCHEMAS:
            value = value.replace(known, "")
        return "://" in value
    if isinstance(value, Mapping):
        return any(_names_a_server(key) or _names_a_server(item) for key, item in value.items())
    return isinstance(value, list) and any(_names_a_server(item) for item in value)


def model_capabilities(*names: Any) -> frozenset[str]:
    """What the models a document names need: ``network`` for the address of a
    server, which some litellm models are (``oobabooga/https://…``) and which
    is then sent the prompt, and ``env``, as litellm can send the user's key
    along (1.61 does for ``huggingface/https://…``). *names* are texts, or lists
    and mappings of them."""
    return frozenset({NETWORK, ENV}) if _names_a_server(list(names)) else frozenset()


def prompt_capabilities(effect: Mapping[str, Any]) -> frozenset[str]:
    """What a ``prompt`` effect, as written, has whoever runs the model do:
    look at its images, and whatever its ``params`` ask for beyond how to
    answer, or name by an address. A plain prompt needs nothing.

    The compiler keeps this with the prompt (``PromptDefinition.needs``), and
    it is checked again when the prompt runs.
    """
    needed = set(
        model_capabilities(
            effect.get("model"), effect.get("provider"), effect.get("provider_fallbacks")
        )
    )
    assets = effect.get("assets")
    for asset in assets if isinstance(assets, list) else ():
        # Any other kind is never read or sent.
        if isinstance(asset, Mapping) and asset.get("kind") == "image":
            needed |= image_capabilities(asset.get("ref"))
    params = effect.get("params")
    if isinstance(params, Mapping) and (
        any(value is not None and key not in _ANSWER_SETTINGS for key, value in params.items())
        or _names_a_server(params)
    ):
        needed.add(NETWORK)
    return frozenset(needed)
