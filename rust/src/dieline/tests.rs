use pretty_assertions::assert_eq;
use proptest::prelude::*;

use super::dxf::{Drawing, Pen, layer};
use super::*;
use crate::document::test_pdf::classic;
use crate::repair::testing::stream;

const TINT: &str = "/DeviceCMYK << /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 1 0 0] /N 1 >>";

/// Resources with the inks `a:cut` as `/Cut` and `crease` as `/Crease`, a colour mixed of cut and cyan, and `more`.
fn resources(more: &str) -> String {
    format!(
        "/Resources << /ColorSpace << /Cut [/Separation /a:cut {TINT}] /Crease [/Separation /crease {TINT}] \
         /Mix [/DeviceN [/a:cut /Cyan] {TINT}] /One [/DeviceN [/None /a:cut] {TINT}] /Under [/Pattern /Cut] \
         /UnderCut [/Pattern [/Separation /a:cut {TINT}]] >> {more} >>"
    )
}

/// A file with a page for each of `pages`, its entries, and `more` objects from number 20 on.
fn pdf(pages: &[&str], more: &[&[u8]]) -> Vec<u8> {
    let kids: Vec<String> = (3..).take(pages.len()).map(|num: u32| format!("{num} 0 R")).collect();
    let tree = format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), pages.len());
    let pages = pages
        .iter()
        .map(|page| format!("<< /Type /Page /Parent 2 0 R {page} >>"));
    let pages: Vec<String> = pages.collect();
    let mut objects: Vec<(u32, &[u8])> = vec![(1, b"<< /Type /Catalog /Pages 2 0 R >>"), (2, tree.as_bytes())];
    objects.extend((3..).zip(pages.iter().map(String::as_bytes)));
    objects.extend((20..).zip(more.iter().copied()));
    classic(&objects, "<< /Size SIZE /Root 1 0 R >>")
}

/// A file of one page of 200 by 100 points that paints `content`, and has `extra` resources.
fn one(content: &str, extra: &str, more: &[&[u8]]) -> Vec<u8> {
    let content = stream("", content.as_bytes());
    let page = format!("/MediaBox [0 0 200 100] /Contents 20 0 R {}", resources(extra));
    pdf(&[&page], &[&[content.as_slice()], more].concat())
}

fn inks() -> Vec<String> {
    vec!["crease".to_owned(), "a:cut".to_owned()]
}

fn taken(file: &[u8]) -> Split {
    match split(file, &inks(), &Limits::default()) {
        Ok(split) => split,
        Err(why) => panic!("{why:?}"),
    }
}

fn why(file: &[u8]) -> String {
    match split(file, &inks(), &Limits::default()) {
        Ok(_) => "nothing".to_owned(),
        Err(Failure::Refused(why)) => why.join("\n"),
        Err(Failure::Unreadable(why)) => format!("unreadable: {why}"),
    }
}

/// What the first page of `file` paints.
fn content(file: &[u8]) -> String {
    let doc = Document::open(file, &Limits::default()).unwrap();
    let pages = doc.pages();
    let streams = stream_numbers(&doc, pages[0].get(b"Contents"));
    let data: Vec<Vec<u8>> = streams.iter().map(|num| doc.stream_data(*num).unwrap()).collect();
    String::from_utf8(data.join(&b'\n')).unwrap()
}

fn pens() -> [Pen<'static>; 2] {
    [(0, "crease", 3), (1, "a:cut", 1)].map(|(ink, name, number)| Pen { ink, name, number })
}

fn drawing(split: &Split) -> Drawing {
    split.dxf(1, &pens(), 1.0, 0.001).unwrap()
}

/// Each polyline of a DXF: its layer, whether it is closed, and its points.
fn polylines(file: &[u8]) -> Vec<(String, bool, Vec<Point>)> {
    let text = std::str::from_utf8(file).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<(String, bool, Vec<Point>)> = Vec::new();
    let mut entity = "";
    for pair in lines.chunks(2) {
        let (code, value) = (pair[0].trim(), pair[1]);
        match (code, entity) {
            ("0", _) => {
                entity = value;
                match value {
                    "POLYLINE" => out.push((String::new(), false, Vec::new())),
                    "VERTEX" => out.last_mut().unwrap().2.push([0.0; 2]),
                    _ => {}
                }
            }
            ("8", "POLYLINE") => value.clone_into(&mut out.last_mut().unwrap().0),
            ("70", "POLYLINE") => out.last_mut().unwrap().1 = value == "1",
            ("10", "VERTEX") => out.last_mut().unwrap().2.last_mut().unwrap()[0] = value.parse().unwrap(),
            ("20", "VERTEX") => out.last_mut().unwrap().2.last_mut().unwrap()[1] = value.parse().unwrap(),
            _ => {}
        }
    }
    out
}

