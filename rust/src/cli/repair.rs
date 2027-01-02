//! The `repair` command: one PDF in, one that is valid PDF/A, and PDF/X if asked for, out, and what was changed.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::args::Repair;
use super::output::{FINDINGS, PASS, REFUSED};
use super::run::{Usage, io_message, size};
use super::tools::peak_ink;
use crate::findings::{Finding, Level};
use crate::pdfa::Flavour;
use crate::pipeline::Limits;
use crate::repair::{
    Change, Colours, Failure, Font, Look, Options, Print, Repaired, is_cmyk_profile, look, missing_fonts, repair,
};

/// The flavours a file can be made valid as.
const FLAVOURS: [&str; 2] = ["2b", "3b"];
/// The levels of PDF/X a file can be made.
const LEVELS: [Level; 3] = [Level::X4, Level::X1a2001, Level::X32002];
/// The resolutions of pictures of transparency: from what still shows no dots to what no press shows.
const LEAST_DPI: f64 = 150.0;
const MOST_DPI: f64 = 1200.0;
const MOST_IMAGE_DPI: f64 = 2400.0;
/// Wider than any press asks for as the least, in points.
const MOST_STROKE: f64 = 3.0;
/// More than any press asks for, in millimetres: a number beyond it is a slip, such as points.
const MOST_BLEED: f64 = 50.0;

/// Less than any press asks for, in percent: below it dark colours are no more what they were.
const LEAST_INK: f64 = 150.0;

/// What `--json` says.
#[derive(serde::Serialize)]
struct Report<'a> {
    file: String,
    /// The file written, when there is one.
    output: Option<String>,
    flavour: &'a str,
    /// The PDF/X level the file is made too, when one was asked for.
    pdfx: Option<&'a str>,
    ok: bool,
    /// Why the file could not be read.
    unreadable: Option<String>,
    /// Why it cannot be made valid.
    reasons: Vec<String>,
    changes: Vec<Change>,
    /// How the file looks beside the original.
    look: Option<Look>,
    ink: Option<Ink>,
}

/// The ink of the file made, as Ghostscript measures it.
#[derive(serde::Serialize)]
struct Ink {
    /// The most there is to be, in percent.
    limit: f64,
    /// Where there is more, or why that is not known.
    findings: Vec<Finding>,
}

/// How long the measuring of the ink may take.
const PATIENCE: Duration = Duration::from_mins(15);

/// What is asked for print, if anything is.
fn print(o: &Repair) -> Result<Option<Print>, Usage> {
    let level = |named: &str| {
        let level = Level::from_name(named).filter(|level| LEVELS.contains(level));
        let names = LEVELS.map(Level::name).join(", ");
        level.ok_or_else(|| Usage(format!("--pdfx {named}: choose from {names}")))
    };
    let level = o.pdfx.as_deref().map(level).transpose()?;
    if let Some(dpi) = o.flatten_dpi.filter(|dpi| !(LEAST_DPI..=MOST_DPI).contains(dpi)) {
        return Err(Usage(format!(
            "--flatten-dpi must be from {LEAST_DPI} to {MOST_DPI}, got {dpi}"
        )));
    }
    if let Some(mm) = o.add_bleed.filter(|mm| !(*mm > 0.0 && *mm <= MOST_BLEED)) {
        return Err(Usage(format!(
            "--add-bleed must be more than 0 and at most {MOST_BLEED} mm, got {mm}"
        )));
    }
    if let Some(ink) = o.max_ink.filter(|ink| !(LEAST_INK..=400.0).contains(ink)) {
        return Err(Usage(format!(
            "--max-ink must be from {LEAST_INK} to 400 percent, got {ink}"
        )));
    }
    if let Some(width) = o.min_stroke_pt.filter(|width| !(*width > 0.0 && *width <= MOST_STROKE)) {
        return Err(Usage(format!(
            "--min-stroke-pt must be more than 0 and at most {MOST_STROKE}, got {width}"
        )));
    }
    if let Some(dpi) = o.max_dpi.filter(|dpi| !(LEAST_DPI..=MOST_IMAGE_DPI).contains(dpi)) {
        return Err(Usage(format!(
            "--max-dpi must be from {LEAST_DPI} to {MOST_IMAGE_DPI}, got {dpi}"
        )));
    }
    let trim = o.trim_mm.as_deref().map(size).transpose()?;
    Ok(level.map(|level| Print {
        level,
        flatten_dpi: o.flatten_dpi.unwrap_or_default(),
        condition: o.output_condition.clone(),
        trim,
        colours: match (o.to_cmyk, o.to_gray) {
            (true, _) => Some(Colours::Cmyk),
            (_, true) => Some(Colours::Grey),
            _ => None,
        },
        max_ink: o.max_ink,
        bleed: o.add_bleed,
        knock_out_white: o.knock_out_white,
        min_stroke: o.min_stroke_pt,
        max_dpi: o.max_dpi,
        remove_marks: o.remove_marks,
        title: o.file.file_stem().map(|name| name.to_string_lossy().into_owned()),
    }))
}

