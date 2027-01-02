# `extract` and `crop`: recover artwork from a PDF

For when a customer's old PDF is all that is left of a job, and you want its logo, pictograms and photos back. Mind who owns the
artwork you recover. Both commands need the [Python package](../README.md#install).

## `extract`

```zsh
proof-pdf extract old/brochure.pdf              # into old/brochure/
proof-pdf extract old/brochure.pdf --previews   # and a page to review it by eye
```

| Written | What it holds |
|---|---|
| `images/`, `fonts/`, `icc/` | Every image, font and ICC profile |
| `vector/` | One cropped PDF for each piece of artwork, ready for `\includegraphics` |
| `document.json` | Where everything is, all text, and [what the page layout was](#documentjson) |
| `xmp.xml` | The XMP metadata, when there is any |
| `previews/index.html` | With `--previews`: each page with every asset boxed and linked to its thumbnail |

| Option | What it does |
|---|---|
| `--out DIR` | Where to write. Each PDF gets a folder of its name inside |
| `--kind KIND` | Only `images`, `fonts`, `icc` or `vector`. Repeatable. Tables need `vector` |
| `--gap-pt 1` | Shapes closer than this are one piece of artwork |
| `--max-fraction 0.25` | Shapes covering more of the page than this are taken for backgrounds and left out |
| `--preview-dpi 100` | The resolution of the pages in the review |
| `--no-vector-text` | Leaves out the text lying on a piece of artwork, such as dimensions and labels |

Artwork has no names in a PDF, so pieces are found by grouping shapes that touch. Clips are not applied.

### `document.json`

Positions are in points from the page's bottom-left corner.

| Key | What it holds |
|---|---|
| `pages`, `assets` | The page boxes, and every asset with its placements. Fonts have their weight, flags and metrics |
| `text`, `lines` | Every run of text with font, size, colour and position, and the runs joined into lines |
| `boxes` | The plain rectangles and rules of the layout |
| `layout` | The text styles and what each is for, paragraphs, columns, margins, running headers and folios, and tables |
| `layout.summary` | The numbers a document class takes: page size, margins, columns, gutter, measure, body font, size and leading |
| `structure` | For a tagged PDF, what its producer said each piece is: headings, paragraphs, table cells, alt text |
| `palette`, `spot_colours` | The colours, and each ink with what it stands in for on screen |
| `metadata.xmp` | The XMP packet, decoded. InDesign lists its fonts, plates and swatches there |
| `interactive` | Form fields, links, the outline, page labels, layers and attachments |
| `notes` | What could not be recovered |

How far to trust it:

- **`layout` is inferred from where the text sits.** Check it against the page. Flowing text reads well, datasheets full of tables poorly.
- **`structure` is better evidence** where the file is tagged, and `layout` uses it for headings and paragraphs. Where
  `structure.tagged` is false, there is only the geometry. Alt text is copied to the figure's asset as `details.alt`.
- **Tables are read from their rules** (`layout.pages[].tables`). One made of white space alone is not found.
- **Text in a font without a `/ToUnicode` map cannot be read.** `notes` says so, and the font codes are kept.
- **A spot colour is given as its tint transform has it at full tint**: often Lab for a PANTONE, CMYK for a die line. What the ink really is
  only the printer's ink book says.
- **Text on a piece of artwork** is drawn into the piece, listed in its `details.text`, and recovered as text too.
- **A digital signature** is described by who, when and how, never copied.

## `crop`

For what `extract` missed. It cuts a rectangle out of a page as a one-page PDF, just as the page shows it: text stays text, vectors stay
vectors, and images keep their pixels.

```zsh
proof-pdf crop old/brochure.pdf --page 14 --box 64,300,556,607 --pad-pt 2 --out figure-14.pdf
```

`--box` is `X0,Y0,X1,Y1` in points from the page's bottom-left corner. Take the numbers from:

- the page that `extract --previews` makes, which shows them under the mouse;
- a placement in `document.json`: `x`, `y`, `x + width`, `y + height`;
- a pixel in a preview PNG: `x = media_x0 + px / dpi * 72`, `y = media_y1 - py / dpi * 72`.

The piece still holds the page's content outside the rectangle, which viewers do not show. Rasterise it if that matters.
