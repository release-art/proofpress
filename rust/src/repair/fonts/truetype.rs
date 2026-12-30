//! Editing TrueType programs: other widths, more glyphs, another `cmap`.

use super::{Edit, Glyph};
use crate::common::sfnt::{table, with_tables};

fn short(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*data.get(at)?, *data.get(at + 1)?]))
}

fn set_short(data: &mut [u8], at: usize, value: u16) {
    let place = data.iter_mut().skip(at);
    place.zip(value.to_be_bytes()).for_each(|(to, byte)| *to = byte);
}

/// `data` with `edits` made, and the glyph each of them is about; `None` for a program that has not the tables for it.
pub(crate) fn edit(data: &[u8], edits: &[Edit]) -> Option<(Vec<u8>, Vec<Glyph>)> {
    let own = |tag: &[u8; 4]| table(data, *tag).map(<[u8]>::to_vec);
    let head = own(b"head")?;
    let mut hhea = own(b"hhea")?;
    let mut maxp = own(b"maxp")?;
    let hmtx = own(b"hmtx")?;
    let em = f64::from(short(&head, 18)?);
    let before = short(&maxp, 4)?;
    let mut count = before;
    let long = usize::from(short(&hhea, 34)?);
    // Every glyph's width and left side bearing; after those with a width of their own come bearings alone.
    let mut metrics: Vec<(u16, u16)> = Vec::new();
    for gid in 0..usize::from(count) {
        let last = long.checked_sub(1)?;
        let width = short(&hmtx, 4 * gid.min(last))?;
        let bearing = if gid < long {
            4 * gid + 2
        } else {
            4 * long + 2 * (gid - long)
        };
        metrics.push((width, short(&hmtx, bearing).unwrap_or(0)));
    }
    let mut glyphs = None;
    let mut out = Vec::new();
    for edit in edits {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a width, kept in range"
        )]
        let width = (edit.width * em / 1000.0).round().clamp(0.0, 65535.0) as u16;
        let source = match edit.source {
            Glyph::Index(gid) => Some(gid).filter(|gid| *gid < count),
            Glyph::Name(_) => return None,
        };
        if !edit.new {
            metrics.get_mut(usize::from(source.unwrap_or(u16::MAX)))?.0 = width;
            out.push(edit.source.clone());
            continue;
        }
        let outlines = match &mut glyphs {
            Some(outlines) => outlines,
            None => glyphs.insert(Outlines::read(
                &own(b"loca")?,
                own(b"glyf")?,
                short(&head, 50)? != 0,
                count,
            )?),
        };
        outlines.copy(source)?;
        let bearing = source.and_then(|gid| metrics.get(usize::from(gid))).map_or(0, |m| m.1);
        metrics.push((width, bearing));
        out.push(Glyph::Index(count));
        count = count.checked_add(1)?;
    }
    set_short(&mut hhea, 34, count);
    let hmtx = metrics
        .iter()
        .flat_map(|(width, bearing)| [width.to_be_bytes(), bearing.to_be_bytes()]);
    let mut tables = vec![
        (*b"hhea", Some(hhea)),
        (*b"hmtx", Some(hmtx.flatten().collect())),
        // The widths on screens of a few sizes.
        (*b"hdmx", None),
        (*b"LTSH", None),
    ];
    if let Some(glyphs) = glyphs {
        set_short(&mut maxp, 4, count);
        let mut head = head;
        set_short(&mut head, 50, 1);
        let places = glyphs.places.iter().map(|place| place.to_be_bytes());
        tables.push((*b"maxp", Some(maxp)));
        tables.push((*b"head", Some(head)));
        tables.push((*b"loca", Some(places.flatten().collect())));
        tables.push((*b"glyf", Some(glyphs.data)));
        // Glyph names, for which the new glyphs would need some: version 3 has none.
        if let Some(mut post) = own(b"post") {
            post.truncate(32);
            post.get_mut(..4)?.copy_from_slice(&[0, 3, 0, 0]);
            tables.push((*b"post", Some(post)));
        }
        if let Some(mut vmtx) = own(b"vmtx") {
            vmtx.resize(vmtx.len() + 2 * usize::from(count - before), 0);
            tables.push((*b"vmtx", Some(vmtx)));
        }
    }
    with_tables(data, tables).map(|data| (data, out))
}

