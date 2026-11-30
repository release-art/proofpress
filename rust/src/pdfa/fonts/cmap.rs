//! `CMaps`: how text splits into codes, and what CID or Unicode text a code stands for.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use hayro_cmap::{BfString, CMapName};

use crate::pdfa::cos::latin1;
use crate::syntax::lexer::{self, Kind, Reason, hex_bytes};

/// Codespace ranges kept of one `CMap`. Ranges that overlap an earlier one are dropped anyway.
const SPACES: usize = 256;

/// Ranges of codes, none overlapping another: painting over a range replaces it.
pub(crate) struct Spans<T>(BTreeMap<i64, (i64, T)>);

impl<T> Default for Spans<T> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<T: Clone> Spans<T> {
    pub(crate) fn paint(&mut self, start: i64, end: i64, value: T) {
        if start > end {
            return;
        }
        // The ranges that reach into this one: the last to start before it, and all that start in it.
        let before = self.0.range(..start).next_back().map(|(at, _)| *at);
        let inside = self.0.range(start..=end).map(|(at, _)| *at);
        let reached: Vec<i64> = before.into_iter().chain(inside).collect();
        let reached: Vec<_> = reached.iter().filter_map(|at| self.0.remove_entry(at)).collect();
        for (at, (last, old)) in reached {
            if at < start {
                self.0.insert(at, (last.min(start - 1), old.clone()));
            }
            if last > end {
                self.0.insert(end + 1, (last, old));
            }
        }
        self.0.insert(start, (end, value));
    }

    pub(crate) fn at(&self, code: i64) -> Option<&T> {
        let (_, (end, value)) = self.0.range(..=code).next_back()?;
        (code <= *end).then_some(value)
    }
}

/// A codespace range, byte by byte.
#[derive(Clone)]
struct Space(Vec<(u8, u8)>);

impl Space {
    /// The range between two codes; an empty one, which no code is in, if they do not make a range.
    fn new(begin: &[u8], end: &[u8]) -> Self {
        let bytes: Vec<(u8, u8)> = begin.iter().copied().zip(end.iter().copied()).collect();
        let fits = begin.len() == end.len() && bytes.iter().all(|(low, high)| low <= high);
        Self(if fits { bytes } else { Vec::new() })
    }

    fn overlaps(&self, other: &Self) -> bool {
        self.0.iter().zip(&other.0).all(|(a, b)| a.0 <= b.1 && b.0 <= a.1)
    }

    /// Whether it has every byte of `code` in its place.
    fn starts(&self, code: &[u8]) -> bool {
        code.len() <= self.0.len() && code.iter().zip(&self.0).all(|(b, (low, high))| low <= b && b <= high)
    }
}

/// The text a run of codes stands for: the first code's, counted up.
#[derive(Clone)]
struct Run {
    start: i64,
    text: Rc<[u8]>,
}

impl Run {
    fn text(&self, code: i64) -> String {
        // veraPDF: a 64-bit number, to which the bytes before the last eight are added once more from its end.
        let places = self.text.iter().rev().zip((0..).step_by(8));
        let first = places.fold(0_i64, |n, (b, place)| n.wrapping_add(i64::from(*b).wrapping_shl(place)));
        let value = first.wrapping_add(code - self.start);
        let fill = if value < 0 { 0xFF } else { 0 };
        let mut bytes = vec![fill; self.text.len().saturating_sub(8)];
        bytes.extend(value.to_be_bytes().iter().skip(8_usize.saturating_sub(self.text.len())));
        if bytes.windows(2).any(|w| w == [0xFF, 0xFE] || w == [0xFE, 0xFF]) {
            return "\u{FFFE}".to_owned();
        }
        match (bytes.first(), bytes.last()) {
            // veraPDF: behind a zero byte, only the last byte counts.
            (Some(0), Some(last)) => char::from(*last).to_string(),
            _ => utf16(&bytes),
        }
    }
}

/// UTF-16BE; what is not is U+FFFD.
fn utf16(bytes: &[u8]) -> String {
    let units = bytes.chunks(2).map(|c| match c {
        [a, b] => u16::from_be_bytes([*a, *b]),
        _ => 0xFFFD,
    });
    char::decode_utf16(units).map(|c| c.unwrap_or('\u{FFFD}')).collect()
}

