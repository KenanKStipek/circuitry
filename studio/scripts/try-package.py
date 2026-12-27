#!/usr/bin/env python3
"""Tries a package of the Studio as a person has it.

    python studio/scripts/try-package.py <package> <version>

Installs it, starts the Studio once, asks a new terminal for electricity, runs a document with it,
removes the package, and looks for what it left behind. On macOS, and for an AppImage, all of that
happens in a scratch folder. The other packages change the computer: it does those only in CI.
"""

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

REPOSITORY = Path(__file__).resolve().parents[2]
APP = "Circuitry Studio"
REPLY = "Good morning, World."


def run(*command: object, env: dict[str, str] | None = None, check: bool = True) -> str:
    """What *command* prints, errors and all. It is shown too."""
    words = [str(word) for word in command]
    print("$", subprocess.list2cmdline(words), flush=True)
    # Not a pipe: what the desktop starts for the Studio would keep it open, and stay.
    with tempfile.TemporaryFile() as printed:
        done = subprocess.run(
            words,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=printed,
            stderr=subprocess.STDOUT,
            timeout=600,
            check=False,
        )
        printed.seek(0)
        text = printed.read().decode("utf-8", "replace").replace("\r\n", "\n")
    print(text, flush=True)
    if check and done.returncode:
        sys.exit(f"exit code {done.returncode}")
    return text


def run_as_written(command: str) -> None:
    """Runs a line that Windows would start by itself, quotes and all."""
    print("$", command, flush=True)
    subprocess.run(command, stdin=subprocess.DEVNULL, timeout=60, check=False)


def expect(is_so: bool, what: str) -> None:
    if not is_so:
        sys.exit(f"Not so: {what}")
    print("ok:", what, flush=True)


def expect_gone(paths: list[Path], what: str) -> None:
    left = [path for path in paths if path.exists()]
    for path in left:
        print("left:", path, *sorted(files_in(path)), sep="\n  ")
    expect(not left, what)


def files_in(folder: Path) -> set[str]:
    files = (path for path in folder.rglob("*") if not path.is_dir())
    return {str(path.relative_to(folder)) for path in files}


class Computer:
    """A person's account, new, on macOS or Linux."""

    def __init__(self, scratch: Path) -> None:
        self.scratch = scratch
        self.home = scratch / "home"
        if Path("/etc/skel").is_dir():
            shutil.copytree("/etc/skel", self.home)
        self.home.mkdir(exist_ok=True)
        self.first = files_in(self.home)
        self.env = {
            "HOME": str(self.home),
            "PATH": "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
            "LANG": "C.UTF-8",
            "SHELL": "/bin/zsh" if sys.platform == "darwin" else "/bin/bash",
            # Where macOS itself looks for ~/Library.
            "CFFIXED_USER_HOME": str(self.home),
        }
        self.own = self.home / ".local/bin/electricity"

    def terminal(self, command: str, check: bool = True) -> str:
        """What a terminal prints that is opened now."""
        # On macOS it starts a login shell, on Linux it doesn't.
        how = ["-l", "-i", "-c"] if sys.platform == "darwin" else ["-i", "-c"]
        return run(self.env["SHELL"], *how, command, env=self.env, check=check)

    def has_electricity(self) -> bool:
        return "/electricity" in self.terminal("command -v electricity", check=False)

    def show_what_is_left(self) -> None:
        print("new in the home folder:", *sorted(files_in(self.home) - self.first), sep="\n  ")

    def start(self, studio: object) -> str:
        """Opens the window, waits until its page is there, and closes it."""
        display = ["xvfb-run", "--auto-servernum", "dbus-run-session", "--"]
        display = [] if sys.platform == "darwin" else display
        return run(*display, studio, "--smoke", env=self.env)

    def take_the_advice(self, printed: str, file: str) -> None:
        """Puts the line that the Studio says into the shell's *file*, as a person would."""
        expect(not self.has_electricity(), "a new terminal doesn't find electricity yet")
        advice = re.search("^a terminal finds it with: (.+)$", printed, re.MULTILINE)
        if advice is None:
            sys.exit("The Studio didn't say how a terminal finds electricity")
        with (self.home / file).open("a") as profile:
            profile.write(f"\n{advice[1]}\n")


