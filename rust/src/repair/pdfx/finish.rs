//! What printers ask for beyond PDF/X, where an option does: white that takes the place of what is under it, lines wide
//! enough to print, images no finer than a press shows, and sheets without marks.

use std::collections::{BTreeMap, BTreeSet};

use super::super::content::contents;
use super::super::draft::{Draft, Spot, reference};
use super::paint::alone;
use super::plates::{first, painted};
use super::samples::{self, Samples};
use super::{ASKED, Print};
use crate::checks::ink::is_white;
use crate::common::rect::{Rect, rect};
use crate::content::{self, Item};
use crate::document::{Dict, Object, Value};
use crate::findings::Location;
use crate::graphics::{Event, Kind, components, walk};

/// Lines within this of the least width, in points, are as wide.
const ROUNDING: f64 = 1e-6;

/// What is to be done where something is painted.
#[derive(Default)]
struct Edit {
    /// It is white that must not overprint; whether lines overprint there.
    white: Option<bool>,
    /// The width its line needs.
    width: Option<f64>,
}

/// Have white cover what is under it, and lines be as wide as they have to.
pub(crate) fn mend(draft: &mut Draft, print: &Print) {
    if !print.knock_out_white && print.min_stroke.is_none() {
        return;
    }
    let least = print.min_stroke.unwrap_or(0.0);
    contents(draft);
    let content = |page: &Spot| {
        draft
            .one_or_more(draft.get(page, b"Contents"))
            .first()
            .map(|own| own.num)
    };
    let pages: Vec<(Spot, Option<u32>)> = draft
        .pages()
        .into_iter()
        .map(|page| (page.clone(), content(&page)))
        .collect();
    // By the content they are in, and where in it: a form may be drawn many times.
    let mut edits: BTreeMap<u32, BTreeMap<usize, Edit>> = BTreeMap::new();
    for event in walk(&draft.doc) {
        let Event::Paint { kind, ink, frames, .. } = event else {
            continue;
        };
        let stream = match frames.last() {
            Some(Location::Page(page)) => {
                let at = usize::try_from(*page).unwrap_or(0).wrapping_sub(1);
                pages.get(at).and_then(|(_, content)| *content)
            }
            other => other.and_then(Location::object),
        };
        let fills = matches!(kind, Kind::Path { filled: true, .. } | Kind::Text(0 | 2 | 4 | 6));
        let [fill, stroke] = ink.overprints;
        let vanishes = print.knock_out_white && fills && fill && is_white(&ink.fill);
        let thin = ink.stroke_width.filter(|width| *width < least - ROUNDING);
        let width = thin.and(ink.scale).map(|scale| least / scale).filter(|w| w.is_finite());
        if (vanishes || width.is_some())
            && let Some((stream, at)) = stream.zip(ink.at.last())
        {
            let edit = edits.entry(stream).or_default().entry(*at).or_default();
            // ponytail: a form drawn both where lines overprint and where they do not gets what the last of these has.
            edit.white = vanishes.then_some(stroke).or(edit.white);
            edit.width = edit.width.into_iter().chain(width).reduce(f64::max);
        }
    }
    for (num, edits) in edits {
        let data = draft.data(num, false).unwrap_or_default();
        let (out, states) = edited(draft, &data, &edits);
        draft.set_plain(num, &out);
        let drawn = pages
            .iter()
            .filter(|(_, content)| *content == Some(num))
            .map(|(page, _)| page.clone());
        let mut holders: Vec<Spot> = drawn.collect();
        if holders.is_empty() {
            holders.push(Spot::object(num));
        }
        for holder in holders {
            let resources = draft.within(&holder, b"Resources");
            let all = draft.within(&resources, b"ExtGState");
            for (fill, stroke) in &states {
                let entries = [(b"op", fill), (b"OP", stroke)].map(|(key, on)| (key.to_vec(), Value::Bool(*on).into()));
                draft.set(
                    &all,
                    state(*fill, *stroke).as_bytes(),
                    Value::Dict(Dict::from_entries(entries.into())),
                );
            }
        }
        for edit in edits.values() {
            if edit.white.is_some() {
                draft.note(
                    ASKED,
                    "something white that was printed over other inks, and would not show, now covers them",
                );
            }
            if edit.width.is_some() {
                draft.note(ASKED, format!("a line thinner than {least} pt is made that wide"));
            }
        }
    }
}

