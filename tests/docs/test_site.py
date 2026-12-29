"""The home page (`site/`): everything it refers to exists, it loads nothing from other sites, and it is readable without its scripts."""

from __future__ import annotations

import os
import re
import subprocess
from html.parser import HTMLParser
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parents[2]
SITE = ROOT / "site"
# Assets of the release "site-assets": the wide video, and the one for phones.
VIDEO, TALL_VIDEO = "circuitry-in-90-seconds.mp4", "circuitry-in-90-seconds-vertical.mp4"
REPOSITORY = "https://github.com/KenanKStipek/circuitry"
ADDRESS = "https://circuitry.studio/"
LATEST = f"{REPOSITORY}/releases/latest/download/"


class Page(HTMLParser):
    """The page's elements, as (name, attributes)."""

    def __init__(self, text: str) -> None:
        super().__init__(convert_charrefs=True)
        self.elements: list[tuple[str, dict[str, str | None]]] = []
        self.feed(text)

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        self.elements.append((tag, dict(attrs)))


@pytest.fixture(scope="module")
def page() -> Page:
    return Page((SITE / "index.html").read_text(encoding="utf-8"))


@pytest.fixture(scope="module")
def built(tmp_path_factory: pytest.TempPathFactory) -> Path:
    out = tmp_path_factory.mktemp("site") / "out"
    subprocess.run(
        [str(ROOT / "scripts" / "build-site.sh"), "--no-video", str(out)],
        check=True,
        capture_output=True,
        env={"PATH": os.environ["PATH"]},
    )
    return out


def _loaded(page: Page) -> list[str]:
    """What the browser fetches by itself or shows in the page."""
    found = []
    for tag, attrs in page.elements:
        if tag in {"img", "script", "source", "video", "track", "iframe", "image"}:
            found.append(attrs.get("src") or attrs.get("srcset") or attrs.get("href"))
        elif tag == "link" and attrs.get("rel") != "canonical":
            found.append(attrs.get("href"))
    return [value for value in found if value]


def test_the_page_loads_only_its_own_files(page: Page, built: Path) -> None:
    loaded = _loaded(page)
    assert loaded
    for value in loaded:
        assert "//" not in value, f"loaded from another site: {value}"
        assert (built / value).is_file(), f"{value} is missing"
    styles = (SITE / "style.css").read_text(encoding="utf-8")
    for value in re.findall(r"url\(([^)]+)\)", styles):
        assert (built / value.strip("'\"")).is_file(), f"{value} is missing"
    assert "@import" not in styles


def test_every_link_goes_somewhere(page: Page, built: Path) -> None:
    ids = {attrs["id"] for _, attrs in page.elements if "id" in attrs}
    for tag, attrs in page.elements:
        href = attrs.get("href")
        if tag not in {"a", "use"} or not href:
            continue
        if href.startswith("#"):
            assert href[1:] in ids, f"no element with the id {href[1:]}"
        elif href.startswith(f"{REPOSITORY}/blob/main/"):
            file, _, _anchor = href.removeprefix(f"{REPOSITORY}/blob/main/").partition("#")
            assert (ROOT / file).is_file(), href
        elif href.startswith("https://"):
            assert href.startswith(REPOSITORY), f"an address outside the project: {href}"
            # What the repository has. (GitHub's Discussions are switched off.)
            packages = {LATEST + name for name in _studio_packages()}
            known = {REPOSITORY, f"{REPOSITORY}/issues", f"{REPOSITORY}/releases", *packages}
            assert href in known, href
        elif href != VIDEO:
            assert (built / href).exists(), f"{href} is missing"


def test_the_security_policy_allows_no_inline_code(page: Page) -> None:
    policies = [
        attrs["content"] or ""
        for tag, attrs in page.elements
        if tag == "meta" and attrs.get("http-equiv") == "Content-Security-Policy"
    ]
    assert len(policies) == 1
    assert "default-src 'none'" in policies[0]
    assert "unsafe" not in policies[0]
    assert "http" not in policies[0]
    for tag, attrs in page.elements:
        assert tag != "style"
        assert "style" not in attrs, f"an inline style on <{tag}>"
        assert not [name for name in attrs if name.startswith("on")], f"an inline handler on <{tag}>"
        if tag == "script":
            assert attrs.get("src")


