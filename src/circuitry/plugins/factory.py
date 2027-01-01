from __future__ import annotations

from collections.abc import Callable
from typing import Any

from . import (
    agent as _agent_mod,
)
from . import (
    awk as _awk_mod,
)
from . import (
    diff_patch as _diff_patch_mod,
)
from . import (
    docker as _docker_mod,
)
from . import (
    exiftool as _exiftool_mod,
)
from . import (
    gh as _gh_mod,
)
from . import (
    git as _git_mod,
)
from . import (
    gpg as _gpg_mod,
)
from . import (
    imagemagick as _imagemagick_mod,
)
from . import (
    kubectl as _kubectl_mod,
)
from . import (
    linter as _linter_mod,
)
from . import (
    mediainfo as _mediainfo_mod,
)
from . import (
    ocr as _ocr_mod,
)
from . import (
    pandoc as _pandoc_mod,
)
from . import (
    pdf_render as _pdf_render_mod,
)
from . import (
    ping as _ping_mod,
)
from . import (
    pytest as _pytest_mod,
)
from . import (
    ripgrep as _ripgrep_mod,
)
from . import (
    sed as _sed_mod,
)
from . import (
    sevenz as _sevenz_mod,
)
from . import (
    systemone as _systemone_mod,
)
from . import (
    traceroute as _traceroute_mod,
)
from . import (
    weather as _weather_mod,
)
from . import (
    web_search as _web_search_mod,
)
from . import (
    yt_dlp as _yt_dlp_mod,
)
from ._subprocess import plugin_binary_override, plugin_env_override
from .ask import AskPlugin
from .base import ToolPlugin
from .base64 import Base64Plugin
from .cel import CelPlugin
from .clock import ClockPlugin
from .comfyui import ComfyUIPlugin
from .csv import CsvPlugin
from .discord import DiscordPlugin
from .dns import DnsPlugin
from .email_smtp import EmailSmtpPlugin
from .embed import EmbedPlugin
from .env_vars import EnvVarsPlugin
from .ffmpeg import FfmpegPlugin
from .fs import FsPlugin
from .gcalendar import GCalendarPlugin
from .gdrive import GDrivePlugin
from .github import GitHubPlugin
from .gzip import GzipPlugin
from .hash import HashPlugin
from .hex import HexPlugin
from .html_extract import HtmlExtractPlugin
from .http import HttpPlugin
from .jira import JiraPlugin
from .json import JsonPlugin
from .linear import LinearPlugin
from .math import MathPlugin
from .mcp_client import McpPlugin
from .notion import NotionPlugin
from .pdf_extract import PdfExtractPlugin
from .playwright import PlaywrightPlugin
from .port_check import PortCheckPlugin
from .postgres import PostgresPlugin
from .process_list import ProcessListPlugin
from .python_eval import PythonEvalPlugin
from .regex import RegexPlugin
from .rerank import RerankPlugin
from .rss import RssPlugin
from .s3_tool import S3ToolPlugin
from .screenshot import ScreenshotPlugin
from .service import ServicePlugin
from .shell import ShellPlugin
from .slack import SlackPlugin
from .sql import make_plugin as _make_sql
from .sql.postgres import DEFAULT_SSLMODE as _POSTGRES_DEFAULT_SSLMODE
from .sql.postgres import INSECURE_SSLMODES as _POSTGRES_INSECURE_SSLMODES
from .surrealdb import DEFAULT_URL as _SURREALDB_DEFAULT_URL
from .surrealdb import SurrealDBPlugin
from .system_info import SystemInfoPlugin
from .tar import TarPlugin
from .uuid import UuidPlugin
from .validate_yaml import ValidateYamlPlugin
from .vector_search import VectorSearchPlugin
from .web_fetch import WebFetchPlugin
from .webhook import WebhookPlugin
from .whois import WhoisPlugin
from .wikipedia import WikipediaPlugin
from .xml import XmlPlugin
from .zip import ZipPlugin

PluginBuilder = Callable[[dict[str, Any]], ToolPlugin]