/// The points of the only polyline there is, in whole points.
fn corners_of(file: &[u8]) -> Vec<[f64; 2]> {
    let split = taken(file);
    let all = polylines(&drawing(&split).file);
    assert_eq!(all.len(), 1);
    all[0]
        .2
        .iter()
        .map(|p| p.map(|side| (side / MM * 100.0).round() / 100.0))
        .collect()
}

#[test]
fn the_print_file_keeps_everything_else() {
    let image = stream(
        "/Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray",
        b"\x80",
    );
    let file = one(
        "0 0 1 rg % blue\n1 2 30 40 re f\nq /Cut CS 1 SCN 2 w 10 10 m 20 10 l 20 20 l h S Q\n/Im Do\n/Crease CS 1 SCN 5 5 m 6 6 l S 0 G 1 1 m 2 2 l S",
        "/XObject << /Im 21 0 R >>",
        &[&image],
    );
    let split = taken(&file);
    assert_eq!(
        content(&split.print),
        "0 0 1 rg % blue\n1 2 30 40 re f\nq   2 w  Q\n/Im Do\n   0 G 1 1 m 2 2 l S"
    );
    let text = String::from_utf8_lossy(&split.print).into_owned();
    assert!(!text.contains("cut") && !text.contains("crease"), "{text}");
    let doc = Document::open(&split.print, &Limits::default()).unwrap();
    assert!(doc.objects().any(|(num, ..)| doc.raw_stream(num) == Some(b"\x80")));
    assert_eq!((split.pages(), split.ignored), (1, 0));
    assert_eq!((split.count(0), split.count(1)), ((1, 0), (1, 0)));
    assert_eq!(split.pages_of(&[0, 1]), BTreeSet::from([1]));
    let again = taken(&file);
    assert_eq!((&split.print, split.pdf(&[0, 1])), (&again.print, again.pdf(&[0, 1])));
    assert_eq!(drawing(&split).file, drawing(&again).file);
}

/// What is left of a content, when the ink only strokes, or only fills.
#[test]
fn only_what_the_ink_paints_goes() {
    for (before, after) in [
        // What is filled in another ink stays.
        ("/Cut CS 0 g 1 1 m 9 1 l 9 9 l B", "  0 g 1 1 m 9 1 l 9 9 l f"),
        ("/Cut CS 0 g 1 1 m 9 1 l 9 9 l b*", "  0 g 1 1 m 9 1 l 9 9 l f*"),
        // So does a clip, and what stands where it should not.
        ("/Cut CS 1 1 9 9 re W S", "  1 1 9 9 re W n"),
        ("/Cut CS 1 1 m 5 w 9 9 l S", "  1 1 m 5 w 9 9 l n"),
        // An empty area in the ink, with a line in another.
        ("/Cut cs 1 sc 1 1 m B", "   1 1 m S"),
        ("/Cut cs 1 scn 1 1 m b", "   1 1 m s"),
        ("/Cut cs f", " "),
        // The ink is chosen until another is, or until what was saved comes back.
        ("q /Cut CS 1 SC Q 0.5 SC Q", "q   Q 0.5 SC Q"),
        ("/Cut CS 0 1 0 RG 0 1 0 SC", "  0 1 0 RG 0 1 0 SC"),
        ("/Cut cs 0 0 0 1 k 0 0 0 1 sc", "  0 0 0 1 k 0 0 0 1 sc"),
        (
            "/Cut CS /DeviceGray CS 1 SC 1 1 m 2 2 l S",
            "  /DeviceGray CS 1 SC 1 1 m 2 2 l S",
        ),
        ("/One CS 1 SCN 1 1 m 2 2 l S", "  "),
        (
            "BI /W 1 /H 1 /BPC 8 /CS /G ID x EI /Cut CS",
            "BI /W 1 /H 1 /BPC 8 /CS /G ID x EI ",
        ),
        ("odd /Cut CS", "odd "),
    ] {
        let split = taken(&one(before, "", &[]));
        let words = |text: &str| text.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(words(&content(&split.print)), words(after), "{before}");
    }
}

