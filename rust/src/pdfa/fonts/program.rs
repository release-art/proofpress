//! Font programs: which glyphs they have, by name, code or CID, and how wide those are. Widths are for 1000 units an em.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

use read_fonts::FontRead;
use read_fonts::ps::Sid;
use read_fonts::ps::cff::charset::{Charset, CharsetKind, CustomCharset};
use read_fonts::ps::cff::encoding::{CustomEncoding, Encoding};
use read_fonts::ps::cff::index::Index;
use read_fonts::ps::cff::{CffFontRef, dict};
use read_fonts::ps::charstring::NullSink;
use read_fonts::tables::cff::Cff;
use read_fonts::types::{Fixed, GlyphId};

use super::cmap::CMap;
use super::{names, tokens};
use crate::common::encoding::Base;
use crate::common::sfnt;
use crate::pdfa::cos::latin1;
use crate::syntax::lexer::{self, Kind};

/// How a program is read, which its font decides.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Format {
    Type1,
    Cff,
    /// The CFF table of an OpenType program.
    OpenTypeCff,
    TrueType,
}

pub(crate) enum Program {
    Named(Named),
    Keyed(Keyed),
    TrueType(TrueType),
}

impl Program {
    pub(crate) fn read(format: Format, data: Vec<u8>) -> Option<Self> {
        match format {
            Format::Type1 => Named::type1(&data).map(Self::Named),
            Format::Cff => cff(&data),
            Format::OpenTypeCff => cff(sfnt::table(&data, *b"CFF ")?),
            Format::TrueType => TrueType::read(data).map(Self::TrueType),
        }
    }
}

/// A Type 1 program, or a CFF one that is not CID-keyed.
pub(crate) struct Named {
    pub(crate) widths: HashMap<String, f32>,
    /// The glyph its own encoding gives each code: its name, and its width.
    codes: Vec<Option<(String, f32)>>,
    /// A CFF program's widths, by glyph index; none for a Type 1 program.
    pub(crate) glyphs: Vec<f32>,
    /// The width of a glyph whose own program states none.
    default: f32,
}

/// A Type 1 program up to and with `eexec`, and what it enciphers, with the zeros and the `cleartomark` after that.
fn parts(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let at = data.windows(5).position(|w| w == b"eexec")? + 5;
    let head = data.get(..at).unwrap_or_default();
    let enciphered = data.get(at..).unwrap_or_default();
    // veraPDF takes a form feed for white space here too, though the enciphered part may begin with one, and does
    // not know that part in hexadecimal, or in the segments a program has outside PDF.
    let start = enciphered.iter().take_while(|b| b" \t\r\n\x0C".contains(b)).count();
    let enciphered = enciphered.get(start..).unwrap_or_default();
    let end = enciphered.windows(11).position(|w| w == b"cleartomark");
    let enciphered = enciphered.get(..end.map_or(enciphered.len(), |end| end + 11));
    Some((head, enciphered.unwrap_or_default()))
}

impl Named {
    fn type1(data: &[u8]) -> Option<Self> {
        let (head, enciphered) = parts(data)?;
        let private = decipher(enciphered, 55665, 4);
        let scale = first_of_matrix(head).unwrap_or(0.001) * 1000.0;
        #[expect(clippy::cast_possible_truncation, reason = "a width, cut off as veraPDF does")]
        let scaled = |width: f64| (width * scale).trunc() as f32;
        let widths = Private::new(&private).widths()?.into_iter();
        let widths: HashMap<String, f32> = widths.map(|(name, width)| (name, scaled(width))).collect();
        let encoding = type1_encoding(head);
        let code = |code| {
            let name = encoding(code)?;
            let width = widths.get(&name).copied().unwrap_or(-1.0);
            Some((name, width))
        };
        Some(Self {
            codes: (0..=255).map(code).collect(),
            widths,
            glyphs: Vec::new(),
            default: 0.0,
        })
    }

    fn cff(font: &CffFontRef<'_>) -> Option<Self> {
        let charset = font.charset()?;
        let glyphs = cff_widths(font);
        let first = glyphs.first().copied()?;
        let mut widths = HashMap::new();
        let mut names: Vec<String> = Vec::new();
        for (place, sid) in sids(&charset).into_iter().enumerate() {
            let name = latin1(font.string(Sid::new(sid)).unwrap_or_default());
            widths.insert(name.clone(), glyphs.get(place).copied().unwrap_or(first));
            names.push(name);
        }
        let codes = match cff_encoding(font)? {
            Encoding::Predefined(known) => {
                let glyph = |code| {
                    let name = known.name(code);
                    (name.to_owned(), widths.get(name).copied().unwrap_or(first))
                };
                (0..=255).map(|code| Some(glyph(code))).collect()
            }
            Encoding::Custom(own) => custom_codes(&own)
                .into_iter()
                .map(|gid| {
                    let own = names.get(gid).map_or(".notdef", String::as_str);
                    Some((own.to_owned(), glyphs.get(gid).copied().unwrap_or(first)))
                })
                .collect(),
        };
        let default = font
            .subfont(0, &[])
            .ok()
            .and_then(|part| part.default_width())
            .map_or(0.0, Fixed::to_f32);
        Some(Self {
            widths,
            codes,
            glyphs,
            default,
        })
    }

    /// The name and the width of the glyph its own encoding gives `code`; a width of -1 is none.
    pub(crate) fn code(&self, code: i32) -> Option<(&str, f32)> {
        let glyph = self.codes.get(usize::try_from(code).ok()?)?.as_ref();
        glyph.map(|(name, width)| (name.as_str(), *width))
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        // veraPDF: the .notdef of a Type 1 program does not count, that of a CFF one does.
        self.widths.contains_key(name) && (name != ".notdef" || !self.glyphs.is_empty())
    }

    /// The width of the glyph `name`; one a CFF program lacks is as wide as its first.
    pub(crate) fn width(&self, name: &str) -> f32 {
        self.widths
            .get(name)
            .or_else(|| self.glyphs.first())
            .copied()
            .unwrap_or(-1.0)
    }

    /// The width of the glyph with this index, which a CID is in a `CIDFont` whose program is not CID-keyed.
    fn glyph(&self, gid: i32) -> Option<f32> {
        self.glyphs.get(usize::try_from(gid).ok()?).copied()
    }
}

/// What a Type 1 program enciphers (Adobe Type 1 Font Format, 7), less the first `skip` bytes, which count for nothing.
fn decipher(data: &[u8], mut key: u16, skip: usize) -> Vec<u8> {
    let plain = data.iter().map(|byte| {
        let out = byte ^ key.to_be_bytes()[0];
        key = (u16::from(*byte).wrapping_add(key))
            .wrapping_mul(52845)
            .wrapping_add(22719);
        out
    });
    plain.skip(skip).collect()
}

/// The private part of a Type 1 program, read as veraPDF reads it: token by token, whatever they are, for the widths
/// its glyphs state.
struct Private<'a> {
    data: &'a [u8],
    at: usize,
    /// The token last read: `None` at the end.
    token: Option<Kind<'a>>,
    /// The number last read, which stands for one that is missing.
    number: i64,
    /// `/lenIV`: how many bytes a glyph's program begins with that count for nothing. veraPDF deciphers one that is not
    /// enciphered (-1) all the same.
    skip: usize,
    plain: bool,
    /// The widths subroutines state.
    subroutines: HashMap<i64, f64>,
    /// Where its glyphs are.
    places: Vec<Place>,
    /// Where the number after `/CharStrings` is.
    count: Range<usize>,
}

/// Where a glyph is in the private part of a Type 1 program.
pub(crate) struct Place {
    pub(crate) name: Vec<u8>,
    /// Where its entry begins, with the name.
    pub(crate) start: usize,
    /// Where the length of its program is, and that program.
    pub(crate) length: Range<usize>,
    pub(crate) program: Range<usize>,
}

/// What a Type 1 program is made of, for `repair` to put together anew.
pub(crate) struct Type1<'a> {
    /// Up to and with `eexec`.
    pub(crate) head: &'a [u8],
    /// The private part, deciphered, less its first four bytes, up to and with `closefile`.
    pub(crate) private: Vec<u8>,
    pub(crate) glyphs: Vec<Place>,
    pub(crate) count: Range<usize>,
    /// How many bytes a glyph's program begins with that count for nothing.
    pub(crate) skip: usize,
    /// Whether its glyphs' programs are not enciphered: veraPDF deciphers them all the same.
    pub(crate) plain: bool,
    /// Widths for 1000 units an em, of one unit of the program's.
    pub(crate) scale: f64,
}