#[derive(Default)]
pub(crate) struct CMap {
    spaces: Vec<Space>,
    /// The length of the shortest codespace range of its own.
    shortest: Option<usize>,
    /// What is added to a code of the range to make its CID.
    cids: Spans<i32>,
    notdef: Spans<i32>,
    chars: HashMap<i32, String>,
    runs: Spans<Run>,
    /// The ones it builds on with `usecmap`.
    used: Vec<Rc<CMap>>,
    /// The one its `/UseCMap` names.
    base: Option<Rc<CMap>>,
    /// One of the predefined ones.
    bundled: Option<hayro_cmap::CMap>,
    pub(crate) mode: i32,
    max: i32,
}

impl CMap {
    /// The predefined `CMap` `name`.
    pub(crate) fn predefined(name: &str) -> Option<Self> {
        let bytes = name.as_bytes();
        let data = hayro_cmap::load_embedded(CMapName::from_bytes(bytes))?;
        let spaces = codespaces(name).iter().map(|(begin, end)| {
            let bytes = |code: u32| {
                let length = if *end > 0xFFFF {
                    4
                } else if *end > 0xFF {
                    2
                } else {
                    1
                };
                code.to_be_bytes().into_iter().skip(4 - length).collect::<Vec<u8>>()
            };
            Space::new(&bytes(*begin), &bytes(*end))
        });
        Some(Self {
            spaces: spaces.collect(),
            bundled: hayro_cmap::CMap::parse(data, hayro_cmap::load_embedded),
            ..Self::default()
        })
    }

    /// An embedded `CMap`; `predefined` finds those it builds on. One that is broken is empty.
    // ponytail: only its lists, `usecmap` and `/WMode` are read; veraPDF runs the PostScript around them, and empties
    // the CMap when that fails
    pub(crate) fn read(data: &[u8], predefined: &dyn Fn(&str) -> Option<Rc<CMap>>) -> Self {
        let mut reader = Reader {
            data,
            at: 0,
            broken: false,
            map: Self::default(),
            notdef: Vec::new(),
            runs: Vec::new(),
        };
        if reader.all(predefined).is_none() || reader.broken {
            return Self::default();
        }
        let Reader {
            mut map, notdef, runs, ..
        } = reader;
        // The first of these to have a code wins, and painting lets the last.
        for (start, end, cid) in notdef.into_iter().rev() {
            map.notdef.paint(start, end, cid);
        }
        for (end, run) in runs.into_iter().rev() {
            map.runs.paint(run.start, end, run);
        }
        map
    }

    /// Have it build on the one its `/UseCMap` names.
    pub(crate) fn build_on(&mut self, base: Option<Rc<CMap>>) {
        self.spaces
            .extend(base.iter().flat_map(|map| map.spaces.iter().cloned()));
        self.base = base;
    }

    /// Those it builds on, `usecmap` before `/UseCMap`.
    fn below(&self) -> impl Iterator<Item = &Rc<CMap>> {
        self.used.iter().chain(&self.base)
    }

    fn own_cid(&self, code: i32) -> Option<i32> {
        if let Some(add) = self.cids.at(code.into()) {
            return Some(code.wrapping_add(*add));
        }
        let bundled = self.bundled.as_ref().and_then(|map| {
            let cid = (1..=4).find_map(|length| map.lookup_cid_code(code.cast_unsigned(), length))?;
            i32::try_from(cid).ok()
        });
        bundled.or_else(|| self.below().find_map(|map| map.own_cid(code)))
    }

    fn own_notdef(&self, code: i32) -> Option<i32> {
        self.notdef
            .at(code.into())
            .copied()
            .or_else(|| self.below().find_map(|map| map.own_notdef(code)))
    }

    /// The CID of `code`, if it has one.
    pub(crate) fn cid(&self, code: i32) -> Option<i32> {
        self.own_cid(code).or_else(|| self.own_notdef(code))
    }

    /// The largest CID its ranges give.
    pub(crate) fn max_cid(&self) -> i32 {
        self.below().map(|map| map.max_cid()).fold(self.max, i32::max)
    }

    /// The text a predefined `CMap` has for `code`.
    fn bundled(&self, code: i32) -> Option<String> {
        Some(match self.bundled.as_ref()?.lookup_bf_string(code.cast_unsigned())? {
            BfString::Char(c) => c.to_string(),
            BfString::String(s) => s,
        })
    }

    /// The text of `code` where it is listed by itself: all that `usecmap` takes from another.
    fn single(&self, code: i32) -> Option<String> {
        let below = |map: &Rc<CMap>| map.single(code);
        self.base
            .as_ref()
            .and_then(below)
            .or_else(|| self.chars.get(&code).cloned())
            .or_else(|| self.used.iter().rev().find_map(below))
            .or_else(|| {
                self.bundled(code)
                    .filter(|_| !self.bundled.iter().any(|map| ranged(map, code)))
            })
    }