#[test]
fn every_way_to_build_a_path() {
    for (path, points, closed) in [
        (
            "10 20 30 40 re S",
            vec![[10.0, 20.0], [40.0, 20.0], [40.0, 60.0], [10.0, 60.0]],
            true,
        ),
        ("1 1 m 5 1 l 5 5 l s", vec![[1.0, 1.0], [5.0, 1.0], [5.0, 5.0]], true),
        ("1 1 m 5 1 l 5 5 l S", vec![[1.0, 1.0], [5.0, 1.0], [5.0, 5.0]], false),
        // Back where it began, without saying that it closes.
        (
            "1 1 m 5 1 l 5 5 l 1 1 l S",
            vec![[1.0, 1.0], [5.0, 1.0], [5.0, 5.0]],
            true,
        ),
        // There and back is no outline.
        ("1 1 m 5 1 l 1 1 l S", vec![[1.0, 1.0], [5.0, 1.0], [1.0, 1.0]], false),
        // A point twice is one.
        ("1 1 m 1 1 l 5 1 l h S", vec![[1.0, 1.0], [5.0, 1.0]], true),
        // Curves that are straight.
        ("0 0 m 1 0 2 0 3 0 c S", vec![[0.0, 0.0], [3.0, 0.0]], false),
        // Nothing to begin from.
        ("9 9 l h 1 1 m 5 1 l S", vec![[1.0, 1.0], [5.0, 1.0]], false),
    ] {
        let split = taken(&one(&format!("/Cut CS 1 SCN {path}"), "", &[]));
        let all = polylines(&drawing(&split).file);
        assert_eq!(all.len(), 1, "{path}");
        let rounded = all[0]
            .2
            .iter()
            .map(|p| p.map(|side| (side / MM * 1000.0).round() / 1000.0));
        assert_eq!((rounded.collect::<Vec<_>>(), all[0].1), (points, closed), "{path}");
        assert_eq!(all[0].0, "a_cut");
    }
    // After an outline is closed, drawing goes on from where it began; `v` and `y` share a control point with an end.
    let split = taken(&one("/Cut CS 1 1 m 5 1 l h 1 9 l 2 9 9 9 v 9 5 1 5 y S", "", &[]));
    let all = polylines(&drawing(&split).file);
    assert_eq!((all.len(), all[1].1), (2, false));
    let ends = [all[1].2[0], *all[1].2.last().unwrap()].map(|p| p.map(|side| (side / MM).round()));
    assert_eq!(ends, [[1.0, 1.0], [1.0, 5.0]]);
    let split = taken(&one("/Cut CS 1 1 m 5 1 l h 2 9 9 9 v S", "", &[]));
    assert_eq!(
        split.lines[0].outlines[1].pieces,
        [Piece::Curve([1.0, 1.0], [2.0, 9.0], [9.0, 9.0])]
    );
}

#[test]
fn empty_paths_and_single_points_are_passed_over() {
    let split = taken(&one(
        "/Cut CS /Cut cs S 1 1 m S 2 2 m 2 2 l S 3 3 m h S 4 4 m f 1 1 m 9 1 m 9 9 l S",
        "",
        &[],
    ));
    assert_eq!((split.ignored, split.count(1)), (6, (1, 0)));
    assert_eq!(content(&split.print).trim(), "");
    // Shorter than a DXF can say.
    let split = taken(&one("/Cut CS 1 1 m 1.0000001 1 l S", "", &[]));
    assert_eq!(
        drawing(&split).layers[1],
        dxf::Layer {
            name: "a_cut".to_owned(),
            closed: 0,
            open: 0
        }
    );
}

