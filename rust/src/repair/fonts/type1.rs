//! Editing Type 1 programs: other widths, more glyphs.

use super::{Edit, Glyph, fresh};
use crate::pdfa::fonts::program::Type1;

/// A Type 1 program and the lengths of its three parts.
pub(crate) type Parts = (Vec<u8>, [usize; 3]);

/// `data` with `edits` made, and the glyph each of them is about; `None` for a program that cannot be read so far.
pub(crate) fn edit(data: &[u8], edits: &[Edit]) -> Option<(Parts, Vec<Glyph>)> {
    let font = Type1::read(data).filter(|font| !font.plain)?;
    let of = |name: &[u8]| font.glyphs.iter().rfind(|g| g.name == name);
    let mut names: Vec<Vec<u8>> = font.glyphs.iter().map(|g| g.name.clone()).collect();
    // What goes in place of what, in the order of the places.
    let mut parts: Vec<(usize, usize, Vec<u8>)> = Vec::new();
    let mut more = Vec::new();
    let mut out = Vec::new();
    for edit in edits {
        let Glyph::Name(source) = &edit.source else {
            return None;
        };
        let glyph = of(source).or_else(|| of(b".notdef"))?;
        let program = crypt(font.private.get(glyph.program.clone()).unwrap_or_default(), 4330, true);
        let program = with_width(&program, font.skip, (edit.width / font.scale).round())?;
        let program = crypt(&program, 4330, false);
        if edit.new {
            // As the glyph it is a copy of is written, with other names, lengths and programs.
            let name = fresh(source, |name| names.iter().any(|n| n == name));
            let (length, end) = (&glyph.length, &glyph.program);
            let next = font
                .glyphs
                .iter()
                .map(|g| g.start)
                .filter(|start| *start > end.end)
                .min();
            let after = next.map_or(&b" ND\n"[..], |next| {
                font.private.get(end.end..next).unwrap_or_default()
            });
            more.extend([b"/", name.as_slice(), b" ", program.len().to_string().as_bytes()].concat());
            more.extend(font.private.get(length.end..end.start).unwrap_or_default());
            more.extend(&program);
            more.extend(after);
            names.push(name.clone());
            out.push(Glyph::Name(name));
        } else {
            parts.push((
                glyph.length.start,
                glyph.length.end,
                program.len().to_string().into_bytes(),
            ));
            parts.push((glyph.program.start, glyph.program.end, program));
            out.push(Glyph::Name(source.clone()));
        }
    }
    let first = font.glyphs.first().map_or(0, |glyph| glyph.start);
    parts.push((first, first, more));
    parts.push((font.count.start, font.count.end, names.len().to_string().into_bytes()));
    parts.sort_by_key(|part| part.0);
    let mut private = vec![0; 4];
    let mut done = 0;
    for (start, end, part) in parts {
        private.extend(font.private.get(done..start).unwrap_or_default());
        private.extend(part);
        done = end;
    }
    private.extend(font.private.get(done..).unwrap_or_default());
    private.push(b'\n');
    let head = [font.head, b"\r"].concat();
    let private = crypt(&private, 55665, false);
    let tail = [[b'0'; 64].as_slice(); 8].join(&b'\n');
    let tail = [tail.as_slice(), b"\ncleartomark\n"].concat();
    let lengths = [head.len(), private.len(), tail.len()];
    Some((([head, private, tail].concat(), lengths), out))
}

/// Encipher `data`, or decipher it, with the bytes at its start that count for nothing.
fn crypt(data: &[u8], mut key: u16, decipher: bool) -> Vec<u8> {
    let step = |byte: &u8| {
        let out = byte ^ key.to_be_bytes()[0];
        let secret = if decipher { *byte } else { out };
        key = u16::from(secret)
            .wrapping_add(key)
            .wrapping_mul(52845)
            .wrapping_add(22719);
        out
    };
    data.iter().map(step).collect()
}