impl<'a> Type1<'a> {
    pub(crate) fn read(data: &'a [u8]) -> Option<Self> {
        let (head, enciphered) = parts(data)?;
        let private = decipher(enciphered, 55665, 4);
        let mut reader = Private::new(&private);
        reader.widths()?;
        let (glyphs, count, skip, end) = (reader.places, reader.count, reader.skip, reader.at);
        let plain = reader.plain;
        Some(Self {
            head,
            private: private.get(..end).unwrap_or_default().to_vec(),
            glyphs,
            count,
            skip,
            plain,
            scale: first_of_matrix(head).unwrap_or(0.001) * 1000.0,
        })
    }
}

impl<'a> Private<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            at: 0,
            token: Some(Kind::BraceOpen),
            number: 0,
            skip: 4,
            plain: false,
            subroutines: HashMap::new(),
            places: Vec::new(),
            count: 0..0,
        }
    }

    /// The width of each glyph that states one: `None` for a program that cannot be read, or without glyphs.
    fn widths(&mut self) -> Option<HashMap<String, f64>> {
        let mut widths = None;
        let mut found = false;
        while self.token.is_some() {
            self.next()?;
            match self.token {
                Some(Kind::Name(b"CharStrings")) => {
                    found = true;
                    self.glyphs(&mut widths)?;
                }
                Some(Kind::Name(b"Subrs")) => self.subroutines()?,
                Some(Kind::Name(b"lenIV")) => {
                    self.next()?;
                    if let Some(Kind::Integer(skip)) = self.token {
                        self.skip = usize::try_from(skip).unwrap_or(0);
                        self.plain = skip < 0;
                    }
                }
                _ => {}
            }
            let last = matches!(self.token, Some(Kind::Keyword(word)) if word.starts_with(b"closefile"));
            if last && found {
                break;
            }
        }
        widths
    }

    /// Read the next token; `None` where veraPDF gives up.
    fn next(&mut self) -> Option<()> {
        match lexer::next(self.data, self.at, true) {
            Ok(token) => {
                self.at = token.as_ref().map_or(self.data.len(), |t| t.end);
                self.token = token.map(|t| t.kind);
            }
            Err(damage) if self.data.get(damage.at) == Some(&b')') => {
                self.at = damage.at + 1;
                self.token = Some(Kind::BraceClose);
            }
            Err(damage) if damage.reason == lexer::Reason::UnexpectedDelimiter => return None,
            // A string without an end.
            Err(_) => {
                self.at = self.data.len();
                self.token = None;
            }
        }
        if let Some(Kind::Integer(number)) = self.token {
            self.number = number;
        }
        Some(())
    }

    fn glyphs(&mut self, widths: &mut Option<HashMap<String, f64>>) -> Option<()> {
        self.next()?;
        let Some(Kind::Integer(count)) = self.token else {
            return Some(());
        };
        self.count = self.last_word();
        self.places.clear();
        // `dict dup begin`
        for _ in 0..3 {
            self.next()?;
        }
        for _ in 0..count {
            self.next()?;
            let start = self.last_word().start;
            let name = match self.token {
                Some(Kind::Name(name)) => name,
                // Fewer than stated.
                Some(Kind::Keyword(b"end")) => break,
                _ => return None,
            };
            self.next()?;
            let Some(Kind::Integer(_)) = self.token else {
                return None;
            };
            let length = self.last_word();
            let size = usize::try_from(self.number).ok()?;
            let program = self.program(false)?;
            self.places.push(Place {
                name: name.to_vec(),
                start,
                length,
                program: self.at - size..self.at,
            });
            let widths = widths.get_or_insert_default();
            widths.extend(self.stated(&program).map(|width| (latin1(name), width)));
            self.next()?;
        }
        Some(())
    }

    fn subroutines(&mut self) -> Option<()> {
        self.next()?;
        let count = self.number;
        // `array`
        self.next()?;
        for _ in 0..count {
            self.next()?;
            if self.token != Some(Kind::Keyword(b"dup")) {
                break;
            }
            self.next()?;
            let index = self.number;
            self.next()?;
            let program = self.program(true)?;
            let width = self.stated(&program);
            self.subroutines.extend(width.map(|width| (index, width)));
            self.next()?;
            if self.token == Some(Kind::Keyword(b"noaccess")) {
                self.next()?;
            }
        }
        Some(())
    }

    /// The program that has as many bytes as the number just read. veraPDF skips one blank before a
    /// glyph's and `all` before a subroutine's, though its first bytes may look like some.
    fn program(&mut self, all: bool) -> Option<Vec<u8>> {
        let length = usize::try_from(self.number).unwrap_or(usize::MAX);
        // `RD` or `-|`
        self.blanks(usize::MAX);
        if self.data.get(self.at) == Some(&b'-') {
            self.at += 2;
        } else {
            self.next()?;
        }
        self.blanks(if all { usize::MAX } else { 1 });
        let program = self.data.get(self.at..)?.get(..length)?;
        self.at += length;
        Some(decipher(program, 4330, self.skip))
    }

    /// Where the word just read is: the name or the number before this place, which has no blanks in it.
    fn last_word(&self) -> Range<usize> {
        let read = self.data.get(..self.at).unwrap_or_default();
        let length = read.iter().rev().position(|b| lexer::is_white(*b) || *b == b'/');
        let start = self.at - length.unwrap_or(self.at);
        // The slash is part of a name.
        start - usize::from(start.checked_sub(1).and_then(|at| read.get(at)) == Some(&b'/'))..self.at
    }

    /// Skip at most `most` blanks.
    fn blanks(&mut self, most: usize) {
        let rest = self.data.iter().skip(self.at).take(most);
        self.at += rest.take_while(|b| lexer::is_white(**b)).count();
    }

    /// The width a glyph's program states with `hsbw` or `sbw`, or by calling a subroutine that does.
    fn stated(&self, program: &[u8]) -> Option<f64> {
        let mut stack: Vec<f64> = Vec::new();
        let mut bytes = program.iter().copied();
        while let Some(first) = bytes.next() {
            let mut byte = || bytes.next().unwrap_or(0);
            let taken = match first {
                32..=246 => {
                    stack.push(f64::from(first) - 139.0);
                    0
                }
                247..=250 => {
                    stack.push(f64::from(first - 247) * 256.0 + f64::from(byte()) + 108.0);
                    0
                }
                251..=254 => {
                    stack.push(f64::from(first - 251) * -256.0 - f64::from(byte()) - 108.0);
                    0
                }
                255 => {
                    stack.push(i32::from_be_bytes([byte(), byte(), byte(), byte()]).into());
                    0
                }
                13 => return stack.pop(),
                10 => {
                    #[expect(clippy::cast_possible_truncation, reason = "the number of a subroutine")]
                    let width = stack.pop().and_then(|n| self.subroutines.get(&(n as i64)));
                    if width.is_some() {
                        return width.copied();
                    }
                    0
                }
                4 | 6 | 7 | 22 => 1,
                1 | 3 | 5 | 21 => 2,
                30 | 31 => 4,
                8 => 6,
                12 => match byte() {
                    7 => {
                        stack.pop();
                        return stack.pop();
                    }
                    12 => {
                        if let [.., over, under] = stack[..] {
                            stack.truncate(stack.len() - 2);
                            #[expect(clippy::cast_possible_truncation, reason = "veraPDF's own precision")]
                            stack.push(f64::from((over / under) as f32));
                        }
                        0
                    }
                    17 => 1,
                    33 => 2,
                    6 => 5,
                    1 | 2 => 6,
                    _ => 0,
                },
                _ => 0,
            };
            stack.truncate(stack.len().saturating_sub(taken));
        }
        None
    }
}

/// The names a Type 1 program's own encoding has, of two encodings the last one's. Those the program has no glyph for
/// count too.
fn type1_encoding(head: &[u8]) -> impl Fn(u8) -> Option<String> {
    let place = head
        .windows(9)
        .rposition(|w| w == b"/Encoding")
        .map_or(head.len(), |at| at + 9);
    let all: Vec<Kind<'_>> = tokens(head.get(place..).unwrap_or_default(), false)
        .take_while(|token| !matches!(token, Kind::Keyword(b"def")))
        .collect();
    let standard = all.first() == Some(&Kind::Keyword(b"StandardEncoding"));
    // The usual loop that fills the array first: `0 1 255 {1 index exch /.notdef put} for`.
    let filled = all
        .windows(2)
        .any(|w| w == [Kind::Keyword(b"exch"), Kind::Name(b".notdef")]);
    let mut names = HashMap::new();
    for entry in all.windows(4) {
        if let [Kind::Keyword(b"dup"), code, Kind::Name(name), Kind::Keyword(b"put")] = entry {
            let code = match code {
                Kind::Integer(code) => Some(*code),
                // PostScript's own way to write an octal number.
                Kind::Keyword(word) => latin1(word)
                    .strip_prefix("8#")
                    .and_then(|n| i64::from_str_radix(n, 8).ok()),
                _ => None,
            };
            names.extend(code.map(|code| (code, latin1(name))));
        }
    }
    move |code| {
        let base = || {
            let name = standard.then(|| names::base_name(Base::Standard, code));
            name.or_else(|| filled.then(|| ".notdef".to_owned()))
        };
        names.get(&i64::from(code)).cloned().or_else(base)
    }
}