#[test]
fn pages_are_seen_as_they_are_turned() {
    let at = |entries: &str| {
        let content = stream("", b"/Cut CS 20 15 m 30 15 l S");
        let page = format!(
            "/MediaBox [210 110 10 10] /TrimBox [20 20 200 100] {entries} /Contents 20 0 R {}",
            resources("")
        );
        let file = pdf(&[&page], &[&content]);
        let Drawing { size, trim, .. } = drawing(&taken(&file));
        let round = |side: f64| (side / MM).round();
        (corners_of(&file), size.map(round), trim.unwrap().map(round))
    };
    let upright = (
        vec![[10.0, 5.0], [20.0, 5.0]],
        [200.0, 100.0],
        [10.0, 10.0, 190.0, 90.0],
    );
    assert_eq!(at(""), upright);
    assert_eq!(at("/Rotate 360"), upright);
    // Clockwise: what was at the bottom is on the left.
    let right = (
        vec![[5.0, 190.0], [5.0, 180.0]],
        [100.0, 200.0],
        [10.0, 10.0, 90.0, 190.0],
    );
    assert_eq!(at("/Rotate 90"), right);
    assert_eq!(at("/Rotate 180").0, [[190.0, 95.0], [180.0, 95.0]]);
    assert_eq!(at("/Rotate -90").0, [[95.0, 10.0], [95.0, 20.0]]);
    let (points, size, _) = at("/UserUnit 2");
    assert_eq!((points, size), (vec![[20.0, 10.0], [40.0, 10.0]], [400.0, 200.0]));
    // Without a media box, which every page has to have, it is a Letter.
    let content = stream("", b"/Cut CS 20 15 m 30 15 l S");
    let bare = pdf(&[&format!("/Contents 20 0 R {}", resources(""))], &[&content]);
    let Drawing { size, .. } = drawing(&taken(&bare));
    assert_eq!(size.map(|side| format!("{:.0}", side / MM)), ["612", "792"]);
}

#[test]
fn turned_and_nested_lines_land_where_they_show() {
    let inner = stream(
        &format!(
            "/Subtype /Form /BBox [0 0 50 50] /Matrix [1 0 0 1 5 0] {}",
            resources("")
        ),
        b"q 0 1 -1 0 0 0 cm /Cut CS 1 SCN 0 0 m 10 0 l S Q",
    );
    let outer = stream(
        "/Subtype /Form /BBox [0 0 90 90] /Resources << /XObject << /In 22 0 R >> >>",
        b"2 0 0 2 0 0 cm /In Do",
    );
    let more: [&[u8]; 2] = [&outer, &inner];
    let file = one("1 0 0 1 100 10 cm /Out Do", "/XObject << /Out 21 0 R >>", &more);
    assert_eq!(corners_of(&file), [[110.0, 10.0], [110.0, 30.0]]);
    let split = taken(&file);
    let text = String::from_utf8_lossy(&split.print).into_owned();
    assert!(!text.contains("cut"), "{text}");
    // Drawn twice, and in the ink the page chose: the form has none to take out.
    let form = stream("/Subtype /Form /BBox [0 0 9 9] /Resources << >>", b"1 w 0 0 m 5 0 l S");
    let file = one(
        "/Cut CS /Fm Do 1 0 0 1 0 50 cm /Fm Do",
        "/XObject << /Fm 21 0 R >>",
        &[&form],
    );
    let split = taken(&file);
    assert_eq!(split.count(1), (2, 0));
    let doc = Document::open(&split.print, &Limits::default()).unwrap();
    assert!(
        doc.objects()
            .any(|(num, ..)| doc.stream_data(num).is_some_and(|data| data == b"1 w "))
    );
}

/// Pages can share contents, have them in pieces, or have the inks at hand and not use them.
#[test]
fn pages_are_changed_one_by_one() {
    let (first, second) = (stream("", b"/Cut CS 1 1 m"), stream("", b"5 1 l S 0 0 9 9 re f"));
    let none = stream("", b"0 0 9 9 re f");
    let inked = resources("");
    let pages = [
        format!("/MediaBox [0 0 99 99] /Contents [20 0 R 21 0 R] {inked}"),
        format!("/MediaBox [0 0 99 99] /Contents [20 0 R 21 0 R] {inked}"),
        format!("/MediaBox [0 0 99 99] /Contents 22 0 R {inked}"),
        "/MediaBox [0 0 99 99] /Contents 22 0 R".to_owned(),
        format!("/MediaBox [0 0 99 99] {inked}"),
    ];
    let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
    let split = taken(&pdf(&pages, &[&first, &second, &none]));
    assert_eq!(split.pages_of(&[1]), BTreeSet::from([1, 2]));
    assert_eq!(content(&split.print).trim(), "0 0 9 9 re f");
    let doc = Document::open(&split.print, &Limits::default()).unwrap();
    let pages = doc.pages();
    let contents: Vec<Vec<u32>> = pages
        .iter()
        .map(|page| stream_numbers(&doc, page.get(b"Contents")))
        .collect();
    assert_eq!((contents[2].clone(), contents[4].len()), (contents[3].clone(), 0));
    assert_eq!(doc.raw_stream(contents[2][0]), Some(b"0 0 9 9 re f".as_slice()));
}