def test_the_install_command_is_the_script_that_is_published(built: Path) -> None:
    text = (SITE / "index.html").read_text(encoding="utf-8")
    match = re.search(r'<code id="install">(.*?)</code>', text)
    assert match
    assert match[1].replace("<wbr>", "") == f"curl -fsSL {ADDRESS}install.sh | sh"
    assert (built / "install.sh").read_bytes() == (ROOT / "scripts" / "install.sh").read_bytes()


def test_pictures_have_a_description_or_say_that_they_need_none(page: Page) -> None:
    for tag, attrs in page.elements:
        if tag == "img":
            assert "alt" in attrs, attrs.get("src")
        if tag == "svg":
            assert "aria-label" in attrs or attrs.get("aria-hidden") == "true"


def _studio_packages() -> set[str]:
    """The files of Circuitry Studio that a release has."""
    text = (ROOT / ".github" / "workflows" / "studio-release-build.yml").read_text(encoding="utf-8")
    assert 'packages/circuitry-studio-${{ matrix.name }}.${file##*.}"' in text
    ending = {"dmg": "dmg", "nsis": "exe", "deb": "deb", "rpm": "rpm", "appimage": "AppImage"}
    return {
        f"circuitry-studio-{build['name']}.{ending[bundle]}"
        for build in yaml.safe_load(text)["jobs"]["packages"]["strategy"]["matrix"]["include"]
        for bundle in build["bundles"].split(",")
    }


@pytest.mark.parametrize("path", ["README.md", "docs/studio.md", "site/index.html"])
def test_a_studio_package_that_is_named_is_one_that_a_release_has(path: str) -> None:
    text = (ROOT / path).read_text(encoding="utf-8")
    named = set(re.findall(r"circuitry-studio-[\w-]+\.\w+", text))
    assert named
    assert named <= _studio_packages()
    # Each link is to the newest release's file, whatever its version is.
    links = re.findall(r"https://[^\s)\"]*/circuitry-studio-[\w.-]*", text)
    assert set(links) == {LATEST + name for name in named}
    if path == "docs/studio.md":
        assert named == _studio_packages()


def test_the_download_list_has_each_package_once(page: Page) -> None:
    text = (SITE / "index.html").read_text(encoding="utf-8")
    rows = text[text.index('<details name="download">') : text.index("</details>")]
    named = re.findall(re.escape(LATEST) + r"([^\"]+)", rows)
    assert sorted(named) == sorted(_studio_packages())
    # The script picks a row by what the visitor's computer is, and the link for Arm in it.
    for row in re.findall(r"<li data-system=.*?</li>", rows):
        system = re.search(r'data-system="(\w+)"', row)
        assert system
        files = re.findall(re.escape(LATEST) + r"([^\"]+)", row)
        assert all(name.startswith(f"circuitry-studio-{system[1]}") for name in files)
        assert ("aarch64" in files[-1]) == ('class="arm"' in row)


def test_both_videos_are_put_beside_the_page(page: Page) -> None:
    films = [attrs for tag, attrs in page.elements if tag == "a" and attrs.get("class") == "film"]
    assert [(film["href"], film["data-tall"]) for film in films] == [(VIDEO, TALL_VIDEO)]
    script = (ROOT / "scripts" / "build-site.sh").read_text(encoding="utf-8")
    assert re.findall(r"^(?:VIDEOS=\")?([\w-]+\.mp4):[0-9a-f]{64}\"?$", script, re.MULTILINE) == [
        VIDEO,
        TALL_VIDEO,
    ]


def test_llms_txt_names_files_that_exist() -> None:
    text = (SITE / "llms.txt").read_text(encoding="utf-8")
    raw = "https://raw.githubusercontent.com/KenanKStipek/circuitry/main/"
    paths = re.findall(re.escape(raw) + r"([^)\s]+)", text)
    assert paths
    for path in paths:
        assert (ROOT / path).is_file(), path
    assert f"{ADDRESS}install.sh" in text


def test_the_build_script_leaves_other_folders_alone(tmp_path: Path) -> None:
    mine = tmp_path / "mine"
    mine.mkdir()
    (mine / "letter.txt").write_text("keep me", encoding="utf-8")
    result = subprocess.run(
        [str(ROOT / "scripts" / "build-site.sh"), "--no-video", str(mine)],
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 1
    assert "isn't empty" in result.stderr
    assert (mine / "letter.txt").read_text(encoding="utf-8") == "keep me"