/// The first number of a Type 1 program's `/FontMatrix`.
fn first_of_matrix(head: &[u8]) -> Option<f64> {
    let place = head.windows(11).position(|w| w == b"/FontMatrix")?;
    let text = latin1(head.get(place + 11..).unwrap_or_default());
    text.split(|c: char| c.is_ascii_whitespace() || "[]{}".contains(c))
        .find(|word| !word.is_empty())?
        .parse()
        .ok()
}

/// The top DICT of a CFF program.
fn top_dict<'a>(font: &CffFontRef<'a>) -> &'a [u8] {
    let cff = Cff::read(font.data().into()).ok();
    cff.and_then(|cff| cff.top_dicts().get(0)).unwrap_or_default()
}

/// The operators of `dict`, each with the first of its numbers. `None` when a real number is none: veraPDF reads no CFF
/// program that has one.
fn first_numbers(dict: &[u8]) -> Option<Vec<(u32, f64)>> {
    let mut out = Vec::new();
    let mut first = None;
    let mut rest = dict.iter().copied();
    while let Some(byte) = rest.next() {
        // What follows, as a whole number.
        let mut next = |count: usize| rest.by_ref().take(count).fold(0_u32, |n, b| n << 8 | u32::from(b));
        let number: f64 = match byte {
            0..=21 => {
                let op = if byte == 12 { 12 << 8 | next(1) } else { byte.into() };
                out.extend(Some(op).zip(first.take()));
                continue;
            }
            // Two bytes and four, with their sign.
            28 => f64::from((next(2) << 16).cast_signed() >> 16),
            29 => f64::from(next(4).cast_signed()),
            30 => {
                let mut text = String::new();
                'digits: for byte in rest.by_ref() {
                    for digit in [byte >> 4, byte & 15] {
                        match digit {
                            0..=9 => text.push(char::from(b'0' + digit)),
                            10 => text.push('.'),
                            11 => text.push('E'),
                            12 => text.push_str("E-"),
                            14 => text.push('-'),
                            _ => break 'digits,
                        }
                    }
                }
                text.parse().ok()?
            }
            247..=250 => (f64::from(byte) - 247.0) * 256.0 + 108.0 + f64::from(next(1)),
            251..=254 => (251.0 - f64::from(byte)) * 256.0 - 108.0 - f64::from(next(1)),
            _ => f64::from(byte) - 139.0,
        };
        first.get_or_insert(number);
    }
    Some(out)
}

/// The DICTs of a CFF program: its own, its fonts' and their private ones.
fn dicts<'a>(data: &'a [u8], top: &'a [u8]) -> Vec<&'a [u8]> {
    let entries = |dict| dict::entries(dict, None).filter_map(Result::ok);
    let mut out = vec![top];
    for entry in entries(top) {
        if let dict::Entry::FdArrayOffset(place) = entry {
            let fonts = data.get(place..).and_then(|data| Index::new(data, false).ok());
            // Glyphs name their font in a byte.
            out.extend(fonts.iter().flat_map(|fonts| (0..256).filter_map(|at| fonts.get(at))));
        }
    }
    let private = out
        .iter()
        .flat_map(|dict| entries(dict))
        .filter_map(|entry| match entry {
            dict::Entry::PrivateDictRange(place) => data.get(place),
            _ => None,
        });
    let private: Vec<&[u8]> = private.collect();
    out.extend(private);
    out
}

/// The encoding of a CFF program.
fn cff_encoding<'a>(font: &CffFontRef<'a>) -> Option<Encoding<'a>> {
    let place = dict::entries(top_dict(font), None)
        .filter_map(Result::ok)
        .filter_map(|entry| match entry {
            dict::Entry::Encoding(place) => Some(place),
            _ => None,
        });
    Encoding::new(font.data(), place.last().unwrap_or(0))
}

/// The glyph index of each code. As in veraPDF, a code that is not in the encoding has glyph 1, and one in its
/// supplement the glyph after the number of its name.
fn custom_codes(encoding: &CustomEncoding<'_>) -> [usize; 256] {
    let mut out = [1; 256];
    let mut set = |code: usize, gid| {
        out.iter_mut().skip(code).take(1).for_each(|place| *place = gid);
    };
    let more = match encoding {
        CustomEncoding::Format0(codes, more) => {
            codes.iter().zip(1..).for_each(|(code, gid)| set((*code).into(), gid));
            more
        }
        CustomEncoding::Format1(ranges, more) => {
            let codes = ranges
                .iter()
                .flat_map(|r| usize::from(r.first)..=usize::from(r.first) + usize::from(r.n_left));
            codes
                .filter(|code| *code < 256)
                .zip(1..)
                .for_each(|(code, gid)| set(code, gid));
            more
        }
    };
    more.iter()
        .for_each(|s| set(s.code.into(), usize::from(s.glyph.get()) + 1));
    out
}

/// A CID-keyed CFF program.
pub(crate) struct Keyed {
    /// Glyph indices, by CID.
    pub(crate) glyphs: BTreeMap<u32, usize>,
    widths: Vec<f32>,
}

impl Keyed {
    pub(crate) fn has(&self, cid: i32) -> bool {
        u32::try_from(cid).is_ok_and(|cid| self.glyphs.get(&cid).is_some_and(|gid| *gid != 0))
    }

    pub(crate) fn width(&self, cid: i32) -> Option<f32> {
        self.widths.get(*self.glyphs.get(&u32::try_from(cid).ok()?)?).copied()
    }
}

fn cff(data: &[u8]) -> Option<Program> {
    let font = CffFontRef::new_cff(data, 0, None).ok().filter(|font| {
        dicts(data, top_dict(font))
            .into_iter()
            .all(|dict| first_numbers(dict).is_some())
    })?;
    if !font.is_cid() {
        return Named::cff(&font).map(Program::Named);
    }
    let widths = cff_widths(&font);
    let glyphs = sids(&font.charset()?).into_iter().take(widths.len()).enumerate();
    let glyphs = glyphs.map(|(gid, cid)| (u32::from(cid), gid)).collect();
    Some(Program::Keyed(Keyed { glyphs, widths }))
}

/// Every glyph's width; -1 for one whose program cannot be run.
fn cff_widths(font: &CffFontRef<'_>) -> Vec<f32> {
    let mut parts = HashMap::new();
    let glyphs = (0..font.num_glyphs()).map(GlyphId::new);
    let widths = glyphs.map(|gid| {
        let index = font.subfont_index(gid)?;
        let read = || Some((font.subfont(index, &[]).ok()?, cff_scale(font, index)));
        let (part, scale) = parts.entry(index).or_insert_with(read).as_ref()?;
        let Ok(width) = font.evaluate_charstring(part, gid, &[], &mut NullSink) else {
            // Damaged after its width, perhaps, which is all that this reads. It rounds, and veraPDF does not.
            return font.advance(part, gid, &[], Some(1000.0)).ok()?;
        };
        let width = width.unwrap_or_default().to_f64();
        #[expect(clippy::cast_possible_truncation, reason = "a width")]
        Some((width * scale) as f32)
    });
    widths.map(|width| width.unwrap_or(-1.0)).collect()
}

/// How much one unit of a CFF program is, for 1000 units an em, or of its part `index`, in one that has parts.
///
/// Not from `read-fonts`, which rounds the matrices.
pub(crate) fn cff_scale(font: &CffFontRef<'_>, index: u16) -> f64 {
    const FONT_MATRIX: u32 = 0x0C07;
    let all = dicts(font.data(), top_dict(font));
    let part = all.get(usize::from(index) + 1).filter(|_| font.is_cid());
    let scale = |dict: &&[u8]| {
        let matrix = first_numbers(dict)?.into_iter().rfind(|(op, _)| *op == FONT_MATRIX);
        matrix.map(|(_, scale)| scale)
    };
    let scales: Vec<f64> = all.first().into_iter().chain(part).filter_map(scale).collect();
    if scales.is_empty() {
        1.0
    } else {
        scales.iter().product::<f64>() * 1000.0
    }
}

