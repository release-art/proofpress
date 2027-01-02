//! Annotations and actions: what a page prints becomes a part of the page, and what is only for a screen goes.

use std::collections::{BTreeMap, BTreeSet};

use super::super::draft::{Draft, Spot, reference};
use super::super::interactive::normal;
use crate::content::{Loose, read_placed};
use crate::document::{Dict, Object, Value};
use crate::graphics;

const ANNOTATIONS: &str = "X-4 6.17";
const ACTIONS: &str = "X-4 6.18";
const PLACE: &str = "a bookmark says where it leads without an action";

/// Take out all that is only for a screen: links, annotations that do not print, and actions. Bookmarks stay.
pub(crate) fn screen(draft: &mut Draft) {
    const NO_VIEW: i64 = 32;
    const PRINT: i64 = 4;
    for page in draft.pages() {
        let Some(list) = draft.get(&page, b"Annots") else {
            continue;
        };
        draft.retain(&list, &mut |draft, annotation| {
            if draft.dict(annotation).is_none() {
                return false;
            }
            let kind = String::from_utf8_lossy(draft.name(annotation, b"Subtype").unwrap_or_default()).into_owned();
            let flags = draft.integer(annotation, b"F").unwrap_or(0);
            if kind == "Link" || kind == "Popup" {
                draft.note(
                    ANNOTATIONS,
                    format!("a {kind} annotation, which is for a screen, is removed"),
                );
                return false;
            }
            if flags & PRINT == 0 {
                draft.note(
                    ANNOTATIONS,
                    format!("a {kind} annotation that is set not to print is removed"),
                );
                return false;
            }
            if flags & NO_VIEW != 0 {
                draft.set(annotation, b"F", Value::Integer(flags & !NO_VIEW));
                draft.note(
                    ANNOTATIONS,
                    format!("a {kind} annotation that only prints shows on a screen too"),
                );
            }
            true
        });
    }
    layers(draft);
    places(draft);
    for holder in draft.dicts() {
        let is_action = |draft: &Draft, of: &Spot| draft.has(of, b"S") || draft.name(of, b"Type") == Some(b"Action");
        if draft.get(&holder, b"AA").is_some_and(|all| draft.dict(&all).is_some()) {
            draft.remove(&holder, b"AA");
            draft.note(ACTIONS, "actions of a page, a form field or the document are removed");
        }
        if draft.get(&holder, b"OpenAction").is_some_and(|a| is_action(draft, &a)) {
            draft.remove(&holder, b"OpenAction");
            draft.note(ACTIONS, "what the document does when it is opened is removed");
        }
        let inside = draft.get(&holder, b"Dest");
        let inside = inside.filter(|d| draft.name(d, b"S") == Some(b"GoTo"));
        let inside = inside.as_ref().and_then(|d| draft.dict(d));
        if let Some(place) = inside.and_then(|d| d.get(b"D")).cloned() {
            draft.set(&holder, b"Dest", place.value);
            draft.note(ACTIONS, PLACE);
        }
        let Some(action) = draft.get(&holder, b"A").filter(|a| is_action(draft, a)) else {
            continue;
        };
        let place = draft.dict(&action).and_then(|a| a.get(b"D")).cloned();
        let place = place.filter(|_| draft.name(&action, b"S") == Some(b"GoTo"));
        draft.remove(&holder, b"A");
        if !draft.has(&holder, b"Title") {
            draft.note(ACTIONS, "an action is removed");
        } else if let Some(place) = place {
            draft.set(&holder, b"Dest", place.value);
            draft.note(ACTIONS, PLACE);
        } else {
            draft.note(
                ACTIONS,
                "a bookmark that leads out of the file, or does something else, stays as a text",
            );
        }
    }
}

/// Named places that are written as an action that leads there say the place alone.
fn places(draft: &mut Draft) {
    let old = draft
        .get(&draft.catalog(), b"Dests")
        .map_or_default(|d| draft.values(&d));
    let lists = draft.dicts().into_iter().filter_map(|d| draft.get(&d, b"Names"));
    let named: BTreeSet<Spot> = lists.flat_map(|list| draft.items(&list)).chain(old).collect();
    for place in named {
        if draft.name(&place, b"S") == Some(b"GoTo") && draft.has(&place, b"D") {
            draft.remove(&place, b"S");
            draft.remove(&place, b"Type");
            draft.note(ACTIONS, "a named place is no longer written as an action");
        }
    }
}