/// What is asked for.
fn options(o: &Repair) -> Result<Options, Usage> {
    let flavour = Flavour::from_name(&o.flavour)
        .filter(|f| FLAVOURS.contains(&f.name))
        .ok_or_else(|| Usage(format!("--flavour {}: choose from {}", o.flavour, FLAVOURS.join(", "))))?;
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
    Ok(Options {
        flavour,
        cmyk_profile: o.cmyk_profile.as_ref().map(profile).transpose()?,
        fonts: o.font.iter().map(font).collect::<Result<_, _>>()?,
        print: print(o)?,
    })
}

pub(crate) fn run(o: &Repair, out: &mut dyn Write) -> Result<i32, Usage> {
    let mut options = options(o)?;
    let flavour = options.flavour;
    let real = |path: &Path| std::fs::canonicalize(path).ok();
    if real(&o.output).is_some_and(|output| real(&o.file) == Some(output)) {
        return Err(Usage(
            "--output is the file itself, which is never written over".to_owned(),
        ));
    }
    let bytes =
        std::fs::read(&o.file).map_err(|e| Failure::Unreadable(format!("cannot read the file: {}", io_message(&e))));
    let mut barred = Vec::new();
    if let Ok(bytes) = &bytes
        && !o.font_dir.is_empty()
    {
        let wanted = missing_fonts(bytes, flavour);
        for folder in &o.font_dir {
            let found = fonts_in(folder, &wanted)
                .map_err(|e| Usage(format!("--font-dir {}: {}", folder.display(), io_message(&e))))?;
            for (path, font) in found {
                match font {
                    Ok(font) => options.fonts.push(font),
                    Err(why) => barred.push(format!("{} is not used: {why}", path.display())),
                }
            }
        }
    }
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
        ink: None,
    };
    let code = match made {
        Ok((Repaired { file, changes }, look)) => {
            report.look = look;
            write(&o.output, &file)
                .map_err(|e| Usage(format!("cannot write {}: {}", o.output.display(), io_message(&e))))?;
            // Colours have no more of it, and what is printed over them may add to that.
            report.ink = o.max_ink.map(|limit| Ink {
                limit,
                findings: peak_ink(&o.gs, &o.output, limit, None, PATIENCE).findings,
            });
            (report.output, report.ok, report.changes) = (Some(o.output.display().to_string()), true, changes);
            PASS
        }
        Err(Failure::Unreadable(why)) => {
            report.unreadable = Some(why);
            REFUSED
        }
        Err(Failure::Refused(reasons)) => {
            report.reasons = reasons;
            report.reasons.extend(barred);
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

/// The fonts in `folder`, and in the folders in it, that have a name of `wanted`, or why each cannot be used.
fn fonts_in(folder: &Path, wanted: &BTreeSet<String>) -> std::io::Result<Vec<(PathBuf, Result<Font, &'static str>)>> {
    let mut found = Vec::new();
    let mut entries: Vec<std::fs::DirEntry> = std::fs::read_dir(folder)?.flatten().collect();
    entries.sort_by_key(std::fs::DirEntry::path);
    for entry in entries {
        let path = entry.path();
        let kind = path.extension().map(|e| e.to_string_lossy().to_lowercase());
        // Not through a link, which may lead back.
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            // One that may not be read has nothing for us.
            found.extend(fonts_in(&path, wanted).unwrap_or_default());
        } else if matches!(kind.as_deref(), Some("ttf" | "otf" | "ttc" | "otc")) && !wanted.is_empty() {
            let fonts = Font::named(&std::fs::read(&path).unwrap_or_default(), wanted);
            found.extend(fonts.into_iter().map(|font| (path.clone(), font)));
        }
    }
    Ok(found)
}

/// Write the whole file or none of it: beside its place first, then into it.
pub(super) fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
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
    let made = report.pdfx.and_then(Level::from_name).and_then(Level::title);
    let made = made.map_or_default(|title| format!(" and {title}"));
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
    lines.extend(report.ink.iter().flat_map(inked));
    lines.join("\n") + "\n"
}

