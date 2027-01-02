//! Fonts a file names and does not have: another takes its place, with the glyphs for the same text, each as wide as the
//! dictionary says, so that no line of text moves.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use hayro_font::StandardFont;
use read_fonts::ps::cff::CffFontRef;
use read_fonts::{FontRef, TableProvider};

use super::{
    Edit, Glyph, Plan, cff, name, numbers, own, plan, recode, set_differences, set_program, to_unicode, truetype,
};
use crate::common::encoding::Base;
use crate::common::sfnt;
use crate::document::{Dict, Form, Object, Value};
use crate::pdfa::fonts::program::{Format, Program};
use crate::pdfa::fonts::{Shown, names as glyph_names};
use crate::repair::draft::{Draft, Spot};

/// A font to embed.
#[derive(Clone, Debug)]
pub struct Font {
    /// Its names, each as [`plain`] has them.
    known: Vec<String>,
    /// The name it is embedded under.
    name: String,
    data: Vec<u8>,
    outlines: Outlines,
    /// Which glyph a text has.
    texts: HashMap<String, u16>,
    /// How wide each glyph is, for 1000 units an em.
    widths: Vec<f32>,
    /// The box around all glyphs, for 1000 units an em.
    bounds: [f64; 4],
}

#[derive(Clone, Debug)]
enum Outlines {
    TrueType,
    /// With the names of the glyphs.
    Cff(Vec<Vec<u8>>),
}

/// A font's name without what differs from one way to write it to another: the tag of a subset, blanks, and marks.
fn plain(name: &str) -> String {
    let name = match name.split_once('+') {
        Some((tag, name)) if tag.len() == 6 => name,
        _ => name,
    };
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// The built-in font that is as wide as the one `named`, letter for letter.
fn built_in(named: &str) -> Option<StandardFont> {
    use StandardFont as F;
    const FAMILIES: [(&str, [F; 4]); 6] = [
        (
            "arial",
            [
                F::Helvetica,
                F::HelveticaBold,
                F::HelveticaOblique,
                F::HelveticaBoldOblique,
            ],
        ),
        (
            "helvetica",
            [
                F::Helvetica,
                F::HelveticaBold,
                F::HelveticaOblique,
                F::HelveticaBoldOblique,
            ],
        ),
        (
            "timesnewroman",
            [F::TimesRoman, F::TimesBold, F::TimesItalic, F::TimesBoldItalic],
        ),
        (
            "times",
            [F::TimesRoman, F::TimesBold, F::TimesItalic, F::TimesBoldItalic],
        ),
        (
            "couriernew",
            [F::Courier, F::CourierBold, F::CourierOblique, F::CourierBoldOblique],
        ),
        (
            "courier",
            [F::Courier, F::CourierBold, F::CourierOblique, F::CourierBoldOblique],
        ),
    ];
    let named = plain(named);
    match named.as_str() {
        "symbol" | "symbolmt" => return Some(F::Symbol),
        "zapfdingbats" => return Some(F::ZapfDingBats),
        _ => {}
    }
    let (style, [regular, bold, italic, both]) = FAMILIES
        .iter()
        .find_map(|(family, fonts)| Some((named.strip_prefix(family)?, *fonts)))?;
    let style = style.strip_prefix("ps").unwrap_or(style);
    match style.strip_suffix("mt").unwrap_or(style) {
        "" | "roman" | "regular" | "normal" => Some(regular),
        "bold" => Some(bold),
        "italic" | "oblique" => Some(italic),
        "bolditalic" | "boldoblique" => Some(both),
        _ => None,
    }
}

/// The names of a font: those for `PostScript`, then its full ones.
fn names_of(font: &FontRef<'_>) -> Vec<String> {
    let table = font.name().ok();
    let named = |wanted: u16| {
        let records = table.iter().flat_map(|table| {
            let records = table.name_record().iter();
            records.filter_map(|record| {
                let name = record.string(table.string_data()).ok();
                name.map(|name| (record.name_id(), name))
            })
        });
        records
            .filter(move |(id, _)| id.to_u16() == wanted)
            .map(|(_, name)| name.to_string())
    };
    [6, 4].into_iter().flat_map(named).collect()
}

/// `names` as [`plain`] has them, but for those with letters that leaves out: a bold font whose name says so in Russian
/// would be the regular one.
fn known<'a>(names: impl IntoIterator<Item = &'a String>) -> Vec<String> {
    let names = names.into_iter().filter(|name| name.is_ascii()).map(|name| plain(name));
    names.filter(|name| !name.is_empty()).collect()
}