/// Layers as printing would switch them, since they are to be the same everywhere: a layer that only shows on a screen
/// must not get on the paper (ISO 32000-1, 8.11.4.4).
fn layers(draft: &mut Draft) {
    let config = draft
        .get(&draft.catalog(), b"OCProperties")
        .and_then(|p| draft.get(&p, b"D"));
    let Some(config) = config else { return };
    let events = draft.get(&config, b"AS").map_or_default(|events| draft.items(&events));
    let mut states: BTreeMap<u32, bool> = BTreeMap::new();
    for event in events.iter().filter(|e| draft.name(e, b"Event") == Some(b"Print")) {
        let kinds = draft.one_or_more(draft.get(event, b"Category"));
        let kinds: Vec<&[u8]> = kinds
            .iter()
            .filter_map(|k| draft.at(k).and_then(Object::name))
            .collect();
        for group in draft.get(event, b"OCGs").map_or_default(|groups| draft.items(&groups)) {
            let Some(usage) = draft.get(&group, b"Usage") else {
                continue;
            };
            for kind in &kinds {
                let state = draft.get(&usage, kind);
                let state = state.and_then(|s| draft.name(&s, &[kind, b"State".as_slice()].concat()));
                // It shows when all that says something says so.
                if let Some(state) = state {
                    let shows = states.entry(group.num).or_insert(true);
                    *shows &= state != b"OFF";
                }
            }
        }
    }
    let base = draft.name(&config, b"BaseState") != Some(b"OFF");
    for (group, shows) in states {
        let listed = |key: &[u8]| {
            let list = draft.get(&config, key).map_or_default(|list| draft.items(&list));
            list.iter().map(|g| g.num).collect::<Vec<_>>()
        };
        let (mut on, mut off) = (listed(b"ON"), listed(b"OFF"));
        if shows != off.contains(&group) && (base || !shows || on.contains(&group)) {
            continue;
        }
        on.retain(|g| *g != group);
        off.retain(|g| *g != group);
        if shows { &mut on } else { &mut off }.push(group);
        for (key, list) in [(b"ON".as_slice(), on), (b"OFF", off)] {
            draft.set(
                &config,
                key,
                Value::Array(list.into_iter().map(|g| reference(g).into()).collect()),
            );
        }
        draft.note(
            "X-4 6.24",
            format!(
                "a layer that is switched {} for printing is so everywhere",
                if shows { "on" } else { "off" }
            ),
        );
    }
}

/// Make the annotations that are left, each with its picture, a part of their pages, and take out the form.
pub(crate) fn painted(draft: &mut Draft) {
    for page in draft.pages() {
        let Some(list) = draft.get(&page, b"Annots") else {
            continue;
        };
        let annotations = draft.items(&list);
        if !annotations.is_empty() {
            paint(draft, &page, &annotations);
        }
        draft.remove(&page, b"Annots");
    }
    if draft.remove(&draft.catalog(), b"AcroForm") {
        draft.note(ANNOTATIONS, "the form is removed; what is filled in stays on the pages");
    }
    // What leads from the structure of the document to an annotation.
    let is_one = |draft: &Draft, kid: &Spot| {
        let object = draft.get(kid, b"Obj");
        draft.name(kid, b"Type") == Some(b"OBJR") && !object.is_some_and(|o| draft.is_stream(&o))
    };
    for element in draft.dicts() {
        let Some(kids) = draft.get(&element, b"K") else {
            continue;
        };
        if is_one(draft, &kids) {
            draft.remove(&element, b"K");
        } else {
            draft.retain(&kids, &mut |draft, kid| !is_one(draft, kid));
        }
    }
}

