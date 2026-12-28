//! The syntax layer of the model: the file, its cross-reference, and every object in it, value by value.

use std::borrow::Cow;
use std::rc::Rc;

use super::expr::Val;
use super::{Cx, Link, Node, doc, interactive, xmp};
use crate::common::text;
use crate::document::{Dict, Document, Form, Object, Value};

/// A value as veraPDF reads one: references are followed, a missing one is no value at all, and it knows the number of
/// the indirect object it is, if it is one.
#[derive(Clone, Copy)]
pub(crate) struct Cos<'a> {
    pub(crate) doc: &'a Document,
    pub(crate) num: Option<u32>,
    pub(crate) object: &'a Object,
}

impl<'a> Cos<'a> {
    pub(crate) fn new(doc: &'a Document, object: &'a Object) -> Option<Self> {
        let num = match object.value {
            Value::Reference(num, _) => Some(num),
            _ => None,
        };
        let object = doc.resolve(object)?;
        Some(Self { doc, num, object })
    }

    /// `dict`'s value for `key`. A null written in the dictionary is the same as no entry.
    pub(crate) fn entry(doc: &'a Document, dict: &'a Dict, key: &str) -> Option<Self> {
        let object = dict.get(&bytes(key)).filter(|o| o.value != Value::Null)?;
        Self::new(doc, object)
    }

    /// The value for `key` of a dictionary or a stream.
    pub(crate) fn get(&self, key: &str) -> Option<Self> {
        Self::entry(self.doc, self.object.dict()?, key)
    }

    /// Whether a dictionary or a stream has `key` at all.
    pub(crate) fn has(&self, key: &str) -> bool {
        self.object.dict().is_some_and(|d| has(d, key))
    }

    pub(crate) fn is_stream(&self) -> bool {
        self.num.is_some_and(|num| self.doc.stream_dict(num).is_some())
    }

    /// Whether it is a dictionary and not a stream.
    pub(crate) fn is_dict(&self) -> bool {
        self.object.dict().is_some() && !self.is_stream()
    }

    /// An array's values, those that are there.
    pub(crate) fn items(&self) -> Vec<Self> {
        let items = self.object.array().unwrap_or_default();
        items.iter().filter_map(|o| Self::new(self.doc, o)).collect()
    }

    /// An array's value at `place`.
    pub(crate) fn at(&self, place: usize) -> Option<Self> {
        Self::new(self.doc, self.object.array()?.get(place)?)
    }

    /// A dictionary's values.
    pub(crate) fn values(&self) -> Vec<Self> {
        self.keys().iter().filter_map(|key| self.get(key)).collect()
    }

    /// The dictionaries in the array under `key`, streams left out.
    pub(crate) fn dicts(&self, key: &str) -> Vec<Self> {
        let items = self.get(key).map_or_default(|a| a.items());
        items.into_iter().filter(Self::is_dict).collect()
    }

    pub(crate) fn name(&self) -> Option<String> {
        self.object.name().map(latin1)
    }

    /// The name under `key`.
    pub(crate) fn name_at(&self, key: &str) -> Option<String> {
        self.get(key)?.name()
    }

    /// Its keys, for a dictionary or a stream; a null written in it is no entry.
    ///
    /// In the order of Java's `HashMap`: when two keys have the same object, veraPDF looks at it under the last alone.
    pub(crate) fn keys(&self) -> Vec<String> {
        let entries = self.object.dict().map_or_default(Dict::entries);
        let there = entries.iter().filter(|(_, v)| v.value != Value::Null);
        let mut keys: Vec<String> = there.map(|(key, _)| latin1(key)).collect();
        let mut buckets = 16;
        while keys.len() * 4 > buckets * 3 {
            buckets *= 2;
        }
        keys.sort_by_key(|key| {
            let hash = key
                .chars()
                .fold(0_u32, |h, c| h.wrapping_mul(31).wrapping_add(c.into()));
            (hash ^ hash >> 16) as usize % buckets
        });
        keys
    }

