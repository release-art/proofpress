//! What PDF/X-4 (ISO 15930-7) asks on top of PDF/A: a printing condition, colours that mean it, a finished size, and
//! nothing that is only for a screen; and what PDF/X-1a and PDF/X-3 (ISO 15930-1 and -3) ask on top of that. What a printer has to know and the file does not say is asked for, never guessed.

use std::collections::BTreeSet;

use super::colour::{self, intents, list_intents, profile_of};
use super::draft::{Draft, Spot, name, reference};
use super::{Change, Colours, Print};
use crate::checks::{Settings, registered, verify_with};
use crate::common::rect::{Rect, rect};
use crate::common::sfnt::{cmap_subtables, with_one_cmap};
use crate::common::{icc, jpx, text};
use crate::document::{Dict, Document, Form, Object, Value};
use crate::findings::{Level, Outcome, Severity};
use crate::graphics::{Event, Role, walk};
use crate::pdfa::doc::Profile;
use crate::pipeline::Limits;

pub(crate) use bleed::add as add_bleed;
pub(crate) use paint::{painted, screen};

mod bleed;
mod finish;
#[cfg(feature = "preview")]
mod flat;
mod paint;
mod plates;
mod press;
mod samples;
mod space;

const COLOR_ORG: &[u8] = b"http://www.color.org";

/// What of `bytes` this `level` of PDF/X does not allow, or could not be judged.
pub(crate) fn left(bytes: &[u8], level: Level, limits: &Limits) -> Vec<String> {
    let report = verify_with("", bytes, &Settings::from(level), limits);
    let title = level.title().unwrap_or_default();
    // The print checks, which are no part of PDF/X, are at the level `Print` too.
    let of_x = |check: &crate::findings::Check| !check.applies.contains(&Level::Print);
    let found = report.findings.iter();
    let found = found.filter(|f| f.severity == Severity::Error && of_x(f.check));
    let mut out: Vec<String> = found
        .map(|f| format!("{title} {}: {}", f.check.id, f.message))
        .collect();
    out.extend(report.checks.iter().filter_map(|check| match &check.outcome {
        Outcome::NotEvaluated(why) if of_x(check.id) => Some(format!("{title} {}: {why}", check.id.id)),
        _ => None,
    }));
    let mut met = BTreeSet::new();
    out.retain(|why| met.insert(why.clone()));
    out
}

/// Cite the clauses of the standard of `level` in the place of those of PDF/X-4.
pub(crate) fn cited(level: Level, changes: &mut [Change]) {
    let (name, is_first) = match level {
        Level::X1a2001 => ("X-1a", true),
        Level::X32002 => ("X-3", false),
        _ => return,
    };
    for change in changes {
        let Some(clause) = change.clause.strip_prefix("X-4 ") else {
            continue;
        };
        let own = match clause {
            "6.4.2" => ["6.3.2", "6.2.2"],
            "6.4.3" => ["6.3.1", "6.2.3"],
            "6.5.4" => ["6.4", "6.3"],
            "6.10.2" | "6.10.6" => ["6.13", "6.6"],
            "6.12" => ["6.14", "6.7"],
            "6.13" => ["6.15", "6.8"],
            "6.17" => ["6.19", "6.12"],
            "6.18" => ["6.20", "6.13"],
            "6.27" => ["6.8", "6.4"],
            // What came after these parts were written: the PDF they are built on.
            _ => ["6.2", "6.1"],
        };
        let [first, second] = own;
        change.clause = format!("{name} {}", if is_first { first } else { second });
    }
}

// ---- The printing condition ----

fn is_of_pdfx(draft: &Draft, intent: &Spot) -> bool {
    draft.name(intent, b"S") == Some(b"GTS_PDFX")
}

fn text_of(draft: &Draft, spot: &Spot, key: &[u8]) -> Option<String> {
    let value = draft.get(spot, key);
    match value.as_ref().and_then(|v| draft.at(v)).map(|v| &v.value) {
        Some(Value::String(bytes, _)) => text::decode(bytes)
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty()),
        _ => None,
    }
}

/// The condition an intent names, unless that says nothing.
fn named(draft: &Draft, intent: &Spot) -> Option<String> {
    text_of(draft, intent, b"OutputConditionIdentifier").filter(|name| !name.eq_ignore_ascii_case("custom"))
}

/// The profile of an intent, when it is one of a printing press, and its data.
fn press(draft: &Draft, intent: &Spot) -> Option<(u32, Vec<u8>)> {
    let num = profile_of(draft, intent)?.num;
    let data = draft.data(num, false)?;
    let is_press = icc::header(&data).is_some_and(|h| h.class == *b"prtr") && Profile::of(&data, None).is_allowed(true);
    is_press.then_some((num, data))
}

fn is_cmyk(profile: &[u8]) -> bool {
    icc::header(profile).is_some_and(|h| h.space == *b"CMYK")
}

fn is_same(one: &[u8], other: &[u8]) -> bool {
    one == other || icc::identity(one) == icc::identity(other)
}

/// The printing condition of a file: its name, its profile, and the number of the stream that has it already.
type Condition = (String, Vec<u8>, Option<u32>);

