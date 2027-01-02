"""Defense-in-depth redaction of credential-like values before serialization.

This is intentionally a deny-list, not a guarantee. It targets the most common
shapes of accidental leaks (api_key fields, base_url userinfo, JWT-shaped
strings) so that artifacts written to disk or printed to the console
(`runtime.effective_settings`, `last-run.json`, `--out`, `--json`,
`--live-state`) do not echo back secrets the user passed in. For real secret
hygiene the recommendation in `docs/threat-model.md` still stands: pass
credentials via environment variables, never `-e`.
"""

from __future__ import annotations

import re
from collections.abc import Mapping, Sequence
from typing import Any
from urllib.parse import urlsplit, urlunsplit

from .. import http_conventions
from ..recorders import address
from ..recorders.kinds import KINDS, RecorderKind, kind_called, kind_of_module
from ..recorders.settings import is_given
from ..secrets import secret_ref

REDACTED = "***REDACTED***"

#: Keys whose string VALUE gets the URL redaction rule
#: (:func:`http_conventions.redact_url`), regardless of its shape --
#: Circuitry's own literal names, plus any key ending in ``_url`` or
#: ``_proxy`` (which already covers the proxy environment variables:
#: ``http_proxy``, ``https_proxy``, ``all_proxy``, ``no_proxy``, either
#: case). Matched case-insensitively.
_URL_KEY_NAMES = frozenset({"url", "base_url", "api_base", "endpoint", "expo_url", "proxy"})

# Keys whose VALUES should be redacted regardless of content.
# Match is case-insensitive against the final segment of dotted/snake/kebab keys.
_SENSITIVE_KEY_RE = re.compile(
    r"(?ix)^"
    r"(.*[_\-\.])?"
    r"(api[_\-]?key|access[_\-]?key|secret[_\-]?key"
    r"|auth[_\-]?token|access[_\-]?token|bearer[_\-]?token|id[_\-]?token"
    r"|refresh[_\-]?token|session[_\-]?token|csrf[_\-]?token"
    r"|authorization|password|passphrase|client[_\-]?secret"
    r"|set[_\-]?cookie|cookie"
    r"|secret|token|credentials?)$"
)

# Standalone JWT (three base64url segments separated by dots). Every real
# JWT header starts with "eyJ" (base64url of the JSON header's leading
# '{"'), so requiring it keeps plain dotted names (www.example.com,
# a.tar.gz, 1.2.3) from matching.
_JWT_RE = re.compile(r"^eyJ[A-Za-z0-9_\-]+\.[A-Za-z0-9_\-]+\.[A-Za-z0-9_\-]+$")

# Common API-key shapes — long base64url-ish or hex strings, often with a
# vendor prefix. Conservative: require at least 32 chars to avoid false
# positives on short identifiers.
_KEYISH_RE = re.compile(
    r"(?:^sk-[A-Za-z0-9_\-]{20,}$)"
    r"|(?:^xox[abposr]-[A-Za-z0-9\-]{20,}$)"
    r"|(?:^ghp_[A-Za-z0-9]{30,}$)"
    r"|(?:^Bearer\s+[A-Za-z0-9_\-\.=]{16,}$)"
)


def _redact_url(value: str) -> str:
    """If a URL contains userinfo (user[:pass]@host), strip it -- the
    redaction of an ordinary string: both
    ``scheme`` and ``netloc`` (so bare prose with a stray ``://`` or
    ``@`` never matches) and the ``@`` inside ``netloc`` itself (so a
    plain email address, or a URL with no userinfo, never matches).
    """
    try:
        parts = urlsplit(value)
    except ValueError:
        return value
    if not parts.scheme or not parts.netloc:
        return value
    if "@" not in parts.netloc:
        return value
    _, _, host = parts.netloc.rpartition("@")
    redacted_netloc = f"{REDACTED}@{host}"
    return urlunsplit((parts.scheme, redacted_netloc, parts.path, parts.query, parts.fragment))


def _is_token_shaped(value: str) -> bool:
    """Whether *value* is a JWT or API-key-shaped string -- the
    ordinary-string rule, applied first even to a string under a
    URL key (:func:`_is_url_key`): a token-shaped value redacts
    wholesale regardless of the key it's under -- a URL key's own value
    is never sent *only* through
    :func:`http_conventions.redact_url`.
    """
    return bool(_JWT_RE.match(value) or _KEYISH_RE.match(value))


def _redact_string(value: str) -> str:
    """An ordinary string's redaction: a JWT
    or API-key-shaped string wholesale, a URL that carries both
    ``://`` and ``@`` through :func:`_redact_url`, anything else
    unchanged. The URL rule in :func:`http_conventions.redact_url`
    never applies here -- only to a string under a URL key
    (:func:`_is_url_key`), handled by :func:`redact` itself.
    """
    if _is_token_shaped(value):
        return REDACTED
    if "://" in value and "@" in value:
        return _redact_url(value)
    return value