    pub(crate) fn bool(&self) -> Option<bool> {
        match self.object.value {
            Value::Bool(b) => Some(b),
            _ => None,
        }
    }

    /// A number as an integer: a real loses its fraction.
    pub(crate) fn int(&self) -> Option<i64> {
        #[expect(clippy::cast_possible_truncation, reason = "veraPDF's own truncation")]
        let truncated = |r: f64| r as i64;
        self.object.integer().or_else(|| self.object.number().map(truncated))
    }

    /// A stream's data, as much as its filters give.
    pub(crate) fn data(&self) -> Vec<u8> {
        self.num.and_then(|num| self.doc.stream_data(num)).unwrap_or_default()
    }

    /// A string, decoded.
    pub(crate) fn text(&self) -> Option<String> {
        match &self.object.value {
            Value::String(bytes, _) => Some(decode(bytes)),
            _ => None,
        }
    }
}

/// Whether `dict` has `key`; a null written there is no entry.
fn has(dict: &Dict, key: &str) -> bool {
    dict.get(&bytes(key)).is_some_and(|o| o.value != Value::Null)
}

/// What [`latin1`] made a key of.
fn bytes(key: &str) -> Cow<'_, [u8]> {
    if key.is_ascii() {
        Cow::Borrowed(key.as_bytes())
    } else {
        key.chars().map(|c| u8::try_from(c).unwrap_or(b'?')).collect()
    }
}

/// Bytes as the characters of the same codes.
pub(crate) fn latin1(bytes: &[u8]) -> String {
    bytes.iter().copied().map(char::from).collect()
}