/// The name of the state in which areas overprint or not, and lines.
fn state(fill: bool, stroke: bool) -> String {
    format!("Overprint{}{}", u8::from(fill), u8::from(stroke))
}

/// The content `data` with `edits` done, and which states that needs.
fn edited(draft: &Draft, data: &[u8], edits: &BTreeMap<usize, Edit>) -> (Vec<u8>, BTreeSet<(bool, bool)>) {
    let mut states = BTreeSet::new();
    let (mut out, mut done) = (Vec::new(), 0);
    // Where the path being built begins, and whether it is to be a clip.
    let (mut path, mut clips) = (None, false);
    // How many numbers a colour has matters to nothing here.
    for item in content::read(&[data], draft.doc.limits(), &|_| None).items {
        let Item::Op(op) = &item else { continue };
        let (start, end) = (first(op), op.at.offset + op.name.len());
        if matches!(op.name.as_slice(), b"m" | b"re") {
            path.get_or_insert(start);
        }
        clips |= matches!(op.name.as_slice(), b"W" | b"W*");
        let is_path = painted(&op.name).is_some();
        if let Some(edit) = edits.get(&op.at.offset) {
            states.extend(edit.white.map(|stroke| (false, stroke)));
            let white = edit
                .white
                .map_or_default(|stroke| format!("/{} gs ", state(false, stroke)));
            let before = white
                + &edit
                    .width
                    .map_or_default(|width| format!("{} w ", (width * 1e6).ceil() / 1e6));
            let from = if is_path { path.unwrap_or(start) } else { start };
            let own = data.get(from..end).unwrap_or_default();
            out.extend(data.get(done..from).unwrap_or_default());
            if is_path {
                out.extend([b"q ", before.as_bytes(), own, b" Q"].concat());
                if clips {
                    out.extend([b" ", data.get(from..start).unwrap_or_default(), b" n"].concat());
                }
            } else {
                // In a text object nothing can be saved.
                let stroke = edit.white.unwrap_or_default();
                states.insert((true, stroke));
                out.extend(
                    [
                        before.as_bytes(),
                        own,
                        format!(" /{} gs", state(true, stroke)).as_bytes(),
                    ]
                    .concat(),
                );
            }
            done = end;
        }
        if is_path {
            (path, clips) = (None, false);
        }
    }
    out.extend(data.get(done..).unwrap_or_default());
    (out, states)
}

/// Make images that have more than `most` dots per inch everywhere they are drawn have that many, where it saves anything.
pub(crate) fn coarser(draft: &mut Draft, most: f64) {
    // How large each is at its largest, in inches.
    let mut placed: BTreeMap<u32, [f64; 2]> = BTreeMap::new();
    for event in walk(&draft.doc) {
        if let Event::Paint {
            kind: Kind::Image, ink, ..
        } = event
            && let Some(num) = ink.object
        {
            // One in a pattern is as large as the pattern is drawn, which is not known.
            let sides = ink.matrix.map_or([f64::INFINITY; 2], |[a, b, c, d, ..]| {
                [a.hypot(b) / 72.0, c.hypot(d) / 72.0]
            });
            let image = Spot::object(num);
            let mask = draft.get(&image, b"SMask").filter(|mask| draft.is_stream(mask));
            for num in [Some(num), mask.map(|mask| mask.num)].into_iter().flatten() {
                let own = placed.entry(num).or_default();
                *own = [own[0].max(sides[0]), own[1].max(sides[1])];
            }
        }
    }
    for (num, sides) in placed {
        if fewer(draft, &Spot::object(num), sides.map(|side| (side * most).ceil())).is_some() {
            draft.note(ASKED, format!("an image finer than {most:.0} dpi is made that"));
        }
    }
}