/// The outlines of a program: where each begins, and after the last where that ends.
struct Outlines {
    places: Vec<u32>,
    data: Vec<u8>,
}

impl Outlines {
    fn read(loca: &[u8], data: Vec<u8>, long: bool, count: u16) -> Option<Self> {
        let place = |gid: usize| {
            if long {
                Some(u32::from(short(loca, 4 * gid)?) << 16 | u32::from(short(loca, 4 * gid + 2)?))
            } else {
                Some(u32::from(short(loca, 2 * gid)?) * 2)
            }
        };
        let places: Option<Vec<u32>> = (0..=usize::from(count)).map(place).collect();
        Some(Self { places: places?, data })
    }

    /// Add a copy of glyph `source`, or an empty one.
    fn copy(&mut self, source: Option<u16>) -> Option<()> {
        /// How much of its filling the data may lack at the end.
        const FILLING: usize = 4;
        let place = |at: usize| self.places.get(at).map_or(0, |place| *place as usize);
        let end = Some(place(self.places.len() - 1)).filter(|end| *end <= self.data.len() + FILLING)?;
        self.data.resize(end, 0);
        let outline = match source {
            Some(gid) => {
                let gid = usize::from(gid);
                self.data.get(place(gid)..place(gid + 1))?.to_vec()
            }
            None => Vec::new(),
        };
        self.data.extend(outline);
        self.places.push(u32::try_from(self.data.len()).unwrap_or(u32::MAX));
        Some(())
    }
}