/// A text string as veraPDF reads one: UTF-16BE or UTF-8 behind their marks, or `PDFDocEncoding`.
pub(crate) fn decode(bytes: &[u8]) -> String {
    if let Some(utf16) = bytes.strip_prefix(b"\xFE\xFF") {
        let units: Vec<u16> = utf16
            .chunks(2)
            .map(|c| match c {
                [a, b] => u16::from_be_bytes([*a, *b]),
                _ => 0xFFFD,
            })
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if let Some(utf8) = bytes.strip_prefix(b"\xEF\xBB\xBF") {
        return String::from_utf8_lossy(utf8).into_owned();
    }
    let undefined = |b: u8| {
        if b < 0x18 || b == 0xAD {
            char::from(b)
        } else {
            '\u{FFFD}'
        }
    };
    bytes
        .iter()
        .map(|&b| text::pdf_doc(b).unwrap_or_else(|| undefined(b)))
        .collect()
}

/// The file itself.
pub(crate) struct Root;

impl Root {
    /// The bytes of the line `%PDF-` is on.
    fn header(file: &[u8], at: usize) -> &[u8] {
        let eol = |b: &u8| matches!(b, b'\r' | b'\n');
        let start = file
            .get(..at)
            .and_then(|b| b.iter().rposition(eol))
            .map_or(0, |n| n + 1);
        let line = file.get(start..).unwrap_or_default();
        line.split(eol).next().unwrap_or_default()
    }

    /// The four bytes after the `%` of the line after the header, or zeros when they are not there.
    fn comment(file: &[u8], at: usize) -> [u8; 4] {
        let line = file.get(at..).unwrap_or_default();
        let end = line
            .iter()
            .position(|b| matches!(b, b'\r' | b'\n'))
            .unwrap_or(line.len());
        let rest = line.get(end..).unwrap_or_default();
        let rest = rest.strip_prefix(b"\r").unwrap_or(rest);
        let rest = rest.strip_prefix(b"\n").unwrap_or(rest);
        match rest {
            [b'%', a, b, c, d, ..] if ![a, b, c, d].iter().any(|b| matches!(b, b'\r' | b'\n')) => [*a, *b, *c, *d],
            _ => [0; 4],
        }
    }

    /// The bytes after the last `%%EOF`, less one end of line; -1 for none in the last 1024 bytes. veraPDF counts in a
    /// signed byte, so 256 of them are none.
    fn after_eof(file: &[u8]) -> i64 {
        let window = file.get(file.len().saturating_sub(1024)..).unwrap_or_default();
        let Some(at) = window.windows(5).rposition(|w| w == b"%%EOF") else {
            return -1;
        };
        let after = window.get(at + 5..).unwrap_or_default();
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_possible_wrap,
            reason = "veraPDF's own truncation"
        )]
        let count = i64::from(after.len() as u8 as i8);
        count
            - match after {
                [b'\r', b'\n', ..] if count > 0 => 2,
                [b'\r' | b'\n', ..] if count > 0 => 1,
                _ => 0,
            }
    }

    /// Whether the first object says the file is linearised and the file is still as long as it says.
    fn linearised(cx: &Cx<'_>) -> bool {
        let first = cx.doc.first_object().and_then(|num| cx.doc.object(num));
        let length = first
            .filter(|o| o.end < 1024)
            .and_then(Object::dict)
            .filter(|d| has(d, "Linearized"));
        let length = length.and_then(|d| d.get(b"L")).and_then(Object::integer);
        length.is_some_and(|l| usize::try_from(l) == Ok(cx.doc.file().len()))
    }

    /// The strings of the `/ID` of the trailer nearest the start (`first`) or the end of the file, run together.
    fn trailer_id(cx: &Cx<'_>, first: bool) -> Option<String> {
        let by = |s: &&crate::document::SectionAt| s.at;
        let sections = cx.doc.sections().iter();
        let section = if first {
            sections.min_by_key(by)
        } else {
            sections.max_by_key(by)
        };
        let id = section.and_then(|s| Cos::entry(cx.doc, &s.trailer, "ID"))?;
        id.object.array()?;
        let strings = id.items().into_iter().filter_map(|s| match &s.object.value {
            Value::String(bytes, _) => Some(latin1(bytes)),
            _ => None,
        });
        Some(strings.collect())
    }

    fn requirements(cx: &Cx<'_>) -> Option<String> {
        let found = cx.catalog().and_then(|c| c.get("Requirements"))?;
        let kind = |r: &Cos<'_>| r.name_at("S").unwrap_or_else(|| "null".to_owned());
        if found.object.array().is_some() {
            return Some(
                found
                    .items()
                    .iter()
                    .filter(|r| r.is_dict())
                    .map(|r| kind(r) + " ")
                    .collect(),
            );
        }
        found.is_dict().then(|| found.name_at("S")).flatten()
    }

    /// The file specifications of the name tree `/EmbeddedFiles`.
    fn embedded_files<'a>(cx: &Cx<'a>) -> Vec<Link<'a>> {
        let names = cx.catalog().and_then(|c| c.get("Names")).filter(Cos::is_dict);
        let tree = names.and_then(|n| n.get("EmbeddedFiles")).filter(Cos::is_dict);
        let mut out: Vec<Link<'a>> = Vec::new();
        let mut met = Vec::new();
        let mut stack: Vec<Cos<'a>> = tree.into_iter().collect();
        while let Some(node) = stack.pop() {
            if node.num.is_some() && met.contains(&node.num) {
                continue;
            }
            met.push(node.num);
            let pairs = node.get("Names").and_then(|n| n.object.array()).unwrap_or_default();
            for value in pairs.iter().skip(1).step_by(2).filter_map(|o| Cos::new(cx.doc, o)) {
                if value.object.dict().is_some() {
                    out.push(Rc::new(Tree {
                        kind: "CosFileSpecification",
                        value,
                    }));
                }
            }
            let kids = node.get("Kids").map_or_default(|k| k.items());
            stack.extend(kids.into_iter().rev().filter(|k| k.object.dict().is_some()));
        }
        out
    }
}