impl Font {
    /// Read a TrueType or OpenType font.
    ///
    /// # Errors
    /// When it cannot be read, or its maker does not let it be embedded.
    pub fn read(data: &[u8]) -> Result<Self, &'static str> {
        const UNREADABLE: &str = "not a TrueType or OpenType font";
        /// The bit of `OS/2` `fsType` for a font that may not be embedded.
        const RESTRICTED: u16 = 2;
        let font = FontRef::new(data).map_err(|_| UNREADABLE)?;
        if font.os2().is_ok_and(|os2| os2.fs_type() & 0xF == RESTRICTED) {
            return Err("its licence bits say that it may not be embedded");
        }
        font.name().map_err(|_| UNREADABLE)?;
        let given = names_of(&font);
        let name = given
            .first()
            .map(|name| name.replace(' ', ""))
            .ok_or("it has no name")?;
        let cmap = font.cmap().map_err(|_| UNREADABLE)?;
        let gid = |c: char| {
            let gid = cmap.map_codepoint(c).and_then(|gid| u16::try_from(gid.to_u32()).ok());
            Some(c.to_string()).zip(gid)
        };
        let texts = ('\0'..='\u{2FFFF}').filter_map(gid).collect();
        let (format, own) = match sfnt::table(data, *b"CFF ") {
            Some(table) => (Format::Cff, table.to_vec()),
            None => (Format::TrueType, data.to_owned()),
        };
        Self::made(name, format, own, Some(texts)).map(|font| Self {
            known: known(&given),
            ..font
        })
    }

    /// Read the fonts in `data`, a font or a collection of them, that have a name of `wanted`, however that is written.
    #[must_use]
    pub fn named(data: &[u8], wanted: &BTreeSet<String>) -> Vec<Result<Self, &'static str>> {
        let wanted = known(wanted);
        let is_wanted = |font: &FontRef<'_>| known(&names_of(font)).iter().any(|name| wanted.contains(name));
        let fonts = sfnt::fonts(data).filter(is_wanted);
        let alone = fonts.map(|font| sfnt::alone(&font, Vec::new()));
        alone.map(|font| Self::read(&font.unwrap_or_default())).collect()
    }

    fn made(
        name: String,
        format: Format,
        data: Vec<u8>,
        texts: Option<HashMap<String, u16>>,
    ) -> Result<Self, &'static str> {
        const UNREADABLE: &str = "its outlines cannot be read";
        let read = Program::read(format, data.clone()).ok_or(UNREADABLE)?;
        let (outlines, widths, bounds) = match read {
            Program::Keyed(_) => return Err("it has numbers for glyph names, which is not supported"),
            Program::TrueType(program) => {
                let font = FontRef::new(&data)
                    .and_then(|font| font.head())
                    .map_err(|_| UNREADABLE)?;
                let em = f64::from(font.units_per_em().max(1));
                let bounds = [font.x_min(), font.y_min(), font.x_max(), font.y_max()];
                (
                    Outlines::TrueType,
                    (0..program.count).map(|gid| program.glyph_width(gid)).collect(),
                    bounds.map(|n| f64::from(n) * 1000.0 / em),
                )
            }
            Program::Named(program) => {
                let font = CffFontRef::new_cff(&data, 0, None).ok();
                let of = font.and_then(|font| font.metadata()).map_or_default(|of| of.bbox());
                let bounds = [of.x_min, of.y_min, of.x_max, of.y_max].map(read_fonts::types::Fixed::to_f64);
                (Outlines::Cff(cff::names(&data)), program.glyphs, bounds)
            }
        };
        let mut texts = texts.unwrap_or_default();
        if let Outlines::Cff(names) = &outlines {
            for (gid, name) in (0..).zip(names) {
                if let Some(text) = glyph_names::text(&String::from_utf8_lossy(name)) {
                    texts.entry(text).or_insert(gid);
                }
            }
        }
        // Texts that look the same.
        for (text, like) in [
            ("\u{A0}", " "),
            ("\u{AD}", "-"),
            ("\u{2010}", "-"),
            ("\u{2011}", "-"),
            ("\u{B5}", "\u{3BC}"),
            ("\u{3BC}", "\u{B5}"),
            ("\u{2126}", "\u{3A9}"),
            ("\u{2206}", "\u{394}"),
            ("\u{2219}", "\u{B7}"),
            ("\u{2215}", "/"),
        ] {
            if let Some(gid) = texts.get(like).copied() {
                texts.entry(text.to_owned()).or_insert(gid);
            }
        }
        Ok(Self {
            known: Vec::new(),
            name,
            data,
            outlines,
            texts,
            widths,
            bounds,
        })
    }

    /// The glyph for `name`, or for `text`.
    fn find(&self, name: Option<&str>, text: Option<&str>) -> Option<u16> {
        let named = match (&self.outlines, name) {
            (Outlines::Cff(names), Some(name)) => names.iter().position(|n| n == name.as_bytes()),
            _ => None,
        };
        let named = named.and_then(|gid| u16::try_from(gid).ok());
        named.or_else(|| self.texts.get(text?).copied()).filter(|gid| *gid != 0)
    }

    fn width(&self, gid: u16) -> f64 {
        self.widths.get(usize::from(gid)).copied().unwrap_or_default().into()
    }
}

