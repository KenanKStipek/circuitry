# Building the book

The guidebook is written as one markdown file per chapter so that it reads well on GitHub and so that parallel PRs never collide on a shared file. `scripts/build-guidebook.py` assembles those chapters into a single book and renders it:

```bash
python scripts/build-guidebook.py            # docs/guidebook/circuitry-guidebook.pdf and .epub
python scripts/build-guidebook.py --epub     # just the EPUB
python scripts/build-guidebook.py --pdf      # just the PDF
python scripts/build-guidebook.py --print    # circuitry-guidebook-print.pdf, the file for a printer, and check it
python scripts/build-guidebook.py --out DIR  # somewhere else
```

The PDF for the screen and the one for print have the same page, 7 x 10 inches, and the same text. `--print` differs in what a printer needs: everything is black or gray, nothing is a link, and where a link would lead stands in brackets behind it. The script then reads the finished file and says what a printer would send back: a wrong size, color, see-through parts, fonts that aren't in the file, pictures of less than 300 dots per inch, lines thinner than 0.75 points, letters smaller than 7 points, gray areas lighter than 10 %, anything on its side, a title or an author in the file's metadata, an odd number of pages. The measures are those of [Amazon's KDP](https://kdp.amazon.com/en_US/help/topic/G201857950), read on December 27, 2026. The file isn't kept in the repository.

You need:

- [pandoc](https://pandoc.org/) 3.x for everything, and for the two PDFs `rsvg-convert`, which reads the figures. They are SVG files in `docs/assets/guidebook/`, at most 525 pixels wide, with letters of 9.5 pixels or more: a pixel is 0.75 points on the page. The build makes lines thinner than one pixel, and grays lighter than 10 %, as strong as a printer needs them.
- `xelatex`, Charter (`XCharter`) and DejaVu for the two PDFs. On Debian and Ubuntu: `texlive-xetex texlive-latex-extra texlive-fonts-extra fonts-dejavu librsvg2-bin`. With TinyTeX, add what it lacks: `tlmgr install xcharter titlesec fvextra newunicodechar caption`, and install the DejaVu fonts.
- the Python packages `pypdf` and `pillow` for `--print`; `requirements-dev.txt` has them, for Python 3.11 or newer.

The face of the headings, Nunito Sans, is in `docs/assets/guidebook/fonts` with its license. The cover of the EPUB is `docs/assets/guidebook/cover.png`; the PDFs have none, because a printer wants it in a file of its own, whose spine depends on the number of pages.

The page itself is in `scripts/guidebook/`: `book.tex` is the template with faces, margins and headings, `pages.py` prepares code, tables and links, and `screen.theme` and `print.theme` say how code is highlighted. A line of code in a chapter may have 78 characters; `pytest tests/docs` tells you about a longer one. If you change something there, look at the pages: with `GUIDEBOOK_WORK=some/folder`, XeTeX's files stay in that folder, and the script lists every line that sticks out and every sign that a face lacks.

## The index

`index-entries.yml` has the entries of the index. Each one names a chapter and a short piece of its text, and the build finds out on which page that is; the chapters have no marks in them. So when you change a sentence that an entry names, change the entry, too. `tests/docs/test_guidebook_index.py` tells you which one it is. When you explain something new, give it an entry: the word that somebody would look for, and the one place that explains it. `scripts/guidebook/index.py` says how an entry is written.

## What the assembly does

It puts the dedication, the acknowledgements, the preface and the drawing of the whole language, all from [`front.md`](front.md), at the front, and the version of Circuitry on the page behind the title; shifts every chapter heading down one level so that the parts are on top; begins Part II with [its opening](part-2.md); rewrites links between chapters into in-book anchors and links into the rest of the repository into GitHub URLs; makes the text of a figure its caption; and adds the appendices and the index. The chapters themselves are not modified, and this folder's index page is not in the book.

## The appendices from the code

Two appendices are written from the code: [Commands and options](options.md) and the [Catalog](catalog.md). The same script writes the list of the tools in the rules of the [wizard](../wizard.md) (`src/circuitry/core/primes.py`), and the copies of those rules in `agents/wizard.yml` and `agents/decompose.yml`. When a command, an option, a tool, an adapter, a runtime plugin or a rule of the wizard changes, run:

```bash
python scripts/generate-guidebook-appendices.py          # write them all
python scripts/generate-guidebook-appendices.py --check  # only say what is stale
```

Rebuild and commit both files whenever a chapter changes. `tests/docs/test_guidebook_examples.py` checks every YAML example in the chapters and every file in `examples/`, the running example as it stands after a chapter; `tests/docs/test_guidebook_agent.py` runs those files. So run `pytest tests/docs -q` first.