impl<'a> Node<'a> for Root {
    fn kind(&self) -> &'static str {
        "CosDocument"
    }

    fn prop(&self, name: &str, cx: &Cx<'a>) -> Option<Val> {
        let (file, at) = (cx.doc.file(), cx.doc.header());
        let byte = |i: usize| Val::from(Self::comment(file, at).get(i).copied().map(i64::from));
        let marks = || cx.catalog().and_then(|c| c.get("MarkInfo")).filter(Cos::is_dict);
        Some(match name {
            "header" => latin1(Self::header(file, at)).into(),
            "headerOffset" => at.into(),
            "headerByte1" => byte(0),
            "headerByte2" => byte(1),
            "headerByte3" => byte(2),
            "headerByte4" => byte(3),
            "nrIndirects" => cx.doc.listed_objects().into(),
            "postEOFDataSize" => Self::after_eof(file).into(),
            "isLinearized" => {
                (cx.doc.sections().len() > 1 && Self::newest_is_not_last(cx) && Self::linearised(cx)).into()
            }
            "firstPageID" => Self::trailer_id(cx, true).into(),
            "lastID" => {
                let first = cx.flavour.part != 1 && Self::newest_is_not_last(cx) && Self::linearised(cx);
                Self::trailer_id(cx, first).into()
            }
            "isOptionalContentPresent" => cx.catalog().is_some_and(|c| c.get("OCProperties").is_some()).into(),
            "Marked" => marks().and_then(|m| m.get("Marked")).and_then(|m| m.bool()).into(),
            "MarkInfo" => marks().map(|_| "dictionary").into(),
            "NeedsRendering" => match cx.catalog().and_then(|c| c.get("NeedsRendering")) {
                Some(needs) => needs.bool().into(),
                None => false.into(),
            },
            "Requirements" => Self::requirements(cx).into(),
            "containsEmbeddedFiles" => {
                let names = cx.catalog().and_then(|c| c.get("Names")).filter(Cos::is_dict);
                names.is_some_and(|n| n.has("EmbeddedFiles")).into()
            }
            "containsPieceInfo" => cx.catalog().is_some_and(|c| c.has("PieceInfo")).into(),
            "containsInfo" => has(cx.trailer(), "Info").into(),
            _ => return None,
        })
    }

    fn links(&self, cx: &Cx<'a>) -> Vec<Link<'a>> {
        let mut out = Self::embedded_files(cx);
        out.push(Rc::new(XRef));
        out.push(Rc::new(Trailer));
        out.extend(cx.doc.objects().map(|(num, ..)| Rc::new(Indirect(num)) as Link<'a>));
        out.extend(cx.catalog().map(|catalog| doc::document(cx, catalog)));
        out
    }
}

impl Root {
    /// Whether a section other than the newest is nearest the end of the file, as in a linearised one.
    fn newest_is_not_last(cx: &Cx<'_>) -> bool {
        let mut at = cx.doc.sections().iter().map(|s| s.at);
        at.next().is_some_and(|newest| at.any(|other| other > newest))
    }
}

struct XRef;

impl<'a> Node<'a> for XRef {
    fn kind(&self) -> &'static str {
        "CosXRef"
    }

    fn prop(&self, name: &str, cx: &Cx<'a>) -> Option<Val> {
        Some(match name {
            // The reader refuses a table whose subsection headers are written any other way.
            "subsectionHeaderSpaceSeparated" => true.into(),
            "xrefEOLMarkersComplyPDFA" => cx.doc.sections().iter().all(|s| s.single_eol).into(),
            _ => return None,
        })
    }
}

struct Trailer;

impl<'a> Node<'a> for Trailer {
    fn kind(&self) -> &'static str {
        "CosTrailer"
    }

    fn prop(&self, name: &str, cx: &Cx<'a>) -> Option<Val> {
        Some(match name {
            // The reader refuses an encrypted file.
            "isEncrypted" => false.into(),
            "size" => size(cx.trailer()).into(),
            _ => return None,
        })
    }

    fn links(&self, cx: &Cx<'a>) -> Vec<Link<'a>> {
        let mut out = entries(cx, cx.trailer());
        let info = Cos::entry(cx.doc, cx.trailer(), "Info").filter(Cos::is_dict);
        out.extend(info.map(|info| xmp::info(cx, info)));
        out
    }
}

/// An indirect object.
struct Indirect(u32);

impl<'a> Node<'a> for Indirect {
    fn kind(&self) -> &'static str {
        "CosIndirect"
    }

    fn id(&self) -> Option<String> {
        Some(self.0.to_string())
    }

    fn prop(&self, name: &str, cx: &Cx<'a>) -> Option<Val> {
        (name == "spacingCompliesPDFA").then(|| cx.doc.object_spacing(self.0).into())
    }

    fn links(&self, cx: &Cx<'a>) -> Vec<Link<'a>> {
        let object = cx.doc.object(self.0);
        object
            .and_then(|object| {
                value(Cos {
                    doc: cx.doc,
                    num: Some(self.0),
                    object,
                })
            })
            .into_iter()
            .collect()
    }
}

/// The node for a value as it is written, a reference as the object it names. Null and booleans have no rules.
pub(crate) fn written<'a>(cx: &Cx<'a>, object: &'a Object) -> Option<Link<'a>> {
    match object.value {
        Value::Reference(num, _) => cx.doc.object(num).map(|_| Rc::new(Indirect(num)) as Link<'a>),
        _ => value(Cos {
            doc: cx.doc,
            num: None,
            object,
        }),
    }
}

/// The node for a value, by its type.
pub(crate) fn value(value: Cos<'_>) -> Option<Link<'_>> {
    Some(match &value.object.value {
        Value::Null | Value::Bool(_) | Value::Reference(..) => return None,
        Value::Integer(_) => Rc::new(Number("CosInteger", value.object.number().unwrap_or_default())),
        Value::Real(r) => Rc::new(Number("CosReal", *r)),
        Value::Name(name) => Rc::new(Name::new("CosName", name)),
        Value::String(bytes, form) => Rc::new(Text::new("CosString", bytes, *form)),
        Value::Array(_) => Rc::new(Tree {
            kind: "CosArray",
            value,
        }),
        Value::Dict(_) if value.is_stream() => Rc::new(Tree {
            kind: "CosStream",
            value,
        }),
        Value::Dict(_) if value.name_at("Type").as_deref() == Some("Filespec") => Rc::new(Tree {
            kind: "CosFileSpecification",
            value,
        }),
        Value::Dict(_) => Rc::new(Tree { kind: "CosDict", value }),
    })
}

struct Number(&'static str, f64);

pub(crate) fn number<'a>(kind: &'static str, value: f64) -> Link<'a> {
    Rc::new(Number(kind, value))
}

impl<'a> Node<'a> for Number {
    fn kind(&self) -> &'static str {
        self.0
    }

    fn prop(&self, name: &str, _cx: &Cx<'a>) -> Option<Val> {
        matches!(name, "intValue" | "realValue").then(|| self.1.into())
    }
}

/// A name, or one of the types that extend it.
pub(crate) struct Name {
    kind: &'static str,
    bytes: Vec<u8>,
    /// A filter's parameters, as `CosFilter` describes them.
    parameters: Option<String>,
}

impl Name {
    pub(crate) fn new(kind: &'static str, bytes: &[u8]) -> Self {
        Self {
            kind,
            bytes: bytes.to_vec(),
            parameters: None,
        }
    }
}

impl<'a> Node<'a> for Name {
    fn kind(&self) -> &'static str {
        self.kind
    }

    fn prop(&self, name: &str, _cx: &Cx<'a>) -> Option<Val> {
        Some(match name {
            "internalRepresentation" => latin1(&self.bytes).into(),
            "isValidUtf8" => std::str::from_utf8(&self.bytes).is_ok().into(),
            "decodeParms" => self.parameters.clone().into(),
            _ => return None,
        })
    }
}

