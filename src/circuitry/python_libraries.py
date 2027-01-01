"""How somebody adds a Python library to the environment that this ``cof`` runs in.

``cof`` can have been installed with pipx (``scripts/install.sh``), as a tool of uv,
or with pip, and a library only helps in the same environment. So every message
about a library that isn't there takes its command from here, and no other module
has one: ``tests/test_python_libraries.py`` looks for it.

Which libraries an extra has, and their lowest versions, is what the installed
package says about itself. Nothing tells anybody to install an extra by its name,
as the package isn't on PyPI.
"""

from __future__ import annotations

import importlib.util
import os
import re
import shlex
import sys
import sysconfig
from collections.abc import Iterator, Mapping
from pathlib import Path
from typing import Any
from urllib.parse import parse_qs, urlsplit

PACKAGE = "circuitry-cof"

#: What makes an environment of its own for ``cof``.
INSTALLER = "curl -fsSL https://circuitry.studio/install.sh | sh"
INSTALLER_ON_WINDOWS = (
    "pipx install https://github.com/KenanKStipek/circuitry/archive/refs/heads/main.zip"
)

_WINDOWS = os.name == "nt"

#: Modules that a ``library:...`` names, and whose package is called differently.
_PACKAGE_OF_MODULE = {"mysql-connector": "mysql-connector-python"}

_NAME = re.compile(r"[A-Za-z0-9][\w.-]*")
_HAS_VERSION = re.compile(r"[<>=!~@]")


def how_to_add(*libraries: str) -> str:
    """The sentence for somebody who needs *libraries*, by their names on PyPI.
    The command in it is for the environment that runs this, as it is now."""
    command = command_to_add(*libraries)
    it = "it" if len(libraries) == 1 else "them"
    if command is None:
        installer = INSTALLER_ON_WINDOWS if _WINDOWS else INSTALLER
        there = _line("pipx", "inject", PACKAGE, *_requirements_for(libraries))
        return (
            "The system manages the Python that runs this cof, and pip adds no library to it. "
            f"Install cof in an environment of its own ({installer}), and then add {it} with: {there}"
        )
    said = f"Install {it} with: {command}"
    if any(_name_of(library) == "playwright" for library in libraries):
        said += f" and then its browser with: {command_to_get_browser()}"
    return said


def command_to_add(*libraries: str) -> str | None:
    """The command alone, or ``None`` where there is none: the system manages the
    Python, and only :func:`how_to_add` can say what to do."""
    wanted = _requirements_for(libraries)
    environment = Path(sys.prefix)
    if (environment / "pipx_metadata.json").is_file():
        # The folder has the name that pipx knows the environment by, suffix and all.
        # It leaves a library alone that is there in any version, unless it is told to.
        force = ["--force"] if any(_is_installed(library) for library in wanted) else []
        return _line("pipx", "inject", *force, environment.name, *wanted)
    if (environment / "uv-receipt.toml").is_file():
        again = _uv_tool_install(environment / "uv-receipt.toml", wanted)
        if again is not None:
            return _line(*again)
    elif _is_managed_by_the_system():
        return None
    elif importlib.util.find_spec("pip") is not None:
        return _line(sys.executable, "-m", "pip", "install", *wanted)
    return _line("uv", "pip", "install", "--python", sys.executable, *wanted)


def command_to_get_browser(browser: str = "chromium") -> str:
    """For the library ``playwright``. pipx and uv put no ``playwright`` on the
    PATH, so the Python that has the library runs it."""
    return _line(sys.executable, "-m", "playwright", "install", browser)


def has_command(text: str) -> bool:
    """Whether *text* has a command that adds a library, or its browser."""
    return re.search(r"\b(?:pip|playwright)'? install |\bpipx inject |\buv tool install ", text) is not None


def libraries_of(extra: str, *, for_a_text: bool = False) -> tuple[str, ...]:
    """What *extra* of the installed package has in it for this Python, each with
    its versions. Empty if the package doesn't know it, or isn't installed. What is
    written down *for a text* or a file is the same whichever Python writes it: without
    a library that only an older one needs."""
    python = (4, 0) if for_a_text else sys.version_info[:2]
    return tuple(text for of, text in _requirements(python) if of and of == _normal(extra))


def without_version(library: str) -> str:
    """``psycopg[binary]`` of ``psycopg[binary]>=3.1``."""
    return re.split(r"[<>=!~;@\s]", library, maxsplit=1)[0]


def _normal(name: str) -> str:
    return re.sub(r"[-_.]+", "-", name).lower()


def _name_of(library: str) -> str:
    found = _NAME.match(library.strip())
    return _normal(found.group()) if found else ""


def _requirements(python: tuple[int, ...] | None = None) -> Iterator[tuple[str, str]]:
    """Each library that the installed package names for the version *python*, or for
    this one, with its extra, which is empty for what it always needs."""
    from importlib import metadata

    try:
        lines = metadata.requires(PACKAGE) or []
    except metadata.PackageNotFoundError:
        return
    for line in lines:
        text, _, marker = line.partition(";")
        older_than = re.search(r"python_version < ['\"]3\.(\d+)", marker)
        if older_than and (python or sys.version_info) >= (3, int(older_than[1])):
            continue
        extra = re.search(r"extra == ['\"]([^'\"]+)", marker)
        yield _normal(extra[1]) if extra else "", text.strip()


