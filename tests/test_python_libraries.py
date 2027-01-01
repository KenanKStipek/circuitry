"""The command for a library that isn't there (``circuitry.python_libraries``), for each
way to install ``cof``, and that no other text has one of its own. What really happens
when somebody runs it: ``tests/integration/test_adding_a_library.py``."""

from __future__ import annotations

import io
import json
import os
import re
import shutil
import subprocess
import sys
import sysconfig
import venv
from pathlib import Path

import pytest
from rich.markup import escape

from circuitry import python_libraries
from circuitry.cli import doctor
from circuitry.cli.config import CircuitryConfig
from circuitry.output import ResilientConsole
from circuitry.plugins.factory import PLUGIN_REGISTRY
from circuitry.plugins.playwright import launched
from circuitry.plugins.tool_page import adding
from circuitry.plugins.tool_params import params_of
from circuitry.preflight import CheckResult, call_check
from circuitry.python_libraries import (
    command_to_add,
    command_to_get_browser,
    how_to_add,
    libraries_of,
    without_version,
)

ROOT = Path(__file__).resolve().parents[1]
RECEIPT = """\
[tool]
requirements = [%s]
%sentrypoints = [
    { name = "cof", install-path = "/home/ada/.local/bin/cof", from = "circuitry-cof" },
]
"""