    /// The Unicode text of `code`.
    pub(crate) fn unicode(&self, code: i32) -> Option<String> {
        self.single(code)
            .or_else(|| self.runs.at(code.into()).map(|run| run.text(code.into())))
            .or_else(|| self.bundled(code))
            .or_else(|| self.base.as_ref().and_then(|map| map.unicode(code)))
    }

    /// The codes of `text`. Bytes no codespace range has are code 0.
    pub(crate) fn codes(&self, text: &[u8]) -> Vec<i32> {
        let mut out = Vec::new();
        let mut rest = text;
        while !rest.is_empty() {
            let (code, length) = self.code(rest);
            out.push(code);
            rest = rest.get(length..).unwrap_or_default();
        }
        out
    }

    /// The first code of `text` and how many bytes it takes.
    fn code(&self, text: &[u8]) -> (i32, usize) {
        let mut shortest = self.shortest;
        // veraPDF reads on past the end of the text, where every byte is FF.
        let mut bytes = [0xFF; 5];
        bytes.iter_mut().zip(text).for_each(|(byte, read)| *byte = *read);
        for length in 1..=5 {
            let read = bytes.get(..length).unwrap_or_default();
            // An empty range hides those after it.
            let starting = self
                .spaces
                .iter()
                .take_while(|s| !s.0.is_empty())
                .filter(|s| s.starts(read));
            if self.spaces.iter().any(|s| s.0.len() == length && s.starts(read)) {
                return (number(read), length);
            }
            let next = starting.map(|s| s.0.len()).min();
            if next.is_none() && !self.spaces.is_empty() {
                return (0, shortest.unwrap_or(usize::MAX).max(length));
            }
            shortest = next;
        }
        (0, 5)
    }
}

/// Whether a predefined `CMap` has the text of `code` from a range. Adobe's files have one wherever the next code of the
/// same 256 stands for the next character, and nowhere else.
fn ranged(map: &hayro_cmap::CMap, code: i32) -> bool {
    let character = |code: i32| match map.lookup_bf_string(code.cast_unsigned())? {
        BfString::Char(c) => Some(u32::from(c)),
        BfString::String(_) => None,
    };
    let follow = |first: i32| {
        let pair = character(first).zip(character(first + 1));
        first & 0xFF != 0xFF && pair.is_some_and(|(a, b)| a + 1 == b)
    };
    follow(code) || code > 0 && follow(code - 1)
}

/// The 32-bit number big-endian bytes make.
fn number(bytes: &[u8]) -> i32 {
    bytes.iter().fold(0_i32, |n, b| n << 8 | i32::from(*b))
}

/// An embedded `CMap` being read.
struct Reader<'a> {
    data: &'a [u8],
    at: usize,
    /// Whether a `>` stood alone, where veraPDF gives up.
    broken: bool,
    map: CMap,
    notdef: Vec<(i64, i64, i32)>,
    runs: Vec<(i64, Run)>,
}

