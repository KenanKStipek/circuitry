from __future__ import annotations

import json
import logging
import os
import shutil
import signal
import sys
import tempfile
from pathlib import Path
from typing import Any

import pytest

ROOT = Path(__file__).resolve().parents[1]
SRC = ROOT / "src"
TESTS = ROOT / "tests"
if str(SRC) not in sys.path:
    sys.path.insert(0, str(SRC))
if str(TESTS) not in sys.path:
    sys.path.insert(0, str(TESTS))

from parts import divided  # noqa: E402 - needs the path above

# On Linux, GNU readline (which pytest loads) writes the terminal's size into the
# environment that child processes inherit, the workers of `pytest -n` among
# them. A console keeps the width it finds there when it is made, and a test
# that asks for another one would not get it.
for _name in ("COLUMNS", "LINES"):
    os.environ.pop(_name, None)

_CURRENT_TEST_ID = ""
_ORIG_STORE_ENSURE_DICT: Any = None
_ORIG_STORE_SET: Any = None


def pytest_addoption(parser: Any) -> None:
    parser.addoption(
        "--trace-state",
        action="store_true",
        default=False,
        help="Print Store state mutations during tests.",
    )
    parser.addoption(
        "--part",
        metavar="N/OF",
        default=None,
        help="Run only one of several parts: 2/3 is the second of three. CI runs them side by side.",
    )


def pytest_collection_modifyitems(config: Any, items: list[Any]) -> None:
    if (part := config.getoption("--part")) is None:
        return
    try:
        items[:], others = divided(items, part, lambda item: str(item.nodeid))
    except ValueError as exc:
        raise pytest.UsageError(str(exc)) from None
    config.hook.pytest_deselected(items=others)


def pytest_runtest_setup(item: Any) -> None:
    global _CURRENT_TEST_ID
    _CURRENT_TEST_ID = item.nodeid


def pytest_configure(config: Any) -> None:
    config.addinivalue_line(
        "markers",
        "integration: marks tests that require local runtime dependencies (opt-in)",
    )
    config.addinivalue_line(
        "markers",
        "live_network: marks tests that make a real request to a live, metered "
        "network service (opt-in via CIRCUITRY_LIVE_TESTS=1, beyond -m integration)",
    )
    config.addinivalue_line(
        "markers",
        "real_config_discovery: opt out of the autouse hermetic-config fixture "
        "(see _hermetic_global_config below) so a test can exercise genuine "
        "config discovery tiers, constructing its own layering explicitly",
    )

    # The workers of `pytest -n` have a `workerinput`, and inherit the variable.
    if not hasattr(config, "workerinput"):
        shared = tempfile.mkdtemp(prefix="circuitry-tests-")
        # `SESSION_DIR_ENV_VAR` in `tests/conformance/harness.py`.
        os.environ["PYTEST_SESSION_SHARED_DIR"] = shared
        config.add_cleanup(lambda: shutil.rmtree(shared, ignore_errors=True))

    if not config.getoption("--trace-state"):
        return

    from circuitry.core.store.store import Store

    global _ORIG_STORE_ENSURE_DICT
    global _ORIG_STORE_SET
    _ORIG_STORE_ENSURE_DICT = Store.ensure_dict
    _ORIG_STORE_SET = Store.set

    def traced_ensure_dict(self: Any, path: str) -> dict[str, Any]:
        result = _ORIG_STORE_ENSURE_DICT(self, path)
        _emit_state_trace("ensure_dict", path, self.state)
        return result

    def traced_set(self: Any, path: str, value: Any, **how: Any) -> None:
        _ORIG_STORE_SET(self, path, value, **how)
        _emit_state_trace("set", path, self.state)

    Store.ensure_dict = traced_ensure_dict
    Store.set = traced_set


def pytest_unconfigure(config: Any) -> None:
    if not config.getoption("--trace-state"):
        return

    from circuitry.core.store.store import Store

    if _ORIG_STORE_ENSURE_DICT is not None:
        Store.ensure_dict = _ORIG_STORE_ENSURE_DICT
    if _ORIG_STORE_SET is not None:
        Store.set = _ORIG_STORE_SET


def _emit_state_trace(action: str, path: str, state: dict[str, Any]) -> None:
    payload = json.dumps(state, indent=2, sort_keys=True, default=str)
    print(
        f"[trace-state] test={_CURRENT_TEST_ID} action={action} path={path}\n{payload}",
        flush=True,
    )