/// A string, or one of the types that extend it.
pub(crate) struct Text {
    kind: &'static str,
    bytes: Vec<u8>,
    /// How many digits a hexadecimal string was written with.
    digits: Option<usize>,
    /// Whether those digits were all there was.
    clean: bool,
}

impl Text {
    pub(crate) fn new(kind: &'static str, bytes: &[u8], form: Form) -> Self {
        let (digits, clean) = match form {
            Form::Hex { odd, bad } => (Some((bytes.len() * 2).saturating_sub(usize::from(odd))), !bad),
            Form::Literal => (None, true),
        };
        Self {
            kind,
            bytes: bytes.to_vec(),
            digits,
            clean,
        }
    }
}

impl<'a> Node<'a> for Text {
    fn kind(&self) -> &'static str {
        self.kind
    }

    fn prop(&self, name: &str, _cx: &Cx<'a>) -> Option<Val> {
        let private = |c: char| matches!(u32::from(c), 0xE000..=0xF8FF | 0xF_0000..=0xF_FFFD | 0x10_0000..=0x10_FFFD);
        Some(match name {
            "value" => String::from_utf8_lossy(&self.bytes).into_owned().into(),
            "unicodeValue" => decode(&self.bytes).into(),
            "isHex" => self.digits.is_some().into(),
            "containsOnlyHex" => self.clean.into(),
            "hexCount" => self.digits.unwrap_or(0).into(),
            "containsPUA" => decode(&self.bytes).contains(private).into(),
            _ => return None,
        })
    }
}

