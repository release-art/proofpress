# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.9.0] - 2027-01-02

`proof-pdf` can now take the cut and crease lines out of a PDF, for the press and for the cutter. The project's repository has the
name of the command.

### Added

- `dieline` takes cut and crease lines, drawn in spot inks of their own, out of a PDF ([docs](docs/dieline.md)):
  - `--print` is the file without those inks. Everything else is copied as it is: no image is compressed again, no colour converted.
  - `--lines` is the lines alone as PDF, in one file or one for each ink.
  - `--dxf` is the lines as DXF (release 12), in millimetres from the bottom-left corner of the page as it is seen: a closed or open
    `POLYLINE` for each outline and a layer for each ink, in the order given. `--pen`, `--scale` and `--tolerance-mm` (0.001) set the rest.
  - Anything in those inks that is not a line, or a line that does not show in full, is refused with its place, and nothing is written.

### Fixed

- An inline image whose colour table is of a named colour space was read as if it had none. `verify` now sees the space, such as a spot
  ink.

### Changed

- The README is an overview; the details are in a page for each command under [docs](docs/README.md).
- The repository is now [release-art/proof-pdf](https://github.com/release-art/proof-pdf), named `proofpress` before. Old links redirect.
- **Breaking:** the Docker images set `PROOF_PDF_VERSION` and `PROOF_PDF_REVISION`, named `PROOFPRESS_VERSION` and
  `PROOFPRESS_REVISION` before. `proof-pdf --version` reads the new name only.

## [0.8.0] - 2027-01-02

`repair` can now do what printers ask for beyond PDF/X-4. Each of these changes how a job prints, so each is an option of its own.
Without them `repair` does what it did: over the 44,608 PDFs of our test base the outcome is the same for every file as in 0.7.0.
veraPDF passes every file made with them in a run of 3,000 as PDF/A-2b; the levels of PDF/X only our own checks confirm
([docs/benchmarks.md](docs/benchmarks.md#for-print-with---pdfx-x1a-2001-and---to-cmyk)).

### Added

- `repair --pdfx x1a-2001` and `--pdfx x3-2002`. Transparency is painted in the colours that come out, and becomes a picture
  (`--flatten-dpi`, 300) only where that cannot be. A knockout group with transparency in it is refused.
- `--to-cmyk` puts every colour in the CMYK of the printing condition, with black text in black ink alone. `--to-gray` prints
  everything in black ink.
- Transparency that blends in RGB does so before it becomes ink, so a half-transparent colour over black or an `Overlay` keeps its
  tone. At PDF/X-4 transparency stays, but for the pages that would look clearly different in CMYK.
- `--max-ink PERCENT` limits the total ink of colours and images, and has Ghostscript measure the result.
- `--add-bleed MM` adds the bleed a page lacks by mirroring what is at its edge.
- `--knock-out-white`, `--min-stroke-pt PT`, `--max-dpi DPI` and `--remove-marks`: white that would vanish by overprint, lines too thin
  to print, images of more resolution than is of use, and printer's marks.
- `--font-dir DIR` looks for the fonts a file lacks in a folder, by name.
- `docs/self-publishing.toml`: settings for IngramSpark and Amazon KDP.

### Changed

- Profiles for sRGB and grey that `repair` adds are of ICC version 2, which every level of PDF/A and PDF/X has.
- `verify` and `repair` read a colour profile once, not at every use of it, and look up glyph names faster. On a catalogue of 268
  pages, made PDF/X-4, that is a third of the time and 2 GB of memory instead of 34.

### Fixed

- A damaged stream whose `/Columns` is beyond all bounds is read as far as it goes, and can no longer crash a check.

## [0.7.0] - 2026-12-29

proof-pdf can now make a PDF valid PDF/A or PDF/X-4, not only judge it. Of the 44,608 PDFs of our test base it made 40,967 valid
PDF/A-2b, and 40,677 PDF/X-4 and PDF/A-2b when given a printing condition for those without one. It refuses the others with the
reason. veraPDF passes every file it wrote as PDF/A-2b; PDF/X-4 itself only our own checks confirm
([docs/benchmarks.md](docs/benchmarks.md#repair)).

### Added

- `proof-pdf repair FILE -o OUTPUT` writes a valid PDF/A-2b, or 3b with `--flavour 3b`, and lists every change with its clause; or
  it writes nothing and says why. `FILE` is never written over, and `verify` still changes nothing.
- It mends structure, metadata, colour, embedded fonts, annotations, forms and layers, and opens damaged files and encrypted ones
  that need no password. Scripts, forbidden actions, hidden annotations and digital signatures are removed.
- Arial, Helvetica, Times, Courier, Symbol and Zapf Dingbats that are not in the file get a stand-in of the same widths. Any other
  missing font is refused by name, unless `--font FILE` gives it. `--cmyk-profile FILE` gives the profile for CMYK that names none.
- `proof-pdf repair --pdfx x4` makes a PDF valid PDF/X-4 and PDF/A-2b in one file. CMYK values, spot colours and overprint stay as
  they are, and RGB gets a profile.
- Its printing condition comes from the file, or from `--cmyk-profile` with `--output-condition`; without either, or when they
  disagree, the file is refused. `--trim-mm` gives the finished size of pages that state none.
- With `--pdfx x4`, annotations and form fields that print become part of the page. Links and actions are removed, bookmarks stay,
  and layers are fixed as they would print.
- Every page is rendered before and after, and the pages that look different are listed.
- `--json` gives the changes, the comparison and the reasons. The exit code is 0 for a file written, 1 for a refusal and 2 for a
  file that cannot be read.

### Fixed

- `--pdfa`: a font name with a letter outside ASCII fails 6.1.8, as in veraPDF.
- `--pdfa`: glyph widths in a CFF program with an odd number of units an em are worked out exactly (6.2.11.5). They could be
  off by up to 0.04.
- `--pdfa`: a colour space that leads back to itself through a resource name no longer makes a check run without end.
- A middle dot or small tilde in `WinAnsiEncoding` or `MacRomanEncoding` is no longer reported missing from a Type 1 or CFF font that
  has it (`x4.font.glyphs-present`).
- A file with tens of thousands of objects that refer to one another is checked in seconds, not minutes.
- A device colour space named by reference, or as the only item of an array, takes the default colour space, as a direct name does.
- A Type 3 glyph called `FS` or `AF` is no longer taken for a file specification (`x4.filespec.embedded`), and a `/TR2` that names
  `Default` by reference is allowed (`x4.extgstate.tr2-default`).

## [0.6.0] - 2026-12-28

### Added

- PDF/A is built in: `--pdfa` holds a file to veraPDF 1.30's rules at all eleven flavours (1a to 4f) without veraPDF or Java,
  and fails it for the same rules. How it reads a file, and where it differs, is in `docs/interpretations.md`.

### Changed

- `--pdfa` no longer runs veraPDF. `--verapdf PATH` (or `verapdf` in the config) does, in place of the built-in rules; the
  `verapdf` default is now none.
- `releaseart/full` and `releaseart/lualatex-python` no longer carry veraPDF or Java, which nothing in them needs. An image that
  calls `verapdf` has to install it.

### Fixed

- In a hybrid-reference file, an object the cross-reference table lists is no longer taken from the older `/XRefStm`.
- Data behind an identity `/Crypt` filter is read, not reported as undecodable.

## [0.5.0] - 2026-11-27

### Changed

- Python 3.11 and later: one `abi3` wheel per platform (not free-threaded).
- `--flavour` without `--pdfa`, and `--max-tac`/`--warn-tac` without `--tac`, are a usage error (exit 64).
- A command-line switch (`--no-pdfa`, `--no-colour`, ...) wins over its config key either way.
- ICC registry findings give the date of the built-in registry copy.
- Messages quote and print numbers the Rust way: `expected "FOGRA39"`, `297.0011`.
- `core.verify_files` and `core.expand_targets` run through `proof-pdf verify`: same globs (`*` may cross `/`),
  default `jobs` 4.
- The Python commands' config tables are read by the same code as `verify`'s.

### Removed

- `load_profile`'s `command` argument.
- The hidden `preview --gs`, `preview --timeout` and `extract --gs` options and their config keys.
- `preview.preview_file` and `inventory.inspect_file`: use `render_pdf` and `inspect_pdf`.
- `models.mm_to_pt` and `PageGeometry.bleeds_mm`.

### Fixed

- Config files failed with an `AttributeError` under Typer 0.29; Typer is capped below 0.29.
- Over 4096 unrestored `q` or operands before an operator fail the new check `content.limit` instead of exhausting
  memory.

## [0.4.0] - 2026-11-27

proof-pdf now runs on a core written in Rust: every check, and the PDF reading and writing of every command. pikepdf and
Pillow are no longer dependencies, `verify` is also a standalone program, and the PDF/X checks cover the standards in
full. Check ids, options and config keys keep their spelling unless listed below; every check is in
[rust/CHECKS.md](rust/CHECKS.md).

### Changed

- **PDF/A (veraPDF) and total ink (Ghostscript) are opt-in**, with `--pdfa` and `--tac` (`Profile.pdfa`, `Profile.tac`),
  so a bare `verify` needs no external tool. A CI job that relies on either must turn it on.
- **PDF/X is checked in full**, not only the page boxes, `/Trapped` and identity: PDF/X-4 by default, or
  `--pdfx x4p|x5g|x5pg|x5n|x1a-2001|x3-2002|x1a-2003|x3-2003` (ISO 15930-1, -3, -4, -6, -7, -8). A file whose Info
  claims X-1a or X-3 is verified at that level. The findings have new ids (`x4.*`, `x5.*`, `x13.*`, `x1a.*`, `x3.*`);
  the old `pdfx-intent`, `trapped`, `pdfx-xmp` and `trimbox` are aliases. At X-4, `/Trapped` is judged in the XMP.
- **Files are read strictly.** A damaged file that pikepdf repaired silently now fails, with the reason; an encrypted
  file fails, even with an empty password. A damaged part leaves the checks that need it "not evaluated", which fails
  the file, and the rest are still checked.
- **Reports:** each check has a status (pass, fail, not evaluated); the JSON carries `findings`, `checks` and the PDF/X
  `level` it verified at. A timeout exits 3, a usage error 64.
- **Total ink counts each spot colour as one ink at its tint** (Ghostscript's `tiffsep`), so jobs with spots can read
  lower, or higher where a spot overprints process ink.
- In a CMYK job, an `ICCBased` space using the output intent's own profile is an `icc-profile` error (ISO 15930-7
  6.4.3.3); a different CMYK profile no longer warns.
- A form XObject without `/Resources` uses the page's resources (ISO 32000-2 7.8.3), not the enclosing form's.
- `preview` renders with `hayro` instead of Ghostscript, so pixels shift slightly on colour-managed files. `extract`
  copies JPEG, JPEG 2000 and CCITT images as stored and writes soft masks as files of their own. `crop_page`,
  `extract_pdf`, `inspect_pdf` and `preview` raise the core's `UnreadablePdfError`, never a pikepdf error.

### Added

- Standalone `proof-pdf` downloads (the Rust `verify`, no Python needed) for macOS arm64, Linux x86-64 and arm64 and
  Windows x64 on each GitHub release, signed with Sigstore: `brew install release-art/tap/proof-pdf` or
  `scoop install release-art/proof-pdf`.
- PDF/X file sets: an X-4p file is verified with its external profile and an X-5 file with its targets, found on this
  computer, never over the network (`--file-alone` to verify a file alone, `--target-versions accept|reject`).
- Config files may set `schema = 1` and `extends` another profile.

### Removed

- pikepdf and Pillow as runtime dependencies. Wheels ship per platform; installing from source needs Rust.
- `--pdfx-version` (`Profile.pdfx_version`, config `pdfx-version`): use `--pdfx`.
- The print checks `bleedbox` and `boxes`, replaced by `x4.boxes.*` and `page.media-box`.
- `preview_file`'s `gs_bin` and `timeout`, `extract_pdf`'s `gs_bin`, `GhostscriptError`, `gs_available`, `PageBoxes`,
  `page_boxes`, and `proof_pdf._internal.verapdf`. `--gs` and `--timeout` are still accepted, and ignored.

### Fixed

- A page with no MediaBox fails (`page.media-box`).
- A page that paints an image or form that is not there fails (`xobject-missing`).
- A password-protected PDF is reported as unreadable instead of crashing.
- `--allow-k-only` judges CMYK JPEG samples as a printer reads them, so an inverted Adobe CMYK JPEG no longer passes.
- An empty Flate stream reads as empty, not as damaged.

## [0.3.8] - 2026-11-06

### Added

- Book interiors: `--binding-bleed-mm` (`PageGeometry.binding_bleed_mm`, default the same as `--bleed-mm`) and `--binding left|right`
  (`PageGeometry.binding`, the bound edge of page 1; it alternates page by page) expect that bleed on the binding edge and
  `--bleed-mm` elsewhere. The `bleed` check is per side and per page parity, and `centring` follows the asymmetry; with equal
  bleed both are exactly as before. `--no-marks` uses the same per-side bleed when it has to derive the region. New fixture
  `book-interior` and sample `bleed-book-interior` (the per-page boxes come from a `shipout/before` hook).
- `--warn-tac N` (`Profile.warn_tac`, no default, must be below `--max-tac`): a `tac` warning when the peak total ink is between N
  and the limit. The error at `--max-tac` is unchanged. Sample `ink-near-limit`.
- Image resolution limits, all off until given: `--warn-dpi N` (warning below N, at or above `--min-dpi`; must exceed it),
  `--max-dpi N` (`image-dpi-max`, a warning above N), `--max-stretch-pct P` (`image-stretch`, a warning when the two axes
  differ by more than P percent, larger over smaller less one). `--min-dpi` is unchanged. The `image-dpi` message now also
  gives the placement in mm from the page's bottom-left and, when the axes differ, both values ("75 dpi (300 x 75 dpi)").
  Samples `image-too-sharp` and `image-stretched`.
- The PDF/X rules now live in their own package, `proof_pdf/_internal/pdfx/`, as a table of `Rule`s per flavour (x4 holds the
  existing page-box, `/Trapped` and identity checks, moved without changing a check id, message or severity), with
  `pdfx/COVERAGE.md` generated from the tables (`pdm run python -m proof_pdf._internal.pdfx`) and a test that it is current.
  `--pdfx-version x1a|x3|x4` (default `x4`, `Profile.pdfx_version`, config key `pdfx-version`): x1a and x3 have only `todo`
  rows, so they fail with `pdfx-coverage` instead of silently passing; no clause is recorded until it is sourced from the standard.
- `proof-pdf verify --no-marks` (`Profile.no_marks`, config key `no-marks`): the `outside-bleed` check fails anything
  painted beyond the bleed region (the BleedBox, else the TrimBox grown by `--bleed-mm`, else the TrimBox): crop and
  registration marks, slug text. Always-on `outside-media` warns of objects painted entirely beyond the MediaBox. New
  fixture `crop-marks` and samples `marks-crop`, `marks-none`.
- `proof-pdf verify --colour-mode gray` (`ColourMode.GRAY`): proof a black-and-white job. Anything painted outside the gray
  family is an error (`gray-only`), spot colours a warning, an RGB or CMYK output intent an error, and mixed gray ICC
  profiles an error (`icc-profile`). The ink checks are skipped. `--allow-k-only` (`Profile.allow_k_only`, config key
  `allow-k-only`) also accepts DeviceCMYK that uses the K plate alone, and a CMYK output intent; CMYK images are decoded to
  confirm it. Ten new gray samples; `expected.toml` gains a `gray` key (and `gray_k_only`) for every sample.

## [0.3.7] - 2026-11-06

### Added

- `spot-definition` check: the same spot ink defined with different full-tint looks (same alternate space) is an error.
- `icc-profile` check: every embedded ICC profile must be a valid profile whose header agrees with the colour space's
  `/N`. In a CMYK job a CMYK profile other than the output intent's is a warning (the RIP converts through it); in an RGB
  job (`--colour-mode rgb`) mixed RGB profiles are an error. Profiles are told apart by description and size, since the
  same profile is often embedded byte-different.
- Colour sample library, `tests/fixtures/samples`: 69 LuaLaTeX sources, their built PDFs, and `expected.toml` saying what
  `core.verify_file` must report for each in both colour modes. They cover what the standard tools write (`xcolor`
  models and options, TikZ, pgfplots, colortbl, tcolorbox, hyperref, placed figures and images, transparency, bleed, and
  real PDF/X-4 and PDF/A-2b files from `pdfx`) as well as raw cases LaTeX cannot make (ICC-tagged images, spot inks,
  inline images, stencil masks, CMYK shadings and patterns). The sources and the PDFs (`tests/fixtures/pdfs/`) are both committed and the
  tests run on the PDFs, so CI needs no LaTeX; `build.py` rebuilds them, and a test fails when a `.tex` changed without
  its PDF. The README there lists what the samples established about the tools.

### Changed

- `--allow-spot` now sees spot inks used by images, shadings and patterns, not only by `cs`/`CS` colour operators.
- K-only text and the rich-black check look at the stroke colour of stroked text as well as the fill.
- Inline images (`BI ... EI`) count in the bleed, contrast, `inspect` and image-DPI checks.

### Fixed

- A null or non-dictionary entry in `/OutputIntents` no longer crashes `verify`, `inspect` or `extract`.

## [0.3.6] - 2026-11-06

### Added

- `proof-pdf verify --colour-mode rgb` (default `cmyk`): proof an RGB job. CMYK images, fills, strokes, shadings and
  patterns, and a CMYK output intent, are errors; spot colours a warning; gray passes. The ink checks (total ink,
  overprint, rich black) are skipped, so Ghostscript is not needed. Combine with `pdfx = false` in a profile:
  `[profiles.web.verify]` with `colour-mode = "rgb"`, chosen with `--profile web`. `Profile.colour_mode` is a
  `proof_pdf.models.ColourMode` for library callers.

### Changed

- The CMYK-mode RGB check now reports RGB wherever it is painted, by fill or stroke, however the colour was set
  (`rg`/`RG`, or `cs`/`scn` with a Device or ICC RGB space). Before, only the `rg` and `RG` operators were seen, and
  colour that was set but never painted was reported too. The message now reads "vector artwork is painted in RGB".
- Both colour checks cover inline images (`BI ... EI`), stencil image masks (judged by the fill colour they paint in),
  shadings (`sh`) and patterns (shading patterns, coloured and uncoloured tiling patterns, followed into their content).

## [0.3.5] - 2026-10-29

### Added

- `proof-pdf extract` and `proof_pdf.extract.extract_pdf()`: recover assets from any PDF, for rebuilding a template from an
  archived job. Writes the images (JPEG and JPEG 2000 as stored, soft masks as `.mask.png`), the embedded font programs, ICC
  profiles, and vector artwork as one cropped PDF per piece (identical pieces deduplicated), plus `document.json`: page boxes,
  metadata and XMP, output intents, every asset with its placements (page, x, y, width, height in points), every text run
  with its font, size, colour and position, the same runs joined into `lines`, the plain rectangles and rules of the layout
  (touching collinear rules merged, a line's end points kept), and the `inspect` inventory. Vector pieces are named by page and
  order (`vector/p003-v02.pdf`).
- `proof-pdf crop` and `proof_pdf.crop.crop_page()` (public `proof_pdf.crop`): cut a rectangle of a page out as a
  one-page PDF of its own, for an illustration the extraction missed or an image model asks for. It is the page's own
  content seen through a smaller window (text stays text, vectors stay vectors, images keep their pixels), in the same
  point coordinates `document.json` gives every placement, so an asset's place can be cut out as it stands. The review
  page shows the coordinates under the mouse.
- `extract --previews` (`extract_pdf(previews=True)`): `previews/index.html`, a review page with each page rendered by
  Ghostscript and every recovered image, vector piece, text line and rule boxed on it (toggleable layers, links to the
  asset), then thumbnails of the images and vector pieces and the fonts, profiles and notes.
- `document.json` carries `notes` (what could not be done, e.g. text in fonts without `/ToUnicode`) and the font codes of
  such runs (`text[].codes`).
- `proof_pdf.layout` and `document.json["layout"]`: page layout read back from where the text sits, for rebuilding a
  template as a document class. Type styles with roles (body, heading levels, small print) and line pitch; text blocks
  (paragraphs) with alignment, first-line indent, paragraph spacing and column; the text columns, margins and content box
  per page; running headers, footers and folios; and a summary of the numbers a class takes (page size, margins, columns,
  gutter, measure, body font, size and leading, alignment, indent, paragraph skip). Inferred from geometry, so heuristic.
  Text in undecodable fonts takes part by its geometry (`lines[].text` is then `null`).
- `document.json["palette"]`: the colours in use, with the panel area and text characters each colours; boxes carry
  `fill_colour` and `stroke_colour` in the inventory's colour notation.
- XMP metadata is saved as `xmp.xml` and decoded into `metadata.xmp` (prefixed keys, lists, language alternatives and
  structures), which carries InDesign's font, plate and swatch lists and the edit history where the producer wrote them.
- The review page shows the layout summary and the text blocks (a toggleable layer).
- Text over vector artwork is drawn into the piece it overlaps, with its original font, and takes part in the grouping
  (a label touching two parts joins them; two labels never join each other), so a dimensioned drawing or a block diagram
  with its captions is one standalone PDF. The text is still recovered as text and also listed on the asset
  (`details.text`); layout marks such text as a figure label (`Block.figure`) and leaves it out of the body statistics.
  `--no-vector-text` turns it off. Short text within about a line and a half of a drawing is its label even when it does
  not touch it (pin names, package titles, dimensions), a compound path too big to be told from a background (all of a
  drawing's hairlines or arrowheads drawn as one path) is adopted by the drawing it lies in instead of being dropped, a label's reach follows its font size, and small shapes standing
  next to a label (a diameter sign drawn as a path) extend it; text in running paragraphs (a long line, or three or more
  left-aligned lines) never joins. The size cap for backgrounds applies to a shape, not to a whole drawing.
- Vector grouping: short rules and box outlines now bridge the pieces of a diagram when most of the cluster is real
  artwork (`ARTWORK_SHARE`), a cluster of mostly rules (a table) still groups only its non-plain shapes, and a group
  lying mostly inside a bigger one is folded into it. Plain lines drawn with the same pen (stroke width and colour) as
  an artwork shape in their cluster count as artwork, so a schematic that is mostly wires is one piece.
- Text in Adobe GB1, CNS1 and Korea1 CID fonts without `/ToUnicode` is read through the collection's Latin CIDs (1-95 are
  ASCII), which recovered all of one catalogue's text; other characters in such fonts stay `U+FFFD`.
- `document.json["interactive"]`: form fields (type, value, options, font and size, rect; a digital signature is
  summarised, never copied), links with their targets resolved to pages, other annotations, the outline, page labels,
  layers and attachments (saved under `attachments/`).
- Text runs carry rotation, horizontal scale, letter spacing and an invisible flag (an OCR layer); image placements
  carry their matrix.
- `document.json["spot_colours"]`: every Separation and DeviceN ink with its alternate colour at full tint, evaluated from
  the tint transform (sampled, exponential, stitching and PostScript-calculator functions), and the pages that use it.
  Spot fills are named in the palette and in text/box colours (`spot PANTONE 165 C 100%`); the palette now also counts
  the area of vector artwork painted in each colour (`artwork_area_pt2`).
- Tables (`layout.pages[].tables`): ruled grids (rules both ways, with row and column spans where a rule is missing) and
  row-ruled tables (rules between rows, columns from where the text starts), each with its edges and cells and their
  text. A candidate must hold text in enough cells, so gridlines and frames are not tables. Cell text is kept out of
  the column and body statistics (`Block.table`), and the review page has a tables layer. Tables are read from the
  rules the `vector` kind collects.
- Tagged PDFs: `document.json["structure"]` is the structure tree as data, each element with its tag as written and its
  standard role (through the `/RoleMap`), page, alt text, actual text, title, language, the producer's own layout
  attributes (text alignment, indents, spacing, line height, row and column spans), and, from the content it points at,
  its text and box. Runs carry `tag` (the paragraph-like element's role), `struct` and `artifact` (Header, Footer...
  page furniture the PDF marked as such); lines under different structure elements are not merged into one paragraph;
  a style whose lines are mostly tagged H1-H6, Title or Caption takes its role from the tag; artifact-marked headers and
  footers are running text; images and vector pieces take their figure's alt text (`details.alt`), which is the nearest
  thing a PDF has to a name for them.
- Fonts carry their descriptor facts: family, weight, flags, italic angle, bold and italic (from flags, weight, slant or
  the name), and metrics (`details.descriptor`).
- Text recovery in the paint walk (`Paint.text`, read through `/ToUnicode`; word gaps from TJ kerns are a heuristic).

## [0.3.4] - 2026-10-21

### Added

- `latexmk` in the TeX Live set of `releaseart/lualatex`, `releaseart/lualatex-python` and `releaseart/full`.

## [0.3.3] - 2026-10-21

v0.3.1 and v0.3.2 were tagged without changelog sections.

### Added

- `proof_pdf.load_profile()` (public `proof_pdf.config`): the CLI's config-file reading for library callers, returning the `Profile`,
  `exclude` globs, `exempt` map and the tool settings (`LoadedConfig`); errors are `proof_pdf.ConfigError`.
- `core.missing_tools(profile)`: which of veraPDF and Ghostscript the profile needs and cannot find.

### Fixed

- `releaseart/lualatex` and `releaseart/lualatex-python` (and so `full`) now include `curl` and `xz-utils`. Without them
  `tlmgr install` failed every download yet exited 0, so a derived image missed its packages until typeset time.
- The image build retries the TeX Live and veraPDF downloads, which fail now and then from CI runners.

## [0.3.0] - 2026-10-21

Includes everything since 0.1.0; v0.2.0 was tagged without a changelog section.

### Added

- A calibration run over the Altona Test Suite 2.0 (`bin/suites/fetch.sh`, `tests/fixtures/suites/`): the files cannot be
  redistributed, so they are fetched and checked against `expected.toml`, skipping when absent. The Ghent suite is not covered yet.
- `releaseart/lualatex-python`: Python, LuaLaTeX, Ghostscript and veraPDF without `proof-pdf`, a base for images that `pip install`
  it. `releaseart/full` is now built on it. Published with the other images.
- `--require-bleed` (opt-in, `artwork-bleed`): artwork that reaches the trim edge must run on to the bleed edge. The shared
  walk now tracks clipping (`W`/`W*`, scoped by `q`/`Q` and forms) and each `Paint` has a `visible` extent beside `bbox`.
- `--exempt GLOB=reason`: declare files out of scope. They are listed with the reason, counted separately and never fail
  (`FileReport.exempt`, `core.verify_files(..., exemptions=...)`).
- `--k-only-text` (opt-in): text painted with any ink but K is an error.
- A hint on veraPDF's "device colour used without an output intent" failures (clause 6.2.4.3).

- Proofing checks on `verify`: missing glyphs (`.notdef`, on by default), `--min-text-pt`, `--min-stroke-pt` (hairlines),
  `--safe-mm` and `--min-delta-l` (L* contrast through the output intent or `--proof-profile`, with CIEDE2000 reported
  beside it). Every threshold is opt-in with no default.
- `proof-pdf inspect`: what is in a PDF, as data (fonts and whether they are embedded, text colours and sizes, spot inks,
  images with their effective dpi, the thinnest line, contrast pairs), and `proof_pdf.inventory.inspect_pdf`.
- `proof-pdf texlog`: lint a LaTeX log for dropped characters, TeX errors, undefined references, font substitution,
  package warnings and overfull boxes.

- More print-readiness checks: white overprint (error), unembedded and Type 3 fonts (independent of PDF/A), the output
  intent's printing condition (`--output-condition`), a spot-ink allowlist (`--allow-spot`), the transparency blend space
  against the output intent, and page-set rules (`--uniform-pages`, `--pages-multiple-of`).
- A config file (`proof-pdf.toml` or `[tool.proof-pdf]`) with named profiles (`--profile`) for a printer's numbers, found from
  the working directory or named with `--config`. Command-line flags win; unknown keys are errors.

### Fixed

- An image placed at exactly the minimum resolution no longer fails on float rounding ("300 dpi, below the 300 dpi minimum").
- An ICC profile is classified by its own colour space, not just its component count: a Lab profile (three components) is no
  longer read as RGB, which gave `inspect` and the contrast check nonsense colours.
- A veraPDF failure on a file it cannot open now reads as one sentence ("... doesn't appear to be a valid PDF.") instead
  of arriving buried under the JVM's reflection warnings and veraPDF's log header.

### Changed

- The public API is now the top-level modules (`core`, `models`, `inventory`, `preview`, `texlog`, `cli`). The check modules,
  the content and paint walks, the tool wrappers and the config reader moved to `proof_pdf._internal` and are private:
  `proof_pdf.colour`, `.verapdf`, `.structure` and the rest no longer import from their old paths.
- `preview --safe` no longer defaults to 3 mm; a safe-area guide is drawn only when an inset is given.
- Overprint is judged by what is painted under it: overprinting 100% K text passes, and overprint that paints nothing is
  silent. Overprint on any other content is still flagged.
- The overprint, rich-black and K-only checks share one graphics-state walk that honours `q`/`Q` and Form XObject scope, so a
  fill set inside `q ... Q` no longer leaks onto later text.
- The library API is async: `verify_file`, `verify_files`, `verapdf.run`, `colour.check_tac` and `preview.preview_file` are
  coroutines. veraPDF and Ghostscript run as asyncio subprocesses, killed on timeout or cancellation, and the PDF checks run in
  worker threads.
- `proof-pdf verify` checks several files at once; `--jobs/-j` sets how many.

## [0.1.0] - 2026-10-21

First release.

### Added

- `proof-pdf verify` and `proof-pdf preview`: PDF/A (veraPDF), PDF/X-4 structure, page geometry,
  total ink, RGB, image resolution and rich-black checks.
- `releaseart/lualatex` and `releaseart/full` Docker images.
- `--exclude` globs for directory arguments, and `--trim-mm` to switch the geometry check on. There is no
  built-in page size.
- Weekly Docker image builds, with `:latest`, `:tl2025` and a `:<version>` tag per release. Each image records its
  commit, and `proof-pdf --version` shows it.

[Unreleased]: https://github.com/release-art/proof-pdf/compare/v0.9.0...HEAD
[0.9.0]: https://github.com/release-art/proof-pdf/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/release-art/proof-pdf/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/release-art/proof-pdf/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/release-art/proof-pdf/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/release-art/proof-pdf/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/release-art/proof-pdf/compare/v0.3.8...v0.4.0
[0.3.8]: https://github.com/release-art/proof-pdf/compare/v0.3.7...v0.3.8
[0.3.7]: https://github.com/release-art/proof-pdf/compare/v0.3.6...v0.3.7
[0.3.6]: https://github.com/release-art/proof-pdf/compare/v0.3.5...v0.3.6
[0.3.5]: https://github.com/release-art/proof-pdf/compare/v0.3.4...v0.3.5
[0.3.4]: https://github.com/release-art/proof-pdf/compare/v0.3.3...v0.3.4
[0.3.3]: https://github.com/release-art/proof-pdf/compare/v0.3.2...v0.3.3
[0.3.0]: https://github.com/release-art/proof-pdf/compare/v0.1.0...v0.3.0
[0.1.0]: https://github.com/release-art/proof-pdf/releases/tag/v0.1.0