/// The glyphs the codes of the two symbol fonts have (ISO 32000-1, D.5 and D.6), written as in `/Differences`.
const SYMBOL: &str = "32 space exclam universal numbersign existential percent ampersand suchthat parenleft parenright \
    asteriskmath plus comma minus period slash zero one two three four five six seven eight nine colon \
    semicolon less equal greater question congruent Alpha Beta Chi Delta Epsilon Phi Gamma Eta Iota theta1 \
    Kappa Lambda Mu Nu Omicron Pi Theta Rho Sigma Tau Upsilon sigma1 Omega Xi Psi Zeta bracketleft therefore \
    bracketright perpendicular underscore radicalex alpha beta chi delta epsilon phi gamma eta iota phi1 \
    kappa lambda mu nu omicron pi theta rho sigma tau upsilon omega1 omega xi psi zeta braceleft bar \
    braceright similar 160 Euro Upsilon1 minute lessequal fraction infinity florin club diamond heart spade \
    arrowboth arrowleft arrowup arrowright arrowdown degree plusminus second greaterequal multiply \
    proportional partialdiff bullet divide notequal equivalence approxequal ellipsis arrowvertex arrowhorizex \
    carriagereturn aleph Ifraktur Rfraktur weierstrass circlemultiply circleplus emptyset intersection union \
    propersuperset reflexsuperset notsubset propersubset reflexsubset element notelement angle gradient \
    registerserif copyrightserif trademarkserif product radical dotmath logicalnot logicaland logicalor \
    arrowdblboth arrowdblleft arrowdblup arrowdblright arrowdbldown lozenge angleleft registersans \
    copyrightsans trademarksans summation parenlefttp parenleftex parenleftbt bracketlefttp bracketleftex \
    bracketleftbt bracelefttp braceleftmid braceleftbt braceex 241 angleright integral integraltp integralex \
    integralbt parenrighttp parenrightex parenrightbt bracketrighttp bracketrightex bracketrightbt \
    bracerighttp bracerightmid bracerightbt";

const DINGBATS: &str = "32 space a1 a2 a202 a3 a4 a5 a119 a118 a117 a11 a12 a13 a14 a15 a16 a105 a17 a18 a19 a20 a21 a22 a23 a24 \
    a25 a26 a27 a28 a6 a7 a8 a9 a10 a29 a30 a31 a32 a33 a34 a35 a36 a37 a38 a39 a40 a41 a42 a43 a44 a45 a46 \
    a47 a48 a49 a50 a51 a52 a53 a54 a55 a56 a57 a58 a59 a60 a61 a62 a63 a64 a65 a66 a67 a68 a69 a70 a71 a72 \
    a73 a74 a203 a75 a204 a76 a77 a78 a79 a81 a82 a83 a84 a97 a98 a99 a100 128 a89 a90 a93 a94 a91 a92 a205 \
    a85 a206 a86 a87 a88 a95 a96 161 a101 a102 a103 a104 a106 a107 a108 a112 a111 a110 a109 a120 a121 a122 \
    a123 a124 a125 a126 a127 a128 a129 a130 a131 a132 a133 a134 a135 a136 a137 a138 a139 a140 a141 a142 a143 \
    a144 a145 a146 a147 a148 a149 a150 a151 a152 a153 a154 a155 a156 a157 a158 a159 a160 a161 a163 a164 a196 \
    a165 a192 a166 a167 a168 a169 a170 a171 a172 a173 a162 a174 a175 a176 a177 a178 a179 a193 a180 a199 a181 \
    a200 a182 241 a201 a183 a184 a197 a185 a194 a198 a186 a195 a187 a188 a189 a190 a191";

