//! Editing CFF programs: other widths, more glyphs.
//!
//! What changes size goes to the end of the program, and the dictionaries say where. What it replaces is filled with
//! zeros, which compress to nothing.

use std::collections::HashMap;
use std::ops::Range;

use read_fonts::ps::Sid;
use read_fonts::ps::cff::CffFontRef;
use read_fonts::ps::cff::index::Index;
use read_fonts::types::GlyphId;

use super::{Edit, Glyph, fresh};
use crate::pdfa::fonts::program::{cff_scale, sids};

/// Operators of the DICTs whose operand is a place in the program.
const CHARSET: u16 = 15;
const ENCODING: u16 = 16;
const CHAR_STRINGS: u16 = 17;
const PRIVATE: u16 = 18;
const CID_COUNT: u16 = 0x0C22;
const FD_ARRAY: u16 = 0x0C24;
const FD_SELECT: u16 = 0x0C25;

/// How many strings every program has.
const STRINGS: usize = 391;

/// `data` with `edits` made, and the glyph each of them is about; `None` for a program that cannot be read so far.
/// A new glyph of a CID-keyed program gets the CID its edit asks for.
pub(crate) fn edit(data: &[u8], edits: &[Edit]) -> Option<(Vec<u8>, Vec<Glyph>)> {
    let font = CffFontRef::new_cff(data, 0, None).ok()?;
    let from = |at: usize| data.get(at..).unwrap_or_default();
    let start = usize::from(data.get(2).copied().unwrap_or_default());
    let names_end = start + index_size(from(start));
    let top_end = names_end + index_size(from(names_end));
    let strings_end = top_end + index_size(from(top_end));
    let top = Index::new(from(names_end), false).ok().and_then(|index| index.get(0))?;
    let mut entries = dict(top)?;
    if !entries.iter().any(|e| e.op == CHARSET) {
        // The one it has without saying so.
        entries.push(Entry {
            op: CHARSET,
            place: 0..0,
            numbers: vec![0],
        });
    }
    let place = |op: u16| entries.iter().rev().find(|e| e.op == op)?.numbers.first().copied();

    let mut glyphs = Glyphs::read(&font)?;
    let count = glyphs.programs.len();
    let made: Option<Vec<Glyph>> = edits.iter().map(|edit| glyphs.edit(&font, data, edit)).collect();
    let made = made?;

    // Every place in the DICTs is written in five bytes, so their sizes do not depend on what they say.
    let added = glyphs.programs.len() > count;
    let strings = if added && !font.is_cid() {
        index(&glyphs.strings)
    } else {
        data.get(top_end..strings_end).unwrap_or_default().to_vec()
    };
    let size = index(&[rewrite(top, &entries, &HashMap::new())]).len();
    let begin = names_end + size + strings.len();
    let moved = |place: i64| {
        let place = usize::try_from(place)
            .ok()
            .filter(|p| *p >= strings_end && *p <= data.len())?;
        Some(number(place - strings_end + begin))
    };
    let mut rest = from(strings_end).to_vec();
    let mut ends = Vec::new();
    let mut now = HashMap::new();
    let mut add = |bytes: Vec<u8>, rest: &[u8]| {
        let place = begin + rest.len() + ends.len();
        ends.extend(bytes);
        vec![number(place)]
    };
    let old = usize::try_from(place(CHAR_STRINGS).unwrap_or_default()).unwrap_or_default();
    let programs = rest.iter_mut().skip(old.checked_sub(strings_end).unwrap_or(data.len()));
    programs.take(index_size(from(old))).for_each(|byte| *byte = 0);
    now.insert(CHAR_STRINGS, add(index(&glyphs.programs), &rest));
    if added {
        let mut charset = vec![0];
        charset.extend(glyphs.ids.iter().skip(1).flat_map(|id| id.to_be_bytes()));
        now.insert(CHARSET, add(charset, &rest));
    } else if let Some(place) = place(CHARSET).filter(|p| *p > 2) {
        now.insert(CHARSET, vec![moved(place)?]);
    }
    if let Some(place) = place(ENCODING).filter(|p| *p > 1) {
        now.insert(ENCODING, vec![moved(place)?]);
    }
    let private = |entries: &[Entry]| -> Option<Option<Vec<i64>>> {
        let Some(entry) = entries.iter().rev().find(|e| e.op == PRIVATE) else {
            return Some(None);
        };
        let [size, place] = entry.numbers.as_slice() else {
            return None;
        };
        Some(Some(vec![*size, moved(*place)?]))
    };
    if let Some(private) = private(&entries)? {
        now.insert(PRIVATE, private);
    }
    if font.is_cid() {
        // The parts of a program are numbered in a byte.
        let parts = glyphs.parts.iter().map(|part| u8::try_from(*part).unwrap_or_default());
        now.insert(FD_SELECT, add([0].into_iter().chain(parts).collect(), &rest));
        let fonts = usize::try_from(place(FD_ARRAY).unwrap_or_default()).unwrap_or_default();
        let fonts = Index::new(from(fonts), false).ok()?;
        let mut dicts = Vec::new();
        for own in all(&fonts) {
            let entries = dict(own)?;
            let private = private(&entries)?.map(|p| (PRIVATE, p));
            dicts.push(rewrite(own, &entries, &private.into_iter().collect()));
        }
        now.insert(FD_ARRAY, add(index(&dicts), &rest));
        let most = i64::from(glyphs.ids.iter().max().copied().unwrap_or_default()) + 1;
        if place(CID_COUNT).is_some_and(|count| count < most) {
            now.insert(CID_COUNT, vec![most]);
        }
    }
    let top = index(&[rewrite(top, &entries, &now)]);
    if top.len() != size {
        return None;
    }
    let names = data.get(..names_end).unwrap_or_default();
    Some(([names, &top, &strings, &rest, &ends].concat(), made))
}

