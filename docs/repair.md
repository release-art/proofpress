# `repair`: make a PDF valid PDF/A or PDF/X

```zsh
proof-pdf repair report.pdf -o report-a.pdf                                     # PDF/A-2b
proof-pdf repair job.pdf -o job-x4.pdf --pdfx x4 \
  --cmyk-profile ISOcoated_v2_eci.icc --output-condition FOGRA39                # and PDF/X-4, for print
proof-pdf repair job.pdf -o job-x1a.pdf --pdfx x1a-2001 --to-cmyk --max-ink 240 \
  --cmyk-profile ISOcoated_v2_eci.icc --output-condition FOGRA39                # PDF/X-1a, all in CMYK
```

`proof-pdf repair FILE -o OUTPUT` writes a valid PDF/A-2b (`--flavour 3b` for PDF/A-3b) and lists every change with the clause of
ISO 19005-2 that asks for it, or writes nothing and says why. `FILE` is never written over, and nothing leaves that does not pass
`verify --pdfa`.

## To PDF/A

| Mended | How |
|---|---|
| Structure and metadata | Written anew as PDF 1.7, labelled PDF/A; the title, author and dates are carried over into XMP |
| Colour | An sRGB or CMYK output intent, or a default colour space; wrong ICC profiles are left out |
| Fonts in the file | Missing glyphs and wrong widths are put right in the font program, so no text moves |
| Fonts not in the file | Arial, Helvetica, Times, Courier, Symbol and Zapf Dingbats get a stand-in of the same widths. **Any other is refused by name**, unless you give it with `--font FILE`, or a folder that has it with `--font-dir DIR` |
| Scripts, forbidden actions, XFA, hidden annotations, signatures | Removed. A changed file cannot keep a valid signature |
| Damaged files | The objects are found by reading the whole file. What cannot be read is refused, not dropped |
| Encrypted files | Opened if they need no password |

- **It says what looks different.** Every page is rendered before and after, and pages that changed are listed with how much of them did.
  Look at those: a stand-in font has other letter shapes, and what was for the screen only may now show.
- CMYK that says nothing about its press is taken as CGATS TR 001 (SWOP); give your own profile with `--cmyk-profile FILE`.
- Attached files that are not PDF/A themselves are refused at 2b. PDF/A-3b allows them.
- `--json` gives the changes, the comparison and the reasons. It exits 0 for a file written, 1 for a refusal and 2 for a file that
  cannot be read.
- Without `--pdfx` it aims at PDF/A only: a PDF/X file is made PDF/A, not kept to PDF/X.

## For print: PDF/X

`--pdfx x4` makes the file valid PDF/X-4 as well as PDF/A, and lists those changes with the clause of ISO 15930-7. What a
printer has to know is taken from the file or from you, never guessed:

| | Taken from | Without it |
|---|---|---|
| Printing condition | The file's output intent, else `--cmyk-profile FILE` with `--output-condition FOGRA39` | Refused. So is an option that contradicts the file |
| Finished size | The page's `TrimBox` or `ArtBox`, else `--trim-mm 105x148`, centred on the page | The page is taken to be cut at its edges, and the report says so |
| Trapping | The file | Labelled as not trapped, and the report says so |

- **CMYK values, spot colours and overprint stay as they are.** CMYK in the printing condition's own profile becomes `DeviceCMYK`, which
  is how PDF/X-4 has it. RGB stays RGB, with a profile: the printer converts it.
- **Annotations and form fields that print become part of the page.** Links, what is set not to print, and all actions are removed;
  bookmarks stay.
- **Layers are fixed as they would print.** One that shows on screen only is off.
- Bleed is not added unless you ask for it. PDF/X-4 does not need it, so check it with `verify --bleed-mm 3`.
- The PDF/X-4 checks that judge the result are proof-pdf's own; veraPDF confirms the PDF/A half only. Given a printing condition where
  a file has none, it made 40,677 of our 44,608 test PDFs PDF/X-4 ([what that shows, and what not](benchmarks.md#for-print-with---pdfx-x4)).

## What printers ask for beyond that

Each of these changes how a job prints, so each has an option of its own. Without them `repair` leaves the
colours and the look alone. All of them need `--pdfx`, and text and drawings stay vectors:

| Option | What it does |
|---|---|
| `--to-cmyk` | Puts every colour in the CMYK of the printing condition: RGB, Lab and spot colours. Black and grey text and lines go to black ink alone, and CMYK that is there keeps its values. A page whose transparency blends in RGB, and would look clearly different in CMYK, has it taken out, as at the older levels |
| `--to-gray` | Prints everything in black ink alone |
| `--max-ink 240` | With `--to-cmyk`: brings colours over this total down, by more black and less of the others. Ghostscript (`--gs`) then measures the result, and the report says where there is still more, such as under overprint |
| `--pdfx x1a-2001`, `x3-2002` | The older levels, which have no transparency. What it shows on is painted in the colours that come out, and only where that cannot be it becomes a picture, at `--flatten-dpi` (300). X-1a needs `--to-cmyk` or `--to-gray`; X-3 keeps RGB, but needs one of them to take transparency out |
| `--add-bleed 3` | Adds the bleed a page lacks, by mirroring what is at its edge |
| `--knock-out-white` | White that is set to overprint, and would vanish on the press, is printed as white |
| `--min-stroke-pt 0.25` | Makes thinner lines this wide |
| `--max-dpi 600` | Brings images placed above this resolution down to it |
| `--remove-marks` | Cuts pages to their bleed, or to the finished size without one, and printer's marks with that |

- The report lists the pages that look different, as always. Bleed and lines cannot be judged by numbers: look at those pages.
- [`self-publishing.toml`](self-publishing.toml) has settings for IngramSpark and Amazon KDP: what to `verify`, and the
  `repair` command that gets a file there.

## How well it does

Of the 44,608 PDFs of our test base it made 40,967 valid and refused 3,017 with the reason, and veraPDF passes every
file it wrote. The details, and the figures beside those of another converter, are in [benchmarks.md](benchmarks.md#repair).