/// How many entries veraPDF counts in a dictionary: a null written in one is no entry.
fn size(dict: &Dict) -> usize {
    dict.entries().iter().filter(|(_, v)| v.value != Value::Null).count()
}

/// A dictionary's keys, then its values.
fn entries<'a>(cx: &Cx<'a>, dict: &'a Dict) -> Vec<Link<'a>> {
    let there = || dict.entries().iter().filter(|(_, v)| v.value != Value::Null);
    let keys = there().map(|(key, _)| Rc::new(Name::new("CosName", key)) as Link<'a>);
    keys.chain(there().filter_map(|(_, v)| written(cx, v))).collect()
}

/// An array, a dictionary or a stream, or one of the types that extend them.
pub(crate) struct Tree<'a> {
    pub(crate) kind: &'static str,
    pub(crate) value: Cos<'a>,
}

impl<'a> Tree<'a> {
    /// The names under `key`: one, or an array of them, as `/Filter` may be; `None` for anything else.
    fn names(&self, key: &str) -> Option<Vec<String>> {
        let found = self.value.get(key)?;
        if found.object.array().is_some() {
            return Some(found.items().iter().filter_map(Cos::name).collect());
        }
        found.name().map(|n| vec![n])
    }

    /// The metadata of a dictionary other than the catalog.
    fn metadata(&self, cx: &Cx<'a>) -> Option<Link<'a>> {
        let metadata = self.value.get("Metadata").filter(doc::is_metadata)?;
        (self.value.name_at("Type").as_deref() != Some("Catalog")).then(|| doc::metadata(cx, metadata, false))
    }

    /// The filters, each with its parameters as veraPDF pairs them: the parameters of the first alone are looked at,
    /// and once there are any, a second filter is not (A-Q1).
    fn filters(&self) -> Vec<Link<'a>> {
        let names = self.names("Filter").unwrap_or_default();
        let dict = self.value.object.dict();
        let written = dict
            .and_then(|d| d.get(b"DecodeParms"))
            .filter(|p| p.value != Value::Null);
        let several = names.len() > 1;
        let written = match written.map(|p| (p, &p.value)) {
            Some((_, Value::Array(items))) => items.first(),
            Some((p, Value::Reference(..))) if several => self
                .value
                .get("DecodeParms")
                .and_then(|p| p.object.array())
                .and_then(|a| a.first())
                .or(Some(p)),
            other => other.map(|(p, _)| p),
        };
        let take = if several && written.is_some() { 1 } else { names.len() };
        let parameters = written.and_then(Object::dict);
        let nodes = names.iter().take(take).map(|name| {
            let parameters = match (name.as_str(), parameters) {
                ("Crypt", None) => Some("Identity".to_owned()),
                ("Crypt", Some(p)) => p.get(b"Name").and_then(Object::name).map(latin1),
                (_, None) => Some("Default".to_owned()),
                (_, Some(_)) => Some("Custom".to_owned()),
            };
            let bytes = name.chars().filter_map(|c| u8::try_from(c).ok()).collect();
            Rc::new(Name {
                kind: "CosFilter",
                bytes,
                parameters,
            }) as Link<'a>
        });
        nodes.collect()
    }
}