fn paint(draft: &mut Draft, page: &Spot, annotations: &[Spot]) {
    let streams = draft.one_or_more(draft.get(page, b"Contents"));
    let data: Option<Vec<Vec<u8>>> = streams.iter().map(|s| draft.data(s.num, false)).collect();
    let Some(data) = data else {
        draft.refuse("annotations cannot be made a part of a page whose content cannot be read");
        return;
    };
    let mut content = alone(draft, &data.join(&b'\r'));
    let own = draft.get(page, b"Resources");
    if own.is_none() {
        let pages = draft.doc.pages();
        let inherited = pages
            .iter()
            .find(|p| p.num == page.num)
            .and_then(|p| p.get(b"Resources"));
        let inherited = inherited.map_or_else(|| Value::Dict(Dict::default()), |r| r.value.clone());
        draft.set(page, b"Resources", inherited);
    }
    let resources = draft.within(page, b"Resources");
    for annotation in annotations {
        let kind = String::from_utf8_lossy(draft.name(annotation, b"Subtype").unwrap_or_default()).into_owned();
        let form = normal(draft, annotation);
        let place = form.as_ref().and_then(|form| placed(draft, annotation, form));
        let Some((form, place)) = form.zip(place) else {
            draft.note(
                ANNOTATIONS,
                format!("a {kind} annotation that shows nothing is removed"),
            );
            continue;
        };
        let form = listed(draft, &resources, b"XObject", &form);
        let layer = draft.get(annotation, b"OC").filter(Spot::is_object);
        let layer = layer.map(|layer| listed(draft, &resources, b"Properties", &layer));
        let (begin, end) = layer.map_or_default(|layer| (format!("/OC /{layer} BDC "), " EMC"));
        let place = place.map(|n| n.to_string()).join(" ");
        content.extend(format!("\nq {begin}{place} cm /{form} Do{end} Q").as_bytes());
        draft.note(ANNOTATIONS, format!("a {kind} annotation becomes a part of its page"));
    }
    let content = draft.add_stream(Vec::new(), &content);
    draft.set(page, b"Contents", reference(content));
}

/// `content` so that nothing it sets holds for what comes after it.
pub(super) fn alone(draft: &Draft, content: &[u8]) -> Vec<u8> {
    let mut out = b"q\n".to_vec();
    let (mut depth, mut done) = (0_usize, 0);
    for (place, item) in read_placed(content, draft.doc.limits()) {
        let Loose::Op(word, _) = item else { continue };
        match word.as_slice() {
            b"q" => depth += 1,
            b"Q" if depth > 0 => depth -= 1,
            // One with nothing to go back to, which does nothing, and would now.
            b"Q" => {
                out.extend(content.get(done..place.start).unwrap_or_default());
                out.push(b' ');
                done = place.end;
            }
            _ => {}
        }
    }
    out.extend(content.get(done..).unwrap_or_default());
    out.extend(b"\nQ".repeat(depth + 1));
    out
}

/// The name of `what` among the resources of a kind, a new one when it has none.
fn listed(draft: &mut Draft, resources: &Spot, kind: &[u8], what: &Spot) -> String {
    let list = draft.within(resources, kind);
    let there = draft
        .keys(&list)
        .into_iter()
        .find(|key| draft.get(&list, key).as_ref() == Some(what));
    // A name with a character that would have to be escaped is not used again.
    let there = there
        .and_then(|key| String::from_utf8(key).ok())
        .filter(|k| k.bytes().all(|b| b.is_ascii_alphanumeric()));
    there.unwrap_or_else(|| {
        let spare = (0..).map(|n| format!("Annotation{n}"));
        let spare = spare
            .into_iter()
            .find(|name| !draft.has(&list, name.as_bytes()))
            .unwrap_or_default();
        draft.set(&list, spare.as_bytes(), reference(what.num));
        spare
    })
}