impl<'a> Reader<'a> {
    fn next(&mut self) -> Option<Kind<'a>> {
        match lexer::next(self.data, self.at, false) {
            Ok(token) => {
                let token = token?;
                self.at = token.end;
                Some(token.kind)
            }
            Err(damage) if self.data.get(damage.at) == Some(&b')') => {
                self.at = damage.at + 1;
                Some(Kind::BraceClose)
            }
            Err(damage) => {
                self.broken |= damage.reason == Reason::UnexpectedDelimiter;
                self.at = self.data.len();
                None
            }
        }
    }

    fn hex(&mut self) -> Option<Vec<u8>> {
        match self.next()? {
            Kind::Hex(raw) => Some(hex_bytes(raw)),
            _ => None,
        }
    }

    #[expect(clippy::cast_possible_truncation, reason = "veraPDF's own truncation")]
    fn integer(&mut self) -> Option<i32> {
        match self.next()? {
            Kind::Integer(n) => Some(n as i32),
            _ => None,
        }
    }

    fn text(&mut self) -> Option<String> {
        match self.next()? {
            Kind::Name(raw) => Some(latin1(raw)),
            Kind::Hex(raw) => Some(match hex_bytes(raw).as_slice() {
                [one] => char::from(*one).to_string(),
                [0xFF, 0xFE] => "\u{FFFE}".to_owned(),
                bytes => utf16(bytes),
            }),
            _ => None,
        }
    }

    /// Read it all, or nothing when a list has something in it that does not belong there.
    fn all(&mut self, predefined: &dyn Fn(&str) -> Option<Rc<CMap>>) -> Option<()> {
        // The last name, and the last name and integer: what `usecmap` and `def` take.
        let mut name = String::new();
        let mut value = None;
        let mut used: Vec<String> = Vec::new();
        while let Some(token) = self.next() {
            match token {
                Kind::Name(raw) => name = latin1(raw),
                Kind::Integer(n) => match self.next() {
                    Some(Kind::Keyword(word)) if word.starts_with(b"begin") => {
                        self.list(n, word.get(5..).unwrap_or_default())?;
                    }
                    Some(Kind::Keyword(b"def")) if name == "WMode" => value = Some(n),
                    Some(Kind::Name(raw)) => name = latin1(raw),
                    _ => {}
                },
                Kind::Keyword(b"usecmap") if !used.contains(&name) => {
                    if let Some(map) = predefined(&name) {
                        self.map.spaces.extend(map.spaces.iter().cloned());
                        self.map.used.push(map);
                        used.push(name.clone());
                    }
                }
                _ => {}
            }
        }
        self.map.mode = value.and_then(|n| i32::try_from(n).ok()).unwrap_or(0);
        Some(())
    }

    /// The list of `count` entries that `begin` and `kind` open, and the word that ends it.
    fn list(&mut self, count: i64, kind: &[u8]) -> Option<()> {
        for _ in 0..count {
            match kind {
                b"codespacerange" => {
                    let (begin, end) = (self.hex()?, self.hex()?);
                    let space = Space::new(&begin, &end);
                    let map = &mut self.map;
                    if map.spaces.len() < SPACES && !map.spaces.iter().any(|s| s.overlaps(&space)) {
                        map.spaces.push(space);
                        map.shortest = Some(map.shortest.map_or(begin.len(), |s| s.min(begin.len())));
                    }
                }
                b"cidrange" => {
                    let (start, end) = (number(&self.hex()?), number(&self.hex()?));
                    let cid = self.integer()?;
                    self.cids(start, end, cid);
                }
                b"cidchar" => {
                    let code = number(&self.hex()?);
                    let cid = self.integer()?;
                    self.cids(code, code, cid);
                }
                b"notdefrange" => {
                    let (start, end) = (number(&self.hex()?), number(&self.hex()?));
                    let cid = self.integer()?;
                    self.notdef.push((start.into(), end.into(), cid));
                }
                b"notdefchar" => {
                    let code = number(&self.hex()?).into();
                    let cid = self.integer()?;
                    self.notdef.push((code, code, cid));
                }
                b"bfchar" => {
                    let code = number(&self.hex()?);
                    let text = self.text()?;
                    self.map.chars.insert(code, text);
                }
                b"bfrange" => self.unicodes()?,
                _ => return Some(()),
            }
        }
        self.next();
        Some(())
    }

    fn cids(&mut self, start: i32, end: i32, cid: i32) {
        let add = cid.wrapping_sub(start);
        self.map.cids.paint(start.into(), end.into(), add);
        self.map.max = self.map.max.max(add.wrapping_add(end));
    }

    /// One line of a `bfrange` list.
    fn unicodes(&mut self) -> Option<()> {
        let start = number(&self.hex()?);
        // Only the last byte of the end counts: the others are the start's.
        let end = (start & !0xFF) | (number(&self.hex()?) & 0xFF);
        match self.next()? {
            Kind::ArrayOpen => {
                for code in start..=end {
                    let text = self.text()?;
                    self.map.chars.insert(code, text);
                }
                self.next();
            }
            Kind::Hex(raw) => {
                let text = hex_bytes(raw);
                // An empty text is no text.
                if !text.is_empty() {
                    self.runs.push((
                        end.into(),
                        Run {
                            start: start.into(),
                            text: text.into(),
                        },
                    ));
                }
            }
            _ => {}
        }
        Some(())
    }
}