impl<'a> Node<'a> for Tree<'a> {
    fn kind(&self) -> &'static str {
        self.kind
    }

    fn prop(&self, name: &str, cx: &Cx<'a>) -> Option<Val> {
        let value = &self.value;
        let there = |key: &str| Val::from(value.get(key).map(|_| "present"));
        let spacing = || value.num.and_then(|num| cx.doc.stream_spacing(num));
        let string = |key: &str| {
            Val::from(
                value
                    .get(key)
                    .filter(|v| v.object.name().is_none())
                    .map(|v| v.text().unwrap_or_default()),
            )
        };
        let side = |at: usize| {
            Val::from(
                value
                    .object
                    .array()
                    .and_then(|a| a.get(at))
                    // veraPDF: a reference is not followed, and counts as 0.
                    .and_then(Object::number),
            )
        };
        Some(match (self.kind, name) {
            ("CosArray" | "CosBBox", "size") => value.object.array().map(<[Object]>::len).into(),
            (_, "size") => value.object.dict().map(size).into(),
            ("CosBBox", "left") => side(0),
            ("CosBBox", "bottom") => side(1),
            ("CosBBox", "right") => side(2),
            ("CosBBox", "top") => side(3),
            ("CosStream", "Length") => value.get("Length").and_then(|l| l.object.number()).into(),
            ("CosStream", "realLength") => spacing().map(|s| s.length).into(),
            ("CosStream", "streamKeywordCRLFCompliant") => spacing().map(|s| s.keyword).into(),
            ("CosStream", "endstreamKeywordEOLCompliant") => spacing().map(|s| s.end).into(),
            ("CosStream", "FFilter") => self.names("FFilter").map(|names| names.join(" ")).into(),
            ("CosStream", "F" | "FDecodeParms") => there(name),
            ("CosFileSpecification", "isAssociatedFile") => value
                .num
                .is_some_and(|num| cx.associated.borrow().contains(&num))
                .into(),
            ("CosFileSpecification", "F" | "UF") => string(name),
            ("CosFileSpecification", "containsEF") => value.has("EF").into(),
            ("CosFileSpecification", "AFRelationship") => value.name_at(name).into(),
            _ => return None,
        })
    }

    fn links(&self, cx: &Cx<'a>) -> Vec<Link<'a>> {
        let Some(dict) = self.value.object.dict() else {
            let items = self.value.object.array().unwrap_or_default();
            return items.iter().filter_map(|o| written(cx, o)).collect();
        };
        let mut out = entries(cx, dict);
        out.extend(self.metadata(cx));
        match self.kind {
            "CosStream" => out.extend(self.filters()),
            "CosFileSpecification" => out.extend(interactive::embedded_files(cx, &self.value)),
            _ => {}
        }
        out
    }
}