/// `data` with one `cmap` subtable, for a symbolic font, that gives each code, of which there is one entry, its glyph; nothing
/// for data that is no program.
pub(crate) fn with_codes(data: &[u8], codes: &[(u8, u16)]) -> Vec<u8> {
    // Format 4, a segment to each code: its end, its start, and what to add to it for the glyph.
    let mut segments: Vec<(u16, u16)> = codes
        .iter()
        .map(|(code, gid)| (0xF000 | u16::from(*code), gid.wrapping_sub(0xF000 | u16::from(*code))))
        .collect();
    segments.sort_unstable();
    segments.push((0xFFFF, 1));
    let count = u16::try_from(segments.len()).unwrap_or_default();
    let power = segments.len().ilog2();
    let range = 2_u16 << power;
    let mut table = vec![
        count * 2,
        range,
        u16::try_from(power).unwrap_or_default(),
        count * 2 - range,
    ];
    table.extend(segments.iter().map(|s| s.0));
    table.push(0);
    table.extend(segments.iter().map(|s| s.0));
    table.extend(segments.iter().map(|s| s.1));
    table.extend(segments.iter().map(|_| 0));
    // The version and one subtable: Microsoft's, for symbols, 12 bytes in. Then its format, length and language.
    let mut out = vec![
        0,
        1,
        3,
        0,
        0,
        12,
        4,
        u16::try_from(6 + 2 * table.len()).unwrap_or_default(),
        0,
    ];
    out.extend(table);
    let bytes = out.iter().flat_map(|word| word.to_be_bytes()).collect();
    with_tables(data, vec![(*b"cmap", Some(bytes))]).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::super::tests::{edited, lengths};
    use super::*;
    use crate::pdfa::fonts::program::TrueType;

    const TTF: &[u8] = include_bytes!("../../../../tests/fixtures/fonts/proof.ttf");

    fn read(data: &[u8]) -> TrueType {
        TrueType::read(data.to_vec()).unwrap()
    }

    fn edits() -> [Edit; 5] {
        [
            edited(Glyph::Index(2), 700.0, false),
            edited(Glyph::Index(3), 250.0, true),
            edited(Glyph::Index(3), 300.0, true),
            // What is beyond the last glyph shows nothing.
            edited(Glyph::Index(u16::MAX), 10.0, true),
            edited(Glyph::Index(0), 1e9, false),
        ]
    }

    fn outline(data: &[u8], gid: usize) -> Vec<u8> {
        let place = |gid: usize| {
            let loca = table(data, *b"loca").unwrap();
            u32::from_be_bytes(loca[4 * gid..4 * gid + 4].try_into().unwrap()) as usize
        };
        table(data, *b"glyf").unwrap()[place(gid)..place(gid + 1)].to_vec()
    }

    #[test]
    fn widths_and_glyphs_are_what_is_asked_for() {
        let with = with_tables(
            TTF,
            vec![(*b"vmtx", Some(vec![0; 4 + 2 * 95])), (*b"hdmx", Some(vec![0; 4]))],
        )
        .unwrap();
        let (data, glyphs) = edit(&with, &edits()).unwrap();
        assert_eq!(glyphs, [2, 96, 97, 98, 0].map(Glyph::Index));
        let widths = |gids: [u16; 7]| gids.map(|gid| read(&data).glyph_width(gid).round());
        assert_eq!(
            widths([1, 2, 3, 96, 97, 98, 0]),
            [600.0, 700.0, 600.0, 250.0, 300.0, 10.0, 65535.0]
        );
        assert_eq!(read(&data).count, 99);
        assert_eq!(outline(&data, 96), outline(&data, 3));
        assert!(!outline(&data, 3).is_empty() && outline(&data, 98).is_empty());
        assert_eq!(table(&data, *b"vmtx").unwrap().len(), 4 + 2 * 98);
        assert_eq!(table(&data, *b"hdmx"), None);
        // Once more, now that places are written long.
        let (again, _) = edit(&data, &[edited(Glyph::Index(96), 1.0, true)]).unwrap();
        assert_eq!(outline(&again, 99), outline(&data, 3));
        // Widths alone leave the outlines as they are.
        let (data, _) = edit(TTF, &edits()[..1]).unwrap();
        assert_eq!(table(&data, *b"glyf"), table(TTF, *b"glyf"));
    }

    #[test]
    fn codes_lead_to_their_glyphs() {
        let data = with_codes(TTF, &[(66, 7), (65, 9), (0, 1)]);
        let program = read(&data);
        assert_eq!(
            [65, 66, 0, 67].map(|code| program.by_code(code)),
            [Some(9), Some(7), Some(1), None]
        );
        assert_eq!(program.cmaps(), 1);
    }

    /// A program cut short anywhere, or with any table of it so, is refused or edited, and nothing worse.
    #[test]
    fn a_damaged_program_is_refused() {
        assert!(edit(TTF, &[edited(Glyph::Name(b"A".to_vec()), 1.0, true)]).is_none());
        assert!(edit(TTF, &[edited(Glyph::Index(96), 1.0, false)]).is_none());
        // With places written long, and short.
        let long = edit(TTF, &edits()).unwrap().0;
        let tags = [b"head", b"hhea", b"maxp", b"hmtx", b"loca", b"glyf", b"post"];
        for (program, tag) in [TTF, &long].into_iter().flat_map(|p| tags.map(|tag| (p, tag))) {
            let own = table(program, *tag).unwrap();
            let cut = |end: usize| {
                let short = with_tables(program, vec![(*tag, own.get(..end).map(<[u8]>::to_vec))]);
                short.and_then(|data| edit(&data, &edits())).is_some()
            };
            assert!(!cut(1), "{tag:?}");
            lengths(own.len()).for_each(|end| {
                cut(end);
            });
            // Without the table there is nothing to edit; glyph names nobody misses.
            assert_eq!(cut(usize::MAX), tag == b"post");
        }
        // What is cut off with the last tables may be what nobody misses.
        let edited = lengths(TTF.len()).filter(|end| edit(&TTF[..*end], &edits()).is_some());
        assert!(edited.min().unwrap() > TTF.len() / 2);
        let mut none = table(TTF, *b"hhea").unwrap().to_vec();
        set_short(&mut none, 34, 0);
        let none = with_tables(TTF, vec![(*b"hhea", Some(none))]).unwrap();
        assert!(edit(&none, &edits()).is_none());
        // A glyph that ends before it begins.
        let mut places = table(TTF, *b"loca").unwrap().to_vec();
        set_short(&mut places, 2 * 4, 0);
        let back = with_tables(TTF, vec![(*b"loca", Some(places))]).unwrap();
        assert!(edit(&back, &edits()[1..2]).is_none());
        // As many glyphs as there can be.
        let mut most = table(TTF, *b"maxp").unwrap().to_vec();
        set_short(&mut most, 4, u16::MAX);
        let loca = vec![0; 2 * 65536];
        let full = with_tables(TTF, vec![(*b"maxp", Some(most)), (*b"loca", Some(loca))]).unwrap();
        assert!(edit(&full, &edits()[..1]).is_some());
        assert!(edit(&full, &edits()).is_none());
    }
}