/// The codespace ranges of a predefined `CMap`, as Adobe's files state them. A vertical one has its horizontal one's.
fn codespaces(name: &str) -> &'static [(u32, u32)] {
    const ONE: (u32, u32) = (0, 0x80);
    let stem = name
        .strip_suffix("-H")
        .or_else(|| name.strip_suffix("-V"))
        .unwrap_or(name);
    let stem = stem.strip_suffix("-HW").unwrap_or(stem);
    match stem {
        "83pv-RKSJ" | "90pv-RKSJ" => &[ONE, (0x8140, 0x9FFC), (0xA0, 0xDF), (0xE040, 0xFCFC), (0xFD, 0xFF)],
        "90ms-RKSJ" | "90msp-RKSJ" | "Add-RKSJ" | "Ext-RKSJ" => {
            &[ONE, (0x8140, 0x9FFC), (0xA0, 0xDF), (0xE040, 0xFCFC)]
        }
        "B5pc" => &[ONE, (0xA140, 0xFCFE), (0xFD, 0xFF)],
        "CNS-EUC" => &[
            ONE,
            (0x8EA1_A1A1, 0x8EA1_FEFE),
            (0x8EA2_A1A1, 0x8EA2_FEFE),
            (0x8EA3_A1A1, 0x8EA3_FEFE),
            (0xA1A1, 0xFEFE),
        ],
        "ETen-B5" | "ETenms-B5" => &[ONE, (0xA140, 0xFEFE)],
        "EUC" => &[ONE, (0x8EA0, 0x8EDF), (0xA1A1, 0xFEFE)],
        "GB-EUC" | "KSC-EUC" => &[ONE, (0xA1A1, 0xFEFE)],
        "H" | "V" => &[(0x2121, 0x7E7E)],
        "GBK-EUC" | "GBKp-EUC" => &[ONE, (0x8140, 0xFEFE)],
        "GBK2K" => &[(0, 0x7F), (0x8130_8130, 0xFE39_FE39), (0x8140, 0xFEFE)],
        "GBpc-EUC" => &[ONE, (0xA1A1, 0xFCFE), (0xFD, 0xFF)],
        "HKscs-B5" => &[ONE, (0x8740, 0xFEFE)],
        "KSCms-UHC" => &[ONE, (0x8141, 0xFEFE)],
        "KSCpc-EUC" => &[(0, 0x84), (0xA141, 0xFDFE), (0xFE, 0xFF)],
        _ if stem.ends_with("-UTF16") => &[(0, 0xD7FF), (0xD800_DC00, 0xDBFF_DFFF), (0xE000, 0xFFFF)],
        _ if stem.starts_with("Uni") => &[(0, 0xD7FF), (0xE000, 0xFFFF)],
        // Identity, and those from CIDs to Unicode.
        _ => &[(0, 0xFFFF)],
    }
}

