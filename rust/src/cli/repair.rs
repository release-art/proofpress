//! The `repair` command: one PDF in, one that is valid PDF/A, and PDF/X-4 if asked for, out, and what was changed.

use std::io::Write;
use std::path::{Path, PathBuf};

use super::args::Repair;
use super::output::{FINDINGS, PASS, REFUSED};
use super::run::{Usage, io_message, size};
use crate::pdfa::Flavour;
use crate::pipeline::Limits;
use crate::repair::{Change, Failure, Font, Look, Options, Print, Repaired, is_cmyk_profile, look, repair};

/// The flavours a file can be made valid as.
const FLAVOURS: [&str; 2] = ["2b", "3b"];

/// What `--json` says.
#[derive(serde::Serialize)]
struct Report<'a> {
    file: String,
    /// The file written, when there is one.
    output: Option<String>,
    flavour: &'a str,
    /// The PDF/X level the file is made too, `x4`, when one was asked for.
    pdfx: Option<&'a str>,
    ok: bool,
    /// Why the file could not be read.
    unreadable: Option<String>,
    /// Why it cannot be made valid.
    reasons: Vec<String>,
    changes: Vec<Change>,
    /// How the file looks beside the original.
    look: Option<Look>,
}

pub(crate) fn run(o: &Repair, out: &mut dyn Write) -> Result<i32, Usage> {
    let flavour = Flavour::from_name(&o.flavour)
        .filter(|f| FLAVOURS.contains(&f.name))
        .ok_or_else(|| Usage(format!("--flavour {}: choose from {}", o.flavour, FLAVOURS.join(", "))))?;
    if let Some(level) = o.pdfx.as_deref().filter(|level| *level != "x4") {
        return Err(Usage(format!("--pdfx {level}: only x4 can be made")));
    }
    let real = |path: &Path| std::fs::canonicalize(path).ok();
    if real(&o.output).is_some_and(|output| real(&o.file) == Some(output)) {
        return Err(Usage(
            "--output is the file itself, which is never written over".to_owned(),
        ));
    }
    let profile = |path: &PathBuf| match std::fs::read(path) {
        Ok(data) if is_cmyk_profile(&data) => Ok(data),
        Ok(_) => Err(Usage(format!(
            "--cmyk-profile {}: not a CMYK output profile of ICC version 2 or 4",
            path.display()
        ))),
        Err(e) => Err(Usage(format!("--cmyk-profile {}: {}", path.display(), io_message(&e)))),
    };
    let font = |path: &PathBuf| {
        let usage = |why: String| Usage(format!("--font {}: {why}", path.display()));
        let data = std::fs::read(path).map_err(|e| usage(io_message(&e)))?;
        Font::read(&data).map_err(|why| usage(why.to_owned()))
    };
    let trim = o.trim_mm.as_deref().map(size).transpose()?;
    let print = o.pdfx.is_some().then(|| Print {
        condition: o.output_condition.clone(),
        trim,
        title: o.file.file_stem().map(|name| name.to_string_lossy().into_owned()),
    });
    let options = Options {
        flavour,
        cmyk_profile: o.cmyk_profile.as_ref().map(profile).transpose()?,
        fonts: o.font.iter().map(font).collect::<Result<_, _>>()?,
        print,
    };
    let bytes =
        std::fs::read(&o.file).map_err(|e| Failure::Unreadable(format!("cannot read the file: {}", io_message(&e))));
    let made = bytes.and_then(|bytes| {
        let made = repair(&bytes, &options, &Limits::default())?;
        let look = if made.changes.is_empty() {
            None
        } else {
            look(&bytes, &made.file)
        };
        Ok((made, look))
    });
    let mut report = Report {
        file: o.file.display().to_string(),
        output: None,
        flavour: flavour.name,
        pdfx: o.pdfx.as_deref(),
        ok: false,
        unreadable: None,
        reasons: Vec::new(),
        changes: Vec::new(),
        look: None,
    };
    let code = match made {
        Ok((Repaired { file, changes }, look)) => {
            report.look = look;
            write(&o.output, &file)
                .map_err(|e| Usage(format!("cannot write {}: {}", o.output.display(), io_message(&e))))?;
            (report.output, report.ok, report.changes) = (Some(o.output.display().to_string()), true, changes);
            PASS
        }
        Err(Failure::Unreadable(why)) => {
            report.unreadable = Some(why);
            REFUSED
        }
        Err(Failure::Refused(reasons)) => {
            report.reasons = reasons;
            FINDINGS
        }
    };
    let text = if o.json {
        serde_json::to_string_pretty(&report).unwrap_or_default() + "\n"
    } else {
        text(&report)
    };
    let _ = out.write_all(text.as_bytes());
    Ok(code)
}

/// Write the whole file or none of it: beside its place first, then into it.
fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(format!(".{}.tmp", std::process::id()));
    let beside = path.with_file_name(name);
    let done = std::fs::write(&beside, bytes).and_then(|()| std::fs::rename(&beside, path));
    if done.is_err() {
        let _ = std::fs::remove_file(&beside);
    }
    done
}