class Windows(Computer):
    """The account that this runs in: an installer has no other."""

    def __init__(self, scratch: Path) -> None:
        self.scratch = scratch
        self.home = Path.home()
        self.env = dict(os.environ)
        self.local = Path(os.environ["LOCALAPPDATA"])
        self.own = self.local / "Programs/Circuitry/bin/electricity.exe"

    @staticmethod
    def path(of_all: bool = False) -> tuple[str, int]:
        """`Path` as it is in the registry, and its type there."""
        import winreg

        root = winreg.HKEY_LOCAL_MACHINE if of_all else winreg.HKEY_CURRENT_USER
        system = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment"
        try:
            with winreg.OpenKey(root, system if of_all else "Environment") as key:
                return winreg.QueryValueEx(key, "Path")
        except FileNotFoundError:
            return "", 0

    def terminal(self, command: str, check: bool = True) -> str:
        path = f"{self.path(of_all=True)[0]};{self.path()[0]}"
        env = {name: value for name, value in self.env.items() if name.lower() != "path"}
        env["Path"] = os.path.expandvars(path)
        # Without its folder Python looks for the program on its own `Path`.
        shell = r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"
        command = f"{command}; exit $LASTEXITCODE"
        return run(shell, "-NoProfile", "-Command", command, env=env, check=check)

    def has_electricity(self) -> bool:
        found = self.terminal("(Get-Command electricity).Source", check=False)
        return str(self.own).lower() in found.lower()

    def start(self, studio: object) -> str:
        return run(studio, "--smoke", env=self.env)

    def wait_for_the_browser(self, data: str) -> None:
        """Until nothing of the window's browser runs any more.

        WebView2's own processes end a moment after the window, and until then Windows doesn't delete
        their files. This would uninstall within a tenth of a second; a person needs longer to get there.
        """
        its = f"$_.Name -eq 'msedgewebview2.exe' -and $_.CommandLine -like '*{data}*'"
        count = f"@(Get-CimInstance Win32_Process | Where-Object {{ {its} }}).Count"
        end = time.monotonic() + 60
        while (left := self.terminal(count).strip()) != "0" and time.monotonic() < end:
            time.sleep(1)
        expect(left == "0", "the window's browser has ended")

    def start_a_run(self) -> "subprocess.Popen[bytes]":
        """A run of the electricity in place that goes on until it is ended."""
        folder = Path(tempfile.mkdtemp(dir=self.scratch))
        code = "import time; open('running', 'w').close(); time.sleep(300)"
        program = {"command": "python", "allowed_commands": ["python"], "args": ["-c", code]}
        step = {"type": "tool", "name": "wait", "provider": "shell", "params": program}
        (folder / "wait.yml").write_text(json.dumps({"effects": [step]}))
        (folder / "config.json").write_text("{}")
        command = [str(self.own), "run", "wait.yml", "--config", "config.json"]
        print("$", subprocess.list2cmdline(command), flush=True)
        going = subprocess.Popen(command, cwd=folder, env=self.env, stdin=subprocess.DEVNULL)
        end = time.monotonic() + 60
        while not (folder / "running").exists() and time.monotonic() < end:
            time.sleep(0.2)
        expect((folder / "running").exists() and going.poll() is None, "a run goes on")
        return going

    @staticmethod
    def at_the_next_sign_in() -> str | None:
        """What Windows does for the Studio then. It is taken off the list, as Windows does it."""
        import winreg

        once = r"Software\Microsoft\Windows\CurrentVersion\RunOnce"
        try:
            with winreg.OpenKey(winreg.HKEY_CURRENT_USER, once, 0, winreg.KEY_ALL_ACCESS) as key:
                command = winreg.QueryValueEx(key, APP)[0]
                winreg.DeleteValue(key, APP)
                return command
        except FileNotFoundError:
            return None


