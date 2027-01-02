# Benchmarks

What proof-pdf is tested on, how its PDF/A verdicts compare with those of veraPDF and Apache PDFBox Preflight, and how many files
`repair` can mend. Measured on 28 December 2026, unless a section says otherwise: the code of 0.6.0 against veraPDF 1.30.4, on an
Apple M4 Pro.

## PDF/A: the public test suites

Each file in these suites was made to pass or fail PDF/A, and its author says which. A tool is right when it gives that verdict.

| Suite | Files | Must fail | Must pass | proof-pdf right | veraPDF right |
|---|---|---|---|---|---|
| [veraPDF corpus](https://github.com/veraPDF/veraPDF-corpus) (`bb75f4f`), its own PDF/A files | 2,165 | 1,333 | 832 | 2,165 | 2,165 |
| [Isartor](https://pdfa.org/resource/isartor-test-suite/) (PDF/A-1b) | 204 | 204 | 0 | 204 | 204 |
| PDF Association TWG files, from the veraPDF corpus | 85 | 40 | 45 | 85 | 85 |
| BFO PDF/A-2 suite | 33 | 24 | 9 | 33 | 33 |
| **Total** | **2,487** | **1,601** | **886** | **2,487** | **2,487** |

- On 2,480 of the files both also name exactly the same failed rules. The other seven are encrypted or have a broken
  cross-reference table: proof-pdf refuses those, which fails them without a list of rules.
- **Read the equal scores with care.** proof-pdf uses veraPDF's published rules and was developed against these files, and most
  of them are veraPDF's own. The table shows that it does what veraPDF does, not that either is right about every PDF.
- Each file is held to the flavour its name gives, and to level B where it gives only the part (TWG and BFO).
- Left out of the veraPDF corpus: its PDF/UA and ISO 32000 files, which are not about PDF/A; ten files whose verdict its authors have not
  settled; and its copy of Isartor, counted once.

### With PDFBox Preflight, at PDF/A-1b

[Apache PDFBox](https://pdfbox.apache.org) Preflight 3.0.8 judges PDF/A-1b only, so this is the 806 files above that are for it:

| Suite | Files | proof-pdf right | veraPDF right | Preflight right |
|---|---|---|---|---|
| veraPDF corpus, must fail | 306 | 306 | 306 | 279 |
| veraPDF corpus, must pass | 263 | 263 | 263 | 80 |
| Isartor, must fail | 204 | 204 | 204 | 204 |
| TWG, must fail | 17 | 17 | 17 | 13 |
| TWG, must pass | 16 | 16 | 16 | 14 |
| **Total** | **806** | **806** | **806** | **590** |

- **One rule explains most of the gap.** 165 of the 185 files Preflight fails wrongly end a stream's data with a lone carriage
  return, which PDF counts as an end of line and Preflight does not accept. Without that rule it would be right on 755.
- It passes 31 files that must fail.

## PDF/A: PDFs from the wild

Test suites are small and tidy, so proof-pdf and veraPDF also ran over our whole test base at PDF/A-2b: 44,608 distinct PDFs (11 GB).

| Outcome | Files |
|---|---|
| Both pass | 519 |
| Both fail, for the same rules | 42,402 |
| Both fail; proof-pdf refuses the file (912 encrypted, 75 damaged) and lists no rules | 987 |
| Both fail, for different rules | 5 |
| veraPDF gives no verdict; proof-pdf fails them all | 695 |

**On all 43,913 files veraPDF judges, the verdict is the same.** The five that differ in rules are explained under "Where we
knowingly differ from veraPDF" in [`interpretations.md`](interpretations.md). So few pass because few PDFs
in the wild are PDF/A.

## Repair

`proof-pdf repair` ran over the same 44,608 PDFs on 30 December 2026, with the code of 0.8.0, and veraPDF judged every file it
repaired. The first column is the web PDFs of the
[benchmark of Kura](https://github.com/alam00000/bentopdf-kura), an open-source PDF/A converter, byte for byte the same files.

| At PDF/A-2b | Kura's set | The rest | All |
|---|---|---|---|
| Files | 29,708 | 14,900 | 44,608 |
| Repaired | 27,850 | 13,117 | 40,967 |
| Valid already | 37 | 482 | 519 |
| Refused, with the reason | 1,768 | 1,249 | 3,017 |
| Unreadable | 53 | 52 | 105 |
| **Written, and failed by veraPDF** | **0** | **0** | **0** |

What it refuses, over all files:

| Reason | Files |
|---|---|
| A font that is not in the file and has no stand-in, or an embedded one that cannot be edited | 2,258 |
| An attached file that is not PDF/A | 344 |
| Data that cannot be read | 83 |
| A password | 62 |
| All else: XFA forms, text fields without an appearance, limits of PDF/A | 270 |

- **At 3b, attachments may stay.** Of the 215 files in Kura's set refused for one, 214 are repaired with `--flavour 3b` and one was
  valid already.
- **The rest is harder on purpose.** It has the test files of other PDF software, many of them broken by design.

### Beside Kura

| Kura's set, at PDF/A-2b | proof-pdf | Kura, as published |
|---|---|---|
| A PDF/A file comes out | 27,887 (93.9%) | 29,498 of 29,711 (99.3%) |
| Results veraPDF judged | All of those repaired | One in ten: 2,972 |
| Of those, failed by veraPDF | 0 | 22 (0.7%) |

- **Kura converts more files.** 1,608 that it converts we refuse: 1,330 for a font, 215 for an attachment that 3b allows, 45 as
  part of them cannot be read, 18 for all else. Kura puts another font in for almost any that is missing; we do it only where the
  stand-in has the same widths, or you give the font with `--font`.
- Of the 22 files whose results veraPDF failed, proof-pdf repairs 20 and refuses 2.
- We did not run Kura. Its figures are from the results file at its tag v1.3.0, without the pdf.js files that are also in it; three
  of the 29,711 are copies of others.

### What looks different

Every page is rendered before and after. 1,092 of the repaired files (2.7%) have a page on which more than 0.2% of the pixels differ
clearly, and 167 have one with more than 1%. `repair` names those pages. The causes:

| Cause | Files |
|---|---|
| A stand-in for a font that is not in the file, which another reader would replace in its own way | 584 |
| `/Interpolate`, the smoothing of images, which PDF/A forbids | 465 |
| All else, such as annotations drawn for the first time and edited fonts | 43 |

- We rendered the files that differ with Ghostscript as well, and looked at those it showed as most different. That
  found lost shapes and wrong letters, which are mended. What is left in "all else" is small, but for one file whose two definitions
  of one ink became one.
- In 6 repaired files our renderer cannot show some or all pages, so those were not compared. `repair` says so.
- Files grow by 5% in the middle case and 12.5% in all (300 files at random).

### For print, with `--pdfx x4`

`proof-pdf repair --pdfx x4` ran over the same files on 30 December 2026, with the code of 0.8.0. A file with a printing condition
of its own kept it; all others were made for FOGRA39 with the ISO Coated v2 (ECI) profile, as if the user had given both.

| To PDF/X-4 and PDF/A-2b | Kura's set | The rest | All |
|---|---|---|---|
| Files | 29,708 | 14,900 | 44,608 |
| Written, for the file's own printing condition | 37 | 188 | 225 |
| Written, for the one given | 27,280 | 13,172 | 40,452 |
| Refused, with the reason | 2,338 | 1,488 | 3,826 |
| Unreadable | 53 | 52 | 105 |
| **Written, and failed by veraPDF at PDF/A-2b** | **0** | **0** | **0** |

How far each part of the result is confirmed:

| What | By whom |
|---|---|
| It is valid PDF/A-2b | veraPDF, on all 40,677 files |
| The inks stay as they were | Ghostscript, on the first two pages of 2,224 files; see below |
| It is valid PDF/X-4 | **Only proof-pdf's own checks.** No other PDF/X-4 validator has judged these files |

So a mistake in how we read ISO 15930-7 would be in the repair and in the check alike. The readings are in
[`interpretations.md`](interpretations.md).

What it refuses:

| Reason | Files |
|---|---|
| A font that is not in the file and has no stand-in, or an embedded one that cannot be edited | 2,247 |
| An embedded font that lacks a glyph the text shows, or breaks PDF/X-4 in another way we cannot mend | 606 |
| An attached file that is not PDF/A | 328 |
| Data that cannot be read | 169 |
| A password, or encryption that is not the standard one | 71 |
| Made for another printing condition than the one given | 63 |
| A JPEG 2000 image that is not baseline | 55 |
| A finished size that goes beyond the sheet | 35 |
| All else | 252 |

**The inks.** Ghostscript separated each original and its result into plates, through the profile of the result. That was done for all
225 files with a printing condition of their own and for 2,000 of the others, taken at random. A file differs when more than 0.2% of
the pixels of a plate do, by more than 5%.

| | Own condition | Condition given |
|---|---|---|
| Same plates | 220 | 1,489 |
| Differ: a stand-in for a font that is not in the file | 0 | 421 |
| Differ: `/Interpolate` is gone | 1 | 84 |
| Differ: all else | 4 | 5 |
| Ghostscript cannot separate the original | 0 | 1 |

- The causes are told by what `repair` changed. We looked at the largest differences and at most of "all else", and found no colour that
  went wrong. "All else" is originals that Ghostscript reads otherwise or not at all, an ink whose name was not valid, a drawn
  annotation, and a crop box that hid part of the finished page.
- Few files of our base have a printing condition, and many of those are test files. Print jobs are thinly covered.
- On a screen, 1,363 of the results (3.4%) have a page that looks different, and 277 have one with more than 1% of it changed. Beside
  the causes under PDF/A, 189 of them have lost or gained something as annotations and form fields became what would print.

### For print, with `--pdfx x1a-2001` and `--to-cmyk`

PDF/X-1a allows neither transparency nor RGB, so here `repair` changes the most. It ran over 3,000 of the 44,608 files, taken at
random, on 31 December 2026, with the code of 0.8.0 and for FOGRA39.

| To PDF/X-1a:2001 and PDF/A-2b | Files |
|---|---|
| Written | 2,745 |
| Refused, with the reason | 246 |
| Unreadable | 9 |
| **Written, and failed by veraPDF at PDF/A-2b** | **0** |

- **Only proof-pdf's own checks say that they are valid PDF/X-1a**, as with PDF/X-4.
- In 305 of the files transparency was painted in the colours that come out, and in 230 some of it became a picture.
- **The look.** Ghostscript printed the first six pages of 2,707 files as PDF/X-4, which keeps colours and transparency, and as
  PDF/X-1a: 7,084 pages. On 38 (0.5%) more than 0.2% of the page has another tone. We looked at the worst page of each of the 28 files
  they are in, and none has a colour that is clearly another. One has an image Ghostscript cannot read in the original. In the others
  text and thin lines became part of a picture, and Ghostscript draws those less bold, or black is lighter for the reason below.
- PDF/X-4 with `--to-cmyk`, over the same files: 2,735 written, 256 refused, none failed by veraPDF. In 11 of them pages that blend in
  RGB had their transparency taken out, as they would look clearly different in CMYK. 9 of 7,131 pages have another tone.
- Greys and blacks in RGB become black ink alone, which is lighter than the black of four inks that Ghostscript makes of
  them.
- PDF/X-3 with `--to-gray`, `--max-ink`, `--add-bleed` and four other options ran over the same 3,000 files: 2,742 written, none
  failed by veraPDF, and one not done in two minutes. That one, a scanned book of 1,178 pages, takes three minutes, and veraPDF passes
  it too.

## Speed

PDF/A-2b over the 986 files of the corpus's `PDF_A-2b` folder, the middle of three runs:

| | proof-pdf | veraPDF |
|---|---|---|
| 986 files, one command | 1.0 s | 2.5 s |
| Processor time for those | 1.3 s | 10.1 s |
| One file | under 0.01 s | 0.55 s |

proof-pdf ran with `-j 1`, veraPDF with its defaults. Much of veraPDF's time is Java starting, so the gap is widest on one
file. The machine was busy with other work, so take these as rough.

## PDF/X

We know of no public PDF/X suite that gives a verdict for each file, so there is no score to compare:

- At PDF/X-4, all 44,608 PDFs of the test base ran without a crash or a timeout. 1,568 were refused, as they cannot be read.
- 122 of them have expected findings on record, each with its reason. All 122 give exactly those.
- The [Altona Test Suite 2.0](https://eci.org/doku.php_id=en:downloads.html) files are held to
  [recorded findings](../tests/fixtures/suites/expected.toml), each with its reason.

## The test base

| What | Size | Where |
|---|---|---|
| Python tests | 956 | `tests/`, in CI |
| Rust tests | 671, and 302 Gherkin scenarios, covering every line, region and function | `rust/`, in CI |
| Print and PDF/X fixtures | 410 PDFs | `tests/fixtures/pdfs/`, committed |
| PDF/A fixtures | 416 PDFs, with veraPDF's answer at each flavour it judges (4,568 in all) | `tests/fixtures/pdfa/`, committed |
| Encrypted fixtures, for `repair` | 7 PDFs | `tests/fixtures/repair/`, committed |
| Other PDFs | 44,608 distinct files | Private, as many may not be redistributed |

The private set is mostly web PDFs from Common Crawl and SafeDocs, with public research collections, the regression files of
other PDF software, the suites above and some print samples. About a thousand malicious files are kept apart and not counted.

## Repeat it

The comparison needs a `verapdf` on `PATH` and works on any folder of PDFs:

```zsh
git clone https://github.com/veraPDF/veraPDF-corpus
bin/suites/pdfa.sh veraPDF-corpus/PDF_A-2b --flavour 2b
```

It lists each file the two fail for different rules. Preflight ran as
`java -jar preflight-app-3.0.8.jar FILE`, one file at a time. With `proof-pdf-test-db` checked out,
`bin/suites/pdfa.sh --all` and `bin/suites/pdfx.sh --all` repeat the runs over the whole test base.
`bin/suites/repair.sh PATH` repairs any folder of PDFs and has veraPDF judge the results; `--all` takes the test base. With
`--cmyk-profile FILE --output-condition NAME` it makes PDF/X-4 too, and `bin/suites/inks.sh` with the same options then compares the
plates. `--pdfx x1a-2001 --option=--to-cmyk --sample 3000` makes the PDF/X-1a run.