/// The names of a program's glyphs; none for a CID-keyed one.
pub(crate) fn names(data: &[u8]) -> Vec<Vec<u8>> {
    let font = CffFontRef::new_cff(data, 0, None).ok();
    let glyphs = font.and_then(|font| Glyphs::read(&font));
    glyphs.map_or_default(|glyphs| glyphs.names)
}

/// A place in a program, none of which is as long as a number can say.
fn number(place: usize) -> i64 {
    i64::try_from(place).unwrap_or(i64::MAX)
}

/// The glyphs of a program, as lists to add to.
struct Glyphs {
    /// Their names, but for a CID-keyed program.
    names: Vec<Vec<u8>>,
    /// Which strings their names are, or their CIDs.
    ids: Vec<u16>,
    programs: Vec<Vec<u8>>,
    /// Which font of a CID-keyed program each is in.
    parts: Vec<u16>,
    /// The strings the program adds to those every one has.
    strings: Vec<Vec<u8>>,
}

impl Glyphs {
    fn read(font: &CffFontRef<'_>) -> Option<Self> {
        let count = font.num_glyphs();
        let ids: Vec<u16> = sids(&font.charset()?).into_iter().take(count as usize).collect();
        let known = |sid: &u16| font.string(Sid::new(*sid)).unwrap_or_default().to_vec();
        let parts = (0..count).map(|gid| font.subfont_index(GlyphId::new(gid)).unwrap_or(0));
        Some(Self {
            names: if font.is_cid() {
                Vec::new()
            } else {
                ids.iter().map(known).collect()
            },
            ids,
            programs: all(font.charstrings()).map(<[u8]>::to_vec).collect(),
            parts: parts.collect(),
            strings: font.strings().into_iter().flat_map(all).map(<[u8]>::to_vec).collect(),
        })
    }