/// A glyph's deciphered `program` with another width: the last operand of its `hsbw`, or of its `sbw` the last but one.
/// `None` when a subroutine has it.
fn with_width(program: &[u8], skip: usize, width: f64) -> Option<Vec<u8>> {
    let mut operands: Vec<std::ops::Range<usize>> = Vec::new();
    let mut at = skip;
    let place = loop {
        let start = at;
        let first = *program.get(at)?;
        at += match first {
            32..=246 => 1,
            247..=254 => 2,
            255 => 5,
            13 => break operands.pop()?,
            12 if program.get(at + 1) == Some(&7) => {
                operands.pop();
                break operands.pop()?;
            }
            // A quotient is one operand.
            12 if program.get(at + 1) == Some(&12) => {
                operands.pop()?;
                operands.last_mut()?.end = at + 2;
                at += 2;
                continue;
            }
            _ => return None,
        };
        operands.push(start..at);
    };
    #[expect(clippy::cast_possible_truncation, reason = "a width, rounded")]
    let width = (width as i32).to_be_bytes();
    let (before, after) = (program.get(..place.start), program.get(place.end..));
    Some([before.unwrap_or_default(), &[255], &width, after.unwrap_or_default()].concat())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::tests::{edited, lengths};
    use super::*;
    use crate::pdfa::fonts::program::{Format, Program};

    const T1: &[u8] = include_bytes!("../../../../tests/fixtures/fonts/proof.t1");

    fn named(name: &str) -> Glyph {
        Glyph::Name(name.as_bytes().to_vec())
    }

    /// The program, its A beginning with a call.
    pub(crate) fn called() -> Vec<u8> {
        let font = Type1::read(T1).unwrap();
        let place = font.glyphs.iter().find(|g| g.name == b"A").unwrap().program.clone();
        let mut program = crypt(&font.private[place.clone()], 4330, true);
        program[font.skip] = 10;
        let mut private = [&[0; 4], font.private.as_slice(), b"\n"].concat();
        private[place.start + 4..place.end + 4].copy_from_slice(&crypt(&program, 4330, false));
        let private = crypt(&private, 55665, false);
        [font.head, b"\r", &private, &[b'0'; 512], b"\ncleartomark"].concat()
    }

    fn edits() -> [Edit; 3] {
        [
            edited(named("A"), 700.0, false),
            edited(named("B"), 250.0, true),
            edited(named("none"), 300.0, true),
        ]
    }

    fn widths(data: &[u8]) -> Vec<(String, f32)> {
        match Program::read(Format::Type1, data.to_vec()) {
            Some(Program::Named(program)) => program.widths.into_iter().collect(),
            _ => Vec::new(),
        }
    }

    #[test]
    fn widths_and_glyphs_are_what_is_asked_for() {
        let ((data, lengths), glyphs) = edit(T1, &edits()).unwrap();
        assert_eq!(glyphs, [named("A"), named("B.1"), named("none")]);
        assert_eq!(lengths.iter().sum::<usize>(), data.len());
        let mut all = widths(&data);
        all.sort_by(|a, b| a.0.cmp(&b.0));
        let expected = [
            (".notdef", 500.0),
            ("A", 700.0),
            ("B", 700.0),
            ("B.1", 250.0),
            ("none", 300.0),
        ];
        assert_eq!(all, expected.map(|(name, width)| (name.to_owned(), width)));
    }

    #[test]
    fn a_damaged_program_is_refused() {
        assert!(edit(T1, &[edited(Glyph::Index(1), 1.0, true)]).is_none());
        assert_eq!(widths(b"none"), []);
        let called = called();
        assert!(edit(&called, &edits()[1..]).is_some());
        assert!(edit(&called, &edits()).is_none());
        // One without the glyph for codes that have none.
        let font = Type1::read(T1).unwrap();
        let at = font.private.windows(8).position(|w| w == b"/.notdef").unwrap();
        let mut private = [&[0; 4], font.private.as_slice(), b"\n"].concat();
        private[at + 5] = b'_';
        let bare = [
            font.head,
            b"\r",
            &crypt(&private, 55665, false),
            &[b'0'; 512],
            b"\ncleartomark",
        ]
        .concat();
        assert!(edit(&bare, &edits()[..2]).is_some());
        assert!(edit(&bare, &edits()).is_none());
        for end in lengths(T1.len()) {
            let _ = edit(&T1[..end], &edits());
        }
    }

    #[test]
    fn a_width_is_found_in_a_glyphs_program() {
        let made = |program: &[u8]| with_width(program, 0, 5.0);
        // `hsbw`, `sbw` and a quotient.
        assert_eq!(made(&[139, 140, 13, 14]).unwrap(), [139, 255, 0, 0, 0, 5, 13, 14]);
        assert_eq!(
            made(&[139, 139, 247, 0, 139, 12, 7]).unwrap(),
            [139, 139, 255, 0, 0, 0, 5, 139, 12, 7]
        );
        let quotient = [139, 255, 0, 0, 4, 0, 141, 12, 12, 13];
        assert_eq!(made(&quotient).unwrap(), [139, 255, 0, 0, 0, 5, 13]);
        for wrong in [
            &[][..],
            &[13],
            &[12, 7],
            &[139, 12, 7],
            &[12, 12],
            &[139, 12, 12],
            &[10],
        ] {
            assert_eq!(made(wrong), None, "{wrong:?}");
        }
    }
}