/// What the file says of its printing condition in the output intents `listed`, `of_x` being those of PDF/X, else `cmyk`
/// and what `print` names. Refuses what is said nowhere, and what the file says otherwise.
fn settled(draft: &mut Draft, listed: &[Spot], of_x: &[Spot], cmyk: Option<&[u8]>, print: &Print) -> Option<Condition> {
    // Another intent for a press says as much of what the file's CMYK is.
    let telling = if of_x.is_empty() {
        let is_told = |i: &&Spot| press(draft, i).is_some_and(|(_, data)| is_cmyk(&data));
        listed.iter().filter(is_told).cloned().collect()
    } else {
        of_x.to_vec()
    };
    let names: BTreeSet<String> = telling.iter().filter_map(|i| named(draft, i)).collect();
    let presses: Vec<(u32, Vec<u8>)> = telling.iter().filter_map(|i| press(draft, i)).collect();
    let first = presses.first().cloned();
    if names.len() > 1
        || first
            .as_ref()
            .is_some_and(|(_, f)| presses.iter().any(|(_, p)| !is_same(f, p)))
    {
        draft.refuse("the file has output intents for several printing conditions");
        return None;
    }
    let said = names.into_iter().next();
    let given = print.condition.as_deref().map(str::trim);
    if let (Some(said), Some(given)) = (&said, given)
        && !said.eq_ignore_ascii_case(given)
    {
        draft.refuse(format!(
            "the file is made for {said}, and --output-condition is {given}"
        ));
    }
    if let (Some((_, own)), Some(cmyk)) = (&first, cmyk)
        && is_cmyk(own)
        && !is_same(own, cmyk)
    {
        draft.refuse("the file has the profile of its printing condition, and --cmyk-profile is another one");
    }
    let given = given.map(|given| registered(given).unwrap_or(given).to_owned());
    let vague = || {
        of_x.first()
            .and_then(|i| text_of(draft, i, b"OutputConditionIdentifier"))
    };
    let condition = said.clone().or(given).or_else(vague);
    let (condition, profile) = match (condition, first.as_ref().map(|(_, data)| data.as_slice()).or(cmyk)) {
        (Some(condition), Some(profile)) => (condition, profile.to_vec()),
        (Some(condition), None) => {
            draft.refuse(format!(
                "the file is made for {condition} and does not hold the profile of that: give it with --cmyk-profile"
            ));
            return None;
        }
        (None, Some(_)) => {
            draft.refuse(
                "the file does not say what printing condition it is made for: name it with --output-condition",
            );
            return None;
        }
        (None, None) => {
            draft.refuse(
                "the file does not say what printing condition it is made for: \
                 give its profile with --cmyk-profile and its name with --output-condition",
            );
            return None;
        }
    };
    if icc::header(&profile).is_none_or(|h| h.class != *b"prtr") {
        draft.refuse("--cmyk-profile is no profile of an output device");
        return None;
    }
    Some((condition, profile, first.map(|(num, _)| num)))
}

/// The PDF/X output intent for a printing condition: `ours`, made whole, or a new one.
fn made_whole(draft: &mut Draft, ours: Option<&Spot>, (condition, profile, own): Condition) -> Spot {
    let mut changed = false;
    let text = |t: &str| Value::String(text::encode(t), Form::Literal);
    let intent = ours.cloned().unwrap_or_else(|| {
        let entries = [
            (b"Type".to_vec(), name(b"OutputIntent").into()),
            (b"S".to_vec(), name(b"GTS_PDFX").into()),
        ];
        Spot::object(draft.add(Value::Dict(Dict::from_entries(entries.into()))))
    });
    if text_of(draft, &intent, b"OutputConditionIdentifier").as_ref() != Some(&condition) {
        changed = true;
        for key in [b"OutputConditionIdentifier".as_slice(), b"OutputCondition", b"Info"] {
            draft.set(&intent, key, text(&condition));
        }
        draft.remove(&intent, b"RegistryName");
        if registered(&condition).is_some() {
            draft.set(
                &intent,
                b"RegistryName",
                Value::String(COLOR_ORG.to_vec(), Form::Literal),
            );
        }
    }
    if press(draft, &intent).is_none() {
        changed = true;
        let num = own.unwrap_or_else(|| draft.add_stream(vec![(b"N", Value::Integer(4))], &profile));
        draft.set(&intent, b"DestOutputProfile", reference(num));
    }
    draft.remove(&intent, b"DestOutputProfileRef");
    if changed {
        draft.note(
            "X-4 6.4.2",
            format!("the output intent for the printing condition {condition} is made whole"),
        );
    }
    let registry = text_of(draft, &intent, b"RegistryName").map(|r| r.to_ascii_lowercase());
    let host = registry.as_deref().map(|r| {
        let host = r.trim_start_matches("https://").trim_start_matches("http://");
        host.trim_end_matches('/').to_owned()
    });
    if registered(&condition).is_some_and(|r| r == condition)
        && matches!(host.as_deref(), Some("www.color.org" | "color.org"))
        && registry.as_deref().map(str::as_bytes) != Some(COLOR_ORG)
    {
        draft.set(
            &intent,
            b"RegistryName",
            Value::String(COLOR_ORG.to_vec(), Form::Literal),
        );
        draft.note(
            "X-4 6.4.2",
            "the ICC's registry of printing conditions is named as PDF/X names it",
        );
    }
    intent
}

/// See that the file has the one PDF/X output intent, with its printing condition.
pub(crate) fn condition(draft: &mut Draft, cmyk: Option<&[u8]>, print: &Print) {
    let listed = intents(draft);
    let of_x: Vec<Spot> = listed.iter().filter(|i| is_of_pdfx(draft, i)).cloned().collect();
    let Some(condition) = settled(draft, &listed, &of_x, cmyk, print) else {
        return;
    };
    let intent = made_whole(draft, of_x.first(), condition);
    let mut kept: Vec<Spot> = listed.iter().filter(|i| !of_x.contains(i)).cloned().collect();
    kept.insert(0, intent);
    if of_x.len() > 1 {
        draft.note(
            "X-4 6.4.2",
            "a second output intent for the same printing condition is removed",
        );
    }
    if of_x.len() != 1 {
        list_intents(draft, &kept);
    }
}

// ---- Colour ----

/// The press everything is to be put on the plates of, where that is asked for.
fn asked(draft: &Draft, print: &Print, colours: Colours) -> Option<press::Press> {
    let listed = intents(draft);
    let intent = listed.iter().find(|i| is_of_pdfx(draft, i));
    let profile = intent.and_then(|i| press(draft, i));
    let limit = print.max_ink.map(|percent| percent / 100.0);
    profile.and_then(|(_, profile)| press::Press::new(&profile, colours == Colours::Grey, limit))
}

/// Put every colour on the plates of the printing condition's press, where that is asked for; the pages that blended in RGB
/// before.
pub(crate) fn plates(draft: &mut Draft, print: &Print) -> BTreeSet<u32> {
    if let Some(press) = print.colours.and_then(|colours| asked(draft, print, colours)) {
        return plates::convert(draft, &press);
    }
    draft.refuse("the profile of the printing condition is not one that colours can be put in CMYK by");
    BTreeSet::new()
}