def _is_sensitive_key(key: str) -> bool:
    return bool(_SENSITIVE_KEY_RE.match(key))


def _is_url_key(key: str) -> bool:
    """Whether *key* names a value :func:`http_conventions.redact_url`
    applies to, regardless of its content.
    """
    lower = key.lower()
    return lower in _URL_KEY_NAMES or lower.endswith(("_url", "_proxy"))


def _redact_adapter_env(adapters: Any) -> Any:
    """``runtime.adapters`` with every ``<adapter>.env`` value replaced.

    ``env`` is the environment an adapter alias gives its CLI (a config
    directory, a profile name, ...): whatever it holds, none of it belongs in
    an artifact. The variable names stay, so a reader can see what is set. An
    ``env`` that is not a mapping (a config error preflight rejects, but the
    snapshot is written first) is replaced whole.
    """
    if not isinstance(adapters, dict):
        return redact(adapters)
    out: dict[Any, Any] = {}
    for name, entry in adapters.items():
        if isinstance(entry, dict) and "env" in entry:
            env = entry["env"]
            blanked = dict.fromkeys(env, REDACTED) if isinstance(env, dict) else REDACTED
            out[name] = redact({**entry, "env": blanked})
        else:
            out[name] = redact(entry)
    return out


def redact_record_to(wanted: Any) -> Any:
    """``runtime.record_to`` as anybody may see it, also where it is no list yet."""
    return [redact_recorder(entry) for entry in wanted] if isinstance(wanted, list) else redact_recorder(wanted)


def redact_plugins(listed: Any) -> Any:
    """``plugins`` or ``enabled_plugins`` as anybody may see it, also where it is no list yet."""
    if isinstance(listed, list):
        return [_redact_recorder_name(name) for name in listed]
    return _redact_recorder_name(listed)


def redact_recorder(entry: Any) -> Any:
    """One entry of ``runtime.record_to`` as anybody may see it: in the state of a run, in a
    question, on a screen. A ``{secret: <name>}`` only names one, and stays; with anything but
    a name in it, it can be the password itself."""
    if isinstance(entry, str):
        return _redact_recorder_name(entry, is_kind=True)
    if not isinstance(entry, Mapping):
        return redact(entry)
    kind, module = entry.get("kind"), entry.get("module")
    known = kind_called(kind) if isinstance(kind, str) else None
    if known is None and isinstance(module, str):
        known = kind_of_module(module)
    return {
        _redact_recorder_name(name): _redact_recorder_name(value, is_kind=name == "kind")
        if name in ("kind", "module")
        else _redact_recorder_setting(known, str(name), value)
        for name, value in entry.items()
    }


def _redact_recorder_name(name: Any, *, is_kind: bool = False) -> Any:
    """An address that somebody wrote where a name belongs can have a password in it. No kind
    is as long as a key, but a module can be."""
    if not isinstance(name, str):
        return redact(name)
    if is_kind and address.looks_like_a_key(name):
        return REDACTED
    return address.without_login(name, REDACTED) if address.is_no_name(name) else name


def redact_old_recorders(plugins: dict[Any, Any]) -> dict[Any, Any]:
    """``runtime.runtime_plugins``, whose keys are the names of recorders."""
    by_name = {kind.name_in_old_form: kind for kind in KINDS.values()}
    out: dict[Any, Any] = {}
    for plugin, settings in plugins.items():
        known = by_name.get(plugin)
        if known is not None and isinstance(settings, dict):
            out[plugin] = {
                _redact_recorder_name(name): _redact_recorder_setting(known, str(name), value)
                for name, value in settings.items()
            }
        else:
            # One of somebody's own gets a `{secret: ...}` as it is, so that names nothing.
            is_name = isinstance(settings, Mapping) and not _is_sensitive_key(str(plugin))
            out[_redact_recorder_name(plugin)] = _redact_own_setting(
                "" if is_name else str(plugin), settings, has_refs=False
            )
    return out


def _redact_recorder_setting(kind: RecorderKind | None, name: str, value: Any) -> Any:
    """By the table of the recorders, and a setting that it doesn't have by its name."""
    setting = kind.setting(name) if kind is not None else None
    if setting is None or setting.value == "mapping":
        return _redact_own_setting(name, value, has_refs=True)
    if secret_ref(value) is not None or not is_given(value):
        return value
    if not setting.is_secret:
        return redact(value)
    if setting.is_address and isinstance(value, str) and not _is_token_shaped(value):
        return address.without_login(value, REDACTED)
    return REDACTED


