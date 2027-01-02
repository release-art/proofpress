"""Repair real files, have veraPDF judge every result, and count what happens.

    bin/suites/repair.sh [PATH ... | --set NAME ... | --all] [--sample N] [--flavour 2b] [--keep DIR] [--jobs N]
                          [--cmyk-profile FILE --output-condition NAME [--pdfx LEVEL]] [--option=OPTION ...]

A PATH is a PDF or a folder of them. --set adds every distinct PDF of that folder under proof-pdf-test-db/samples/,
and --all every folder; files marked malicious are always left out, since they belong in a sandbox. --sample takes N
of them, the same ones each time. Each file ends as one of: valid (it was already), repaired, refused, unreadable, or
broken (a crash, a timeout, or a result veraPDF fails or has no verdict on). Results go to
rust/target/pdfa/repair-FLAVOUR.tsv; --keep keeps the repaired files too. Exits 1 on anything broken.

With --cmyk-profile and --output-condition the files are made PDF/X as well, PDF/X-4 unless --pdfx gives another LEVEL:
by the printing condition a file has, or for the one given where it has none. veraPDF judges the PDF/A half only.
Results go to repair-LEVEL-FLAVOUR.tsv.

--option gives repair an option more, such as --option=--add-bleed=3; results then go to repair-...-asked.tsv.
"""

import argparse
import collections
import concurrent.futures
import hashlib
import json
import os
import pathlib
import random
import re
import subprocess
import sys
import tempfile
import threading

import pdfa

BATCH = 60
# Each veraPDF is a Java machine with threads of its own.
FEW = threading.Semaphore(4)


