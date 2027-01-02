# `dieline`: take cut and crease lines out of a PDF

Takes a PDF whose cut and crease lines are drawn in spot inks of their own. Writes the file without them for the press, and the lines
alone for the cutter.

```zsh
proof-pdf dieline box.pdf --ink 'example:crease' --ink 'example:cut' \
  --print print.pdf --lines crease.pdf --lines cut.pdf --dxf cutter.dxf
```

Only the files you name are written.

| Option | What it does |
|---|---|
| `--ink NAME` | An ink the lines are in, by its exact name. Repeat it: the order given is the order they are drawn in, so creases go first |
| `--print PDF` | The file without those inks. Images, fonts and everything else are copied as they are, and nothing is converted |
| `--lines PDF` | The lines alone, curves and all, on pages of the same size. Give it once for all inks, or once for each `--ink` |
| `--dxf DXF` | The lines as DXF, a layer for each ink. Once for all inks, or once for each. `{page}` in the name stands for the page number, which is needed when there are lines on more than one page |
| `--pen N` | The pen of each `--ink`, 1 to 255, in the same order. 1, 2, 3 and so on without it |
| `--scale FACTOR` | The size of the DXF beside that of the PDF: 10 for artwork at 1:10 |
| `--tolerance-mm MM` | How far a DXF's straight pieces may be off the curve they stand for, after scaling. 0.001 without it |
| `--json` | The report as data, with each DXF's page size, finished size, scale and layers |

## The DXF

It is release 12 (`AC1009`), which every reader knows:

- **Units** are millimetres. Release 12 has no field for that, so a comment in the file says it; tell your software if it asks.
- **The origin** is the bottom-left corner of the page's `MediaBox`, as the page is seen: after `/Rotate`, with x to the right and y
  up. Neither the trim nor the crop box moves it.
- **To move the origin**, subtract: `--json` gives the finished size in the same numbers (`trim`: left, bottom, right, top).
  `$LIMMIN` is always 0, 0 and `$LIMMAX` the page's width and height. All of these are after `--scale`.
- **Each outline is one `POLYLINE`** of straight pieces, with flag 70 set to 1 when it is closed. Its first point is not repeated at the end.
- **Each ink is a layer**, in the order of `--ink`, and its pen is the layer's colour number. The layer has the ink's name with
  everything but letters, digits, `$`, `-` and `_` made `_`, cut to 31 characters: `example:cut` is `example_cut`. Two inks that
  would share a layer are refused.
- Coordinates have six decimals, and the same file and options always give the same bytes.

## What is refused

**Everything painted in the inks you name is in the lines and the DXF, or nothing is written.** The report says what is in the way, and
where:

- a fill, text, a raster image, a shading or a pattern in one of the inks;
- a colour mixed of one of the inks and others;
- a line that does not show in full: a tint of 0%, or cut off by a clip;
- an ink that the file does not have;
- one of the inks in an annotation, a soft mask, or a form that no page draws;
- forms nested too deep to follow.

## Good to know

- An area filled in another ink and outlined in one of these keeps its fill and loses only the line.
- Empty paths and single points are passed over, and the report counts them. Invisible text paints nothing, so it is passed over too.
- Dashed lines are solid in the DXF, and the report says how many there are.
- Lines on a hidden layer are taken like any others.
- What a program keeps of its own in the file (Illustrator's private data, a prepress system's list of inks) is copied unread. It does
  not print, but the lines may still be there if you open the print file in that program.
- How unclear cases are read is in [interpretations.md](interpretations.md#commands-other-than-verify).