#[test]
fn what_is_not_a_line_is_refused() {
    let font = "/Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >>";
    let image = stream(
        &format!("/Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace [/Separation /a:cut {TINT}]"),
        b"x",
    );
    let tile = stream(
        &format!(
            "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 9 9] /XStep 9 /YStep 9 {}",
            resources("")
        ),
        b"/Cut CS 0 0 m 9 9 l S",
    );
    let plain = stream(
        "/PatternType 1 /PaintType 2 /TilingType 1 /BBox [0 0 9 9] /XStep 9 /YStep 9",
        b"0 0 9 9 re f",
    );
    let form = stream("/Subtype /Form /BBox [0 0 9 9] /Resources << >>", b"0 0 m 9 9 l S");
    let shading = format!("<< /ShadingType 2 /Coords [0 0 1 1] /Function 5 /ColorSpace [/Separation /a:cut {TINT}] >>");
    let extra = format!(
        "{font} /XObject << /Im 21 0 R /Fm 24 0 R >> /Pattern << /T 22 0 R /U 23 0 R /S << /PatternType 2 /Shading {shading} >> >> \
         /Shading << /Sh {shading} >>"
    );
    let more: [&[u8]; 4] = [&image, &tile, &plain, &form];
    for (content, reason) in [
        (
            "/Cut cs 72 36 10 10 re f",
            "page 1: a filled area is painted in a:cut, which is for lines only, at 25.4, 12.7 mm from the bottom left",
        ),
        (
            "/Cut cs 1 1 9 9 re f 2 2 9 9 re f",
            "mm from the bottom left (the first of 2)",
        ),
        ("/Cut cs /Cut CS 1 1 9 9 re B", "a filled area is"),
        ("/Cut cs BT /F 9 Tf (x) Tj ET", "text is painted in a:cut"),
        ("/Cut CS 1 Tr BT /F 9 Tf (x) Tj ET", "text is painted in a:cut"),
        ("/Im Do", "an image is painted in a:cut"),
        ("BI /W 1 /H 1 /BPC 8 /CS /Cut ID x EI", "an image is painted in a:cut"),
        ("/Cut cs BI /W 1 /H 1 /IM true ID x EI", "an image is painted in a:cut"),
        (
            "/Cut CS 1 1 m 2 2 l S BI /W 1 /H 1 /BPC 8 /CS [/I /Cut 0 <ff>] ID x EI",
            "an image is painted in a:cut",
        ),
        (
            "/Sh sh",
            "page 1: a shading is painted in a:cut, which is for lines only",
        ),
        ("/Pattern cs /S scn 1 1 9 9 re f", "a pattern is painted in a:cut"),
        ("/Pattern cs /T scn 1 1 9 9 re f", "a pattern is painted in a:cut"),
        (
            "/UnderCut cs 1 /U scn 1 1 9 9 re f",
            "a filled area is painted in a:cut",
        ),
        (
            "/Pattern CS /T SCN 1 1 9 9 re S",
            "object 22 uses one of the inks where no page's own content draws it",
        ),
        (
            "/Mix CS 1 1 SCN 1 1 m 2 2 l S",
            "a colour mixed of several inks, a:cut + Cyan",
        ),
        ("/Cut CS 0 SCN 1 1 m 2 2 l S", "a line in a:cut has a tint of 0%"),
        (
            "0 0 5 5 re W n /Cut CS 1 1 m 9 1 l S",
            "a line in a:cut is cut off by a clip",
        ),
        (
            "0 0 5 5 re W n /Cut CS 7 7 m 9 7 l S",
            "a line in a:cut is cut off by a clip",
        ),
        (
            "/Cut CS /Fm Do 0 G /Fm Do",
            "form 24 is drawn in one of the inks and, elsewhere, in another colour",
        ),
        (
            "/Cut CS 1 1 m 2 2 l S (",
            "the content of page 1 cannot be read to its end",
        ),
    ] {
        let used =
            content.contains("Im") || content.contains("/T ") || content.contains("Fm") || content.contains("/U ");
        let (extra, more) = if used || content.contains("/S ") || content.contains("Sh") {
            (extra.as_str(), more.as_slice())
        } else {
            (font, [].as_slice())
        };
        let why = why(&one(content, extra, more));
        assert!(why.contains(reason), "{content}: {why}");
    }
    // A clip that a line touches does not cut it off.
    assert_eq!(
        taken(&one("1 1 8 0 re W n /Cut CS 1 1 m 9 1 l S", "", &[])).count(1),
        (1, 0)
    );
}

