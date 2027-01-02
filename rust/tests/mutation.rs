//! Mutation fuzzing on stable Rust: every fixture, damaged at random, must be answered
//! with a report, and repaired or refused, never a panic and never a hang. A panic inside a check is caught as the `internal` finding, so that
//! finding fails the test too. Each case shrinks to a small set of edits when it fails.
//!
//! `PROPTEST_CASES=100000 cargo test --release --test mutation` runs it for hours.

use std::path::Path;
use std::time::{Duration, Instant};

use proof_pdf::checks::verify_with;
use proof_pdf::findings::{INTERNAL, Level};
use proof_pdf::pdfa::{Flavour, verify};
use proof_pdf::pipeline::Limits;
use proof_pdf::repair::{Colours, Options, Print, repair};
use proptest::prelude::*;

/// Every built fixture in these folders, read once.
fn fixtures(folders: &[&str]) -> Vec<(String, Vec<u8>)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures");
    let mut files: Vec<_> = folders
        .iter()
        .flat_map(|folder| std::fs::read_dir(root.join(folder)).unwrap())
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "pdf"))
        .map(|p| {
            (
                p.file_name().unwrap().to_string_lossy().into_owned(),
                std::fs::read(p).unwrap(),
            )
        })
        .collect();
    files.sort();
    files
}

/// The profile of a printing press.
fn press() -> Vec<u8> {
    let mut profile = include_bytes!("../src/repair/CGATS001Compat-v2-micro.icc").to_vec();
    profile[12..16].copy_from_slice(b"prtr");
    profile
}

/// Tokens that steer a parser into its rarer paths when spliced in.
const TOKENS: &[&[u8]] = &[
    b"<<",
    b">>",
    b"[",
    b"]",
    b"(",
    b")",
    b"<",
    b">",
    b"/",
    b"%",
    b"\\",
    b" R ",
    b" 0 ",
    b"4294967296",
    b"-1",
    b"99999999999999999999",
    b"obj",
    b"endobj",
    b"stream\n",
    b"endstream",
    b"xref\n",
    b"trailer",
    b"startxref\n0\n",
    b"%%EOF",
    b"/Length 0",
    b"/Length 1 0 R",
    b"/Filter /FlateDecode",
    b"/Prev 0",
    b"/XRefStm 0",
    b"/Type /ObjStm",
    b"/N 99999",
    b"#",
    b"\r",
    b"\x00",
    b"[[[[[[[[[[[[[[[[",
];

/// Numbers to put in place of others.
const NUMBERS: &[&[u8]] = &[
    b"0",
    b"-1",
    b"255",
    b"256",
    b"65535",
    b"65536",
    b"2147483647",
    b"-2147483648",
    b"4294967295",
    b"9223372036854775807",
    b"-9223372036854775808",
    b"1e9",
    b"3.4e38",
];

#[derive(Debug, Clone)]
enum Edit {
    /// Replace the first number from this fraction of the file on.
    Number(f64, usize),
    /// Replace the byte at this fraction of the file.
    Flip(f64, u8),
    /// Remove this many bytes there.
    Cut(f64, usize),
    /// Splice in a token there.
    Insert(f64, usize),
    /// Repeat this many bytes there.
    Repeat(f64, usize),
    /// Keep only this fraction of the file.
    Truncate(f64),
}

fn edit() -> impl Strategy<Value = Edit> {
    let at = 0.0..1.0f64;
    prop_oneof![
        (at.clone(), 0..NUMBERS.len()).prop_map(|(a, n)| Edit::Number(a, n)),
        (at.clone(), any::<u8>()).prop_map(|(a, b)| Edit::Flip(a, b)),
        (at.clone(), 1..64usize).prop_map(|(a, n)| Edit::Cut(a, n)),
        (at.clone(), 0..TOKENS.len()).prop_map(|(a, t)| Edit::Insert(a, t)),
        (at, 1..256usize).prop_map(|(a, n)| Edit::Repeat(a, n)),
        (0.0..1.0f64).prop_map(Edit::Truncate),
    ]
}

fn apply(bytes: &mut Vec<u8>, edit: &Edit) {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "a fraction of a length"
    )]
    let at = |f: f64, len: usize| ((len as f64) * f) as usize;
    let len = bytes.len();
    match *edit {
        Edit::Number(f, n) => {
            let is_number = |b: &u8| b.is_ascii_digit() || matches!(b, b'.' | b'-');
            let start = at(f, len);
            let start = start + bytes[start..].iter().take_while(|b| !is_number(b)).count();
            let end = start + bytes[start..].iter().take_while(|b| is_number(b)).count();
            bytes.splice(start..end, NUMBERS[n].iter().copied());
        }
        Edit::Flip(f, b) => {
            if let Some(x) = bytes.get_mut(at(f, len)) {
                *x = b;
            }
        }
        Edit::Cut(f, n) => {
            let start = at(f, len);
            bytes.drain(start..(start + n).min(len));
        }
        Edit::Insert(f, t) => {
            let start = at(f, len);
            bytes.splice(start..start, TOKENS[t].iter().copied());
        }
        Edit::Repeat(f, n) => {
            let start = at(f, len);
            let piece = bytes[start..(start + n).min(len)].to_vec();
            bytes.splice(start..start, piece);
        }
        Edit::Truncate(f) => bytes.truncate(at(f, len)),
    }
}