def repair(path: pathlib.Path, output: pathlib.Path, options: list[str], timeout: float) -> tuple[str, list[str]]:
    """What became of *path*, and why or how."""
    argv = [str(pdfa.ENGINE), "repair", str(path), "--output", str(output), "--json", *options]
    try:
        done = subprocess.run(argv, capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return "broken", ["timeout"]
    if done.returncode not in (0, 1, 2):
        return "broken", [f"crash: {done.stderr.strip()[-300:]}"]
    said = json.loads(done.stdout)
    if said["unreadable"]:
        return "unreadable", [said["unreadable"]]
    if not said["ok"]:
        return "refused", said["reasons"]
    changes = [f"[{c['clause']}] {c['what']} x{c['count']}" for c in said["changes"]]
    look = said["look"] or {"changed": [], "unknown": ["all"]}
    changes += [f"look: page {page} {share:.1%}" for page, share in look["changed"]]
    changes += [f"look: page {page} unknown" for page in look["unknown"]]
    return ("repaired" if said["changes"] else "valid"), changes


def for_print(path: pathlib.Path, output: pathlib.Path, options: list[str], press: list[str], timeout: float):
    """What becomes of *path* by its own printing condition, else for *press*."""
    outcome, why = repair(path, output, options, timeout)
    if outcome == "refused" and any("--output-condition" in w or "--cmyk-profile" in w for w in why):
        outcome, why = repair(path, output, [*options, *press], timeout)
        return outcome, ["for the printing condition given", *why] if outcome == "repaired" else why
    return outcome, why


def batch(
    files: list[pathlib.Path], folder: pathlib.Path, options: list[str], press: list[str], timeout: float, keep: bool
):
    """Repair *files* and have veraPDF judge the results: rows of path, outcome and why."""
    rows, outputs = [], {}
    for file in files:
        output = folder / f"{hashlib.sha256(str(file).encode()).hexdigest()[:16]}.pdf"
        outcome, why = (
            for_print(file, output, options, press, timeout) if press else repair(file, output, options, timeout)
        )
        if outcome in ("repaired", "valid"):
            outputs[str(output)] = len(rows)
        rows.append((file, outcome, why))
    if outputs:
        with FEW:
            answers = pdfa.verapdf([pathlib.Path(o) for o in outputs], options[1])
        for output, at in outputs.items():
            rules = answers[output]
            if rules is None or rules:
                file, _, _ = rows[at]
                rows[at] = (file, "broken", ["veraPDF has no verdict" if rules is None else f"veraPDF: {rules}"])
            if not keep:
                pathlib.Path(output).unlink()
    return rows


def line(row: tuple[pathlib.Path, str, list[str]]) -> str:
    file, outcome, why = row
    return f"{file}\t{outcome}\t{json.dumps(why)}\n"


def shape(reason: str) -> str:
    """A reason without what is this file's own, to count."""
    rule = re.match(r"PDF/A-\w+ ([\d.]+-\d+): |PDF/X-\w+(?::\d+)? (x\d\w*\.[\w.-]+): ", reason)
    return rule[1] or rule[2] if rule else re.sub(r"\d+", "N", reason)[:150]


def main() -> int:
    parser = argparse.ArgumentParser(description=(__doc__ or "").splitlines()[0])
    parser.add_argument("paths", nargs="*", type=pathlib.Path)
    parser.add_argument("--set", action="append", default=[], help="a folder under samples/ to run whole")
    parser.add_argument("--all", action="store_true", help="every folder under samples/")
    parser.add_argument("--sample", type=int, help="how many of them to take")
    parser.add_argument("--flavour", default="2b")
    parser.add_argument("--timeout", type=float, default=120.0)
    parser.add_argument("--keep", type=pathlib.Path, help="a folder to keep the repaired files in")
    parser.add_argument("--jobs", type=int, default=max((os.cpu_count() or 4) - 2, 1))
    parser.add_argument("--cmyk-profile", help="make PDF/X too: the profile of the press")
    parser.add_argument("--output-condition", help="the name of its printing condition, such as FOGRA39")
    parser.add_argument("--pdfx", default="x4", help="with those, the level: x4, x1a-2001 or x3-2002")
    parser.add_argument("--option", action="append", default=[], help="an option more for repair, as --option=--x=1")
    args = parser.parse_args()
    options = ["--flavour", args.flavour, *args.option]
    press = ["--cmyk-profile", args.cmyk_profile, "--output-condition", args.output_condition]
    if None in press:
        if args.cmyk_profile or args.output_condition:
            parser.error("--cmyk-profile and --output-condition go together")
        press = []
    else:
        options += ["--pdfx", args.pdfx]
    files = pdfa.selected(args)
    pdfa.build()
    if args.sample and args.sample < len(files):
        files = sorted(random.Random(0).sample(files, args.sample))
    pdfa.OUT.mkdir(parents=True, exist_ok=True)
    target = pdfa.OUT / f"repair-{f'{args.pdfx}-' if press else ''}{args.flavour}{'-asked' if args.option else ''}.tsv"
    target.write_text("")
    rows = []
    with tempfile.TemporaryDirectory() as temporary, concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        folder = args.keep or pathlib.Path(temporary)
        folder.mkdir(parents=True, exist_ok=True)
        size = max(1, min(BATCH, len(files) // args.jobs + 1))
        batches = [files[i : i + size] for i in range(0, len(files), size)]
        work = [pool.submit(batch, b, folder, options, press, args.timeout, bool(args.keep)) for b in batches]
        for done in concurrent.futures.as_completed(work):
            rows += done.result()
            # A run of hours that is cut off has its rows so far.
            with target.open("a") as out:
                out.writelines(map(line, done.result()))
            print(f"\r{len(rows)}/{len(files)}", end="", file=sys.stderr, flush=True)
    print(file=sys.stderr)
    rows.sort()
    target.write_text("".join(map(line, rows)))
    counts = collections.Counter(outcome for _, outcome, _ in rows)
    print(f"{len(rows)} files to {args.flavour}: " + ", ".join(f"{n} {what}" for what, n in counts.most_common()))
    seen = [[w for w in why if w.startswith("look: ")] for _, outcome, why in rows if outcome == "repaired"]
    print(f"  {sum(any('%' in s for s in pages) for pages in seen)} of the repaired look different somewhere")
    for outcome in ("broken", "unreadable", "refused"):
        reasons = collections.Counter(r for _, o, why in rows if o == outcome for r in {shape(w) for w in why})
        for reason, n in reasons.most_common(40):
            print(f"  {outcome} {n:6} {reason}")
    print(f"each file: {target}")
    return 1 if counts["broken"] else 0


if __name__ == "__main__":
    sys.exit(main())