#[test]
fn what_no_page_draws_is_refused() {
    let drawn = "/Cut CS 1 1 m 2 2 l S";
    let form = |own: &str, data: &[u8]| stream(&format!("/Subtype /Form /BBox [0 0 9 9] {own}"), data);
    let elsewhere = "object 21 uses one of the inks where no page's own content draws it";
    for (own, data, reason) in [
        (resources(""), b"/Cut CS 0 0 m 5 5 l S".as_slice(), elsewhere),
        (resources(""), b"BI /W 1 /H 1 /BPC 8 /CS /Cut ID x EI", elsewhere),
        (
            resources(""),
            b"BI /W 1 /H 1 /BPC 8 /CS [/I /Cut 0 <00>] ID x EI",
            elsewhere,
        ),
        (resources(""), b"(", elsewhere),
        (String::new(), b"/Cut CS 0 0 m 5 5 l S", elsewhere),
        // At hand, and not used.
        (
            resources(""),
            b"0 0 m 5 5 l S BI /W 1 /H 1 /BPC 8 /CS [/I /RGB 0 <000000>] ID x EI",
            "nothing",
        ),
        (String::new(), b"0 0 m 5 5 l S", "nothing"),
        (
            "/Resources << >>".to_owned(),
            b"/Cut CS 0 0 m 5 5 l S",
            "object 21 names the colour space of one of the inks",
        ),
        (
            format!("/Resources << /Shading << /S << /ColorSpace [/Separation /a:cut {TINT}] >> >> >>"),
            b"/S sh",
            "object 21 still uses one of the inks",
        ),
    ] {
        let form = form(&own, data);
        let why = why(&one(drawn, "/XObject << /Unused 21 0 R >>", &[&form]));
        assert!(why.contains(reason), "{own} {}: {why}", String::from_utf8_lossy(data));
    }
    // A form that does not say it is one, which no reader has to draw.
    let bare = stream(&format!("/BBox [0 0 9 9] {}", resources("")), drawn.as_bytes());
    let said = why(&one(
        "/Cut CS 1 1 m 2 2 l S /Fm Do",
        "/XObject << /Fm 21 0 R >>",
        &[&bare],
    ));
    assert!(said.contains(elsewhere), "{said}");
    // A glyph, and a form that is drawn whose content ends early.
    let font = format!(
        "<< /Type /Font /Subtype /Type3 /CharProcs << /a 22 0 R /b 9 >> {} >>",
        resources("")
    );
    let glyph = stream("", b"9 0 d0 /Cut CS 0 0 m 5 5 l S");
    let more: [&[u8]; 2] = [font.as_bytes(), &glyph];
    let said = why(&one(drawn, "/Font << /F 21 0 R >>", &more));
    assert!(said.starts_with("object 22 uses one of the inks"), "{said}");
    let broken = form(&resources(""), b"/Cut CS 0 0 m 5 5 l S (");
    let said = why(&one("/Fm Do", "/XObject << /Fm 21 0 R >>", &[&broken]));
    assert!(
        said.contains("the content of object 21 cannot be read to its end"),
        "{said}"
    );
    // A page that names an ink only another page has.
    let (inked, bare) = (stream("", drawn.as_bytes()), stream("", b"/Cut CS 0 0 m 5 5 l S"));
    let pages = [
        format!("/MediaBox [0 0 99 99] /Contents 20 0 R {}", resources("")),
        "/MediaBox [0 0 99 99] /Contents 21 0 R".to_owned(),
    ];
    let said = why(&pdf(&pages.each_ref().map(String::as_str), &[&inked, &bare]));
    assert!(
        said.starts_with("page 2 names the colour space of one of the inks"),
        "{said}"
    );
}