/// The ordering and supplement of the character collection a predefined `CMap` is for, in PDF/A `part`; its registry
/// is Adobe. `None` when it is not one of the `CMaps` that part names.
pub(crate) fn collection(name: &str, part: u8) -> Option<(&'static str, i64)> {
    let stem = match name {
        "H" | "V" => name,
        // There are none of these.
        "83pv-RKSJ-V" | "90pv-RKSJ-V" | "KSCpc-EUC-V" => return None,
        _ => name.strip_suffix("-H").or_else(|| name.strip_suffix("-V"))?,
    };
    // The supplement in parts 2 and 3; part 1 has the same, except that it lacks the UTF-16 ones.
    let (ordering, supplement) = match stem {
        "Identity" => ("Identity", 0),
        "GB-EUC" | "GBpc-EUC" => ("GB1", 0),
        "GBK-EUC" | "GBKp-EUC" => ("GB1", 2),
        "GBK2K" | "UniGB-UCS2" | "UniGB-UTF16" => ("GB1", 4),
        "B5pc" | "ETen-B5" | "ETenms-B5" | "CNS-EUC" => ("CNS1", 0),
        "HKscs-B5" | "UniCNS-UCS2" => ("CNS1", 3),
        "UniCNS-UTF16" => ("CNS1", 4),
        "83pv-RKSJ" | "90pv-RKSJ" | "Add-RKSJ" | "EUC" | "H" | "V" => ("Japan1", 1),
        "90ms-RKSJ" | "90msp-RKSJ" | "Ext-RKSJ" => ("Japan1", 2),
        "UniJIS-UCS2" | "UniJIS-UCS2-HW" => ("Japan1", 4),
        "UniJIS-UTF16" => ("Japan1", 5),
        "KSC-EUC" | "KSCpc-EUC" => ("Korea1", 0),
        "KSCms-UHC" | "KSCms-UHC-HW" | "UniKS-UCS2" => ("Korea1", 1),
        "UniKS-UTF16" => ("Korea1", 2),
        _ => return None,
    };
    match (part, ordering) {
        (1, _) if stem.ends_with("-UTF16") => None,
        (4, "GB1") => Some(("GB1", 5)),
        (4, "CNS1") => Some(("CNS1", 7)),
        (4, "Japan1") => Some(("Japan1", 7)),
        (4, "Korea1") => Some(("KR", 9)),
        _ => Some((ordering, supplement)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known(name: &str) -> Option<Rc<CMap>> {
        CMap::predefined(name).map(Rc::new)
    }

    /// A `CMap` with two-byte codes and `lists`.
    fn cmap(lists: &str) -> CMap {
        CMap::read(
            format!("1 begincodespacerange <0000> <FFFF> endcodespacerange {lists}").as_bytes(),
            &known,
        )
    }

    #[test]
    fn painting_over_a_range_replaces_it() {
        let mut spans = Spans::default();
        spans.paint(1, 9, 'a');
        spans.paint(4, 5, 'b');
        spans.paint(3, 2, 'c');
        let read: String = (0..=10).map(|n| spans.at(n).copied().unwrap_or('-')).collect();
        assert_eq!(read, "-aaabbaaaa-");
        spans.paint(0, 4, 'd');
        let read: String = (0..=10).map(|n| spans.at(n).copied().unwrap_or('-')).collect();
        assert_eq!(read, "dddddbaaaa-");
    }

    /// Lists, a code, and the text and CID it has.
    pub(super) const MAPPED: [(&str, i32, Option<&str>, Option<i32>); 37] = [
        ("1 beginbfchar <0001> <0041> endbfchar", 1, Some("A"), None),
        ("1 beginbfchar <0001> <0041> endbfchar", 2, None, None),
        ("1 beginbfchar <0001> <41> endbfchar", 1, Some("A"), None),
        ("1 beginbfchar <0001> /A#42 endbfchar", 1, Some("A#42"), None),
        ("1 beginbfchar <0001> <FFFE> endbfchar", 1, Some("\u{FFFE}"), None),
        ("1 beginbfchar <0001> <D83DDE00> endbfchar", 1, Some("\u{1F600}"), None),
        ("1 beginbfchar <0001> <D83D> endbfchar", 1, Some("\u{FFFD}"), None),
        ("1 beginbfchar <0001> <00410042> endbfchar", 1, Some("AB"), None),
        (
            "2 beginbfchar <0001> <0041> <0001> <0042> endbfchar",
            1,
            Some("B"),
            None,
        ),
        ("1 beginbfchar <0001> 5 endbfchar", 1, None, None),
        ("1 beginbfchar /A <0041> endbfchar", 1, None, None),
        (
            "1 beginbfchar <0001> <204142> endbfchar",
            1,
            Some("\u{2041}\u{FFFD}"),
            None,
        ),
        // What is not a hexadecimal digit is passed over, and so is a bracket out of place.
        ("1 beginbfchar <00x01> <00.41> endbfchar", 1, Some("A"), None),
        (") 1 beginbfchar <0001> <0041> endbfchar", 1, Some("A"), None),
        // But not a `>` that closes nothing: veraPDF stops there, with nothing.
        ("1 beginbfchar <0001> <0041> endbfchar /A> def", 1, None, None),
        ("1 beginbfchar <0001> <0041> endbfchar (unfinished", 1, Some("A"), None),
        (
            "1 beginbfrange <0001> <0003> <2041> endbfrange",
            3,
            Some("\u{2043}"),
            None,
        ),
        ("1 beginbfrange <0001> <0003> <0041> endbfrange", 3, Some("C"), None),
        (
            "1 beginbfrange <0001> <0003> <D83DDE00> endbfrange",
            2,
            Some("\u{1F601}"),
            None,
        ),
        (
            "1 beginbfrange <0001> <0003> <20412041204120412041> endbfrange",
            1,
            Some("\u{82}"),
            None,
        ),
        (
            "1 beginbfrange <0001> <0003> <0041FFFFFFFFFFFFFF00> endbfrange",
            2,
            Some("\u{FFFF}\u{FFFF}\u{FFFF}\u{FFFF}\u{FF42}"),
            None,
        ),
        (
            "1 beginbfrange <0001> <0003> <FFFD> endbfrange",
            2,
            Some("\u{FFFE}"),
            None,
        ),
        ("1 beginbfrange <0001> <0003> <> endbfrange", 1, None, None),
        ("1 beginbfrange <0001> <0003> 7 endbfrange", 1, None, None),
        (
            "1 beginbfrange <0001> <0002> [<2041> <2050>] endbfrange",
            2,
            Some("\u{2050}"),
            None,
        ),
        ("1 beginbfrange <0001> <0002> [<2041>] endbfrange", 1, None, None),
        // Only the last byte of the end counts, and the first of two ranges.
        (
            "1 beginbfrange <0101> <0203> <2041> endbfrange",
            0x103,
            Some("\u{2043}"),
            None,
        ),
        ("1 beginbfrange <0101> <0203> <2041> endbfrange", 0x201, None, None),
        (
            "2 beginbfrange <0001> <0003> <2041> <0002> <0004> <3041> endbfrange",
            2,
            Some("\u{2042}"),
            None,
        ),
        ("1 begincidrange <0010> <0020> 5 endcidrange", 0x11, None, Some(6)),
        ("1 begincidchar <0010> 5 endcidchar", 0x10, None, Some(5)),
        ("2 begincidchar <0010> 5 <0010> 6 endcidchar", 0x10, None, Some(6)),
        ("1 begincidchar <0010> /A endcidchar", 0x10, None, None),
        ("1 beginnotdefrange <0010> <0020> 5 endnotdefrange", 0x11, None, Some(5)),
        (
            "2 beginnotdefchar <0010> 5 <0010> 6 endnotdefchar 1 begincidchar <0011> 7 endcidchar",
            0x10,
            None,
            Some(5),
        ),
        (
            "/Identity-H usecmap /Identity-H usecmap /Made-Up usecmap",
            7,
            None,
            Some(7),
        ),
        ("9 beginother <0010> endother 3 /CIDCount 7 8", 1, None, None),
    ];

    #[test]
    fn codes_have_texts_and_cids() {
        for (lists, code, text, cid) in MAPPED {
            let map = cmap(lists);
            assert_eq!((map.unicode(code).as_deref(), map.cid(code)), (text, cid), "{lists}");
        }
    }

    #[test]
    fn usecmap_takes_no_text_from_a_range() {
        // Codes 1 to 95 are a range, 96 stands by itself, and 8207 has a text of two characters.
        let whole = known("Adobe-Korea1-UCS2").unwrap();
        let used = cmap("/Adobe-Korea1-UCS2 usecmap");
        let mut based = cmap("");
        based.build_on(Some(whole.clone()));
        for (code, single) in [(1, false), (95, false), (96, true), (8207, true), (0, true)] {
            let text = whole.unicode(code);
            assert_eq!(based.unicode(code), text);
            assert_eq!(used.unicode(code), text.filter(|_| single), "{code}");
        }
    }

    #[test]
    fn the_largest_cid_and_the_writing_mode() {
        let mut map = cmap("1 begincidrange <0010> <0020> 5 endcidrange /WMode 1 def");
        assert_eq!((map.max_cid(), map.mode), (21, 1));
        let mut base = cmap("1 begincidchar <0001> 99 endcidchar 1 beginnotdefchar <0002> 3 endnotdefchar");
        base.build_on(None);
        map.build_on(Some(Rc::new(base)));
        assert_eq!(
            (map.max_cid(), map.cid(1), map.cid(2), map.cid(3)),
            (99, Some(99), Some(3), None)
        );
        let mut map = cmap("1 beginbfchar <0001> <0041> endbfchar");
        map.build_on(Some(Rc::new(cmap("1 beginbfchar <0001> <0042> endbfchar"))));
        assert_eq!(map.unicode(1).as_deref(), Some("B"), "the base goes first");
    }

    /// Codespace ranges, a text, and its codes.
    pub(super) const SPLIT: [(&str, &[u8], &[i32]); 11] = [
        ("<00> <7F> <8000> <FFFF>", b"\x01\x80\x02\x7F", &[1, 0x8002, 0x7F]),
        ("<0000> <FFFF>", b"\x01\x02\x03", &[0x102, 0x3FF]),
        // Bytes that no range has take the length of the shortest one.
        ("<0000> <7FFF>", b"\x80\x01\x00\x02", &[0, 2]),
        ("<8140> <9FFC>", b"\x81\x01\x81\x41", &[0, 0x8141]),
        (
            "<00> <7F> <814000> <9FFC00>",
            b"\x80\x01\x81\x41\x00",
            &[0, 1, 0x0081_4100],
        ),
        // Ranges that overlap an earlier one, and one that is none.
        ("<00> <7F> <4000> <FFFF>", b"\x41\x81", &[0x41, 0]),
        ("<00> <7F> <90> <80> <A0> <AF>", b"\x41\xA1", &[0x41, 0xA1]),
        ("<90> <80> <A0> <AF>", b"\x41\xA1", &[0, 0]),
        ("<0000000000> <FFFFFFFFFF>", b"\x01\x02\x03\x04\x05", &[0x0203_0405]),
        ("<000000000000> <FFFFFFFFFFFF>", b"\x01\x02\x03\x04\x05\x06", &[0, 0]),
        ("", b"\x01\x02\x03\x04\x05\x06", &[0, 0]),
    ];

    #[test]
    fn texts_split_into_codes() {
        for (ranges, text, codes) in SPLIT {
            let count = ranges.split(' ').count() / 2;
            let list = format!("{count} begincodespacerange {ranges} endcodespacerange");
            assert_eq!(CMap::read(list.as_bytes(), &known).codes(text), codes, "{ranges}");
        }
    }

    #[test]
    fn a_broken_cmap_does_no_harm() {
        let whole = MAPPED.map(|(lists, ..)| lists);
        for lists in whole
            .into_iter()
            .chain(["1 begincodespacerange <00> <7F> endcodespacerange"])
        {
            for end in 0..lists.len() {
                CMap::read(lists.get(..end).unwrap().as_bytes(), &known).cid(1);
            }
        }
        let ranges: Vec<String> = (0..=SPACES).map(|n| format!("<{n:04X}> <{n:04X}>")).collect();
        let ranges = ranges.join(" ");
        let many = format!("{} begincodespacerange {ranges} endcodespacerange", SPACES + 1);
        assert_eq!(CMap::read(many.as_bytes(), &known).spaces.len(), SPACES);
    }

    #[test]
    fn predefined_cmaps() {
        // A code in each, and its CID.
        for (name, text, cid) in [
            ("Identity-H", b"\x01\x02".as_slice(), 0x102),
            ("83pv-RKSJ-H", b"\x81\x40", 633),
            ("90ms-RKSJ-V", b"\x81\x40", 633),
            ("B5pc-H", b"\xA1\x40", 99),
            ("CNS-EUC-H", b"\x8E\xA1\xA1\xA1", 99),
            ("ETen-B5-H", b"\xA1\x40", 99),
            ("EUC-H", b"\xA1\xA1", 633),
            ("GB-EUC-H", b"\xA1\xA1", 96),
            ("H", b"\x21\x21", 633),
            ("GBK-EUC-H", b"\xA1\xA1", 96),
            ("GBK2K-H", b"\xA1\xA1", 96),
            ("GBpc-EUC-H", b"\xA1\xA1", 96),
            ("HKscs-B5-H", b"\xA1\x40", 99),
            ("KSCms-UHC-HW-H", b"\xA1\xA1", 101),
            ("KSCpc-EUC-H", b"\xA1\xA1", 101),
            ("UniJIS-UTF16-H", b"\x30\x00", 633),
            ("UniJIS-UCS2-H", b"\x30\x00", 633),
        ] {
            let map = known(name).unwrap();
            let codes = map.codes(text);
            assert_eq!(codes.len(), 1, "{name}");
            assert_eq!(map.cid(codes.first().copied().unwrap()), Some(cid), "{name}");
        }
        assert!(known("Made-Up").is_none());
        assert_eq!(known("H").unwrap().cid(0), None);
        let texts = known("Adobe-Japan1-UCS2").unwrap();
        assert!(
            (0..9000)
                .filter_map(|cid| texts.unicode(cid))
                .any(|text| text.chars().count() > 1)
        );
        assert_eq!(texts.unicode(34).as_deref(), Some("A"));
    }

    #[test]
    fn the_character_collections_of_predefined_cmaps() {
        for (name, part, expected) in [
            ("Identity-V", 1, Some(("Identity", 0))),
            ("GBpc-EUC-H", 2, Some(("GB1", 0))),
            ("GBK-EUC-H", 2, Some(("GB1", 2))),
            ("UniGB-UTF16-H", 2, Some(("GB1", 4))),
            ("UniGB-UTF16-H", 1, None),
            ("UniGB-UTF16-H", 4, Some(("GB1", 5))),
            ("B5pc-V", 2, Some(("CNS1", 0))),
            ("HKscs-B5-H", 2, Some(("CNS1", 3))),
            ("UniCNS-UTF16-H", 2, Some(("CNS1", 4))),
            ("UniCNS-UTF16-H", 4, Some(("CNS1", 7))),
            ("V", 2, Some(("Japan1", 1))),
            ("90ms-RKSJ-H", 2, Some(("Japan1", 2))),
            ("UniJIS-UCS2-HW-V", 2, Some(("Japan1", 4))),
            ("UniJIS-UTF16-H", 2, Some(("Japan1", 5))),
            ("EUC-H", 4, Some(("Japan1", 7))),
            ("KSC-EUC-H", 2, Some(("Korea1", 0))),
            ("UniKS-UCS2-H", 2, Some(("Korea1", 1))),
            ("UniKS-UTF16-H", 2, Some(("Korea1", 2))),
            ("KSC-EUC-H", 4, Some(("KR", 9))),
            ("KSCpc-EUC-V", 2, None),
            ("Made-Up-H", 2, None),
            ("Made-Up", 2, None),
        ] {
            assert_eq!(collection(name, part), expected, "{name} in part {part}");
        }
    }
}
