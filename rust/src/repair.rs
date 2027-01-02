//! Turning a PDF into one that is valid PDF/A, or saying why it cannot be.
//!
//! The document is read as the PDF/A checks read it, changed in place (`draft`), written whole by the writer, and judged
//! by the same checks: a file that does not pass them is never handed over. Each change is written down with the clause
//! that asks for it.

use std::collections::BTreeSet;

use crate::document::{Buffer, Document, Object, Value};
use crate::filters::Decoded;
use crate::findings::Level;
use crate::pdfa::{self, Flavour};
use crate::pipeline::Limits;
use crate::syntax;
use crate::writer::{Writer, string};

use draft::Draft;

pub use fonts::Font;

mod colour;
mod content;
pub(crate) mod draft;
mod fonts;
mod image;
mod interactive;
mod metadata;
mod pdfx;
mod recover;
mod structure;

/// What to make of a file.
#[derive(Clone, Debug)]
pub struct Options {
    /// What it has to be valid as.
    pub flavour: Flavour,
    /// The ICC profile to give CMYK in a file that does not say what its CMYK is: an output profile of version 2 or 4.
    pub cmyk_profile: Option<Vec<u8>>,
    /// Fonts to embed where the file names them and does not have them.
    pub fonts: Vec<Font>,
    /// Make it PDF/X too, for printing.
    pub print: Option<Print>,
}

/// What a PDF/X file has to say and this one may not. Where the file says otherwise of its printing condition, it is
/// refused.
#[derive(Clone, Debug, Default)]
pub struct Print {
    /// What to make it: PDF/X-4, PDF/X-1a:2001 or PDF/X-3:2002.
    pub level: Level,
    /// The printing condition that [`Options::cmyk_profile`] is of, as the ICC's registry names it: `FOGRA39`.
    pub condition: Option<String>,
    /// The finished width and height, in millimetres, of pages that do not state theirs.
    pub trim: Option<(f64, f64)>,
    /// The colours everything is to be printed in; `None` to leave them as they are.
    pub colours: Option<Colours>,
    /// With `colours`, the most ink there may be at a place, in percent, a full layer of one ink being 100.
    pub max_ink: Option<f64>,
    /// The bleed every page is to have, in millimetres: where it has less, its edges are mirrored outwards.
    pub bleed: Option<f64>,
    /// The resolution, in dots per inch, of the pictures that a level without transparency has in the places where it
    /// shows and cannot be had otherwise; 0 for 300.
    pub flatten_dpi: f64,
    /// Whether white that is set to overprint, and would not show, is to cover what is under it.
    pub knock_out_white: bool,
    /// The least width of a line, in points: thinner ones are made that wide.
    pub min_stroke: Option<f64>,
    /// The most dots per inch of an image: finer ones are made that, where it saves anything.
    pub max_dpi: Option<f64>,
    /// Whether pages are to be cut to their bleed, without the marks around it.
    pub remove_marks: bool,
    /// What to call a document that has no title.
    pub title: Option<String>,
}

impl Print {
    /// Whether it asks for something of a file that is valid already.
    fn changes_more(&self) -> bool {
        let sizes = [self.bleed, self.min_stroke, self.max_dpi];
        self.colours.is_some() || self.knock_out_white || self.remove_marks || sizes.iter().any(Option::is_some)
    }
}

/// What a file is to be printed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Colours {
    /// Cyan, magenta, yellow and black, by the profile of the printing condition; what is grey in black alone.
    Cmyk,
    /// Black alone.
    Grey,
}

/// Something that was changed.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Change {
    /// The clause of ISO 19005-2 that asks for it, or that of ISO 15930-7, -1 or -3 with `X-4`, `X-1a` or `X-3` before it;
    /// `asked` for what an option asked for.
    pub clause: String,
    /// What was done, in words.
    pub what: String,
    /// How many times.
    pub count: usize,
}

/// How a repaired file looks beside the original, as one renderer shows both.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct Look {
    /// How many pages were compared.
    pub compared: usize,
    /// The pages that look different, counted from 1, and how much of each does, from 0 to 1.
    pub changed: Vec<(usize, f64)>,
    /// The pages that could not be compared.
    pub unknown: Vec<usize>,
}

