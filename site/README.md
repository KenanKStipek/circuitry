# The home page

<https://circuitry.studio/>

(It is published on GitHub Pages. <https://kenankstipek.github.io/circuitry/>, its address until December 2026, forwards to it. The domain is set in the repository's settings, under Pages.)

One page: `index.html`, `style.css`, and four small scripts that it also works without. There is nothing to build. `scripts/build-site.sh` puts it together with what it links to: the installer, the guidebook's PDF and EPUB, the icons and the social picture from `docs/assets/brand`, and the two videos, the wide one and the one that a phone gets. They are assets of the release `site-assets` so that the repository stays small; the script has their checksums.

The download buttons offer what the browser says it runs on (`download.js`); the list in `index.html` has every package of a release, and the links always lead to the newest one.

To look at it:

```bash
scripts/build-site.sh /tmp/circuitry-site
python3 -m http.server -d /tmp/circuitry-site 8000
```

`.github/workflows/site.yml` publishes it when one of its parts changes on `main`. `tests/docs/test_site.py` checks that everything it refers to exists and that it loads nothing from other sites. `tests/site/check.mjs` opens it in three browsers, as different visitors.

The typefaces are Nunito Sans (OFL) and DejaVu Sans Mono (Bitstream Vera license); their licenses are in `fonts/`.
