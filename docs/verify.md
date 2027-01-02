# `verify`: check a print PDF

```zsh
proof-pdf verify job/ --trim-mm 105x148 --bleed-mm 3
```

`verify` never changes a file. It checks each PDF and reports what is wrong, and where. This page covers what it checks and the
options that control it. `proof-pdf verify --help` has every option, and [rust/CHECKS.md](../rust/CHECKS.md) every check by id.

- [What runs by default](#what-runs-by-default)
- [Files, results and exit codes](#files-results-and-exit-codes)
- [PDF/X and PDF/A](#pdfx-and-pdfa)
- [Size, bleed and marks](#size-bleed-and-marks)
- [Colour and ink](#colour-and-ink)
- [Images](#images)
- [Text and lines](#text-and-lines)
- [Page set](#page-set)

## What runs by default

| Runs | Turn off with |
|---|---|
| PDF/X-4, or the PDF/X-1a or X-3 level the file claims | `--no-pdfx` |
| Overprint, stray RGB, rich-black small text, blend spaces, spot ink definitions, ICC profiles, image resolution | `--no-colour` |
| Missing glyphs | `--no-missing-glyphs` |
| Fonts that are not embedded, and Type 3 fonts | `--no-fonts` |
| Damage in the file, hidden and missing objects | Always on |

| Runs when asked | With |
|---|---|
| PDF/A | `--pdfa` |
| Finished size, bleed and centring | `--trim-mm WxH` |
| Total ink, measured by Ghostscript | `--tac` |
| House rules, such as a smallest text size or allowed spot inks | The options below |

A house rule has **no default**, because a size floor or a safe margin is your printer's to say. Keep a printer's numbers in a
[config file](configuration.md) instead of repeating the options.

## Files, results and exit codes

Arguments are files or directories. A directory stands for every PDF beneath it.

| Option | What it does |
|---|---|
| `--exclude GLOB` | Leaves matching files out silently. Relative to the directory given |
| `--exempt GLOB=reason` | Does not check matching files, but lists them with the reason. Matches at any directory level (`res/**`, `*_preview.pdf`) |
| `-j N` | Checks N files at once. Up to 4 by default |
| `--json` | Machine-readable findings, for CI |
| `--quiet` | Prints nothing: use the exit code |
| `--timeout 900` | How long an external tool may take, in seconds |
| `--file-alone` | Does not look beside a PDF for files it refers to, such as an external profile. Checks that need them are not evaluated |

| Exit code | Meaning |
|---|---|
| 0 | Every file passed. Warnings do not fail a file |
| 1 | A file has errors |
| 2 | A file could not be read |
| 64 | The command line or config file is wrong |

**A check whose tool is missing fails; it is never skipped.** A file that cannot be confirmed must not read as OK.

## PDF/X and PDF/A

`--pdfx LEVEL` picks the PDF/X level:

| Level | Standard |
|---|---|
| `x4` (default), `x4p` | ISO 15930-7 |
| `x5g`, `x5pg`, `x5n` | ISO 15930-8 |
| `x1a-2001`, `x3-2002` | ISO 15930-1, -3 |
| `x1a-2003`, `x3-2003` | ISO 15930-4, -6 |

Every requirement that can be judged from a file is checked. [CHECKS.md](../rust/CHECKS.md) says how many that is for each level, and
which cannot be. Where a standard is unclear, [interpretations.md](interpretations.md) says how it is read. At PDF/X-5,
`--target-versions accept` or `reject` says what to do when a referenced file is another version of the one named.

`--pdfa` checks PDF/A as well, at `--flavour 2b` or any of the other ten (`1a`, `1b`, `2a`, `2u`, `3a`, `3b`, `3u`, `4`, `4e`, `4f`).
The rules are [veraPDF](https://verapdf.org)'s, built in, and fail the same files; `--verapdf PATH` runs your own veraPDF instead. A
failure for device colour without an output intent comes with a hint on what to add. For PDF/A alone:

```zsh
proof-pdf verify report.pdf --no-pdfx --pdfa --flavour 2b
```

## Size, bleed and marks

| Option | What it does |
|---|---|
| `--trim-mm 105x148` | The finished size. Turns on the checks of trim, bleed and centring |
| `--bleed-mm 3` | The bleed on each side. 3 by default |
| `--tolerance-mm 0.25` | How far a size may be off |
| `--binding-bleed-mm 0` | The bleed on the binding edge. Book interiors usually have none there |
| `--binding left` | The bound edge of page 1, `left` or `right`. It alternates page by page |
| `--require-bleed` | Artwork that reaches the trim must run on to the bleed edge |
| `--no-marks` | Nothing may be painted beyond the bleed: crop marks, registration marks, slug text |
| `--safe-mm N` | Text must stay N mm inside the trim. Only a warning in a font without widths, where its extent is an estimate |

An object painted wholly off the page is always a warning (`outside-media`), and an image or form that is named but missing always
an error (`xobject-missing`).

<details>
<summary><b>How <code>--require-bleed</code> judges</b></summary>

It catches the white sliver that shows after cutting.

- It looks at each side of a page that has a bleed zone: a BleedBox, else a MediaBox, larger than the TrimBox.
- A filled path, image or shading that reaches the trim edge must run to the bleed edge, within half a point. White fills count.
  Text, strokes and objects inset from the trim do not.
- An object that stops short is excused where other artwork covers the bleed beside it, whatever the paint order. A panel at the trim
  over a full-bleed background passes.
- Clips are followed: art clipped back to the trim fails.

Its limits: transparency and soft masks count as opaque, a clip that is not a rectangle counts as its bounding box, and a form's own
`/BBox` is not applied. Pages without a TrimBox or bleed zone are skipped, and rotated pages get a warning that they were not checked.

</details>

<details>
<summary><b>How <code>--no-marks</code> judges</b></summary>

The region is the BleedBox; else the TrimBox grown by `--bleed-mm`, when `--trim-mm` is given; else the TrimBox, and a note says which.
What counts is what shows after clipping, so artwork in the bleed zone is fine. A text run's extent is its font box. Pages without a
TrimBox are skipped, and rotated pages reported as not checked.

</details>

## Colour and ink

| Option | What it does |
|---|---|
| `--colour-mode cmyk` | What the job is made for: `cmyk` (default), `rgb` or `gray`, [below](#rgb-and-gray-jobs) |
| `--strict-cmyk` | RGB vector artwork is an error, not a warning. RGB images are errors either way |
| `--tac` | Measures total ink. Needs Ghostscript (`--gs`) |
| `--max-tac 300` | With `--tac`: the most ink allowed at any pixel, in percent |
| `--warn-tac N` | With `--tac`: warns above N, which is below `--max-tac` |
| `--allow-spot NAME` | Only the spot inks named are allowed. Repeatable; names match exactly, and `All` (registration) must be named too |
| `--output-condition FOGRA51` | The output intent must name this printing condition, in its identifier or its profile's description |
| `--k-only-text` | Text must be in black ink alone |
| `--small-text-pt 12` | Text below this size is warned about when it is in rich black |
| `--min-delta-l N` | Text and its background must differ by N in L*, [below](#contrast) |

- **Total ink** is the peak on Ghostscript's separations, one plate for each ink, so a spot colour counts once, at its tint.
- **Overprint** is fine on text in 100% K and flagged on anything else. **White that overprints is an error**: it adds no ink, so it
  vanishes on press.
- **Transparency** must blend in the colour space of the output intent. Another one is an error, an undeclared one a warning.
- **A spot ink** defined in two ways in one space is an error.
- **An ICC profile** that is invalid, or disagrees with its colour space, is an error. So is a mix of RGB profiles in an RGB job, or in
  a CMYK job an `ICCBased` colour with the output intent's own profile, which PDF/X-4 forbids (ISO 15930-7, 6.4.3.3).

### RGB and gray jobs

**`--colour-mode rgb`**, for a screen job: CMYK in artwork or the output intent is an error, and spot colours a warning. Ink, overprint
and rich black are not checked. Combine it with `--no-pdfx`.

**`--colour-mode gray`**, for a black-and-white interior: anything painted outside DeviceGray, CalGray and gray ICC is an error,
as are an RGB or CMYK output intent and a second gray profile. Spot colours are a warning. Ink is not measured, as black alone cannot
exceed 100%.

With `--allow-k-only`, a gray job may also use DeviceCMYK where C, M and Y are all zero, and have a CMYK output intent. CMYK images are
decoded to check their pixels, which takes time. Never accepted as black alone: a CMYK image that cannot be decoded, inline CMYK
images, CMYK shadings and patterns, and ICC-based or indexed CMYK.

### Contrast

`--min-delta-l` is deliberately **not WCAG**, which is a screen model. Colours are converted to L\*a\*b\* through the PDF's output
intent or `--proof-profile FILE`, with the page's white as paper, and the difference in L\* is reported with CIEDE2000 beside it.

- The background is the last filled shape painted under the text, else the paper.
- Text over an image or shading is reported as *not measured*, never as a pass.
- Clipping and transparency are not modelled.
- CMYK needs a CMYK profile to be measured through. Without one the check says so and fails.

## Images

Resolution is the effective one, as placed. Each message gives the worst placement, in mm from the page's bottom-left corner.

| Option | What it does |
|---|---|
| `--min-dpi 300` | Lower resolution is an error |
| `--warn-dpi N` | Lower resolution, down to `--min-dpi`, is a warning |
| `--max-dpi N` | Higher resolution is a warning: it only makes the file larger |
| `--max-stretch-pct P` | An image stretched unevenly by more than P percent is a warning |

## Text and lines

| Option | What it does |
|---|---|
| `--min-text-pt N` | The smallest text allowed, in points, after all scaling |
| `--min-stroke-pt N` | The thinnest line allowed, in points. A line of zero width is the thinnest the device can draw |

By default, a character shown with the `.notdef` glyph, which prints as a box or nothing, is an error. So is text in a font that is
not embedded. A Type 3 font is a warning.

## Page set

| Option | What it does |
|---|---|
| `--uniform-pages` | Every page must have the first page's finished size. A rotated page is a warning |
| `--pages-multiple-of 4` | The page count must be a multiple of this, for booklets |
