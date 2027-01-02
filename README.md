# proof-pdf

[![CI](https://github.com/release-art/proof-pdf/actions/workflows/ci.yml/badge.svg)](https://github.com/release-art/proof-pdf/actions/workflows/ci.yml)
[![PyPI](https://img.shields.io/pypi/v/proof-pdf?logo=python&color=41bb13)](https://pypi.org/project/proof-pdf)
[![License: Apache 2.0](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](https://github.com/release-art/proof-pdf/blob/main/LICENSE)

Checks PDFs before they go to print, and mends those that are not ready. It tests a file against PDF/X, PDF/A and your printer's own
rules, and says what is wrong and where. It is a command, a Python library and Docker images, extracted from a print-on-demand pipeline.

```zsh
pip install proof-pdf
proof-pdf verify card.pdf --trim-mm 105x148 --bleed-mm 3
```

## What it does

| Command | What it does |
|---|---|
| [`verify`][verify] | Checks PDFs: PDF/X, PDF/A, size and bleed, ink, colour, images, fonts and text |
| [`repair`][repair] | Writes a valid PDF/A, or PDF/X for print, and lists every change. Or says why it cannot |
| [`dieline`][dieline] | Takes cut and crease lines out of a PDF: artwork for the press, lines as PDF and DXF for the cutter |
| [`inspect`][inspect] | Lists the fonts, colours, inks and images in a PDF |
| [`preview`][preview] | Draws each page as a picture, with trim and bleed guides |
| [`extract`][extract], [`crop`][crop] | Recover images, fonts, artwork and text from an old PDF |
| [`texlog`][texlog] | Finds the errors in a LaTeX log that the PDF does not show |

## Install

| With | For | Commands |
|---|---|---|
| `pip install proof-pdf` | Python 3.11 and later | All |
| `brew install release-art/tap/proof-pdf` | macOS, Linux | `verify`, `repair`, `dieline` |
| `scoop install release-art/proof-pdf`, after the line below | Windows | `verify`, `repair`, `dieline` |
| [A download](https://github.com/release-art/proof-pdf/releases), signed with Sigstore | macOS arm64, Linux x86-64 and arm64, Windows x64 | `verify`, `repair`, `dieline` |
| [Docker][docker]: `releaseart/full` | Linux x86-64 and arm64 | All, with TeX Live and Ghostscript |

```powershell
scoop bucket add release-art https://github.com/release-art/scoop-bucket
```

Measuring total ink (`--tac`, `--max-ink`) needs [Ghostscript](https://ghostscript.com) on your `PATH`. Nothing else does, and there is no
Java. There are wheels for the platforms of the downloads; elsewhere pip builds the Rust core, which needs `rustup`.

## Examples

Check a whole job, and leave one file out with a reason:

```zsh
proof-pdf verify job/ --trim-mm 105x148 --bleed-mm 3 --exempt 'manual.pdf=never printed'
```

Check a report for PDF/A alone:

```zsh
proof-pdf verify report.pdf --no-pdfx --pdfa
```

Make a file PDF/X-4 for a printing condition:

```zsh
proof-pdf repair job.pdf -o job-x4.pdf --pdfx x4 --cmyk-profile ISOcoated_v2_eci.icc --output-condition FOGRA39
```

Split a box into artwork and cutting lines:

```zsh
proof-pdf dieline box.pdf --ink Crease --ink CutContour --print print.pdf --dxf cutter.dxf
```

`verify` exits with 0 when every file passes and 1 when one has errors, and `--json` gives the findings as data, so it fits in CI.
Keep a printer's numbers in a [`proof-pdf.toml`][configuration] beside the job instead of repeating them.

## How far to trust it

- **PDF/A** follows the published rules of [veraPDF](https://verapdf.org). On 43,913 PDFs from the wild and 2,487 from public test
  suites, both gave the same verdict on every file. That shows they match, not that proof-pdf is a second opinion.
- **PDF/X** covers X-1a, X-3, X-4 and X-5, with [every requirement][checks] that can be judged from a file.
- **A check that cannot run fails.** It is never skipped silently.
- **`repair` changes nothing silently.** It compares every page before and after, and refuses what it cannot do faithfully.

The figures, their limits and how to repeat them are in the [benchmarks][benchmarks].

## More

- [All documentation][docs], with the [Python library][python] and [Docker images][docker]
- [Every check][checks], with the clauses it comes from
- [Changelog](https://github.com/release-art/proof-pdf/blob/main/CHANGELOG.md)
- [Contributing](https://github.com/release-art/proof-pdf/blob/main/CONTRIBUTING.md): how to build, test and release

## Licence

Apache-2.0. Third-party terms, including Ghostscript (AGPL-3.0) and veraPDF, are in
[NOTICE](https://github.com/release-art/proof-pdf/blob/main/NOTICE).

[verify]: https://github.com/release-art/proof-pdf/blob/main/docs/verify.md
[repair]: https://github.com/release-art/proof-pdf/blob/main/docs/repair.md
[dieline]: https://github.com/release-art/proof-pdf/blob/main/docs/dieline.md
[inspect]: https://github.com/release-art/proof-pdf/blob/main/docs/inspect.md#inspect-what-is-in-a-pdf
[preview]: https://github.com/release-art/proof-pdf/blob/main/docs/inspect.md#preview-pages-as-pictures
[texlog]: https://github.com/release-art/proof-pdf/blob/main/docs/inspect.md#texlog-check-a-latex-log
[extract]: https://github.com/release-art/proof-pdf/blob/main/docs/extract.md
[crop]: https://github.com/release-art/proof-pdf/blob/main/docs/extract.md#crop
[configuration]: https://github.com/release-art/proof-pdf/blob/main/docs/configuration.md
[python]: https://github.com/release-art/proof-pdf/blob/main/docs/python.md
[docker]: https://github.com/release-art/proof-pdf/blob/main/docs/docker.md
[benchmarks]: https://github.com/release-art/proof-pdf/blob/main/docs/benchmarks.md
[checks]: https://github.com/release-art/proof-pdf/blob/main/rust/CHECKS.md
[docs]: https://github.com/release-art/proof-pdf/blob/main/docs/README.md