    /// Make one edit, and say which glyph it is about.
    fn edit(&mut self, font: &CffFontRef<'_>, data: &[u8], edit: &Edit) -> Option<Glyph> {
        let gid = match &edit.source {
            Glyph::Name(name) => self.names.iter().position(|n| n == name),
            Glyph::Index(cid) if font.is_cid() => self.ids.iter().position(|id| id == cid),
            Glyph::Index(gid) => Some(usize::from(*gid)).filter(|gid| *gid < self.programs.len()),
        };
        let gid = gid.unwrap_or(0);
        let index = self.parts.get(gid).copied()?;
        let part = font.subfont(index, &[]).ok()?;
        let width = (edit.width / cff_scale(font, index)).round() - part.nominal_width().to_f64();
        // The part's own subroutines.
        let local = match part.subrs_offset() as usize {
            0 => Index::Empty,
            place => Index::new(data.get(place..).unwrap_or_default(), false).unwrap_or(Index::Empty),
        };
        let program = self.programs.get(gid).cloned().unwrap_or_default();
        let program = with_width(&program, font.global_subrs(), &local, width)?;
        if !edit.new {
            let own = self.programs.iter_mut().skip(gid).take(1);
            own.for_each(|own| own.clone_from(&program));
            return Some(edit.source.clone());
        }
        // Glyphs and strings are numbered in two bytes.
        let id = STRINGS + self.strings.len();
        let last = self.programs.len();
        let [id, last] = [id, last].map(|n| u16::try_from(n).ok().filter(|n| *n < u16::MAX));
        let (id, last) = id.zip(last)?;
        self.programs.push(program);
        self.parts.push(index);
        if font.is_cid() {
            let cid = edit.cid?;
            self.ids.push(cid);
            return Some(Glyph::Index(cid));
        }
        let source = self.names.get(gid).cloned().unwrap_or_default();
        let name = fresh(&source, |name| self.names.iter().any(|n| n == name));
        self.ids.push(id);
        self.strings.push(name.clone());
        self.names.push(name.clone());
        Some(match edit.source {
            Glyph::Name(_) => Glyph::Name(name),
            Glyph::Index(_) => Glyph::Index(last),
        })
    }
}

/// What an INDEX holds.
fn all<'a>(index: &Index<'a>) -> impl Iterator<Item = &'a [u8]> {
    (0..index.count() as usize).map(|i| index.get(i).unwrap_or_default())
}

/// How many bytes the INDEX at the start of `data` takes.
fn index_size(data: &[u8]) -> usize {
    if data.starts_with(&[0, 0]) {
        return 2;
    }
    let index = Index::new(data, false).ok();
    index.and_then(|index| index.size_in_bytes()).unwrap_or_default()
}

/// An INDEX of `items`, of which there are not too many.
fn index(items: &[Vec<u8>]) -> Vec<u8> {
    let mut out = u16::try_from(items.len()).unwrap_or(u16::MAX).to_be_bytes().to_vec();
    if items.is_empty() {
        return out;
    }
    out.push(4);
    let mut place = 1_u32;
    out.extend(place.to_be_bytes());
    for item in items {
        place = place.saturating_add(u32::try_from(item.len()).unwrap_or(u32::MAX));
        out.extend(place.to_be_bytes());
    }
    out.extend(items.concat());
    out
}

/// An operator of a DICT, where it is with its operands, and those that are whole numbers.
struct Entry {
    op: u16,
    place: Range<usize>,
    numbers: Vec<i64>,
}

fn dict(data: &[u8]) -> Option<Vec<Entry>> {
    let mut out = Vec::new();
    let (mut at, mut start) = (0, 0);
    let mut numbers = Vec::new();
    while let Some(first) = data.get(at).copied() {
        at += 1;
        // The number the next bytes are.
        let mut next = |count: usize| {
            let bytes = data.get(at..at + count)?;
            at += count;
            Some(bytes.iter().fold(0_i64, |n, b| n << 8 | i64::from(*b)))
        };
        match first {
            0..=21 => {
                let op = if first == 12 {
                    12 << 8 | u16::try_from(next(1)?).unwrap_or_default()
                } else {
                    first.into()
                };
                out.push(Entry {
                    op,
                    place: start..at,
                    numbers: std::mem::take(&mut numbers),
                });
                start = at;
            }
            28 => numbers.push(signed(next(2)?, 16)),
            29 => numbers.push(signed(next(4)?, 32)),
            30 => while next(1)? & 15 != 15 {},
            32..=246 => numbers.push(i64::from(first) - 139),
            247..=250 => numbers.push((i64::from(first) - 247) * 256 + next(1)? + 108),
            251..=254 => numbers.push((251 - i64::from(first)) * 256 - next(1)? - 108),
            _ => return None,
        }
    }
    Some(out)
}

