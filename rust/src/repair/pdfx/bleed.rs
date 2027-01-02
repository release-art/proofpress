//! Bleed for pages that have none: what is at a page's edges is mirrored outwards, as objects, not as a picture.
//!
//! The mirror images lie under the page, so that whatever the page has beyond its finished size already is what shows.

use std::collections::BTreeMap;

use super::super::content::contents;
use super::super::draft::{Draft, Spot, name, reference};
use super::{POINTS, ROUNDED, change, shared, union};
use crate::common::rect::{Rect, rect};
use crate::content::{self, Item, OPERATORS, Op};
use crate::document::{Dict, Object, Value};
use crate::findings::Location;
use crate::graphics::{self, Event, Kind};

/// Something a page paints.
struct Paint {
    /// Where in the content, after where the forms are drawn that it is in, and which forms those are.
    at: Vec<usize>,
    forms: Vec<u32>,
    kind: Kind,
    /// The box of what shows of it, unless that is all over; `None` when nothing does.
    #[expect(clippy::option_option, reason = "all over, in a box or not at all")]
    shows: Option<Option<Rect>>,
    /// How far a text moves the text position, and how far a kern of 1000 there does.
    moves: Option<(f64, f64)>,
}

/// Give every page `mm` of bleed around its finished size, where it does not say that it has that.
pub(crate) fn add(draft: &mut Draft, mm: f64) {
    contents(draft);
    let mut paints: BTreeMap<u32, Vec<Paint>> = BTreeMap::new();
    for event in graphics::walk(&draft.doc) {
        if let Event::Paint {
            kind,
            visible,
            ink,
            frames,
            ..
        } = event
            && let Some((Location::Page(page), inside)) = frames.split_first()
            && !ink.cell
        {
            let half = ink.stroke_width.unwrap_or(0.0) / 2.0;
            let shows = visible.map(|r| Rect {
                x0: r.x0 - half,
                y0: r.y0 - half,
                x1: r.x1 + half,
                y1: r.y1 + half,
            });
            paints.entry(*page).or_default().push(Paint {
                at: ink.at,
                forms: inside.iter().filter_map(Location::object).collect(),
                kind,
                shows: (shows.is_some() || kind == Kind::Shading).then_some(shows),
                moves: ink.show.map(|show| (show.advance, show.size * show.h_scale)),
            });
        }
    }
    for (number, page) in (1..).zip(draft.pages()) {
        one(draft, number, &page, mm, &paints.remove(&number).unwrap_or_default());
    }
}