def _redact_own_setting(name: str, value: Any, *, has_refs: bool) -> Any:
    if (has_refs and secret_ref(value) is not None) or not is_given(value):
        return value
    if _is_sensitive_key(name) or address.is_secret_name(name):
        return REDACTED
    if isinstance(value, Mapping):
        return {
            _redact_recorder_name(key): _redact_own_setting(str(key), item, has_refs=has_refs)
            for key, item in value.items()
        }
    if isinstance(value, (list, tuple)):
        return [_redact_own_setting(name, item, has_refs=has_refs) for item in value]
    shown = redact({name: value})[name]
    if shown == value and isinstance(value, str) and address.has_password(value):
        return address.without_login(value, REDACTED)
    return shown


def redact(value: Any) -> Any:
    """Recursively redact credential-like fields.

    - Dict values are redacted when the key matches the sensitive-name pattern.
    - Every value of an ``env`` mapping under an ``adapters`` key is redacted
      (``runtime.adapters.<alias>.env``); an ``env`` that is not a mapping is
      replaced whole.
    - A string value under a URL key (``url``, ``base_url``, ``api_base``,
      ``endpoint``, ``expo_url``, ``proxy``, any key ending in ``_url`` or
      ``_proxy``, at any depth) gets the URL rule
      (:func:`http_conventions.redact_url`), regardless of its shape.
    - What ``record_to`` and ``runtime_plugins`` say of recorders goes by the
      recorders' own table (``recorders.kinds``), and a setting that it doesn't have
      by its name, as everywhere else.
    - Any other string value is redacted when it looks like a JWT, an API
      key, or a URL carrying both ``://`` and ``@`` -- the
      redaction of an ordinary string.
    - Lists and nested dicts are walked.
    - Other scalar types pass through unchanged.

    Returns a new structure; the input is not mutated.
    """
    if isinstance(value, dict):
        out: dict[Any, Any] = {}
        for k, v in value.items():
            if isinstance(k, str) and _is_sensitive_key(k):
                out[k] = REDACTED
            elif k == "adapters":
                out[k] = _redact_adapter_env(v)
            elif k == "record_to":
                out[k] = redact_record_to(v)
            elif k == "runtime_plugins" and isinstance(v, dict):
                out[k] = redact_old_recorders(v)
            elif isinstance(k, str) and _is_url_key(k) and isinstance(v, str):
                out[k] = REDACTED if _is_token_shaped(v) else http_conventions.redact_url(v, REDACTED)
            else:
                out[k] = redact(v)
        return out
    if isinstance(value, list):
        return [redact(item) for item in value]
    if isinstance(value, tuple):
        return tuple(redact(item) for item in value)
    if isinstance(value, str):
        return _redact_string(value)
    return value


def redact_env_pairs(pairs: list[str] | None) -> list[str] | None:
    """Redact a list of `KEY=VALUE` strings (the `-e` flag shape).

    The KEY is preserved (so the user can see what was supplied at replay
    time), the VALUE is replaced with the redaction sentinel when the key
    matches a sensitive-name pattern. Returns `None` when given `None`.
    """
    if pairs is None:
        return None
    out: list[str] = []
    for pair in pairs:
        key, equals, value = pair.partition("=")
        out.append(f"{key}={_redact_given(value, [key])}" if equals else pair)
    return out


def _redact_given(value: str, names: Sequence[str]) -> str:
    """*value* as it is kept of what the command line gave to something with these *names*."""
    if any(map(_is_sensitive_key, names)):
        return REDACTED
    if any(map(_is_url_key, names)):
        return (
            REDACTED
            if _is_token_shaped(value)
            else http_conventions.redact_url(value, REDACTED)
        )
    # Even non-sensitive keys can carry credential-shaped values
    # (e.g. `-e my_var=sk-abc...`). Apply string-level checks too.
    return _redact_string(value)


def redact_set_pairs(pairs: list[str] | None) -> list[str] | None:
    """Redact a list of ``PATH.value=VALUE`` strings (``cof run --set``).

    The step, and each group around it, has a name that says the same of the value as the
    key of an ``-e`` does. What an ``=@FILE`` keeps is the file, not the value.
    """
    if pairs is None:
        return None
    out: list[str] = []
    for pair in pairs:
        path, _, value = pair.partition("=")
        kept = value if value.startswith("@") else _redact_given(value, path.split("."))
        out.append(f"{path}={kept}")
    return out


def names_a_secret(path: str) -> bool:
    """Whether the step at *path*, or a group around it, has the name of a secret."""
    return any(map(_is_sensitive_key, path.split(".")))
