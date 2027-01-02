//! The `dieline` command: one PDF in; the same without the inks its cut and crease lines are in, and the lines as PDF and
//! DXF, out.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};

use super::args::Dieline;
use super::output::{FINDINGS, MAX_LISTED, PASS, REFUSED};
use super::repair::write;
use super::run::{Usage, io_message};
use crate::dieline::dxf::{Drawing, Pen};
use crate::dieline::{Split, split};
use crate::pipeline::Limits;
use crate::repair::Failure;

/// Finer than any machine cuts, and coarser than anyone wants, in millimetres.
const TOLERANCES: std::ops::RangeInclusive<f64> = 0.0001..=1.0;
const MOST_SCALE: f64 = 1000.0;
/// Stands for the page number in the name of a DXF, which has one page.
const PAGE: &str = "{page}";

/// What `--json` says.
#[derive(serde::Serialize)]
struct Report {
    file: String,
    ok: bool,
    /// Why the file could not be read.
    unreadable: Option<String>,
    /// Why its lines cannot be taken out.
    reasons: Vec<String>,
    inks: Vec<InkFacts>,
    /// How many empty paths and single points were passed over.
    ignored: usize,
    /// The file without the inks.
    print: Option<String>,
    lines: Vec<LinesFacts>,
    dxf: Vec<DxfFacts>,
}

#[derive(serde::Serialize)]
struct InkFacts {
    name: String,
    pen: u8,
    /// Its outlines on all pages.
    outlines: usize,
    /// How many of them are dashed in the PDF, which a DXF does not show.
    dashed: usize,
}

#[derive(serde::Serialize)]
struct LinesFacts {
    output: String,
    inks: Vec<String>,
}

/// A DXF, and what it takes to reckon its coordinates again.
#[derive(serde::Serialize)]
struct DxfFacts {
    output: String,
    page: u32,
    units: &'static str,
    origin: &'static str,
    scale: f64,
    tolerance_mm: f64,
    /// The page's width and height in the drawing.
    size: [f64; 2],
    /// Its finished size there: left, bottom, right and top.
    trim: Option<[f64; 4]>,
    layers: Vec<LayerFacts>,
}

#[derive(serde::Serialize)]
struct LayerFacts {
    ink: String,
    layer: String,
    pen: u8,
    closed: usize,
    open: usize,
}

/// Each of `files` with the inks that go into it: one file takes all, and as many files as inks one each.
fn shared<'a>(files: &'a [PathBuf], inks: usize, option: &str) -> Result<Vec<(&'a Path, Vec<usize>)>, Usage> {
    match files {
        [one] => Ok(vec![(one, (0..inks).collect())]),
        _ if files.is_empty() || files.len() == inks => Ok(files
            .iter()
            .zip(0..)
            .map(|(file, ink)| (file.as_path(), vec![ink]))
            .collect()),
        _ => Err(Usage(format!(
            "{option} is given {} times for {inks} inks: give it once for all of them, or once for each --ink, in the \
             same order",
            files.len()
        ))),
    }
}

/// The numbers of the pens, in the order of the inks.
fn pens(o: &Dieline) -> Result<Vec<u8>, Usage> {
    if o.pen.is_empty() {
        return Ok((1..=u8::MAX).take(o.ink.len()).collect());
    }
    if o.pen.len() == o.ink.len() {
        return Ok(o.pen.clone());
    }
    Err(Usage(format!(
        "--pen is given {} times for {} inks: give one for each --ink, in the same order, or none",
        o.pen.len(),
        o.ink.len()
    )))
}

/// A file to write.
type Output = (PathBuf, Vec<u8>);