/// Give an image no more pixels than `most` across and down; `None` when it stays as it is.
fn fewer(draft: &mut Draft, image: &Spot, most: [f64; 2]) -> Option<()> {
    let mask = draft.get(image, b"SMask");
    let named = draft
        .get(image, b"ColorSpace")
        .and_then(|own| draft.at(&own).cloned())?;
    let bits = draft.integer(image, b"BitsPerComponent").unwrap_or(8);
    // What is no colour cannot be mixed, nor what is to be matched to something else; and dots of one bit are as they are.
    let is_table = named.array().and_then(|own| own.first().and_then(Object::name)) == Some(b"Indexed");
    let is_matched = draft.get(image, b"Mask").is_some_and(|mask| !draft.is_stream(&mask))
        || draft.has(image, b"Matte")
        || mask.is_some_and(|mask| draft.has(&mask, b"Matte"));
    if bits == 1 || is_table || is_matched {
        return None;
    }
    let size = |key: &[u8]| draft.integer(image, key).and_then(|own| u32::try_from(own).ok());
    let size = size(b"Width").zip(size(b"Height"));
    let ((width, height), count) = size.zip(components(&draft.doc, &named))?;
    if f64::from(width) <= most[0] && f64::from(height) <= most[1] {
        return None;
    }
    let samples = samples::read(draft, image.num, count, u32::try_from(bits).unwrap_or(0)).ok();
    let samples = samples.filter(|samples| samples.components == count)?;
    let less = |have: usize, most: f64| {
        (1..=have)
            .rev()
            .find(|n| u32::try_from(*n).is_ok_and(|n| f64::from(n) <= most))
    };
    let samples = averaged(
        &samples,
        less(samples.width, most[0]).unwrap_or(1),
        less(samples.height, most[1]).unwrap_or(1),
    );
    let had = draft.integer(image, b"Length").unwrap_or(0);
    if i64::try_from(samples::packed(&samples).len()).unwrap_or(i64::MAX) >= had {
        return None;
    }
    samples::kept(draft, image.num, &samples);
    Some(())
}

/// `samples` as so many pixels, each the mean of those it takes the place of.
fn averaged(samples: &Samples, width: usize, height: usize) -> Samples {
    // Which of `have` pixels are in each of `want`, and how much of each.
    let parts = |have: usize, want: usize| -> Vec<Vec<(usize, u64)>> {
        let part = |at: usize| {
            let (from, to) = (at * have, (at + 1) * have);
            let share = move |own: usize| (((own + 1) * want).min(to) - (own * want).max(from)) as u64;
            (from / want..to.div_ceil(want)).map(|own| (own, share(own))).collect()
        };
        (0..want).map(part).collect()
    };
    let (columns, rows) = (parts(samples.width, width), parts(samples.height, height));
    let all = (samples.width * samples.height) as u64;
    let mut data = Vec::with_capacity(width * height * samples.components);
    for row in &rows {
        for column in &columns {
            for component in 0..samples.components {
                let mut sum = all / 2;
                for (y, high) in row {
                    for (x, wide) in column {
                        let at = (y * samples.width + x) * samples.components + component;
                        sum += u64::from(samples.data.get(at).copied().unwrap_or(0)) * high * wide;
                    }
                }
                data.push(u8::try_from(sum / all).unwrap_or(u8::MAX));
            }
        }
    }
    Samples {
        width,
        height,
        components: samples.components,
        data,
    }
}

