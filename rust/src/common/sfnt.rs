//! The table directory of a TrueType or OpenType font program (the `sfnt` wrapper; Apple's TrueType Reference Manual
//! chapter 6 and ISO/IEC 14496-22 4.5): which tables it has and where, and the number of encoding subtables in its
//! `cmap`; and putting other tables in one.

use std::collections::BTreeMap;

use read_fonts::types::Tag;
use read_fonts::{FileRef, FontRef};

/// The bytes of the table `tag` in the font program `data`, `None` when `data` is not a font program or has no such
/// table, or the table runs past the end.
pub(crate) fn table(data: &[u8], tag: [u8; 4]) -> Option<&[u8]> {
    let font = FontRef::new(data).ok()?;
    font.table_data(Tag::new(&tag)).map(|t| t.as_bytes())
}

/// How many encoding subtables the program's `cmap` table lists (its `numTables`), `None` without a readable `cmap`.
pub(crate) fn cmap_subtables(data: &[u8]) -> Option<u16> {
    let [_, _, high, low, ..] = *table(data, *b"cmap")? else {
        return None;
    };
    Some(u16::from_be_bytes([high, low]))
}

/// `data` whose `cmap` table lists one encoding subtable, the one readers take for a symbolic font (ISO 32000-1,
/// 9.6.6.4): Microsoft's for symbols, else the Macintosh's Roman one.
pub(crate) fn with_one_cmap(data: &[u8]) -> Option<Vec<u8>> {
    let mut cmap = table(data, *b"cmap")?.to_vec();
    let (_, records) = cmap.split_at_checked(4)?;
    let (records, _) = records.as_chunks::<8>();
    let listed = records.iter().take(cmap_subtables(data).map_or(0, usize::from));
    let kept = *listed.min_by_key(|record| match record {
        [0, 3, 0, 0, ..] => 0,
        [0, 1, 0, 0, ..] => 1,
        _ => 2,
    })?;
    let head = [0, 0, 0, 1].into_iter().chain(kept);
    cmap.iter_mut().zip(head).for_each(|(to, byte)| *to = byte);
    with_tables(data, vec![(*b"cmap", Some(cmap))])
}

/// The fonts in `data`: one, or those of a collection (ISO/IEC 14496-22, 4.6.3).
pub(crate) fn fonts(data: &[u8]) -> impl Iterator<Item = FontRef<'_>> {
    FileRef::new(data).into_iter().flat_map(|file| file.fonts()).flatten()
}

/// `data` with the tables `new` in place of its own, or with those that are `None` left out.
pub(crate) fn with_tables(data: &[u8], new: Vec<([u8; 4], Option<Vec<u8>>)>) -> Option<Vec<u8>> {
    alone(&FontRef::new(data).ok()?, new)
}

