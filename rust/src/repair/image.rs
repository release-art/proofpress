//! Images and forms: what their dictionaries may not say, and JPEG 2000 data without the file format around it.

use std::collections::HashSet;

use super::draft::{Draft, Spot, name};
use crate::common::jpx::{self, boxed};
use crate::document::{Object, Value};

const INTENTS: [&[u8]; 4] = [
    b"RelativeColorimetric",
    b"AbsoluteColorimetric",
    b"Perceptual",
    b"Saturation",
];

/// Whether PDF has the rendering intent.
pub(crate) fn is_intent(intent: &[u8]) -> bool {
    INTENTS.contains(&intent)
}

/// Put the default rendering intent, which readers use for one they do not know, where PDF has none of that name.
pub(crate) fn intent(draft: &mut Draft, holder: &Spot, key: &[u8]) {
    if draft.name(holder, key).is_some_and(|n| !is_intent(n)) {
        draft.set(holder, key, name(b"RelativeColorimetric"));
        draft.note(
            "6.2.6",
            "a rendering intent PDF does not have is RelativeColorimetric, as readers take it",
        );
    }
}

/// `drawn` learns the rules that colours said here to be a device's would break without an output intent.
pub(crate) fn mend(draft: &mut Draft, drawn: &mut HashSet<String>) {
    for num in draft.nums() {
        let spot = Spot::object(num);
        if !draft.is_stream(&spot) {
            continue;
        }
        match draft.name(&spot, b"Subtype") {
            Some(b"Image") => image(draft, &spot, drawn),
            Some(b"Form") => form(draft, &spot),
            Some(b"PS") => {
                draft.set(&spot, b"Subtype", name(b"Form"));
                draft.set(&spot, b"BBox", Value::Array(vec![Value::Integer(0).into(); 4]));
                draft.set_plain(num, b"");
                draft.note("6.2.9", "PostScript for printers, which nothing else shows, is removed");
            }
            _ => {}
        }
    }
}

fn drop(draft: &mut Draft, spot: &Spot, clause: &'static str, what: &str, key: &[u8]) {
    if draft.remove(spot, key) {
        draft.note(clause, format!("{what} /{} is removed", String::from_utf8_lossy(key)));
    }
}

fn image(draft: &mut Draft, spot: &Spot, drawn: &mut HashSet<String>) {
    let is_true = |key: &[u8]| draft.get(spot, key).is_some_and(|v| draft.is_true(&v));
    let mask = is_true(b"ImageMask");
    if is_true(b"Interpolate") {
        drop(draft, spot, "6.2.8", "an image's", b"Interpolate");
    }
    drop(draft, spot, "6.2.8", "an image's", b"Alternates");
    drop(draft, spot, "6.2.8", "an image's", b"OPI");
    if mask && draft.integer(spot, b"BitsPerComponent").is_some_and(|b| b != 1) {
        drop(draft, spot, "6.2.8", "an image mask's", b"BitsPerComponent");
    }
    intent(draft, spot, b"Intent");
    let filters = draft.one_or_more(draft.get(spot, b"Filter"));
    let last = filters.last().and_then(|f| draft.at(f).and_then(Object::name));
    if last != Some(b"JPXDecode") {
        return;
    }
    if filters.len() > 1 && draft.unwrap_image(spot.num) {
        draft.note(
            "6.2.8.3",
            "JPEG 2000 data is stored without another filter, which validators do not look behind",
        );
    }
    let mut data = draft.data(spot.num, true).unwrap_or_default();
    if let Some(whole) = wrapped(&data) {
        draft.doc.set_data(spot.num, whole.clone());
        draft.note(
            "6.2.8.3",
            "a bare JPEG 2000 codestream is put in the JP2 file format, its data as it was",
        );
        data = whole;
    }
    let colours = jpx::read(&data).map_or_default(|read| read.colours);
    // The first colour specification is the one readers go by. Of CMYK the image has to say it itself, to be given a
    // meaning by a default colour space.
    let first = colours.iter().find_map(|colour| colour.enumerated);
    if draft.has(spot, b"ColorSpace") || (colours.len() < 2 && first != Some(12)) {
        return;
    }
    let (space, rule) = match first {
        Some(12) => ("DeviceCMYK", "6.2.4.3-3"),
        Some(17) => ("DeviceGray", "6.2.4.3-4"),
        Some(16 | 18) => ("DeviceRGB", "6.2.4.3-2"),
        _ => return,
    };
    drawn.insert(rule.to_owned());
    draft.set(spot, b"ColorSpace", name(space.as_bytes()));
    draft.note("6.2.8.3", "an image says which of its colour spaces counts");
}