/// Compare how `before` and `after` look; `None` when the renderer cannot read one of them.
#[cfg(feature = "preview")]
#[must_use]
pub fn look(before: &[u8], after: &[u8]) -> Option<Look> {
    /// Fine enough for a word to show, and small enough for long files.
    const DPI: f64 = 40.0;
    /// The share of a page that may differ with nobody seeing it.
    const UNSEEN: f64 = 0.002;
    let plain = || {
        let limits = Limits {
            lenient: true,
            ..Limits::default()
        };
        let read = opened(before, &limits).ok();
        read.and_then(|(doc, _)| write(&doc).ok())
    };
    let shares = crate::preview::compare(before, after, DPI, plain).ok()?;
    let mut look = Look::default();
    for (page, share) in (1..).zip(shares) {
        match share {
            None => look.unknown.push(page),
            Some(share) => {
                look.compared += 1;
                if share > UNSEEN {
                    look.changed.push((page, (share * 1000.0).round() / 1000.0));
                }
            }
        }
    }
    Some(look)
}

/// A file that is valid PDF/A, and PDF/X where that was asked for.
#[derive(Debug)]
pub struct Repaired {
    /// The file: the one that was given, byte for byte, when that was valid already.
    pub file: Vec<u8>,
    /// What was changed; nothing in a file that was valid already.
    pub changes: Vec<Change>,
}

/// Why there is no valid file.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    /// The file could not be read.
    Unreadable(String),
    /// It cannot be made valid without losing something, or without something it lacks: what.
    Refused(Vec<String>),
}

/// Whether [`Options::cmyk_profile`] can be `profile`.
#[must_use]
pub fn is_cmyk_profile(profile: &[u8]) -> bool {
    let read = pdfa::doc::Profile::of(profile, None);
    read.is_allowed(true) && read.space.as_deref() == Some("CMYK")
}

/// The names of the fonts that `bytes` sets text in and does not have, to look for before [`repair`]; none for a file that
/// cannot be read.
#[must_use]
pub fn missing_fonts(bytes: &[u8], flavour: Flavour) -> BTreeSet<String> {
    let limits = Limits {
        lenient: true,
        ..Limits::default()
    };
    let read = opened(bytes, &limits).ok();
    read.map_or_default(|(doc, _)| {
        let mut draft = Draft::new(doc);
        structure::streams(&mut draft);
        structure::page_tree(&mut draft);
        fonts::lacking(&mut draft, flavour)
    })
}