/// What is done to pages whose colours and fonts are as they are to be: what printers ask for beyond PDF/X, where an option
/// does, and what the older levels need.
pub(crate) fn last(draft: &mut Draft, print: &Print, rgb: &BTreeSet<u32>) {
    if !draft.refused.is_empty() {
        return;
    }
    finish::mend(draft, print);
    if print.level != Level::X4 {
        flatten(draft, print, rgb);
        older(draft, print);
    } else if !rgb.is_empty() {
        flatten(draft, print, rgb);
    }
    if let Some(most) = print.max_dpi {
        finish::coarser(draft, most);
    }
    if !draft.refused.is_empty() {
        return;
    }
    if print.remove_marks {
        finish::cut(draft, false);
    }
    // After all else that is painted, since it copies that.
    if let Some(bleed) = print.bleed {
        add_bleed(draft, bleed);
    }
    if print.remove_marks && draft.refused.is_empty() {
        finish::cut(draft, true);
    }
}

/// Take out the transparency that the level has not, and at PDF/X-4 what would look otherwise in CMYK.
fn flatten(draft: &mut Draft, print: &Print, rgb: &BTreeSet<u32>) {
    let dpi = if print.flatten_dpi > 0.0 {
        print.flatten_dpi
    } else {
        300.0
    };
    let press = print.colours.and_then(|colours| asked(draft, print, colours));
    #[cfg(feature = "preview")]
    flat::flatten(draft, press.as_ref(), dpi, rgb, print.level == Level::X4);
    #[cfg(not(feature = "preview"))]
    {
        let _ = (press, dpi, rgb);
        if print.level != Level::X4 {
            draft.refuse("this build has no renderer, which transparency is taken out with");
        }
    }
}

/// What came after PDF 1.3 to store images, which PDF/X-1a and PDF/X-3 have not.
fn older(draft: &mut Draft, print: &Print) {
    images(draft);
    if print.level == Level::X1a2001 && print.colours.is_some() {
        // No colour is left that these would say something of.
        for spaces in spaces(draft) {
            for key in [b"DefaultGray".as_slice(), b"DefaultRGB", b"DefaultCMYK"] {
                draft.remove(&spaces, key);
            }
        }
    }
    for state in draft.resources(b"ExtGState") {
        if draft.remove(&state, b"TR2") {
            draft.note("X-4 6.13", "a graphics state no longer changes how dark ink is printed");
        }
    }
}

/// The dictionaries of colour spaces in all resources.
fn spaces(draft: &Draft) -> BTreeSet<Spot> {
    let holders = draft.dicts();
    let listed = holders
        .iter()
        .filter_map(|holder| draft.get(&draft.get(holder, b"Resources")?, b"ColorSpace"));
    listed.collect()
}

/// Store images in ways PDF 1.3 has: no JPEG 2000, no JBIG2, no more than 8 bits a sample.
fn images(draft: &mut Draft) {
    for image in draft.dicts() {
        if !draft.is_stream(&image) || draft.name(&image, b"Subtype") != Some(b"Image") {
            continue;
        }
        let format = samples::format(draft, &image);
        let bits = draft.integer(&image, b"BitsPerComponent");
        let is_newer = matches!(format.as_slice(), b"JPXDecode" | b"JBIG2Decode");
        if !is_newer && bits.is_none_or(|bits| bits <= 8) {
            continue;
        }
        let made = samples::plain(draft, &image);
        draft.note(
            "X-4 6.27",
            "an image is stored in a way PDF 1.3 has, with 8 bits a sample at most",
        );
        if let Err(why) = made {
            draft.refuse(format!(
                "an image (object {}) cannot be stored as PDF 1.3 has it: {why}",
                image.num
            ));
        }
    }
}

/// Make `DeviceCMYK` of CMYK in the printing condition's own profile, which PDF/X-4 has only that way, and of CMYK whose
/// profile nobody can read.
pub(crate) fn device_cmyk(draft: &mut Draft) {
    let listed = intents(draft);
    let intent = listed.iter().find(|i| is_of_pdfx(draft, i));
    let Some((own, data)) = intent.and_then(|i| press(draft, i)).filter(|(_, data)| is_cmyk(data)) else {
        return;
    };
    let mut ours = BTreeSet::new();
    let mut others = false;
    for array in draft.arrays(b"ICCBased") {
        let Some(stream) = draft.items(&array).into_iter().nth(1).filter(|s| draft.is_stream(s)) else {
            continue;
        };
        if draft.integer(&stream, b"N") != Some(4) {
            continue;
        }
        let there = draft.data(stream.num, false).unwrap_or_default();
        if stream.num == own || is_same(&there, &data) || !Profile::of(&there, Some(4)).is_allowed(false) {
            ours.insert(array);
        } else {
            others = true;
        }
    }
    if (others || !ours.is_empty()) && overprints(&draft.doc, true) {
        colour::overprint_zero(draft, true);
    }
    for spaces in spaces(draft) {
        if draft.get(&spaces, b"DefaultCMYK").is_some_and(|s| ours.contains(&s)) {
            draft.remove(&spaces, b"DefaultCMYK");
        }
    }
    for array in ours {
        draft.put(&array, name(b"DeviceCMYK"));
        draft.note(
            "X-4 6.4.3",
            "CMYK in the profile of the printing condition itself is DeviceCMYK, which is the same",
        );
    }
}

/// Whether something is painted over other inks in the mode that spares the ones it has none of (`/OPM 1`): in CMYK
/// with a profile when `profiled`, else in `DeviceCMYK`. The mode is for the latter only.
pub(crate) fn overprints(doc: &Document, profiled: bool) -> bool {
    let events = walk(doc);
    let uses = events.iter().filter_map(|event| match event {
        Event::Paint { uses, .. } => Some(uses),
        _ => None,
    });
    uses.flatten().any(|used| {
        let space = doc.resolve(&used.space);
        let is_there = match space.and_then(Object::name) {
            Some(device) => !profiled && device == b"DeviceCMYK",
            None => profiled && crate::graphics::components(doc, &used.space) == Some(4) && is_icc(doc, space),
        };
        let filled = matches!(used.role, Role::Fill | Role::Stroke | Role::ImageMask);
        filled && used.overprint && used.opm != 0 && is_there
    })
}

fn is_icc(doc: &Document, space: Option<&Object>) -> bool {
    let first = space.and_then(Object::array).and_then(|a| a.first());
    first.and_then(|f| doc.resolve(f)).and_then(Object::name) == Some(b"ICCBased")
}