/// A JPEG 2000 codestream in the JP2 file format (ISO/IEC 15444-1, Annex I); `None` for data that is in one, or whose
/// channels are none it can say the colours of.
fn wrapped(data: &[u8]) -> Option<Vec<u8>> {
    let ((width, height), depths) = jpx::bare(data)?;
    let (depth, others) = depths.split_first()?;
    let (channels, colours): (u16, u32) = match depths.len() {
        1 => (1, 17),
        3 => (3, 16),
        4 => (4, 12),
        _ => return None,
    };
    if others.iter().any(|d| d != depth) {
        return None;
    }
    let mut header = [height.to_be_bytes(), width.to_be_bytes()].concat();
    header.extend(channels.to_be_bytes());
    header.extend([depth - 1, 7, 0, 0]);
    let colour = [&[1, 0, 0], colours.to_be_bytes().as_slice()].concat();
    let head = [boxed(*b"ihdr", &header), boxed(*b"colr", &colour)].concat();
    let parts = [
        boxed(*b"jP  ", &[0x0D, 0x0A, 0x87, 0x0A]),
        boxed(*b"ftyp", b"jp2 \0\0\0\0jp2 "),
        boxed(*b"jp2h", &head),
        boxed(*b"jp2c", data),
    ];
    Some(parts.concat())
}

fn form(draft: &mut Draft, spot: &Spot) {
    for key in [b"OPI".as_slice(), b"PS"] {
        drop(draft, spot, "6.2.9", "a form's", key);
    }
    if draft.name(spot, b"Subtype2") == Some(b"PS") {
        drop(draft, spot, "6.2.9", "a form's", b"Subtype2");
    }
    // The form shows its own content, a stand-in for the page of the other file.
    drop(draft, spot, "6.2.9", "a form's reference to another file,", b"Ref");
}

#[cfg(test)]
mod tests {
    use crate::common::jpx::boxed;
    use crate::common::jpx::tests::{codestream, file as jp2};
    use crate::repair::testing::{file, made, refused, stream};

    const JPX: &str = "/JPXDecode";

    fn page(filter: &str, data: &[u8]) -> Vec<u8> {
        let dict = format!("/Type /XObject /Subtype /Image /Width 1 /Height 1 /Filter {filter}");
        let image = stream(&dict, data);
        let paint = stream("", b"/X Do");
        file(
            "",
            "/Contents 5 0 R /Resources << /XObject << /X 4 0 R >> >>",
            &[&image, &paint],
        )
    }

    #[test]
    fn an_image_keeps_what_pdfa_allows() {
        let image = "/Type /XObject /Subtype /Image /Width 1 /Height 1 /Interpolate true /Alternates []";
        let more = "/BitsPerComponent 8 /ColorSpace /DeviceGray /Intent /Odd";
        for (rest, data) in [
            (more, 1),
            ("/ImageMask true /BitsPerComponent 2", 1),
            ("/ImageMask true /BitsPerComponent 1", 1),
        ] {
            let image = stream(&format!("{image} {rest}"), &vec![0; data]);
            let resources = "/Contents 5 0 R /Resources << /XObject << /X 4 0 R >> >>";
            let made = made(&file("", resources, &[&image, &stream("", b"/X Do")]));
            made.did(&["6.2.8 an image's /Interpolate is removed", "/Alternates"]);
            assert_eq!(
                made.changes.contains("an image mask's /BitsPerComponent"),
                rest.ends_with('2')
            );
        }
    }

    #[test]
    fn a_bare_jpeg_2000_codestream_is_put_in_its_file_format() {
        for depths in [vec![8], vec![8; 3], vec![8; 4]] {
            let plain = made(&page(JPX, &codestream(&depths)));
            plain.did(&["6.2.8.3 a bare JPEG 2000 codestream"]);
            let flate = miniz_oxide::deflate::compress_to_vec_zlib(&codestream(&depths), 9);
            let packed = made(&page("[/FlateDecode /JPXDecode]", &flate));
            packed.did(&["JPEG 2000 data is stored without another filter"]);
            assert_eq!(packed.file, plain.file);
        }
        for depths in [vec![8; 2], vec![8, 8, 16], vec![]] {
            assert!(refused(&page(JPX, &codestream(&depths))).contains("6.2.8.3"));
        }
    }

    #[test]
    fn an_image_says_which_of_its_colour_spaces_counts() {
        let ihdr = |channels: u8| boxed(*b"ihdr", &[0, 0, 0, 1, 0, 0, 0, 1, 0, channels, 7, 7, 0, 0]);
        let colour = |space: u8| boxed(*b"colr", &[1, 0, 0, 0, 0, 0, space]);
        for (space, channels, name) in [(12, 4, "CMYK"), (17, 1, "Gray"), (16, 3, "RGB")] {
            let data = jp2(
                &[ihdr(channels), colour(space), colour(space)],
                &vec![8; usize::from(channels)],
            );
            made(&page(JPX, &data)).has(&[&format!("/ColorSpace /Device{name}")]);
        }
        let odd = jp2(&[ihdr(3), colour(14), colour(14)], &[8; 3]);
        assert!(refused(&page(JPX, &odd)).contains("6.2.8.3-2"));
        assert!(refused(&page("[/FlateDecode /JPXDecode]", b"none")).contains("6.2.8.3"));
    }
}