fn text(report: &Report<'_>) -> String {
    let mut lines = Vec::new();
    let made = if report.pdfx.is_some() { " and PDF/X-4" } else { "" };
    match &report.output {
        Some(output) if report.changes.is_empty() => {
            lines.push(format!(
                "{} is PDF/A-{}{made} already; {output} is a copy",
                report.file, report.flavour
            ));
        }
        Some(output) => lines.push(format!(
            "{} -> {output}, valid PDF/A-{}{made}",
            report.file, report.flavour
        )),
        None => lines.push(format!("{}: nothing written", report.file)),
    }
    lines.extend(report.unreadable.iter().map(|why| format!("  x {why}")));
    lines.extend(report.reasons.iter().map(|why| format!("  x {why}")));
    for Change { clause, what, count } in &report.changes {
        let times = if *count > 1 {
            format!(" ({count} times)")
        } else {
            String::new()
        };
        lines.push(format!("  - [{clause}] {what}{times}"));
    }
    if !report.changes.is_empty() {
        lines.extend(seen(report.look.as_ref()));
    }
    lines.join("\n") + "\n"
}

/// What the comparison of the pages before and after says.
fn seen(look: Option<&Look>) -> Vec<String> {
    let Some(look) = look else {
        return vec!["  ! how it looks beside the original is not known: the renderer cannot read both".to_owned()];
    };
    let mut lines = Vec::new();
    if !look.changed.is_empty() {
        let changed = look
            .changed
            .iter()
            .map(|(page, share)| format!("{page} ({:.1}%)", share * 100.0));
        let changed: Vec<String> = changed.collect();
        lines.push(format!(
            "  ! pages that look different from the original: {}",
            changed.join(", ")
        ));
    }
    if !look.unknown.is_empty() {
        let unknown: Vec<String> = look.unknown.iter().map(ToString::to_string).collect();
        lines.push(format!("  ! pages that could not be compared: {}", unknown.join(", ")));
    }
    if lines.is_empty() {
        lines.push(format!("  all {} pages look like the original", look.compared));
    }
    lines
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Look, seen};
    use crate::cli::tests::cli;
    use crate::repair::testing::{file, stream};

    /// A folder of its own for a test, gone after it.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("proof-pdf-repair-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn put(&self, name: &str, data: &[u8]) -> String {
            std::fs::write(self.0.join(name), data).unwrap();
            self.path(name)
        }

        fn path(&self, name: &str) -> String {
            self.0.join(name).display().to_string()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn press() -> Vec<u8> {
        crate::repair::testing::given().cmyk_profile.unwrap()
    }

    /// The exit code, and what is said on either stream.
    fn run(args: &[&str]) -> (i32, String) {
        let (code, out, err) = cli(&[&["repair"], args].concat());
        (code, out + &err)
    }

    #[test]
    fn a_file_is_repaired_once() {
        let folder = Folder::new("once");
        let given = folder.put(
            "a.pdf",
            &file(
                "",
                "/PresSteps << >> /Contents 4 0 R",
                &[&stream("", b"odd odd 0 0 9 9 re f")],
            ),
        );
        let (made, again) = (folder.path("b.pdf"), folder.path("c.pdf"));
        let (code, said) = run(&[&given, "-o", &made]);
        assert_eq!(code, 0, "{said}");
        assert!(
            said.starts_with(&format!("{given} -> {made}, valid PDF/A-2b\n  - [6.")),
            "{said}"
        );
        assert!(said.contains("  all 1 pages look like the original\n"), "{said}");
        assert!(
            said.contains("which readers pass over, is removed (2 times)\n"),
            "{said}"
        );
        let (code, said) = run(&[&made, "-o", &again]);
        assert_eq!(
            (code, said),
            (0, format!("{made} is PDF/A-2b already; {again} is a copy\n"))
        );
        assert_eq!(std::fs::read(&made).unwrap(), std::fs::read(&again).unwrap());
        // Nothing is left beside them.
        assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 3);
        let (_, said) = run(&[&given, "-o", &made, "--json", "--flavour", "3b"]);
        let said: serde_json::Value = serde_json::from_str(&said).unwrap();
        assert_eq!((&said["ok"], &said["flavour"]), (&true.into(), &"3b".into()));
        assert_eq!((&said["look"]["compared"], &said["output"]), (&1.into(), &made.into()));
        assert!(said["changes"].as_array().is_some_and(|all| !all.is_empty()));
    }

    #[test]
    fn a_file_is_made_for_print() {
        let folder = Folder::new("print");
        let given = folder.put(
            "Our job.pdf",
            &file("", "/Contents 4 0 R", &[&stream("", b"0 0 0 1 k 0 0 9 9 re f")]),
        );
        let profile = folder.put("p.icc", &press());
        let (made, again) = (folder.path("b.pdf"), folder.path("c.pdf"));
        let print = [
            "--pdfx",
            "x4",
            "--cmyk-profile",
            &profile,
            "--output-condition",
            "fogra39",
        ];
        let (code, said) = run(&[&[given.as_str(), "-o", &made, "--trim-mm", "25.4x25.4"], &print[..]].concat());
        assert!(
            code == 0 && said.starts_with(&format!("{given} -> {made}, valid PDF/A-2b and PDF/X-4\n")),
            "{code}: {said}"
        );
        for part in [
            "for the printing condition FOGRA39",
            "is called \"Our job\"",
            "the finished size given is put in the middle",
        ] {
            assert!(said.contains(part), "{part}: {said}");
        }
        let (code, said) = run(&[&made, "-o", &again, "--pdfx", "x4"]);
        assert_eq!(
            (code, said),
            (
                0,
                format!("{made} is PDF/A-2b and PDF/X-4 already; {again} is a copy\n")
            )
        );
        let (code, said) = run(&[&given, "-o", &again, "--pdfx", "x4", "--json"]);
        let said: serde_json::Value = serde_json::from_str(&said).unwrap();
        assert_eq!((code, &said["ok"], &said["pdfx"]), (1, &false.into(), &"x4".into()));
    }

    #[test]
    fn nothing_is_written_when_there_is_no_valid_file() {
        let folder = Folder::new("refused");
        let paint = stream("", b"BT /F 9 Tf (A) Tj ET");
        let font =
            "/Contents 4 0 R /Resources << /Font << /F << /Type /Font /Subtype /TrueType /BaseFont /Own >> >> >>";
        let given = folder.put("a.pdf", &file("", font, &[&paint]));
        let made = folder.path("b.pdf");
        let (code, said) = run(&[&given, "-o", &made]);
        assert_eq!(code, 1);
        assert!(
            said.starts_with(&format!("{given}: nothing written\n  x the font Own")),
            "{said}"
        );
        let (code, said) = run(&[&folder.put("c.pdf", b"none"), "-o", &made]);
        assert_eq!(code, 2);
        assert!(said.contains("c.pdf: nothing written\n  x "), "{said}");
        let (code, said) = run(&[&folder.path("d.pdf"), "-o", &made]);
        assert!(code == 2 && said.contains("cannot read the file: "), "{said}");
        assert!(!PathBuf::from(&made).exists());
    }

    #[test]
    fn options_that_cannot_be_are_usage_errors() {
        let folder = Folder::new("usage");
        let given = folder.put(
            "a.pdf",
            &file("", "/Contents 4 0 R", &[&stream("", b"0 0 0 1 k 0 0 9 9 re f")]),
        );
        let made = folder.path("b.pdf");
        let refused = |more: &[&str], why: &str| {
            let (code, said) = run(&[&[given.as_str(), "-o", &made], more].concat());
            assert!(code == 64 && said.contains(why), "{code}: {said}");
        };
        refused(&["--flavour", "1b"], "--flavour 1b: choose from 2b, 3b");
        refused(&["--pdfx", "x1a"], "--pdfx x1a: only x4 can be made");
        refused(&["--pdfx", "x4", "--trim-mm", "wide"], "wide");
        refused(&["--trim-mm", "9x9"], "--pdfx");
        refused(&["--output-condition", "FOGRA39"], "--pdfx");
        refused(
            &["--cmyk-profile", &given],
            "not a CMYK output profile of ICC version 2 or 4",
        );
        refused(&["--cmyk-profile", &made], "--cmyk-profile ");
        refused(&["--font", &given], "--font ");
        refused(&["--font", &made], "--font ");
        let (code, said) = run(&[&given, "-o", &given]);
        assert!(code == 64 && said.contains("--output is the file itself"), "{said}");
        let (code, said) = run(&[&given, "-o", &folder.path("none/b.pdf")]);
        assert!(code == 64 && said.contains("cannot write "), "{said}");
        // Ones that can.
        let profile = folder.put("p.icc", &press());
        let font = folder.put("f.ttf", crate::pdfa::fonts::tests::TTF);
        let (code, said) = run(&[&given, "-o", &made, "--cmyk-profile", &profile, "--font", &font]);
        assert!(code == 0 && said.contains("with the CMYK profile given"), "{said}");
    }

    #[test]
    fn how_the_pages_look_is_said() {
        let look = |changed: &[(usize, f64)], unknown: &[usize]| {
            seen(Some(&Look {
                compared: 9,
                changed: changed.to_vec(),
                unknown: unknown.to_vec(),
            }))
        };
        assert_eq!(look(&[], &[]), ["  all 9 pages look like the original"]);
        assert_eq!(
            look(&[(2, 0.015), (4, 1.0)], &[3]),
            [
                "  ! pages that look different from the original: 2 (1.5%), 4 (100.0%)",
                "  ! pages that could not be compared: 3"
            ]
        );
        assert!(seen(None)[0].contains("is not known"));
    }
}
