"""Compare the built-in PDF/A checks with veraPDF, rule by rule.

    python3 bin/suites/pdfa.py [PATH ... | --set NAME ... | --all] [--flavour 2b] [--timeout 60] [--jobs N]

A PATH is a PDF or a folder of them. --set adds every distinct PDF of that folder under proof-pdf-test-db/samples/, and
--all every folder; files marked malicious are always left out, since they belong in a sandbox. Both programs hold each
file to --flavour, and must fail it for the same rules. A file our parser refuses is only compared by verdict, and
one veraPDF gives no verdict on is not compared. veraPDF's answers are kept in rust/target/pdfa/ by the file's content,
so only the first run waits for it. Mismatches go to rust/target/pdfa/results-FLAVOUR.tsv, and a count per rule to the
terminal. Exits 1 on any crash, timeout or mismatch.

    python3 bin/suites/pdfa.py --record

asks veraPDF about our own fixtures (tests/fixtures/pdfa/) at every flavour, and writes what it says to expected.json
there, which the tests hold our answers to.
"""

import argparse
import collections
import concurrent.futures
import hashlib
import itertools
import json
import os
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
TESTDB = pathlib.Path(os.environ.get("PROOF_PDF_TEST_DB", ROOT.parent / "proof-pdf-test-db"))
ENGINE = ROOT / "rust" / "target" / "release" / "proof-pdf"
OUT = ROOT / "rust" / "target" / "pdfa"
FIXTURES = ROOT / "tests" / "fixtures" / "pdfa"
FLAVOURS = ["1a", "1b", "2a", "2b", "2u", "3a", "3b", "3u", "4", "4e", "4f"]
VERAPDF = os.environ.get("VERAPDF", "verapdf")
# veraPDF reads a date without a zone in the machine's own, and Java refuses XML elements with many attributes.
JAVA = os.environ | {"JAVA_TOOL_OPTIONS": "-Duser.timezone=UTC -Djdk.xml.elementAttributeLimit=10000"}