/// Leave JPEG 2000 images one colour specification: the first, which readers go by where the image does not say itself.
pub(crate) fn one_colour(draft: &mut Draft) {
    for image in draft.dicts() {
        let is_one = draft.is_stream(&image) && draft.name(&image, b"Filter") == Some(b"JPXDecode");
        let data = draft.data(image.num, true).filter(|_| is_one);
        if let Some(better) = data.and_then(|data| jpx::one_colour(&data)) {
            draft.doc.set_data(image.num, better);
            draft.note(
                "X-4 6.27",
                "a JPEG 2000 image keeps the first of its colour specifications",
            );
        }
    }
}

// ---- Page boxes ----

const BOXES: &str = "X-4 6.12";
/// In the place of a clause, for what an option asks for and no standard does.
pub(crate) const ASKED: &str = "asked";

/// Points in a millimetre.
const POINTS: f64 = 72.0 / 25.4;
/// How far, in points, a finished size may be beyond the sheet and be only rounded otherwise: a quarter of a millimetre.
const ROUNDED: f64 = 0.25 * POINTS;

fn union(a: Rect, b: Rect) -> Rect {
    Rect {
        x0: a.x0.min(b.x0),
        y0: a.y0.min(b.y0),
        x1: a.x1.max(b.x1),
        y1: a.y1.max(b.y1),
    }
}

/// What `a` and `b` share, when that is more than a line.
fn shared(a: Rect, b: Rect) -> Option<Rect> {
    let both = Rect {
        x0: a.x0.max(b.x0),
        y0: a.y0.max(b.y0),
        x1: a.x1.min(b.x1),
        y1: a.y1.min(b.y1),
    };
    (both.x0 < both.x1 && both.y0 < both.y1).then_some(both)
}

/// A box of `width` by `height` in the middle of `page`, to a thousandth of a point.
fn centred(page: Rect, width: f64, height: f64) -> Rect {
    let round = |n: f64| (n * 1000.0).round() / 1000.0;
    let (x, y) = (f64::midpoint(page.x0, page.x1), f64::midpoint(page.y0, page.y1));
    Rect {
        x0: round(x - width / 2.0),
        y0: round(y - height / 2.0),
        x1: round(x + width / 2.0),
        y1: round(y + height / 2.0),
    }
}

/// Give every page one finished size, and boxes that lie within each other: finished size, bleed, crop, sheet.
pub(crate) fn boxes(draft: &mut Draft, print: &Print) {
    const KEYS: [&[u8]; 5] = [b"MediaBox", b"CropBox", b"BleedBox", b"TrimBox", b"ArtBox"];
    let pages = draft.doc.pages();
    let read = pages.iter().map(|page| {
        let boxes = KEYS.map(|key| page.get(key).and_then(|b| rect(&draft.doc, b)));
        let number = |key: &[u8]| page.get(key).and_then(|n| draft.doc.number(n));
        let sideways = number(b"Rotate").is_some_and(|r| r.rem_euclid(180.0) != 0.0);
        let unit = number(b"UserUnit").unwrap_or(1.0);
        (Spot::object(page.num), boxes, unit, sideways)
    });
    let read: Vec<_> = read.collect();
    for (at, (page, [media, crop, bleed, trim, art], unit, sideways)) in (1..).zip(read) {
        let Some(media) = media else { continue };
        let visible = crop.map_or(media, |c| shared(c, media).unwrap_or(media));
        let bled = bleed.and_then(|b| shared(b, media));
        let stated = trim.or(art);
        let finished = stated.unwrap_or_else(|| match print.trim {
            Some((width, height)) => {
                let (width, height) = if sideways { (height, width) } else { (width, height) };
                centred(visible, width * POINTS / unit, height * POINTS / unit)
            }
            None => bled.and_then(|b| shared(b, visible)).unwrap_or(visible),
        });
        let beyond = |i: &Rect| {
            let sides = [
                i.x0 - finished.x0,
                i.y0 - finished.y0,
                finished.x1 - i.x1,
                finished.y1 - i.y1,
            ];
            sides.iter().any(|side| side * unit > ROUNDED)
        };
        let Some(inside) = shared(finished, media).filter(|i| !beyond(i)) else {
            draft.refuse(format!("the finished size of page {at} goes beyond its sheet"));
            continue;
        };
        if trim.is_some() && draft.remove(&page, b"ArtBox") {
            draft.note(BOXES, "an art box beside a trim box is removed");
        }
        let key: &[u8] = if trim.is_none() && art.is_some() {
            b"ArtBox"
        } else {
            b"TrimBox"
        };
        let what = match (stated, print.trim) {
            (Some(_), _) => "a finished size a hair beyond the sheet ends with it",
            (None, Some(_)) => "the finished size given is put in the middle of a page that states none",
            (None, None) => {
                "a page that states no finished size is taken to be cut at its edges: see that it has no bleed or \
                 marks, or give the size with --trim-mm"
            }
        };
        change(draft, &page, key, stated, inside, what);
        let new = bled.map(|b| union(b, inside));
        if let Some(new) = new {
            let what = "a bleed box is put around the finished size and within the sheet";
            change(draft, &page, b"BleedBox", bleed, new, what);
        } else if draft.remove(&page, b"BleedBox") {
            draft.note(BOXES, "a bleed box that is none is removed");
        }
        if crop.is_some() {
            let what = "a crop box is put around the bleed and the finished size, so more of the page may show";
            let new = union(visible, new.unwrap_or(inside));
            change(draft, &page, b"CropBox", crop, new, what);
        }
    }
    viewer(draft);
}

/// Give the page the box `new` under `key`, where that is not what it `had`.
fn change(draft: &mut Draft, page: &Spot, key: &[u8], had: Option<Rect>, new: Rect, what: &str) {
    if had != Some(new) {
        let sides = [new.x0, new.y0, new.x1, new.y1].map(|n| Value::Real(n).into());
        draft.set(page, key, Value::Array(sides.into()));
        draft.note(BOXES, what);
    }
}

/// Take out what a viewer is told to show or print of a page, when that is not what PDF/X allows.
fn viewer(draft: &mut Draft) {
    let Some(preferences) = draft.get(&draft.catalog(), b"ViewerPreferences") else {
        return;
    };
    let bleeds = draft.pages().iter().all(|page| draft.has(page, b"BleedBox"));
    for key in [b"ViewArea".as_slice(), b"ViewClip", b"PrintArea", b"PrintClip"] {
        let area = draft.name(&preferences, key);
        let allowed = area == Some(b"MediaBox") || (bleeds && area == Some(b"BleedBox"));
        if !allowed && draft.remove(&preferences, key) {
            draft.note(
                "X-4 6.21",
                "a viewer is no longer told to show or print another part of a page",
            );
        }
    }
}

