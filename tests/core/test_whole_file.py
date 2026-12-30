"""Files of which nobody ever finds half (#1239). Runs that are killed, and full disks, are in
``tests/conformance/test_out_written_whole.py``."""

from __future__ import annotations

import errno
import os
import stat
import subprocess
import sys
import threading
from collections.abc import Callable, Iterator
from pathlib import Path

import pytest

from circuitry.core import whole_file
from circuitry.core.whole_file import write_whole

NOT_ROOT = pytest.mark.skipif(os.geteuid() == 0, reason="root may write every file")


def names(folder: Path) -> list[str]:
    return sorted(child.name for child in folder.iterdir())


def mode(path: Path) -> int:
    return stat.S_IMODE(path.stat().st_mode)


@pytest.fixture
def umask() -> Iterator[int]:
    before = os.umask(0o027)
    yield 0o027
    os.umask(before)


def test_a_file_is_replaced_and_nothing_else_is_left(tmp_path: Path) -> None:
    file = tmp_path / "runs" / "state.json"
    write_whole(file, "a longer text")
    before = file.stat().st_ino
    write_whole(file, "short")
    assert file.read_text(encoding="utf-8") == "short"
    assert file.stat().st_ino != before
    assert names(file.parent) == ["state.json"]


def test_a_new_file_gets_the_usual_permissions(tmp_path: Path, umask: int) -> None:
    write_whole(tmp_path / "new", "text")
    assert mode(tmp_path / "new") == 0o666 & ~umask


@pytest.mark.parametrize("kept", [0o600, 0o664, 0o755])
def test_a_file_keeps_its_permissions(tmp_path: Path, umask: int, kept: int) -> None:
    file = tmp_path / "file"
    file.write_text("old", encoding="utf-8")
    file.chmod(kept)
    write_whole(file, "new")
    assert (file.read_text(encoding="utf-8"), mode(file)) == ("new", kept)


def test_a_file_keeps_its_group(tmp_path: Path) -> None:
    file = tmp_path / "file"
    file.write_text("old", encoding="utf-8")
    others = [group for group in os.getgroups() if group != file.stat().st_gid]
    if not others:
        pytest.skip("this user is in one group only")
    os.chown(file, -1, others[0])
    write_whole(file, "new")
    assert (file.read_text(encoding="utf-8"), file.stat().st_gid) == ("new", others[0])


def test_a_link_stays_and_the_file_behind_it_is_replaced(tmp_path: Path) -> None:
    (tmp_path / "runs").mkdir()
    file, near, far = tmp_path / "runs" / "7.json", tmp_path / "near", tmp_path / "far"
    near.symlink_to("runs/7.json")
    far.symlink_to(near)
    # The first time, it leads to a file that isn't there yet.
    for text in ("one", "two"):
        write_whole(far, text)
        assert file.read_text(encoding="utf-8") == text
    assert near.is_symlink() and far.is_symlink()
    assert names(file.parent) == ["7.json"]


def test_links_in_a_circle_are_an_error(tmp_path: Path) -> None:
    (tmp_path / "a").symlink_to("b")
    (tmp_path / "b").symlink_to("a")
    with pytest.raises(OSError) as refused:
        write_whole(tmp_path / "a", "text")
    assert refused.value.errno == errno.ELOOP


@NOT_ROOT
def test_a_file_that_may_not_be_written_stays_as_it_is(tmp_path: Path) -> None:
    file = tmp_path / "file"
    file.write_text("old", encoding="utf-8")
    file.chmod(0o444)
    with pytest.raises(PermissionError, match="file"):
        write_whole(file, "new")
    assert file.read_text(encoding="utf-8") == "old"


@NOT_ROOT
def test_a_file_in_a_folder_where_none_may_be_created_is_written_in_place(tmp_path: Path) -> None:
    file = tmp_path / "closed" / "file"
    file.parent.mkdir()
    file.write_text("a longer old text", encoding="utf-8")
    file.parent.chmod(0o500)
    try:
        write_whole(file, "new")
    finally:
        file.parent.chmod(0o700)
    assert file.read_text(encoding="utf-8") == "new"


