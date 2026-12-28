"""The committed integration PDFs are exactly what the builder produces (no tools needed)."""

import importlib.util
import json
import pathlib
import shutil
import sys

import pytest

FIXTURES = pathlib.Path(__file__).parents[1] / "fixtures"


def _script(path: pathlib.Path):
    spec = importlib.util.spec_from_file_location(path.stem, path)
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


@pytest.mark.timeout(120)  # rebuilds all 350-odd fixtures; about 17 s on a laptop
def test_committed_pdfs_match_a_rebuild():
    """Regenerate with ``pdm run python tests/fixtures/build_pdfs.py`` after changing the builder."""
    built = _script(FIXTURES / "build_pdfs.py").render()
    samples = {p.stem for p in (FIXTURES / "samples").glob("*.tex")}  # LaTeX-built, see test_samples.py
    committed = {p.stem: p.read_bytes() for p in (FIXTURES / "pdfs").glob("*.pdf") if p.stem not in samples}
    assert committed.keys() == built.keys()
    assert [name for name in built if built[name] != committed[name]] == []


def test_committed_pdfa_files_match_a_rebuild():
    """Regenerate with ``pdm run python tests/fixtures/build_pdfa.py``, then ``bin/suites/pdfa.sh --record``."""
    built = _script(FIXTURES / "build_pdfa.py").render()
    assert {p.stem: p.read_bytes() for p in (FIXTURES / "pdfa").glob("*.pdf")} == built
    assert json.loads((FIXTURES / "pdfa" / "expected.json").read_text()).keys() == built.keys()


@pytest.mark.container
@pytest.mark.skipif(shutil.which("verapdf") is None, reason="needs veraPDF on PATH")
@pytest.mark.timeout(300)  # eleven flavours of every file; about 15 s on a laptop
def test_verapdf_says_what_was_recorded():
    """The Rust tests hold the PDF/A checks to ``expected.json``; this holds that file to a real veraPDF."""
    recorded = _script(FIXTURES.parents[1] / "bin" / "suites" / "pdfa.py").recorded()
    assert recorded == json.loads((FIXTURES / "pdfa" / "expected.json").read_text())
