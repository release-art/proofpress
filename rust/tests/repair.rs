//! What `repair` makes of every file of `tests/fixtures/pdfa`, and for print of every PDF/X-4 one of `tests/fixtures/pdfs`:
//! a file it writes passes the checks, and what it says it changed, or why it wrote nothing, is what the folder's
//! `repaired.json` says. `REPAIR_RECORD=1` writes those files.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use proof_pdf::pdfa::{Flavour, verify};
use proof_pdf::pipeline::Limits;
use proof_pdf::repair::{Failure, Options, Print, repair};

type Outcomes = BTreeMap<String, Vec<String>>;

#[test]
fn every_fixture_is_repaired_or_refused_as_before() {
    as_before("pdfa", "", &|path| outcome(path, None, None));
}

/// By the printing condition a fixture has, else for FOGRA39.
#[test]
fn every_fixture_is_repaired_for_print_or_refused_as_before() {
    let mut press = include_bytes!("../src/repair/CGATS001Compat-v2-micro.icc").to_vec();
    press[12..16].copy_from_slice(b"prtr");
    as_before("pdfs", "x4-", &|path| {
        let (name, lines) = outcome(path, None, Some(Print::default()));
        if !lines
            .iter()
            .any(|line| line.contains("--output-condition") || line.contains("--cmyk-profile"))
        {
            return (name, lines);
        }
        let print = Print {
            condition: Some("FOGRA39".to_owned()),
            ..Print::default()
        };
        outcome(path, Some(press.clone()), Some(print))
    });
}

/// Hold what becomes of every file in `folder` whose name starts with `named` to its record.
fn as_before(folder: &str, named: &str, outcome: &(dyn Fn(&Path) -> (String, Vec<String>) + Sync)) {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../tests/fixtures")
        .join(folder);
    let mut files: Vec<PathBuf> = std::fs::read_dir(&folder).unwrap().map(|e| e.unwrap().path()).collect();
    let is_named = |path: &Path| path.file_name().unwrap().to_string_lossy().starts_with(named);
    files.retain(|path| path.extension().is_some_and(|e| e == "pdf") && is_named(path));
    // One thread per core, each taking the next file.
    let next = AtomicUsize::new(0);
    let work = || {
        let taken = std::iter::from_fn(|| files.get(next.fetch_add(1, Ordering::Relaxed)));
        taken.map(|path| outcome(path)).collect::<Vec<_>>()
    };
    let found: Outcomes = std::thread::scope(|scope| {
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        let threads: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        threads.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    let record = folder.join("repaired.json");
    if std::env::var_os("REPAIR_RECORD").is_some() {
        std::fs::write(&record, serde_json::to_string_pretty(&found).unwrap() + "\n").unwrap();
    }
    let expected: Outcomes = serde_json::from_str(&std::fs::read_to_string(&record).unwrap()).unwrap();
    for (name, lines) in &found {
        assert_eq!(Some(lines), expected.get(name), "{name}");
    }
    assert_eq!(found.len(), expected.len(), "a file is gone");
}

fn outcome(path: &Path, cmyk_profile: Option<Vec<u8>>, print: Option<Print>) -> (String, Vec<String>) {
    let name = path.file_stem().unwrap().to_string_lossy().into_owned();
    let options = Options {
        flavour: Flavour::from_name("2b").unwrap(),
        cmyk_profile,
        fonts: Vec::new(),
        print,
    };
    // One fixture has millions of objects, which would take minutes.
    let limits = Limits {
        objects: 100_000,
        ..Limits::default()
    };
    let lines = match repair(&std::fs::read(path).unwrap(), &options, &limits) {
        Ok(made) => {
            let left = verify(&made.file, options.flavour, &Limits::default());
            assert!(left.is_empty(), "{name}: {left:?}");
            let changes = made.changes.iter();
            changes
                .map(|c| format!("{} {} x{}", c.clause, c.what, c.count))
                .collect()
        }
        Err(Failure::Refused(why)) => why.into_iter().map(|why| format!("refused: {why}")).collect(),
        Err(Failure::Unreadable(why)) => vec![format!("unreadable: {why}")],
    };
    (name, lines)
}