/// The number whose two's complement in so many `bits` is `number`.
fn signed(number: i64, bits: u32) -> i64 {
    number - (number >> (bits - 1) << bits)
}

/// The DICT `data`, whose `entries` these are, with the operands `now` has, or room for them, where they are places.
fn rewrite(data: &[u8], entries: &[Entry], now: &HashMap<u16, Vec<i64>>) -> Vec<u8> {
    let mut out = Vec::new();
    for entry in entries {
        if !matches!(
            entry.op,
            CHARSET | ENCODING | CHAR_STRINGS | PRIVATE | CID_COUNT | FD_ARRAY | FD_SELECT
        ) {
            out.extend(data.get(entry.place.clone()).unwrap_or_default());
            continue;
        }
        for number in now.get(&entry.op).unwrap_or(&entry.numbers) {
            out.push(29);
            out.extend(i32::try_from(*number).unwrap_or(i32::MAX).to_be_bytes());
        }
        let [high, low] = entry.op.to_be_bytes();
        out.extend(Some(high).filter(|high| *high != 0));
        out.push(low);
    }
    out
}

/// A step of a glyph's program.
enum Step {
    /// A number, when it is whole.
    Number(Option<i64>),
    Operator(u8),
}

/// The step at `at`, and where the next one is.
fn step(program: &[u8], at: usize) -> Option<(Step, usize)> {
    let byte = |i: usize| program.get(at + i).copied().map(i64::from);
    let first = *program.get(at)?;
    let (number, length) = match first {
        28 => (signed(byte(1)? << 8 | byte(2)?, 16), 3),
        32..=246 => (i64::from(first) - 139, 1),
        247..=250 => ((i64::from(first) - 247) * 256 + byte(1)? + 108, 2),
        251..=254 => ((251 - i64::from(first)) * 256 - byte(1)? - 108, 2),
        255 => return Some((Step::Number(None), at + 5)),
        _ => return Some((Step::Operator(first), at + 1)),
    };
    Some((Step::Number(Some(number)), at + length))
}

/// How deep subroutines may call others.
const DEPTH: usize = 10;

/// A glyph's `program` with another `width`, less the nominal one. The width is the number before the operands of the
/// first operator that empties the stack, or there is none.
fn with_width(program: &[u8], global: &Index<'_>, local: &Index<'_>, width: f64) -> Option<Vec<u8>> {
    let called = |number: Option<i64>, index: &Index<'_>| -> Option<Vec<u8>> {
        let place = usize::try_from(number? + i64::from(index.subr_bias())).ok()?;
        Some(index.get(place)?.to_vec())
    };
    // Put in what a call at the very start calls, until a number of the program's own comes first.
    let mut program = program.to_vec();
    for _ in 0..=DEPTH {
        let Some((Step::Number(number), at)) = step(&program, 0) else {
            break;
        };
        let index = match step(&program, at) {
            Some((Step::Operator(10), _)) => local,
            Some((Step::Operator(29), _)) => global,
            _ => break,
        };
        let mut body = called(number, index)?;
        if body.last() == Some(&11) {
            body.pop();
        }
        body.extend(program.get(at + 1..).unwrap_or_default());
        program = body;
    }
    // How many numbers there are before the first operator that takes them all.
    let mut stack: Vec<Option<i64>> = Vec::new();
    let mut callers: Vec<(Vec<u8>, usize)> = Vec::new();
    let (mut current, mut at) = (program.clone(), 0);
    let stated = loop {
        let Some((step, next)) = step(&current, at) else {
            // The end of a subroutine that does not say so.
            (current, at) = callers.pop()?;
            continue;
        };
        at = next;
        match step {
            Step::Number(number) => stack.push(number),
            Step::Operator(op @ (10 | 29)) => {
                let body = called(stack.pop()?, if op == 10 { local } else { global })?;
                if callers.len() > DEPTH {
                    return None;
                }
                callers.push((std::mem::replace(&mut current, body), at));
                at = 0;
            }
            Step::Operator(11) => (current, at) = callers.pop()?,
            Step::Operator(1 | 3 | 18 | 19 | 20 | 23) => break stack.len() % 2 == 1,
            Step::Operator(21) => break stack.len() > 2,
            Step::Operator(4 | 22) => break stack.len() > 1,
            Step::Operator(14) => break matches!(stack.len(), 1 | 5),
            // Arithmetic, or what no program begins with.
            Step::Operator(_) => return None,
        }
    };
    let own = step(&program, 0).filter(|_| stated).map_or(0, |(_, next)| next);
    #[expect(clippy::cast_possible_truncation, reason = "a width, rounded and kept in range")]
    let width = (width.round().clamp(-32768.0, 32767.0) as i16).to_be_bytes();
    Some([&[28], width.as_slice(), program.get(own..).unwrap_or_default()].concat())
}