/// Make `bytes` valid PDF/A, and PDF/X where `options` ask for it.
///
/// # Errors
/// When the file cannot be read, or cannot be made valid.
pub fn repair(bytes: &[u8], options: &Options, limits: &Limits) -> Result<Repaired, Failure> {
    let strict = limits;
    let limits = Limits {
        lenient: true,
        ..*limits
    };
    let flavour = options.flavour;
    let (print, cmyk) = (options.print.as_ref(), options.cmyk_profile.as_deref());
    let left = |file: &[u8]| -> Vec<String> {
        let left = pdfa::verify(file, flavour, &limits);
        let mut left: Vec<String> = left.into_iter().map(|f| explained(f.message)).collect();
        if let Some(print) = print.filter(|_| left.is_empty()) {
            left = pdfx::left(file, print.level, strict);
        }
        left
    };
    let asked = print.is_some_and(Print::changes_more);
    let valid = left(bytes).is_empty();
    let same = || Repaired {
        file: bytes.to_vec(),
        changes: Vec::new(),
    };
    if valid && !asked {
        // What is said of the printing condition may still be something else than the file says.
        let doc = print.zip(Document::open(bytes, &limits).ok());
        let refused = doc.map_or_default(|(print, doc)| {
            let mut draft = Draft::new(doc);
            pdfx::condition(&mut draft, cmyk, print);
            draft.refused
        });
        if !refused.is_empty() {
            return Err(Failure::Refused(refused));
        }
        return Ok(same());
    }
    let (doc, recovered) = opened(bytes, &limits)?;
    let lost = unreadable(&doc);
    if !lost.is_empty() {
        let lost = lost.iter().map(|num| format!("object {num} cannot be read"));
        return Err(Failure::Refused(lost.collect()));
    }
    let mut draft = Draft::new(doc);
    // First, as the survey sees nothing in data that is in a filter PDF/A has not, nor on a page it does not come to, and
    // asks no meaning for colours a wrong output intent gives one.
    structure::streams(&mut draft);
    structure::page_tree(&mut draft);
    if let Some(print) = print {
        pdfx::condition(&mut draft, cmyk, print);
        colour::bad_intents(&mut draft, b"GTS_PDFX");
        pdfx::device_cmyk(&mut draft);
    } else {
        colour::bad_intents(&mut draft, b"GTS_PDFA1");
    }
    let mut survey = pdfa::survey(&draft.doc, flavour);
    if let Some(recovered) = recovered {
        recovered.said(&mut draft);
    }
    structure::mend(&mut draft, &survey);
    if print.is_some() {
        pdfx::screen(&mut draft);
    }
    interactive::mend(&mut draft, flavour.part, &mut survey.rules);
    if let Some(print) = print {
        pdfx::painted(&mut draft);
        pdfx::boxes(&mut draft, print);
    }
    image::mend(&mut draft, &mut survey.rules);
    if print.is_some() {
        pdfx::one_colour(&mut draft);
    }
    content::mend(&mut draft, &survey);
    let mut rgb = BTreeSet::new();
    let plated = print.filter(|print| print.colours.is_some()).map(|print| {
        rgb = pdfx::plates(&mut draft, print);
        pdfa::survey(&draft.doc, flavour)
    });
    colour::mend(&mut draft, plated.as_ref().unwrap_or(&survey), cmyk, print.is_some());
    fonts::mend(&mut draft, flavour, &survey.rules, &options.fonts, print.is_some());
    if print.is_some() {
        pdfx::one_cmap(&mut draft);
    }
    if let Some(print) = print {
        pdfx::last(&mut draft, print, &rgb);
    }
    if !draft.refused.is_empty() {
        return Err(Failure::Refused(draft.refused));
    }
    if valid && draft.changes().is_empty() {
        return Ok(same());
    }
    metadata::mend(&mut draft, flavour, print);
    let file = write(&draft.doc).map_err(Failure::Refused)?;
    let left = left(&file);
    if !left.is_empty() {
        return Err(Failure::Refused(left));
    }
    // What rewriting the file mended by itself.
    draft.note("6.1", "the file is written anew, without what nothing refers to");
    let mut changes = draft.changes();
    if let Some(print) = print {
        pdfx::cited(print.level, &mut changes);
    }
    Ok(Repaired { file, changes })
}

/// The document, and how it was recovered if it does not open as it is.
fn opened(bytes: &[u8], limits: &Limits) -> Result<(Document, Option<recover::Recovered>), Failure> {
    let has_pages = |doc: &Document| !doc.pages().is_empty();
    let why = match Document::open(bytes, limits) {
        Ok(mut doc) if has_pages(&doc) => {
            let misled = recover::misleads(bytes, limits, &doc);
            if misled || !unreadable(&doc).is_empty() {
                let found = recover::recover(bytes, limits, true).ok();
                let found = found.and_then(|found| Document::open(&found.file, limits).ok().map(|doc| (doc, found)));
                if let Some((doc, found)) = found.filter(|(doc, _)| has_pages(doc) && unreadable(doc).is_empty()) {
                    return Ok((doc, Some(found)));
                }
            }
            if misled {
                return Err(Failure::Refused(vec![
                    "the cross-reference table leads to other objects than it says".to_owned(),
                ]));
            }
            let elsewhere = |(num, object, range, buffer): (u32, &Object, Option<(usize, usize)>, Buffer)| {
                let length = object.dict()?.get(b"Length").and_then(|o| doc.resolve(o));
                let length = length.and_then(Object::integer);
                let (start, _) = range.filter(|_| buffer == Buffer::File)?;
                Some((num, recover::elsewhere(doc.file(), start, length)?.to_vec()))
            };
            let late: Vec<(u32, Vec<u8>)> = doc.objects().filter_map(elsewhere).collect();
            for (num, data) in late {
                doc.set_data(num, data);
            }
            return Ok((doc, None));
        }
        Ok(_) => "it has no pages".to_owned(),
        Err(refusal) => refusal.message,
    };
    for search in [false, true] {
        match recover::recover(bytes, limits, search) {
            Ok(recovered) => {
                if let Ok(doc) = Document::open(&recovered.file, limits)
                    && has_pages(&doc)
                {
                    return Ok((doc, Some(recovered)));
                }
            }
            Err(recover::Failure::Nothing) => {}
            Err(recover::Failure::Password) => {
                return Err(Failure::Refused(vec![
                    "the file is encrypted and needs a password to open".to_owned(),
                ]));
            }
            Err(recover::Failure::Cipher) => {
                return Err(Failure::Refused(vec![
                    "the file is encrypted in a way that is not the standard one".to_owned(),
                ]));
            }
        }
    }
    Err(Failure::Unreadable(why))
}