def test_a_file_that_cannot_be_renamed_over_is_written_in_place(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """As one that is mounted into a container by itself."""
    file = tmp_path / "file"
    file.write_text("a longer old text", encoding="utf-8")

    def busy(*_paths: object) -> None:
        raise OSError(errno.EBUSY, os.strerror(errno.EBUSY))

    monkeypatch.setattr(whole_file.os, "replace", busy)
    write_whole(file, "new")
    assert file.read_text(encoding="utf-8") == "new"
    assert names(tmp_path) == ["file"]


@pytest.mark.parametrize("problem", [errno.ENOSPC, errno.EDQUOT, errno.EFBIG, errno.EIO])
def test_when_there_is_no_room_the_old_file_stays_and_the_error_names_it(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, problem: int
) -> None:
    file = tmp_path / "file"
    file.write_text("old", encoding="utf-8")

    def full(_file: int) -> None:
        raise OSError(problem, os.strerror(problem))

    monkeypatch.setattr(whole_file.os, "fsync", full)
    with pytest.raises(OSError) as refused:
        write_whole(file, "new")
    assert refused.value.errno == problem
    assert str(refused.value).endswith(f"{os.strerror(problem)}: {str(file)!r}")
    assert file.read_text(encoding="utf-8") == "old"
    assert names(tmp_path) == ["file"]


def on_linux(monkeypatch: pytest.MonkeyPatch, answer: Callable[[object], bytes]) -> None:
    """As if the program ran there, where *answer* is what a file's access control list is
    asked for. Real lists are in ``tests/conformance/test_out_written_whole.py``."""
    monkeypatch.setattr(whole_file.sys, "platform", "linux")
    asked = lambda file, name: answer(file)  # noqa: E731
    monkeypatch.setattr(whole_file.os, "getxattr", asked, raising=False)


@pytest.mark.parametrize(
    ("problem", "is_replaced"),
    [(None, False), (errno.EACCES, False), (errno.ENODATA, True), (errno.ENOTSUP, True)],
)
def test_a_file_that_has_an_access_control_list_or_may_have_one_is_written_in_place(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, problem: int | None, is_replaced: bool
) -> None:
    file = tmp_path / "file"
    file.write_text("a longer old text", encoding="utf-8")
    before = file.stat().st_ino

    def answer(asked: object) -> bytes:
        is_new = asked != Path(os.path.realpath(file))
        why = errno.ENODATA if is_new else problem
        if why is not None:
            raise OSError(why, os.strerror(why))
        return b"list"

    on_linux(monkeypatch, answer)
    write_whole(file, "new")
    assert file.read_text(encoding="utf-8") == "new"
    assert (file.stat().st_ino != before) == is_replaced
    assert names(tmp_path) == ["file"]


def test_a_file_gets_no_access_control_list_from_its_folder(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    file = tmp_path / "file"
    file.write_text("a longer old text", encoding="utf-8")
    before = file.stat().st_ino

    def answer(asked: object) -> bytes:
        if asked == Path(os.path.realpath(file)):
            raise OSError(errno.ENODATA, os.strerror(errno.ENODATA))
        return b"list"  # The new file has one.

    on_linux(monkeypatch, answer)
    write_whole(file, "new")
    assert (file.read_text(encoding="utf-8"), file.stat().st_ino) == ("new", before)
    assert names(tmp_path) == ["file"]


def test_a_named_pipe_is_written_to(tmp_path: Path) -> None:
    pipe = tmp_path / "pipe"
    os.mkfifo(pipe)
    # Open at both ends, so nobody waits for anybody.
    reader = os.open(pipe, os.O_RDWR | os.O_NONBLOCK)
    try:
        write_whole(pipe, "text")
        assert os.read(reader, 100) == b"text"
    finally:
        os.close(reader)
    assert names(tmp_path) == ["pipe"]


def test_a_device_is_written_to() -> None:
    write_whole(Path("/dev/null"), "text")
    assert stat.S_ISCHR(os.stat("/dev/null").st_mode)


def test_the_file_behind_dev_stdout_is_not_replaced(tmp_path: Path) -> None:
    """What the program says next has to go to the same file."""
    file = tmp_path / "said"
    program = (
        "import os; from pathlib import Path; from circuitry.core.whole_file import write_whole; "
        "write_whole(Path('/dev/stdout'), 'text'); os.lseek(1, 0, os.SEEK_END); os.write(1, b' and more')"
    )
    with file.open("wb") as stdout:
        subprocess.run([sys.executable, "-c", program], stdout=stdout, check=True, timeout=60)
    assert file.read_text(encoding="utf-8") == "text and more"


def test_of_several_writers_the_last_one_wins_whole(tmp_path: Path) -> None:
    file = tmp_path / "file"
    texts = [letter * length for letter, length in (("a", 200_000), ("b", 10), ("c", 90_000))]
    write_whole(file, texts[0])

    def write(text: str) -> None:
        for _ in range(20):
            write_whole(file, text)

    writers = [threading.Thread(target=write, args=(text,)) for text in texts]
    for writer in writers:
        writer.start()
    while any(writer.is_alive() for writer in writers):
        assert file.read_text(encoding="utf-8") in texts
    assert file.read_text(encoding="utf-8") in texts
    assert names(tmp_path) == ["file"]