/// How the appearance `form` is moved and scaled to fill the annotation's rectangle (ISO 32000-1, 12.5.5); `None` when
/// it shows nothing.
fn placed(draft: &Draft, annotation: &Spot, form: &Spot) -> Option<[f64; 6]> {
    let numbers = |spot: &Spot, key: &[u8]| draft.get(spot, key).map_or_default(|n| draft.numbers(&n));
    let matrix = graphics::matrix(numbers(form, b"Matrix").into_iter().map(Some));
    let four = |spot: &Spot, key: &[u8]| <[f64; 4]>::try_from(numbers(spot, key)).ok();
    let moved = four(form, b"BBox").and_then(|[left, bottom, right, top]| {
        let corners = [(left, bottom), (left, top), (right, bottom), (right, top)];
        graphics::bounds(Some(&matrix), &corners)
    });
    let (from, [x0, y0, x1, y1]) = moved.zip(four(annotation, b"Rect"))?;
    let (scale_x, scale_y) = (
        (x1 - x0).abs() / (from.x1 - from.x0),
        (y1 - y0).abs() / (from.y1 - from.y0),
    );
    let round = |n: f64| (n * 1e6).round() / 1e6;
    let place = [
        scale_x,
        0.0,
        0.0,
        scale_y,
        x0.min(x1) - from.x0 * scale_x,
        y0.min(y1) - from.y0 * scale_y,
    ]
    .map(round);
    (place.iter().all(|n| n.is_finite()) && place[0] > 0.0 && place[3] > 0.0).then_some(place)
}

#[cfg(test)]
mod tests {
    use crate::repair::testing::{Made, file, made_with, print, refused_with, stream};

    fn printed(catalog: &str, page: &str, more: &[&[u8]]) -> Made {
        made_with(&file(catalog, page, more), &print())
    }

    /// The content of the only page of a file, which is the only stream that starts with this.
    fn content(made: &Made) -> String {
        let doc = crate::document::Document::open(&made.file, &crate::pipeline::Limits::default()).unwrap();
        let mut all = doc.objects().filter_map(|(num, ..)| doc.stream_data(num));
        let own = all.find(|data| data.starts_with(b"q\n")).unwrap();
        String::from_utf8(own.clone()).unwrap()
    }

    #[test]
    fn what_is_only_for_a_screen_goes() {
        let link = "<< /Subtype /Link /Rect [0 0 9 9] /F 4 /A << /S /URI /URI (http://a) >> >>";
        let silent = "<< /Subtype /Square /Rect [0 0 9 9] /F 0 /AP << /N 4 0 R >> >>";
        let popup = "<< /Subtype /Popup /Rect [0 0 9 9] /F 4 >>";
        let picture = stream("/Subtype /Form /BBox [0 0 9 9]", b"0 0 9 9 re f");
        let made = printed("", &format!("/Annots [{link} {silent} {popup} null 7]"), &[&picture]);
        made.did(&[
            "X-4 6.17 a Link annotation, which is for a screen, is removed x1",
            "X-4 6.17 a Popup annotation, which is for a screen, is removed x1",
            "X-4 6.17 a Square annotation that is set not to print is removed x1",
        ])
        .lacks(&["/Annots", "/Link", "/Square"]);
        assert!(!made.changes.contains("a  annotation"), "{}", made.changes);
    }