fn one(draft: &mut Draft, number: u32, page: &Spot, mm: f64, paints: &[Paint]) {
    let pages = draft.doc.pages();
    let read = |key: &[u8]| pages.iter().find(|p| p.num == page.num).and_then(|p| p.get(key));
    let stated = |key: &[u8]| read(key).and_then(|b| rect(&draft.doc, b));
    let unit = read(b"UserUnit").and_then(|u| draft.doc.number(u)).unwrap_or(1.0);
    let wide = mm * POINTS / unit;
    let resources = read(b"Resources").cloned();
    let (media, crop, bleed) = (stated(b"MediaBox"), stated(b"CropBox"), stated(b"BleedBox"));
    let Some((media, trim)) = media.zip(stated(b"TrimBox").or_else(|| stated(b"ArtBox"))) else {
        return;
    };
    let outer = Rect {
        x0: trim.x0 - wide,
        y0: trim.y0 - wide,
        x1: trim.x1 + wide,
        y1: trim.y1 + wide,
    };
    // What the page says is bleed already is mirrored from its own edge on.
    let inner = bleed.and_then(|b| shared(b, outer)).unwrap_or(trim);
    let gaps = [
        inner.x0 - outer.x0,
        inner.y0 - outer.y0,
        outer.x1 - inner.x1,
        outer.y1 - inner.y1,
    ];
    let gaps = gaps.map(|gap| if gap * unit > ROUNDED { gap } else { 0.0 });
    if !gaps.iter().any(|gap| *gap > 0.0) {
        return;
    }
    if inner.x1 - inner.x0 < wide || inner.y1 - inner.y0 < wide {
        draft.refuse(format!("page {number} is smaller than the bleed to add"));
        return;
    }
    // One at most, since they are joined.
    let content = draft.one_or_more(draft.get(page, b"Contents"));
    let content: Vec<u32> = content.iter().filter(|c| draft.is_stream(c)).map(|c| c.num).collect();
    let data: Option<Vec<Vec<u8>>> = content.iter().map(|num| draft.doc.stream_data(*num)).collect();
    let Some(data) = data.map(|data| data.concat()) else {
        draft.refuse(format!("page {number} can get no bleed, as its content cannot be read"));
        return;
    };
    let mut images = Vec::new();
    // The four sides and the four corners: for each axis the band before the edge, and the edge it is mirrored at.
    let axis = |low: f64, high: f64, before: f64, after: f64| {
        [
            Some((low, high, None)),
            (before > 0.0).then_some((low, low + before, Some(low))),
            (after > 0.0).then_some((high - after, high, Some(high))),
        ]
    };
    let across = axis(inner.x0, inner.x1, gaps[0], gaps[2]);
    let along = axis(inner.y0, inner.y1, gaps[1], gaps[3]);
    for (x0, x1, left) in across.into_iter().flatten() {
        for (y0, y1, low) in along.into_iter().flatten() {
            let band = Rect { x0, y0, x1, y1 };
            let mirrored = |edge: Option<f64>| edge.map_or((1.0, 0.0), |edge| (-1.0, 2.0 * edge));
            let ((a, e), (d, f)) = (mirrored(left), mirrored(low));
            if (left.is_some() || low.is_some())
                && let Some((drawn, own)) =
                    part(draft, &data, resources.as_ref(), &reaching(paints, band, left, low), 0)
            {
                images.push((band, format!("{a} 0 0 {d} {e} {f} cm"), drawn, own));
            }
        }
    }
    let what = if images.is_empty() {
        format!("{mm} mm of bleed is added to a page with nothing at its edges, so it is white")
    } else {
        format!("{mm} mm of bleed is added to a page, whose edges are mirrored outwards")
    };
    draft.note(super::ASKED, what);
    if !images.is_empty() {
        place(draft, page, resources.as_ref(), &content, images);
    }
    let around = |old: Option<Rect>| union(old.unwrap_or(trim), outer);
    change(draft, page, b"MediaBox", Some(media), union(media, outer), ENLARGED);
    change(draft, page, b"BleedBox", bleed, around(bleed), ENLARGED);
    if crop.is_some() {
        change(draft, page, b"CropBox", crop, around(crop), ENLARGED);
    }
}

const ENLARGED: &str = "a page box is enlarged for the bleed";

/// Each of `paints`, and whether it shows in `band`; a text only when it reaches the edge, as letters are not to be seen
/// twice.
fn reaching(paints: &[Paint], band: Rect, left: Option<f64>, low: Option<f64>) -> Vec<(&Paint, bool)> {
    let meets = |from: f64, to: f64, edge: Option<f64>| edge.is_none_or(|edge| from <= edge && edge <= to);
    let shows = |paint: &Paint| {
        paint.shows.is_some_and(|shows| {
            shows.is_none_or(|r| {
                let is_text = matches!(paint.kind, Kind::Text(_));
                shared(r, band).is_some() && (!is_text || meets(r.x0, r.x1, left) && meets(r.y0, r.y1, low))
            })
        })
    };
    paints.iter().map(|paint| (paint, shows(paint))).collect()
}

/// Put `images` of the page's content, each of a band of it with how it is mirrored and its resources, under the page.
fn place(
    draft: &mut Draft,
    page: &Spot,
    resources: Option<&Object>,
    content: &[u32],
    images: Vec<(Rect, String, Vec<u8>, Value)>,
) {
    let mut under = b"/Artifact BMC".to_vec();
    let mut forms = Vec::new();
    for (Rect { x0, y0, x1, y1 }, mirrored, drawn, own) in images {
        let sides = [x0, y0, x1, y1].map(|n| Value::Real(n).into());
        // The box of a form does as much, but not everyone goes by it.
        let clip = format!("{x0} {y0} {} {} re W n\n", x1 - x0, y1 - y0);
        let form = vec![
            (b"Type".as_slice(), name(b"XObject")),
            (b"Subtype", name(b"Form")),
            (b"BBox", Value::Array(sides.into())),
            (b"Resources", own),
        ];
        let form = draft.add_stream(form, &[clip.as_bytes(), &drawn].concat());
        let named = spare(draft, resources, "Bleed", &forms);
        under.extend(format!("\nq {mirrored} /{named} Do Q").as_bytes());
        forms.push((named, form));
    }
    under.extend(b"\nEMC");
    let own = with_forms(draft, resources, &forms);
    draft.set(page, b"Resources", own);
    let under = draft.add_stream(Vec::new(), &under);
    let all = std::iter::once(&under).chain(content);
    let all = all.map(|num| reference(*num).into()).collect();
    draft.set(page, b"Contents", Value::Array(all));
}