def try_it(computer: Computer, version: str) -> None:
    """Electricity in a new terminal: it is there, it is the release's own, and it runs a document."""
    expect(computer.has_electricity(), "a new terminal finds electricity")
    said = computer.terminal("electricity --version")
    expect(f"electricity {version} " in said, f"it is version {version}")
    folder = computer.scratch / "document"
    folder.mkdir()
    hello = REPOSITORY / "src/circuitry/curation/learn/hello.yml"
    shutil.copy(hello, folder)
    (folder / "replies.yaml").write_text(f"prime.greet:\n  - {{text: '{REPLY}'}}\n")
    adapters = {"scripted": {"replies_file": "replies.yaml"}}
    config = {"default_adapter": "scripted", "runtime": {"adapters": adapters}}
    (folder / "config.json").write_text(json.dumps(config))
    arguments = "-e name=World --config config.json --out state.json"
    # Two commands of their own: a Windows PowerShell has no `&&`.
    computer.terminal(f"cd '{folder}'; electricity run hello.yml {arguments}")
    state = (folder / "state.json").read_text(encoding="utf-8")
    expect(REPLY in state, "it runs a document")


def try_dmg(package: Path, version: str, computer: Computer) -> None:
    disk, app = computer.scratch / "disk", computer.scratch / f"Applications/{APP}.app"
    disk.mkdir()
    run("hdiutil", "attach", "-nobrowse", "-readonly", "-mountpoint", disk, package)
    try:
        expect((disk / "Applications").is_symlink(), "the disk shows where the app goes")
        run("ditto", disk / f"{APP}.app", app)
    finally:
        run("hdiutil", "detach", disk)
    run("codesign", "--verify", "--deep", "--strict", "--verbose=2", app)
    programs = app / "Contents/MacOS"
    for program in ("circuitry-studio", "electricity"):
        both = run("lipo", "-archs", programs / program).split()
        expect(set(both) == {"arm64", "x86_64"}, f"{program} is for both kinds of Mac")
    # What Gatekeeper says of an app that was downloaded.
    run("spctl", "--assess", "--verbose=4", app, check=False)

    studio = programs / "circuitry-studio"
    printed = computer.start(studio)
    expect(f"electricity {version} in ~/.local/bin" in printed, "the Studio put it in place")
    computer.take_the_advice(printed, ".zshrc")
    try_it(computer, version)
    printed = computer.start(studio)
    expect("a terminal finds it with" not in printed, "it isn't said twice")

    run(studio, "--remove-electricity", env=computer.env)
    shutil.rmtree(app)
    expect_gone([computer.own], "electricity is gone")
    computer.show_what_is_left()


def try_appimage(package: Path, version: str, computer: Computer) -> None:
    studio = computer.scratch / package.name
    shutil.copy(package, studio)
    studio.chmod(0o755)
    printed = computer.start(studio)
    expect(f"electricity {version} in ~/.local/bin" in printed, "the Studio put it in place")
    computer.take_the_advice(printed, ".bashrc")
    try_it(computer, version)
    run(studio, "--remove-electricity", env=computer.env)
    studio.unlink()
    expect_gone([computer.own], "electricity is gone")
    computer.show_what_is_left()


def try_linux_package(package: Path, version: str, computer: Computer) -> None:
    sudo = [] if os.geteuid() == 0 else ["sudo"]
    if package.suffix == ".deb":
        install = ["apt-get", "install", "-y"]
        remove, files = ["apt-get", "purge", "-y"], ["dpkg", "-L"]
    else:
        install = ["dnf", "install", "-y"]
        remove, files = ["dnf", "remove", "-y"], ["rpm", "-ql"]
    run(*sudo, *install, package)
    installed = [Path(line) for line in run(*files, "circuitry-studio").splitlines()]
    for name in ("electricity.1", "electricity-run.1"):
        page = Path("/usr/share/man/man1", name)
        expect(page in installed and page.is_file(), f"{page} is there")
    try_it(computer, version)
    printed = computer.start("circuitry-studio")
    expect(f"electricity {version} in /usr/bin" in printed, "the Studio uses the package's own")
    expect(not computer.own.exists(), "there is no second one")

    ours = [path for path in installed if path.is_file()]
    run(*sudo, *remove, "circuitry-studio")
    expect_gone(ours, f"all {len(ours)} files are gone")
    expect(not computer.has_electricity(), "a new terminal doesn't find electricity any more")
    computer.show_what_is_left()


