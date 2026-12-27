# Building the book

The guidebook is written as one markdown file per chapter so that it reads well on GitHub and so that parallel PRs never collide on a shared file. `scripts/build-guidebook.py` assembles those chapters into a single book and renders it:

```bash
python scripts/build-guidebook.py            # docs/guidebook/circuitry-guidebook.pdf and .epub
python scripts/build-guidebook.py --epub     # just the EPUB
python scripts/build-guidebook.py --pdf      # just the PDF
python scripts/build-guidebook.py --out DIR  # somewhere else
```

It needs [pandoc](https://pandoc.org/) 3.x. The PDF additionally needs `xelatex` with `fontspec`, `fvextra`, `newunicodechar`, and the DejaVu fonts — on Debian/Ubuntu, `texlive-xetex texlive-latex-extra texlive-fonts-recommended lmodern fonts-dejavu` covers it. The chapters' figures are SVG files in `docs/assets/guidebook/`, which pandoc puts into the PDF with `rsvg-convert`. The cover of the EPUB is `docs/assets/guidebook/cover.png`. The figure at the front is rasterised from `docs/assets/shape-of-the-language.svg` with `rsvg-convert` or, failing that, a headless Chromium found on `PATH`; without either the build still succeeds, minus the pictures.

What the assembly does, and nothing more: puts the dedication, the acknowledgements and the preface of [`front.md`](front.md) at the front, and the version of Circuitry on the page after the title; shifts every chapter heading down one level so that the parts are on top; begins Part II with [its opening](part-2.md); rewrites links between chapters into in-book anchors and links into the rest of the repository into GitHub URLs; makes the text of a figure its caption; and adds the appendices. The chapters themselves are not modified, and this folder's index page is not in the book.

Two appendices are written from the code: [Commands and options](options.md) and the [Catalog](catalog.md). When a command, an option, a tool, an adapter or a runtime plugin changes, run:

```bash
python scripts/generate-guidebook-appendices.py          # write both
python scripts/generate-guidebook-appendices.py --check  # only say what is stale
```

Rebuild and commit both files whenever a chapter changes. `tests/docs/test_guidebook_examples.py` checks every YAML example in the chapters and every file in `examples/`, the running example as it stands after a chapter; `tests/docs/test_guidebook_agent.py` runs those files. So run `pytest tests/docs -q` first.
