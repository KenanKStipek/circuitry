# Circuitry logo kit

The Circuitry mark is a chip with a feedback loop around a signal that settles: a control loop
around model calls. Everything in `svg/` is plain vector shapes (the wordmark and tagline are
outlines), so the files need no fonts and look the same everywhere.

## What to use where

| For | Use |
|---|---|
| The README header or docs, following GitHub's light and dark themes | `svg/circuitry-lockup-on-light.svg` and `svg/circuitry-lockup-on-dark.svg` in a `<picture>` (below) |
| The mark alone, on a dark background | `svg/circuitry-mark-on-dark.svg` |
| The mark alone, on a light background | `svg/circuitry-mark-on-light.svg` |
| One colour: over photos, print, merch, slides | `svg/circuitry-mark-white.svg`, `svg/circuitry-mark-black.svg`, and the same for the lockups |
| An avatar: GitHub organisation, PyPI, Discord, social accounts | `png/circuitry-icon-512.png` (square; the platforms round it) |
| A website's favicon and home-screen icons | `favicon/` (below) |
| The GitHub social preview | `social/circuitry-social-preview.png`: the repository's Settings → General → Social preview |
| Editing | `source/*.vectorcraft` in VectorCraft |
| A CLI's banner, `--version` or help screen | `terminal/` (below) |

`png/` has every mark at 256, 512 and 1024 px and every lockup at 128, 256 and 512 px tall.

## Snippets

The README header, switching with the reader's theme (where `<picture>` isn't supported, the
`<img>` shows the light version):

```html
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/brand/svg/circuitry-lockup-on-dark.svg">
  <img alt="Circuitry" src="docs/assets/brand/svg/circuitry-lockup-on-light.svg" height="64">
</picture>
```

A site's `<head>`, with the `favicon/` files at its root:

```html
<link rel="icon" href="/favicon.ico" sizes="32x32">
<link rel="icon" href="/favicon.svg" type="image/svg+xml">
<link rel="apple-touch-icon" href="/apple-touch-icon.png">
```

`icon-192.png` and `icon-512.png` are for a web app manifest.

## Terminal

`terminal/` has the logo as text for terminal emulators. `preview.png` shows them all.

| File | What |
|---|---|
| `circuitry-banner.ans` | The mark drawn in box-drawing characters, with the name and tagline beside it: 7 lines, 24-bit colour, for dark terminals |
| `circuitry-banner-light.ans` | The same for light terminals |
| `circuitry-banner-256.ans` | The same in 256 colours, for terminals without 24-bit colour (macOS Terminal) |
| `circuitry-banner.txt` | No colour, for `NO_COLOR` and output that isn't a terminal |
| `circuitry-banner-ascii.txt` | Plain ASCII, for terminals and fonts without box-drawing characters |
| `circuitry-mark.ans` (and `-light`, `-256`, `.txt`, `-ascii.txt`) | The mark alone, in the same five forms |
| `circuitry-image-16.ans`, `circuitry-image-24.ans` (and `-light`, `-256`) | The logo itself drawn in half blocks, 16 and 24 lines tall |

Try one: `cat terminal/circuitry-banner.ans`.

From Python with Rich (cof's console), which lowers the colours to what the terminal supports and
drops them under `NO_COLOR`:

```python
from pathlib import Path
from rich.console import Console
from rich.text import Text

Console().print(Text.from_ansi(Path("circuitry-banner.ans").read_text()))
```

## Colours

From [Open Color](https://yeun.github.io/open-color/), the palette the Circuitry docs' diagrams
already use.

| Part | On dark | On light |
|---|---|---|
| Chip, pins and wave | `#63e6be` (teal 3) | `#099268` (teal 8) |
| Loop and arrowhead | `#ffa94d` (orange 4) | `#e8590c` (orange 8) |
| Chip face | `#1b1f24` | see-through |
| Wordmark | `#e9ecef` (gray 2) | `#121212` |
| Ground (icon, favicon, social preview) | `#121212` | |
| Tagline | `#adb5bd` (gray 5) | |

The on-light colours are the darker shades of the same hues, so the mark keeps at least 3:1
contrast against white.

## Using it well

- Leave clear space around the mark of at least a quarter of its height.
- Below 32 px, use the favicon: its tile keeps the mark legible at 16 px.
- Scale the lockup as one piece; don't move the wordmark or change its size against the mark.
- Don't stretch, rotate, recolour beyond these colourways, or add shadows and effects.

## Type

The wordmark is Avenir Next Bold and the tagline Avenir Next Medium, converted to outlines.
Avenir Next is a commercial typeface that comes with macOS. For a wordmark under an open
licence, install an open font (Inter, for instance), set `FONT` in the build script to it and
rebuild.

## Rebuilding

This folder is generated, in the `draw` project (`~/Projects/draw`): `runs/_circuitry-logos/kit.py`
builds it from the logo in `runs/circuitry-logo-19-calm-two-pins`. Change the wordmark, tagline,
font or colours there, rebuild from `draw`, and copy the result over this folder:

```sh
python3 -I runs/_circuitry-logos/kit.py runs
rsync -a --delete --exclude .DS_Store runs/circuitry-logo-kit/ ~/Projects/circuitry/docs/assets/brand/
```