@pytest.fixture
def prefix(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """An environment of its own, with pip, and a Python without anything to quote."""
    folder = tmp_path / "circuitry-cof"
    folder.mkdir()
    monkeypatch.setattr(sys, "prefix", str(folder))
    monkeypatch.setattr(sys, "executable", "/env/bin/python")
    monkeypatch.setattr(python_libraries.importlib.util, "find_spec", lambda _name: object())
    monkeypatch.setattr(python_libraries, "_WINDOWS", False)
    return folder


def uv_tool(prefix: Path, requirements: str, more: str = "") -> None:
    (prefix / "uv-receipt.toml").write_text(RECEIPT % (requirements, more), encoding="utf-8")


def test_in_an_environment_of_your_own_it_is_pip_of_its_python(prefix: Path) -> None:
    assert how_to_add("feedparser") == 'Install it with: /env/bin/python -m pip install "feedparser>=6.0"'


def test_without_pip_in_the_environment_uv_adds_it(prefix: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(python_libraries.importlib.util, "find_spec", lambda _name: None)
    assert command_to_add("feedparser") == 'uv pip install --python /env/bin/python "feedparser>=6.0"'


@pytest.mark.parametrize("suffix", ["", "@beta"])
def test_with_pipx_it_is_injected_into_the_environment_of_that_name(prefix: Path, suffix: str) -> None:
    folder = prefix.rename(prefix.with_name(f"circuitry-cof{suffix}"))
    (folder / "pipx_metadata.json").write_text(json.dumps({"main_package": {"package": "circuitry-cof", "suffix": suffix}}))
    with pytest.MonkeyPatch.context() as patch:
        patch.setattr(sys, "prefix", str(folder))
        assert command_to_add("slack-sdk") == f'pipx inject circuitry-cof{suffix} "slack-sdk>=3.21"'


def test_pipx_is_told_to_change_a_library_that_is_there_already(prefix: Path) -> None:
    (prefix / "pipx_metadata.json").write_text("{}")
    assert command_to_add("jsonschema>=99") == 'pipx inject --force circuitry-cof "jsonschema>=99"'


@pytest.mark.skipif(sys.version_info < (3, 11), reason="Python 3.10 has no reader for TOML")
@pytest.mark.parametrize(
    ("requirements", "more", "command"),
    [
        (
            '{ name = "circuitry-cof", git = "https://github.com/a/b.git" }',
            "",
            'uv tool install "circuitry-cof @ git+https://github.com/a/b.git" --with duck',
        ),
        (
            '{ name = "circuitry-cof", extras = ["rss", "xml"], git = "https://github.com/a/b.git?rev=main" }',
            'python = "3.12"\n',
            'uv tool install "circuitry-cof[rss,xml] @ git+https://github.com/a/b.git@main" --python 3.12 --with duck',
        ),
        (
            '{ name = "circuitry-cof", git = "https://github.com/a/b.git?subdirectory=c&tag=v1" }',
            "",
            'uv tool install "circuitry-cof @ git+https://github.com/a/b.git@v1#subdirectory=c" --with duck',
        ),
        (
            (
                '{ name = "circuitry-cof", url = "https://a.org/main.zip" }, { name = "duck" }, '
                '{ name = "psycopg", extras = ["binary"], specifier = ">=3.1" }, '
                """{ name = "pytz", marker = "python_full_version < '3.11'" }"""
            ),
            "",
            (
                'uv tool install "circuitry-cof @ https://a.org/main.zip" --with "psycopg[binary]>=3.1" '
                """--with "pytz ; python_full_version < '3.11'" --with duck"""
            ),
        ),
        (
            '{ name = "other", editable = "/b c" }, { name = "circuitry-cof", editable = "/a b/cof" }',
            "",
            'uv tool install --editable "/a b/cof" --with-editable "/b c" --with duck',
        ),
        ('{ name = "circuitry-cof" }', "", "uv tool install circuitry-cof --with duck"),
    ],
)
def test_a_tool_of_uv_is_installed_again_from_where_it_came_with_all_that_it_had(
    prefix: Path, requirements: str, more: str, command: str
) -> None:
    uv_tool(prefix, requirements, more)
    assert command_to_add("duck") == command


@pytest.mark.parametrize(
    "requirements",
    [
        '{ name = "circuitry-cof", git = "https://ada:open-sesame@a.org/b.git" }',
        '{ name = "circuitry-cof", git = "https://open-sesame@a.org/b.git?rev=main" }',
        '{ name = "circuitry-cof", git = "https://a.org/b.git?key=open-sesame" }',
        '{ name = "circuitry-cof", url = "https://ada:open-sesame@a.org/main.zip" }',
        '{ name = "circuitry-cof", url = "https://a.org/main.zip?key=open-sesame" }',
        '{ name = "circuitry-cof" }, { name = "other", url = "https://ada:open-sesame@a.org/other.zip" }',
    ],
)
def test_a_login_in_the_receipt_of_uv_is_never_shown(prefix: Path, requirements: str) -> None:
    """uv keeps it there as it was typed. The command goes to logs, and into saved states."""
    uv_tool(prefix, requirements)
    command = command_to_add("duck")
    assert command is not None
    assert "open-sesame" not in command
    assert command.startswith("uv pip install --python ")


@pytest.mark.skipif(sys.version_info < (3, 11), reason="Python 3.10 has no reader for TOML")
def test_the_name_of_a_user_for_ssh_is_no_secret(prefix: Path) -> None:
    uv_tool(prefix, '{ name = "circuitry-cof", git = "ssh://git@a.org/b.git" }')
    assert command_to_add("duck") == 'uv tool install "circuitry-cof @ git+ssh://git@a.org/b.git" --with duck'


@pytest.mark.skipif(sys.version_info < (3, 11), reason="Python 3.10 has no reader for TOML")
def test_a_tool_of_uv_can_come_from_a_file(prefix: Path, tmp_path: Path) -> None:
    wheel = tmp_path / "a b" / "cof.whl"
    uv_tool(prefix, f"{{ name = 'circuitry-cof', path = '{wheel}' }}")
    assert command_to_add("duck") == f'uv tool install "circuitry-cof @ {wheel.as_uri()}" --with duck'
    assert "a%20b" in wheel.as_uri()


@pytest.mark.parametrize("receipt", ["", "[tool]", "[tool", '[tool]\nrequirements = [{ name = "other" }]'])
def test_a_receipt_that_says_nothing_still_gives_a_command(prefix: Path, receipt: str) -> None:
    (prefix / "uv-receipt.toml").write_text(receipt)
    assert command_to_add("duck") == "uv pip install --python /env/bin/python duck"


@pytest.mark.parametrize("windows", [False, True])
def test_no_command_for_a_python_that_the_system_manages(
    prefix: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, windows: bool
) -> None:
    monkeypatch.setattr(python_libraries, "_WINDOWS", windows)
    monkeypatch.setattr(sysconfig, "get_path", lambda _name: str(tmp_path))
    (tmp_path / "EXTERNALLY-MANAGED").touch()
    assert command_to_add("duck") is not None  # An environment of its own on that system.
    monkeypatch.setattr(sys, "base_prefix", sys.prefix)
    assert command_to_add("duck") is None
    said = how_to_add("duck")
    assert said.startswith("The system manages the Python that runs this cof")
    installer = "pipx install https://github.com/" if windows else "curl -fsSL https://circuitry.studio/install.sh | sh"
    assert installer in said
    assert said.endswith("add it with: pipx inject circuitry-cof duck")
    assert "break-system-packages" not in said
    (tmp_path / "EXTERNALLY-MANAGED").unlink()
    assert command_to_add("duck") == "/env/bin/python -m pip install duck"


def test_a_library_comes_with_the_lowest_version_that_any_extra_needs(
    prefix: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    lines = [
        "always>=1",
        'duck>=1.10; extra == "sql"',
        'duck>=1.9; extra == "duck"',
        'quack[loud]<4,>=2; extra == "s3-tool"',
        'old>=1; python_version < "3.9" and extra == "sql"',
        'new>=1; python_version < "3.99" and extra == "sql"',
    ]
    monkeypatch.setattr("importlib.metadata.requires", lambda _name: lines)
    add = "/env/bin/python -m pip install"
    assert command_to_add("duck", "Duck") == f'{add} "duck>=1.10"'
    assert command_to_add("quack", "duck>=3", "other") == f'{add} "quack[loud]<4,>=2" "duck>=3" other'
    assert libraries_of("sql") == ("duck>=1.10", "new>=1")
    assert libraries_of("s3_tool") == ("quack[loud]<4,>=2",)
    assert libraries_of("") == ()
    assert [without_version(library) for library in libraries_of("s3-tool")] == ["quack[loud]"]


def test_the_modules_that_a_check_names_have_their_packages(prefix: Path) -> None:
    add = "/env/bin/python -m pip install"
    assert command_to_add("mysql.connector") == f'{add} "mysql-connector-python>=9.2"'
    assert command_to_add("mssql_python") == f'{add} "mssql-python>=1.20"'
    assert command_to_add("psycopg") == f'{add} "psycopg[binary]>=3.1"'
    assert command_to_add("discord.py") == f'{add} "discord.py>=2.3"'
    assert command_to_add("their.module") == f"{add} their"


def test_a_python_that_the_package_isnt_installed_in_still_gets_a_command(
    prefix: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(python_libraries, "PACKAGE", "nobody-has-this-package")
    assert command_to_add("feedparser") == "/env/bin/python -m pip install feedparser"
    assert libraries_of("rss") == ()


def test_the_browser_comes_from_the_same_python(prefix: Path) -> None:
    get = "/env/bin/python -m playwright install"
    assert how_to_add("playwright").endswith(f'"playwright>=1.40" and then its browser with: {get} chromium')
    assert command_to_get_browser("firefox") == f"{get} firefox"

    class Browsers:
        class firefox:
            @staticmethod
            def launch(*, headless: bool) -> None:
                raise RuntimeError(f"Executable doesn't exist at /x ({headless}). Run: playwright install")

        class webkit:
            @staticmethod
            def launch(*, headless: bool) -> None:
                raise OSError("no")

    with pytest.raises(RuntimeError) as caught:
        launched(Browsers, "screenshot", "firefox")
    assert str(caught.value) == f"screenshot: firefox isn't there yet. Get it with: {get} firefox"
    with pytest.raises(OSError, match="no"):
        launched(Browsers, "screenshot", "webkit")


# Who uses it


class Extension:
    def __init__(self, result: CheckResult) -> None:
        self.result = result

    def check(self) -> CheckResult:
        return self.result


def test_a_check_that_only_names_the_libraries_gets_the_command() -> None:
    missing = ["library:boto3", "env:KEY", "library:lxml"]
    said = call_check(Extension(CheckResult(ok=False, missing=missing)))
    assert said == CheckResult(ok=False, missing=missing, message=how_to_add("boto3", "lxml"))
    for left in (
        CheckResult(ok=False, missing=missing, message="Ask Ada."),
        CheckResult(ok=False, missing=["env:KEY"]),
        CheckResult(ok=True, missing=["library:boto3"]),
    ):
        assert call_check(Extension(left)) is left


@pytest.mark.parametrize("tool", sorted(PLUGIN_REGISTRY))
def test_cof_info_has_the_command_for_the_libraries_of_a_tool(tool: str, prefix: Path) -> None:
    table = params_of(tool)
    libraries = table.libraries or libraries_of(table.extra)
    assert bool(table.extra) <= bool(libraries)
    lines = adding(table)
    if not libraries:
        assert lines == []
        return
    assert lines[1] == how_to_add(*libraries)
    beside = [f"{one}: {command_to_add(library)}" for one, library in table.library_for]
    assert lines[2:] == (["", "Or only what one of them needs:", "", *beside] if beside else [])


@pytest.mark.parametrize("what", ["libraries", "browser"])
def test_a_command_is_printed_in_one_line(prefix: Path, what: str) -> None:
    command = how_to_add("psycopg", "slack-sdk", "feedparser") if what == "libraries" else command_to_get_browser()
    long = f"Nothing is ready here. Somebody has to do this: {command}"
    console = ResilientConsole(width=40, file=io.StringIO())
    console.print(f"[red]Error:[/red] {escape(long)}")
    console.print(long.replace(" install ", " "))
    first, *others = console.file.getvalue().splitlines()
    assert first == f"Error: {long}"
    assert len(others) > 2


def test_cof_doctor_has_the_commands_below_its_table(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setitem(sys.modules, "feedparser", None)
    monkeypatch.setattr("importlib.util.find_spec", lambda _name: None)
    config = CircuitryConfig(enabled_adapters=[], enabled_tools=["rss", "slack"])
    monkeypatch.delenv("SLACK_BOT_TOKEN", raising=False)
    doctor._load_extension_registries()
    console = ResilientConsole(width=80, file=io.StringIO())
    monkeypatch.setattr(doctor, "console", console)
    assert doctor._check_extensions(config)
    said = console.file.getvalue()
    assert "['library:feedparser'] — see below" in said
    assert said.splitlines()[-2:] == [f"rss: {how_to_add('feedparser')}", f"slack: {how_to_add('slack-sdk')}"]


#: A command that adds a library, and an extra by its name.
COMMAND = re.compile(r"pip3? install|uv pip|uv tool|pipx (?:inject|install)|playwright install|circuitry-cof\[")


def test_only_this_module_has_such_a_command() -> None:
    texts = [
        path
        for path in (ROOT / "src").rglob("*")
        if path.suffix in {".py", ".yml", ".json", ".md", ".tcss"} and ".egg-info" not in str(path)
    ]
    assert len(texts) > 300
    found = {str(path.relative_to(ROOT)) for path in texts if COMMAND.search(path.read_text(encoding="utf-8"))}
    assert {Path(path).as_posix() for path in found} == {"src/circuitry/python_libraries.py"}


def test_no_page_has_the_package_with_an_extra() -> None:
    pages = [ROOT / "README.md", *(ROOT / "docs").rglob("*.md"), *(ROOT / "man").rglob("*.1")]
    assert len(pages) > 50
    assert [str(page) for page in pages if "circuitry-cof[" in page.read_text(encoding="utf-8")] == []


# In a shell


SHELLS = {
    "sh": ["sh", "-c"],
    "bash": ["bash", "-c"],
    "zsh": ["zsh", "-fc"],
    "powershell": ["powershell", "-NoProfile", "-Command"],
    "pwsh": ["pwsh", "-NoProfile", "-Command"],
    "cmd": ["cmd", "/d", "/s", "/c"],
}


@pytest.fixture(scope="module", params=["plain", "a b (x86) o'c"])
def python_there(request: pytest.FixtureRequest, tmp_path_factory: pytest.TempPathFactory) -> Path:
    """A Python in a folder of that name, whose ``pip`` writes down what it is given."""
    folder = tmp_path_factory.mktemp("python") / request.param
    venv.create(folder, with_pip=False, symlinks=os.name != "nt")
    site = next(folder.rglob("site-packages"))
    (site / "pip").mkdir()
    (site / "pip" / "__main__.py").write_text("import json, sys\nprint(json.dumps(sys.argv[1:]))\n")
    return folder / ("Scripts/python.exe" if os.name == "nt" else "bin/python")


@pytest.mark.parametrize("shell", SHELLS)
def test_a_shell_gives_the_program_what_was_meant(
    shell: str, python_there: Path, prefix: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    on_windows = os.name == "nt"
    if shutil.which(shell) is None or on_windows != (shell in ("powershell", "pwsh", "cmd")):
        pytest.skip(f"no {shell} here")
    monkeypatch.setattr(python_libraries, "_WINDOWS", on_windows)
    monkeypatch.setattr(sys, "executable", str(python_there))
    asked = ("psycopg[binary]", "notion-client", "a>=1 ; python_version < '3.99'", "litellm")
    command = command_to_add(*asked)
    assert command is not None
    # (A list would be quoted once more for cmd.)
    line = f'cmd /d /s /c "{command}"' if shell == "cmd" else [*SHELLS[shell], command]
    done = subprocess.run(line, capture_output=True, text=True, timeout=120, check=False)
    assert done.returncode == 0, done.stderr
    given = json.loads(done.stdout)
    assert given == ["install", "psycopg[binary]>=3.1", given[2], asked[2], "litellm"]
    assert given[2].startswith("notion-client")