    #[test]
    fn what_prints_becomes_a_part_of_the_page() {
        let picture = stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 10 20] /Matrix [0 1 -1 0 0 0]",
            b"0 0 5 5 re f",
        );
        let stamp = "<< /Subtype /Stamp /Rect [10 10 50 20] /F 36 /AP << /N 5 0 R >> /OC 6 0 R >>";
        let again = "<< /Subtype /Stamp /Rect [60 60 80 70] /F 4 /AP << /N 5 0 R >> >>";
        let boxless = "<< /Subtype /Stamp /Rect [0 0 9 9] /F 4 /AP << /N 8 0 R >> >>";
        let nothing = "<< /Subtype /Stamp /Rect [60 60 60 60] /F 4 /AP << /N 5 0 R >> >>";
        let kids = "/StructTreeRoot << /Type /StructTreeRoot /K << /S /Document /K [<< /Type /OBJR /Obj 7 0 R >> << /S /P /K << /Type /OBJR /Obj 7 0 R >> >>] >> >>";
        let layers = "/OCProperties << /OCGs [6 0 R] /D << /Name (A) >> >>";
        let made = printed(
            &format!("{kids} {layers} /AcroForm << /Fields [] >>"),
            &format!(
                "/Contents 4 0 R /Annots [{stamp} {again} {nothing} {boxless}] /Resources << /XObject << /Annotation0 5 0 R /A#20b 5 0 R >> >>"
            ),
            &[
                &stream(
                    "",
                    b"Q q Q q 2 0 0 2 0 0 cm 0 0 9 9 re f BI /W 1 /H 1 /BPC 8 /CS /G ID a EI",
                ),
                &picture,
                b"<< /Type /OCG /Name (Layer) >>",
                b"<< /Subtype /Stamp /Rect [0 0 9 9] >>",
                &stream("/Type /XObject /Subtype /Form", b"0 0 5 5 re f"),
            ],
        );
        made.did(&[
            "X-4 6.17 a Stamp annotation becomes a part of its page x2",
            "X-4 6.17 a Stamp annotation that shows nothing is removed x2",
            "X-4 6.17 a Stamp annotation that only prints shows on a screen too x1",
            "the form is removed; what is filled in stays on the pages",
        ])
        .lacks(&["/Annots", "/AcroForm", "/OBJR"]);
        let content = content(&made);
        // The box turned by the matrix is 20 by 10 with its left at -20, and is made 40 by 10 at 10, 10.
        assert!(
            content.contains("/OC /Annotation0 BDC 2 0 0 1 50 10 cm /Annotation0 Do EMC Q"),
            "{content}"
        );
        assert!(content.contains("\nq 1 0 0 1 80 60 cm /Annotation0 Do Q"), "{content}");
        // What the page set does not hold for them.
        assert!(content.contains("2 0 0 2 0 0 cm"), "{content}");
        assert_eq!(content.matches('q').count(), content.matches('Q').count(), "{content}");
    }

    #[test]
    fn a_name_that_is_taken_is_not_used_for_a_picture() {
        let picture = stream("/Subtype /Form /BBox [0 0 9 9]", b"0 0 9 9 re f");
        let other = stream("/Type /XObject /Subtype /Form /BBox [0 0 9 9]", b"0 0 3 3 re f");
        let page = "/Contents 4 0 R /Annots [<< /Subtype /Stamp /Rect [0 0 9 9] /F 4 /AP << /N 5 0 R >> >>] \
                    /Resources << /XObject << /Annotation0 6 0 R >> >>";
        let made = printed("", page, &[&stream("", b"/Annotation0 Do"), &picture, &other]);
        assert!(content(&made).contains("/Annotation1 Do"), "{}", content(&made));
        // A page without any gets them.
        let bare = "/Annots [<< /Subtype /Stamp /Rect [0 0 9 9] /F 4 /AP << /N 4 0 R >> >>]";
        printed("", bare, &[&picture]).has(&["/Annotation0"]);
        // Resources that a page has from the page tree stay.
        let tree = |content: &[u8]| {
            let objects = [
            (1, &b"<< /Type /Catalog /Pages 2 0 R >>"[..]),
            (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 /Resources << /ExtGState << /G << /LW 3 >> >> >> >>"),
            (3, b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 99 99] /Contents 4 0 R /Annots [<< /Subtype /Stamp /Rect [0 0 9 9] /F 4 /AP << /N 5 0 R >> >>] >>"),
            (4, &stream("", content)),
            (5, &picture),
            ];
            crate::document::test_pdf::classic(&objects, "<< /Size SIZE /Root 1 0 R >>")
        };
        for content in [&b"/G gs 0 0 9 9 re S"[..], b"0 0 9 9 re S"] {
            made_with(&tree(content), &print()).has(&["/LW 3", "/Annotation0"]);
        }
    }

    #[test]
    fn a_page_that_cannot_be_read_is_not_painted_on() {
        let picture = stream("/Subtype /Form /BBox [0 0 9 9]", b"0 0 9 9 re f");
        let page = "/Contents 4 0 R /Annots [<< /Subtype /Stamp /Rect [0 0 9 9] /F 4 /AP << /N 5 0 R >> >>]";
        let why = refused_with(
            &file("", page, &[&stream("/Filter /FlateDecode", b"none"), &picture]),
            &print(),
        );
        assert!(why.contains("whose content cannot be read"), "{why}");
    }

    #[test]
    fn nothing_acts_and_bookmarks_lead_where_they_did() {
        let made = printed(
            "/AA << /WC << /S /JavaScript /JS (a) >> >> /OpenAction << /S /GoTo /D [3 0 R /Fit] >> /Outlines 4 0 R",
            "/AA << /O << /S /Named /N /NextPage >> >> /PieceInfo << /X << /LastModified (D:2020) /Private << /A << /S /URI /URI (b) >> >> >> >>",
            &[
                b"<< /First 5 0 R /Last 7 0 R /Count 3 >>",
                b"<< /Title (a) /Parent 4 0 R /Next 6 0 R /A << /S /GoTo /D [3 0 R /Fit] >> >>",
                b"<< /Title (b) /Parent 4 0 R /Prev 5 0 R /Next 7 0 R /A << /S /URI /URI (http://a) >> >>",
                b"<< /Title (c) /Parent 4 0 R /Prev 6 0 R /Dest [3 0 R /Fit] >>",
            ],
        );
        made.did(&[
            "X-4 6.18 actions of a page, a form field or the document are removed",
            "X-4 6.18 what the document does when it is opened is removed x1",
            "X-4 6.18 a bookmark says where it leads without an action x1",
            "X-4 6.18 a bookmark that leads out of the file, or does something else, stays as a text x1",
            "X-4 6.18 an action is removed x1",
        ])
        .lacks(&["/AA", "/OpenAction", "/URI", "/JavaScript"]);
        assert_eq!(made.text.matches("/Dest [").count(), 2, "{}", made.text);
    }

    #[test]
    fn a_place_that_is_an_action_is_the_place_alone() {
        let made = printed(
            "/Outlines 4 0 R",
            "",
            &[
                b"<< /First 5 0 R /Last 5 0 R /Count 1 >>",
                b"<< /Title (a) /Parent 4 0 R /Dest << /S /GoTo /D [3 0 R /Fit] >> >>",
            ],
        );
        made.did(&["X-4 6.18 a bookmark says where it leads without an action x1"])
            .has(&["/Dest ["])
            .lacks(&["/GoTo"]);
    }

    #[test]
    fn a_named_place_is_no_action() {
        let made = printed(
            "/Names << /Dests << /Names [(a) << /Type /Action /S /GoTo /D [3 0 R /Fit] >> (b) [3 0 R /Fit]] >> >> \
             /Dests << /c << /S /GoTo /D [3 0 R /Fit] >> >>",
            "",
            &[],
        );
        made.did(&["X-4 6.18 a named place is no longer written as an action x2"])
            .has(&["/D [3 0 R /Fit]", "/Dests"])
            .lacks(&["/GoTo"]);
    }

    #[test]
    fn layers_are_as_they_would_print() {
        let layer = |usage: &str| format!("<< /Type /OCG /Name (L) /Usage << {usage} >> >>").into_bytes();
        let (off, on) = (
            layer("/Print << /PrintState /OFF >> /View << /ViewState /ON >>"),
            layer("/Print << /PrintState /ON >>"),
        );
        let with = |config: &str| {
            let event = "/AS [<< /Event /View /Category [/View] /OCGs [4 0 R] >> \
                         << /Event /Print /Category [/Print /View /Zoom] /OCGs [4 0 R 5 0 R 6 0 R] >>]";
            let layers = format!("/OCProperties << /OCGs [4 0 R 5 0 R 6 0 R] /D << /Name (A) {config} {event} >> >>");
            printed(&layers, "", &[&off, &on, b"<< /Type /OCG /Name (M) >>"])
        };
        let switched = |to: &str| format!("X-4 6.24 a layer that is switched {to} for printing is so everywhere x1");
        with("").did(&[&switched("off")]).lacks(&["/AS", &switched("on")]);
        with("/ON [4 0 R] /OFF [5 0 R]").did(&[&switched("off"), &switched("on")]);
        let as_it_was = with("/ON [5 0 R] /OFF [4 0 R] /BaseState /OFF");
        assert!(!as_it_was.changes.contains("X-4 6.24"), "{}", as_it_was.changes);
    }
}
