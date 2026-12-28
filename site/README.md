# The home page

<https://kenankstipek.github.io/circuitry/>

One page: `index.html`, `style.css`, and three small scripts that it also works without. There is nothing to build. `scripts/build-site.sh` puts it together with what it links to: the installer, the guidebook's PDF and EPUB, the icons and the social picture from `docs/assets/brand`, and the video, which is an asset of the release `site-assets` so that the repository stays small.

To look at it:

```bash
scripts/build-site.sh /tmp/circuitry-site
python3 -m http.server -d /tmp/circuitry-site 8000
```

`.github/workflows/site.yml` publishes it when one of its parts changes on `main`. `tests/docs/test_site.py` checks that everything it refers to exists and that it loads nothing from other sites.

The typefaces are Nunito Sans (OFL) and DejaVu Sans Mono (Bitstream Vera license); their licenses are in `fonts/`.