/// Every line in the inks comes out, or nothing does.
#[test]
fn no_line_is_lost_without_a_word() {
    let forms: Vec<Vec<u8>> = (21..=121)
        .map(|num| {
            let own = format!(
                "/Subtype /Form /BBox [0 0 99 99] /Resources << /XObject << /Fm {} 0 R >> >>",
                num + 1
            );
            stream(&own, b"1 1 m 9 9 l S /Fm Do")
        })
        .collect();
    let more: Vec<&[u8]> = forms.iter().map(Vec::as_slice).collect();
    let deep = one("/Cut CS /Fm Do", "/XObject << /Fm 21 0 R >>", &more);
    assert_eq!(
        why(&deep),
        "page 1: forms are nested too deep to follow, so lines may be missed"
    );
    let found = |at: usize| Found {
        lines: Lines {
            page: 1,
            ink: 1,
            tint: 1.0,
            width: 1.0,
            dash: (Vec::new(), 0.0),
            outlines: Vec::new(),
        },
        matrix: IDENTITY,
        stream: 20,
        at,
    };
    let point = Outline {
        start: [1.0, 1.0],
        pieces: Vec::new(),
        closed: false,
    };
    let paths = Paths::from([((20, 5), vec![point]), ((20, 6), Vec::new())]);
    assert_eq!(
        lost(&[found(5), found(6), found(7)], &paths, &inks()),
        ["page 1: a line in a:cut could not be taken out (the first of 2)"]
    );
    // Single points in one path are passed over, however far apart.
    let points = taken(&one("/Cut CS 1 1 m 1 1 l 9 9 m 9 9 l S", "", &[]));
    assert_eq!((points.count(1), points.ignored), ((0, 0), 2));
}

#[test]
fn files_that_cannot_be_read_and_inks_that_are_not_there() {
    assert!(why(b"no PDF").starts_with("unreadable: "));
    let bare = pdf(&["/MediaBox [0 0 9 9]"], &[]);
    assert!(why(&bare).contains("there is no ink named a:cut; the file's spot inks: none"));
    let named = vec!["CutContour".to_owned()];
    let Err(Failure::Refused(said)) = split(&one("", "", &[]), &named, &Limits::default()) else {
        panic!("taken")
    };
    assert_eq!(
        said,
        ["there is no ink named CutContour; the file's spot inks: Cyan, None, a:cut, crease"]
    );
    // Damaged: the form has no end.
    let form = stream("/Subtype /Form", b"0 0 9 9 re f");
    let damaged = one("/Fm Do", "/XObject << /Fm 21 0 R >>", &[&form]);
    let text = String::from_utf8(damaged).unwrap();
    let damaged = text.replace("re f\nendstream", "re f\nendstreaX");
    assert_eq!(why(damaged.as_bytes()), "object 21 cannot be read");
    let garbled = stream("/Filter /FlateDecode", b"none");
    let page = format!("/MediaBox [0 0 9 9] /Contents 20 0 R {}", resources(""));
    assert!(why(&pdf(&[&page], &[&garbled])).contains("the content of page 1 cannot be read to its end"));
}

/// Prepress software keeps a list of a job's inks, which paints nothing and stays.
#[test]
fn a_private_list_of_inks_is_no_use_of_them() {
    let list = format!("<< /Inks [/DeviceN [/a:cut /Cyan] {TINT}] >>");
    let content = stream("", b"/Cut CS 1 1 m 2 2 l S");
    let page = format!("/MediaBox [0 0 99 99] /inPDF 21 0 R /Contents 20 0 R {}", resources(""));
    let split = taken(&pdf(&[&page], &[&content, list.as_bytes()]));
    assert_eq!(split.count(1), (1, 0));
    assert!(String::from_utf8_lossy(&split.print).contains("/Inks"));
}

/// The file of lines has them where they were, so the same lines come out of it again.
#[test]
fn the_lines_alone_are_the_same_lines() {
    let file = one(
        "0.5 0 0 0.5 10 0 cm /Cut CS 0.5 SCN 2 w [4 2] 1 d 10 10 m 20 10 30 20 30 30 c h S \
         /Crease CS [] 0 d 0 0 m 9 9 l S /Solid gs /Dashed gs 0 1 m 9 1 l S",
        "/ExtGState << /Dashed << /D [[3] 0] >> /Solid << /D [[0 0] 0] >> >>",
        &[],
    );
    let split = taken(&file);
    assert_eq!((split.count(0), split.count(1)), ((2, 1), (1, 1)));
    let lines = split.pdf(&[0, 1]);
    let written = content(&lines);
    assert!(
        written.contains("/Ink1 CS 0.5 SCN 1.0 w [2.0 1.0] 0.5 d\n15.0 5.0 m\n20.0 5.0 25.0 10.0 25.0 15.0 c\nh\nS\n"),
        "{written}"
    );
    assert!(
        written.starts_with("/Ink0 CS 1.0 SCN 1.0 w [] 0.0 d\n10.0 0.0 m\n14.5 4.5 l\nS\n"),
        "{written}"
    );
    let again = taken(&lines);
    assert_eq!(drawing(&again).file, drawing(&split).file);
    assert_eq!(
        content(&again.print).trim().replace(char::is_whitespace, ""),
        "1.0w[]0.0d1.0w[1.5]0.0d1.0w[2.01.0]0.5d"
    );
    // An ink without lines is no part of it.
    let split = taken(&one("/Cut CS 1 1 m 2 2 l S", "", &[]));
    assert!(!String::from_utf8_lossy(&split.pdf(&[0, 1])).contains("crease"));
    assert_eq!(content(&split.pdf(&[0])), "");
}

