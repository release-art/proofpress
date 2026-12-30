//! Page contents: operators PDF does not have are taken out, and operands and inline images made what PDF/A allows. All
//! else stays byte for byte.

use std::collections::BTreeSet;

use super::draft::{Draft, reference};
use super::image::is_intent;
use super::structure::allowed;
use crate::content::{Loose, OPERATORS, read_placed};
use crate::document::{Dict, Document, Object, Value};
use crate::pdfa::Survey;
use crate::writer::{Writer, name};

/// The rules a content can break by itself.
const RULES: [&str; 8] = [
    "6.2.2-1", "6.2.6-1", "6.2.8-3", "6.1.13-1", "6.1.13-2", "6.1.13-5", "6.1.10-1", "6.2.8-5",
];

pub(crate) fn mend(draft: &mut Draft, survey: &Survey) {
    if !RULES.iter().any(|rule| survey.rules.contains(*rule)) {
        return;
    }
    for num in contents(draft) {
        let Some(data) = draft.data(num, false) else {
            continue;
        };
        if let Some(edited) = edit(draft, &data) {
            draft.set_plain(num, &edited);
        }
    }
}

/// Every content stream: forms', patterns' and glyphs', and pages', those in several streams made one.
pub(crate) fn contents(draft: &mut Draft) -> BTreeSet<u32> {
    let mut out = BTreeSet::new();
    for page in draft.pages() {
        let streams = draft.one_or_more(draft.get(&page, b"Contents"));
        let streams: Vec<u32> = streams.iter().filter(|s| draft.is_stream(s)).map(|s| s.num).collect();
        match streams.as_slice() {
            few @ ([] | [_]) => out.extend(few),
            several => {
                let data: Vec<Vec<u8>> = several.iter().filter_map(|n| draft.data(*n, false)).collect();
                if data.len() == several.len() {
                    let num = draft.add_stream(Vec::new(), &data.join(&b'\r'));
                    draft.set(&page, b"Contents", reference(num));
                    out.insert(num);
                }
            }
        }
    }
    for holder in draft.dicts() {
        let is = |value: &[u8]| draft.name(&holder, b"Subtype") == Some(value);
        if draft.is_stream(&holder) && (is(b"Form") || draft.integer(&holder, b"PatternType") == Some(1)) {
            out.insert(holder.num);
        }
        if is(b"Type3")
            && let Some(glyphs) = draft.get(&holder, b"CharProcs")
        {
            let glyphs = draft.values(&glyphs);
            out.extend(glyphs.iter().filter(|g| draft.is_stream(g)).map(|g| g.num));
        }
    }
    out
}

/// The content `data` as PDF/A allows it, when it is not.
fn edit(draft: &mut Draft, data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut done = 0;
    let limits = *draft.doc.limits();
    for (place, item) in read_placed(data, &limits) {
        let instead = match &item {
            Loose::Op(word, operands) => operator(draft, word, operands),
            Loose::Image(dict, len) => {
                let mut dict = dict.clone();
                let bad = |key: &[u8], value: &Object| match key {
                    b"Interpolate" => value.value == Value::Bool(true),
                    b"Intent" => value.name().is_some_and(|n| !is_intent(n)),
                    _ => false,
                };
                let count = dict.entries().len();
                dict.retain(|(key, value)| !bad(key, value));
                let unasked = dict.entries().len() < count;
                if unasked {
                    draft.note(
                        "6.2.8",
                        "an inline image's interpolation or unknown rendering intent is removed",
                    );
                }
                if let Some(len) = len.and_then(|len| i64::try_from(len).ok()) {
                    dict.retain(|(key, _)| key != b"Length");
                    dict.push(b"Length".to_vec(), Value::Integer(len).into());
                    draft.note(
                        "6.2.2",
                        "an inline image states how long its data is, which has what looks like its end in it",
                    );
                }
                (unasked || len.is_some()).then(|| inline(&draft.doc, &dict))
            }
        };
        if let Some(instead) = instead {
            out.extend(data.get(done..place.start).unwrap_or_default());
            out.extend(instead);
            done = place.end;
        }
        if matches!(item, Loose::Op(..)) && data.get(place.end) == Some(&b'%') {
            draft.note("6.2.2", "an operator is set apart from the comment right after it");
            out.extend(data.get(done..place.end).unwrap_or_default());
            out.push(b' ');
            done = place.end;
        }
    }
    (done > 0).then_some(())?;
    out.extend(data.get(done..).unwrap_or_default());
    Some(out)
}