/// The dictionary `object` is or refers to, or an empty one.
fn copy(draft: &Draft, object: Option<&Object>) -> Dict {
    let dict = object.and_then(|o| draft.doc.resolve(o)).and_then(Object::dict);
    dict.cloned().unwrap_or_default()
}

/// A name that no form in `resources` or in `taken` has.
fn spare(draft: &Draft, resources: Option<&Object>, prefix: &str, taken: &[(String, u32)]) -> String {
    let there = copy(draft, copy(draft, resources).get(b"XObject"));
    let mut names = (taken.len()..).map(|n| format!("{prefix}{n}"));
    let free = names.find(|name| there.get(name.as_bytes()).is_none() && taken.iter().all(|(other, _)| other != name));
    free.unwrap_or_default()
}

/// A copy of `resources` with `forms` added; others may share the one that is there.
fn with_forms(draft: &Draft, resources: Option<&Object>, forms: &[(String, u32)]) -> Value {
    let mut own = copy(draft, resources);
    if !forms.is_empty() {
        let mut all = copy(draft, own.get(b"XObject"));
        for (name, form) in forms {
            all.set(name.as_bytes(), reference(*form).into());
        }
        own.set(b"XObject", Value::Dict(all).into());
    }
    Value::Dict(own)
}

/// What is written so far of a part of a content.
#[derive(Default)]
struct Part {
    out: Vec<u8>,
    /// The path being built, which goes before what paints it or makes it a clip.
    path: Vec<u8>,
    clips: bool,
    /// Whether something is painted since the last `q` that is open.
    painted: bool,
    /// Where each open `q` is, whether something was painted before it, and how many layers were open.
    saved: Vec<(usize, bool, usize)>,
    /// The marked contents that are open: whether each is a layer, which is kept.
    marks: Vec<bool>,
}

impl Part {
    fn write(&mut self, piece: &[u8]) {
        if !piece.is_empty() {
            self.out.extend(piece);
            self.out.push(b'\n');
        }
    }

    fn layers(&self) -> usize {
        self.marks.iter().filter(|layer| **layer).count()
    }

    /// `Q`; what was saved for nothing goes.
    fn restore(&mut self) {
        let Some((at, before, layers)) = self.saved.pop() else {
            return;
        };
        if self.painted || layers != self.layers() {
            self.write(b"Q");
        } else {
            self.out.truncate(at);
        }
        self.painted |= before;
    }

    fn end_path(&mut self, paints: Option<&[u8]>) {
        let path = std::mem::take(&mut self.path);
        let clips = std::mem::take(&mut self.clips);
        if let Some(op) = paints.or(clips.then_some(b"n")) {
            self.out.extend(path);
            self.write(op);
        }
        self.painted |= paints.is_some();
    }
}