/// Cut every page to its bleed, or to its finished size when it has none, and with that off what is around it: marks,
/// colour bars, notes. With `hidden`, also what a page has beyond its own edges.
pub(crate) fn cut(draft: &mut Draft, hidden: bool) {
    contents(draft);
    let mut beyond: BTreeMap<u32, Vec<Rect>> = BTreeMap::new();
    for event in walk(&draft.doc).into_iter().filter(|_| hidden) {
        if let Event::Paint {
            visible: Some(shows),
            frames,
            ..
        } = event
            && let Some(Location::Page(page)) = frames.first()
        {
            beyond.entry(*page).or_default().push(shows);
        }
    }
    let boxes: Vec<(Spot, Rect)> = draft
        .doc
        .pages()
        .iter()
        .zip(1..)
        .filter_map(|(page, number)| {
            let stated = |key: &[u8]| page.get(key).and_then(|own| rect(&draft.doc, own));
            let kept = stated(b"BleedBox").or(stated(b"TrimBox")).or(stated(b"ArtBox"));
            let (media, kept) = stated(b"MediaBox").zip(kept)?;
            let paints = beyond.get(&number).map_or_default(Vec::as_slice);
            let is_whole = media.within(&kept) && paints.iter().all(|shows| shows.within(&kept));
            (!is_whole).then_some((Spot::object(page.num), kept))
        })
        .collect();
    for (page, kept) in boxes {
        let Rect { x0, y0, x1, y1 } = kept;
        if let Some(content) = draft.one_or_more(draft.get(&page, b"Contents")).first() {
            let data = draft.data(content.num, false).unwrap_or_default();
            let clip = format!("q {x0} {y0} {} {} re W n\n", x1 - x0, y1 - y0);
            // Pages may share it, and be cut elsewhere.
            let num = draft.add_stream(Vec::new(), &[clip.as_bytes(), &alone(draft, &data), b"\nQ"].concat());
            draft.set(&page, b"Contents", reference(num));
        }
        for key in [b"MediaBox".as_slice(), b"CropBox"] {
            let sides = [x0, y0, x1, y1].map(|side| Value::Real(side).into());
            draft.set(&page, key, Value::Array(sides.into()));
        }
        draft.note(ASKED, "a page is cut to its bleed, and what was beyond that is gone");
    }
}

#[cfg(test)]
mod tests {
    use super::super::plates::tests::{content, found, job};
    use super::*;
    use crate::document::Document;
    use crate::pipeline::Limits;
    use crate::repair::testing::{Made, file, made_with, print, stream};
    use crate::repair::{Options, Print};

    fn asked(change: impl Fn(&mut Print)) -> Options {
        let mut options = print();
        change(options.print.as_mut().unwrap());
        options
    }

    #[track_caller]
    fn with(resources: &str, paint: &str, more: &[&[u8]]) -> Made {
        let options = asked(|print| {
            print.knock_out_white = true;
            print.min_stroke = Some(0.5);
        });
        made_with(&job(resources, paint, more), &options)
    }

    #[test]
    fn white_covers_what_is_under_it() {
        let states = "/ExtGState << /O << /OP true /OPM 1 >> /P << /op true /OP false /OPM 1 >> >>";
        let made = with(states, "/O gs 0 0 0 0 k 9 9 9 9 re f 0 0 0 1 k 0 0 5 5 re f", &[]);
        let text = content(&made);
        assert!(
            text.contains("q /Overprint01 gs 9 9 9 9 re f Q 0 0 0 1 k 0 0 5 5 re f"),
            "{text}"
        );
        made.did(&["now covers them x1"]).has(&["/Overprint01 <<", "/op false"]);
        // A path that is a clip as well stays one.
        let made = with(states, "/P gs 0 0 0 0 k 9 9 9 9 re W* f", &[]);
        assert!(content(&made).contains("q /Overprint00 gs 9 9 9 9 re W* f Q 9 9 9 9 re W*  n"));
        // After a picture in the page itself.
        let picture = "BI /W 1 /H 1 /BPC 8 /CS /G ID a EI";
        let made = with(states, &format!("{picture} /O gs 0 0 0 0 k 9 9 9 9 re f"), &[]);
        assert!(
            content(&made).contains("EI /O gs 0 0 0 0 k q /Overprint01 gs"),
            "{}",
            content(&made)
        );
        // Nothing white, or not over anything.
        let made = with(states, "0 0 0 0 k 9 9 9 9 re f /O gs 0 0 0 1 k 9 9 9 9 re f", &[]);
        made.lacks(&["/Overprint"]);
        // In a text the state is what it was after it.
        let glyphs = "/Font << /F << /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /FirstChar 97 \
                      /LastChar 97 /Widths [1] /Encoding << /Type /Encoding /Differences [97 /a] >> /CharProcs << /a 5 0 R >> \
                      /Resources << >> >> >>";
        let glyph = stream("", b"1 0 0 0 1 1 d1 0 0 1 1 re f");
        let made = with(
            &format!("{states} {glyphs}"),
            "/P gs 0 0 0 0 k BT /F 9 Tf (a) Tj ET",
            &[&glyph],
        );
        let text = content(&made);
        assert!(text.contains("/Overprint00 gs (a) Tj /Overprint10 gs ET"), "{text}");
    }