def _build_ffmpeg(cfg: dict[str, Any]) -> ToolPlugin:
    return FfmpegPlugin(
        binary=plugin_binary_override(cfg),
        env=plugin_env_override(cfg, plugin_name="ffmpeg"),
    )


def _build_comfyui(cfg: dict[str, Any]) -> ToolPlugin:
    return ComfyUIPlugin(
        base_url=cfg.get("base_url") or "http://localhost:8188",
        default_model=cfg.get("default_model") or "",
        default_image_output=cfg.get("default_image_output") or "path",
        image_dir=cfg.get("image_dir") or "./output/images",
        poll_interval=float(cfg.get("poll_interval") or 2.0),
    )


def _build_http(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return HttpPlugin()


# Stdlib-only tool plugins — none of these consume per-plugin config
# from runtime.plugins.<name>; behaviour is fully controlled per-effect
# via params. Builders ignore cfg.
def _build_clock(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return ClockPlugin()


def _build_ask(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return AskPlugin()


def _build_cel(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return CelPlugin()


def _build_math(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return MathPlugin()


def _build_regex(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return RegexPlugin()


def _build_json(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return JsonPlugin()


def _build_fs(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return FsPlugin()


def _build_csv(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return CsvPlugin()


def _build_email_smtp(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return EmailSmtpPlugin()


def _build_tar(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return TarPlugin()


def _build_zip(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return ZipPlugin()


def _build_gzip(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return GzipPlugin()


def _build_port_check(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return PortCheckPlugin()


def _build_env_vars(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return EnvVarsPlugin()


def _build_hash(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return HashPlugin()


def _build_base64(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return Base64Plugin()


def _build_hex(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return HexPlugin()


def _build_uuid(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return UuidPlugin()


def _build_validate_yaml(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return ValidateYamlPlugin()


# Subprocess wrapper plugins. Each module exposes ``make_plugin()`` that
# returns a configured GenericSubprocessTool (or a dedicated class for
# the multi-mode / sandboxed cases).
def _build_git(cfg: dict[str, Any]) -> ToolPlugin:
    return _git_mod.make_plugin(cfg)


def _build_ripgrep(cfg: dict[str, Any]) -> ToolPlugin:
    return _ripgrep_mod.make_plugin(cfg)


def _build_pytest(cfg: dict[str, Any]) -> ToolPlugin:
    return _pytest_mod.make_plugin(cfg)


def _build_awk(cfg: dict[str, Any]) -> ToolPlugin:
    return _awk_mod.make_plugin(cfg)


def _build_sed(cfg: dict[str, Any]) -> ToolPlugin:
    return _sed_mod.make_plugin(cfg)


def _build_pandoc(cfg: dict[str, Any]) -> ToolPlugin:
    return _pandoc_mod.make_plugin(cfg)


def _build_mediainfo(cfg: dict[str, Any]) -> ToolPlugin:
    return _mediainfo_mod.make_plugin(cfg)


def _build_imagemagick(cfg: dict[str, Any]) -> ToolPlugin:
    return _imagemagick_mod.make_plugin(cfg)


def _build_exiftool(cfg: dict[str, Any]) -> ToolPlugin:
    return _exiftool_mod.make_plugin(cfg)


def _build_yt_dlp(cfg: dict[str, Any]) -> ToolPlugin:
    return _yt_dlp_mod.make_plugin(cfg)


def _build_sevenz(cfg: dict[str, Any]) -> ToolPlugin:
    return _sevenz_mod.make_plugin(cfg)


def _build_ping(cfg: dict[str, Any]) -> ToolPlugin:
    return _ping_mod.make_plugin(cfg)


def _build_traceroute(cfg: dict[str, Any]) -> ToolPlugin:
    return _traceroute_mod.make_plugin(cfg)


def _build_docker(cfg: dict[str, Any]) -> ToolPlugin:
    return _docker_mod.make_plugin(cfg)


def _build_kubectl(cfg: dict[str, Any]) -> ToolPlugin:
    return _kubectl_mod.make_plugin(cfg)


def _build_gh(cfg: dict[str, Any]) -> ToolPlugin:
    return _gh_mod.make_plugin(cfg)


def _build_linter(cfg: dict[str, Any]) -> ToolPlugin:
    return _linter_mod.make_plugin(cfg)


def _build_ocr(cfg: dict[str, Any]) -> ToolPlugin:
    return _ocr_mod.make_plugin(cfg)


def _build_shell(cfg: dict[str, Any]) -> ToolPlugin:
    pinned = cfg.get("allowed_commands")
    if pinned is not None:
        if not isinstance(pinned, list) or not all(isinstance(c, str) for c in pinned):
            raise ValueError(
                "runtime.plugins.shell.allowed_commands must be a list of strings."
            )
        pinned = tuple(pinned)
    return ShellPlugin(pinned_allowed_commands=pinned)


# Delegated coding-agent session (pi / Claude Code). Reads the default
# engine and each engine's binary from runtime.plugins.agent.
def _build_agent(cfg: dict[str, Any]) -> ToolPlugin:
    return _agent_mod.make_plugin(cfg)


def _build_service(cfg: dict[str, Any]) -> ToolPlugin:
    state_dir = cfg.get("state_dir")
    if state_dir is not None and not isinstance(state_dir, str):
        raise ValueError("runtime.plugins.service.state_dir must be a path string.")
    pinned = cfg.get("allowed_commands")
    if pinned is not None:
        if not isinstance(pinned, list) or not all(isinstance(c, str) for c in pinned):
            raise ValueError(
                "runtime.plugins.service.allowed_commands must be a list of strings."
            )
        pinned = tuple(pinned)
    return ServicePlugin(state_dir=state_dir or None, pinned_allowed_commands=pinned)


def _build_gpg(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return _gpg_mod.GpgPlugin()


def _build_diff_patch(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return _diff_patch_mod.DiffPatchPlugin()


def _build_pdf_render(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return _pdf_render_mod.PdfRenderPlugin()


# Reads the default engine and where each engine is from
# runtime.plugins.web_search; the keys come from the environment only.
def _build_web_search(cfg: dict[str, Any]) -> ToolPlugin:
    return _web_search_mod.make_plugin(cfg)


def _build_weather(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return _weather_mod.WeatherPlugin()


# PyPI-dep tool plugins. Lazy imports inside execute() — instantiation
# never fails, so missing deps surface only when actually invoked or
# when check() is called.
def _build_dns(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return DnsPlugin()


def _build_whois(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return WhoisPlugin()


def _build_pdf_extract(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return PdfExtractPlugin()


def _build_xml(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return XmlPlugin()


def _build_html_extract(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return HtmlExtractPlugin()


def _build_system_info(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return SystemInfoPlugin()


def _build_process_list(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return ProcessListPlugin()


def _build_wikipedia(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return WikipediaPlugin()


def _build_rss(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return RssPlugin()


def _build_webhook(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return WebhookPlugin()


def _build_web_fetch(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return WebFetchPlugin()


def _build_python_eval(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return PythonEvalPlugin()


# SDK / cloud / browser / ML tool plugins. Lazy imports inside execute()
# — the dataclass instantiation never fails, the dep error surfaces
# at invocation or via check().
def _build_linear(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return LinearPlugin()


def _build_slack(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return SlackPlugin()


def _build_discord(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return DiscordPlugin()


def _build_github(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return GitHubPlugin()


def _build_jira(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return JiraPlugin()


def _build_notion(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return NotionPlugin()


def _build_gcalendar(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return GCalendarPlugin()


def _build_gdrive(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return GDrivePlugin()


def _build_s3_tool(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return S3ToolPlugin()


# SurrealDB reads url / namespace / database from
# runtime.plugins.surrealdb. Credentials are deliberately absent here —
# the plugin takes them from the environment only, so nothing secret can
# reach runtime.effective_settings or persisted state.
def _build_surrealdb(cfg: dict[str, Any]) -> ToolPlugin:
    return SurrealDBPlugin(
        url=str(cfg.get("url") or _SURREALDB_DEFAULT_URL),
        namespace=str(cfg.get("namespace") or ""),
        database=str(cfg.get("database") or ""),
    )


# sql reads the settings of each kind from runtime.plugins.sql.<kind>, and for
# `kind: postgres` those of runtime.plugins.postgres as well, so build_plugin
# hands it all of runtime.plugins.
def _build_sql(cfg: dict[str, Any]) -> ToolPlugin:
    return _make_sql({"sql": cfg})


# postgres (the old name of `sql` with `kind: postgres`, #851) reads host/port/dbname/sslmode/
# connect_timeout_s/statement_timeout_ms from runtime.plugins.postgres --
# all non-secret. Credentials are deliberately absent here: the plugin
# takes them from DATABASE_URL / the libpq env vars only, never from this
# config, so nothing secret can reach runtime.effective_settings or
# persisted state.
def _build_postgres(cfg: dict[str, Any]) -> ToolPlugin:
    sslmode = str(cfg.get("sslmode") or _POSTGRES_DEFAULT_SSLMODE).strip().lower()
    allow_insecure = bool(cfg.get("allow_insecure", False))
    if sslmode in _POSTGRES_INSECURE_SSLMODES and not allow_insecure:
        raise ValueError(
            "Insecure postgres sslmode requested. Set runtime.plugins.postgres.sslmode to "
            "'require'/'verify-ca'/'verify-full', or explicitly set "
            "runtime.plugins.postgres.allow_insecure=true for local development."
        )
    return PostgresPlugin(
        host=str(cfg["host"]) if cfg.get("host") else None,
        port=int(cfg["port"]) if cfg.get("port") else None,
        dbname=str(cfg["dbname"]) if cfg.get("dbname") else None,
        sslmode=sslmode,
        connect_timeout_s=int(cfg["connect_timeout_s"]) if cfg.get("connect_timeout_s") else None,
        statement_timeout_ms=(
            int(cfg["statement_timeout_ms"]) if cfg.get("statement_timeout_ms") else None
        ),
    )


# systemone reads base_url / api_key_env / allow_remote from
# runtime.plugins.systemone; the key itself comes from the named environment
# variable at dispatch, so nothing secret can reach config or saved state.
# build_plugin also hands it the effect's project confinement (see below).
def _build_systemone(cfg: dict[str, Any]) -> ToolPlugin:
    return _systemone_mod.build(cfg)


def _build_playwright(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return PlaywrightPlugin()


def _build_screenshot(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return ScreenshotPlugin()


def _build_embed(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return EmbedPlugin()


def _build_rerank(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return RerankPlugin()


def _build_vector_search(cfg: dict[str, Any]) -> ToolPlugin:
    del cfg
    return VectorSearchPlugin()


# MCP client — bridges orchestrations to external Model Context Protocol
# servers declared under runtime.plugins.mcp.servers. The only builder
# besides comfyui that consumes per-plugin config.
def _build_mcp(cfg: dict[str, Any], *, limited: bool = False) -> ToolPlugin:
    return McpPlugin(servers=dict(cfg.get("servers") or {}), limited=limited)


PLUGIN_REGISTRY: dict[str, PluginBuilder] = {
    "ffmpeg": _build_ffmpeg,
    "comfyui": _build_comfyui,
    "http": _build_http,
    # Stdlib-only catalog
    "clock": _build_clock,
    "ask": _build_ask,
    "cel": _build_cel,
    "math": _build_math,
    "regex": _build_regex,
    "json": _build_json,
    "fs": _build_fs,
    "csv": _build_csv,
    "email_smtp": _build_email_smtp,
    "tar": _build_tar,
    "zip": _build_zip,
    "gzip": _build_gzip,
    "port_check": _build_port_check,
    "env_vars": _build_env_vars,
    "hash": _build_hash,
    "base64": _build_base64,
    "hex": _build_hex,
    "uuid": _build_uuid,
    "validate_yaml": _build_validate_yaml,
    # Subprocess wrappers (binary on PATH).
    "git": _build_git,
    "ripgrep": _build_ripgrep,
    "pytest": _build_pytest,
    "awk": _build_awk,
    "sed": _build_sed,
    "pandoc": _build_pandoc,
    "mediainfo": _build_mediainfo,
    "imagemagick": _build_imagemagick,
    "exiftool": _build_exiftool,
    "yt_dlp": _build_yt_dlp,
    "7z": _build_sevenz,
    "ping": _build_ping,
    "traceroute": _build_traceroute,
    "docker": _build_docker,
    "kubectl": _build_kubectl,
    "gh": _build_gh,
    "linter": _build_linter,
    "ocr": _build_ocr,
    "shell": _build_shell,
    "agent": _build_agent,
    "service": _build_service,
    "gpg": _build_gpg,
    "diff_patch": _build_diff_patch,
    "pdf_render": _build_pdf_render,
    "web_search": _build_web_search,
    "weather": _build_weather,
    # Pure-Python PyPI-dep catalog.
    "dns": _build_dns,
    "whois": _build_whois,
    "pdf_extract": _build_pdf_extract,
    "xml": _build_xml,
    "html_extract": _build_html_extract,
    "system_info": _build_system_info,
    "process_list": _build_process_list,
    "wikipedia": _build_wikipedia,
    "rss": _build_rss,
    "webhook": _build_webhook,
    "web_fetch": _build_web_fetch,
    "python_eval": _build_python_eval,
    # SDK / cloud / browser / ML.
    "linear": _build_linear,
    "slack": _build_slack,
    "discord": _build_discord,
    "github": _build_github,
    "jira": _build_jira,
    "notion": _build_notion,
    "gcalendar": _build_gcalendar,
    "gdrive": _build_gdrive,
    "s3": _build_s3_tool,
    "surrealdb": _build_surrealdb,
    "sql": _build_sql,
    "postgres": _build_postgres,
    "systemone": _build_systemone,
    "playwright": _build_playwright,
    "screenshot": _build_screenshot,
    "embed": _build_embed,
    "rerank": _build_rerank,
    "vector_search": _build_vector_search,
    # MCP client.
    "mcp": _build_mcp,
}


def _supported_names() -> tuple[str, ...]:
    return tuple(sorted(PLUGIN_REGISTRY.keys()))


# Back-compat alias.
SUPPORTED_PLUGINS = tuple(_supported_names())


def unknown_plugin_message(plugin_name: str) -> str:
    from ..core.document_check import only_close_name

    supported = ", ".join(_supported_names())
    meant = only_close_name(plugin_name, PLUGIN_REGISTRY)
    hint = f" Did you mean {meant!r}?" if meant is not None else ""
    return (
        f"Unknown plugin: {plugin_name!r}.{hint} Supported plugins: {supported}. "
        "Check the 'provider' field on your tool effect."
    )


def build_plugin(
    *,
    plugin_name: str,
    runtime: dict[str, Any],
    limited: bool = False,
    confine_to: str | None = None,
) -> ToolPlugin:
    """
    Build a plugin instance from configuration.

    *limited* and *confine_to* (``ToolDefinition.limited`` and ``.confine_to``)
    confine the paths a tool effect names; only ``systemone`` reads them. Three
    states: limited with a project (reads only inside it), limited with no
    project (``confine_to`` is ``None``: refuses every read), and not limited
    (the default: a trusted document, unconfined). ``mcp`` reads *limited*
    too, for what an error of its says, and ``sql``, for its ``url``.

    Plugins register themselves in PLUGIN_REGISTRY: a dict from canonical
    lower-case name to a builder callable that takes the per-plugin config
    dict (read from runtime.plugins.<plugin_name>) and returns a ToolPlugin.
    """
    plugin_name = (plugin_name or "").strip().lower()
    plugins_cfg = (runtime or {}).get("plugins") or {}

    builder = PLUGIN_REGISTRY.get(plugin_name)
    if builder is None:
        raise ValueError(unknown_plugin_message(plugin_name))

    cfg = plugins_cfg.get(plugin_name) or {}
    if plugin_name == "systemone":
        # The one plugin that reads a path the document names.
        return _systemone_mod.build(cfg, limited=limited, confine_to=confine_to)
    if plugin_name == "sql":
        return _make_sql(plugins_cfg, limited=limited)
    if plugin_name == "mcp":
        return _build_mcp(cfg, limited=limited)
    if plugin_name == "validate_yaml":
        # What a document may name is the run's own configuration.
        return ValidateYamlPlugin(runtime=runtime or {})
    return builder(cfg)