/// `font` as a file of its own, with the tables `new` as in [`with_tables`].
pub(crate) fn alone(font: &FontRef<'_>, new: Vec<([u8; 4], Option<Vec<u8>>)>) -> Option<Vec<u8>> {
    let sum = |bytes: &[u8]| {
        let words = bytes.chunks(4).map(|word| {
            let mut whole = [0; 4];
            whole.iter_mut().zip(word).for_each(|(to, from)| *to = *from);
            u32::from_be_bytes(whole)
        });
        words.fold(0_u32, u32::wrapping_add)
    };
    let mut tables = BTreeMap::new();
    for record in font.table_directory.table_records() {
        // One that runs past the end is lost to readers too.
        let table = font.table_data(record.tag()).map(|table| table.as_bytes().to_vec());
        tables.extend(Some(record.tag().to_be_bytes()).zip(table));
    }
    for (tag, table) in new {
        match table {
            Some(table) => tables.insert(tag, table),
            None => tables.remove(&tag),
        };
    }
    // The sum of the whole file is told in `head`, as if it were 0 there.
    let head = tables.get_mut(b"head")?;
    head.get_mut(8..12)?.fill(0);
    // There is `head`, and a directory lists tables with a number of two bytes.
    let count = u16::try_from(tables.len()).unwrap_or(u16::MAX);
    let power = count.ilog2();
    let range = 16_u16 << power;
    let mut out = font.table_directory.sfnt_version().to_be_bytes().to_vec();
    for number in [
        count,
        range,
        u16::try_from(power).unwrap_or_default(),
        count.wrapping_mul(16).wrapping_sub(range),
    ] {
        out.extend(number.to_be_bytes());
    }
    let mut at = 12 + 16 * tables.len();
    let mut head_at = 0;
    for (tag, table) in &tables {
        if tag == b"head" {
            head_at = at;
        }
        out.extend(tag);
        out.extend(sum(table).to_be_bytes());
        for number in [at, table.len()].map(|n| u32::try_from(n).unwrap_or(u32::MAX)) {
            out.extend(number.to_be_bytes());
        }
        at += table.len().next_multiple_of(4);
    }
    for table in tables.values() {
        out.extend(table);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    let whole = 0xB1B0_AFBA_u32.wrapping_sub(sum(&out));
    let place = out.iter_mut().skip(head_at + 8);
    place.zip(whole.to_be_bytes()).for_each(|(to, byte)| *to = byte);
    Some(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{cmap_subtables, table, with_one_cmap, with_tables};

    /// A font program holding `tables`, each placed after the directory in order.
    pub(crate) fn program(tables: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let count = u16::try_from(tables.len()).unwrap();
        let mut out = vec![0, 1, 0, 0];
        out.extend_from_slice(&count.to_be_bytes());
        out.extend_from_slice(&[0; 6]);
        let mut offset = 12 + 16 * tables.len();
        let mut body = Vec::new();
        for (tag, data) in tables {
            out.extend_from_slice(*tag);
            out.extend_from_slice(&[0; 4]);
            out.extend_from_slice(&u32::try_from(offset).unwrap().to_be_bytes());
            out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
            body.extend_from_slice(data);
            offset += data.len();
        }
        out.extend(body);
        out
    }

    /// A font program whose `cmap` lists these encodings, each with its place in the list for an offset.
    pub(crate) fn with_cmaps(encodings: &[(u8, u8)]) -> Vec<u8> {
        let mut cmap = vec![0, 0, 0, u8::try_from(encodings.len()).unwrap()];
        for (at, (platform, encoding)) in (1..).zip(encodings) {
            cmap.extend([0, *platform, 0, *encoding, 0, 0, 0, at]);
        }
        program(&[(b"cmap", &cmap), (b"head", &[0; 54])])
    }

    #[test]
    fn the_cmap_that_symbolic_fonts_are_read_by_is_kept() {
        for (all, kept) in [
            (&[(1, 0), (0, 3), (3, 0)][..], [0, 3, 0, 0, 0, 0, 0, 3]),
            (&[(0, 3), (1, 0)], [0, 1, 0, 0, 0, 0, 0, 2]),
            (&[(3, 1), (0, 3)], [0, 3, 0, 1, 0, 0, 0, 1]),
        ] {
            let one = with_one_cmap(&with_cmaps(all)).unwrap();
            let cmap = table(&one, *b"cmap").unwrap();
            assert_eq!((cmap_subtables(&one), &cmap[4..12]), (Some(1), &kept[..]));
        }
        assert_eq!(with_one_cmap(&with_cmaps(&[])), None);
        assert_eq!(with_one_cmap(&program(&[(b"cmap", &[0])])), None);
        assert_eq!(with_one_cmap(&program(&[])), None);
    }

    #[test]
    fn tables_and_the_cmap_count() {
        let font = program(&[(b"head", &[1, 2]), (b"cmap", &[0, 0, 0, 2])]);
        assert_eq!(table(&font, *b"head"), Some(&[1, 2][..]));
        assert_eq!(table(&font, *b"glyf"), None);
        assert_eq!(cmap_subtables(&font), Some(2));
        // No cmap, a cmap too short to count, a table past the end, a directory cut short, not a font at all.
        assert_eq!(cmap_subtables(&program(&[(b"head", &[0])])), None);
        assert_eq!(cmap_subtables(&program(&[(b"cmap", &[0, 0, 1])])), None);
        let mut past = program(&[(b"cmap", &[0, 0, 0, 1])]);
        past.truncate(past.len() - 1);
        assert_eq!(cmap_subtables(&past), None);
        assert_eq!(cmap_subtables(&font[..20]), None);
        assert_eq!(table(b"abc", *b"cmap"), None);
        assert_eq!(table(&[0, 1, 0, 0, 0, 1], *b"cmap"), None);
    }

    #[test]
    fn tables_are_put_in_and_left_out() {
        let font = program(&[(b"cmap", &[7]), (b"glyf", &[1, 2, 3]), (b"head", &[9; 13])]);
        let made = with_tables(&font, vec![(*b"cmap", None), (*b"glyf", Some(vec![5; 6]))]).unwrap();
        assert_eq!(
            (table(&made, *b"cmap"), table(&made, *b"glyf")),
            (None, Some(&[5; 6][..]))
        );
        // The whole sums up to what a font does.
        let words = made.chunks(4).map(|word| u32::from_be_bytes(word.try_into().unwrap()));
        assert_eq!(words.fold(0, u32::wrapping_add), 0xB1B0_AFBA);
        // Without `head` there is nowhere to say so.
        assert_eq!(with_tables(&font, vec![(*b"head", None)]), None);
        assert_eq!(with_tables(&font, vec![(*b"head", Some(vec![0; 9]))]), None);
        assert_eq!(with_tables(b"none", Vec::new()), None);
    }
}