pub(crate) fn run(o: &Dieline, out: &mut dyn Write) -> Result<i32, Usage> {
    let pens = pens(o)?;
    if pens.len() < o.ink.len() {
        return Err(Usage(format!("at most {} inks", u8::MAX)));
    }
    if o.ink.iter().collect::<BTreeSet<_>>().len() < o.ink.len() {
        return Err(Usage("an --ink is given twice".to_owned()));
    }
    if !(o.scale > 0.0 && o.scale <= MOST_SCALE) {
        return Err(Usage(format!(
            "--scale must be more than 0 and at most {MOST_SCALE}, got {}",
            o.scale
        )));
    }
    if !TOLERANCES.contains(&o.tolerance_mm) {
        let (least, most) = TOLERANCES.into_inner();
        return Err(Usage(format!(
            "--tolerance-mm must be from {least} to {most}, got {}",
            o.tolerance_mm
        )));
    }
    let lines = shared(&o.lines, o.ink.len(), "--lines")?;
    let drawings = shared(&o.dxf, o.ink.len(), "--dxf")?;
    if o.print.is_none() && lines.is_empty() && drawings.is_empty() {
        return Err(Usage("nothing to write: give --print, --lines or --dxf".to_owned()));
    }
    let mut report = Report {
        file: o.file.display().to_string(),
        ok: false,
        unreadable: None,
        reasons: Vec::new(),
        inks: Vec::new(),
        ignored: 0,
        print: None,
        lines: Vec::new(),
        dxf: Vec::new(),
    };
    let made = std::fs::read(&o.file)
        .map_err(|e| Failure::Unreadable(format!("cannot read the file: {}", io_message(&e))))
        .and_then(|bytes| split(&bytes, &o.ink, &Limits::default()))
        .and_then(|split| outputs(o, &split, &pens, &lines, &drawings, &mut report));
    let code = match made {
        Ok(files) => {
            save(&o.file, &files)?;
            report.ok = true;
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
    if !report.ok {
        (report.print, report.lines, report.dxf) = (None, Vec::new(), Vec::new());
    }
    let text = if o.json {
        serde_json::to_string_pretty(&report).unwrap_or_default() + "\n"
    } else {
        text(&report)
    };
    let _ = out.write_all(text.as_bytes());
    Ok(code)
}

/// Every file asked for, and what `report` says of them.
fn outputs(
    o: &Dieline,
    split: &Split,
    pens: &[u8],
    lines: &[(&Path, Vec<usize>)],
    drawings: &[(&Path, Vec<usize>)],
    report: &mut Report,
) -> Result<Vec<Output>, Failure> {
    let all: Vec<Pen<'_>> = o
        .ink
        .iter()
        .zip(pens)
        .enumerate()
        .map(|(ink, (name, number))| Pen {
            ink,
            name,
            number: *number,
        })
        .collect();
    let of = |inks: &[usize]| -> Vec<Pen<'_>> { all.iter().filter(|pen| inks.contains(&pen.ink)).copied().collect() };
    report.ignored = split.ignored;
    report.inks = all
        .iter()
        .map(|pen| {
            let (outlines, dashed) = split.count(pen.ink);
            InkFacts {
                name: pen.name.to_owned(),
                pen: pen.number,
                outlines,
                dashed,
            }
        })
        .collect();
    let mut files = Vec::new();
    if let Some(print) = &o.print {
        report.print = Some(print.display().to_string());
        files.push((print.clone(), split.print.clone()));
    }
    for (path, inks) in lines {
        report.lines.push(LinesFacts {
            output: path.display().to_string(),
            inks: of(inks).iter().map(|pen| pen.name.to_owned()).collect(),
        });
        files.push((path.to_path_buf(), split.pdf(inks)));
    }
    for (path, inks) in drawings {
        let named = path.to_string_lossy();
        let mut pages = split.pages_of(inks);
        if pages.len() > 1 && !named.contains(PAGE) {
            let pages: Vec<String> = pages.iter().map(ToString::to_string).collect();
            return Err(Failure::Refused(vec![format!(
                "there are lines on pages {}, and a DXF has one page: put {PAGE} in the name given to --dxf",
                pages.join(", ")
            )]));
        }
        if pages.is_empty() {
            pages.insert(1);
        }
        for page in pages {
            let pens = of(inks);
            let Drawing {
                file,
                size,
                trim,
                layers,
            } = split.dxf(page, &pens, o.scale, o.tolerance_mm)?;
            let path = if named.contains(PAGE) {
                PathBuf::from(named.replace(PAGE, &page.to_string()))
            } else {
                path.to_path_buf()
            };
            report.dxf.push(DxfFacts {
                output: path.display().to_string(),
                page,
                units: "mm",
                origin: "bottom-left corner of the media box of the page as it is seen, y up",
                scale: o.scale,
                tolerance_mm: o.tolerance_mm,
                size,
                trim,
                layers: pens
                    .iter()
                    .zip(layers)
                    .map(|(pen, layer)| LayerFacts {
                        ink: pen.name.to_owned(),
                        layer: layer.name,
                        pen: pen.number,
                        closed: layer.closed,
                        open: layer.open,
                    })
                    .collect(),
            });
            files.push((path, file));
        }
    }
    Ok(files)
}

/// Write `files`, unless two are one or one is the file they are made from.
fn save(source: &Path, files: &[Output]) -> Result<(), Usage> {
    let real = |path: &Path| std::fs::canonicalize(path).ok();
    let source = real(source);
    let mut taken = BTreeSet::new();
    for (path, _) in files {
        if real(path).is_some_and(|path| Some(path) == source) {
            return Err(Usage(format!(
                "{} is the file itself, which is never written over",
                path.display()
            )));
        }
        if !taken.insert(path) {
            return Err(Usage(format!("{} is given for two files", path.display())));
        }
    }
    for (path, bytes) in files {
        write(path, bytes).map_err(|e| Usage(format!("cannot write {}: {}", path.display(), io_message(&e))))?;
    }
    Ok(())
}

fn text(report: &Report) -> String {
    let mut lines = Vec::new();
    if report.ok {
        lines.push(report.file.clone());
    } else {
        lines.push(format!("{}: nothing written", report.file));
    }
    lines.extend(report.unreadable.iter().map(|why| format!("  x {why}")));
    lines.extend(report.reasons.iter().take(MAX_LISTED).map(|why| format!("  x {why}")));
    if let Some(more) = report.reasons.len().checked_sub(MAX_LISTED).filter(|more| *more > 0) {
        lines.push(format!("  x and {more} more"));
    }
    if report.ok {
        for ink in &report.inks {
            let dashed = match ink.dashed {
                0 => String::new(),
                dashed => format!(", dashed: {dashed} (solid in a DXF)"),
            };
            lines.push(format!(
                "  - {}: pen {}, outlines: {}{dashed}",
                ink.name, ink.pen, ink.outlines
            ));
        }
        if report.ignored > 0 {
            lines.push(format!(
                "  - empty paths and single points passed over: {}",
                report.ignored
            ));
        }
        lines.extend(report.print.iter().map(|path| format!("  -> {path}, without the inks")));
        lines.extend(
            report
                .lines
                .iter()
                .map(|own| format!("  -> {}, lines of {}", own.output, own.inks.join(", "))),
        );
        for own in &report.dxf {
            let layers: Vec<String> = own.layers.iter().map(|l| format!("{} ({})", l.layer, l.pen)).collect();
            let [wide, high] = own.size;
            lines.push(format!(
                "  -> {}, page {}, {wide:.3} x {high:.3} mm, layers {}",
                own.output,
                own.page,
                layers.join(", ")
            ));
        }
    }
    lines.join("\n") + "\n"
}

#[cfg(test)]
mod tests;