/// The names or CIDs a charset gives the glyphs, in their order. As in veraPDF, the last range of a charset counts
/// whole, even where it goes on past the last glyph.
pub(crate) fn sids(charset: &Charset<'_>) -> Vec<u16> {
    let ranges: Vec<(u16, u16)> = match charset.kind() {
        CharsetKind::Custom(CustomCharset::Format1(c)) => {
            c.ranges().iter().map(|r| (r.first.get(), r.n_left.into())).collect()
        }
        CharsetKind::Custom(CustomCharset::Format2(c)) => {
            c.ranges().iter().map(|r| (r.first.get(), r.n_left.get())).collect()
        }
        _ => return charset.iter().map(|(_, sid)| sid.to_u16()).collect(),
    };
    let mut out = vec![0];
    for (first, more) in ranges {
        if out.len() >= usize::try_from(charset.num_glyphs()).unwrap_or(usize::MAX) {
            break;
        }
        out.extend(first..=first.saturating_add(more));
    }
    out
}

/// What a run of codes in a `cmap` subtable maps to.
enum Glyphs {
    /// The code and this, modulo 65536.
    Add(u16),
    /// The byte at this place for the first code, and those after it.
    Bytes(usize),
    /// Likewise two bytes for each code; this is added to one that is not 0.
    Words(usize, u16),
}

struct Codes {
    first: u32,
    last: u32,
    glyphs: Glyphs,
}

/// A subtable of `cmap`. One in a format veraPDF does not read has no codes.
struct Subtable {
    platform: u16,
    encoding: u16,
    codes: Vec<Codes>,
}

/// The most segments read from one program; subtables can share their bytes, so its size is no bound.
const SEGMENTS: usize = 1 << 20;

/// A TrueType program.
pub(crate) struct TrueType {
    data: Vec<u8>,
    widths: Vec<f32>,
    pub(crate) count: u16,
    /// `None` without a `cmap` table.
    cmap: Option<Vec<Subtable>>,
    post: HashMap<String, u16>,
}

/// Big-endian numbers in a font program; `None` past its end.
fn byte(data: &[u8], at: usize) -> Option<u8> {
    data.get(at).copied()
}

fn short(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([byte(data, at)?, byte(data, at.saturating_add(1))?]))
}

fn long(data: &[u8], at: usize) -> Option<usize> {
    let (high, low) = (short(data, at)?, short(data, at.saturating_add(2))?);
    usize::try_from(u32::from(high) << 16 | u32::from(low)).ok()
}

impl TrueType {
    /// Read the tables the rules need; `None` when one of them is cut short, or there are no widths.
    pub(crate) fn read(data: Vec<u8>) -> Option<Self> {
        let mut tables = HashMap::new();
        for i in 0..usize::from(short(&data, 4)?) {
            let at = 12 + 16 * i;
            tables.insert(
                data.get(at..at + 4)?.to_vec(),
                (long(&data, at + 8)?, long(&data, at + 12)?),
            );
        }
        let place = |tag: &[u8]| tables.get(tag).map(|(at, _)| *at);
        let em = place(b"head").map_or(Some(2048), |at| short(&data, at + 18))?;
        let hhea = place(b"hhea")?;
        let hmtx = place(b"hmtx")?;
        let scale = 1000.0 / f32::from(em);
        let widths: Option<Vec<f32>> = (0..usize::from(short(&data, hhea + 34)?))
            .map(|i| Some(f32::from(short(&data, hmtx + 4 * i)?) * scale))
            .collect();
        let widths = widths?;
        let cmap = place(b"cmap").map_or(Some(None), |at| subtables(&data, at).map(Some))?;
        let count = place(b"maxp").map_or_else(|| u16::try_from(widths.len()).ok(), |at| short(&data, at + 4))?;
        let post = tables
            .get(&b"post"[..])
            .map_or_else(|| Some(HashMap::new()), |(at, n)| post(&data, *at, *n, count))?;
        Some(Self {
            data,
            widths,
            count,
            cmap,
            post,
        })
    }

    fn subtable(&self, platform: u16, encoding: u16) -> Option<&Subtable> {
        self.cmap
            .iter()
            .flatten()
            .find(|t| t.platform == platform && t.encoding == encoding)
    }

    pub(crate) fn has_cmap(&self, platform: u16, encoding: u16) -> bool {
        self.subtable(platform, encoding).is_some()
    }

    pub(crate) fn cmaps(&self) -> usize {
        self.cmap.as_ref().map_or(0, Vec::len)
    }

    /// The glyph `table` gives `code`, if it has the code.
    fn glyph(&self, table: &Subtable, code: u32) -> Option<u16> {
        // Of runs that overlap, the last one counts.
        let run = table
            .codes
            .iter()
            .rev()
            .find(|run| (run.first..=run.last).contains(&code))?;
        let place = usize::try_from(code - run.first).unwrap_or_default();
        match run.glyphs {
            Glyphs::Add(add) => u16::try_from(code & 0xFFFF).ok().map(|code| code.wrapping_add(add)),
            Glyphs::Bytes(at) => byte(&self.data, at + place).map(u16::from),
            Glyphs::Words(at, add) => {
                short(&self.data, at + 2 * place).map(|gid| if gid == 0 { 0 } else { gid.wrapping_add(add) })
            }
        }
    }

    /// The glyph for the glyph name of a font that is not symbolic, 0 for none.
    pub(crate) fn named(&self, name: &str) -> u16 {
        let found = |table: Option<&Subtable>, code: Option<u32>| self.glyph(table?, code?).filter(|gid| *gid != 0);
        let unicode = || names::unicode(name).and_then(|text| text.chars().next()).map(u32::from);
        found(self.subtable(3, 1), unicode())
            .or_else(|| found(self.subtable(1, 0), names::mac_code(name).map(u32::from)))
            .or_else(|| self.post.get(name).copied())
            .unwrap_or(0)
    }

    /// The glyph the (3,0) subtable gives `code`, whose codes may be moved up to where the first of them is.
    fn symbol(&self, code: u32) -> Option<u16> {
        let table = self.subtable(3, 0)?;
        let high = table.codes.first().map(|run| run.first & 0xFF00)?;
        matches!(high, 0 | 0xF000 | 0xF100 | 0xF200).then(|| self.glyph(table, high + code))?
    }

    /// The glyph for a code as it is: the (3,0) subtable's, the (1,0) one's or any.
    pub(crate) fn by_code(&self, code: u32) -> Option<u16> {
        let some = |gid: &u16| *gid != 0;
        let mac = || self.subtable(1, 0).and_then(|t| self.glyph(t, code)).filter(some);
        let any = || {
            self.cmap
                .iter()
                .flatten()
                .find_map(|t| self.glyph(t, code).filter(some))
        };
        self.symbol(code).filter(some).or_else(mac).or_else(any)
    }

    /// Whether there is a glyph for `code`, given its glyph name when the font is not symbolic and has an encoding.
    pub(crate) fn has(&self, code: u32, name: Option<&str>) -> bool {
        let gid = match name {
            Some(".notdef") => 0,
            Some(name) => self.named(name),
            None if self.has_cmap(3, 0) => self.symbol(code).unwrap_or(0),
            None => self.subtable(1, 0).and_then(|t| self.glyph(t, code)).unwrap_or(0),
        };
        gid != 0 && (name.is_none() || gid < self.count)
    }

    /// The width of the glyph for `code`, as [`Self::has`] finds it.
    pub(crate) fn width(&self, code: u32, name: Option<&str>) -> f32 {
        if let Some(name) = name.filter(|name| self.cmaps() != 0 || self.post.contains_key(*name)) {
            return self.glyph_width(self.named(name));
        }
        let Some(tables) = &self.cmap else {
            return 0.0;
        };
        if name.is_none() {
            if let Some(gid) = self.symbol(code).filter(|gid| *gid != 0) {
                return self.glyph_width(gid);
            }
            if let Some(table) = self.subtable(1, 0) {
                return self.glyph_width(self.glyph(table, code).unwrap_or(0));
            }
        }
        self.glyph_width(tables.iter().find_map(|t| self.glyph(t, code)).unwrap_or(0))
    }

    /// The width of a glyph: past the widths the last one's, past the glyphs the first one's.
    pub(crate) fn glyph_width(&self, gid: u16) -> f32 {
        let last = self.widths.last().filter(|_| gid < self.count);
        self.widths
            .get(usize::from(gid))
            .or(last)
            .or_else(|| self.widths.first())
            .copied()
            .unwrap_or(0.0)
    }
}