/// What is left to mend, in words for who has to.
fn explained(message: String) -> String {
    if message.contains(" 6.8-5: ") {
        return "a file is attached that is not PDF/A itself, which PDF/A-2 does not allow and PDF/A-3 does: \
                --flavour 3b"
            .to_owned();
    }
    message
}

/// Everything `doc` leads to, copied, and the new numbers of its catalog and of its information dictionary.
pub(crate) fn copied(doc: &Document) -> (Writer<'_>, u32, Option<u32>) {
    let mut writer = Writer::new(doc);
    let listed = |key| doc.trailer().get(key).and_then(Object::reference);
    let root = listed(b"Root".as_slice())
        .and_then(|num| writer.graft(num))
        .unwrap_or_default();
    let info = listed(b"Info").and_then(|num| writer.graft(num));
    writer.copy_all();
    (writer, root, info)
}

/// The objects `doc` leads to and that cannot be read, but for the metadata, which is written anew.
fn unreadable(doc: &Document) -> Vec<u32> {
    if !doc.damaged() {
        return Vec::new();
    }
    let metadata = doc
        .catalog()
        .and_then(|c| c.get(b"Metadata"))
        .and_then(Object::reference);
    let mut lost = copied(doc).0.damaged;
    lost.retain(|num| Some(*num) != metadata);
    lost
}

/// The document as a new file, or what of it cannot be read.
fn write(doc: &Document) -> Result<Vec<u8>, Vec<String>> {
    let (writer, ..) = copied(doc);
    // A check finds nothing wrong in what it cannot read, nor does it show, so nobody would know what was lost.
    let is_lost = |num: &u32| {
        let holds = doc
            .raw_stream(*num)
            .is_some_and(|raw| !raw.iter().all(|b| syntax::is_white(*b)));
        holds
            && doc
                .salvaged(*num)
                .is_none_or(|(data, whole)| !whole && matches!(data, Decoded::Plain(data) if data.is_empty()))
    };
    let lost: Vec<String> = writer
        .copied()
        .filter(is_lost)
        .map(|num| format!("the data of stream {num} cannot be read"))
        .collect();
    if lost.is_empty() {
        Ok(written(doc, b"1.7"))
    } else {
        Err(lost)
    }
}

/// The document as a new file of PDF `version`, whatever of it can be read.
pub(crate) fn written(doc: &Document, version: &[u8]) -> Vec<u8> {
    let (writer, root, info) = copied(doc);
    let first = doc.trailer().get(b"ID").and_then(|id| doc.resolve(id));
    let first = first.and_then(Object::array).and_then(<[Object]>::first);
    let first = first.and_then(|id| doc.resolve(id));
    let first = match first.map(|s| &s.value) {
        Some(Value::String(bytes, _)) if !bytes.is_empty() => Some(bytes.clone()),
        _ => None,
    };
    writer.finish_as(root, version, |body| {
        let own = md5::compute(body).0.to_vec();
        let mut out = info.map_or_default(|num| format!(" /Info {num} 0 R").into_bytes());
        out.extend(b" /ID [");
        out.extend(string(first.as_ref().unwrap_or(&own)));
        out.extend(string(&own));
        out.push(b']');
        out
    })
}

/// Files to repair, made for a test, and what became of them.
#[cfg(test)]
pub(crate) mod testing {
    use super::{Failure, Options, Print, repair};
    use crate::document::Document;
    pub(crate) use crate::document::test_pdf::classic;
    use crate::pdfa::Flavour;
    use crate::pipeline::Limits;