#[test]
fn a_drawing_says_what_it_is() {
    let split = taken(&one("/Cut CS 0 0 72 36 re S", "", &[]));
    let Drawing {
        file,
        size,
        trim,
        layers,
    } = split.dxf(1, &pens(), 2.0, 0.001).unwrap();
    assert!((size[0] - 400.0 * MM).abs() < 1e-9 && trim.is_none());
    let counts: Vec<(&str, usize, usize)> = layers.iter().map(|l| (l.name.as_str(), l.closed, l.open)).collect();
    assert_eq!(counts, [("crease", 0, 0), ("a_cut", 1, 0)]);
    insta::assert_snapshot!(String::from_utf8(file).unwrap());
    assert_eq!(
        layer("Stanz-Kontur $1_ä/0123456789012345678901234"),
        "Stanz-Kontur_$1___0123456789012"
    );
}

#[test]
fn what_cannot_be_drawn_is_refused() {
    let split = taken(&one("/Cut CS 0 0 m 1000000000 0 l S", "", &[]));
    let refused = |made: Result<Drawing, Failure>| match made {
        Err(Failure::Refused(why)) => why.join("\n"),
        other => panic!("{other:?}"),
    };
    let said = refused(split.dxf(1, &pens(), 1.0, 0.001));
    assert_eq!(said, "page 1: a line in a:cut is more than 100 m off the page");
    assert_eq!(refused(split.dxf(2, &pens(), 1.0, 0.001)), "there is no page 2");
    let pens = ["a:cut", "A cut"].map(|name| Pen {
        ink: 0,
        name,
        number: 1,
    });
    assert_eq!(
        refused(split.dxf(1, &pens, 1.0, 0.001)),
        "A cut and another ink would both be layer A_cut"
    );
}

/// How far `point` is from the line from `a` to `b`.
fn distance(point: Point, a: Point, b: Point) -> f64 {
    let along = [b[0] - a[0], b[1] - a[1]];
    let length = along[0] * along[0] + along[1] * along[1];
    let at = ((point[0] - a[0]) * along[0] + (point[1] - a[1]) * along[1]) / length;
    let at = if length > 0.0 { at.clamp(0.0, 1.0) } else { 0.0 };
    (point[0] - a[0] - at * along[0]).hypot(point[1] - a[1] - at * along[1])
}

proptest! {
    /// Nowhere is a curve farther from its lines than the tolerance.
    #[test]
    fn curves_stay_within_the_tolerance(
        sides in proptest::array::uniform8(-400.0..400.0_f64),
        tolerance in prop_oneof![Just(0.001), Just(0.01), Just(0.1)],
    ) {
        let [x0, y0, x1, y1, x2, y2, x3, y3] = sides;
        let path = format!("/Cut CS {x0:.4} {y0:.4} m {x1:.4} {y1:.4} {x2:.4} {y2:.4} {x3:.4} {y3:.4} c S");
        let split = taken(&one(&path, "", &[]));
        let points = polylines(&split.dxf(1, &pens(), 1.0, tolerance).unwrap().file).remove(0).2;
        let outline = split.lines[0].outlines[0].through(&split.sheets[0].matrix);
        let Piece::Curve(a, b, end) = outline.pieces[0] else { panic!("a line") };
        let start = outline.start;
        for step in 0..=300 {
            let t = f64::from(step) / 300.0;
            let u = 1.0 - t;
            let on = [0, 1].map(|i| {
                u * u * u * start[i] + 3.0 * u * u * t * a[i] + 3.0 * u * t * t * b[i] + t * t * t * end[i]
            });
            let nearest = points.windows(2).map(|w| distance(on, w[0], w[1])).fold(f64::INFINITY, f64::min);
            prop_assert!(nearest <= tolerance, "{nearest} at {t}");
        }
    }
}