    #[test]
    fn lines_are_wide_enough() {
        let made = with(
            "",
            "0 0 0 1 K 0.1 w q 2 0 0 2 0 0 cm 9 9 m 20 20 l S Q 1 w 0 0 9 9 re S",
            &[],
        );
        let text = content(&made);
        assert!(text.contains("q 0.25 w 9 9 m 20 20 l S Q Q 1 w 0 0 9 9 re S"), "{text}");
        made.did(&["a line thinner than 0.5 pt is made that wide x1"]);
        // One in a form that is drawn twice is wide enough where it is smallest.
        let form = stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 99 99] /Resources << >>",
            b"0 0 0 1 K 0 w 9 9 m 20 20 l S",
        );
        let made = with("/XObject << /F 5 0 R >>", "/F Do 0.5 0 0 0.5 0 0 cm /F Do", &[&form]);
        assert!(found(&made, b"Subtype", b"Form").1.windows(4).any(|own| own == b" 1 w"));
    }

    fn picture(more: &str, side: usize, data: &[u8]) -> Vec<u8> {
        let own = format!("/Type /XObject /Subtype /Image /Width {side} /Height {side} {more}");
        stream(&own, data)
    }

    #[track_caller]
    fn drawn(paint: &str, more: &[&[u8]]) -> Made {
        let options = asked(|print| print.max_dpi = Some(150.0));
        made_with(&job("/XObject << /I 5 0 R >>", paint, more), &options)
    }

    #[test]
    fn images_are_no_finer_than_asked() {
        // Columns of light and dark, 20 of them in 2.4 pt, which has 5 dots at 150 a inch.
        let lines: Vec<u8> = (0..400).map(|at| if at % 2 == 0 { 100 } else { 200 }).collect();
        let grey = "/ColorSpace /DeviceGray /BitsPerComponent 8";
        let made = drawn("2.4 0 0 2.4 9 9 cm /I Do", &[&picture(grey, 20, &lines)]);
        let (dict, data) = found(&made, b"Subtype", b"Image");
        assert_eq!(dict.get(b"Width").and_then(Object::integer), Some(5));
        assert_eq!(data, [150; 25]);
        made.did(&["an image finer than 150 dpi is made that x1"]);
        // Its mask with it, and as large as it is anywhere.
        let own = picture(&format!("{grey} /SMask 6 0 R"), 20, &lines);
        let paint = "q 2.4 0 0 2.4 9 9 cm /I Do Q 4.8 0 0 4.8 9 9 cm /I Do";
        let made = drawn(paint, &[&own, &picture(grey, 20, &lines)]);
        made.did(&["is made that x2"]).has(&["/Width 10"]).lacks(&["/Width 20"]);
        // Those that stay.
        let table = "/ColorSpace [/Indexed /DeviceGray 255 7 0 R] /BitsPerComponent 8";
        let named = stream("", &[9; 256]);
        let blended = picture(&format!("{grey} /Matte [0]"), 20, &lines);
        for (own, mask, scale) in [
            (grey.to_owned(), &lines, 99.0),
            ("/ColorSpace /DeviceGray /BitsPerComponent 1".to_owned(), &lines, 2.4),
            (table.to_owned(), &lines, 2.4),
            (format!("{grey} /Mask [0 1]"), &lines, 2.4),
            (format!("{grey} /SMask 6 0 R"), &lines, 2.4),
            // As small already.
            (grey.to_owned(), &vec![7; 400], 4.7),
        ] {
            let packed = miniz_oxide::deflate::compress_to_vec_zlib(mask, 9);
            let own = picture(&format!("{own} /Filter /FlateDecode"), 20, &packed);
            let made = drawn(&format!("{scale} 0 0 {scale} 9 9 cm /I Do"), &[&own, &blended, &named]);
            assert!(!made.changes.contains("finer"), "{}", made.changes);
        }
    }

    #[test]
    fn pixels_become_the_mean_of_what_they_cover() {
        let samples = Samples {
            width: 3,
            height: 1,
            components: 2,
            data: vec![0, 9, 90, 9, 30, 9],
        };
        assert_eq!(averaged(&samples, 2, 1).data, [30, 9, 50, 9]);
        assert_eq!(averaged(&samples, 1, 1).data, [40, 9]);
        assert_eq!(averaged(&samples, 3, 1).data, samples.data);
    }

    #[test]
    fn what_is_around_a_page_is_cut_off() {
        let options = asked(|print| print.remove_marks = true);
        let cut = |boxes: &str, content: &str| {
            let paint = stream("", b"0 0 0 1 k 0 0 5 5 re f 20 20 9 9 re f Q q");
            made_with(&file("", &format!("{boxes} {content}"), &[&paint]), &options)
        };
        let made = cut("/TrimBox [12 12 87 87] /BleedBox [9 9 90 90]", "/Contents 4 0 R");
        made.did(&["what was beyond that is gone"]).has(&[
            "/MediaBox [9.0 9.0 90.0 90.0]",
            "/CropBox [9.0 9.0 90.0 90.0]",
            "/TrimBox [12 12 87 87]",
        ]);
        let text = content(&made);
        assert!(
            text.starts_with("q 9 9 81 81 re W n") && text.ends_with("Q\nQ"),
            "{text}"
        );
        // One that says of no edge where it is, is left.
        let given = file("", "", &[]);
        let mut draft = Draft::new(Document::open(&given, &Limits::default()).unwrap());
        super::cut(&mut draft, false);
        assert_eq!(draft.changes(), []);
        cut("/ArtBox [12 12 87 87]", "").has(&["/MediaBox [12.0 12.0 87.0 87.0]"]);
        cut("/TrimBox [12 12 87 87]", "").has(&["/MediaBox [12.0 12.0 87.0 87.0]"]);
        assert!(
            !cut("/TrimBox [0 0 99 99]", "/Contents 4 0 R")
                .changes
                .contains("is cut")
        );
        // What is beyond the page's own edge does not show, and goes too.
        let paint = stream("", b"0 0 0 1 k 90 90 20 20 re f");
        let made = made_with(&file("", "/Contents 4 0 R /TrimBox [0 0 99 99]", &[&paint]), &options);
        assert!(content(&made).starts_with("q 0 0 99 99 re W n"), "{}", content(&made));
    }

    #[test]
    fn images_that_cannot_be_mixed_are_left() {
        let one = "/Width 4 /Height 4 /ColorSpace /DeviceGray /BitsPerComponent 8";
        let of = |more: &str, data: &[u8], most: [f64; 2]| {
            let own = stream(&format!("/Subtype /Image {more}"), data);
            let given = Document::open(&file("", "/Own 4 0 R", &[&own]), &Limits::default()).unwrap();
            let mut draft = Draft::new(given);
            fewer(&mut draft, &Spot::object(4), most)?;
            draft.data(4, false).map(|data| data.len())
        };
        let light = [7; 16];
        assert_eq!(of(one, &(0..16).collect::<Vec<u8>>(), [1.0, 0.0]), Some(1));
        for (more, data) in [
            ("/Width 4 /Height 4", light.as_slice()),
            ("/Width 4 /ColorSpace /DeviceGray", &light),
            ("/Width 4 /Height 4 /ColorSpace /Odd", &light),
            (one, &light[..3]),
            (
                "/Width 8 /Height 8 /ColorSpace /DeviceGray /Filter /DCTDecode",
                include_bytes!("red.jpg"),
            ),
        ] {
            assert_eq!(of(more, data, [1.0, 1.0]), None, "{more}");
        }
    }
}