def ours(path: pathlib.Path, flavour: str, timeout: float) -> dict:
    argv = [str(ENGINE), "--no-config", "verify", str(path), "--json", "--no-pdfx", "--pdfa", "--flavour", flavour]
    argv += ["--file-alone", "--no-colour", "--no-missing-glyphs", "--no-fonts"]
    try:
        done = subprocess.run(argv, capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return {"broken": "timeout"}
    if done.returncode not in (0, 1, 2):
        return {"broken": f"crash: {done.stderr.strip()[-300:]}"}
    report = json.loads(done.stdout)[0]
    messages = [f["message"] for f in report["findings"] if f["check"] == "pdfa"]
    rules, unjudged, other = set(), {}, []
    for message in messages:
        rule = re.match(r"PDF/A-\w+ ([\d.]+-\d+): ", message)
        if not rule:
            other.append(message)
        elif " -- not evaluated: " in message:
            unjudged[rule[1]] = message.rsplit(": ", 1)[1]
        else:
            rules.add(rule[1])
    return {
        "rules": rules,
        "unjudged": unjudged,
        "other": other,
        "refused": any("cannot be judged" in o for o in other),
    }


def verapdf(paths: list[pathlib.Path], flavour: str) -> dict[str, list[str] | None]:
    """The rules each file fails, or None for no verdict."""
    argv = [VERAPDF, "--format", "json", "-f", flavour, "--maxfailuresdisplayed", "1", *map(str, paths)]
    done = subprocess.run(argv, capture_output=True, text=True, env=JAVA)
    answers: dict[str, list[str] | None] = {str(path): None for path in paths}
    try:
        jobs = json.loads(done.stdout)["report"]["jobs"]
    except ValueError:
        # One file can take the whole batch down: ask about each alone.
        if len(paths) == 1:
            return answers
        return {k: v for path in paths for k, v in verapdf([path], flavour).items()}
    for job in jobs:
        for result in job.get("validationResult") or []:
            if "compliant" in result:
                rules = result["details"].get("ruleSummaries", [])
                answers[job["itemDetails"]["name"]] = [f"{r['clause']}-{r['testNumber']}" for r in rules]
    return answers


def recorded() -> dict[str, dict[str, list[str]]]:
    """The rules veraPDF fails each of our own fixtures for: file, then flavour."""
    files = sorted(FIXTURES.glob("*.pdf"))
    with concurrent.futures.ThreadPoolExecutor(4) as few:
        answers = dict(zip(FLAVOURS, few.map(lambda flavour: verapdf(files, flavour), FLAVOURS), strict=True))
    out: dict[str, dict[str, list[str]]] = {}
    for file in files:
        rules = {flavour: answers[flavour][str(file)] for flavour in FLAVOURS}
        out[file.stem] = {flavour: sorted(found) for flavour, found in rules.items() if found is not None}
    return out


def report(flavour: str, rows: list[tuple[pathlib.Path, list[str] | None, dict]], target: pathlib.Path) -> int:
    """Compare each file's rules, veraPDF's then ours; print the counts and write the mismatches to *target*."""
    counts: collections.Counter[str] = collections.Counter()
    extra, short, unjudged = collections.Counter(), collections.Counter(), collections.Counter()
    lines = ["path\tproblem"]
    for file, theirs, mine in rows:
        problem = mine.get("broken", "")
        if problem:
            counts["broken"] += 1
        elif theirs is None:
            counts["no verdict"] += 1
        elif mine["other"] and not theirs:
            counts["different"] += 1
            problem = f"veraPDF passes it: {mine['other'][0]}"
        elif mine["refused"]:
            # No rule list to compare, but veraPDF fails it too.
            counts["refused"] += 1
        else:
            more, fewer = mine["rules"] - set(theirs), set(theirs) - mine["rules"]
            extra.update(more)
            short.update(fewer)
            unjudged.update(f"{rule} ({name})" for rule, name in mine["unjudged"].items())
            same = not (more or fewer or mine["unjudged"])
            counts["same" if same else "different"] += 1
            if more or fewer:
                problem = " ".join([*(f"+{r}" for r in sorted(more)), *(f"-{r}" for r in sorted(fewer))])
        if problem:
            lines.append(f"{file}\t{problem}")
    target.write_text("\n".join(lines) + "\n")
    print(f"{len(rows)} files at {flavour}: " + ", ".join(f"{n} {what}" for what, n in counts.most_common()))
    for title, rules in (("we alone fail", extra), ("veraPDF alone fails", short), ("not evaluated", unjudged)):
        if rules:
            print(f"{title}: " + ", ".join(f"{rule} x{n}" for rule, n in sorted(rules.items())))
    print(f"mismatches: {target}")
    return 1 if len(lines) > 1 or unjudged else 0


def selected(args: argparse.Namespace) -> list[pathlib.Path]:
    """The PDFs that the paths, --set and --all name."""
    files = [f for p in args.paths for f in (sorted(p.rglob("*.pdf")) if p.is_dir() else [p])]
    if args.set or args.all:
        for line in (TESTDB / "samples" / "index.jsonl").read_text().splitlines():
            record = json.loads(line)
            wanted = (args.all or record["set"] in args.set) and record["kind"] == "pdf"
            if wanted and record["duplicate_of"] is None and not record["malicious"]:
                files.append(TESTDB / record["path"])
    return [file.resolve() for file in files]


def build() -> None:
    command = ["cargo", "build", "--release", "--features", "cli", "--bin", "proof-pdf"]
    subprocess.run(command, cwd=ROOT / "rust", check=True)


def main() -> int:
    parser = argparse.ArgumentParser(description=(__doc__ or "").splitlines()[0])
    parser.add_argument("paths", nargs="*", type=pathlib.Path)
    parser.add_argument("--set", action="append", default=[], help="a folder under samples/ to run whole")
    parser.add_argument("--all", action="store_true", help="every folder under samples/")
    parser.add_argument("--flavour", default="2b")
    parser.add_argument("--timeout", type=float, default=60.0)
    parser.add_argument("--jobs", type=int, default=os.cpu_count() or 4)
    parser.add_argument("--record", action="store_true", help="write what veraPDF says of our own fixtures")
    args = parser.parse_args()
    if args.record:
        lines = [f"  {json.dumps(name)}: {json.dumps(rules)}" for name, rules in recorded().items()]
        (FIXTURES / "expected.json").write_text("{\n" + ",\n".join(lines) + "\n}\n")
        return 0

    files = selected(args)
    build()
    OUT.mkdir(parents=True, exist_ok=True)
    version = subprocess.run([VERAPDF, "--version"], capture_output=True, text=True, check=True).stdout.split()[1]
    kept = OUT / f"verapdf-{version}-{args.flavour}.json"
    known = json.loads(kept.read_text()) if kept.exists() else {}
    digest = {file: hashlib.sha256(file.read_bytes()).hexdigest() for file in files}
    new = [file for file in files if digest[file] not in known]
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        # A quarter as many veraPDFs as our own: each is a Java machine with threads of its own.
        batches = [list(batch) for batch in itertools.batched(new, 100)]
        with concurrent.futures.ThreadPoolExecutor(max(1, args.jobs // 4)) as few:
            for answers in few.map(lambda batch: verapdf(batch, args.flavour), batches):
                known |= {digest[pathlib.Path(path)]: rules for path, rules in answers.items()}
                kept.write_text(json.dumps(known))
        results = list(pool.map(lambda file: ours(file, args.flavour, args.timeout), files))

    target = OUT / f"results-{args.flavour}.tsv"
    return report(
        args.flavour, [(file, known[digest[file]], mine) for file, mine in zip(files, results, strict=True)], target
    )


if __name__ == "__main__":
    sys.exit(main())