/// The subtables of the `cmap` table at `start`.
fn subtables(data: &[u8], start: usize) -> Option<Vec<Subtable>> {
    let mut left = SEGMENTS;
    let read = |i: usize| {
        let entry = start + 4 + 8 * i;
        let (platform, encoding) = (short(data, entry)?, short(data, entry + 2)?);
        let at = start + long(data, entry + 4)?;
        let codes = match short(data, at)? {
            0 => {
                byte(data, at + 6 + 255)?;
                vec![Codes {
                    first: 0,
                    last: 255,
                    glyphs: Glyphs::Bytes(at + 6),
                }]
            }
            4 => {
                let count = usize::from(short(data, at + 6)? / 2);
                left = left.checked_sub(count)?;
                segments(data, at, count)?
            }
            6 => {
                let (first, count) = (short(data, at + 6)?, short(data, at + 8)?);
                match count.checked_sub(1) {
                    Some(more) => {
                        short(data, at + 10 + 2 * usize::from(more))?;
                        let first = u32::from(first);
                        vec![Codes {
                            first,
                            last: first + u32::from(more),
                            glyphs: Glyphs::Words(at + 10, 0),
                        }]
                    }
                    None => Vec::new(),
                }
            }
            _ => Vec::new(),
        };
        Some(Subtable {
            platform,
            encoding,
            codes,
        })
    };
    (0..usize::from(short(data, start + 2)?)).map(read).collect()
}

/// The `count` segments of the format 4 subtable at `at`.
fn segments(data: &[u8], at: usize, count: usize) -> Option<Vec<Codes>> {
    let mut out = Vec::new();
    // Four arrays of `count` numbers, with a number between the first and the second.
    let (ends, starts) = (at + 14, at + 16 + 2 * count);
    for i in 0..count {
        let last = short(data, ends + 2 * i)?;
        let first = short(data, starts + 2 * i)?;
        let add = short(data, starts + 2 * (count + i))?;
        let place = starts + 2 * (2 * count + i);
        let offset = usize::from(short(data, place)?);
        // Without glyphs of its own the last segment is the end mark.
        if first > last || (offset != 0 && last == 0xFFFF) {
            continue;
        }
        let glyphs = if offset == 0 {
            Glyphs::Add(add)
        } else {
            let words = place + offset / 2 * 2;
            short(data, words + 2 * usize::from(last - first))?;
            Glyphs::Words(words, add)
        };
        out.push(Codes {
            first: first.into(),
            last: last.into(),
            glyphs,
        });
    }
    Some(out)
}

/// The glyphs by name of the `post` table at `at`; `count` is how many glyphs `maxp` says there are.
fn post(data: &[u8], at: usize, length: usize, count: u16) -> Option<HashMap<String, u16>> {
    let mut out = HashMap::new();
    match long(data, at).unwrap_or(0) {
        0x0002_0000 => {
            let count = short(data, at + 32)?;
            let indices: Option<Vec<usize>> = (0..usize::from(count))
                .map(|i| short(data, at + 34 + 2 * i).map(usize::from))
                .collect();
            let indices = indices?;
            let mut place = at + 34 + 2 * usize::from(count);
            let mut own = Vec::new();
            while place < at + length {
                let size = usize::from(byte(data, place)?);
                own.push(latin1(
                    data.get(place + 1..)
                        .unwrap_or_default()
                        .get(..size)
                        .unwrap_or_default(),
                ));
                place += 1 + size;
            }
            for (gid, index) in (0..count).zip(indices) {
                let own = || own.get(index.wrapping_sub(258)).cloned();
                if let Some(name) = names::mac_order(index).map(str::to_owned).or_else(own) {
                    out.insert(name, gid);
                }
            }
        }
        0x0002_8000 => {
            for gid in 0..count {
                let shift = byte(data, at + 32 + usize::from(gid))?.cast_signed();
                let index = usize::from(gid).checked_add_signed(shift.into())?;
                out.insert(names::mac_order(index)?.to_owned(), gid);
            }
        }
        _ => {}
    }
    Some(out)
}

/// A `CIDFont`'s `/CIDToGIDMap`: its bytes, or `None` for the identity.
pub(crate) type ToGlyph = Option<Vec<u8>>;

/// The glyph index for `cid`, if the map has it. An odd last byte is a number's high one.
pub(crate) fn mapped(map: &ToGlyph, cid: i32) -> Option<u32> {
    let cid = u32::try_from(cid).ok()?;
    let Some(bytes) = map else {
        return Some(cid);
    };
    let at = usize::try_from(cid).unwrap_or(usize::MAX).saturating_mul(2);
    Some(u32::from(byte(bytes, at)?) << 8 | u32::from(byte(bytes, at.saturating_add(1)).unwrap_or(0)))
}

/// What a `CIDFont`'s program has for a CID.
impl Program {
    pub(crate) fn has_cid(&self, cid: i32, map: &ToGlyph) -> bool {
        match self {
            Self::Named(_) => false,
            Self::Keyed(program) => program.has(cid),
            Self::TrueType(program) => cid != 0 && mapped(map, cid).is_some_and(|gid| gid < program.count.into()),
        }
    }

    /// Every CID it has, in no order that matters.
    pub(crate) fn cids(&self, map: &ToGlyph) -> Vec<i32> {
        let up_to = |n: usize| 0..i32::try_from(n).unwrap_or(i32::MAX);
        match self {
            Self::Named(_) => Vec::new(),
            Self::Keyed(program) => program
                .glyphs
                .keys()
                .filter_map(|cid| i32::try_from(*cid).ok())
                .collect(),
            Self::TrueType(program) => match map {
                Some(bytes) => up_to(bytes.len().div_ceil(2))
                    .filter(|cid| self.has_cid(*cid, map))
                    .collect(),
                // veraPDF: as many as there are widths, not glyphs.
                None => up_to(program.widths.len()).collect(),
            },
        }
    }

    /// Whether a composite font has a glyph for `code`.
    pub(crate) fn has_code(&self, code: i32, cmap: &CMap, map: &ToGlyph) -> bool {
        let cid = cmap.cid(code);
        match self {
            // A CID is a glyph index here, and CID 0 is a code of the program's own encoding.
            Self::Named(program) => match cid {
                Some(cid) if cid != 0 => program.glyph(cid).is_some(),
                _ => program.has(program.code(code).map_or(".notdef", |(name, _)| name)),
            },
            _ => cid.is_some_and(|cid| self.has_cid(cid, map)),
        }
    }