/// The content `data`, `depth` forms into the page, with only those of `paints` that are wanted, and its resources;
/// `None` when that is nothing. Its marks for the document's structure go, as they are the page's.
#[expect(clippy::too_many_lines, reason = "one arm for each kind of operator")]
fn part(
    draft: &mut Draft,
    data: &[u8],
    resources: Option<&Object>,
    paints: &[(&Paint, bool)],
    depth: usize,
) -> Option<(Vec<u8>, Value)> {
    if !paints.iter().any(|(_, wanted)| *wanted) {
        return None;
    }
    let mut here: BTreeMap<usize, Vec<(&Paint, bool)>> = BTreeMap::new();
    let reached = paints
        .iter()
        .filter_map(|own| own.0.at.get(depth).map(|at| (*at, *own)));
    reached.for_each(|(at, own)| here.entry(at).or_default().push(own));
    // What is read to know the colours of an inline image's space does not matter: its data is found by the same rule.
    let content = content::read(&[data], draft.doc.limits(), &|_| None);
    let mut kept = Part::default();
    let mut forms: Vec<(String, u32)> = Vec::new();
    // How far texts that are left out would have gone the next one on their line.
    let mut gone = 0.0;
    for item in &content.items {
        let op = match item {
            Item::Op(op) => op,
            Item::Image(image) => {
                if here
                    .get(&image.at.offset)
                    .is_some_and(|p| p.iter().any(|(_, wanted)| *wanted))
                {
                    let end = image.data.offset + image.len;
                    let rest = data.get(end..).unwrap_or_default();
                    let ei = rest.windows(2).position(|w| w == b"EI").unwrap_or_default();
                    kept.write(data.get(image.at.offset..end + ei + 2).unwrap_or_default());
                    kept.painted = true;
                }
                continue;
            }
        };
        let start = op.operands.first().map_or(op.at.offset, |first| first.start);
        let whole = data.get(start..op.at.offset + op.name.len()).unwrap_or_default();
        let painted = here.get(&op.at.offset).map_or_default(Vec::as_slice);
        let is_wanted = painted.iter().any(|(_, wanted)| *wanted);
        match op.name.as_slice() {
            b"q" => {
                let layers = kept.layers();
                kept.saved
                    .push((kept.out.len(), std::mem::take(&mut kept.painted), layers));
                kept.write(whole);
            }
            b"Q" => kept.restore(),
            b"m" | b"l" | b"c" | b"v" | b"y" | b"re" | b"h" => {
                kept.path.extend(whole);
                kept.path.push(b'\n');
            }
            b"W" | b"W*" => {
                kept.path.extend(whole);
                kept.path.push(b'\n');
                kept.clips = true;
            }
            b"f" | b"F" | b"f*" | b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*" => {
                kept.end_path(is_wanted.then_some(op.name.as_slice()));
            }
            b"n" => kept.end_path(None),
            b"BMC" | b"BDC" => {
                let layer = op.operands.first().and_then(Object::name) == Some(b"OC");
                kept.marks.push(layer);
                if layer {
                    kept.write(whole);
                }
            }
            b"EMC" => {
                if kept.marks.pop() == Some(true) {
                    kept.write(whole);
                }
            }
            b"Do" if is_wanted && !painted.iter().all(|(_, wanted)| *wanted) => {
                // A form of which a part is enough.
                const GONE: [&[u8]; 5] = [b"Length", b"Filter", b"DecodeParms", b"StructParents", b"StructParent"];
                let num = painted.first().and_then(|(paint, _)| paint.forms.get(depth)).copied();
                let form = Object::from(reference(num.unwrap_or_default()));
                let mut dict = copy(draft, Some(&form));
                let inside = num.and_then(|num| draft.doc.stream_data(num)).unwrap_or_default();
                let own = dict.get(b"Resources").cloned();
                let made = part(draft, &inside, own.as_ref().or(resources), painted, depth + 1);
                let (inside, own) = made.unwrap_or((Vec::new(), Value::Dict(Dict::default())));
                dict.retain(|(key, _)| !GONE.contains(&key.as_slice()));
                dict.set(b"Resources", own.into());
                let entries = dict
                    .entries()
                    .iter()
                    .map(|(key, value)| (key.as_slice(), value.value.clone()));
                let form = draft.add_stream(entries.collect(), &inside);
                let named = spare(draft, resources, "Part", &forms);
                kept.write(format!("/{named} Do").as_bytes());
                forms.push((named, form));
                kept.painted = true;
            }
            b"Do" | b"sh" => {
                if is_wanted {
                    kept.write(whole);
                    kept.painted = true;
                }
            }
            b"Tj" | b"TJ" | b"'" | b"\"" => {
                let next_line = matches!(op.name.as_slice(), b"'" | b"\"");
                if next_line {
                    gone = 0.0;
                }
                let own = painted.iter().find_map(|(paint, _)| paint.moves);
                let is_clip = painted.iter().any(|(paint, _)| matches!(paint.kind, Kind::Text(4..)));
                if is_wanted || is_clip {
                    let by = own.map_or(0.0, |(_, unit)| -1000.0 * gone / unit);
                    if gone != 0.0 && by.is_finite() {
                        kept.write(format!("[{}] TJ", (by * 1000.0).round() / 1000.0).as_bytes());
                    }
                    gone = 0.0;
                    kept.write(whole);
                    kept.painted |= is_wanted;
                } else {
                    gone += own.map_or(0.0, |(by, _)| by);
                    kept.write(&spacing(op, data));
                    if next_line {
                        kept.write(b"T*");
                    }
                }
            }
            b"MP" | b"DP" | b"BX" | b"EX" => {}
            known if OPERATORS.contains(&known) => {
                if matches!(known, b"BT" | b"Tm" | b"Td" | b"TD" | b"T*") {
                    gone = 0.0;
                }
                kept.write(whole);
            }
            _ => {}
        }
    }
    while !kept.saved.is_empty() {
        kept.restore();
    }
    let open = kept.layers();
    kept.out.extend(b"EMC\n".repeat(open));
    let own = match resources {
        Some(shared) if forms.is_empty() && shared.reference().is_some() => shared.value.clone(),
        _ => with_forms(draft, resources, &forms),
    };
    kept.painted.then_some((kept.out, own))
}