/// An inline image up to its data.
pub(crate) fn inline(doc: &Document, dict: &Dict) -> Vec<u8> {
    let mut writer = Writer::new(doc);
    let entries = dict.entries().iter();
    let entries = entries.flat_map(|(k, v)| [name(k), b" ".to_vec(), writer.value(v), b" ".to_vec()].concat());
    [b"BI ".to_vec(), entries.collect(), b"ID".to_vec()].concat()
}

/// What to write in an operator's place, its operands included, when that is not what is there.
fn operator(draft: &mut Draft, word: &[u8], operands: &[Object]) -> Option<Vec<u8>> {
    if !OPERATORS.contains(&word) || matches!(word, b"BI" | b"ID" | b"EI") {
        draft.note(
            "6.2.2",
            "an operator PDF does not have, which readers pass over, is removed",
        );
        return Some(b" ".to_vec());
    }
    if word == b"ri" && !operands.last().and_then(Object::name).is_some_and(is_intent) {
        draft.note("6.2.6", "a rendering intent PDF does not have is removed");
        return Some(b" ".to_vec());
    }
    if !operands.iter().any(|o| allowed(&o.value).is_some()) {
        return None;
    }
    draft.note("6.1.13", "a number out of PDF/A's range is brought into it");
    let mut writer = Writer::new(&draft.doc);
    let mut out = Vec::new();
    for operand in operands {
        let better = allowed(&operand.value).map(Object::from);
        out.extend(writer.value(better.as_ref().unwrap_or(operand)));
        out.push(b' ');
    }
    out.extend(word);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{Draft, contents};
    use crate::document::Document;
    use crate::pipeline::Limits;
    use crate::repair::testing::{file, made, refused, stream};

    /// What veraPDF alone takes for an operator nobody knows is content like any other.
    #[test]
    fn what_readers_see_is_not_removed() {
        for (content, did, now) in [
            (
                b"0 0 9 9 re% a box\nf".as_slice(),
                "an operator is set apart from the comment right after it",
                b"0 0 9 9 re % a box\nf".as_slice(),
            ),
            (
                b"BI /W 2 /H 1 /BPC 8 /CS /RGB ID  EI Q  EI zz f",
                "an inline image states how long its data is",
                b"/Length 6 ID  EI Q  EI   f",
            ),
            (
                b"BI /W 1 /H 1 /BPC 8 /CS /G /I true ID x EI",
                "an inline image's interpolation or unknown rendering intent is removed",
                b"/ColorSpace /G ID x EI",
            ),
        ] {
            let made = made(&file("", "/Contents 4 0 R", &[&stream("", content)]));
            made.did(&[did]);
            let doc = Document::open(&made.file, &Limits::default()).unwrap();
            let mut data = doc.objects().filter_map(|(num, ..)| doc.stream_data(num));
            assert!(data.any(|data| data.ends_with(now)), "{did}");
        }
    }

    /// A page of two contents, an operator across which is one all the same.
    #[test]
    fn contents_in_pieces_are_mended_as_one() {
        let (first, second) = (stream("", b"0 0 9 9"), stream("", b"re f odd"));
        let made = made(&file("", "/Contents [4 0 R 5 0 R]", &[&first, &second]));
        made.did(&["6.2.2 an operator PDF does not have, which readers pass over, is removed x1"]);
        let doc = Document::open(&made.file, &Limits::default()).unwrap();
        let mut data = doc.objects().filter_map(|(num, ..)| doc.stream_data(num));
        assert!(data.any(|data| data == b"0 0 9 9\rre f  "));
        // Those of forms, tiles and glyphs, and a page without any.
        let (form, tile) = (stream("/Subtype /Form", b"odd"), stream("/PatternType 1", b"odd"));
        let font = b"<< /Subtype /Type3 /CharProcs << /a 7 0 R /b 9 >> >>";
        let more: [&[u8]; 4] = [&form, &tile, font, &stream("", b"odd")];
        let given = file("", "/Resources << /X [4 0 R 5 0 R 6 0 R] >>", &more);
        let mut draft = Draft::new(Document::open(&given, &Limits::default()).unwrap());
        assert_eq!(contents(&mut draft), [4, 5, 7].into());
        let damaged = stream("/Filter /FlateDecode", b"none");
        let file = file("", "/Contents [4 0 R 5 0 R]", &[&damaged, &second]);
        assert!(refused(&file).contains("stream 4"));
    }
}