#[cfg(test)]
mod tests {
    use hayro_font::StandardFont;
    use read_fonts::ps::charstring::CommandSink;
    use read_fonts::types::Fixed;

    use super::super::tests::{edited, lengths};
    use super::*;
    use crate::pdfa::fonts::program::{Format, Program};

    const CFF: &[u8] = include_bytes!("../../../../tests/fixtures/fonts/proof.cff");
    const CID_CFF: &[u8] = include_bytes!("../../../../tests/fixtures/fonts/proof-cid.cff");

    fn named(name: &str) -> Glyph {
        Glyph::Name(name.as_bytes().to_vec())
    }

    /// The width of each glyph, by name or CID.
    fn widths(data: &[u8]) -> Vec<(Glyph, f32)> {
        let font = CffFontRef::new_cff(data, 0, None).unwrap();
        let glyphs = Glyphs::read(&font).unwrap();
        let read = Program::read(Format::Cff, data.to_vec());
        let named = match &read {
            Some(Program::Named(program)) => program.glyphs.clone(),
            _ => Vec::new(),
        };
        let named = glyphs.names.into_iter().map(Glyph::Name).zip(named);
        let keyed = match &read {
            Some(Program::Keyed(program)) => {
                let of = |cid: &u16| (Glyph::Index(*cid), program.width((*cid).into()).unwrap());
                glyphs.ids.iter().map(of).collect()
            }
            _ => Vec::new(),
        };
        named.chain(keyed).collect()
    }

    fn edits() -> [Edit; 4] {
        [
            edited(named("A"), 700.0, false),
            edited(named("A"), 250.0, true),
            edited(named("none"), 0.0, true),
            edited(Glyph::Index(2), 9.0, true),
        ]
    }

    fn keyed() -> [Edit; 2] {
        let new = Edit {
            cid: Some(9),
            ..edited(Glyph::Index(2), 250.0, true)
        };
        [edited(Glyph::Index(5), 1.0, false), new]
    }

    #[test]
    fn widths_and_glyphs_are_what_is_asked_for() {
        let (data, glyphs) = edit(CFF, &edits()).unwrap();
        assert_eq!(glyphs, [named("A"), named("A.1"), named("space"), Glyph::Index(5)]);
        let all = [
            (".notdef", 500.0),
            ("A", 700.0),
            ("B", 700.0),
            ("A.1", 250.0),
            ("space", 0.0),
            ("B.1", 9.0),
        ];
        assert_eq!(widths(&data), all.map(|(name, width)| (named(name), width)));
        let (data, glyphs) = edit(CID_CFF, &keyed()).unwrap();
        assert_eq!(glyphs, [Glyph::Index(5), Glyph::Index(9)]);
        let all = [(0, 500.0), (2, 600.0), (5, 1.0), (9, 250.0)];
        assert_eq!(widths(&data), all.map(|(cid, width)| (Glyph::Index(cid), width)));
        // A new glyph of a program with CIDs has one.
        assert!(edit(CID_CFF, &[edited(Glyph::Index(2), 1.0, true)]).is_none());
    }