    /// The width a composite font's program has for `code`; `subset` says whether the font is named as one.
    pub(crate) fn code_width(&self, code: i32, cmap: &CMap, map: &ToGlyph, subset: bool) -> Option<f32> {
        let cid = cmap.cid(code).unwrap_or(0);
        match self {
            // veraPDF: a glyph that is not there is as wide as one that does not say, but not in a subset.
            Self::Named(program) => program.glyph(cid).or_else(|| (!subset).then_some(program.default)),
            Self::Keyed(program) => program.width(cid),
            Self::TrueType(program) => {
                Some(program.glyph_width(u16::try_from(mapped(map, cid).unwrap_or(0)).unwrap_or(u16::MAX)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdfa::fonts::cmap::CMap;

    const CID_CFF: &[u8] = include_bytes!("../../../../tests/fixtures/fonts/proof-cid.cff");
    const CFF: &[u8] = include_bytes!("../../../../tests/fixtures/fonts/proof.cff");

    fn words(numbers: &[u16]) -> Vec<u8> {
        numbers.iter().flat_map(|n| n.to_be_bytes()).collect()
    }

    fn number(n: usize) -> [u8; 4] {
        u32::try_from(n).unwrap().to_be_bytes()
    }

    type Tables<'a> = Vec<(&'a [u8; 4], Vec<u8>)>;

    /// A TrueType program with these tables, in this order.
    fn sfnt(tables: &Tables<'_>) -> Vec<u8> {
        let count = u16::try_from(tables.len()).unwrap();
        let mut head = [&[0, 1, 0, 0][..], &words(&[count, 0, 0, 0])].concat();
        let mut body = Vec::new();
        for (tag, data) in tables {
            let at = 12 + 16 * tables.len() + body.len();
            head.extend([&tag[..], &[0; 4], &number(at), &number(data.len())].concat());
            body.extend_from_slice(data);
        }
        [head, body].concat()
    }

    /// A `cmap` table with these subtables.
    fn cmap_table(subtables: &[(u16, u16, Vec<u8>)]) -> Vec<u8> {
        let mut head = words(&[0, u16::try_from(subtables.len()).unwrap()]);
        let mut body = Vec::new();
        for (platform, encoding, data) in subtables {
            head.extend(words(&[*platform, *encoding]));
            head.extend(number(4 + 8 * subtables.len() + body.len()));
            body.extend_from_slice(data);
        }
        [head, body].concat()
    }

    /// The tables of a program with four glyphs, the first three with widths 100, 200 and 300 and the last with 300.
    fn tables(subtables: &[(u16, u16, Vec<u8>)], post: Vec<u8>) -> Tables<'static> {
        vec![
            (b"head", words(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 1000])),
            (b"hhea", [vec![0; 34], words(&[3])].concat()),
            (b"hmtx", words(&[100, 0, 200, 0, 300, 0])),
            (b"maxp", words(&[0, 0, 4])),
            (b"cmap", cmap_table(subtables)),
            (b"post", post),
        ]
    }

    fn truetype(data: Vec<u8>) -> Option<TrueType> {
        if let Some(Program::TrueType(program)) = Program::read(Format::TrueType, data) {
            Some(program)
        } else {
            None
        }
    }

    /// A format 4 subtable: codes 65 and 66 by addition, 67 and 68 by a list, 69 whose glyph in it is 0, a segment
    /// that is none, and the end mark.
    fn segmented() -> Vec<u8> {
        let ends = [66, 69, 1, 0xFFFF];
        let starts = [65, 67, 2, 0xFFFF];
        let adds = [0u16.wrapping_sub(64), 1, 0, 1];
        // The list is right behind the offsets, six bytes past the second one.
        let offsets = [0, 6, 0, 2];
        let head = [4, 0, 0, 8, 0, 0, 0];
        words(&[&head[..], &ends, &[0], &starts, &adds, &offsets, &[2, 1, 0]].concat())
    }

    fn trimmed(first: u16, glyphs: &[u16]) -> Vec<u8> {
        words(&[&[6, 0, 0, first, u16::try_from(glyphs.len()).unwrap()], glyphs].concat())
    }

    fn bytes_of(code: usize, glyph: u8) -> Vec<u8> {
        let mut list = vec![0; 256];
        list.splice(code..=code, [glyph]);
        [words(&[0, 262, 0]), list].concat()
    }

    /// A `post` table with names: the third of the Macintosh order, two of its own, and one that is not there.
    fn named_post() -> Vec<u8> {
        let head = [vec![0, 2, 0, 0], vec![0; 28], words(&[4, 0, 258, 259, 999])].concat();
        [&head[..], b"\x03one\x03two"].concat()
    }

    #[test]
    fn truetype_glyphs_by_code() {
        // A subtable, how often it is there, and codes with their glyph's width; 0 for a code without a glyph.
        for (platform, encoding, table, codes) in [
            (
                1,
                0,
                segmented(),
                &[(65, 200.0), (66, 300.0), (67, 300.0), (68, 300.0), (69, 0.0), (2, 0.0)][..],
            ),
            (1, 0, trimmed(65, &[1, 2]), &[(64, 0.0), (65, 200.0), (66, 300.0)]),
            (1, 0, trimmed(65, &[]), &[(65, 0.0)]),
            (1, 0, bytes_of(65, 1), &[(65, 200.0), (66, 0.0), (300, 0.0)]),
            (1, 0, words(&[12, 0, 0, 0]), &[(65, 0.0)]),
            (3, 0, trimmed(0xF041, &[1]), &[(65, 200.0)]),
            (3, 0, trimmed(0x0041, &[1]), &[(65, 200.0)]),
            (3, 0, trimmed(0x5041, &[1]), &[(65, 0.0)]),
            (3, 0, trimmed(65, &[]), &[(65, 0.0)]),
        ] {
            let program = truetype(sfnt(&tables(&[(platform, encoding, table)], Vec::new()))).unwrap();
            assert_eq!((program.cmaps(), program.has_cmap(platform, encoding)), (1, true));
            for (code, width) in codes {
                assert_eq!(program.has(*code, None), *width != 0.0, "{platform} {code}");
                assert_eq!(program.by_code(*code).is_some(), *width != 0.0, "{platform} {code}");
                let expected = if *width == 0.0 { 100.0 } else { *width };
                assert!(
                    (program.width(*code, None) - expected).abs() < 0.01,
                    "{platform} {code}"
                );
            }
        }
    }

    #[test]
    fn truetype_glyphs_by_name() {
        let named = |subtables: &[(u16, u16, Vec<u8>)], post| truetype(sfnt(&tables(subtables, post))).unwrap();
        let steps = [vec![0, 2, 0x80, 0], vec![0; 28], vec![36, 36, 36, 36]].concat();
        for (program, name, has, width) in [
            (named(&[(3, 1, segmented())], Vec::new()), "A", true, 200.0),
            (named(&[(1, 0, bytes_of(65, 2))], Vec::new()), "A", true, 300.0),
            (named(&[(1, 0, bytes_of(65, 2))], Vec::new()), "madeup", false, 100.0),
            (named(&[(1, 0, bytes_of(65, 2))], Vec::new()), ".notdef", false, 100.0),
            (named(&[], named_post()), "one", true, 200.0),
            (named(&[], named_post()), "two", true, 300.0),
            (named(&[], named_post()), "three", false, 100.0),
            // Each glyph some places on in the Macintosh order.
            (named(&[], steps), "B", true, 200.0),
        ] {
            assert_eq!(program.has(65, Some(name)), has, "{name}");
            assert!((program.width(65, Some(name)) - width).abs() < 0.01, "{name}");
        }
    }

    #[test]
    fn truetype_programs_without_some_tables() {
        let without = |tags: &[&[u8; 4]]| {
            let mut tables = tables(&[(1, 0, trimmed(65, &[1]))], named_post());
            tables.retain(|(tag, _)| !tags.contains(tag));
            truetype(sfnt(&tables))
        };
        assert!(without(&[b"hhea"]).is_none() && without(&[b"hmtx"]).is_none());
        // Units an em are 2048 then, and there are as many glyphs as widths.
        let program = without(&[b"head", b"maxp", b"cmap", b"post"]).unwrap();
        assert!((program.glyph_width(1) - 200.0 / 2.048).abs() < 0.01);
        assert!(
            (program.glyph_width(7) - 100.0 / 2.048).abs() < 0.01,
            "past the glyphs, the first one's"
        );
        assert_eq!((program.count, program.cmaps(), program.has(65, None)), (3, 0, false));
        // Past the end of the Macintosh order.
        let mut far = tables(&[], [vec![0, 2, 0x80, 0], vec![0; 28], vec![127; 200]].concat());
        far.splice(3..4, [(b"maxp", words(&[0, 0, 200]))]);
        assert!(truetype(sfnt(&far)).is_none());
        assert!(program.width(65, None).abs() < 0.01 && program.width(65, Some("A")).abs() < 0.01);
        let mut none = tables(&[], Vec::new());
        none.splice(1..3, [(b"hhea", vec![0; 36]), (b"hmtx", Vec::new())]);
        assert!(truetype(sfnt(&none)).unwrap().glyph_width(0).abs() < 0.01);
    }

    #[test]
    fn a_broken_truetype_program_does_no_harm() {
        let all = [(1, 0, bytes_of(65, 1)), (3, 0, trimmed(65, &[1])), (3, 1, segmented())];
        let steps = [vec![0, 2, 0x80, 0], vec![0; 28], vec![0x80, 36, 36, 36]].concat();
        for post in [named_post(), steps] {
            for (last, _) in all.iter().enumerate() {
                let mut subtables = all.clone();
                subtables.rotate_left(last);
                let mut tables = tables(&subtables, post.clone());
                for _ in 0..tables.len() {
                    tables.rotate_left(1);
                    let whole = sfnt(&tables);
                    for end in 0..whole.len() {
                        let cut = whole.get(..end).unwrap().to_vec();
                        if let Some(program) = truetype(cut) {
                            program.width(65, None);
                            program.has(66, Some("A"));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn subtables_that_share_their_segments_are_read_only_so_often() {
        // Each of 40 subtables is the same one of 32767 segments.
        let entries = (0..40).flat_map(|_| [words(&[1, 0]), number(4 + 8 * 40).to_vec()].concat());
        let mut table = words(&[0, 40]);
        table.extend(entries);
        table.extend(words(&[4, 0, 0, 0xFFFE]));
        table.resize(table.len() + 9 * 32767, 0);
        let mut tables = tables(&[], Vec::new());
        tables.splice(4..5, [(b"cmap", table)]);
        assert!(truetype(sfnt(&tables)).is_none());
    }

    /// Enciphered as Type 1 programs are, behind four bytes that count for nothing.
    fn encipher(plain: &[u8], mut key: u16) -> Vec<u8> {
        let cipher = |byte: &u8| {
            let out = byte ^ key.to_be_bytes()[0];
            key = (u16::from(out).wrapping_add(key))
                .wrapping_mul(52845)
                .wrapping_add(22719);
            out
        };
        b"\0\0\0\0".iter().chain(plain).map(cipher).collect()
    }

    /// A Type 1 program: `head` before `eexec`, and glyphs with their programs behind `gap`.
    fn type1(head: &str, gap: &str, glyphs: &[(&str, &[u8])]) -> Vec<u8> {
        let mut private = b"dup /Private 8 dict dup begin /lenIV 4 def ".to_vec();
        private.extend(format!("2 index /CharStrings {} dict dup begin\n", glyphs.len()).into_bytes());
        for (name, program) in glyphs {
            let program = encipher(program, 4330);
            private.extend([format!("/{name} {} RD ", program.len()).as_bytes(), &program, b" ND\n"].concat());
        }
        private.extend(b"end end readonly put mark currentfile closefile ");
        [
            b"%!PS-AdobeFont-1.0: P\n",
            head.as_bytes(),
            b" currentfile eexec",
            gap.as_bytes(),
            &encipher(&private, 55665),
        ]
        .concat()
    }

    const MATRIX: &str = "/FontMatrix [0.001 0 0 0.001 0 0] readonly def";

    fn named(program: Option<Program>) -> Option<Named> {
        if let Some(Program::Named(named)) = program {
            Some(named)
        } else {
            None
        }
    }

    #[test]
    fn type1_programs() {
        // `0 100 hsbw endchar`, and one that goes wrong behind its width: an accented letter without its parts.
        let plain: &[u8] = &[139, 239, 13, 14];
        let accented: &[u8] = &[139, 239, 13, 139, 139, 139, 204, 205, 12, 6];
        let read = |head: &str, gap: &str| {
            let glyphs = [(".notdef", plain), ("A", plain), ("B", accented), ("C", &[14][..])];
            named(Program::read(Format::Type1, type1(head, gap, &glyphs)))
        };
        let own = "/Encoding 256 array 0 1 255 {1 index exch /.notdef put} for";
        for (matrix, encoding, code, expected) in [
            (MATRIX, "/Encoding StandardEncoding def", 65, Some(("A", 100.0))),
            (MATRIX, "/Encoding StandardEncoding def", 66, Some(("B", 100.0))),
            (MATRIX, "/Encoding StandardEncoding def", 67, Some(("C", -1.0))),
            (MATRIX, "", 65, None),
            (
                MATRIX,
                &format!("{own} dup 7 /A put dup 8#10 /B put dup x /C put readonly def"),
                7,
                Some(("A", 100.0)),
            ),
            (
                MATRIX,
                &format!("{own} dup 7 /A put dup 8#10 /B put dup x /C put readonly def"),
                8,
                Some(("B", 100.0)),
            ),
            (
                MATRIX,
                &format!("{own} dup (x) /A put def"),
                0,
                Some((".notdef", 100.0)),
            ),
            // The last of two counts.
            (
                MATRIX,
                &format!("{own} dup 65 /B put def /Encoding StandardEncoding def"),
                65,
                Some(("A", 100.0)),
            ),
            (
                "/FontMatrix [0.0025 0 0 0.0025 0 0] def",
                "/Encoding StandardEncoding def",
                65,
                Some(("A", 250.0)),
            ),
        ] {
            let program = read(&format!("{matrix} {encoding}"), "\n").unwrap();
            assert_eq!(program.code(code), expected, "{matrix} {encoding} {code}");
        }
        let program = read(MATRIX, "\n").unwrap();
        assert!(program.has("A") && !program.has("Z"));
        assert!((program.width("Z") + 1.0).abs() < 0.01);
        // A blank before the enciphered part, and what is none.
        assert!(read(MATRIX, "\n\x0C").is_some());
        assert!(read(MATRIX, "\nx").is_none());
        for data in [
            &b"%!PS"[..],
            b"%!PS eexec\n0a1b2c",
            b"\x80\x01 eexec\n1234zz",
            b"%!PS eexec\nzzzzzz",
        ] {
            assert!(Program::read(Format::Type1, data.to_vec()).is_none());
        }
        assert_eq!(
            [
                first_of_matrix(b"/FontMatrix"),
                first_of_matrix(b"/FontMatrix [x"),
                first_of_matrix(b"")
            ],
            [None; 3]
        );
    }

    /// The widths of the private part `text`, where `{…}` stands for a program of that many bytes, enciphered.
    fn private(text: &str, programs: &[&[u8]]) -> Option<HashMap<String, f64>> {
        let mut data = Vec::new();
        let mut programs = programs.iter();
        for (n, part) in text.split('@').enumerate() {
            let program = if n > 0 {
                programs.next().map(|p| p.to_vec())
            } else {
                None
            };
            data.extend(program.unwrap_or_default());
            data.extend(part.as_bytes());
        }
        Private::new(&data).widths()
    }

    #[test]
    fn the_private_part_of_a_type1_program() {
        let good = encipher(&[139, 239, 13, 14], 4330);
        let glyph = "/CharStrings 1 dict dup begin /A 8 RD @ ND end closefile";
        let read = |text: &str| private(text, &[&good, &good]).map(|widths| widths.get("A").copied());
        for (text, width) in [
            (glyph, Some(Some(100.0))),
            (&glyph.replace("RD", "-|"), Some(Some(100.0))),
            // Tokens of any kind may come before.
            (&format!("(a) ) 1.5 <41> {glyph}"), Some(Some(100.0))),
            (&format!("(never ended {glyph}"), None),
            (&format!("> {glyph}"), None),
            ("closefile", None),
            ("/CharStrings", None),
            ("/CharStrings /A def", None),
            (&format!("/CharStrings 0 closefile {glyph}"), None),
            // Fewer glyphs than stated, which only `end` can say.
            (&glyph.replace("Strings 1", "Strings 2"), Some(Some(100.0))),
            (&glyph.replace("Strings 1", "Strings 2").replace("end", "x"), None),
            ("/CharStrings 1 dict dup begin /A /B", None),
            (&glyph.replace('8', "800"), None),
            ("/CharStrings 1 dict dup begin /A 8 -", None),
            (&glyph.replace('8', "-8"), None),
            // Four bytes count for nothing, unless another number is stated.
            (&format!("/lenIV /x {glyph}"), Some(Some(100.0))),
            (&format!("/lenIV 99 {glyph}"), Some(None)),
            // Subroutines, one of which states the width.
            ("/Subrs 2 array dup 0 8 RD @ noaccess put dup 1 8 RD @ NP", None),
            (&format!("/Subrs 2 array x {glyph}"), Some(Some(100.0))),
        ] {
            assert_eq!(read(text), width, "{text}");
        }
        // `>` alone makes it unreadable wherever it stands before the end, and so does the data cut off.
        let whole =
            "/lenIV 4 /Subrs 1 array dup 0 8 RD @ noaccess put /CharStrings 1 dict dup begin /A 8 RD @ ND closefile";
        let words: Vec<&str> = whole.split(' ').collect();
        assert_eq!(read(whole), Some(Some(100.0)));
        for at in (0..words.len()).filter(|at| words[*at] != "@") {
            let mut words = words.clone();
            words[at] = ">";
            assert_eq!(read(&words.join(" ")), None, "{words:?}");
        }
        // veraPDF deciphers what is not enciphered too.
        let plain = private(
            &glyph.replace('8', "4").replacen('/', "/lenIV -1 def /", 1),
            &[&[139, 239, 13, 14]],
        );
        assert_ne!(plain.unwrap().get("A"), Some(&100.0));
        // A subroutine that begins with what looks like a blank: its data is taken to begin after that.
        let subroutine = [b" ".as_slice(), &good].concat();
        let calls = encipher(&[139, 10], 4330);
        let text = format!("/Subrs 1 array dup 0 8 RD @ NP {}", glyph.replace('8', "6"));
        assert_eq!(private(&text, &[&subroutine, &calls]).unwrap().get("A"), Some(&100.0));
    }

    #[test]
    fn widths_stated_by_type1_glyphs() {
        let subroutines = HashMap::from([(1, 7.0)]);
        let reader = Private {
            subroutines,
            ..Private::new(b"")
        };
        for (program, width) in [
            (&[][..], None),
            (&[13], None),
            (&[139, 13], Some(0.0)),
            (&[139, 247, 0, 13], Some(108.0)),
            (&[139, 251, 1, 13], Some(-109.0)),
            (&[139, 255, 0, 0, 1, 0, 13], Some(256.0)),
            (&[139, 255, 1], None),
            // `sbw`, whose second operand from the end it is.
            (&[139, 139, 149, 139, 12, 7], Some(10.0)),
            (&[140, 10], Some(7.0)),
            (&[141, 10, 149, 13], Some(10.0)),
            (&[139, 149, 141, 12, 12, 13], Some(5.0)),
            (&[149, 12, 12, 13], Some(10.0)),
            // What other operators take off the stack: 1, 2, 4 and 6 numbers, and none.
            (&[149, 139, 4, 13], Some(10.0)),
            (&[149, 139, 139, 1, 13], Some(10.0)),
            (&[149, 139, 139, 139, 139, 30, 13], Some(10.0)),
            (&[149, 139, 139, 139, 139, 139, 139, 8, 13], Some(10.0)),
            (&[149, 9, 13], Some(10.0)),
            (&[149, 139, 12, 17, 13], Some(10.0)),
            (&[149, 139, 139, 12, 33, 13], Some(10.0)),
            (&[149, 139, 139, 139, 139, 139, 12, 6, 13], Some(10.0)),
            (&[149, 139, 139, 139, 139, 139, 139, 12, 1, 13], Some(10.0)),
            (&[149, 12, 0, 13], Some(10.0)),
        ] {
            assert_eq!(reader.stated(program), width, "{program:?}");
        }
    }

    #[test]
    fn reals_in_a_cff_dict() {
        for (dict, good) in [
            (&[][..], true),
            (&[139, 12, 30, 247, 30, 28, 30, 30, 29, 30, 30, 30, 30, 5], true),
            // 0.5, -2.25E-3, 1E5
            (&[30, 0x0A, 0x5F, 30, 0xE2, 0xA2, 0x5C, 0x3F, 30, 0x1B, 0x5F], true),
            // Nothing, a sign, two points, and an exponent that never comes.
            (&[30, 0xFF], false),
            (&[30, 0xEF], false),
            (&[30, 0x1A, 0x1A, 0x1F], false),
            (&[30, 0x1B, 0xFF], false),
            (&[30, 0x1D], true),
        ] {
            assert_eq!(first_numbers(dict).is_some(), good, "{dict:?}");
        }
    }

    #[test]
    fn the_first_numbers_of_a_cff_dict() {
        // A FontMatrix of 0.00049, 0; then one operator for each other form of a number, and one without any.
        let dict = [
            &[30, 0xA0, 0x00, 0x49, 0xFF, 139, 12, 7][..],
            &[28, 0xFF, 0xFE, 1],
            &[29, 0xFF, 0xFF, 0xFF, 0xFD, 2],
            &[247, 1, 3, 251, 1, 4, 140, 5, 6],
        ];
        let found = [
            (0x0C07, 0.000_49),
            (1, -2.0),
            (2, -3.0),
            (3, 109.0),
            (4, -109.0),
            (5, 1.0),
        ];
        assert_eq!(first_numbers(&dict.concat()).unwrap(), found);
    }

    /// An INDEX of a CFF program.
    fn index(items: &[&[u8]]) -> Vec<u8> {
        if items.is_empty() {
            return vec![0, 0];
        }
        let mut out = [&words(&[u16::try_from(items.len()).unwrap()])[..], &[2]].concat();
        let mut at = 1;
        out.extend(words(&[at]));
        for item in items {
            at += u16::try_from(item.len()).unwrap();
            out.extend(words(&[at]));
        }
        [out, items.concat()].concat()
    }

    /// A CFF program with an encoding, a charset and these glyphs.
    fn compact(encoding: &[u8], charset: &[u8], glyphs: &[&[u8]]) -> Vec<u8> {
        let glyphs = index(glyphs);
        // Defaults: 500 wide, or 600 and what a glyph states.
        let private = [28, 1, 244, 20, 28, 2, 88, 21];
        let offset = |at: usize| [&[29][..], &number(at)].concat();
        let top = |start: usize| {
            let (charset_at, encoding_at) = (start, start + charset.len());
            let (glyphs_at, private_at) = (
                encoding_at + encoding.len(),
                encoding_at + encoding.len() + glyphs.len(),
            );
            let dict = [
                [offset(charset_at), vec![15]].concat(),
                [offset(encoding_at), vec![16]].concat(),
                [offset(glyphs_at), vec![17]].concat(),
                [offset(private.len()), offset(private_at), vec![18]].concat(),
            ];
            [
                &[1, 0, 4, 1][..],
                &index(&[b"P"]),
                &index(&[&dict.concat()]),
                &index(&[]),
                &index(&[]),
            ]
            .concat()
        };
        [&top(top(0).len())[..], charset, encoding, &glyphs, &private].concat()
    }

    #[test]
    fn compact_programs_with_names() {
        // `endchar`; `100 endchar`; a width and then an operator without its operands.
        let glyphs: [&[u8]; 4] = [&[14], &[239, 14], &[239, 14], &[239, 139, 21, 8, 10, 14]];
        // The charset: A, B, C, in all three formats.
        let charsets: [&[u8]; 3] = [&[0, 0, 34, 0, 35, 0, 36], &[1, 0, 34, 9], &[2, 0, 34, 0, 9]];
        let read =
            |encoding: &[u8], charset: &[u8]| named(Program::read(Format::Cff, compact(encoding, charset, &glyphs)));
        for charset in charsets {
            let program = read(&[0, 3, 70, 71, 72], charset).unwrap();
            for (code, name) in [(70, "A"), (71, "B"), (72, "C"), (9, "A")] {
                assert_eq!(program.code(code).map(|(name, _)| name), Some(name), "{code}");
            }
            assert_eq!(
                [0, 1, 9].map(|gid| program.glyph(gid)),
                [Some(500.0), Some(700.0), None]
            );
            assert_eq!((program.has("A"), program.has("Z")), (true, false));
            assert_eq!(
                (program.code(-1), program.code(256), program.glyph(-1)),
                (None, None, None)
            );
        }
        // Encodings in the second format, and with a supplement: code 90 for name 34, the 35th glyph, which is not there.
        let program = read(&[1, 2, 70, 1, 255, 1], charsets[0]).unwrap();
        assert_eq!(
            [70, 71, 255].map(|code| program.code(code).map(|(name, _)| name)),
            [Some("A"), Some("B"), Some("C")]
        );
        let program = read(&[0x80, 1, 70, 1, 90, 0, 34], charsets[0]).unwrap();
        assert_eq!(program.code(90), Some((".notdef", 500.0)));
        // A charset whose first range is enough.
        assert!(read(&[0, 0], &[1, 0, 34, 9, 0, 99, 1]).is_some());
    }

    #[test]
    fn broken_programs_do_no_harm() {
        let glyphs: [&[u8]; 2] = [&[14], &[239, 14]];
        let own = compact(&[0x80, 1, 70, 1, 90, 0, 34], &[1, 0, 34, 0], &glyphs);
        let first = type1(MATRIX, "\n", &[(".notdef", &[139, 239, 13, 14])]);
        for (format, whole) in [
            (Format::Cff, CFF.to_vec()),
            (Format::Cff, CID_CFF.to_vec()),
            (Format::Cff, own),
            (Format::Type1, first),
        ] {
            for at in 0..whole.len() {
                Program::read(format, whole.get(..at).unwrap().to_vec());
                for byte in [0, 1, 0x7F, 0xFF] {
                    let mut changed = whole.clone();
                    changed.splice(at..=at, [byte]);
                    Program::read(format, changed);
                }
            }
        }
    }

    #[test]
    fn glyphs_of_composite_fonts() {
        let identity = CMap::predefined("Identity-H").unwrap();
        let program = Program::read(Format::Cff, CID_CFF.to_vec()).unwrap();
        assert_eq!(
            [-1, 0, 2, 3].map(|cid| program.has_cid(cid, &None)),
            [false, false, true, false]
        );
        assert_eq!(program.code_width(3, &identity, &None, true), None);
        assert!(matches!(&program, Program::Keyed(keyed) if keyed.width(-1).is_none()));
        let program = Program::read(Format::Cff, CFF.to_vec()).unwrap();
        assert!(!program.has_cid(1, &None));
        assert_eq!(
            program.code_width(9, &identity, &None, true),
            None,
            "a subset lacks the glyph"
        );
        assert!(program.code_width(9, &identity, &None, false).is_some());
        let program = Program::TrueType(truetype(sfnt(&tables(&[], Vec::new()))).unwrap());
        assert_eq!(program.cids(&None), [0, 1, 2]);
        assert_eq!(program.cids(&Some(vec![0, 0, 0, 1, 0, 9, 0])), [1, 3]);
        assert!(!program.has_cid(-1, &None));
    }
}
