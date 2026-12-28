# Benchmarks

What proof-pdf is tested on, and how its PDF/A verdicts compare with those of veraPDF and Apache PDFBox Preflight. Measured on 28 December 2026: the code of 0.6.0
against veraPDF 1.30.4, on an Apple M4 Pro.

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
| Python tests | 952 | `tests/`, in CI |
| Rust tests | 456, and 302 Gherkin scenarios, covering every line, region and function | `rust/`, in CI |
| Print and PDF/X fixtures | 410 PDFs | `tests/fixtures/pdfs/`, committed |
| PDF/A fixtures | 414 PDFs, with veraPDF's answer at each flavour it judges (4,546 in all) | `tests/fixtures/pdfa/`, committed |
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