def _is_installed(library: str) -> bool:
    from importlib import metadata

    try:
        return bool(metadata.version(_name_of(library)))
    except metadata.PackageNotFoundError:
        return False


def _lowest_version(requirement: str) -> tuple[int, ...]:
    lowest = re.search(r">=\s*(\d+(?:\.\d+)*)", requirement)
    return tuple(int(part) for part in lowest[1].split(".")) if lowest else ()


def _requirements_for(libraries: tuple[str, ...]) -> list[str]:
    """*libraries* with the versions that the package asks for. If two extras differ,
    the higher one counts, as it is good for both."""
    known: dict[str, str] = {}
    for _extra, text in _requirements():
        before = known.get(_name_of(text))
        if before is None or _lowest_version(text) > _lowest_version(before):
            known[_name_of(text)] = text
    found = []
    for library in libraries:
        name = _name_of(library)
        name = _PACKAGE_OF_MODULE.get(name, name)
        if _HAS_VERSION.search(library):
            found.append(library)
        else:
            # A name that the package doesn't know can be a module's, with dots.
            found.append(known.get(name) or library.split(".")[0])
    return list(dict.fromkeys(found))


def _is_managed_by_the_system() -> bool:
    """Whether pip refuses to add anything to this Python (PEP 668)."""
    if sys.prefix != sys.base_prefix:
        return False
    return Path(sysconfig.get_path("stdlib"), "EXTERNALLY-MANAGED").is_file()


def _uv_tool_install(receipt: Path, wanted: list[str]) -> list[str] | None:
    """The command that installs the tool again, from where it came, with what was
    added to it before and with *wanted*. uv has no other way to add a library that
    an upgrade keeps: it takes out what ``uv pip`` has put in, and with the name of the
    tool alone it would look for the next version on PyPI. ``None`` if *receipt* can't
    be read, or has something in it that nobody else should see."""
    if sys.version_info < (3, 11):
        return None  # (It has no reader for TOML.)
    import tomllib

    try:
        tool = tomllib.loads(receipt.read_text(encoding="utf-8"))["tool"]
        asked = tool["requirements"]
        own = next(entry for entry in asked if _normal(entry["name"]) == PACKAGE)
        command = ["uv", "tool", "install", *_as_it_was_asked(own, "--editable")]
        if tool.get("python"):
            command += ["--python", str(tool["python"])]
        new = {_name_of(library) for library in wanted}
        for entry in asked:
            if entry is not own and _normal(entry["name"]) not in new:
                command += _as_it_was_asked(entry, "--with-editable", "--with")
    except (OSError, ValueError, KeyError, TypeError, AttributeError, StopIteration):
        return None
    for library in wanted:
        command += ["--with", library]
    return command


def _shown(address: str) -> str:
    """*address*, if it can stand in a message: that goes to the terminal, into the state
    of a run and into the logs of others. uv keeps a login in its receipt as it was typed,
    and a query can have the key for a download in it. Raises ``ValueError`` for those."""
    parts = urlsplit(address)
    is_login = parts.password is not None or (parts.username is not None and parts.scheme != "ssh")
    if is_login or parts.query:
        raise ValueError("the address isn't for everybody")
    return address


def _as_it_was_asked(entry: Mapping[str, Any], editable: str, *option: str) -> list[str]:
    """One entry of a receipt, as ``uv tool install`` takes it. Raises ``ValueError``
    for an address that can't be shown."""
    if "editable" in entry:
        return [editable, entry["editable"]]
    text = entry["name"]
    if entry.get("extras"):
        text += f"[{','.join(entry['extras'])}]"
    folder = entry.get("subdirectory")
    if "git" in entry:
        address, _, query = entry["git"].partition("?")
        found = parse_qs(query)
        if not found.keys() <= {"rev", "tag", "branch", "subdirectory"}:
            raise ValueError("the command would leave something out")
        at = next((found[key][0] for key in ("rev", "tag", "branch") if key in found), "")
        folder = folder or found.get("subdirectory", [None])[0]
        text += f" @ git+{_shown(address)}" + (f"@{at}" if at else "")
    elif "url" in entry:
        text += f" @ {_shown(entry['url'])}"
    elif "path" in entry or "directory" in entry:
        text += f" @ {Path(entry.get('path') or entry['directory']).as_uri()}"
    else:
        text += entry.get("specifier", "")
    if folder:
        text += f"#subdirectory={folder}"
    if entry.get("marker"):
        text += " ; " + entry["marker"].replace('"', "'")
    return [*option, text]


def _is_plain(word: str) -> bool:
    """Whether *word* is the same with and without quotes in every shell."""
    return re.fullmatch(r"[\w.:/\\~+@-]+" if _WINDOWS else r"[\w.:/+@-]+", word) is not None


def _quoted(word: str) -> str:
    if _is_plain(word):
        return word
    if _WINDOWS or not re.search(r'[$`"\\!]', word):
        return f'"{word}"'
    return shlex.quote(word)


def _line(program: str, *arguments: str) -> str:
    """One line for sh and zsh, or for PowerShell and cmd."""
    if _WINDOWS and not _is_plain(program):
        # A program in quotes needs an `&` before it in PowerShell, which cmd doesn't
        # know. This works in both.
        words = [
            word if _is_plain(word) else "'" + word.replace("'", "''") + "'"
            for word in (program, *arguments)
        ]
        return f'powershell -Command "& {" ".join(words)}"'
    return " ".join(_quoted(word) for word in (program, *arguments))