    /// What a glyph's program draws, with its hints.
    #[derive(Default)]
    struct Drawn(Vec<(char, Vec<Fixed>)>);

    impl CommandSink for Drawn {
        fn move_to(&mut self, x: Fixed, y: Fixed) {
            self.0.push(('m', vec![x, y]));
        }

        fn line_to(&mut self, x: Fixed, y: Fixed) {
            self.0.push(('l', vec![x, y]));
        }

        fn curve_to(&mut self, ax: Fixed, ay: Fixed, bx: Fixed, by: Fixed, x: Fixed, y: Fixed) {
            self.0.push(('c', vec![ax, ay, bx, by, x, y]));
        }

        fn close(&mut self) {
            self.0.push(('h', Vec::new()));
        }

        fn hstem(&mut self, y: Fixed, dy: Fixed) {
            self.0.push(('y', vec![y, dy]));
        }

        fn vstem(&mut self, x: Fixed, dx: Fixed) {
            self.0.push(('x', vec![x, dx]));
        }
    }

    fn drawn(data: &[u8]) -> Vec<Vec<(char, Vec<Fixed>)>> {
        let font = CffFontRef::new_cff(data, 0, None).unwrap();
        let part = font.subfont(0, &[]).unwrap();
        let draw = |gid| {
            let mut drawn = Drawn::default();
            font.evaluate_charstring(&part, GlyphId::new(gid), &[], &mut drawn)
                .unwrap();
            drawn.0
        };
        (0..font.num_glyphs()).map(draw).collect()
    }

    /// Every glyph of two fonts that have subroutines: only its width changes.
    #[test]
    fn a_glyph_keeps_its_outline() {
        for font in [StandardFont::Helvetica, StandardFont::TimesItalic] {
            let data = font.get_font_data().0.as_ref().as_ref().to_vec();
            let before = widths(&data);
            let all: Vec<Edit> = before
                .iter()
                .map(|(glyph, _)| edited(glyph.clone(), 321.0, false))
                .collect();
            let (after, _) = edit(&data, &all).unwrap();
            assert!(
                widths(&after)
                    .iter()
                    .zip(&before)
                    .all(|(new, old)| new == &(old.0.clone(), 321.0))
            );
            assert_eq!(drawn(&after), drawn(&data));
        }
    }

    /// A program with any byte of it changed, or cut short anywhere, is refused or edited, and nothing worse.
    #[test]
    fn a_damaged_program_is_refused() {
        // The list of names, taken for an encoding.
        let place = CFF.windows(2).position(|w| w == [54 + 139, 15]).unwrap();
        let mut encoded = CFF.to_vec();
        encoded[place + 1] = 16;
        assert!(edit(&encoded, &edits()[3..]).is_some());
        for (whole, edits) in [
            (encoded.as_slice(), &edits()[3..]),
            (CFF, &edits()[..]),
            (CFF, &edits()[..1]),
            (CID_CFF, &keyed()[..]),
            (CID_CFF, &keyed()[..1]),
        ] {
            assert!(lengths(whole.len()).all(|end| edit(&whole[..end], edits).is_none()));
            for at in 0..whole.len() {
                for byte in [
                    0, 1, 2, 3, 4, 5, 10, 11, 12, 14, 18, 21, 22, 28, 29, 30, 31, 127, 139, 247, 251, 255,
                ] {
                    let mut data = whole.to_vec();
                    data[at] = byte;
                    let _ = edit(&data, edits);
                }
            }
        }
    }

    /// The names of a program that does not say so are those of a list every reader has.
    #[test]
    fn a_program_without_a_charset_gets_one() {
        let font = CffFontRef::new_cff(CFF, 0, None).unwrap();
        let mut glyphs = Glyphs::read(&font).unwrap();
        let place = CFF.windows(2).position(|w| w == [54 + 139, 15]).unwrap();
        let mut bare = CFF.to_vec();
        // The charset's operator and operand, as a number that counts for nothing: the operand of the next one, a real.
        bare[place..place + 2].copy_from_slice(&[30, 0x0F]);
        let (data, made) = edit(&bare, &[edited(Glyph::Index(1), 5.0, true)]).unwrap();
        assert_eq!(made, [Glyph::Index(3)]);
        let names = [".notdef", "space", "exclam", "space.1"].map(|name| name.as_bytes().to_vec());
        assert_eq!(
            Glyphs::read(&CffFontRef::new_cff(&data, 0, None).unwrap())
                .unwrap()
                .names,
            names
        );
        // More glyphs than can be numbered.
        glyphs.programs.resize(usize::from(u16::MAX), Vec::new());
        assert_eq!(glyphs.edit(&font, CFF, &edits()[1]), None);
    }