// ---- Fonts ----

/// Leave the programs of symbolic TrueType fonts the one `cmap` subtable that is read.
pub(crate) fn one_cmap(draft: &mut Draft) {
    for font in draft.dicts() {
        let descriptor = draft
            .get(&font, b"FontDescriptor")
            .filter(|_| draft.name(&font, b"Subtype") == Some(b"TrueType"));
        let symbolic = descriptor.filter(|d| draft.integer(d, b"Flags").is_some_and(|f| f & 4 != 0));
        let program = symbolic.and_then(|d| draft.get(&d, b"FontFile2").map(|program| (d, program.num)));
        let better = program.and_then(|(descriptor, num)| {
            let data = draft.data(num, false).unwrap_or_default();
            let several = cmap_subtables(&data).is_some_and(|count| count > 1);
            let better = several.then(|| with_one_cmap(&data)).flatten();
            better.map(|better| (descriptor, better))
        });
        if let Some((descriptor, better)) = better {
            // Another font may have the program for its other subtables.
            let length = i64::try_from(better.len()).unwrap_or_default();
            let num = draft.add_program(vec![(b"Length1", Value::Integer(length))], &better);
            draft.set(&descriptor, b"FontFile2", reference(num));
            draft.note(
                "X-4 6.5.4",
                "a symbolic TrueType font keeps the one table of codes that readers use",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{cited, spaces};
    use crate::common::jpx;
    use crate::common::sfnt::tests as sfnt;
    use crate::document::Document;
    use crate::findings::Level;
    use crate::pipeline::Limits;
    use crate::repair::draft::Draft;
    use crate::repair::testing::{file, given, made_with, options, print, refused_with, stream};
    use crate::repair::{Change, Colours, Options, Print};

    const FILL: &[u8] = b"0 0 0 1 k 0 0 9 9 re f";

    /// For print, with only what is given here.
    fn asked(condition: Option<&str>, profile: Option<Vec<u8>>) -> Options {
        Options {
            cmyk_profile: profile,
            print: Some(Print {
                condition: condition.map(str::to_owned),
                ..Print::default()
            }),
            ..options("2b")
        }
    }

    fn press() -> Vec<u8> {
        given().cmyk_profile.unwrap()
    }

    /// A text as the file writes it.
    fn written(text: &str) -> String {
        let hex: Vec<String> = text.bytes().map(|b| format!("{b:02X}")).collect();
        format!("<{}>", hex.concat())
    }

    /// Another profile of a press.
    fn other_press() -> Vec<u8> {
        let mut other = press();
        *other.last_mut().unwrap() ^= 1;
        other[84..100].fill(0);
        other
    }

    fn intent(kind: &str, rest: &str) -> String {
        format!("<< /Type /OutputIntent /S /{kind} {rest} >>")
    }

    /// A file of one page in CMYK with these output intents; the profile of a press is object 5, another one 6.
    fn intents(list: &[String]) -> Vec<u8> {
        file(
            &format!("/OutputIntents [{}]", list.concat()),
            "/Contents 4 0 R",
            &[
                &stream("", FILL),
                &stream("/N 4", &press()),
                &stream("/N 4", &other_press()),
            ],
        )
    }

    #[test]
    fn the_printing_condition_is_asked_for_and_not_guessed() {
        let plain = file("", "/Contents 4 0 R", &[&stream("", FILL)]);
        let why = refused_with(&plain, &asked(None, None));
        assert!(
            why.contains("give its profile with --cmyk-profile and its name with --output-condition"),
            "{why}"
        );
        let why = refused_with(&plain, &asked(None, Some(press())));
        assert!(why.contains("name it with --output-condition"), "{why}");
        let why = refused_with(&plain, &asked(Some("FOGRA39"), None));
        assert!(
            why.contains("made for FOGRA39 and does not hold the profile of that"),
            "{why}"
        );
        let mut screen = press();
        screen[12..16].copy_from_slice(b"mntr");
        let why = refused_with(&plain, &asked(Some("FOGRA39"), Some(screen)));
        assert!(
            why.contains("--cmyk-profile is no profile of an output device"),
            "{why}"
        );
        // Named as the registry does, whatever the case it is given in.
        made_with(&plain, &asked(Some(" fogra39 "), Some(press())))
            .did(&["X-4 6.4.2 the output intent for the printing condition FOGRA39 is made whole x1"])
            .has(&[
                "/S /GTS_PDFX",
                &written("FOGRA39"),
                &format!("/RegistryName {}", written("http://www.color.org")),
                "PDF/X-4",
            ]);
        // One the registry does not have needs no registry.
        made_with(&plain, &asked(Some("Our press"), Some(press())))
            .has(&[&written("Our press")])
            .lacks(&["/RegistryName"]);
    }

    #[test]
    fn what_the_file_says_of_its_printing_condition_counts() {
        let own = "/OutputConditionIdentifier (FOGRA39) /RegistryName (http://www.color.org) /Info (I)";
        let whole = intent("GTS_PDFX", &format!("{own} /DestOutputProfile 5 0 R"));
        let none = asked(None, None);
        let made = made_with(&intents(std::slice::from_ref(&whole)), &none);
        made.has(&[&written("FOGRA39")]);
        assert!(!made.changes.contains("is made whole"), "{}", made.changes);
        // Valid now, and not to be called something else.
        let again = made_with(&made.file, &none);
        assert_eq!((again.changes.as_str(), &again.file), ("", &made.file));
        for (options, why) in [
            (
                asked(Some("SWOP"), None),
                "made for FOGRA39, and --output-condition is SWOP",
            ),
            (asked(None, Some(other_press())), "--cmyk-profile is another one"),
        ] {
            let said = refused_with(&made.file, &options);
            assert!(said.contains(why), "{said}");
        }
        made_with(&made.file, &asked(Some("fogra39"), Some(press())));
        // An intent for a press that is not PDF/X's says as much; a vague one says nothing.
        let of_pdfa = intent("GTS_PDFA1", &format!("{own} /DestOutputProfile 5 0 R"));
        made_with(&intents(&[of_pdfa]), &none).has(&["/S /GTS_PDFX"]);
        let vague = intent(
            "GTS_PDFX",
            "/OutputConditionIdentifier (Custom) /Info (I) /DestOutputProfile 5 0 R",
        );
        made_with(&intents(std::slice::from_ref(&vague)), &none).has(&[&written("Custom")]);
        made_with(&intents(&[vague]), &asked(Some("FOGRA39"), None)).has(&[&written("FOGRA39")]);
        let nameless = intent("GTS_PDFX", "/OutputConditionIdentifier 1 /DestOutputProfile 5 0 R");
        let why = refused_with(&intents(&[nameless]), &none);
        assert!(why.contains("name it with --output-condition"), "{why}");
        // The profile that is missing is the one given.
        let named = intent("GTS_PDFX", own);
        made_with(&intents(&[named]), &asked(None, Some(press())))
            .did(&["the output intent for the printing condition FOGRA39 is made whole"]);
    }

    #[test]
    fn a_file_has_one_printing_condition() {
        let with = |name: &str, profile: u8| {
            let rest = format!("/OutputConditionIdentifier ({name}) /Info (I) /DestOutputProfile {profile} 0 R");
            intent("GTS_PDFX", &rest)
        };
        let none = asked(None, None);
        for two in [
            [with("FOGRA39", 5), with("SWOP", 5)],
            [with("FOGRA39", 5), with("FOGRA39", 6)],
        ] {
            let why = refused_with(&intents(&two), &none);
            assert!(why.contains("output intents for several printing conditions"), "{why}");
        }
        let made = made_with(&intents(&[with("FOGRA39", 5), with("FOGRA39", 5)]), &none);
        made.did(&["a second output intent for the same printing condition is removed"]);
        assert_eq!(made.text.matches("/GTS_PDFX").count(), 1, "{}", made.text);
    }

    #[test]
    fn the_registry_is_named_as_pdfx_names_it() {
        let with = |registry: &str| {
            let rest = format!(
                "/OutputConditionIdentifier (FOGRA39) /Info (I) /RegistryName ({registry}) /DestOutputProfile 5 0 R"
            );
            made_with(&intents(&[intent("GTS_PDFX", &rest)]), &asked(None, None))
        };
        for near in ["www.color.org", "https://www.color.org/", "http://color.org"] {
            with(near)
                .did(&["X-4 6.4.2 the ICC's registry"])
                .has(&[&format!("/RegistryName {}", written("http://www.color.org"))]);
        }
        with("http://example.org").has(&[&format!("/RegistryName {}", written("http://example.org"))]);
    }

    fn painted(paint: &str, resources: &str, more: &[&[u8]]) -> Vec<u8> {
        let paint = stream("", paint.as_bytes());
        let all: Vec<&[u8]> = std::iter::once(paint.as_slice()).chain(more.iter().copied()).collect();
        file("", &format!("/Contents 4 0 R /Resources << {resources} >>"), &all)
    }

    #[test]
    fn cmyk_in_the_profile_of_the_press_is_device_cmyk() {
        let paint = "/G gs /A cs 0 0 0 1 scn 0 0 9 9 re f";
        let with = |state: &str, profile: &[u8], more: &str| {
            let spaces = format!(
                "/ExtGState << /G << {state} >> >> /ColorSpace << /A [/ICCBased 5 0 R] /D [/ICCBased 6 0 R] /E [/ICCBased 7] {more} >>"
            );
            let rgb = lcms2::Profile::new_srgb().icc().unwrap();
            painted(
                &format!("{paint} /D cs 1 0 0 scn 0 0 9 9 re f"),
                &spaces,
                &[&stream("/N 4", profile), &stream("/N 3", &rgb)],
            )
        };
        let is_device = "X-4 6.4.3 CMYK in the profile of the printing condition itself is DeviceCMYK";
        made_with(&with("", &press(), "/DefaultCMYK [/ICCBased 5 0 R]"), &print())
            .did(&[is_device])
            .has(&["/A /DeviceCMYK"])
            .lacks(&["/DefaultCMYK"]);
        // That nobody can read means nothing else.
        made_with(&with("", b"none", ""), &print()).did(&[is_device]);
        let other = made_with(&with("", &other_press(), ""), &print());
        assert!(!other.changes.contains(is_device), "{}", other.changes);
        // CMYK with a profile knocks out what is under it, whatever the mode; `DeviceCMYK` would not in mode 1.
        for profile in [press(), other_press()] {
            made_with(&with("/op true /OPM 1", &profile, ""), &print())
                .did(&["6.2.4.2 overprint mode 1"])
                .lacks(&["/OPM 1"]);
        }
        // Without one the mode is what the job relies on.
        let device = painted(
            "/G gs 0 0 0 1 k 0 0 9 9 re f",
            "/ExtGState << /G << /op true /OPM 1 >> >>",
            &[],
        );
        made_with(&device, &print()).has(&["/OPM 1"]);
        let both = painted(
            &format!("{paint} 0 0 0 1 k 0 0 9 9 re f"),
            "/ExtGState << /G << /op true /OPM 1 >> >> /ColorSpace << /A [/ICCBased 5 0 R] >>",
            &[&stream("/N 4", &other_press())],
        );
        let why = refused_with(&both, &print());
        assert!(
            why.contains("overprint mode 1 is set for DeviceCMYK and for CMYK with a profile"),
            "{why}"
        );
    }

    #[test]
    fn a_jpeg_2000_image_has_one_colour_specification() {
        use jpx::tests::{colr, file as jp2, ihdr};
        let twice = jp2(&[ihdr(3, 7), colr(16), colr(17)], &[8, 8, 8]);
        let image = stream(
            "/Type /XObject /Subtype /Image /Width 1 /Height 1 /Filter /JPXDecode",
            &twice,
        );
        let page = painted("9 0 0 9 0 0 cm /I Do", "/XObject << /I 5 0 R >>", &[&image]);
        made_with(&page, &print()).did(&["X-4 6.27 a JPEG 2000 image keeps the first of its colour specifications x1"]);
    }

    fn sized(page: &str, options: &Options) -> super::super::testing::Made {
        made_with(&file("", page, &[]), options)
    }

    #[test]
    fn what_cannot_be_judged_is_not_valid() {
        let left = super::left(b"no PDF", Level::X4, &Limits::default());
        assert!(left.iter().any(|why| why.contains("the file was refused")), "{left:?}");
    }

    #[test]
    fn a_page_without_a_sheet_is_refused() {
        let pages: [(u32, &[u8]); 3] = [
            (1, b"<< /Type /Catalog /Pages 2 0 R >>"),
            (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>"),
            (3, b"<< /Type /Page /Parent 2 0 R >>"),
        ];
        let file = crate::document::test_pdf::classic(&pages, "<< /Size SIZE /Root 1 0 R >>");
        assert!(refused_with(&file, &print()).contains("no MediaBox"));
    }

    #[test]
    fn a_page_has_a_finished_size() {
        let of = |trim: (f64, f64)| {
            let mut options = print();
            options.print.as_mut().unwrap().trim = Some(trim);
            options
        };
        sized("", &print())
            .did(&["X-4 6.12 a page that states no finished size is taken to be cut at its edges"])
            .has(&["/TrimBox [0.0 0.0 99.0 99.0]"]);
        sized("/BleedBox [3 3 96 96]", &print()).has(&["/TrimBox [3.0 3.0 96.0 96.0]"]);
        sized("/CropBox [200 200 300 300]", &print()).has(&["/TrimBox [0.0 0.0 99.0 99.0]"]);
        // 25.4 mm are 72 points, of a page on its side too.
        let given = "the finished size given is put in the middle";
        sized("", &of((25.4, 12.7)))
            .did(&[given])
            .has(&["/TrimBox [13.5 31.5 85.5 67.5]"]);
        sized("/Rotate 90", &of((25.4, 12.7))).has(&["/TrimBox [31.5 13.5 67.5 85.5]"]);
        sized("/UserUnit 2", &of((25.4, 12.7))).has(&["/TrimBox [31.5 40.5 67.5 58.5]"]);
        // What the page says itself counts.
        let stated = sized("/TrimBox [9 9 90 90]", &of((25.4, 25.4)));
        assert!(!stated.changes.contains("X-4 6.12"), "{}", stated.changes);
        let why = refused_with(&file("", "", &[]), &of((210.0, 297.0)));
        assert!(
            why.contains("the finished size of page 1 goes beyond its sheet"),
            "{why}"
        );
        let why = refused_with(&file("", "/TrimBox [200 200 300 300]", &[]), &print());
        assert!(
            why.contains("the finished size of page 1 goes beyond its sheet"),
            "{why}"
        );
    }

    #[test]
    fn boxes_lie_within_each_other() {
        sized("/TrimBox [9 9 90 90] /ArtBox [9 9 80 80]", &print())
            .did(&["an art box beside a trim box is removed"])
            .lacks(&["/ArtBox"]);
        sized("/ArtBox [9 9 80 80]", &print())
            .has(&["/ArtBox"])
            .lacks(&["/TrimBox"]);
        sized("/TrimBox [0 0 99.2 99]", &print())
            .did(&["a finished size a hair beyond the sheet ends with it"])
            .has(&["/TrimBox [0.0 0.0 99.0 99.0]"]);
        sized(
            "/TrimBox [9 9 90 90] /BleedBox [12 -5 120 95] /CropBox [20 20 50 50]",
            &print(),
        )
        .did(&[
            "a bleed box is put around the finished size and within the sheet",
            "a crop box is put around the bleed and the finished size",
        ])
        .has(&["/BleedBox [9.0 0.0 99.0 95.0]", "/CropBox [9.0 0.0 99.0 95.0]"]);
        sized("/TrimBox [9 9 90 90] /BleedBox [200 200 300 300]", &print())
            .did(&["a bleed box that is none is removed"])
            .lacks(&["/BleedBox"]);
    }

    #[test]
    fn a_viewer_shows_and_prints_what_pdfx_allows() {
        let with = |page: &str| {
            let preferences =
                "/ViewerPreferences << /ViewArea /TrimBox /ViewClip /MediaBox /PrintArea /BleedBox /Duplex /Simplex >>";
            made_with(&file(preferences, page, &[]), &print())
        };
        with("")
            .did(&["X-4 6.21 a viewer is no longer told to show or print another part of a page x2"])
            .has(&["/ViewClip", "/Duplex"]);
        with("/BleedBox [0 0 99 99]").has(&["/PrintArea /BleedBox"]);
    }

    #[test]
    fn a_symbolic_font_keeps_one_table_of_codes() {
        let two = sfnt::with_cmaps(&[(1, 0), (3, 0)]);
        let one = sfnt::with_cmaps(&[(3, 0)]);
        for (flags, program, is_mended) in [(4, &two, true), (4, &one, false), (32, &two, false)] {
            let descriptor = format!("<< /Type /FontDescriptor /Flags {flags} /FontFile2 6 0 R >>");
            let font = b"<< /Type /Font /Subtype /TrueType /FontDescriptor 5 0 R >>";
            let mut draft = Draft::new(
                Document::open(
                    &file(
                        "",
                        "/Resources << /Font << /F 4 0 R >> >>",
                        &[font, descriptor.as_bytes(), &stream("", program)],
                    ),
                    &Limits::default(),
                )
                .unwrap(),
            );
            super::one_cmap(&mut draft);
            assert_eq!(draft.changes().len(), usize::from(is_mended), "{flags}");
        }
    }

    /// To be made this level of PDF/X.
    fn older(level: Level) -> Options {
        Options {
            print: Some(Print {
                level,
                ..print().print.unwrap()
            }),
            cmyk_profile: Some(crate::repair::testing::press()),
            ..print()
        }
    }

    #[test]
    fn older_levels_say_what_they_are_in_the_document_information() {
        let given = file("", "/Contents 4 0 R", &[&stream("", FILL)]);
        let made = made_with(&given, &older(Level::X1a2001));
        let says = |key: &str, text: &str| format!("/{key} {}", written(text));
        made.has(&[
            &says("GTS_PDFXVersion", "PDF/X-1:2001"),
            &says("GTS_PDFXConformance", "PDF/X-1a:2001"),
        ])
        .has(&[
            &says("Title", "Job"),
            "/Trapped /False",
            "/CreationDate <443A32",
            "/ModDate <443A32",
        ])
        .lacks(&["pdfxid"])
        .did(&["X-1a 6.13 the document information says", "X-1a 6.3.2 ", "X-1a 6.14 "]);
        assert!(!made.changes.contains("X-4"), "{}", made.changes);
        // Made another one, it says that and nothing of before.
        let made = made_with(&made.file, &older(Level::X32002));
        made.has(&[&says("GTS_PDFXVersion", "PDF/X-3:2002")])
            .lacks(&["GTS_PDFXConformance"])
            .did(&["X-3 6.6 "]);
        assert!(!made.changes.contains("X-4"), "{}", made.changes);
        let trapped = "<?xpacket begin='' id=''?><rdf:RDF xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#'>\
                       <rdf:Description rdf:about='' xmlns:pdf='http://ns.adobe.com/pdf/1.3/'>\
                       <pdf:Trapped>True</pdf:Trapped></rdf:Description></rdf:RDF><?xpacket end='w'?>";
        let trapped = stream("/Type /Metadata /Subtype /XML", trapped.as_bytes());
        let given = file("/Metadata 4 0 R", "", &[&trapped]);
        made_with(&given, &older(Level::X1a2001)).has(&["/Trapped /True"]);
    }

    #[test]
    fn rgb_with_a_profile_is_for_the_one_level_that_has_it() {
        let given = file("", "/Contents 4 0 R", &[&stream("", b"1 0 0 rg 0 0 9 9 re f")]);
        made_with(&given, &older(Level::X32002)).has(&["/ICCBased"]);
        let why = refused_with(&given, &older(Level::X1a2001));
        assert!(why.contains("PDF/X-1a:2001 x1a."), "{why}");
    }

    #[test]
    fn images_are_stored_as_pdf_1_3_has_them() {
        let shown = |more: &str, data: &[u8], others: &[&[u8]]| {
            let own = format!("/Type /XObject /Subtype /Image {more}");
            let (paint, own) = (stream("", b"9 0 0 9 0 0 cm /I Do"), stream(&own, data));
            let mut all: Vec<&[u8]> = vec![&paint, &own];
            all.extend(others);
            file("", "/Contents 4 0 R /Resources << /XObject << /I 5 0 R >> >>", &all)
        };
        let grey = "/ColorSpace /DeviceGray";
        let deep = shown(
            &format!("/Width 1 /Height 1 {grey} /BitsPerComponent 16"),
            &[128, 7],
            &[],
        );
        let made = made_with(&deep, &older(Level::X1a2001));
        made.has(&["/BitsPerComponent 8"])
            .holds(&[128])
            .did(&["X-1a 6.8 an image is stored in a way PDF 1.3 has"]);
        made_with(&deep, &print()).has(&["/BitsPerComponent 16"]);
        let odd = shown(&format!("/Width 9 /Height 9 {grey} /BitsPerComponent 16"), &[1], &[]);
        let why = refused_with(&odd, &older(Level::X1a2001));
        assert!(why.contains("cannot be stored as PDF 1.3 has it"), "{why}");
        let plain = shown(&format!("/Width 8 /Height 1 {grey} /BitsPerComponent 8"), &[9; 8], &[]);
        made_with(&plain, &older(Level::X1a2001)).lacks(&["PDF 1.3"]);
    }

    #[test]
    fn dark_ink_is_printed_as_it_is() {
        let resources = "/Resources << /ExtGState << /G << /TR2 /Default >> >> >>";
        let paint = stream("", b"/G gs 0 0 0 1 k 0 0 9 9 re f");
        let given = file("", &format!("/Contents 4 0 R {resources}"), &[&paint]);
        made_with(&given, &older(Level::X1a2001)).lacks(&["/TR2"]);
    }

    #[test]
    fn clauses_are_those_of_the_level() {
        let of = |level, clause: &str| {
            let mut changes = [Change {
                clause: clause.to_owned(),
                what: String::new(),
                count: 1,
            }];
            cited(level, &mut changes);
            changes[0].clause.clone()
        };
        for (clause, first, second) in [
            ("6.4.2", "6.3.2", "6.2.2"),
            ("6.4.3", "6.3.1", "6.2.3"),
            ("6.5.4", "6.4", "6.3"),
            ("6.10.2", "6.13", "6.6"),
            ("6.12", "6.14", "6.7"),
            ("6.13", "6.15", "6.8"),
            ("6.17", "6.19", "6.12"),
            ("6.18", "6.20", "6.13"),
            ("6.27", "6.8", "6.4"),
            ("6.99", "6.2", "6.1"),
        ] {
            let clause = format!("X-4 {clause}");
            assert_eq!(of(Level::X1a2001, &clause), format!("X-1a {first}"));
            assert_eq!(of(Level::X32002, &clause), format!("X-3 {second}"));
            assert_eq!(of(Level::X4, &clause), clause);
        }
        assert_eq!(of(Level::X32002, "6.2.2"), "6.2.2");
    }

    #[test]
    fn a_press_of_black_alone_has_no_cmyk() {
        let white = lcms2::CIExyY {
            x: 0.3457,
            y: 0.3585,
            Y: 1.0,
        };
        let grey = lcms2::Profile::new_gray(&white, &lcms2::ToneCurve::new(1.0)).unwrap();
        let mut profile = grey.icc().unwrap();
        profile[12..16].copy_from_slice(b"prtr");
        let given = older(Level::X4);
        let options = Options {
            print: Some(Print {
                colours: Some(Colours::Cmyk),
                ..given.print.unwrap()
            }),
            cmyk_profile: Some(profile),
            ..given
        };
        let why = refused_with(&file("", "", &[]), &options);
        assert!(why.contains("not one that colours can be put in CMYK by"), "{why}");
    }

    #[test]
    fn nothing_says_more_of_colours_that_are_inks() {
        let all = "/ColorSpace << /DefaultGray /DeviceGray /DefaultRGB /DeviceRGB /DefaultCMYK /DeviceCMYK /Own /DeviceGray >>";
        let given = file("", &format!("/Resources << {all} >>"), &[]);
        let mut draft = Draft::new(Document::open(&given, &Limits::default()).unwrap());
        let print = Print {
            colours: Some(Colours::Cmyk),
            ..older(Level::X1a2001).print.unwrap()
        };
        super::older(&mut draft, &print);
        let left = spaces(&draft).into_iter().flat_map(|own| draft.keys(&own));
        assert_eq!(left.collect::<Vec<_>>(), [b"Own"]);
    }
}