def try_installer(package: Path, version: str, computer: Windows) -> None:
    import winreg

    def uninstaller() -> str | None:
        place = rf"Software\Microsoft\Windows\CurrentVersion\Uninstall\{APP}"
        try:
            with winreg.OpenKey(winreg.HKEY_CURRENT_USER, place) as key:
                return winreg.QueryValueEx(key, "UninstallString")[0]
        except FileNotFoundError:
            return None

    before = computer.path()
    expect(not computer.has_electricity(), "a new terminal doesn't find electricity yet")
    run(package, "/S")
    folder = computer.local / APP
    menu = Path(os.environ["APPDATA"], "Microsoft/Windows/Start Menu/Programs")
    links = [menu / f"{APP}.lnk", Path.home() / f"Desktop/{APP}.lnk"]
    expect(links[0].exists(), "it is in the Start menu")
    # Before its first start: the installer did it.
    try_it(computer, version)
    printed = computer.start(folder / "circuitry-studio.exe")
    expect(f"electricity {version} in " in printed, "the Studio finds it")
    for program in folder.glob("*.exe"):
        # A new Windows doesn't have the C runtime's DLLs.
        needs_them = b"vcruntime140" in program.read_bytes().lower()
        expect(not needs_them, f"{program.name} runs on a new Windows")
    added = computer.path()[0].split(";")
    expect(str(computer.own.parent) in added, "its folder is on the user's Path")

    data = "io.github.kenankstipek.circuitry-studio"
    gone = [folder, *links, computer.local / data, Path(os.environ["APPDATA"], data)]

    def uninstall() -> None:
        command = uninstaller()
        if command is None:
            sys.exit("Windows doesn't know how to remove it")
        computer.wait_for_the_browser(data)
        run(command.strip('"'), "/S", "/DELETEAPPDATA")
        # It goes on as a copy of itself, which can take the folder away.
        # The app's data goes last, after Windows' list.
        end = time.monotonic() + 120
        while (uninstaller() or any(path.exists() for path in gone)) and time.monotonic() < end:
            time.sleep(1)
        expect_gone(gone, "its files are gone")
        expect(uninstaller() is None, "Windows doesn't list it any more")
        expect(computer.path() == before, "Path is what it was")

    uninstall()
    own_folder = computer.own.parent.parent
    expect_gone([own_folder], "electricity is gone")
    expect(computer.at_the_next_sign_in() is None, "nothing is left to do")

    # Once more, while a run goes on. Not every Windows keeps a program that runs.
    studio, old = folder / "circuitry-studio.exe", computer.own.with_name("electricity.exe.old")
    run(package, "/S")
    going = computer.start_a_run()
    said = run(studio, "--remove-electricity", env=computer.env, check=False)
    print("Windows keeps a program that runs:", old.exists(), flush=True)
    expect(old.exists() == ("is still running" in said), "the Studio says so if something is left")
    expect(not computer.own.exists(), "electricity has left its place")
    expect(computer.path() == before, "Path is what it was")
    going.kill()
    going.wait()
    computer.at_the_next_sign_in()
    run(studio, "--install-electricity", env=computer.env)
    expect(computer.has_electricity(), "a new terminal finds electricity again")

    going = computer.start_a_run()
    # A browser that is slow to end keeps the app's data for a while: the uninstaller tries again.
    held = computer.local / data / "held.txt"
    held.parent.mkdir(exist_ok=True)
    threading.Timer(4, held.open("w").close).start()
    uninstall()
    expect(not computer.own.exists(), "electricity has left its place")
    expect(going.poll() is None, "the run still goes on")
    command = computer.at_the_next_sign_in()
    expect(old.exists() == (command is not None), "what is left goes at the next sign-in")
    going.kill()
    going.wait()
    if command is not None:
        run_as_written(command)
    expect_gone([own_folder], "then all of it is gone")


def main() -> None:
    package, version = Path(sys.argv[1]).resolve(), sys.argv[2]
    kinds = {
        ".dmg": try_dmg,
        ".AppImage": try_appimage,
        ".deb": try_linux_package,
        ".rpm": try_linux_package,
        ".exe": try_installer,
    }
    kind = kinds[package.suffix]
    if kind in (try_linux_package, try_installer) and "CI" not in os.environ:
        sys.exit("It would install the package on this computer. It does that only in CI.")
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as scratch:
        computer = Windows if sys.platform == "win32" else Computer
        kind(package, version, computer(Path(scratch).resolve()))


main()
