# `inspect`, `preview` and `texlog`: look at a job

These report and draw; they do not judge a PDF. They need the [Python package](../README.md#install).

## `inspect`: what is in a PDF

```zsh
proof-pdf inspect card.pdf
proof-pdf inspect card.pdf --json         # the same as data, for other tools
```

Lists the fonts (embedded or not, and any `.notdef` glyphs), text colours and sizes, spot inks, images, and the contrast of text with its
background. `--proof-profile FILE` gives the ICC profile to measure contrast through, and `--no-contrast` leaves it out.

## `preview`: pages as pictures

```zsh
proof-pdf preview card.pdf --dpi 150 --safe 3
```

Writes a PNG of each page to a `preview/` folder beside the PDF, or to `--out DIR`. Guides show the trim and
bleed from the PDF's own boxes, so you can see what a size or bleed error is about. `--safe MM` draws the safe area too, and
`--no-guides` leaves them all out.

## `texlog`: check a LaTeX log

```zsh
proof-pdf texlog build/card.log
```

Some faults never reach the PDF. pdfTeX drops a character that the font lacks, and an undefined reference only prints as `??`. (LuaTeX
typesets `.notdef` for a missing character, which `verify` finds.)

| In the log | Counts as |
|---|---|
| Missing characters, TeX errors, undefined references | Error |
| Substituted fonts, package warnings, a pending rerun, overfull boxes | Warning |
| An overfull box wider than `--max-overfull-pt N` | Error |
