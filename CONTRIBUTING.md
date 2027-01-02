# Contributing

Issues and pull requests are welcome.

- [Set up](#set-up)
- [Where things go](#where-things-go)
- [Tests](#tests)
- [The Rust core](#the-rust-core)
- [PDF/X, PDF/A and repair](#pdfx-pdfa-and-repair)
- [Real files](#real-files)
- [Docker images](#docker-images)
- [Release](#release)

## Set up

You need [PDM](https://pdm-project.org), Python 3.15 and [`rustup`](https://rustup.rs); the Rust toolchain is the one pinned in
`rust/rust-toolchain.toml`.

```zsh
pdm install                           # also builds the Rust core into proof_pdf._internal._core, with maturin
git config core.hooksPath .githooks   # ruff and pyright before each commit
bin/autoformat.sh                     # ruff format, ruff check --fix, pyright
bin/test.sh                           # rebuild the Rust core, then pytest with coverage
```

`bin/test.sh` rebuilds the core first. Before running pytest directly, run `pdm install` again after changing Rust.

The package runs on Python 3.11 and later: ruff and pyright (0 errors) hold the code to 3.11, and CI tests 3.11 and 3.15. The wheel is one
`abi3` build per platform.

## Where things go

- **Public API** is the top-level modules of `src/proof_pdf`. Everything else lives in `proof_pdf/_internal/` and may change freely. A new
  module goes in `_internal` unless users are meant to import it; then add it to `PUBLIC` in
  `tests/test_proof_pdf/test_public_api.py` and document it.
- **Anything users can see** gets a line in `CHANGELOG.md` under `## [Unreleased]`, and its option or behaviour a place in the page of its
  command under [`docs/`](docs/README.md). The README stays an overview.

## Tests

New behaviour comes with a test, in the language that holds it.

- **Rust** holds the logic of the checks: unit tests, fixtures and scenarios, [below](#the-rust-core).
- **Python** tests the Python surface (the API, the commands, `layout`, `texlog`
  and how `extract` assembles `document.json`) and runs the checks end to end through the core
  (`core_findings` and `core_run` in `tests/test_proof_pdf/conftest.py`). It builds small real PDFs with pikepdf, a
  development dependency only, and stubs the external tools (`verapdf`, `gs`) at the subprocess boundary.
- **Integration tests** (`tests/test_proof_pdf/test_integration.py`) run the real CLI on small PDFs with a real
  Ghostscript, and skip without it; `bin/docker/test.sh` runs the whole suite in the image so they always run there.

### Fixtures

The PDFs of the integration tests are built by `tests/fixtures/build_pdfs.py` (one passing file, the rest each broken
in one way). After changing the builder, regenerate with `pdm run python tests/fixtures/build_pdfs.py`; a test fails if the committed PDFs are stale.
The colour samples beside them are LaTeX (`tests/fixtures/samples/*.tex`, built by its `build.py` into the same
`tests/fixtures/pdfs/`); see the README there. Both builders leave each other's files alone.

## The Rust core

It lives in `rust/`. Install `cargo-nextest`, `cargo-llvm-cov` and `cargo-deny`, then run every gate:

```zsh
bin/rust/check.sh                     # --fix formats first and refreshes rust/CHECKS.md
```

That is rustfmt, clippy with the pedantic set denied, `cargo doc`, cargo-deny (licences, advisories, sources), the tests, and a **100%
coverage gate** on lines, regions and functions, with no exclusions. The `python` feature's tests link libpython 3.15, found through
`PYO3_PYTHON` (pdm's `.venv` by default).

- Unit and property tests (`proptest`) sit next to the code, in `#[cfg(test)]` modules.
- Tests with mocks (`mockall`) go in `rust/tests/`, which coverage does not count, so generated mock code cannot dilute it.
- Behaviour is described in Gherkin under `rust/tests/features/`, run by cucumber (`rust/tests/bdd.rs`).
  PDF/X scenarios go in `rust/tests/features/pdfx/`, one file per clause (`x4-6.09-trapping.feature`), with the steps
  `Given the fixture "x4-good"`, `When it is verified as PDF/X-4`, `Then it passes`, `Then check "<id>" fails on page 1`
  and `Then no check fails but "<id>"`. What each fixture must raise is in `tests/fixtures/pdfx/expected.toml`.
- The library may not panic on input: `unwrap`, `expect`, `panic!` and slice indexing are denied outside tests.
- Every check is an entry in `rust/checks.toml` (id, title in our own words, the clauses it may cite, severity, the
  levels it applies to, and `implemented`, `todo` or `skip` with a reason). `rust/build.rs` refuses a malformed entry
  or a clause missing from `rust/clauses/`, and turns the file into one constant per check and `rust/CHECKS.md`,
  which `bin/rust/check.sh --fix` refreshes. The clause lists are numbers only, made by `bin/rust/clauses.py` from
  the standards in `proof-pdf-test-db`.
- Tiers depend only downwards; `rust/tests/architecture.rs` holds the map of which module may use which, and a new module
  must be added to it. The other conventions (what is `pub`, errors, British spelling, no logging, fixtures) are under
  "Code conventions" in `docs/notes/rust-architecture.md`.

## PDF/X, PDF/A and repair

### PDF/X

PDF/X rules are checks in `rust/checks.toml` and code in `rust/src/checks/`; a clause is only filled in from the
standard itself. Each negative fixture carries one defect. Where a clause is unclear, the reading goes in
`docs/interpretations.md` under an id the code cites (`X4-Q3`); a changed expectation is either our bug, a file that
does not conform, or a changed reading there.

### PDF/A

PDF/A follows veraPDF, not the standards: its profiles are in `rust/profiles/`, evaluated over the object model in
`rust/src/pdfa/`. `tests/fixtures/build_pdfa.py` builds the test files, `bin/suites/pdfa.sh --record` writes the rules a real
veraPDF fails them for at every flavour to `tests/fixtures/pdfa/expected.json`, and the Rust test `rust/tests/pdfa.rs` holds
the checks to that; `bin/docker/test.sh` holds the file to a real veraPDF. `bin/suites/pdfa.sh PATH` or `--set NAME` compares the
two on any PDFs. Where veraPDF and ISO 19005 differ, follow veraPDF and add a row to `docs/interpretations.md`. veraPDF's
code is GPL or MPL: read it to learn what a property means, never copy it.

### `repair`

`repair` is in `rust/src/repair/`. `rust/tests/repair.rs` holds what becomes of each PDF/A fixture, and of each PDF/X-4 fixture
for print, to `repaired.json` in `tests/fixtures/pdfa/` and `tests/fixtures/pdfs/` (`REPAIR_RECORD=1 cargo test --all-features
--test repair` in `rust/` writes them: read the diff). `bin/suites/repair.sh PATH` or `--set NAME` repairs any PDFs and has a
real veraPDF judge every result. With `--cmyk-profile` and `--output-condition` it makes PDF/X-4 too, or the level `--pdfx` gives,
and `--option=--to-cmyk` gives `repair` an option more. `bin/suites/inks.sh` compares the ink plates before and after with
Ghostscript. The encrypted fixtures in `tests/fixtures/repair/` were made with qpdf; the command is in
`rust/src/repair/recover.rs`.

## Real files

No test may depend on these.

- **Altona test suite.** `bin/suites/fetch.sh` downloads it (it may not be
  redistributed, so it is never committed) and `pdm run pytest tests/test_proof_pdf/test_suites.py` checks each file
  raises exactly the checks in `tests/fixtures/suites/expected.toml`. The tests skip without the files; CI runs them by
  manual dispatch. A new finding on these files is a false positive to fix, or a line in `expected.toml` saying why not.
- **PDF/X corpus.** `bin/suites/pdfx.sh` runs the Rust engine over `proof-pdf-test-db` (its `expectations/pdfx.toml`, plus any `--set`), each
  file in its own process, ranks the outcomes (crash, timeout, refused, read with gaps, accepted), compares the checks
  that are implemented with the expectations, and writes a results file stamped with the engine version to
  `rust/target/pdfx-corpus/`. Local only: the sets are private.
- **Samples** for trying the parser on files we did not make live in the private `proof-pdf-test-db` repository, checked out next to this
  one at `../proof-pdf-test-db`; see its `README.md`.

## Docker images

```zsh
bin/docker/build.sh && bin/docker/smoke.sh
bin/docker/test.sh                    # the whole suite inside the full image, integration tests included
```

## Release

Add the version to [CHANGELOG.md](CHANGELOG.md), then push a tag. The tag is the version:

```zsh
git tag v1.2.3 && git push origin v1.2.3
```

It publishes to PyPI (TestPyPI first), creates a GitHub Release with the standalone downloads, points the Homebrew tap and the Scoop
bucket at it (stable releases only), and pushes the images.