@pytest.fixture(autouse=True)
def _hermetic_global_config(
    request: Any, tmp_path: Path, monkeypatch: Any
) -> None:
    """Isolate every test from the developer's real ``~/.config/circuitry/``.

    ``circuitry.cli.config`` binds ``GLOBAL_CONFIG_DIR``/``GLOBAL_CONFIG_PATH``
    at import time from ``Path.home()``, and several modules (``last_run``,
    ``app``, ``setup``) each bind their own copy of those paths on import too.
    Without this fixture, a real global ``config.json`` on the machine running
    the suite (e.g. a restrictive ``enabled_adapters`` allowlist) silently
    changes test behavior — tests were green in CI only because CI runners
    happen to have no global config. See issue #156.

    Tests that intentionally exercise config discovery tiers opt out with
    ``@pytest.mark.real_config_discovery`` and construct their own layering
    explicitly (patching ``GLOBAL_CONFIG_PATH`` to a controlled location, as
    ``tests/cli/test_config_resolution.py`` already does). The ``.env`` path
    (``config_module.GLOBAL_CONFIG_DIR``) and the stashed ``load_user_env()``
    result are isolated regardless of that marker, ahead of the early return
    below — opting out of config-discovery isolation is not an invitation to
    load the developer's real private ``.env`` into this pytest process's
    environment (issue #349).
    """
    # Same isolation for the library source cache (`cof library refresh`):
    # ahead of the `real_config_discovery` early return below, so a test
    # marked with it still never reads or writes the developer's real
    # ~/.cache/circuitry/library.
    monkeypatch.setenv("CIRCUITRY_CACHE_DIR", str(tmp_path / "hermetic-global-config" / "library-cache"))

    from circuitry.cli import app as app_module
    from circuitry.cli import config as config_module
    from circuitry.cli import doctor as doctor_module
    from circuitry.cli import last_run as last_run_module
    from circuitry.cli import setup as setup_module

    fake_dir = tmp_path / "hermetic-global-config"
    fake_config_path = fake_dir / "config.json"
    fake_last_run_path = fake_dir / "last-run.json"

    # The `--last` record is isolated ahead of the `real_config_discovery`
    # early return too: those tests layer config files on purpose, but any
    # `cof run` they invoke still stashes its arguments, and without this it
    # overwrote the developer's real ~/.config/circuitry/last-run.json on every
    # suite run (breaking their `cof run --last` / `--resume last`).
    monkeypatch.setattr(last_run_module, "LAST_RUN_PATH", fake_last_run_path)
    monkeypatch.setattr(app_module, "_LAST_RUN_PATH", fake_last_run_path)

    # Isolation for the `.env` `load_user_env()` reads (#348), ahead of the
    # `real_config_discovery` early return: `config_module.GLOBAL_CONFIG_DIR`
    # is the only thing `_user_env_path()` derives from, and `doctor_module`
    # binds its own copy for the "secrets file mode" warning — without this,
    # a `real_config_discovery` test that invokes the CLI (several do) loads
    # the developer's real `~/.config/circuitry/.env` into `os.environ`,
    # un-tracked by `monkeypatch`, for the rest of the pytest process
    # (issue #349). `_last_user_env_result` is reset too, so a stale
    # result left over by an earlier test in the same process can't be
    # mistaken for this test's own `load_user_env()` call (or lack of one).
    monkeypatch.setattr(config_module, "GLOBAL_CONFIG_DIR", fake_dir)
    monkeypatch.setattr(doctor_module, "GLOBAL_CONFIG_DIR", fake_dir)
    monkeypatch.setattr(config_module, "_last_user_env_result", None)

    if request.node.get_closest_marker("real_config_discovery"):
        return

    monkeypatch.setattr(config_module, "GLOBAL_CONFIG_PATH", fake_config_path)
    monkeypatch.setattr(setup_module, "GLOBAL_CONFIG_DIR", fake_dir)
    monkeypatch.setattr(setup_module, "GLOBAL_CONFIG_PATH", fake_config_path)
    monkeypatch.setattr(doctor_module, "GLOBAL_CONFIG_PATH", fake_config_path)


_SIGNALS = [
    getattr(signal, name) for name in ("SIGHUP", "SIGINT", "SIGTERM") if hasattr(signal, name)
]


@pytest.fixture(autouse=True)
def _restore_process_signal_state() -> Any:
    """Undo what a cancelled run leaves behind in this process.

    ``cli.interrupts`` leaves SIGHUP ignored when a cancelled run ends, which
    is right for a ``cof`` that is about to exit. Here a later test's
    subprocess would inherit it, and a hangup would no longer reach that one.
    Which tests share a process, and in which order, differs from run to run
    (``pytest -n``), so this is for every test, not for the files that cancel
    runs. The process-wide ``CancellationToken`` is reset with it.
    """
    previous = {sig: signal.getsignal(sig) for sig in _SIGNALS}
    yield
    from circuitry.core.cancellation import get_token

    for sig, handler in previous.items():
        if signal.getsignal(sig) is not handler:
            signal.signal(sig, handler)
    get_token().reset()


@pytest.fixture(autouse=True)
def _no_search_service(monkeypatch: pytest.MonkeyPatch) -> None:
    """``web_search`` asks the service whose key is in the environment: a test
    is not to spend the developer's searches, or to depend on them."""
    for name in ("BRAVE_API_KEY", "TAVILY_API_KEY", "EXA_API_KEY", "SEARXNG_URL"):
        monkeypatch.delenv(name, raising=False)


@pytest.fixture(autouse=True)
def _reset_circuitry_logger() -> Any:
    """Undo whatever a CLI invocation did to the ``circuitry`` logger.

    ``cli.logging_setup.configure_cli_logging`` attaches a stderr handler and
    sets a level on this logger for the lifetime of the process — exactly
    what a real ``cof`` invocation wants, but a level set here is inherited
    by every ``circuitry.*`` child logger for the rest of the suite unless
    each test restores it, which is what tests exercising this logger
    directly (e.g. ``tests/tui/test_logging.py``) assume.
    """
    logger = logging.getLogger("circuitry")
    handlers = list(logger.handlers)
    level = logger.level
    try:
        yield
    finally:
        logger.handlers[:] = handlers
        logger.setLevel(level)
