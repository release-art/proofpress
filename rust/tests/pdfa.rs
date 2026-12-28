//! Our PDF/A verdicts against veraPDF's: every file of `tests/fixtures/pdfa` fails the rules `expected.json` says
//! veraPDF fails it for, at every flavour. `bin/suites/pdfa.sh --record` writes that file.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use proof_pdf::pdfa::{Flavour, verify};
use proof_pdf::pipeline::Limits;

#[test]
fn the_same_rules_fail_as_in_verapdf() {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/pdfa");
    let text = std::fs::read_to_string(folder.join("expected.json")).unwrap();
    let expected: BTreeMap<String, BTreeMap<String, BTreeSet<String>>> = serde_json::from_str(&text).unwrap();
    // One thread per core, each taking the next file.
    let files: Vec<_> = expected.iter().collect();
    let next = AtomicUsize::new(0);
    let work = || {
        let taken = std::iter::from_fn(|| files.get(next.fetch_add(1, Ordering::Relaxed)));
        taken.map(|(name, flavours)| compare(&folder, name, flavours)).collect()
    };
    let wrong: Vec<String> = std::thread::scope(|scope| {
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        let threads: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let wrong = wrong.concat();
    assert!(wrong.is_empty(), "\n{wrong}");
}

/// A line for each flavour at which our verdict on file `name` is not veraPDF's.
fn compare(folder: &Path, name: &str, flavours: &BTreeMap<String, BTreeSet<String>>) -> String {
    let bytes = std::fs::read(folder.join(format!("{name}.pdf"))).unwrap();
    let mut wrong = String::new();
    for (flavour, theirs) in flavours {
        let found = verify(&bytes, Flavour::from_name(flavour).unwrap(), &Limits::default());
        // `PDF/A-2b 6.1.2-1: what it asks -- what is wrong`
        let ours: BTreeSet<String> = found
            .iter()
            .map(|f| {
                let rule = f.message.split_once(' ').unwrap().1;
                let missing = rule.contains("-- not evaluated: ");
                let id = rule.split_once(": ").map_or(rule, |(id, _)| id);
                if missing { rule.to_owned() } else { id.to_owned() }
            })
            .collect();
        let more: Vec<_> = ours.difference(theirs).collect();
        let fewer: Vec<_> = theirs.difference(&ours).collect();
        if !(more.is_empty() && fewer.is_empty()) {
            writeln!(wrong, "{name} {flavour}: we alone {more:?}, veraPDF alone {fewer:?}").unwrap();
        }
    }
    wrong
}