    pub(crate) fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
        let head = format!("<< /Length {} {dict} >>\nstream\n", data.len());
        [head.as_bytes(), data, b"\nendstream"].concat()
    }

    /// A file of one page, `catalog` and `page` being the rest of those and `more` its objects from 4 on.
    pub(crate) fn file(catalog: &str, page: &str, more: &[&[u8]]) -> Vec<u8> {
        let catalog = format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>");
        let page = format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 99 99] {page} >>");
        let mut bodies: Vec<&[u8]> = vec![
            catalog.as_bytes(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            page.as_bytes(),
        ];
        bodies.extend(more);
        let objects: Vec<(u32, &[u8])> = (1..).zip(bodies).collect();
        classic(&objects, "<< /Size SIZE /Root 1 0 R >>")
    }

    pub(crate) fn options(flavour: &str) -> Options {
        Options {
            flavour: Flavour::from_name(flavour).unwrap(),
            cmyk_profile: None,
            fonts: Vec::new(),
            print: None,
        }
    }

    /// With a CMYK profile of the user's.
    pub(crate) fn given() -> Options {
        let mut profile = include_bytes!("repair/CGATS001Compat-v2-micro.icc").to_vec();
        profile[12..16].copy_from_slice(b"prtr");
        Options {
            cmyk_profile: Some(profile),
            ..options("2b")
        }
    }

    /// For print by FOGRA39, with that profile.
    pub(crate) fn print() -> Options {
        Options {
            print: Some(Print {
                condition: Some("FOGRA39".to_owned()),
                title: Some("Job".to_owned()),
                ..Print::default()
            }),
            ..given()
        }
    }

    /// A font that says that it may not be embedded.
    pub(crate) fn barred(program: &[u8]) -> Vec<u8> {
        let mut os2 = crate::common::sfnt::table(program, *b"OS/2").unwrap().to_vec();
        os2[8..10].copy_from_slice(&[0, 2]);
        crate::common::sfnt::with_tables(program, vec![(*b"OS/2", Some(os2))]).unwrap()
    }

    /// The profile of a press that is easy to reckon with: each ink takes its light away, black nearly all of it.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss,
        reason = "numbers of a small table"
    )]
    pub(crate) fn press() -> Vec<u8> {
        use lcms2::{Intent, PixelFormat, Profile, Transform};
        const SIDE: [usize; 2] = [9, 17];
        let white = lcms2::CIExyY {
            x: 0.3457,
            y: 0.3585,
            Y: 1.0,
        };
        let (rgb, lab) = (
            Profile::new_srgb(),
            Profile::new_lab4_context(lcms2::GlobalContext::new(), &white).unwrap(),
        );
        let steps = |side: usize, inputs: u32| {
            (0..side.pow(inputs)).map(move |at| {
                let part = |power| ((at / side.pow(power)) % side) as f64 / (side - 1) as f64;
                (0..inputs).rev().map(part).collect::<Vec<f64>>()
            })
        };
        let coded = |share: f64| (share.clamp(0.0, 1.0) * 65535.0).round() as u16;
        let seen = steps(SIDE[0], 4).map(|inks| [0, 1, 2].map(|at| (1.0 - 0.95 * inks[at]) * (1.0 - 0.9 * inks[3])));
        let seen: Vec<[f64; 3]> = seen.collect();
        let mut labs = vec![[0.0; 3]; seen.len()];
        let to = (PixelFormat::RGB_DBL, PixelFormat::Lab_DBL);
        let to = Transform::<[f64; 3], [f64; 3]>::new(&rgb, to.0, &lab, to.1, Intent::RelativeColorimetric).unwrap();
        to.transform_pixels(&seen, &mut labs);
        let looks = labs
            .iter()
            .flat_map(|[l, a, b]| [l / 100.0, (a + 128.0) / 255.0, (b + 128.0) / 255.0]);
        let looks: Vec<u16> = looks.map(coded).collect();
        let labs = steps(SIDE[1], 3).map(|part| {
            let [l, a, b] = [0, 1, 2].map(|at| part[at] * 65535.0);
            [l / 652.8, a / 256.0 - 128.0, b / 256.0 - 128.0]
        });
        let labs: Vec<[f64; 3]> = labs.collect();
        let mut seen = vec![[0.0; 3]; labs.len()];
        let from = (PixelFormat::Lab_DBL, PixelFormat::RGB_DBL);
        let from =
            Transform::<[f64; 3], [f64; 3]>::new(&lab, from.0, &rgb, from.1, Intent::RelativeColorimetric).unwrap();
        from.transform_pixels(&labs, &mut seen);
        let inks = seen.iter().flat_map(|light| {
            let light = light.map(|part| part.clamp(0.0, 1.0));
            let black = (1.0 - light.iter().copied().fold(0.0, f64::max)).powi(2);
            let ink = |at: usize| (1.0 - light[at] / (1.0 - 0.9 * black)) / 0.95;
            [ink(0), ink(1), ink(2), black]
        });
        let inks: Vec<u16> = inks.map(coded).collect();
        let table = |side: usize, given: u8, made: u8, table: &[u16]| {
            let mut out = [b"mft2\0\0\0\0".as_slice(), &[given, made, side as u8, 0]].concat();
            for at in 0..9 {
                out.extend(if at % 4 == 0 { [0, 1, 0, 0] } else { [0; 4] });
            }
            out.extend([0, 2, 0, 2]);
            out.extend([0, 0, 255, 255].repeat(given.into()));
            out.extend(table.iter().flat_map(|part| part.to_be_bytes()));
            out.extend([0, 0, 255, 255].repeat(made.into()));
            out
        };
        let (there, back) = (table(SIDE[0], 4, 3, &looks), table(SIDE[1], 3, 4, &inks));
        let whole = |n: usize| (n as u32).to_be_bytes();
        let mut out = vec![0; 128];
        out[..4].copy_from_slice(&whole(128 + 4 + 72 + there.len() + back.len()));
        out[8..24].copy_from_slice(b"\x02\x10\0\0prtrCMYKLab ");
        out[36..40].copy_from_slice(b"acsp");
        out[68..80].copy_from_slice(&[0, 0, 0xf6, 0xd6, 0, 1, 0, 0, 0, 0, 0xd3, 0x2d]);
        let tags = [b"A2B0", b"A2B1", b"A2B2", b"B2A0", b"B2A1", b"B2A2"];
        let start = 128 + 4 + 12 * tags.len();
        out.extend(whole(tags.len()));
        for tag in tags {
            let (at, long) = if tag[0] == b'A' {
                (start, there.len())
            } else {
                (start + there.len(), back.len())
            };
            out.extend([tag.as_slice(), &whole(at), &whole(long)].concat());
        }
        [out, there, back].concat()
    }

    /// The repaired file as text, and what was changed, a line each: `6.1 what was done x1`.
    pub(crate) struct Made {
        pub(crate) file: Vec<u8>,
        pub(crate) text: String,
        pub(crate) changes: String,
    }

    impl Made {
        #[track_caller]
        pub(crate) fn has(&self, parts: &[&str]) -> &Self {
            for part in parts {
                assert!(self.text.contains(part), "{part} is not in\n{}", self.text);
            }
            self
        }

        #[track_caller]
        pub(crate) fn lacks(&self, parts: &[&str]) -> &Self {
            for part in parts {
                assert!(!self.text.contains(part), "{part} is in\n{}", self.text);
            }
            self
        }

        #[track_caller]
        pub(crate) fn did(&self, parts: &[&str]) -> &Self {
            for part in parts {
                assert!(self.changes.contains(part), "{part} is not in\n{}", self.changes);
            }
            self
        }

        /// Has a stream of just this data.
        #[track_caller]
        pub(crate) fn holds(&self, data: &[u8]) -> &Self {
            let doc = Document::open(&self.file, &Limits::default()).unwrap();
            let mut all = doc.objects().filter_map(|(num, ..)| doc.stream_data(num));
            assert!(all.any(|own| own == data), "{data:?} is not in\n{}", self.text);
            self
        }
    }

    #[track_caller]
    pub(crate) fn made_with(file: &[u8], options: &Options) -> Made {
        let made = repair(file, options, &Limits::default()).unwrap();
        let changes = made.changes.iter();
        let changes = changes.map(|c| format!("{} {} x{}\n", c.clause, c.what, c.count));
        Made {
            text: String::from_utf8_lossy(&made.file).into_owned(),
            changes: changes.collect(),
            file: made.file,
        }
    }

    #[track_caller]
    pub(crate) fn made(file: &[u8]) -> Made {
        made_with(file, &options("2b"))
    }

    #[track_caller]
    pub(crate) fn refused_with(file: &[u8], options: &Options) -> String {
        match repair(file, options, &Limits::default()).unwrap_err() {
            Failure::Refused(why) => why.join("\n"),
            Failure::Unreadable(why) => why,
        }
    }

    #[track_caller]
    pub(crate) fn refused(file: &[u8]) -> String {
        refused_with(file, &options("2b"))
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{file, made, options, refused, stream};
    use super::*;
    use crate::document::test_pdf::classic;
    use miniz_oxide::deflate::compress_to_vec_zlib;

    #[test]
    fn a_valid_file_stays_as_it_is() {
        let valid = made(&file("", "", &[])).file;
        let again = made(&valid);
        assert_eq!((again.file == valid, again.changes.as_str()), (true, ""));
    }

    #[test]
    fn what_is_no_pdf_or_has_no_pages_is_unreadable() {
        let failure = |bytes: &[u8]| repair(bytes, &options("2b"), &Limits::default()).unwrap_err();
        assert_ne!(refused(b"no PDF at all"), "");
        let none = classic(
            &[(1, b"<< /Pages 2 0 R >>"), (2, b"<< /Kids [] /Count 0 >>")],
            "<< /Size SIZE /Root 1 0 R >>",
        );
        assert_eq!(failure(&none), Failure::Unreadable("it has no pages".to_owned()));
        let direct = classic(
            &[
                (1, b"<< /Kids [2 0 R] /Count 1 >>"),
                (2, b"<< /Type /Page /MediaBox [0 0 9 9] >>"),
            ],
            "<< /Size SIZE /Root << /Type /Catalog /Pages 1 0 R >> >>",
        );
        assert!(matches!(failure(&direct), Failure::Unreadable(_)));
    }

    #[test]
    fn a_table_that_leads_to_other_objects_is_not_trusted() {
        let whole = classic(
            &[
                (1, b"<< /Type /Catalog /Pages 2 0 R >>"),
                (2, b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>"),
                (3, b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 99 99] >>"),
                (4, b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 7 7] >>"),
            ],
            "<< /Size SIZE /Root 1 0 R >>",
        );
        let whole = String::from_utf8(whole).unwrap();
        let xref = whole.rfind("xref\n0 ").unwrap();
        let entries: Vec<&str> = whole[xref..].split('\n').skip(2).collect();
        let offset = |num: usize| entries[num];
        // The page 3 to the page tree, so that one page seems to be gone.
        let swapped = whole.replacen(offset(3), offset(2), 1);
        assert_ne!(swapped, whole);
        made(swapped.as_bytes())
            .did(&["6.1.4 the objects are found by reading the whole file"])
            .has(&["/Count 2", "[0 0 7 7]", "[0 0 99 99]"]);
        // Both to the page 3, which is no less a page.
        let twice = whole.replacen(offset(4), offset(3), 1);
        assert_ne!(twice, whole);
        made(twice.as_bytes())
            .did(&["6.1.4 the objects are found by reading the whole file"])
            .has(&["[0 0 7 7]", "[0 0 99 99]"]);
        let lost = twice.replace("[0 0 7 7]", "[0 0 7 7 ");
        assert_eq!(
            refused(lost.as_bytes()),
            "the cross-reference table leads to other objects than it says"
        );
    }

    #[test]
    fn what_was_lost_is_not_passed_over() {
        let paint = stream("/Filter /FlateDecode", b"no such data");
        let lost = refused(&file("", "/Contents 4 0 R", &[&paint]));
        assert_eq!(lost, "the data of stream 4 cannot be read");
        let damaged = file("", "/Contents 4 0 R", &[b"<< /Length 1 >>\nstream\nnever ended"]);
        assert_eq!(refused(&damaged), "object 4 cannot be read");
    }

    #[test]
    fn data_after_spaces_is_read_where_readers_find_it() {
        let late = b"<< /Length 4 0 R >>\nstream  \n0 0 9 9 re f\nendstream";
        let made = made(&file("", "/Contents 5 0 R", &[b"12", late]));
        made.lacks(&["stream  "]);
        let longer = b"<< /Length 99999 >>\nstream  \n0 0 9 9 re f\nendstream";
        self::made(&file("", "/Contents 4 0 R", &[longer]));
        let doc = Document::open(&made.file, &Limits::default()).unwrap();
        let data = doc.objects().filter_map(|(num, ..)| doc.stream_data(num));
        assert!(data.collect::<Vec<_>>().contains(&b"0 0 9 9 re f".to_vec()));
    }

    #[test]
    fn the_information_and_the_first_identifier_are_kept() {
        let objects: [(u32, &[u8]); 4] = [
            (1, b"<< /Type /Catalog /Pages 2 0 R >>"),
            (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>"),
            (3, b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] >>"),
            (4, b"<< /Title (T) >>"),
        ];
        let with = |id: &str| {
            made(&classic(
                &objects,
                &format!("<< /Size SIZE /Root 1 0 R /Info 4 0 R /ID {id} >>"),
            ))
        };
        with("[<4142> <4344>]").has(&["/ID [<4142>", "/Info ", "<dc:title>"]);
        with("[]").has(&["/ID [<"]);
        with("[<> <>]").lacks(&["/ID [<>"]);
    }

    #[test]
    fn the_looks_of_two_files_are_compared() {
        let page = |paint: &str| file("", "/Contents 4 0 R", &[&stream("", paint.as_bytes())]);
        let (white, black) = (page(""), page("0 0 99 99 re f"));
        let same = look(&black, &black).unwrap();
        assert_eq!((same.compared, same.changed, same.unknown), (1, vec![], vec![]));
        assert_eq!(look(&white, &black).unwrap().changed, [(1, 1.0)]);
        assert_eq!((look(&white, b"none"), look(b"none", &white)), (None, None));
        // The renderer finds no data behind a `stream` with a space after it, which is no change of ours.
        let zipped = compress_to_vec_zlib(b"0 0 99 99 re f", 0);
        let packed = file("", "/Contents 4 0 R", &[&stream("/Filter /FlateDecode", &zipped)]);
        let mut spaced = packed.clone();
        let at = packed.windows(8).position(|w| w == b"\nstream\n").unwrap();
        spaced.splice(at..at + 8, *b"stream \n");
        assert_eq!(look(&packed, &black).unwrap().changed, []);
        assert_eq!(look(&spaced, &black).unwrap().changed, []);

        // A page that is lost, and one that only the new file shows.
        let page = b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 99 99] >>";
        let two = String::from_utf8(file("", "", &[page])).unwrap();
        let two = two.replace("/Kids [3 0 R] /Count 1", "/Kids [3 0 R 4 0 R] /Count 2");
        assert_eq!(look(two.as_bytes(), &white).unwrap().changed, [(2, 1.0)]);
        assert_eq!(look(&white, two.as_bytes()).unwrap().unknown, [2]);
        let sized = |size: &str| {
            String::from_utf8_lossy(&white)
                .replace("[0 0 99 99]", size)
                .into_bytes()
        };
        assert_eq!(look(&white, &sized("[0 0 99 9 ]")).unwrap().changed, [(1, 1.0)]);
        assert_eq!(look(&white, &sized("[0 0 0 0 0]")).unwrap().unknown, [1]);
    }

    #[test]
    fn a_cmyk_profile_has_to_be_an_output_profile() {
        assert!(!is_cmyk_profile(b"no profile"));
        let mut profile = include_bytes!("repair/CGATS001Compat-v2-micro.icc").to_vec();
        assert!(!is_cmyk_profile(&profile));
        profile[12..16].copy_from_slice(b"prtr");
        assert!(is_cmyk_profile(&profile));
        // Lab is for a colour space, and no output intent's.
        profile[16..20].copy_from_slice(b"Lab ");
        let lab = pdfa::doc::Profile::of(&profile, Some(3));
        assert!(lab.is_allowed(false) && !lab.is_allowed(true));
    }
}