    #[test]
    fn numbers_of_every_size_are_read() {
        let entries = dict(&[
            28, 0xFF, 0xFE, 29, 0xFF, 0xFF, 0xFF, 0xFD, 30, 0x1A, 0x2F, 139, 247, 0, 251, 0, 12, 7, 5,
        ])
        .unwrap();
        assert_eq!(entries[0].numbers, [-2, -3, 0, 108, -108]);
        assert_eq!((entries[0].op, entries[1].op), (0x0C07, 5));
        assert_eq!(entries[1].numbers, [0; 0]);
        for wrong in [&[22][..], &[12], &[28, 0], &[29, 0, 0, 0], &[30, 0x11], &[247], &[251]] {
            assert!(dict(wrong).is_none());
        }
    }

    fn subroutines(all: &[&[u8]]) -> Vec<u8> {
        index(&all.iter().map(|body| body.to_vec()).collect::<Vec<_>>())
    }

    /// The width is the number before the first operator's own operands, wherever a subroutine puts either.
    #[test]
    fn a_width_is_found_through_subroutines() {
        // Subroutine 0 is called with -107: 32.
        let local = subroutines(&[&[149, 11], &[140, 141, 21, 11], &[32, 10, 11], &[141], &[]]);
        let global = subroutines(&[&[150, 11]]);
        let (local, global) = (Index::new(&local, false).unwrap(), Index::new(&global, false).unwrap());
        let made = |program: &[u8]| with_width(program, &global, &local, 5.0);
        let five = [28, 0, 5];
        for (program, rest) in [
            // hmoveto and vmoveto with a width and without, rmoveto, endchar, a stem.
            (&[139, 140, 22][..], &[140, 22][..]),
            (&[140, 4], &[140, 4]),
            (&[139, 140, 141, 21], &[140, 141, 21]),
            (&[140, 141, 21], &[140, 141, 21]),
            (&[139, 14], &[14]),
            (&[14], &[14]),
            (&[139, 140, 141, 1], &[140, 141, 1]),
            (&[255, 0, 1, 0, 0, 14], &[14]),
            // The width out of a local and a global subroutine, and one that has the operator, and one without an end.
            (&[32, 10, 140, 22], &[140, 22]),
            (&[32, 29, 140, 22], &[140, 22]),
            (&[139, 33, 10], &[33, 10]),
            (&[139, 35, 10, 22], &[35, 10, 22]),
            // One that calls another at once.
            (&[34, 10, 14], &[14]),
            // One that does not say where it ends.
            (&[35, 10, 140, 22], &[140, 22]),
        ] {
            assert_eq!(made(program).unwrap(), [&five[..], rest].concat(), "{program:?}");
        }
        for wrong in [
            &[][..],
            &[11],
            &[139],
            &[10],
            &[12, 3],
            &[28],
            &[28, 0],
            &[251],
            &[247],
            &[139, 251],
            // A subroutine that is not there, and its number not whole.
            &[139, 139, 10],
            &[254, 255, 10],
            &[255, 0, 1, 0, 0, 10],
        ] {
            assert_eq!(made(wrong), None, "{wrong:?}");
        }
        let endless = subroutines(&[&[139, 32, 10]]);
        let endless = Index::new(&endless, false).unwrap();
        assert_eq!(with_width(&[139, 32, 10], &endless, &endless, 5.0), None);
        assert_eq!(
            with_width(&[14], &endless, &endless, 1e9).unwrap(),
            [28, 0x7F, 0xFF, 14]
        );
    }
}