const LEVELS: [Level; 6] = [Level::X4, Level::X4p, Level::X5g, Level::X5pg, Level::X5n, Level::Print];

/// Repair the damaged file: what comes out is valid, and stays as it is when repaired again.
fn repaired_or_refused(pick: prop::sample::Index, edits: &[Edit], print: Option<Print>) -> Result<(), TestCaseError> {
    thread_local!(static FIXTURES: Vec<(String, Vec<u8>)> = fixtures(&["pdfa", "repair", "pdfs"]));
    let (name, mut bytes) = FIXTURES.with(|f| pick.get(f).clone());
    for e in edits {
        apply(&mut bytes, e);
    }
    let start = Instant::now();
    let limits = Limits {
        objects: 100_000,
        ..Limits::default()
    };
    let options = Options {
        flavour: Flavour::from_name("2b").unwrap(),
        cmyk_profile: print.is_some().then(press),
        fonts: Vec::new(),
        print,
    };
    if let Ok(made) = repair(&bytes, &options, &limits) {
        let left = verify(&made.file, options.flavour, &Limits::default());
        prop_assert!(left.is_empty(), "{name}: {left:?}");
        if let Some(Print { level, .. }) = options.print {
            let own = Options {
                cmyk_profile: None,
                print: Some(Print {
                    level,
                    ..Print::default()
                }),
                ..options
            };
            let again = repair(&made.file, &own, &limits);
            prop_assert!(
                again.is_ok_and(|again| again.changes.is_empty()),
                "{name} is not {level:?}"
            );
        }
    }
    prop_assert!(
        start.elapsed() < Duration::from_secs(10),
        "{name}: took {:?}",
        start.elapsed()
    );
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, ..ProptestConfig::default() })]

    #[test]
    fn a_damaged_file_gets_a_report(
        pick in any::<prop::sample::Index>(),
        level in 0..LEVELS.len(),
        edits in prop::collection::vec(edit(), 1..8),
    ) {
        thread_local!(static FIXTURES: Vec<(String, Vec<u8>)> = fixtures(&["pdfs"]));
        let (name, mut bytes) = FIXTURES.with(|f| pick.get(f).clone());
        for e in &edits {
            apply(&mut bytes, e);
        }
        let start = Instant::now();
        // A million objects, not ten: the fixture that lists 8,388,608 takes seconds to open in a debug build, which is
        // what the gates run, and the limit's own refusal is worth fuzzing too.
        let limits = Limits { objects: 1_000_000, ..Limits::default() };
        let report = verify_with(&name, &bytes, &LEVELS[level].into(), &limits);
        prop_assert!(start.elapsed() < Duration::from_secs(10), "{name}: took {:?}", start.elapsed());
        let internal = report.findings.iter().find(|f| f.check.id == INTERNAL.id);
        prop_assert!(internal.is_none(), "{name}: {internal:?}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, ..ProptestConfig::default() })]

    #[test]
    fn a_damaged_file_is_repaired_or_refused(
        pick in any::<prop::sample::Index>(),
        edits in prop::collection::vec(edit(), 1..6),
    ) {
        repaired_or_refused(pick, &edits, None)?;
    }

    #[test]
    fn a_damaged_file_is_repaired_for_print_or_refused(
        pick in any::<prop::sample::Index>(),
        edits in prop::collection::vec(edit(), 1..6),
    ) {
        let condition = Some("FOGRA39".to_owned());
        repaired_or_refused(pick, &edits, Some(Print { condition, ..Print::default() }))?;
    }

    #[test]
    fn a_damaged_file_is_changed_for_print_or_refused(
        pick in any::<prop::sample::Index>(),
        edits in prop::collection::vec(edit(), 0..6),
        level in prop_oneof![Just(Level::X4), Just(Level::X1a2001), Just(Level::X32002)],
        colours in prop_oneof![Just(Colours::Cmyk), Just(Colours::Grey)],
    ) {
        let print = Print {
            level,
            condition: Some("FOGRA39".to_owned()),
            trim: Some((40.0, 40.0)),
            colours: Some(colours),
            max_ink: Some(240.0),
            bleed: Some(3.0),
            flatten_dpi: 72.0,
            knock_out_white: true,
            min_stroke: Some(0.25),
            max_dpi: Some(100.0),
            remove_marks: true,
            title: None,
        };
        repaired_or_refused(pick, &edits, Some(print))?;
    }
}