/// The glyph `code` has in one of these tables.
fn symbol(table: &'static str, code: i32) -> Option<&'static str> {
    let mut next = 0;
    table.split(' ').find(|word| {
        if let Ok(first) = word.parse() {
            next = first;
            return false;
        }
        next += 1;
        next - 1 == code
    })
}

/// Whether nothing is to be seen for a code with this glyph name and text.
fn is_blank(name: Option<&str>, text: Option<&str>) -> bool {
    matches!(name, Some(".notdef" | ".null" | "nonmarkingreturn"))
        || text.is_some_and(|text| {
            text.chars()
                .all(|c| c.is_control() || c.is_whitespace() || c == '\u{200B}')
        })
}

/// `codes` of a simple font that says no more of some, with the glyphs and texts readers take them to have.
fn assumed(codes: &[Shown], fallback: Base) -> Vec<Shown> {
    let codes = codes.iter().map(|shown| {
        let own = || {
            u8::try_from(shown.code)
                .ok()
                .map(|code| glyph_names::base_name(fallback, code))
        };
        let glyph = shown.glyph.clone().or_else(own);
        let text = shown
            .text
            .clone()
            .or_else(|| glyph.as_deref().and_then(glyph_names::text));
        Shown {
            glyph,
            text,
            ..shown.clone()
        }
    });
    codes.collect()
}

/// The names the file has for the font at `font`: its own, and that of the font it is made of, which lacks the name of the
/// encoding.
pub(super) fn names(draft: &Draft, font: &Spot) -> Vec<String> {
    let spots = [font.clone(), own(draft, font)];
    let names = spots.iter().filter_map(|spot| draft.name(spot, b"BaseFont"));
    names.map(|name| String::from_utf8_lossy(name).into_owned()).collect()
}

/// Embed another font for the one at `font`, which shows `codes` and has no program.
pub(super) fn mend(draft: &mut Draft, font: &Spot, codes: &[Shown], given: &[Font]) {
    let base = String::from_utf8_lossy(draft.name(font, b"BaseFont").unwrap_or_default()).into_owned();
    let names = known(&names(draft, font));
    let own_font = given
        .iter()
        .find(|font| names.iter().any(|name| font.known.contains(name)));
    let own_font = own_font.cloned();
    let standard = built_in(&base);
    let symbols = match standard.filter(|_| own_font.is_none()) {
        Some(StandardFont::Symbol) => Some(SYMBOL),
        Some(StandardFont::ZapfDingBats) => Some(DINGBATS),
        _ => None,
    };
    let codes = &match draft.name(font, b"Subtype") {
        Some(b"Type0") => codes.to_vec(),
        _ if symbols.is_some() => codes.to_vec(),
        Some(b"TrueType") => assumed(codes, Base::WinAnsi),
        _ => assumed(codes, Base::Standard),
    };
    let blank = |shown: &Shown| is_blank(shown.glyph.as_deref(), shown.text.as_deref());
    let seen = codes.iter().any(|shown| shown.visible && !blank(shown));
    let standard = standard.or((!seen).then_some(StandardFont::Helvetica));
    let made = || {
        let standard = standard?;
        let data = standard.get_font_data().0.as_ref().as_ref().to_vec();
        Font::made(standard.postscript_name().to_owned(), Format::Cff, data, None).ok()
    };
    let Some(face) = own_font.clone().or_else(made) else {
        let texts = codes
            .iter()
            .filter(|shown| shown.visible && !blank(shown))
            .filter_map(|shown| shown.text.as_deref());
        let sample: String = texts.take(20).collect();
        let sample = if sample.is_empty() {
            sample
        } else {
            format!(", for text with \u{201C}{sample}\u{201D},")
        };
        draft.refuse(format!(
            "the font {base}{sample} is not in the file; give it with --font FILE or --font-dir DIR to have it embedded"
        ));
        return;
    };
    let composite = draft.name(font, b"Subtype") == Some(b"Type0");
    let done = if composite {
        composite_font(draft, font, codes, &face)
    } else {
        simple_font(draft, font, codes, &face, symbols)
    };
    match done {
        Err(lacking) => draft.refuse(format!("the font {base} is not in the file, and {lacking}")),
        Ok(()) => draft.note(
            "6.2.11.4.1",
            match own_font {
                Some(font) => format!(
                    "the font {base}, which is not in the file, is embedded: {}, as given",
                    font.name
                ),
                None => format!(
                    "the font {base}, which is not in the file, is replaced: by the one built in for {}",
                    face.name
                ),
            },
        ),
    }
}

/// The glyph of each of `codes`, with what `width` the dictionary states, if it does. What is not there is an error.
fn matched(
    codes: &[Shown],
    face: &Font,
    glyph: &dyn Fn(&Shown) -> Option<u16>,
    width: &dyn Fn(&Shown) -> Option<f64>,
) -> Result<Vec<Shown>, String> {
    let space = face.find(Some("space"), Some(" "));
    let mut lacking: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for shown in codes {
        let blank = !shown.visible || is_blank(shown.glyph.as_deref(), shown.text.as_deref());
        let gid = glyph(shown).or(space.filter(|_| blank));
        if gid.is_none() {
            lacking.push(match (&shown.text, &shown.glyph) {
                (Some(text), _) => format!("\u{201C}{text}\u{201D}"),
                (None, Some(name)) => format!("the glyph {name}"),
                (None, None) => format!("the code {}, whose text the file does not say", shown.code),
            });
        }
        let gid = gid.unwrap_or(0);
        out.push(Shown {
            gid: Some(gid),
            present: true,
            width: face.width(gid),
            stated: width(shown).unwrap_or_else(|| face.width(gid)),
            ..shown.clone()
        });
    }
    if lacking.is_empty() {
        return Ok(out);
    }
    let more = lacking.len().saturating_sub(5);
    lacking.truncate(5);
    let more = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    Err(format!(
        "{} has no {}{more}; give the font with --font FILE",
        face.name,
        lacking.join(", ")
    ))
}

/// The program with the edits `codes` need, and the glyph each of them has in the end.
fn fitted(face: &Font, codes: &[Shown]) -> Option<(Vec<u8>, BTreeMap<i32, u16>)> {
    let Plan { edits, moved } = plan(codes, |shown| Ok(Glyph::Index(shown.gid.unwrap_or(0))));
    let edit = |edits: &[Edit]| match face.outlines {
        _ if edits.is_empty() => Some((face.data.clone(), Vec::new())),
        Outlines::TrueType => truetype::edit(&face.data, edits),
        Outlines::Cff(_) => cff::edit(&face.data, edits),
    };
    let (data, glyphs) = edit(&edits)?;
    let glyph = |shown: &Shown| {
        let moved = moved.get(&shown.code).and_then(|at| glyphs.get(*at));
        (shown.code, moved.map(Glyph::index).or(shown.gid).unwrap_or(0))
    };
    let glyphs = codes.iter().map(glyph).collect();
    Some((data, glyphs))
}

const UNFIT: &str = "the one to replace it cannot be edited";

/// Name the font at `font` after `face`, and describe it if nothing does.
fn describe(draft: &mut Draft, font: &Spot, face: &Font, symbolic: bool) {
    let own = draft.get(font, b"FontDescriptor").and_then(|d| draft.dict(&d)).cloned();
    let own = own.unwrap_or_else(|| {
        let [left, bottom, right, top] = face.bounds;
        let real = |n: f64| Value::Real(n.round());
        let slant = if face.name.ends_with("Oblique") || face.name.ends_with("Italic") {
            -12.0
        } else {
            0.0
        };
        let entries: Vec<(&[u8], Value)> = vec![
            (b"Type", name(b"FontDescriptor")),
            (b"FontBBox", numbers(&[left, bottom, right, top])),
            (b"Ascent", real(top)),
            (b"Descent", real(bottom)),
            (b"CapHeight", real(top)),
            (b"ItalicAngle", real(slant)),
            (b"StemV", real(if face.name.contains("Bold") { 140.0 } else { 80.0 })),
        ];
        let entries = entries
            .into_iter()
            .map(|(key, value)| (key.to_vec(), Object::from(value)));
        Dict::from_entries(entries.collect())
    });
    let spot = Spot::object(draft.add(Value::Dict(own)));
    let flags = draft.integer(&spot, b"Flags").unwrap_or(0);
    let flags = if symbolic {
        (flags | super::SYMBOLIC) & !super::NONSYMBOLIC
    } else {
        (flags | super::NONSYMBOLIC) & !super::SYMBOLIC
    };
    draft.set(&spot, b"Flags", Value::Integer(flags));
    draft.set(&spot, b"FontName", name(face.name.as_bytes()));
    draft.set(font, b"FontDescriptor", super::reference(spot.num));
    draft.set(font, b"BaseFont", name(face.name.as_bytes()));
}

fn simple_font(
    draft: &mut Draft,
    font: &Spot,
    codes: &[Shown],
    face: &Font,
    symbols: Option<&'static str>,
) -> Result<(), String> {
    // Readers go by the codes of the two symbol fonts where the names a file gives are none of theirs.
    let glyph = |shown: &Shown| {
        let found = face.find(shown.glyph.as_deref(), shown.text.as_deref());
        found.or_else(|| face.find(symbol(symbols?, shown.code), None))
    };
    let list = draft.get(font, b"Widths").map_or_default(|w| draft.numbers(&w));
    let first = draft.integer(font, b"FirstChar").unwrap_or(0);
    let missing = draft
        .get(font, b"FontDescriptor")
        .and_then(|d| draft.get(&d, b"MissingWidth"))
        .and_then(|width| draft.at(&width))
        .and_then(Object::number);
    let listed = |code: i64| {
        usize::try_from(code.saturating_sub(first))
            .ok()
            .and_then(|at| list.get(at))
            .copied()
    };
    let codes = matched(codes, face, &glyph, &|shown| {
        listed(shown.code.into()).or(missing.filter(|width| *width > 0.0))
    })?;
    let (data, glyphs) = fitted(face, &codes).ok_or(UNFIT)?;

    // The widths there are, and those of the codes that had none.
    let mut widths: BTreeMap<i64, f64> = (0..256).filter_map(|code| Some(code).zip(listed(code))).collect();
    for shown in &codes {
        widths.entry(shown.code.into()).or_insert(shown.stated);
    }
    if widths.is_empty() {
        // Only empty text is set in it.
        widths.insert(32, face.width(face.find(Some("space"), Some(" ")).unwrap_or(0)));
    }
    let mut codes_with = widths.keys().copied();
    let first = codes_with.next().unwrap_or(0);
    let end = codes_with.next_back().unwrap_or(first);
    let all: Vec<f64> = (first..=end)
        .map(|code| widths.get(&code).copied().unwrap_or(0.0))
        .collect();
    draft.set(font, b"FirstChar", Value::Integer(first));
    draft.set(font, b"LastChar", Value::Integer(end));
    draft.set(font, b"Widths", numbers(&all));
    if let Outlines::Cff(_) = &face.outlines {
        describe(draft, font, face, symbols.is_some());
        draft.set(font, b"Subtype", name(b"Type1"));
        set_program(draft, font, b"FontFile3", vec![(b"Subtype", name(b"Type1C"))], &data);
        // A copy's name is in the program only.
        let all = cff::names(&data);
        if codes.iter().any(|shown| {
            shown
                .glyph
                .as_deref()
                .is_some_and(|name| !all.iter().any(|n| n == name.as_bytes()))
        }) {
            to_unicode(draft, font, &codes);
        }
        draft.remove(font, b"Encoding");
        let named = glyphs
            .iter()
            .map(|(code, gid)| (*code, all.get(usize::from(*gid)).cloned().unwrap_or_default()));
        set_differences(draft, font, named.collect());
    } else {
        let glyphs: Vec<(u8, u16)> = glyphs
            .iter()
            .filter_map(|(code, gid)| u8::try_from(*code).ok().zip(Some(*gid)))
            .collect();
        let data = truetype::with_codes(&data, &glyphs);
        describe(draft, font, face, true);
        draft.set(font, b"Subtype", name(b"TrueType"));
        to_unicode(draft, font, &codes);
        draft.remove(font, b"Encoding");
        let length = i64::try_from(data.len()).unwrap_or_default();
        set_program(
            draft,
            font,
            b"FontFile2",
            vec![(b"Length1", Value::Integer(length))],
            &data,
        );
    }
    Ok(())
}

fn composite_font(draft: &mut Draft, font: &Spot, codes: &[Shown], face: &Font) -> Result<(), String> {
    // ponytail: the new CMap has codes of two bytes only; those of older encodings of Chinese, Japanese and Korean mix lengths.
    let encoding = draft
        .get(font, b"Encoding")
        .and_then(|e| draft.at(&e))
        .and_then(Object::name);
    let encoding = String::from_utf8_lossy(encoding.unwrap_or_default()).into_owned();
    if !(encoding.starts_with("Identity-") || encoding.contains("UCS2") || encoding.contains("UTF16")) {
        return Err(format!("text encoded with {encoding} cannot be given another font"));
    }
    let glyph = |shown: &Shown| face.find(None, shown.text.as_deref());
    let codes = matched(codes, face, &glyph, &|shown| Some(shown.stated))?;
    let (data, cids) = fitted(face, &codes).ok_or(UNFIT)?;

    // Others may share the descendant.
    let descendant = own(draft, font);
    let copy = draft.at(&descendant).map_or(Value::Null, |d| d.value.clone());
    let own = Spot::object(draft.add(copy));
    draft.set(
        font,
        b"DescendantFonts",
        Value::Array(vec![super::reference(own.num).into()]),
    );
    describe(draft, &own, face, true);
    draft.set(font, b"BaseFont", name(face.name.as_bytes()));
    if let Outlines::Cff(_) = face.outlines {
        draft.set(&own, b"Subtype", name(b"CIDFontType0"));
        draft.remove(&own, b"CIDToGIDMap");
        set_program(
            draft,
            &own,
            b"FontFile3",
            vec![(b"Subtype", name(b"CIDFontType0C"))],
            &data,
        );
    } else {
        draft.set(&own, b"Subtype", name(b"CIDFontType2"));
        draft.set(&own, b"CIDToGIDMap", name(b"Identity"));
        let length = i64::try_from(data.len()).unwrap_or_default();
        set_program(
            draft,
            &own,
            b"FontFile2",
            vec![(b"Length1", Value::Integer(length))],
            &data,
        );
    }
    let text = |text: &[u8]| Value::String(text.to_vec(), Form::Literal);
    let system = vec![
        (b"Registry".to_vec(), text(b"Adobe").into()),
        (b"Ordering".to_vec(), text(b"Identity").into()),
        (b"Supplement".to_vec(), Value::Integer(0).into()),
    ];
    draft.set(&own, b"CIDSystemInfo", Value::Dict(Dict::from_entries(system)));
    let widths = codes.iter().flat_map(|shown| {
        let cid = cids.get(&shown.code).copied().unwrap_or_default();
        [Value::Integer(cid.into()).into(), numbers(&[shown.stated]).into()]
    });
    draft.set(&own, b"W", Value::Array(widths.collect()));
    recode(draft, font, &own, &cids, true);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::lengths;
    use super::*;
    use crate::pdfa::fonts::tests::{CFF_OTF, TTF, cmap, page};
    use crate::repair::Options;
    use crate::repair::testing::{Made, made, made_with, options, refused, refused_with};

    const CID_OTF: &[u8] = include_bytes!("../../../../tests/fixtures/fonts/proof-cid.otf");

    /// A page that shows `text` in the font `entries` describe, `more` being its objects from 8 on.
    fn shows(text: &str, entries: &str, more: &[&str]) -> Vec<u8> {
        let mut objects = vec![(5, format!("<< /Type /Font {entries} >>").into_bytes())];
        objects.extend((8..).zip(more.iter().map(|body| body.as_bytes().to_vec())));
        page(&format!("{text} Tj"), objects)
    }

    fn composite(text: &str, encoding: &str, base: &str, own: &str, map: &str) -> Vec<u8> {
        let font = format!(
            "<< /Type /Font /Subtype /Type0 /BaseFont /{base} /Encoding /{encoding} /DescendantFonts [8 0 R] /ToUnicode 9 0 R >>"
        );
        let own = format!(
            "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /{base} /CIDToGIDMap /Identity /CIDSystemInfo \
             << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> {own} >>"
        );
        page(
            &format!("{text} Tj"),
            vec![(5, font.into()), (8, own.into()), (9, cmap("", map))],
        )
    }

    /// The program, with the names of another: its own has too few.
    fn named(program: &[u8]) -> Vec<u8> {
        let names = sfnt::table(TTF, *b"name").map(<[u8]>::to_vec);
        sfnt::with_tables(program, vec![(*b"name", names)]).unwrap()
    }

    /// Give a font, under this name.
    fn given(base: &str, program: &[u8]) -> Options {
        let mut font = Font::read(&named(program)).unwrap();
        font.known = vec![plain(base)];
        Options {
            fonts: vec![font],
            ..options("2b")
        }
    }

    fn replaced(made: &Made, base: &str, by: &str) {
        made.did(&[&format!(
            "6.2.11.4.1 the font {base}, which is not in the file, is replaced: by the one built in for {by}"
        )]);
    }

    #[test]
    fn a_font_is_found_by_its_very_name() {
        let own = names_of(&FontRef::new(TTF).unwrap());
        let wanted = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
        let found = |data: &[u8], names: &[&str]| Font::named(data, &wanted(names));
        assert_eq!(found(TTF, &["Garamond", "ABCDEF+*"]).len(), 0);
        let name = format!("ABCDEF+{}", own[0].replace(' ', ""));
        found(TTF, &[&name]).remove(0).unwrap();
        let names = ["Own Font \u{416}", "Own Font, Bold", "-"].map(str::to_owned);
        assert_eq!(known(&names), ["ownfontbold"]);
        // In a collection: its table offsets count from the start of the file.
        let mut face = TTF.to_vec();
        let count = usize::from(u16::from_be_bytes([TTF[4], TTF[5]]));
        for record in face[12..12 + 16 * count].as_chunks_mut::<16>().0 {
            let offset = u32::from_be_bytes(record[8..12].try_into().unwrap()) + 16;
            record[8..12].copy_from_slice(&offset.to_be_bytes());
        }
        let head = b"ttcf\0\x01\0\0\0\0\0\x01\0\0\0\x10";
        let several = [head.as_slice(), &face].concat();
        let font = found(&several, &[&name]).remove(0).unwrap();
        assert_eq!(
            (&font.name, font.widths.len()),
            (&own[0].replace(' ', ""), Font::read(TTF).unwrap().widths.len())
        );
        assert_eq!(found(b"no font", &[&name]).len(), 0);
    }

    #[test]
    fn a_font_made_of_another_is_known_by_that_ones_name_too() {
        let map = "1 beginbfchar <0041> <0041> endbfchar";
        let file = composite("<0041>", "Identity-H", "Own-Identity-H", "", map);
        let file = String::from_utf8(file).unwrap().replace(
            "/CIDFontType2 /BaseFont /Own-Identity-H",
            "/CIDFontType2 /BaseFont /Own           ",
        );
        let flavour = options("2b").flavour;
        let missing = crate::repair::missing_fonts(file.as_bytes(), flavour);
        assert_eq!(missing.iter().collect::<Vec<_>>(), ["Own", "Own-Identity-H"]);
        assert!(crate::repair::missing_fonts(b"none", flavour).is_empty());
        let mut options = given("Own", TTF);
        options.fonts[0].texts.insert("A".to_owned(), 1);
        made_with(file.as_bytes(), &options).did(&["the font Own-Identity-H, which is not in the file, is embedded"]);
    }

    #[test]
    fn a_common_font_is_known_by_its_names() {
        use StandardFont as F;
        for (name, font) in [
            ("ArialMT", Some(F::Helvetica)),
            ("ABCDEF+Arial,Bold", Some(F::HelveticaBold)),
            ("Helvetica-BoldOblique", Some(F::HelveticaBoldOblique)),
            ("TimesNewRomanPS-ItalicMT", Some(F::TimesItalic)),
            ("Times-Roman", Some(F::TimesRoman)),
            ("Courier New", Some(F::Courier)),
            ("SymbolMT", Some(F::Symbol)),
            ("ZapfDingbats", Some(F::ZapfDingBats)),
            ("Arial Narrow", None),
            ("Garamond", None),
        ] {
            let name_of = |font: StandardFont| font.postscript_name();
            assert_eq!(built_in(name).map(name_of), font.map(name_of), "{name}");
        }
    }

    #[test]
    fn a_common_font_is_replaced_by_one_as_wide() {
        let made = made(&shows("(A\\225)", "/Subtype /TrueType /BaseFont /Arial,Bold", &[]));
        replaced(&made, "Arial,Bold", "Helvetica-Bold");
        made.has(&[
            "/BaseFont /Helvetica-Bold",
            "/Subtype /Type1C",
            "/Flags 32",
            "/StemV 140",
            "/FirstChar 65",
        ]);
        let made = self::made(&shows("(A)", "/Subtype /TrueType /BaseFont /Arial,Italic", &[]));
        made.has(&["/BaseFont /Helvetica-Oblique", "/ItalicAngle -12"]);
        // The widths a file gives stay, and the descriptor there is.
        let given = "/Subtype /Type1 /BaseFont /Times-Italic /FirstChar 65 /LastChar 65 /Widths [500] \
                     /FontDescriptor 8 0 R";
        let described = "<< /Type /FontDescriptor /FontName /Times-Italic /Flags 4 /StemV 7 /MissingWidth 300 >>";
        let kept = made_with(&shows("(AB)", given, &[described]), &options("2b"));
        kept.has(&["/StemV 7", "/Widths [500.0 300.0]", "/FontName /Times-Italic"]);
        // Names of the file's own, for glyphs the font knows by their text.
        let named = "/Subtype /Type1 /BaseFont /Courier /Encoding << /Differences [65 /uni0041 /g] >> /ToUnicode 8 0 R";
        let map = "<< /Length 88 >>\nstream\nbegincmap 1 begincodespacerange <00> <FF> endcodespacerange \
                   1 beginbfchar <42> <00AD> endbfchar \nendstream";
        replaced(
            &made_with(&shows("(AB)", named, &[map]), &options("2b")),
            "Courier",
            "Courier",
        );
    }

    /// The two symbol fonts have encodings of their own.
    #[test]
    fn a_symbol_font_goes_by_its_own_codes() {
        for (table, first, last) in [(SYMBOL, "space", "bracerightbt"), (DINGBATS, "space", "a191")] {
            assert_eq!((symbol(table, 32), symbol(table, 254)), (Some(first), Some(last)));
            assert_eq!(symbol(table, 31), None);
        }
        for (base, name) in [("Symbol", "/alpha"), ("ZapfDingbats", "/a60")] {
            let made = made(&shows("(a)", &format!("/Subtype /Type1 /BaseFont /{base}"), &[]));
            made.did(&["is replaced: by the one built in"]).has(&[name, "/Flags 4"]);
        }
    }

    #[test]
    fn a_composite_font_is_given_codes_for_its_texts() {
        let map = "2 beginbfchar <0041> <0041> <0042> <00420043> endbfchar";
        for encoding in ["Identity-H", "UniGB-UCS2-H"] {
            let made = made(&composite("<0041>", encoding, "ArialMT", "/DW 500", map));
            replaced(&made, "ArialMT", "Helvetica");
            made.has(&["/Subtype /CIDFontType0C", "/Subtype /CIDFontType0/"])
                .lacks(&["/CIDToGIDMap"]);
        }
        let file = composite("<0041>", "Identity-H", "Own", "/DW 500", map);
        made_with(&file, &given("Own", TTF)).has(&["/CIDToGIDMap /Identity", "/FontFile2"]);
        assert_eq!(
            refused(&composite("<8141>", "90ms-RKSJ-H", "ArialMT", "", map)),
            "the font ArialMT is not in the file, and text encoded with 90ms-RKSJ-H cannot be given another font"
        );
        let lacking = refused(&composite("<00410042>", "Identity-H", "ArialMT", "", map));
        assert!(
            lacking.contains("Helvetica has no \u{201C}BC\u{201D}; give the font with --font FILE"),
            "{lacking}"
        );
    }

    #[test]
    fn a_font_that_is_not_known_is_asked_for() {
        let file = shows("(Hi)", "/Subtype /Type1 /BaseFont /ABCDEF+Own-Font", &[]);
        assert_eq!(
            refused(&file),
            "the font ABCDEF+Own-Font, for text with \u{201C}Hi\u{201D}, is not in the file; give it with --font FILE \
             or --font-dir DIR to have it embedded"
        );
        for program in [TTF, CFF_OTF] {
            let text = if program == TTF { "(A\\000)" } else { "(AB)" };
            let file = shows(text, "/Subtype /Type1 /BaseFont /ABCDEF+Own-Font", &[]);
            made_with(&file, &given("Own Font", program))
                .did(&["the font ABCDEF+Own-Font, which is not in the file, is embedded: ProofBox, as given"]);
        }
        let other = given("Another", TTF);
        assert!(refused_with(&file, &other).contains("give it with --font FILE"));
        // One without the table that says how many glyphs there are.
        let endless = sfnt::with_tables(&named(TTF), vec![(*b"maxp", None)]).unwrap();
        let wide = "/Subtype /Type1 /BaseFont /Own /FirstChar 65 /LastChar 65 /Widths [900]";
        let identity = "/ToUnicode /Identity-H /Encoding /Identity-H /DescendantFonts [8 0 R]";
        let identity = format!("/Subtype /Type0 /BaseFont /Own {identity}");
        let own = "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Own /DW 900 >>";
        for file in [shows("(A)", wide, &[]), shows("<0041>", &identity, &[own])] {
            assert!(refused_with(&file, &given("Own", &endless)).ends_with(UNFIT));
            made_with(&file, &given("Own", TTF)).did(&["is embedded: ProofBox"]);
        }
        // One glyph for two codes with different widths.
        let two = "/Subtype /Type1 /BaseFont /Own /FirstChar 65 /LastChar 66 /Widths [600 900] /Encoding << /Differences [66 /A] >>";
        made_with(&shows("(AB)", two, &[]), &given("Own", TTF)).did(&["is embedded: ProofBox"]);
        // Nothing is known of what these codes say.
        let file = composite("<0041>", "Identity-H", "Own", "", "");
        assert!(refused(&file).starts_with("the font Own is not in the file; give"));
        assert!(refused_with(&file, &given("Own", TTF)).contains("no the code 65, whose text the file does not say"));
        // Blanks alone need no font of their own.
        let file = shows("( )", "/Subtype /Type1 /BaseFont /Own", &[]);
        replaced(&made(&file), "Own", "Helvetica");
        let file = shows("()", "/Subtype /Type1 /BaseFont /Own", &[]);
        made(&file);
    }

    #[test]
    fn what_a_replacement_lacks_is_listed() {
        let names = "/Encoding << /Differences [65 /uni4E00 /own /uni4E01 /uni4E02 /uni4E03 /uni4E04 /uni4E05] >>";
        let font = format!("/Subtype /Type1 /BaseFont /Helvetica {names}");
        let why = refused(&shows("(ABCDEFG)", &font, &[]));
        assert!(
            why.contains("Helvetica has no \u{201C}\u{4E00}\u{201D}, the glyph own, "),
            "{why}"
        );
        assert!(why.ends_with(" and 2 more; give the font with --font FILE"), "{why}");
    }

    #[test]
    fn a_font_file_is_read_or_refused() {
        assert_eq!(Font::read(b"none").unwrap_err(), "not a TrueType or OpenType font");
        assert_eq!(
            Font::read(&named(CID_OTF)).unwrap_err(),
            "it has numbers for glyph names, which is not supported"
        );
        let with =
            |tag: &[u8; 4], table: Option<Vec<u8>>| Font::read(&sfnt::with_tables(TTF, vec![(*tag, table)]).unwrap());
        let mut restricted = sfnt::table(TTF, *b"OS/2").unwrap().to_vec();
        restricted[9] = 2;
        assert_eq!(
            with(b"OS/2", Some(restricted)).unwrap_err(),
            "its licence bits say that it may not be embedded"
        );
        assert!(with(b"OS/2", None).is_ok());
        let head = sfnt::table(TTF, *b"head").unwrap()[..30].to_vec();
        assert_eq!(with(b"head", Some(head)).unwrap_err(), "its outlines cannot be read");
        assert_eq!(with(b"name", Some(vec![0; 6])).unwrap_err(), "it has no name");
        for tag in [b"name", b"cmap", b"hmtx"] {
            assert!(with(tag, None).is_err(), "{tag:?}");
        }
        for program in [named(TTF), named(CFF_OTF)] {
            for end in lengths(program.len()) {
                let _ = Font::read(&program[..end]);
            }
        }
    }
}
