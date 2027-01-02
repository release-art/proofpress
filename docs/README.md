# Docs

## Using proof-pdf

| Page | What it covers |
|---|---|
| [`verify`](verify.md) | Checking a PDF: every check you can set, files and exit codes |
| [`repair`](repair.md) | Making a PDF valid PDF/A or PDF/X, and what printers ask for beyond that |
| [`dieline`](dieline.md) | Taking cut and crease lines out of a PDF, and how the DXF is made |
| [`inspect`, `preview`, `texlog`](inspect.md) | Looking at a PDF, its pages and its LaTeX log |
| [`extract`, `crop`](extract.md) | Recovering artwork and text from an old PDF |
| [Configuration](configuration.md) | `proof-pdf.toml` and printer profiles, with [settings for IngramSpark and Amazon KDP](self-publishing.toml) |
| [Python library](python.md) | Calling it from your own code |
| [Docker images](docker.md) | The three images and their tags |

## How it judges

| Page | What it covers |
|---|---|
| [Checks](../rust/CHECKS.md) | Every check, generated from `rust/checks.toml` |
| [Interpretations](interpretations.md) | How the checks read the standards where they are unclear, by the ids code and tests cite (`X4-Q3`, `L-Q2`, `A-Q1`) |
| [Benchmarks](benchmarks.md) | What proof-pdf is tested on, and how it compares with veraPDF, PDFBox Preflight and Kura |

## Working on it

| Page | What it covers |
|---|---|
| [Contributing](../CONTRIBUTING.md) | Toolchains, gates, how to add a check, and how to release |
| [Rust architecture](notes/rust-architecture.md) | The engine: tiers, the listener pipeline, events, damage, findings, and the code conventions |

## What proof-pdf is

An independent check for print files:

- `verify` never repairs, so it reports defects a converter fixes silently. `repair` is a command of its own: it writes a new PDF/A
  file, and PDF/X if asked, lists every change, and refuses what it cannot do faithfully.
- PDF/A follows veraPDF: the same rules, from its published profiles, failing the same files.
- Total ink is measured from a CMYK render, not read from object colours.
- A check that cannot run is reported as not evaluated, never as a pass.
- Every refusal says what is wrong and where.

## Where samples and standards live

| Kind | Where | Rule |
|---|---|---|
| Built fixtures | `tests/fixtures/pdfs/` (print and PDF/X), `tests/fixtures/pdfa/` (PDF/A), `tests/fixtures/repair/` (encrypted, for `repair`) | Committed. Tests depend on them |
| Altona suite | `tests/fixtures/suites/.cache/`, by `bin/suites/fetch.sh` | Not redistributable, so fetched and never committed |
| Every other sample, the standards, private notes | `proof-pdf-test-db`, a sibling checkout at `../proof-pdf-test-db` | Never copied out. No test may depend on it |

The standards the checks are written from (ISO 32000, ISO 15930, ISO 19005-2, ISO 14289, ICC.1, the GWG specifications) are in that
repository's `standards/`. Code and docs here cite their clause and page numbers only, never their text.