/// What the measuring of the ink says.
fn inked(ink: &Ink) -> Vec<String> {
    if ink.findings.is_empty() {
        return vec![format!(
            "  no page has more ink than {}%, as Ghostscript measures it",
            ink.limit
        )];
    }
    let on = |finding: &Finding| finding.page.map_or_default(|page| format!("page {page}: "));
    let lines = ink.findings.iter();
    lines
        .map(|finding| format!("  ! {}{}", on(finding), finding.message))
        .collect()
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

    use super::{Finding, Ink, Look, inked, seen};
    use crate::cli::tests::cli;
    use crate::findings::{Location, TAC};
    use crate::repair::testing::{barred, file, stream};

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
    fn colours_and_ink_are_seen_to_where_asked() {
        let folder = Folder::new("colour");
        let content = stream("", b"1 0 0 rg 0 0 9 9 re f /G gs 0 0 1 rg 3 3 9 9 re f");
        let page = "/Contents 4 0 R /Resources << /ExtGState << /G << /ca 0.5 >> >> >>";
        let given = folder.put("a.pdf", &file("", page, &[&content]));
        let profile = folder.put("p.icc", &crate::repair::testing::press());
        let output = folder.path("b.pdf");
        let make = |more: &[&str]| {
            let print = ["--cmyk-profile", &profile, "--output-condition", "FOGRA39"];
            run(&[&[given.as_str(), "-o", &output], &print[..], more].concat())
        };
        let (code, said) = make(&["--pdfx", "x1a-2001"]);
        assert!(code == 1 && said.contains("--to-cmyk or --to-gray"), "{said}");
        let (code, said) = make(&["--pdfx", "x1a-2001", "--to-gray", "--flatten-dpi", "150"]);
        assert!(
            code == 0 && said.contains("PDF/X-1a:2001\n") && said.contains("now in grey"),
            "{said}"
        );
        let ink = |gs: &str| make(&["--pdfx", "x4", "--to-cmyk", "--max-ink", "240", "--gs", gs]);
        let (code, said) = ink("/nonexistent/gs");
        assert!(
            code == 0 && said.contains("  ! Ghostscript not found (/nonexistent/gs)"),
            "{said}"
        );
        // One that says that there are no pages, and so none with too much.
        let (code, said) = ink("true");
        assert!(code == 0 && said.contains("  ! Ghostscript could not"), "{said}");
    }

    #[test]
    fn the_ink_measured_is_said() {
        let finding = |page: u32| Finding::new(TAC, "too much").at(vec![Location::Page(page)]);
        let said = |findings: Vec<Finding>| inked(&Ink { limit: 240.0, findings });
        assert_eq!(said(vec![finding(2)]), ["  ! page 2: too much"]);
        assert_eq!(
            said(Vec::new()),
            ["  no page has more ink than 240%, as Ghostscript measures it"]
        );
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
    fn a_missing_font_is_looked_for_in_a_folder() {
        let folder = Folder::new("fonts");
        let program = crate::pdfa::fonts::tests::TTF;
        let name = read_fonts::TableProvider::name(&read_fonts::FontRef::new(program).unwrap()).unwrap();
        let record = name.name_record().iter().find(|r| r.name_id().to_u16() == 6).unwrap();
        let name = record.string(name.string_data()).unwrap().to_string();
        let paint = stream("", b"BT /F 9 Tf (A) Tj ET");
        let page = format!(
            "/Contents 4 0 R /Resources << /Font << /F << /Type /Font /Subtype /TrueType /BaseFont /{name} >> >> >>"
        );
        let given = folder.put("a.pdf", &file("", &page, &[&paint]));
        let made = folder.path("b.pdf");
        let fonts = folder.path("fonts");
        let asked = [given.as_str(), "-o", &made, "--font-dir", &fonts];
        let (code, said) = run(&asked);
        assert!(code == 64 && said.contains("--font-dir "), "{said}");
        std::fs::create_dir_all(folder.path("fonts/deeper")).unwrap();
        folder.put("fonts/deeper/notes.txt", b"no font");
        let (code, said) = run(&asked);
        assert!(code == 1 && said.contains("--font-dir DIR"), "{said}");
        // One that may not be embedded is told of.
        folder.put("fonts/a.ttf", &barred(program));
        let (code, said) = run(&asked);
        assert!(
            code == 1 && said.contains("a.ttf is not used: its licence bits"),
            "{said}"
        );
        folder.put("fonts/deeper/b.TTF", program);
        let (code, said) = run(&asked);
        assert!(
            code == 0 && said.contains(&format!("is embedded: {name}, as given")),
            "{said}"
        );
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
        refused(&["--pdfx", "x1a"], "--pdfx x1a: choose from x4, x1a-2001, x3-2002");
        refused(&["--to-cmyk"], "--pdfx");
        refused(&["--pdfx", "x4", "--max-ink", "240"], "--to-cmyk");
        refused(
            &["--pdfx", "x4", "--to-cmyk", "--max-ink", "100"],
            "--max-ink must be from 150 to 400 percent, got 100",
        );
        refused(
            &["--pdfx", "x3-2002", "--flatten-dpi", "72"],
            "--flatten-dpi must be from 150 to 1200, got 72",
        );
        refused(&["--pdfx", "x4", "--trim-mm", "wide"], "wide");
        refused(&["--trim-mm", "9x9"], "--pdfx");
        refused(&["--add-bleed", "3"], "--pdfx");
        for bleed in ["0", "51", "nan"] {
            refused(
                &["--pdfx", "x4", "--add-bleed", bleed],
                "--add-bleed must be more than 0",
            );
        }
        refused(
            &["--pdfx", "x4", "--min-stroke-pt", "0"],
            "--min-stroke-pt must be more than 0",
        );
        refused(
            &["--pdfx", "x4", "--min-stroke-pt", "99"],
            "--min-stroke-pt must be more than 0",
        );
        refused(
            &["--pdfx", "x4", "--max-dpi", "72"],
            "--max-dpi must be from 150 to 2400",
        );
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
