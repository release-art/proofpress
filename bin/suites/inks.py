"""Compare the ink plates of files with those of what `repair --pdfx x4` makes of them, as Ghostscript separates both.

    bin/suites/inks.sh --cmyk-profile FILE --output-condition NAME [--sample N] [--pages 2] [--jobs N]

Reads what `bin/suites/repair.sh` made for the same options (rust/target/pdfa/repair-x4-2b.tsv) and repairs again every
file with a printing condition of its own and N of the others, the same ones each time. Original and result are
separated through the profile of the result's output intent. A file differs when on some plate more than 0.2% of the
pixels differ by more than 5%. Needs `gs` and `qpdf`. Results go to rust/target/pdfa/inks.tsv.
"""

import argparse
import collections
import concurrent.futures
import json
import os
import pathlib
import random
import re
import subprocess
import sys
import tempfile

import pdfa
from PIL import Image, ImageChops
from repair import for_print

GIVEN = "for the printing condition given"
CAUSES = {"a font that is not in the file": "is replaced: by", "/Interpolate": "/Interpolate is removed"}


def press(made: pathlib.Path) -> bytes:
    """The profile of the output intent of a file `repair` *made*, which writes every object plainly."""
    number = re.search(rb"/DestOutputProfile (\d+) 0 R", made.read_bytes())
    assert number, made
    argv = ["qpdf", f"--show-object={int(number[1])}", "--filtered-stream-data", str(made)]
    return subprocess.run(argv, capture_output=True, check=True).stdout


def plates(pdf: pathlib.Path, folder: pathlib.Path, profile: pathlib.Path, pages: int) -> dict[str, pathlib.Path]:
    folder.mkdir()
    argv = ["gs", "-q", "-dNOPAUSE", "-dBATCH", "-dSAFER", "-sDEVICE=tiffsep", "-r40", f"-dLastPage={pages}"]
    argv += [f"-sOutputICCProfile={profile}", f"-sDefaultCMYKProfile={profile}", f"--permit-file-read={profile}"]
    argv += ["-dMaxSeparations=20", f"-sOutputFile={folder}/p%d.tif", str(pdf)]
    subprocess.run(argv, capture_output=True, timeout=300, check=False)
    return {plate.name: plate for plate in folder.glob("p*(*).tif")}


def share(one: pathlib.Path | None, other: pathlib.Path | None) -> float:
    """How much of a plate differs; a plate that is not there is empty."""
    images = [Image.open(plate).convert("L") for plate in (one, other) if plate]
    if len(images) == 1:
        images.append(Image.new("L", images[0].size, 255))
    if images[0].size != images[1].size:
        return 1.0
    shades = ImageChops.difference(*images).histogram()
    return sum(shades[13:]) / sum(shades)


def compared(pdf: pathlib.Path, options: list[str], pages: int) -> tuple[str, dict[str, float], list[str]]:
    """What came of *pdf*, the plates that differ, and what was changed."""
    with tempfile.TemporaryDirectory() as temporary:
        folder = pathlib.Path(temporary)
        made = folder / "made.pdf"
        outcome, why = for_print(pdf, made, ["--flavour", "2b", "--pdfx", "x4"], options, 600)
        if outcome != "repaired":
            return outcome, {}, why
        (folder / "press.icc").write_bytes(press(made))
        try:
            old = plates(pdf, folder / "old", folder / "press.icc", pages)
            new = plates(made, folder / "new", folder / "press.icc", pages)
        except subprocess.TimeoutExpired:
            return "timeout", {}, why
        if not old:
            return "Ghostscript cannot separate the original", {}, why
        differ = {name: share(old.get(name), new.get(name)) for name in sorted(old | new)}
        differ = {name: round(part, 4) for name, part in differ.items() if part > 0.002}
        return "differs" if differ else "same", differ, why


def main() -> int:
    parser = argparse.ArgumentParser(description=(__doc__ or "").splitlines()[0])
    parser.add_argument("--cmyk-profile", required=True)
    parser.add_argument("--output-condition", required=True)
    parser.add_argument("--sample", type=int, default=2000)
    parser.add_argument("--pages", type=int, default=2)
    parser.add_argument("--jobs", type=int, default=max((os.cpu_count() or 4) - 2, 1))
    args = parser.parse_args()
    lines = (pdfa.OUT / "repair-x4-2b.tsv").read_text().splitlines()
    rows = [
        (pathlib.Path(file), json.loads(why))
        for file, what, why in (x.split("\t") for x in lines)
        if what == "repaired"
    ]
    own = [file for file, why in rows if GIVEN not in why]
    others = [file for file, why in rows if GIVEN in why]
    others = random.Random(0).sample(others, min(args.sample, len(others)))
    options = ["--cmyk-profile", args.cmyk_profile, "--output-condition", args.output_condition]
    with (pdfa.OUT / "inks.tsv").open("w") as out, concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        for name, files in (("with a printing condition of its own", own), ("for the one given", others)):
            counts: collections.Counter[str] = collections.Counter()
            causes: collections.Counter[str] = collections.Counter()
            work = {pool.submit(compared, file, options, args.pages): file for file in files}
            for done in concurrent.futures.as_completed(work):
                outcome, differ, why = done.result()
                counts[outcome] += 1
                if differ:
                    said = " ".join(why)
                    causes[next((c for c, sign in CAUSES.items() if sign in said), "else")] += 1
                out.write(f"{work[done]}\t{outcome}\t{json.dumps(differ)}\t{json.dumps(why)}\n")
                out.flush()
            print(f"{len(files)} files {name}: " + ", ".join(f"{n} {what}" for what, n in counts.most_common()))
            print("  with: " + ", ".join(f"{n} {cause}" for cause, n in causes.most_common()))
    return 0


if __name__ == "__main__":
    sys.exit(main())