/// What a text that is left out sets for those after it.
fn spacing(op: &Op, data: &[u8]) -> Vec<u8> {
    let (Some(word), Some(char), Some(_)) = (op.operands.first(), op.operands.get(1), op.operands.get(2)) else {
        return Vec::new();
    };
    let written = |operand: &Object| data.get(operand.start..operand.end).unwrap_or_default().to_vec();
    [written(word), b" Tw ".to_vec(), written(char), b" Tc".to_vec()].concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;
    use crate::document::test_pdf::classic;
    use crate::pipeline::Limits;
    use crate::repair::testing::{Made, file, made_with, print, refused_with, stream};
    use crate::repair::{Options, Print, look};

    /// For print, with 3 mm of bleed: 8.504 points.
    fn bled() -> Options {
        let asked = print();
        Options {
            print: Some(Print {
                bleed: Some(3.0),
                ..asked.print.unwrap()
            }),
            ..asked
        }
    }

    #[track_caller]
    fn with(page: &str, content: &str, more: &[&[u8]]) -> Made {
        let content = stream("", content.as_bytes());
        let mut all: Vec<&[u8]> = vec![&content];
        all.extend(more);
        made_with(&file("", &format!("/Contents 4 0 R {page}"), &all), &bled())
    }

    /// The mirrored parts of a page: the content of each.
    fn parts(made: &Made) -> Vec<String> {
        let doc = Document::open(&made.file, &Limits::default()).unwrap();
        let is_part = |object: &Object| {
            let form = object
                .dict()
                .is_some_and(|d| d.get(b"Subtype").and_then(Object::name) == Some(b"Form"));
            form && object
                .dict()
                .is_some_and(|d| d.get(b"BBox").is_some() && d.get(b"Matrix").is_none())
        };
        let parts = doc.objects().filter(|(_, object, ..)| is_part(object));
        parts
            .map(|(num, ..)| String::from_utf8(doc.stream_data(num).unwrap()).unwrap())
            .collect()
    }

    #[test]
    fn what_is_at_the_edges_is_mirrored_under_the_page() {
        let made = with("", "0 0 0 1 k 0 0 99 99 re f", &[]);
        made.did(&["asked 3 mm of bleed is added to a page, whose edges are mirrored outwards x1"])
            .has(&[
                "/Bleed7",
                "/TrimBox [0.0 0.0 99.0 99.0]",
                "/BleedBox [-8.50393700787401",
            ]);
        assert_eq!(parts(&made).len(), 8);
        // Grown on all sides, black to the new edge, and the same within the old one.
        let pages = crate::preview::render(&made.file, 72.0, None).unwrap();
        let mut png = png::Decoder::new(std::io::Cursor::new(&pages[0])).read_info().unwrap();
        let mut pixels = vec![0; png.output_buffer_size().unwrap()];
        let info = png.next_frame(&mut pixels).unwrap();
        assert_eq!((info.width, info.height), (116, 116));
        let channels = info.color_type.samples();
        let dark = pixels.chunks(channels).filter(|p| p[0] < 90).count();
        assert!(dark >= 114 * 114, "{dark}");
        let old = file("", "/Contents 4 0 R", &[&stream("", b"0 0 0 1 k 0 0 99 99 re f")]);
        assert_eq!(look(&old, &made.file).unwrap().changed, []);
        // What has its bleed is left alone, byte for byte.
        let again = made_with(&made.file, &bled());
        assert!(again.file == made.file && again.changes.is_empty(), "{}", again.changes);
    }

    #[test]
    fn only_what_reaches_a_side_is_mirrored_there() {
        // A strip at the left, half way up, in a colour of its own, and one in the middle.
        let made = with("", "q 0 1 0 0 k 0 40 5 9 re f Q q 1 0 0 0 k 50 50 9 9 re f Q", &[]);
        assert_eq!(
            parts(&made),
            ["0 0 8.503937007874017 99 re W n\nq\n0 1 0 0 k\n0 40 5 9 re\nf\nQ\n"]
        );
        made.has(&["/Bleed0"]).lacks(&["/Bleed1"]);
        // The edge at x = 0 is where it turns.
        made.holds(b"/Artifact BMC\nq -1 0 0 1 0 0 cm /Bleed0 Do Q\nEMC");
        with("", "1 0 0 0 k 50 50 9 9 re f", &[])
            .did(&["3 mm of bleed is added to a page with nothing at its edges, so it is white"])
            .lacks(&["/Bleed0"]);
        let paint = stream("", b"0 0 0 1 k 0 0 99 99 re f");
        made_with(&file("", "/Contents [4 0 R]", &[&paint]), &bled()).has(&["/Bleed7"]);
        // A page without content, and one with a sheet around it.
        made_with(&file("", "", &[]), &bled()).did(&["so it is white"]);
        with(
            "/TrimBox [20 20 80 80] /CropBox [10 10 90 90]",
            "0 0 0 1 k 20 40 9 9 re f",
            &[],
        )
        .has(&["/MediaBox [0 0 99 99]", "/BleedBox [11.49", "/CropBox [10 10 90 90]"])
        .holds(b"/Artifact BMC\nq -1 0 0 1 40 0 cm /Bleed0 Do Q\nEMC");
        with("/CropBox [10 10 90 90]", "", &[]).has(&["/CropBox [1.49"]);
    }

    #[test]
    fn a_page_keeps_the_bleed_it_has() {
        let all = "0 0 0 1 k 0 0 99 99 re f";
        let has = with("/TrimBox [10 10 89 89] /BleedBox [1 1 98 98]", all, &[]);
        has.lacks(&["/Bleed0"]);
        assert!(!has.changes.contains("asked"), "{}", has.changes);
        // On the left alone it has less: a point, and is mirrored at that.
        with("/TrimBox [10 10 89 89] /BleedBox [9 1 98 98]", all, &[])
            .has(&["/Bleed0"])
            .lacks(&["/Bleed1"])
            .holds(b"/Artifact BMC\nq -1 0 0 1 18 0 cm /Bleed0 Do Q\nEMC");
    }

    #[test]
    fn a_page_smaller_than_its_bleed_is_refused() {
        let small = file("", "/TrimBox [1 1 9 90]", &[]);
        assert_eq!(refused_with(&small, &bled()), "page 1 is smaller than the bleed to add");
    }

    #[test]
    fn a_unit_of_its_own_counts() {
        with("/UserUnit 2", "", &[]).has(&["/BleedBox [-4.25196850393700"]);
    }

    #[test]
    fn a_form_is_cut_too() {
        let inner = "0 1 0 0 k 0 40 5 9 re f 1 0 0 0 k 50 50 9 9 re f";
        let inner = stream("/Subtype /Form /BBox [0 0 99 99] /StructParents 1", inner.as_bytes());
        let outer = "/Subtype /Form /BBox [0 0 99 99] /Resources << /XObject << /Y 6 0 R >> >>";
        let outer = stream(outer, b"/Y Do 50 50 9 9 re f");
        let list = "/Resources << /XObject << /X 5 0 R /Part0 5 0 R >> >>";
        let made = with(list, "q /X Do Q", &[&outer, &inner]);
        assert!(parts(&made).iter().any(|own| own.ends_with("n\nq\n/Part1 Do\nQ\n")));
        made.holds(b"/Part0 Do\n")
            .holds(b"0 1 0 0 k\n0 40 5 9 re\nf\n1 0 0 0 k\n")
            .has(&["/Part1 "]);
        // One that shows all it has there is used as it is.
        let all = stream("/Subtype /Form /BBox [0 0 99 99]", b"0 1 0 0 k 0 40 5 9 re f");
        let made = with("/Resources << /XObject << /X 5 0 R >> >>", "/X Do", &[&all]);
        made.lacks(&["/Part0"]);
        assert!(parts(&made).iter().any(|own| own.ends_with("\n/X Do\n")));
    }

    #[test]
    fn pages_that_share_their_resources_get_lists_of_their_own() {
        let paint = stream("", b"/X Do");
        let form = stream("/Subtype /Form /BBox [0 0 99 99]", b"0 0 0 1 k 0 0 99 99 re f");
        let page = b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 99 99] /Contents 4 0 R /Resources 6 0 R >>";
        let given = classic(
            &[
                (1, b"<< /Type /Catalog /Pages 2 0 R >>"),
                (2, b"<< /Type /Pages /Kids [3 0 R 7 0 R] /Count 2 >>"),
                (3, page),
                (4, &paint),
                (5, &form),
                (6, b"<< /XObject << /X 5 0 R /Bleed0 5 0 R >> >>"),
                (7, page),
            ],
            "<< /Size SIZE /Root 1 0 R >>",
        );
        let made = made_with(&given, &bled());
        made.did(&["whose edges are mirrored outwards x2"]).has(&["/Bleed8"]);
        let doc = Document::open(&made.file, &Limits::default()).unwrap();
        let pages = doc.pages();
        let lists = pages.iter().map(|page| {
            let own = page.get(b"Resources").and_then(Object::dict).unwrap();
            own.get(b"XObject").and_then(Object::dict).unwrap().entries().len()
        });
        assert_eq!(lists.collect::<Vec<_>>(), [10, 10]);
    }

    fn paint(at: usize, kind: Kind, moves: Option<(f64, f64)>) -> Paint {
        Paint {
            at: vec![at],
            forms: Vec::new(),
            kind,
            shows: None,
            moves,
        }
    }

    /// The part of `content` with what is painted by the operators at the end of the `wanted` texts. Its texts are 5 wide,
    /// and a kern of 1000 is 10.
    fn cut(content: &str, wanted: &[&str]) -> Option<String> {
        let mut draft = Draft::new(Document::open(&file("", "", &[]), &Limits::default()).unwrap());
        let read = content::read(&[content.as_bytes()], &Limits::default(), &|_| None);
        let at = |w: &&str| content.find(w).unwrap() + w.rfind(' ').map_or(0, |i| i + 1);
        let wanted: Vec<usize> = wanted.iter().map(at).collect();
        let mut mode = 0;
        let mut paints = Vec::new();
        for item in read.items {
            match item {
                Item::Image(image) => paints.push(paint(image.at.offset, Kind::InlineImage, None)),
                Item::Op(op) if op.name == b"Tr" => mode = op.operands[0].integer().unwrap(),
                Item::Op(op) if op.name.starts_with(b"T") || matches!(op.name.as_slice(), b"'" | b"\"") => {
                    paints.push(paint(op.at.offset, Kind::Text(mode), Some((5.0, 10.0))));
                }
                Item::Op(op) => paints.push(paint(op.at.offset, Kind::Shading, None)),
            }
        }
        let paints: Vec<_> = paints.iter().map(|p| (p, wanted.contains(&p.at[0]))).collect();
        part(&mut draft, content.as_bytes(), None, &paints, 0).map(|(out, _)| String::from_utf8(out).unwrap())
    }

    #[test]
    fn a_part_of_a_content_paints_what_is_wanted_and_sets_what_that_needs() {
        let cut = |content: &str, wanted: &[&str]| cut(content, wanted).unwrap_or_default().replace('\n', " ");
        assert_eq!(cut("0 0 9 9 re f", &[]), "");
        // Paths: one that is not wanted goes, but not the clip it makes.
        assert_eq!(cut("1 1 m 2 2 l S 0 0 9 9 re f", &["re f"]), "0 0 9 9 re f ");
        assert_eq!(
            cut("1 1 2 2 re W f 0 0 9 9 re f", &["9 re f"]),
            "1 1 2 2 re W n 0 0 9 9 re f "
        );
        assert_eq!(
            cut("1 1 2 2 re n 3 3 m W n 0 0 9 9 re f*", &["re f*"]),
            "3 3 m W n 0 0 9 9 re f* "
        );
        // What is saved for nothing goes, a stray `Q` too, and what is left open is closed.
        assert_eq!(cut("Q q 1 w q 2 w Q /A Do Q q /B Do q 3 w", &["/B Do"]), "q /B Do Q ");
        // Marks for the structure go, layers stay.
        assert_eq!(
            cut(
                "/P <</MCID 0>> BDC /T MP /OC /L BDC q EMC Q /A Do EMC BX odd EX /OC /L BDC",
                &["/A Do"]
            ),
            "/OC /L BDC q EMC Q /A Do /OC /L BDC EMC "
        );
        // Images in place, shadings.
        assert_eq!(
            cut(
                "BI /W 1 /H 1 /BPC 8 /CS /G ID x EI BI /W 1 /H 1 /BPC 8 /CS /G ID y EI /S sh /T sh",
                &["BI", "/S sh"]
            ),
            "BI /W 1 /H 1 /BPC 8 /CS /G ID x EI /S sh "
        );
        // A text that is left out moves the next one on its line, and what it sets holds.
        assert_eq!(
            cut(
                "BT (a) Tj 1 0 Td (b) Tj (c) Tj [(d)] TJ (e) Tj ET",
                &["[(d)] TJ", "(e) Tj"]
            ),
            "BT 1 0 Td [-1000] TJ [(d)] TJ (e) Tj ET "
        );
        assert_eq!(
            cut("BT (a) Tj (b) ' 1 2 (c) \" (z) \" T* (d) Tj ET", &["(d) Tj"]),
            "BT T* 1 Tw 2 Tc T* T* T* (d) Tj ET "
        );
        assert_eq!(cut("BT (a) Tj (b) ' ET", &["(b) '"]), "BT (b) ' ET ");
        // One that is a clip stays.
        assert_eq!(cut("BT 7 Tr (a) Tj ET /A Do", &["/A Do"]), "BT 7 Tr (a) Tj ET /A Do ");
    }

    #[test]
    fn text_is_mirrored_only_when_it_reaches_the_edge() {
        let band = Rect {
            x0: 0.0,
            y0: 0.0,
            x1: 8.0,
            y1: 99.0,
        };
        let found = |kind: Kind, x0: Option<f64>| {
            let shows = x0.map(|x0| Rect {
                x0,
                y0: 40.0,
                x1: x0 + 20.0,
                y1: 50.0,
            });
            let paint = Paint {
                shows: Some(shows),
                ..paint(0, kind, None)
            };
            reaching(&[paint], band, Some(0.0), None)[0].1
        };
        let text = Kind::Text(0);
        assert!(found(text, Some(-1.0)) && !found(text, Some(2.0)) && !found(text, Some(30.0)));
        assert!(found(Kind::Shading, None) && found(Kind::Image, Some(2.0)));
        assert!(!reaching(&[paint(0, Kind::Image, None)], band, None, None)[0].1);
    }

    #[test]
    fn whatever_paints_at_an_edge_is_mirrored() {
        let ramp = "/Shading << /S << /ShadingType 2 /ColorSpace /DeviceCMYK /Coords [0 0 99 0] /Function << /FunctionType 2 \
                    /Domain [0 1] /N 1 /C0 [0 0 0 1] /C1 [0 0 1 0] >> >> >>";
        let glyph = stream("", b"1 0 0 0 1 1 d1 0 0 1 1 re f");
        let font = "/Font << /F << /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /FirstChar 97 \
                    /LastChar 97 /Widths [1] /Encoding << /Type /Encoding /Differences [97 /a] >> /CharProcs << /a 5 0 R >> \
                    /Resources << >> >> >>";
        let resources = format!("/Resources << {ramp} {font} >>");
        for paint in ["/S sh", "0 0 0 1 k BT /F 9 Tf 0 40 Td (aaa) Tj ET"] {
            let made = with(&resources, paint, &[&glyph]);
            assert!(!parts(&made).is_empty(), "{paint}");
        }
        // What a form has of its own by a reference it still has when a part of it is enough.
        let inner = "0 1 0 0 k 0 40 5 9 re f 1 0 0 0 k 50 50 9 9 re f";
        let inner = stream("/Subtype /Form /BBox [0 0 99 99] /Resources 6 0 R", inner.as_bytes());
        with("/Resources << /XObject << /X 5 0 R >> >>", "/X Do", &[&inner, b"<< >>"]).has(&["/Part0 "]);
    }

    #[test]
    fn a_page_that_cannot_be_read_is_left_or_refused() {
        let added = |page: &str, content: &[u8]| {
            let text = String::from_utf8(file("", page, &[content])).unwrap();
            let text = text.replace("/MediaBox [0 0 99 99] /Bare", "/Elsewhere [0 0 99 9] /Bare");
            let mut draft = Draft::new(Document::open(text.as_bytes(), &Limits::default()).unwrap());
            add(&mut draft, 3.0);
            draft
        };
        assert_eq!(added("/Bare true", b"<< >>").changes(), []);
        let made = added("/ArtBox [0 0 99 99]", b"<< >>");
        assert_eq!((made.refused.len(), made.changes().len()), (0, 2));
        let odd = stream("/Filter /Odd", b"q Q");
        assert_eq!(
            added("/TrimBox [0 0 99 99] /Contents 4 0 R", &odd).refused,
            ["page 1 can get no bleed, as its content cannot be read"]
        );
    }
}
