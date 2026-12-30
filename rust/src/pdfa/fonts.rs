//! The font layer of the model: fonts, their programs, `CMaps` and the glyphs shown.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use self::cmap::{CMap, Spans};
use self::program::{Format, Program, ToGlyph};
use super::cos::{Cos, Name, latin1};
use super::expr::Val;
use super::graphics::Mark;
use super::{Cx, Link, Node, Thing, interactive};
use crate::common::encoding::Base;
use crate::document::{Object, Value};
use crate::syntax::lexer::{self, Kind, name_bytes};

pub(crate) mod cmap;
pub(crate) mod names;
pub(crate) mod program;

/// How long a chain of `/UseCMap` is followed.
const CHAIN: usize = 16;

/// The fonts a standard Type 1 font can be, which need no program.
const STANDARD: [&str; 14] = [
    "Courier",
    "Courier-Bold",
    "Courier-BoldOblique",
    "Courier-Oblique",
    "Helvetica",
    "Helvetica-Bold",
    "Helvetica-BoldOblique",
    "Helvetica-Oblique",
    "Symbol",
    "Times-Bold",
    "Times-BoldItalic",
    "Times-Italic",
    "Times-Roman",
    "ZapfDingbats",
];

/// `value` as a font, if its subtype is one veraPDF knows.
pub(crate) fn known(value: Cos<'_>) -> Option<Cos<'_>> {
    let kind = value.name_at("Subtype").filter(|_| value.is_dict())?;
    matches!(kind.as_str(), "Type0" | "Type1" | "MMType1" | "TrueType" | "Type3").then_some(value)
}

pub(crate) fn is_type3(font: &Cos<'_>) -> bool {
    font.name_at("Subtype").as_deref() == Some("Type3")
}

/// What tells a dictionary from every other.
type Place = *const Object;

/// Font programs by their stream's object number; `None` for one that cannot be read.
type Programs = HashMap<(Option<u32>, Format), Option<Rc<Program>>>;

/// What the font nodes of one run share.
#[derive(Default)]
pub(crate) struct Shared<'a> {
    fonts: RefCell<HashMap<Place, Rc<Font<'a>>>>,
    programs: RefCell<Programs>,
    /// By name, or by the stream's object number.
    cmaps: RefCell<HashMap<String, Option<Rc<CMap>>>>,
    /// How TrueType programs name their codes: see [`Table`].
    tables: RefCell<HashMap<TableKey, Rc<Table>>>,
    /// The fonts text was shown in so far, and the rendering modes.
    used: RefCell<HashSet<(Place, i64)>>,
    /// The codes shown in each font, each with whether it is ever shown to be seen: for the rules that are looked at
    /// last, and for `repair`.
    shown: RefCell<HashMap<Place, BTreeMap<i32, bool>>>,
    uses: Cell<u32>,
}

/// A font as the resources of one page, form or graphics state give it.
///
/// veraPDF makes a font anew for each of them, but opens the program only when it first makes a node of the font in a
/// rendering mode, and then marks only the one it has at hand. So the glyphs of a font that is first used on page 1
/// are not looked up in its program on page 2, unless page 2 is the first to use a rendering mode.
pub(crate) struct Use<'a> {
    id: u32,
    pub(crate) font: Cos<'a>,
    /// Whether its glyphs are looked up in the program.
    opened: Cell<bool>,
}

impl<'a> Use<'a> {
    pub(crate) fn new(cx: &Cx<'a>, font: Cos<'a>) -> Rc<Self> {
        let id = cx.fonts.uses.get();
        cx.fonts.uses.set(id + 1);
        Rc::new(Self {
            id,
            font,
            opened: Cell::new(false),
        })
    }
}

/// The glyph names of a font's `/Encoding`.
#[derive(Default)]
struct Encoding {
    base: Option<Base>,
    differences: HashMap<i64, String>,
}

impl Encoding {
    fn read(value: Option<Cos<'_>>) -> Self {
        let Some(value) = value.filter(|v| !v.is_stream()) else {
            return Self::default();
        };
        let named = value
            .name()
            .or_else(|| value.name_at("BaseEncoding"))
            .unwrap_or_default();
        // `StandardEncoding` is not a base encoding for veraPDF, here.
        let base = Base::named(named.as_bytes()).filter(|base| *base != Base::Standard);
        let mut differences = HashMap::new();
        let mut code = 0;
        for item in value.get("Differences").map_or_default(|d| d.items()) {
            match item.object.value {
                Value::Integer(n) => code = n,
                Value::Name(_) if code != -1 => {
                    differences.extend(item.name().map(|name| (code, name)));
                    code = code.saturating_add(1);
                }
                _ => {}
            }
        }
        Self { base, differences }
    }

    fn name(&self, code: i32) -> Option<String> {
        // Codes of simple fonts are bytes.
        let base = || Some(names::base_name(self.base?, u8::try_from(code).unwrap_or_default()));
        self.differences.get(&code.into()).cloned().or_else(base)
    }
}

/// The glyph names by which codes are looked up in a TrueType program that is not symbolic.
///
/// veraPDF keeps them with the program, and takes fonts to share a program when all of [`TableKey`] is the same. So of
/// fonts that share one and have encodings of their own in their dictionaries, the first decides for all.
struct Table {
    names: Encoding,
    /// Whether the `/Encoding` is a name.
    named: bool,
    /// veraPDF gives up on a program with an encoding it cannot use.
    usable: bool,
}

/// The object numbers of the program and of the `/Encoding`.
type TableKey = (Option<u32>, Option<u32>);

impl Table {
    fn read(encoding: Cos<'_>) -> Self {
        let name = encoding.name();
        let usable = name.as_ref().map_or(encoding.is_dict(), |n| {
            n == "MacRomanEncoding" || n == "WinAnsiEncoding"
        });
        Self {
            names: Encoding::read(Some(encoding)),
            named: name.is_some(),
            usable,
        }
    }

    fn name(&self, code: i32) -> String {
        let base = |base| names::base_name(base, u8::try_from(code).unwrap_or_default());
        let name = self.names.differences.get(&code.into()).cloned();
        let name = name.unwrap_or_else(|| base(self.names.base.unwrap_or(Base::Standard)));
        if name == ".notdef" && !self.named {
            base(Base::Standard)
        } else {
            name
        }
    }
}

/// What a font's `/ToUnicode` is.
enum ToUnicode {
    None,
    /// Every code is its own character.
    Identity,
    Map(Rc<CMap>),
}

/// The widths a composite font states, by CID.
#[derive(Default)]
struct Widths {
    single: HashMap<i64, f64>,
    ranges: Spans<f64>,
    default: f64,
}

/// What only a composite font has.
struct Composite {
    cmap: Option<Rc<CMap>>,
    /// The `CMap` from its codes, or its CIDs, to Unicode.
    collection: Collection,
    widths: Widths,
    to_glyph: ToGlyph,
}

/// Where a composite font without a `/ToUnicode` finds text, by its character collection.
enum Collection {
    None,
    /// By code: its `/Encoding` is an identity.
    Codes(Rc<CMap>),
    Cids(Rc<CMap>),
    /// All of it has some.
    Any,
}

/// What a font has and says, read once.
struct Font<'a> {
    dict: Cos<'a>,
    kind: String,
    /// The dictionary that describes it: its own, or its descendant's. veraPDF reads a Type 0 font's `/BaseFont` and
    /// `/Type` from its descendant too.
    own: Option<Cos<'a>>,
    name: Option<String>,
    descriptor: Option<Cos<'a>>,
    symbolic: bool,
    /// `None` without a program, `Some(None)` with one that cannot be read.
    #[expect(clippy::option_option, reason = "see `program`")]
    program: Option<Option<Rc<Program>>>,
    encoding: Encoding,
    /// Without one, codes are looked up in a TrueType program as they are.
    table: Option<Rc<Table>>,
    to_unicode: ToUnicode,
    composite: Option<Composite>,
    glyphs: RefCell<HashMap<i32, Rc<Facts>>>,
}

/// What a font has and says for one code.
struct Facts {
    name: Option<String>,
    present: bool,
    /// Its width in the program, and in the font's dictionary.
    width: f64,
    stated: f64,
    unicode: Option<String>,
    /// Whether that text has a character of a private use area.
    private: bool,
}

/// The predefined `CMap` `name`.
fn predefined(cx: &Cx<'_>, name: &str) -> Option<Rc<CMap>> {
    let key = format!("/{name}");
    if let Some(known) = cx.fonts.cmaps.borrow().get(&key) {
        return known.clone();
    }
    let map = CMap::predefined(name).map(Rc::new);
    cx.fonts.cmaps.borrow_mut().insert(key, map.clone());
    map
}

/// The `CMap` a name or a stream is.
fn read_cmap(cx: &Cx<'_>, value: &Cos<'_>, chain: usize) -> Option<Rc<CMap>> {
    if let Some(name) = value.name() {
        return predefined(cx, &name);
    }
    let num = value.num.filter(|_| value.is_stream())?;
    if let Some(known) = cx.fonts.cmaps.borrow().get(&num.to_string()) {
        return known.clone();
    }
    let data = value.data();
    let mut map = CMap::read(&data, &|name| predefined(cx, name));
    let base = value.get("UseCMap").filter(|_| chain < CHAIN);
    map.build_on(base.and_then(|base| read_cmap(cx, &base, chain + 1)));
    let map = Some(Rc::new(map));
    cx.fonts.cmaps.borrow_mut().insert(num.to_string(), map.clone());
    map
}

/// The name a `CMap` goes by: its own, or the `/CMapName` of its stream.
fn cmap_name(value: &Cos<'_>) -> String {
    value
        .name()
        .or_else(|| value.name_at("CMapName").filter(|_| value.is_stream()))
        .unwrap_or_default()
}

fn to_unicode(cx: &Cx<'_>, font: &Cos<'_>) -> ToUnicode {
    let Some(value) = font.get("ToUnicode") else {
        return ToUnicode::None;
    };
    if cmap_name(&value).starts_with("Identity-") {
        return ToUnicode::Identity;
    }
    read_cmap(cx, &value, 0).map_or(ToUnicode::None, ToUnicode::Map)
}

/// A character collection: its registry, ordering and supplement.
type System = (Option<String>, Option<String>, i64);

/// A `/CIDSystemInfo`.
fn system(value: Option<Cos<'_>>) -> System {
    let text = |key: &str| value?.get(key)?.text();
    (
        text("Registry"),
        text("Ordering"),
        value.and_then(|v| v.get("Supplement")?.int()).unwrap_or(0),
    )
}

/// The character collection of the `CMap` `value`.
fn cmap_system(cx: &Cx<'_>, value: &Cos<'_>) -> System {
    if let Some(name) = value.name() {
        return cmap::collection(&name, cx.flavour.part).map_or((None, None, 0), |(ordering, supplement)| {
            (Some("Adobe".to_owned()), Some(ordering.to_owned()), supplement)
        });
    }
    let info = value.get("CIDSystemInfo");
    system(info.and_then(|info| {
        if info.object.array().is_some() {
            info.at(0)
        } else {
            Some(info)
        }
    }))
}

impl Widths {
    fn read(font: &Cos<'_>) -> Self {
        let mut out = Self {
            default: font.get("DW").and_then(|w| w.object.number()).unwrap_or(1000.0),
            ..Self::default()
        };
        let Some(list) = font.get("W") else {
            return out;
        };
        let mut ranges = Vec::new();
        let mut place = 0;
        while let (Some(first), Some(next)) = (list.at(place).and_then(|n| n.int()), list.at(place + 1)) {
            place += 2;
            if let Some(widths) = next.object.array() {
                for (cid, width) in (first..).zip(widths) {
                    out.single.extend(font.doc.number(width).map(|width| (cid, width)));
                }
            } else if let Value::Integer(last) = next.object.value {
                let Some(width) = list.at(place).and_then(|w| w.object.number()) else {
                    break;
                };
                ranges.push((first, last, width));
                place += 1;
            }
        }
        // The first range that has a CID counts, and painting lets the last.
        for (first, last, width) in ranges.into_iter().rev() {
            out.ranges.paint(first, last, width);
        }
        out
    }

    fn of(&self, cid: i64) -> f64 {
        self.single
            .get(&cid)
            .or_else(|| self.ranges.at(cid))
            .copied()
            .unwrap_or(self.default)
    }
}

impl Composite {
    fn read(cx: &Cx<'_>, font: &Cos<'_>, own: Option<&Cos<'_>>) -> Self {
        let encoding = font.get("Encoding");
        let map = own.and_then(|own| own.get("CIDToGIDMap")).filter(Cos::is_stream);
        Self {
            cmap: encoding.and_then(|e| read_cmap(cx, &e, 0)),
            collection: encoding.map_or(Collection::None, |e| {
                let identity = matches!(cmap_name(&e).as_str(), "Identity-H" | "Identity-V");
                let (registry, ordering, _) = if identity {
                    system(own.and_then(|own| own.get("CIDSystemInfo")))
                } else {
                    cmap_system(cx, &e)
                };
                let (registry, ordering) = (registry.unwrap_or_default(), ordering.unwrap_or_default());
                if registry == "Adobe" && ordering == "KR" {
                    // ponytail: hayro-cmap has no Adobe-KR-UCS2, so all of its CIDs count as having text
                    return Collection::Any;
                }
                let kind = if identity { Collection::Codes } else { Collection::Cids };
                predefined(cx, &format!("{registry}-{ordering}-UCS2")).map_or(Collection::None, kind)
            }),
            widths: own.map_or_else(
                || Widths {
                    default: 1000.0,
                    ..Widths::default()
                },
                Widths::read,
            ),
            to_glyph: map.filter(Cos::is_stream).map(|m| m.data()),
        }
    }

    fn cid(&self, code: i32) -> i32 {
        self.cmap.as_ref().and_then(|map| map.cid(code)).unwrap_or(0)
    }

    fn unicode(&self, code: i32) -> Option<String> {
        match &self.collection {
            Collection::None => None,
            Collection::Codes(map) => map.unicode(code),
            Collection::Cids(map) => map.unicode(self.cid(code)),
            Collection::Any => Some(" ".to_owned()),
        }
    }
}

/// The program of the font `own`, and how it is read.
fn program_file<'a>(own: &Cos<'a>, descriptor: Option<&Cos<'a>>) -> Option<(Cos<'a>, Format)> {
    let file = |key: &str| descriptor?.get(key).filter(Cos::is_stream);
    let kind = own.name_at("Subtype").unwrap_or_default();
    let compact = || {
        // veraPDF fails on a font without a name here, and takes it to have no program.
        let file = file("FontFile3").filter(|_| own.name_at("BaseFont").is_some())?;
        let format = match (kind.as_str(), file.name_at("Subtype").as_deref()) {
            ("TrueType", _) | ("CIDFontType2", Some("OpenType")) => Format::TrueType,
            ("Type1" | "MMType1", Some("Type1C")) => Format::Cff,
            (_, Some("OpenType")) => Format::OpenTypeCff,
            ("Type1" | "MMType1", _) => return None,
            (_, Some("CIDFontType0C")) => Format::Cff,
            _ => return None,
        };
        Some((file, format))
    };
    let first = match kind.as_str() {
        "Type1" | "MMType1" => file("FontFile").map(|f| (f, Format::Type1)),
        "TrueType" | "CIDFontType2" => file("FontFile2").map(|f| (f, Format::TrueType)),
        _ => None,
    };
    first.or_else(compact)
}

/// The program of the font `own`.
#[expect(
    clippy::option_option,
    reason = "no program is not the same as one that cannot be read"
)]
fn program(cx: &Cx<'_>, own: &Cos<'_>, descriptor: Option<&Cos<'_>>) -> Option<Option<Rc<Program>>> {
    let (file, format) = program_file(own, descriptor)?;
    let key = (file.num, format);
    if let Some(known) = cx.fonts.programs.borrow().get(&key) {
        return Some(known.clone());
    }
    let read = Program::read(format, file.data()).map(Rc::new);
    cx.fonts.programs.borrow_mut().insert(key, read.clone());
    Some(read)
}

/// Whether veraPDF takes a font's name for a subset's: six characters before the first `+`, if there is one.
fn is_subset(name: &str) -> bool {
    name.split('+').next().is_some_and(|tag| tag.chars().count() == 6)
}

impl<'a> Font<'a> {
    fn of(cx: &Cx<'a>, dict: Cos<'a>) -> Rc<Self> {
        let place = std::ptr::from_ref(dict.object);
        if let Some(known) = cx.fonts.fonts.borrow().get(&place) {
            return known.clone();
        }
        let font = Rc::new(Self::read(cx, dict));
        cx.fonts.fonts.borrow_mut().insert(place, font.clone());
        font
    }

    fn read(cx: &Cx<'a>, dict: Cos<'a>) -> Self {
        let kind = dict.name_at("Subtype").unwrap_or_default();
        let composite = kind == "Type0";
        let own = if composite {
            dict.get("DescendantFonts").and_then(|d| d.at(0)).filter(Cos::is_dict)
        } else {
            Some(dict)
        };
        let named = own.and_then(|own| own.get(if kind == "Type3" { "Name" } else { "BaseFont" }));
        let name = named.and_then(|n| Some(String::from_utf8_lossy(n.object.name()?).into_owned()));
        let descriptor = own.and_then(|own| own.get("FontDescriptor")).filter(Cos::is_dict);
        let written = dict.get("Encoding");
        let mut encoding = if composite {
            Encoding::default()
        } else {
            Encoding::read(written)
        };
        let standard = kind == "Type1" || kind == "MMType1";
        if standard
            && descriptor.is_none_or(|d| d.keys().is_empty())
            && encoding.base.is_none()
            && name
                .as_deref()
                .is_some_and(|n| STANDARD.contains(&n) && n != "Symbol" && n != "ZapfDingbats")
        {
            encoding.base = Some(Base::Standard);
        }
        let symbolic = descriptor
            .and_then(|d| d.get("Flags")?.int())
            .is_some_and(|flags| flags & 4 != 0);
        let program = own
            .filter(|_| kind != "Type3")
            .and_then(|own| program(cx, &own, descriptor.as_ref()));
        let table = written.filter(|_| kind == "TrueType" && !symbolic).map(|encoding| {
            let file = |key: &str| descriptor?.get(key).filter(Cos::is_stream)?.num;
            let key = (file("FontFile2").or_else(|| file("FontFile3")), encoding.num);
            cx.fonts
                .tables
                .borrow_mut()
                .entry(key)
                .or_insert_with(|| Rc::new(Table::read(encoding)))
                .clone()
        });
        let usable = table.as_ref().is_none_or(|table| table.usable);
        Self {
            table,
            to_unicode: to_unicode(cx, &dict),
            composite: composite.then(|| Composite::read(cx, &dict, own.as_ref())),
            program: program.map(|read| read.filter(|_| usable)),
            dict,
            kind,
            own,
            name,
            descriptor,
            symbolic,
            encoding,
            glyphs: RefCell::default(),
        }
    }

    /// The value for `key` in the dictionary that describes it.
    fn get(&self, key: &str) -> Option<Cos<'a>> {
        self.own?.get(key)
    }

    fn place(&self) -> Place {
        std::ptr::from_ref(self.dict.object)
    }

    /// Its program, if it can be read.
    fn parsed(&self) -> Option<&Program> {
        self.program.as_ref()?.as_deref()
    }

    /// `/MissingWidth`, or 0.
    fn missing_width(&self) -> f64 {
        self.descriptor
            .and_then(|d| d.get("MissingWidth")?.object.number())
            .unwrap_or(0.0)
    }

    /// The width a simple font states for `code`.
    fn stated(&self, code: i32) -> f64 {
        let int = |key: &str| self.get(key).and_then(|n| n.int());
        let widths = self
            .get("Widths")
            .and_then(|w| w.object.array())
            .filter(|w| !w.is_empty());
        if let (Some(widths), Some(first), Some(last)) = (widths, int("FirstChar"), int("LastChar"))
            && (first..=last).contains(&code.into())
        {
            let place = usize::try_from(i64::from(code).saturating_sub(first)).ok();
            let width = place.and_then(|p| widths.get(p)).and_then(|w| self.dict.doc.number(w));
            return width.unwrap_or(0.0);
        }
        self.missing_width()
    }

    /// What it has and says for `code`.
    fn facts(&self, cx: &Cx<'a>, code: i32) -> Rc<Facts> {
        if let Some(known) = self.glyphs.borrow().get(&code) {
            return known.clone();
        }
        let (name, present, width, stated) = match (&self.composite, self.kind.as_str()) {
            (Some(font), _) => self.composite_glyph(font, code),
            (None, "Type3") => self.drawn_glyph(code),
            (None, "TrueType") => self.truetype_glyph(code),
            _ => self.type1_glyph(code),
        };
        let unicode = if matches!(cx.flavour.name, "1b" | "2b" | "3b") {
            None
        } else {
            self.unicode(cx, code)
        };
        let private = unicode.as_ref().is_some_and(|text| text.chars().any(is_private));
        let facts = Rc::new(Facts {
            name,
            present,
            width,
            stated,
            unicode,
            private,
        });
        self.glyphs.borrow_mut().insert(code, facts.clone());
        facts
    }

    fn composite_glyph(&self, font: &Composite, code: i32) -> (Option<String>, bool, f64, f64) {
        let stated = font.widths.of(font.cid(code).into());
        let (Some(program), Some(cmap)) = (self.parsed(), &font.cmap) else {
            return (None, false, 0.0, stated);
        };
        let present = program.has_code(code, cmap, &font.to_glyph);
        let subset = self.name.as_deref().is_some_and(is_subset);
        let width = program
            .code_width(code, cmap, &font.to_glyph, subset)
            .filter(|w| is_width(*w));
        let name = (!present).then(|| ".notdef".to_owned());
        (name, present, width.map_or(font.widths.default, f64::from), stated)
    }

    /// A glyph of a Type 3 font.
    fn drawn_glyph(&self, code: i32) -> (Option<String>, bool, f64, f64) {
        let name = self.encoding.name(code);
        let procedure = name
            .as_ref()
            .and_then(|name| self.get("CharProcs").and_then(|procs| procs.get(name)));
        let data = procedure.map(|p| p.data());
        // veraPDF: as the procedure states it, whatever the /FontMatrix is.
        let width = data.and_then(|data| drawn_width(&data)).filter(|w| is_width(*w));
        let missing = self.missing_width();
        (name, procedure.is_some(), width.unwrap_or(missing), self.stated(code))
    }

    fn truetype_glyph(&self, code: i32) -> (Option<String>, bool, f64, f64) {
        let table = self.table.as_ref().map(|table| table.name(code));
        let encoded = if self.symbolic { None } else { self.encoding.name(code) };
        let name = encoded.or_else(|| match &self.program {
            Some(_) if table.is_none() => Some(" ".to_owned()),
            Some(Some(_)) => table.clone(),
            None if code != 0 => None,
            _ => Some(".notdef".to_owned()),
        });
        let (present, width) = match (self.parsed(), u32::try_from(code)) {
            (Some(Program::TrueType(program)), Ok(code)) => (
                program.has(code, table.as_deref()),
                program.width(code, table.as_deref()),
            ),
            _ => (false, 0.0),
        };
        (name, present, width.into(), self.stated(code))
    }

    fn type1_glyph(&self, code: i32) -> (Option<String>, bool, f64, f64) {
        let name = self.encoding.name(code);
        let (present, width) = match self.parsed() {
            Some(Program::Named(program)) => {
                let named = name.as_deref().map(|name| (name, program.width(name)));
                let glyph = named.or_else(|| program.code(code));
                (
                    glyph.is_some_and(|(name, _)| program.has(name)),
                    glyph.map(|(_, width)| width),
                )
            }
            // A CID-keyed program has no names.
            _ => (false, Some(0.0)),
        };
        let width = width
            .filter(|w| is_width(*w))
            .map_or_else(|| self.missing_width(), f64::from);
        (name, present, width, self.stated(code))
    }

    /// The glyph the TrueType program of a composite font has for `code`.
    fn gid(&self, code: i32) -> Option<u16> {
        let Some(Program::TrueType(program)) = self.parsed() else {
            return None;
        };
        let font = self.composite.as_ref()?;
        program::mapped(&font.to_glyph, font.cid(code))
            .and_then(|gid| u16::try_from(gid).ok())
            .filter(|gid| *gid < program.count)
    }

    /// The text of `code`, whose glyph has this name, as far as the file says it: not what the rules ask for.
    fn text(&self, code: i32, name: Option<&str>) -> Option<String> {
        let named = name.and_then(names::text);
        let mapped = || match (&self.to_unicode, &self.composite) {
            (ToUnicode::Map(map), _) => map.unicode(code),
            (ToUnicode::Identity, _) => u32::try_from(code).ok().and_then(char::from_u32).map(String::from),
            (ToUnicode::None, Some(font)) if !matches!(font.collection, Collection::Any) => font.unicode(code),
            _ => None,
        };
        named.or_else(mapped).filter(|text| text != "\0")
    }

    /// The text of `code`; a space where veraPDF knows there is one, and not which.
    fn unicode(&self, cx: &Cx<'a>, code: i32) -> Option<String> {
        let mapped = match &self.to_unicode {
            ToUnicode::None => None,
            ToUnicode::Identity => Some(
                u32::try_from(code & 0xFFFF)
                    .ok()
                    .and_then(char::from_u32)
                    .unwrap_or('\u{FFFD}')
                    .to_string(),
            ),
            ToUnicode::Map(map) => map.unicode(code),
        };
        if mapped.is_some() {
            return mapped;
        }
        if let Some(font) = &self.composite {
            return font.unicode(code);
        }
        let first = cx.flavour.part == 1;
        if first && self.kind == "Type3" {
            return None;
        }
        let name = self.encoding.name(code).or_else(|| match self.parsed()? {
            Program::Named(program) => program.code(code).map(|(name, _)| name.to_owned()),
            Program::TrueType(_) => self.table.as_ref().map(|table| table.name(code)),
            Program::Keyed(_) => None,
        })?;
        let known = || " ".to_owned();
        if first && self.kind != "TrueType" {
            return names::unicode(&name).map(|_| known());
        }
        names::unicode(&name).or_else(|| names::is_dingbat(&name).then(known))
    }

    /// Whether the descriptor's `/CharSet` lists the glyphs the program has: all and only those, but in part 1 only
    /// those that are shown.
    fn charset_is_whole(&self, cx: &Cx<'a>) -> bool {
        let Some(Program::Named(program)) = self.parsed() else {
            return false;
        };
        let listed = names_in(
            &self
                .descriptor
                .and_then(|d| d.get("CharSet"))
                .and_then(|c| c.text())
                .unwrap_or_default(),
        );
        let has = |name: &String| program.widths.contains_key(name);
        if cx.flavour.part == 1 {
            let shown = cx.fonts.shown.borrow();
            let mut shown = shown
                .get(&self.place())
                .into_iter()
                .flatten()
                .filter_map(|(code, _)| self.encoding.name(*code));
            return !shown.any(|name| has(&name) && !listed.contains(&name));
        }
        let counted = |name: &&String| *name != ".notdef";
        let count = program.widths.len();
        (listed.len() == count || listed.len() + 1 == count)
            && listed.iter().filter(counted).all(has)
            && program.widths.keys().filter(counted).all(|name| listed.contains(name))
    }

    /// Whether the descriptor's `/CIDSet` lists the CIDs the program has, in the same sense.
    fn cidset_is_whole(&self, cx: &Cx<'a>) -> bool {
        let (Some(program), Some(font)) = (self.parsed(), &self.composite) else {
            return false;
        };
        let bytes = self.cid_set().map_or_default(|set| set.data());
        // veraPDF reads no more of it than this.
        let bytes = bytes.get(..16384).unwrap_or(&bytes);
        let listed = |cid: i32| {
            let byte = usize::try_from(cid / 8).ok().and_then(|at| bytes.get(at));
            byte.is_some_and(|byte| byte & (0x80 >> (cid % 8)) != 0)
        };
        let map = &font.to_glyph;
        if cx.flavour.part == 1 {
            let shown = cx.fonts.shown.borrow();
            let mut shown = shown
                .get(&self.place())
                .into_iter()
                .flatten()
                .map(|(code, _)| font.cid(*code));
            return !shown.any(|cid| cid != 0 && program.has_cid(cid, map) && !listed(cid));
        }
        let end = i32::try_from(bytes.len() * 8).unwrap_or(i32::MAX);
        program.cids(map).into_iter().all(|cid| cid == 0 || listed(cid))
            && (1..end).all(|cid| !listed(cid) || program.has_cid(cid, map))
    }

    fn cid_set(&self) -> Option<Cos<'a>> {
        self.descriptor?.get("CIDSet").filter(Cos::is_stream)
    }

    /// Whether every name in `/Differences` is in the Adobe Glyph List and the program has a (3,1) `cmap` for them.
    fn differences_are_unicode(&self) -> bool {
        let program = match (&self.program, self.parsed()) {
            (None, _) => return true,
            (_, Some(Program::TrueType(program))) => program,
            _ => return false,
        };
        let differences = self.dict.get("Encoding").and_then(|e| e.get("Differences"));
        program.has_cmap(3, 1)
            && differences
                .map_or_default(|d| d.items())
                .iter()
                .all(|item| item.name().is_none_or(|name| names::unicode(&name).is_some()))
    }

    /// What the rules on every font ask for.
    fn prop(&self, name: &str) -> Option<Val> {
        let file = |key: &str| self.descriptor?.get(key).filter(Cos::is_stream);
        let string = |key: &str| self.get(key).and_then(|v| v.name());
        Some(match name {
            "Subtype" => self.kind.clone().into(),
            "Type" => string("Type").unwrap_or_default().into(),
            "fontName" => self.name.clone().into(),
            "containsFontFile" => self.parsed().is_some().into(),
            "fontFileSubtype" => {
                let file = file("FontFile")
                    .or_else(|| file("FontFile2"))
                    .or_else(|| file("FontFile3"));
                file.and_then(|f| f.name_at("Subtype")).into()
            }
            "isSymbolic" => self.symbolic.into(),
            _ => return None,
        })
    }

    /// What the rules on simple fonts ask for besides.
    fn simple_prop(&self, name: &str, cx: &Cx<'a>) -> Option<Val> {
        let encoding = self.dict.get("Encoding");
        let int = |key: &str| self.get(key).and_then(|n| n.int());
        Some(match name {
            "isStandard" => {
                let named = self.name.as_deref().is_some_and(|n| STANDARD.contains(&n));
                (matches!(self.kind.as_str(), "Type1" | "MMType1") && self.program.is_none() && named).into()
            }
            "FirstChar" | "LastChar" => int(name).into(),
            "Widths_size" => self
                .get("Widths")
                .and_then(|w| w.object.array())
                .map(<[Object]>::len)
                .into(),
            "Encoding" => encoding
                .and_then(|e| e.name().or_else(|| e.name_at("BaseEncoding")))
                .into(),
            "containsDifferences" => encoding.is_some_and(|e| e.is_dict() && e.has("Differences")).into(),
            "differencesAreUnicodeCompliant" => self.differences_are_unicode().into(),
            "CharSet" => self.descriptor.and_then(|d| d.get("CharSet")?.text()).into(),
            "charSetListsAllGlyphs" => self.charset_is_whole(cx).into(),
            _ => return self.prop(name),
        })
    }

    /// What tells its node from others.
    fn id(&self, kind: &str) -> String {
        format!("{:p} {kind}", self.dict.object)
    }

    /// The links every font has.
    fn links(&self) -> Vec<Link<'a>> {
        let name = self.get(if self.kind == "Type3" { "Name" } else { "BaseFont" });
        let mut out: Vec<Link<'a>> = Vec::new();
        if let (Some(Program::TrueType(program)), "TrueType") = (self.parsed(), self.kind.as_str()) {
            let node = Thing::new("TrueTypeFontProgram")
                .prop("isSymbolic", self.symbolic)
                .prop("nrCmaps", program.cmaps())
                .prop("cmap30Present", program.has_cmap(3, 0))
                .prop("cmap31Present", program.has_cmap(3, 1))
                .prop("cmap10Present", program.has_cmap(1, 0));
            out.push(node.link());
        }
        let name = name.and_then(|name| name.object.name().map(shown_name));
        out.extend(name.map(|name| Rc::new(Name::new("CosUnicodeName", &name)) as Link<'a>));
        out
    }
}

/// The name of a font text is shown in, as veraPDF hands it to its check for UTF-8: decoded, and written as Latin-1 with `?`
/// for what that has not, so that a name with a letter such as `ü` fails however it is written.
pub(crate) fn shown_name(name: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(name);
    text.chars().map(|c| u8::try_from(c).unwrap_or(b'?')).collect()
}

/// Whether a program states this width: veraPDF writes -1 where one states none.
fn is_width(width: impl Into<f64>) -> bool {
    (width.into() + 1.0).abs() > f64::EPSILON
}

/// The tokens of `data`, up to a place that cannot be read; `lenient` as [`lexer::next`] has it.
fn tokens(data: &[u8], lenient: bool) -> impl Iterator<Item = Kind<'_>> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let token = lexer::next(data, at, lenient).ok()??;
        at = token.end;
        Some(token.kind)
    })
}

/// The names in a `/CharSet`.
fn names_in(text: &str) -> HashSet<String> {
    let data: Vec<u8> = text
        .chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
        .collect();
    let name = |token| {
        if let Kind::Name(raw) = token {
            Some(latin1(&name_bytes(raw)))
        } else {
            None
        }
    };
    tokens(&data, false).filter_map(name).collect()
}

/// The width a Type 3 glyph's procedure begins with: the first operand of its `d0` or `d1`.
fn drawn_width(data: &[u8]) -> Option<f64> {
    let first: Vec<Kind<'_>> = tokens(data, true).take(7).collect();
    if first.get(2) != Some(&Kind::Keyword(b"d0")) && first.get(6) != Some(&Kind::Keyword(b"d1")) {
        return None;
    }
    match first.first() {
        #[expect(clippy::cast_precision_loss, reason = "a width")]
        Some(Kind::Integer(width)) => Some(*width as f64),
        Some(Kind::Real(width)) => Some(*width),
        _ => None,
    }
}

/// Whether it is in one of Unicode's private use areas.
fn is_private(c: char) -> bool {
    matches!(c, '\u{E000}'..='\u{F8FF}' | '\u{F0000}'..='\u{FFFFD}' | '\u{100000}'..='\u{10FFFD}')
}

/// The glyph a Type 3 font shows for `code`.
pub(crate) fn type3_name(font: &Cos<'_>, code: u8) -> Option<String> {
    Encoding::read(font.get("Encoding")).name(code.into())
}

/// A Type 3 font's node; `glyphs` are the content streams of its glyphs.
pub(crate) fn type3<'a>(cx: &Cx<'a>, font: Cos<'a>, mode: i64, glyphs: Vec<Link<'a>>) -> Link<'a> {
    simple(Font::of(cx, font), "PDType3Font", mode, glyphs)
}

fn simple<'a>(font: Rc<Font<'a>>, kind: &'static str, mode: i64, glyphs: Vec<Link<'a>>) -> Link<'a> {
    let asked = font.clone();
    Thing::new(kind)
        .id(font.id(kind))
        .prop("renderingMode", mode)
        .ask(move |name, cx| asked.simple_prop(name, cx))
        .links(move |_| font.links().into_iter().chain(glyphs.iter().cloned()).collect())
        .link()
}

/// Any other font's node, for text shown in rendering mode `mode`.
pub(crate) fn font<'a>(cx: &Cx<'a>, font: Cos<'a>, mode: i64) -> Link<'a> {
    let font = Font::of(cx, font);
    match font.kind.as_str() {
        "Type0" => type0(font, mode),
        "TrueType" => simple(font, "PDTrueTypeFont", mode, Vec::new()),
        _ => simple(font, "PDType1Font", mode, Vec::new()),
    }
}

fn type0(font: Rc<Font<'_>>, mode: i64) -> Link<'_> {
    let asked = font.clone();
    Thing::new("PDType0Font")
        .id(font.id("PDType0Font"))
        .prop("renderingMode", mode)
        .ask(move |name, cx| {
            let encoding = asked.dict.get("Encoding");
            let own = || system(asked.get("CIDSystemInfo"));
            let map = || encoding.map_or((None, None, 0), |e| cmap_system(cx, &e));
            Some(match name {
                "cmapName" => encoding.map_or_default(|e| cmap_name(&e)).into(),
                "CIDFontRegistry" => own().0.into(),
                "CIDFontOrdering" => own().1.into(),
                "CIDFontSupplement" => own().2.into(),
                "CMapRegistry" => map().0.into(),
                "CMapOrdering" => map().1.into(),
                "CMapSupplement" => map().2.into(),
                _ => return asked.prop(name),
            })
        })
        .links(move |_| {
            let mut out = font.links();
            out.extend(font.own.map(|own| cid_font(font.clone(), own, mode)));
            out.extend(font.dict.get("Encoding").map(|e| cmap_node("PDCMap", e)));
            out
        })
        .link()
}

/// The node of the composite `font`'s descendant, `own`.
fn cid_font<'a>(font: Rc<Font<'a>>, own: Cos<'a>, mode: i64) -> Link<'a> {
    let asked = font.clone();
    Thing::new("PDCIDFont")
        .id(format!("{:p} PDCIDFont", own.object))
        .prop("renderingMode", mode)
        .ask(move |name, cx| {
            Some(match name {
                "Subtype" => own.name_at("Subtype").into(),
                "CIDToGIDMap" => {
                    let map = own.get("CIDToGIDMap");
                    let custom = map.filter(Cos::is_stream).map(|_| "Custom".to_owned());
                    custom.or_else(|| map?.name().filter(|n| n == "Identity")).into()
                }
                "containsCIDSet" => asked.cid_set().is_some().into(),
                "cidSetListsAllGlyphs" => asked.cidset_is_whole(cx).into(),
                _ => return asked.prop(name),
            })
        })
        .links(move |_| font.links())
        .link()
}

/// The node of a `CMap`, given as a name or a stream.
fn cmap_node<'a>(kind: &'static str, value: Cos<'a>) -> Link<'a> {
    let stream = value.is_stream();
    let node = if stream {
        Thing::of(kind, &value)
    } else {
        Thing::new(kind)
    };
    node.prop("CMapName", cmap_name(&value))
        .prop("containsEmbeddedFile", stream)
        .links(move |cx| {
            let used = value.get("UseCMap").map(|used| cmap_node("PDReferencedCMap", used));
            let map = read_cmap(cx, &value, 0).filter(|_| stream);
            let file = map.map(|map| {
                Thing::of("CMapFile", &value)
                    .prop("WMode", i64::from(map.mode))
                    .prop("dictWMode", value.get("WMode").and_then(|m| m.int()).unwrap_or(0))
                    .prop("maximalCID", i64::from(map.max_cid()))
                    .link()
            });
            used.into_iter().chain(file).collect()
        })
        .link()
}

/// Text being shown.
pub(crate) struct Show<'a, 'r> {
    pub(crate) font: &'r Rc<Use<'a>>,
    pub(crate) mode: i64,
    pub(crate) strings: &'r [&'r [u8]],
    /// The marked content it is in.
    pub(crate) mark: Option<&'r Rc<Mark<'a>>>,
    /// The page, form, pattern or font whose content shows it.
    pub(crate) owner: Cos<'a>,
}

/// The glyphs one content has nodes of: the font's use, the rendering mode, the code, whether the glyph is in marked
/// content, and whether that gives a glyph in a private use area another text.
pub(crate) type Met = HashSet<(u32, i64, i32, bool, bool)>;

/// The nodes of the glyphs shown that are not in `met` yet.
pub(crate) fn glyphs<'a>(cx: &Cx<'a>, show: &Show<'a, '_>, met: &mut Met) -> Vec<Link<'a>> {
    let font = Font::of(cx, show.font.font);
    // Only text shown opens a program, and all of a content is read before its glyphs are looked at.
    if cx.fonts.used.borrow_mut().insert((font.place(), show.mode)) {
        show.font.opened.set(true);
        // An empty string shows no code, and the rules ask for the font all the same.
        cx.fonts.shown.borrow_mut().entry(font.place()).or_default();
    }
    let codes: Vec<i32> = match &font.composite {
        Some(composite) => {
            let map = composite.cmap.as_deref();
            show.strings
                .iter()
                .filter_map(|text| Some(map?.codes(text)))
                .flatten()
                .collect()
        }
        None => show
            .strings
            .iter()
            .flat_map(|text| text.iter().map(|b| i32::from(*b)))
            .collect(),
    };
    let looks = matches!(cx.flavour.name, "2a" | "3a");
    let explained = OnceCell::new();
    let owner = |key: &str| show.owner.get(key).and_then(|n| n.int());
    let mut out: Vec<Link<'a>> = Vec::new();
    for code in codes {
        let explained = show.mark.is_some_and(|mark| {
            looks && font.facts(cx, code).private && *explained.get_or_init(|| has_actual_text(cx, mark, &show.owner))
        });
        if !met.insert((show.font.id, show.mode, code, show.mark.is_some(), explained)) {
            continue;
        }
        let mut shown = cx.fonts.shown.borrow_mut();
        *shown.entry(font.place()).or_default().entry(code).or_default() |= show.mode != 3;
        drop(shown);
        // Outside marked content veraPDF looks at a glyph once in a document, for each place in the structure.
        let context = if show.mark.is_some() {
            format!("{} {explained}", show.font.id)
        } else {
            format!("{:?} {:?}", owner("StructParent"), owner("StructParents"))
        };
        out.push(Rc::new(Glyph {
            id: format!(
                "{:p} {code} {} {} {context}",
                font.dict.object,
                show.mode,
                show.mark.is_some()
            ),
            font: font.clone(),
            used: show.font.clone(),
            code,
            mode: show.mode,
            explained,
        }));
    }
    out
}

/// A glyph shown.
struct Glyph<'a> {
    id: String,
    font: Rc<Font<'a>>,
    used: Rc<Use<'a>>,
    code: i32,
    mode: i64,
    /// Whether its marked content has an `/ActualText`.
    explained: bool,
}

impl<'a> Node<'a> for Glyph<'a> {
    fn kind(&self) -> &'static str {
        if self.font.composite.is_some() {
            "CIDGlyph"
        } else {
            "Glyph"
        }
    }

    fn id(&self) -> Option<String> {
        Some(self.id.clone())
    }

    fn prop(&self, name: &str, cx: &Cx<'a>) -> Option<Val> {
        let facts = self.font.facts(cx, self.code);
        // A Type 3 font is its own program.
        let opened = self.font.kind == "Type3" || (self.used.opened.get() && self.font.parsed().is_some());
        Some(match name {
            "name" => facts.name.clone().into(),
            "renderingMode" => self.mode.into(),
            "isGlyphPresent" => {
                let present = facts.present || (self.code == 0 && self.font.kind != "Type3");
                opened.then_some(present).into()
            }
            "widthFromFontProgram" => opened.then_some(facts.width).into(),
            "widthFromDictionary" => opened.then_some(facts.stated).into(),
            "toUnicode" => facts.unicode.clone().into(),
            "unicodePUA" => facts.private.into(),
            "actualTextPresent" => self.explained.into(),
            _ => return None,
        })
    }
}

/// How a document uses a font, for `repair`.
pub(crate) struct Used {
    pub(crate) num: u32,
    pub(crate) program: Option<Embedded>,
    /// Whether it ever shows something to be seen, if only an empty string.
    pub(crate) visible: bool,
    pub(crate) codes: Vec<Shown>,
}

/// A font's program, as its dictionary gives it.
pub(crate) struct Embedded {
    /// The number of its stream.
    pub(crate) num: u32,
    pub(crate) format: Format,
}

/// A code a font shows.
#[derive(Clone)]
pub(crate) struct Shown {
    pub(crate) code: i32,
    /// The CID it stands for; 0 in a simple font.
    pub(crate) cid: i32,
    /// Whether it is ever shown to be seen.
    pub(crate) visible: bool,
    /// Its glyph's name, as far as the rules know it, and whether the program has that glyph.
    pub(crate) name: Option<String>,
    pub(crate) present: bool,
    /// The name of its glyph in a program that has names, by the font's encoding or the program's own.
    pub(crate) glyph: Option<String>,
    /// The text it stands for, by its glyph's name or the font's `/ToUnicode`.
    pub(crate) text: Option<String>,
    /// The glyph readers show for it, by its index in the TrueType program of a composite font: `None` where the program has
    /// none. In a simple font it takes more than the rules know of the program.
    pub(crate) gid: Option<u16>,
    /// Its width in the program, and in the font's dictionary.
    pub(crate) width: f64,
    pub(crate) stated: f64,
}

impl<'a> Shared<'a> {
    /// Every font that shows something, and is an object of its own.
    pub(crate) fn used(&self, cx: &Cx<'a>) -> Vec<Used> {
        let fonts = self.fonts.borrow();
        let shown = self.shown.borrow();
        let none = BTreeMap::new();
        let of = |(place, font): (&Place, &Rc<Font<'a>>)| {
            let codes = shown.get(place).unwrap_or(&none);
            let code = |(code, visible): (&i32, &bool)| {
                let facts = font.facts(cx, *code);
                let named = font.composite.is_none().then(|| font.encoding.name(*code)).flatten();
                let own = || match font.parsed()? {
                    Program::Named(program) => program.code(*code).map(|(name, _)| name.to_owned()),
                    _ => None,
                };
                Shown {
                    text: font.text(*code, named.as_deref()),
                    glyph: named.or_else(own),
                    code: *code,
                    cid: font.composite.as_ref().map_or(0, |f| f.cid(*code)),
                    visible: *visible,
                    name: facts.name.clone(),
                    present: facts.present,
                    gid: font.gid(*code),
                    width: facts.width,
                    stated: facts.stated,
                }
            };
            // A line end in a string is a line feed to readers, and to veraPDF what it is.
            let fed = codes
                .get(&13)
                .filter(|_| font.composite.is_none() && !codes.contains_key(&10));
            let file = font.own.and_then(|own| program_file(&own, font.descriptor.as_ref()));
            Some(Used {
                num: font.dict.num?,
                visible: self
                    .used
                    .borrow()
                    .iter()
                    .any(|(used, mode)| used == place && *mode != 3),
                program: file.map(|(file, format)| Embedded {
                    num: file.num.unwrap_or_default(),
                    format,
                }),
                codes: codes
                    .iter()
                    .chain(fed.map(|visible| (&10, visible)))
                    .map(code)
                    .collect(),
            })
        };
        let mut out: Vec<Used> = fonts.iter().filter_map(of).collect();
        out.sort_by_key(|font| font.num);
        out
    }
}

/// Whether marked content has an `/ActualText`: in its own properties or those around it, or in the structure element
/// it belongs to.
fn has_actual_text<'a>(cx: &Cx<'a>, mark: &Rc<Mark<'a>>, owner: &Cos<'a>) -> bool {
    let marks = || std::iter::successors(Some(mark), |mark| mark.parent.as_ref()).filter_map(|mark| mark.properties);
    if marks().any(|properties| properties.get("ActualText").is_some_and(|t| t.text().is_some())) {
        return true;
    }
    let element = || {
        let int = |of: &Cos<'a>, key: &str| of.get(key).and_then(|n| n.int());
        if let Some(parent) = int(owner, "StructParent") {
            return interactive::parent_at(cx, parent);
        }
        let place = marks().find_map(|p| p.get("MCID")?.object.integer())?;
        interactive::parent_at(cx, int(owner, "StructParents")?)?.at(usize::try_from(place).ok()?)
    };
    element().and_then(|e| e.get("ActualText")?.text()).is_some()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::{Flavour, graphics, verify};
    use super::*;
    use crate::document::Document;
    use crate::document::test_pdf::classic;
    use crate::pipeline::Limits;

    pub(crate) const TTF: &[u8] = include_bytes!("../../../tests/fixtures/fonts/proof.ttf");
    pub(crate) const MAC_TTF: &[u8] = include_bytes!("../../../tests/fixtures/fonts/proof-mac.ttf");
    pub(crate) const SYMBOL_TTF: &[u8] = include_bytes!("../../../tests/fixtures/fonts/proof-symbol.ttf");
    pub(crate) const T1: &[u8] = include_bytes!("../../../tests/fixtures/fonts/proof.t1");
    pub(crate) const CFF: &[u8] = include_bytes!("../../../tests/fixtures/fonts/proof.cff");
    pub(crate) const CID_CFF: &[u8] = include_bytes!("../../../tests/fixtures/fonts/proof-cid.cff");
    pub(crate) const CFF_OTF: &[u8] = include_bytes!("../../../tests/fixtures/fonts/proof-cff.otf");

    pub(crate) type Objects = Vec<(u32, Vec<u8>)>;

    fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
        let head = format!("<< /Length {} {dict} >>\nstream\n", data.len());
        [head.as_bytes(), data, b"\nendstream"].concat()
    }

    /// A page with the fonts `/F`, object 5, and `/G`, object 15, showing `content`.
    pub(crate) fn page(content: &str, fonts: Objects) -> Vec<u8> {
        document("", "", content, fonts)
    }

    fn document(catalog: &str, page: &str, content: &str, fonts: Objects) -> Vec<u8> {
        let resources = "/Resources << /Font << /F 5 0 R /G 15 0 R >> /ExtGState << /E 25 0 R >> >>";
        let mut objects = vec![
            (1, format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>").into_bytes()),
            (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec()),
            (
                3,
                format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] /Contents 4 0 R {resources} {page} >>")
                    .into(),
            ),
            (4, stream("", format!("BT /F 1 Tf {content} ET").as_bytes())),
        ];
        // Later objects replace earlier ones.
        objects.retain(|(num, _)| fonts.iter().all(|(other, _)| other != num));
        objects.extend(fonts);
        let objects: Vec<(u32, &[u8])> = objects.iter().map(|(num, body)| (*num, body.as_slice())).collect();
        classic(&objects, "<< /Size SIZE /Root 1 0 R >>")
    }

    /// The font rules that `bytes` fail in the flavour `name`.
    fn failed(name: &str, bytes: &[u8]) -> Vec<String> {
        let start = format!("PDF/A-{name} ");
        let found = verify(bytes, Flavour::from_name(name).unwrap(), &Limits::default());
        let mut rules: Vec<String> = found
            .iter()
            .filter_map(|f| f.message.strip_prefix(&start))
            .map(|rule| rule.split(": ").next().unwrap_or_default().to_owned())
            .filter(|rule| match name.as_bytes().first() {
                Some(b'1') => rule.starts_with("6.3.") || rule == "6.1.12-10",
                Some(b'4') => rule.starts_with("6.2.10."),
                _ => rule.starts_with("6.2.11.") || rule == "6.1.13-10",
            })
            .collect();
        rules.sort();
        rules
    }

    /// A simple font as object 5, its descriptor and its program as the two after it; `file` is the program's key and
    /// its stream's own entries.
    pub(crate) fn simple_font(
        kind: &str,
        entries: &str,
        descriptor: &str,
        file: (&str, &str),
        program: &[u8],
    ) -> Objects {
        let base = "/Type /Font /BaseFont /ABCDEF+Proof /FontDescriptor 6 0 R";
        vec![
            (5, format!("<< {base} /Subtype /{kind} {entries} >>").into_bytes()),
            (
                6,
                format!(
                    "<< /Type /FontDescriptor /FontName /Proof /{} 7 0 R {descriptor} >>",
                    file.0
                )
                .into_bytes(),
            ),
            (7, stream(file.1, program)),
        ]
    }

    pub(crate) const WIDE: &str = "/FirstChar 65 /LastChar 66 /Widths [600 600]";
    pub(crate) const AB: &str = "/FirstChar 65 /LastChar 66 /Widths [600 700]";

    pub(crate) fn truetype(entries: &str, descriptor: &str, program: &[u8]) -> Objects {
        simple_font("TrueType", entries, descriptor, ("FontFile2", ""), program)
    }

    fn type1(entries: &str, descriptor: &str) -> Objects {
        simple_font("Type1", entries, descriptor, ("FontFile", ""), T1)
    }

    fn compact(entries: &str, subtype: &str, program: &[u8]) -> Objects {
        simple_font(
            "Type1",
            entries,
            "/Flags 32",
            ("FontFile3", &format!("/Subtype /{subtype}")),
            program,
        )
    }

    /// A Type 0 font as object 5, its descendant as object 8, and the descriptor and the program of that.
    pub(crate) fn composite(
        encoding: &str,
        kind: &str,
        own: &str,
        descriptor: &str,
        file: (&str, &str),
        program: &[u8],
    ) -> Objects {
        let mut objects = simple_font(kind, own, descriptor, file, program);
        objects
            .iter_mut()
            .filter(|(num, _)| *num == 5)
            .for_each(|(num, _)| *num = 8);
        let font = "/Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Proof /DescendantFonts [8 0 R]";
        objects.push((5, format!("<< {font} {encoding} >>").into_bytes()));
        objects
    }

    pub(crate) const IDENTITY: &str = "/CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >>";

    fn cid_truetype(encoding: &str, own: &str, descriptor: &str) -> Objects {
        let own = format!("{IDENTITY} {own}");
        composite(encoding, "CIDFontType2", &own, descriptor, ("FontFile2", ""), TTF)
    }

    fn cid_compact(own: &str, subtype: &str, program: &[u8]) -> Objects {
        let file = ("FontFile3", format!("/Subtype /{subtype}"));
        let own = format!("{IDENTITY} {own}");
        composite(
            "/Encoding /Identity-H",
            "CIDFontType0",
            &own,
            "",
            (file.0, &file.1),
            program,
        )
    }

    /// `objects`, and more of them.
    fn with(mut objects: Objects, more: &[(u32, Vec<u8>)]) -> Objects {
        objects.extend(more.iter().cloned());
        objects
    }

    /// A `CMap` with two-byte codes and these lists.
    pub(crate) fn cmap(dict: &str, lists: &str) -> Vec<u8> {
        let space = "1 begincodespacerange <0000> <FFFF> endcodespacerange";
        stream(
            dict,
            format!("begincmap /WMode 0 def {space} {lists} endcmap").as_bytes(),
        )
    }

    fn set(bytes: &[u8]) -> (u32, Vec<u8>) {
        (9, stream("", bytes))
    }

    /// A Type 3 font with a glyph `a`, `CharProcs` aside.
    fn type3_font(entries: &str, glyph: &str) -> Objects {
        let base =
            "/Type /Font /Subtype /Type3 /FontBBox [0 0 9 9] /FontMatrix [1 0 0 1 0 0] /CharProcs << /a 6 0 R >>";
        vec![
            (
                5,
                format!("<< {base} /FirstChar 97 /LastChar 97 /Widths [500] {entries} >>").into_bytes(),
            ),
            (6, stream("", glyph.as_bytes())),
        ]
    }

    const A: &str = "/Encoding << /Differences [97 /a /b] >>";

    /// A flavour, a file, and the font rules it fails.
    type Case = (&'static str, Vec<u8>, &'static [&'static str]);

    fn hold(cases: Vec<Case>) {
        for (place, (name, bytes, expected)) in cases.into_iter().enumerate() {
            assert_eq!(failed(name, &bytes), expected, "case {place}, {name}");
        }
    }

    #[expect(clippy::too_many_lines, reason = "a table")]
    fn truetype_cases() -> Vec<Case> {
        let win = format!("{WIDE} /Encoding /WinAnsiEncoding");
        let differ =
            |names: &str| format!("{WIDE} /Encoding << /BaseEncoding /WinAnsiEncoding /Differences [{names}] >>");
        let own = |code: u32, name: &str| format!("{WIDE} /Encoding << /Differences [{code} /{name}] >>");
        let shared = |second: &str| {
            let base = "/Type /Font /Subtype /TrueType /BaseFont /ABCDEF+Proof /FontDescriptor 6 0 R";
            let first = truetype(&own(65, "space"), "/Flags 32", TTF);
            with(first, &[(15, format!("<< {base} {second} >>").into_bytes())])
        };
        vec![
            ("2b", page("(AB) Tj", truetype(&win, "/Flags 32", TTF)), &[]),
            // Widths: another, one out of the range, none, and one that is not a number.
            (
                "2b",
                page(
                    "(AB) Tj",
                    truetype(&format!("{AB} /Encoding /WinAnsiEncoding"), "/Flags 32", TTF),
                ),
                &["6.2.11.5-1"],
            ),
            ("2b", page("(C) Tj", truetype(&win, "/Flags 32", TTF)), &["6.2.11.5-1"]),
            (
                "2b",
                page("(C) Tj", truetype(&win, "/Flags 32 /MissingWidth 600", TTF)),
                &[],
            ),
            (
                "2b",
                page("(A) Tj", truetype("/Encoding /WinAnsiEncoding", "/Flags 32", TTF)),
                &["6.2.11.2-4", "6.2.11.2-5", "6.2.11.2-6", "6.2.11.5-1"],
            ),
            (
                "2b",
                page(
                    "(A) Tj",
                    truetype(
                        "/FirstChar 65 /LastChar 65 /Widths [/A] /Encoding /WinAnsiEncoding",
                        "/Flags 32",
                        TTF,
                    ),
                ),
                &["6.2.11.5-1"],
            ),
            // Glyphs the program does not have; code 0 is always there.
            (
                "2b",
                page("<80> Tj", truetype(&win, "/Flags 32", TTF)),
                &["6.2.11.4.1-2", "6.2.11.5-1"],
            ),
            (
                "2b",
                page("<00> Tj", truetype(&win, "/Flags 32 /MissingWidth 600", TTF)),
                &["6.2.11.8-1"],
            ),
            ("2b", page("3 Tr <80> Tj", truetype(&win, "/Flags 32", TTF)), &[]),
            // Symbolic fonts, and their `cmap`s.
            ("2b", page("(A) Tj", truetype(WIDE, "/Flags 4", SYMBOL_TTF)), &[]),
            ("2b", page("(A) Tj", truetype(WIDE, "/Flags 4", MAC_TTF)), &[]),
            (
                "2b",
                page("(A) Tj", truetype(&win, "/Flags 4", SYMBOL_TTF)),
                &["6.2.11.6-3"],
            ),
            (
                "2b",
                page("(A) Tj", truetype(WIDE, "/Flags 4", TTF)),
                &["6.2.11.4.1-2", "6.2.11.6-4"],
            ),
            (
                "1b",
                page("(A) Tj", truetype(&win, "/Flags 4", TTF)),
                &["6.3.5-1", "6.3.7-2", "6.3.7-3"],
            ),
            (
                "2b",
                page("(A) Tj", truetype(WIDE, "/Flags 32", TTF)),
                &["6.2.11.4.1-2", "6.2.11.6-2"],
            ),
            // `/Differences` need names of the Adobe Glyph List and a (3,1) `cmap`.
            ("2b", page("(A) Tj", truetype(&differ("66 /B"), "/Flags 32", TTF)), &[]),
            (
                "2b",
                page("(A) Tj", truetype(&differ("66 /madeup"), "/Flags 32", TTF)),
                &["6.2.11.6-2"],
            ),
            (
                "2b",
                page("(A) Tj", truetype(&differ("66 /B"), "/Flags 32", MAC_TTF)),
                &["6.2.11.6-2"],
            ),
            (
                "2b",
                page("(A) Tj", truetype(&differ("66 /madeup"), "/Flags 32", b"junk")),
                &["6.2.11.4.1-1", "6.2.11.6-2"],
            ),
            (
                "2b",
                page(
                    "(A) Tj",
                    truetype(&differ("66 /madeup"), "/Flags 32 /FontFile2 null", TTF),
                ),
                &["6.2.11.4.1-1"],
            ),
            // An encoding that veraPDF cannot use; names of the encoding, or of the program's table, that are not there.
            (
                "2b",
                page(
                    "(A) Tj",
                    truetype(&format!("{WIDE} /Encoding /StandardEncoding"), "/Flags 32", TTF),
                ),
                &["6.2.11.4.1-1", "6.2.11.6-2", "6.2.11.8-1"],
            ),
            (
                "2b",
                page("(A) Tj", truetype(&format!("{WIDE} /Encoding 7"), "/Flags 32", TTF)),
                &["6.2.11.4.1-1", "6.2.11.6-2", "6.2.11.8-1"],
            ),
            (
                "2b",
                page("(AB) Tj", truetype(&own(65, "A"), "/Flags 32", TTF)),
                &["6.2.11.6-2"],
            ),
            (
                "2b",
                page("<00> Tj", truetype(WIDE, "/Flags 4 /FontFile2 null", TTF)),
                &["6.2.11.4.1-1", "6.2.11.8-1"],
            ),
            (
                "2b",
                page("<41> Tj", truetype(WIDE, "/Flags 4 /FontFile2 null", TTF)),
                &["6.2.11.4.1-1"],
            ),
            // The program in `/FontFile3`, which needs the font's name.
            (
                "2b",
                page(
                    "(A) Tj",
                    simple_font("TrueType", &win, "/Flags 32", ("FontFile3", "/Subtype /OpenType"), TTF),
                ),
                &[],
            ),
            ("2b", page("(A) Tj", with(truetype(&win, "", TTF), &[])), &[]),
            // Two fonts that share a program and have direct encodings: the names of the first hold for both.
            (
                "2b",
                page("(A) Tj /G 1 Tf (A) Tj", shared(&own(65, "Euro"))),
                &["6.2.11.6-2"],
            ),
            (
                "2b",
                page("/G 1 Tf (A) Tj", shared(&own(65, "Euro"))),
                &["6.2.11.4.1-2", "6.2.11.6-2"],
            ),
            // `.notdef` for a code is as good as no name for it, and a font may have no descriptor.
            (
                "2b",
                page("(A) Tj", truetype(&own(65, ".notdef"), "/Flags 32", TTF)),
                &["6.2.11.6-2", "6.2.11.8-1"],
            ),
            (
                "2u",
                page("(A) Tj", truetype(&own(66, "B"), "/Flags 32", TTF)),
                &["6.2.11.6-2"],
            ),
            (
                "2b",
                page(
                    "(A) Tj",
                    vec![(
                        5,
                        format!("<< /Type /Font /Subtype /TrueType /BaseFont /P {win} >>").into_bytes(),
                    )],
                ),
                &["6.2.11.4.1-1"],
            ),
            // Not fonts.
            ("2b", page("(A) Tj", vec![(5, b"[/Font]".to_vec())]), &[]),
            (
                "2b",
                page("(A) Tj", vec![(5, b"<< /Type /Font /Subtype /Type9 >>".to_vec())]),
                &[],
            ),
        ]
    }

    #[expect(clippy::too_many_lines, reason = "a table")]
    fn type1_cases() -> Vec<Case> {
        let bare = |entries: &str| vec![(5, format!("<< /Type /Font {entries} >>").into_bytes())];
        let differ = |names: &str| format!("{AB} /Encoding << /Differences [{names}] >>");
        let hex: Vec<u8> = [
            &T1[..T1.windows(5).position(|w| w == b"eexec").unwrap() + 5],
            b"\n0123abcd",
        ]
        .concat();
        let file = ("FontFile", "");
        vec![
            ("2b", page("(AB) Tj", type1(AB, "/Flags 32")), &[]),
            ("1b", page("(AB) Tj", type1(AB, "/Flags 32 /CharSet (/A/B)")), &[]),
            ("2b", page("(AB) Tj", type1(WIDE, "/Flags 32")), &["6.2.11.5-1"]),
            // `/CharSet` lists all glyphs in parts 2 and 3, those shown in part 1.
            ("2b", page("(A) Tj", type1(AB, "/Flags 32 /CharSet (/A/B)")), &[]),
            (
                "2b",
                page("(A) Tj", type1(AB, "/Flags 32 /CharSet (/.notdef/A/B)")),
                &[],
            ),
            (
                "2b",
                page("(A) Tj", type1(AB, "/Flags 32 /CharSet (/A)")),
                &["6.2.11.4.2-1"],
            ),
            (
                "2b",
                page("(A) Tj", type1(AB, "/Flags 32 /CharSet (/A/C)")),
                &["6.2.11.4.2-1"],
            ),
            (
                "1b",
                page("(A) Tj", type1(&differ("65 /A"), "/Flags 32 /CharSet (/A)")),
                &[],
            ),
            (
                "1b",
                page("(B) Tj", type1(&differ("66 /B"), "/Flags 32 /CharSet (/A)")),
                &["6.3.5-2"],
            ),
            ("1b", page("(B) Tj", type1(AB, "/Flags 32")), &["6.3.5-2"]),
            // Names from `/Differences`, of glyphs there and not there.
            (
                "2b",
                page(
                    "(a) Tj",
                    type1(
                        "/FirstChar 97 /LastChar 97 /Widths [600] /Encoding << /Differences [97 /A] >>",
                        "",
                    ),
                ),
                &[],
            ),
            (
                "2b",
                page("(A) Tj", type1(&differ("65 /C"), "/Flags 32")),
                &["6.2.11.4.1-2", "6.2.11.5-1"],
            ),
            (
                "2b",
                page("(A) Tj", type1(&differ("65 /.notdef"), "/Flags 32")),
                &["6.2.11.4.1-2", "6.2.11.5-1", "6.2.11.8-1"],
            ),
            (
                "2b",
                page("(A) Tj", type1(&differ("(x) 64 /A /A -1 /B"), "/Flags 32")),
                &[],
            ),
            (
                "2b",
                page(
                    "(AC) Tj",
                    type1(&format!("{AB} /Encoding /MacRomanEncoding"), "/Flags 32"),
                ),
                &["6.2.11.4.1-2"],
            ),
            // The standard fonts, and one that is not.
            (
                "1b",
                page("(A) Tj", bare("/Subtype /Type1 /BaseFont /Helvetica")),
                &["6.3.4-1"],
            ),
            (
                "2b",
                page("(A) Tj", bare("/Subtype /Type1 /BaseFont /Helvetica")),
                &["6.2.11.4.1-1"],
            ),
            (
                "2b",
                page("3 Tr (A) Tj", bare("/Subtype /MMType1 /BaseFont /Symbol")),
                &[],
            ),
            (
                "2b",
                page("(A) Tj", bare("/Subtype /Type1 /BaseFont /Proof")),
                &["6.2.11.2-4", "6.2.11.2-5", "6.2.11.2-6", "6.2.11.4.1-1"],
            ),
            (
                "2b",
                page("(A) Tj", bare("/Subtype /Type1")),
                &["6.2.11.2-3", "6.2.11.2-4", "6.2.11.2-5", "6.2.11.2-6", "6.2.11.4.1-1"],
            ),
            // Compact programs, with names or CIDs, bare and in OpenType.
            ("2b", page("(AB) Tj", compact(AB, "Type1C", CFF)), &[]),
            (
                "2b",
                page("(AC) Tj", compact(AB, "Type1C", CFF)),
                &["6.2.11.4.1-2", "6.2.11.5-1"],
            ),
            ("2b", page("(AB) Tj", compact(AB, "OpenType", CFF_OTF)), &[]),
            (
                "2b",
                page("(A) Tj", compact(AB, "Type1C", CID_CFF)),
                &["6.2.11.4.1-2", "6.2.11.5-1"],
            ),
            (
                "2b",
                page("(A) Tj", compact(AB, "CIDFontType0C", CFF)),
                &["6.2.11.4.1-1"],
            ),
            (
                "2b",
                page("(A) Tj", compact(AB, "Odd", CFF)),
                &["6.2.11.2-7", "6.2.11.4.1-1"],
            ),
            (
                "2b",
                page(
                    "(A) Tj",
                    with(
                        compact(AB, "Type1C", CFF),
                        &[(5, b"<< /Type /Font /Subtype /Type1 /FontDescriptor 6 0 R >>".to_vec())],
                    ),
                ),
                &["6.2.11.2-3", "6.2.11.2-4", "6.2.11.2-5", "6.2.11.2-6", "6.2.11.4.1-1"],
            ),
            // Programs veraPDF does not read.
            (
                "2b",
                page("(A) Tj", simple_font("Type1", AB, "", file, &hex)),
                &["6.2.11.4.1-1"],
            ),
            (
                "2b",
                page("(A) Tj", simple_font("Type1", AB, "", ("FontFile", "/Filter /A85"), T1)),
                &["6.2.11.4.1-1"],
            ),
            // A code the program's own encoding fills up with `.notdef`.
            (
                "2u",
                page("(C) Tj", type1(AB, "/Flags 32 /MissingWidth 600")),
                &["6.2.11.4.1-2", "6.2.11.5-1", "6.2.11.7.2-2"],
            ),
            // `/CharSet` with nothing to compare it to, and a `/BaseFont` that is no name.
            (
                "2b",
                page("(A) Tj", simple_font("Type1", AB, "/CharSet (/A)", file, b"junk")),
                &["6.2.11.4.1-1"],
            ),
            (
                "2b",
                page(
                    "(A) Tj",
                    simple_font("Type1", AB, "/CharSet (/A)", ("FontFile3", "/Subtype /Type1C"), CID_CFF),
                ),
                &["6.2.11.4.1-2", "6.2.11.4.2-1", "6.2.11.5-1"],
            ),
            (
                "2b",
                page("(A) Tj", bare("/Subtype /Type1 /BaseFont (P)")),
                &["6.2.11.2-3", "6.2.11.2-4", "6.2.11.2-5", "6.2.11.2-6", "6.2.11.4.1-1"],
            ),
            // A name that is not UTF-8.
            (
                "2b",
                page("(A) Tj", bare("/Subtype /Type1 /BaseFont /A#FF")),
                &["6.2.11.2-4", "6.2.11.2-5", "6.2.11.2-6", "6.2.11.4.1-1"],
            ),
        ]
    }

    #[expect(clippy::too_many_lines, reason = "a table")]
    fn composite_cases() -> Vec<Case> {
        let h = "/Encoding /Identity-H";
        let same = "/CIDToGIDMap /Identity /DW 600";
        let good = |entries: &str, descriptor: &str| cid_truetype(h, &format!("{same} {entries}"), descriptor);
        // The bits of the 96 glyphs of the program, and two sets that are not those.
        let whole = [0xFF; 12];
        let (short, long) = ([0xFF; 11], [0xFF; 13]);
        let listed = |bits: &[u8]| page("<0001> Tj", with(good("", "/CIDSet 9 0 R"), &[set(bits)]));
        let widths = |w: &str| {
            page(
                "<0001> Tj",
                cid_truetype(h, &format!("/CIDToGIDMap /Identity /DW 1 /W {w}"), ""),
            )
        };
        let embedded = |dict: &str, lists: &str, more: &[(u32, Vec<u8>)]| {
            let dict = format!("/Type /CMap /CMapName /Own {IDENTITY} {dict}");
            page(
                "<0001> Tj",
                with(
                    with(cid_truetype("/Encoding 10 0 R", same, ""), &[(10, cmap(&dict, lists))]),
                    more,
                ),
            )
        };
        let one = "1 begincidchar <0001> 1 endcidchar";
        let japanese = |encoding: &str, ordering: &str, supplement: u8| {
            let system =
                format!("/CIDSystemInfo << /Registry (Adobe) /Ordering ({ordering}) /Supplement {supplement} >>");
            page("<0001> Tj", cid_truetype(encoding, &format!("{same} {system}"), ""))
        };
        let keyed = "/W [2 [600] 5 [700]]";
        let names = "/DW 600";
        let descendant = |value: &str| {
            let font = "/Type /Font /Subtype /Type0 /BaseFont /P /Encoding /Identity-H";
            page("<0001> Tj", vec![(5, format!("<< {font} {value} >>").into_bytes())])
        };
        let broken = composite(
            h,
            "CIDFontType2",
            &format!("{IDENTITY} {same}"),
            "/CIDSet 9 0 R",
            ("FontFile2", ""),
            b"junk",
        );
        vec![
            ("2b", page("<00010002> Tj", good("", "")), &[]),
            ("2b", page("<0060> Tj", good("", "")), &["6.2.11.4.1-2", "6.2.11.8-1"]),
            ("2b", page("<0000> Tj", good("", "")), &["6.2.11.8-1"]),
            (
                "2b",
                page("<0001> Tj", cid_truetype(h, "/DW 600", "")),
                &["6.2.11.3.2-1"],
            ),
            // `/CIDToGIDMap` as a stream: CID 1 has glyph 2, CID 2 one too far, and there is no CID 3.
            (
                "2b",
                page(
                    "<0001> Tj",
                    with(
                        cid_truetype(h, "/CIDToGIDMap 9 0 R /DW 600", ""),
                        &[set(b"\0\0\0\x02\xFF\0")],
                    ),
                ),
                &[],
            ),
            (
                "2b",
                page(
                    "<0002> Tj",
                    with(
                        cid_truetype(h, "/CIDToGIDMap 9 0 R /DW 600", ""),
                        &[set(b"\0\0\0\x02\xFF\0")],
                    ),
                ),
                &["6.2.11.4.1-2", "6.2.11.8-1"],
            ),
            (
                "2b",
                page(
                    "<0003> Tj",
                    with(
                        cid_truetype(h, "/CIDToGIDMap 9 0 R /DW 600", ""),
                        &[set(b"\0\0\0\x02\xFF\0")],
                    ),
                ),
                &["6.2.11.4.1-2", "6.2.11.8-1"],
            ),
            (
                "2b",
                page(
                    "<0001> Tj",
                    with(
                        cid_truetype(h, "/CIDToGIDMap 9 0 R /DW 600", "/CIDSet 10 0 R"),
                        &[set(b"\0\0\0\x02"), (10, stream("", b"\x40"))],
                    ),
                ),
                &[],
            ),
            // `/CIDSet` lists all CIDs in parts 2 and 3, those shown in part 1.
            ("2b", listed(&whole), &[]),
            ("2b", listed(&short), &[]),
            ("2b", listed(&long), &["6.2.11.4.2-2"]),
            ("1b", listed(&[0x40]), &[]),
            ("1b", listed(&[0]), &["6.3.5-3"]),
            ("1b", page("<0000> Tj", good("", "")), &["6.3.5-3"]),
            ("2b", page("<0001> Tj", with(broken, &[set(&whole)])), &["6.2.11.4.1-1"]),
            // `/W`: lists before ranges, the first of two ranges, and all kinds of damage.
            ("2b", widths("[1 [600]]"), &[]),
            ("2b", widths("[1 2 700 1 [600]]"), &[]),
            ("2b", widths("[0 5 600 1 2 700]"), &[]),
            ("2b", widths("[0 5 700 1 2 600]"), &["6.2.11.5-1"]),
            ("2b", widths("[0 [/A 600]]"), &[]),
            ("2b", widths("[0 5 /A 1 [600]]"), &["6.2.11.5-1"]),
            ("2b", widths("[0 /A 1 [600]]"), &[]),
            // The descendant is missing, or is not a dictionary.
            ("2b", descendant(""), &["6.2.11.2-1", "6.2.11.2-3"]),
            ("2b", descendant("/DescendantFonts [7]"), &["6.2.11.2-1", "6.2.11.2-3"]),
            // Compact programs, with CIDs or names, whose glyphs are CIDs then.
            (
                "2b",
                page("<00020005> Tj", cid_compact(keyed, "CIDFontType0C", CID_CFF)),
                &[],
            ),
            (
                "2b",
                page("<0003> Tj", cid_compact(keyed, "CIDFontType0C", CID_CFF)),
                &["6.2.11.4.1-2", "6.2.11.8-1"],
            ),
            ("2b", page("<0001> Tj", cid_compact(names, "CIDFontType0C", CFF)), &[]),
            ("2b", page("<0001> Tj", cid_compact(names, "OpenType", CFF_OTF)), &[]),
            (
                "2b",
                page("<0000> Tj", cid_compact(names, "CIDFontType0C", CFF)),
                &["6.2.11.5-1"],
            ),
            (
                "2b",
                page("<0007> Tj", cid_compact(names, "CIDFontType0C", CFF)),
                &["6.2.11.4.1-2", "6.2.11.8-1"],
            ),
            (
                "2b",
                page("<0001> Tj", cid_compact(names, "Type1C", CFF)),
                &["6.2.11.4.1-1"],
            ),
            (
                "2b",
                page(
                    "<0001> Tj",
                    cid_compact("/DW 600 /CIDToGIDMap /Identity", "OpenType", TTF),
                ),
                &["6.2.11.4.1-1"],
            ),
            (
                "2b",
                page(
                    "<0002> Tj",
                    with(
                        cid_compact(keyed, "CIDFontType0C", CID_CFF),
                        &[
                            (
                                6,
                                b"<< /Type /FontDescriptor /FontFile3 7 0 R /CIDSet 9 0 R >>".to_vec(),
                            ),
                            set(&[0x24]),
                        ],
                    ),
                ),
                &[],
            ),
            (
                "2b",
                page(
                    "<0001> Tj",
                    with(
                        cid_compact(names, "CIDFontType0C", CFF),
                        &[
                            (
                                6,
                                b"<< /Type /FontDescriptor /FontFile3 7 0 R /CIDSet 9 0 R >>".to_vec(),
                            ),
                            set(&[0x60]),
                        ],
                    ),
                ),
                &["6.2.11.4.2-2"],
            ),
            // `CMap`s of the file: its writing mode, its largest CID, and what it builds on.
            ("2b", embedded("/WMode 0", one, &[]), &[]),
            ("2b", embedded("/WMode 1", one, &[]), &["6.2.11.3.3-2"]),
            (
                "2b",
                embedded("", "2 begincidchar <0001> 1 <0002> 65536 endcidchar", &[]),
                &["6.1.13-10"],
            ),
            (
                "1b",
                embedded("", "2 begincidchar <0001> 1 <0002> 65536 endcidchar", &[]),
                &["6.1.12-10", "6.3.5-3"],
            ),
            ("2b", embedded("/UseCMap /Identity-H", one, &[]), &[]),
            (
                "2b",
                embedded("/UseCMap 11 0 R", "", &[(11, cmap("/CMapName /Other", one))]),
                &["6.2.11.3.3-3"],
            ),
            ("2b", embedded("/UseCMap 10 0 R", one, &[]), &["6.2.11.3.3-3"]),
            (
                "2b",
                embedded("/UseCMap 7", "", &[]),
                &["6.2.11.3.3-1", "6.2.11.3.3-3", "6.2.11.4.1-2", "6.2.11.8-1"],
            ),
            ("2b", embedded("", "/Identity-H usecmap", &[]), &[]),
            // The character collections of the font and its `CMap`.
            (
                "2b",
                descendant("/DescendantFonts [<< /Type /Font /Subtype /CIDFontType2 /BaseFont /P >>]"),
                &["6.2.11.4.1-1"],
            ),
            (
                "2b",
                descendant(
                    "/DescendantFonts [<< /Type /Font /Subtype /CIDFontType2 /BaseFont /P /CIDSystemInfo << >> >>]",
                ),
                &["6.2.11.4.1-1"],
            ),
            (
                "1b",
                descendant("/DescendantFonts [<< /Type /Font /Subtype /CIDFontType2 /BaseFont /ABCDEF+P >>]"),
                &["6.3.3.2-1", "6.3.4-1", "6.3.5-3"],
            ),
            (
                "1b",
                page(
                    "<0001> Tj",
                    with(
                        composite(
                            h,
                            "CIDFontType2",
                            &format!("{IDENTITY} {same}"),
                            "/CIDSet 9 0 R",
                            ("FontFile2", ""),
                            b"junk",
                        ),
                        &[set(&whole)],
                    ),
                ),
                &["6.3.4-1", "6.3.5-3"],
            ),
            (
                "2b",
                japanese("/Encoding /90ms-RKSJ-H", "Japan1", 2),
                &["6.2.11.4.1-2", "6.2.11.8-1"],
            ),
            (
                "2b",
                japanese("/Encoding /90ms-RKSJ-H", "Korea1", 2),
                &["6.2.11.3.1-1", "6.2.11.4.1-2", "6.2.11.8-1"],
            ),
            (
                "2b",
                japanese("/Encoding /90ms-RKSJ-H", "Japan1", 9),
                &["6.2.11.3.1-1", "6.2.11.4.1-2", "6.2.11.8-1"],
            ),
            (
                "2b",
                japanese("/Encoding /Made-Up", "Japan1", 2),
                &["6.2.11.3.1-1", "6.2.11.3.3-1"],
            ),
            (
                "2b",
                page(
                    "<0001> Tj",
                    with(
                        cid_truetype("/Encoding 10 0 R", same, ""),
                        &[(
                            10,
                            cmap(
                                "/CMapName /Own /CIDSystemInfo [<< /Registry (Adobe) /Ordering (Identity) /Supplement 0 >>]",
                                one,
                            ),
                        )],
                    ),
                ),
                &[],
            ),
            (
                "2b",
                page(
                    "<0001> Tj",
                    with(
                        cid_truetype("/Encoding 10 0 R", same, ""),
                        &[(10, cmap("/CMapName /Own", one))],
                    ),
                ),
                &["6.2.11.3.1-1"],
            ),
        ]
    }

    fn type3_cases() -> Vec<Case> {
        vec![
            ("2b", page("(a) Tj", type3_font(A, "500 0 d0")), &[]),
            ("2b", page("(a) Tj", type3_font(A, "500 0 0 0 9 9 d1")), &[]),
            ("2b", page("(a) Tj", type3_font(A, "500.5 0 d0")), &[]),
            ("2b", page("(a) Tj", type3_font(A, "600 0 d0")), &["6.2.11.5-1"]),
            ("2b", page("(a) Tj", type3_font(A, "/x 0 d0")), &["6.2.11.5-1"]),
            ("2b", page("(a) Tj", type3_font(A, "0 0 m")), &["6.2.11.5-1"]),
            ("2b", page("(b) Tj", type3_font(A, "500 0 d0")), &["6.2.11.4.1-2"]),
            ("2b", page("(c) Tj", type3_font(A, "500 0 d0")), &["6.2.11.4.1-2"]),
            ("1b", page("(a) Tj", type3_font(A, "500 0 d0")), &[]),
            (
                "2b",
                page("(a) Tj", type3_font(&format!("{A} /CharProcs 7"), "500 0 d0")),
                &["6.2.11.4.1-2", "6.2.11.5-1"],
            ),
            ("2u", page("(a) Tj", type3_font(A, "500 0 d0")), &[]),
            ("1a", page("(a) Tj", type3_font(A, "500 0 d0")), &["6.3.8-1"]),
            (
                "2b",
                page("(a) Tj", type3_font(&format!("{A} /Name /N"), "500 0 d0")),
                &[],
            ),
        ]
    }

    /// Fonts used more than once, and in other ways than by `Tf`.
    fn use_cases() -> Vec<Case> {
        let win = format!("{AB} /Encoding /WinAnsiEncoding");
        let bad = || truetype(&win, "/Flags 32", TTF);
        let twice = |second: &str| {
            let page = |content| {
                format!(
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] /Contents {content} 0 R /Resources << /Font << /F 5 0 R >> >> >>"
                )
            };
            let more = [
                (2, b"<< /Type /Pages /Kids [3 0 R 10 0 R] /Count 2 >>".to_vec()),
                (3, page(4).into_bytes()),
                (10, page(11).into_bytes()),
                (11, stream("", format!("BT /F 1 Tf {second} ET").as_bytes())),
            ];
            document("", "", "(A) Tj", with(bad(), &more))
        };
        let state = |font: &str| {
            page(
                "/E gs (B) Tj",
                with(bad(), &[(25, format!("<< /Font [{font} 1] >>").into_bytes())]),
            )
        };
        vec![
            // Only the first use of a font in a rendering mode has its glyphs looked up.
            ("2b", twice("(A) Tj"), &[]),
            ("2b", twice("(B) Tj"), &[]),
            ("2b", twice("1 Tr (B) Tj"), &["6.2.11.5-1"]),
            ("2b", page("(A) Tj /F 1 Tf (B) Tj", bad()), &["6.2.11.5-1"]),
            ("2b", page("(A) Tj [(A) 9 (B)] TJ (A) ' ", bad()), &["6.2.11.5-1"]),
            ("2b", state("5 0 R"), &["6.2.11.5-1"]),
            ("2b", state("7"), &["6.2.11.5-1"]),
        ]
    }

    #[expect(clippy::too_many_lines, reason = "a table")]
    fn unicode_cases() -> Vec<Case> {
        let mapped = |list: &str| cmap("", list);
        let own = |code: u32, name: &str| {
            format!("/FirstChar {code} /LastChar {code} /Widths [600] /Encoding << /Differences [{code} /{name}] >>")
        };
        let simple = |name: &str| type1(&own(65, name), "/Flags 32");
        let private = |to: &str| {
            let map = format!(
                "begincmap 1 begincodespacerange <00> <FF> endcodespacerange 1 beginbfchar <41> <{to}> endbfchar endcmap"
            );
            with(
                type1(&format!("{AB} /ToUnicode 10 0 R"), "/Flags 32"),
                &[(10, stream("", map.as_bytes()))],
            )
        };
        let h = "/Encoding /Identity-H";
        let cid = |encoding: &str, ordering: &str| {
            let system = format!("/CIDSystemInfo << /Registry (Adobe) /Ordering ({ordering}) /Supplement 0 >>");
            cid_truetype(encoding, &format!("/CIDToGIDMap /Identity /DW 600 {system}"), "")
        };
        let to = |value: &str| cid_truetype(&format!("{h} /ToUnicode {value}"), "/CIDToGIDMap /Identity /DW 600", "");
        let marked = |properties: &str| format!("/Span << {properties} >> BDC (A) Tj EMC");
        let text = "/ActualText (A)";
        // A structure element with a text of its own, found by the page's key and the content's number.
        let tree = |node: &str, page: &str, content: &str| {
            let root = "/StructTreeRoot 30 0 R /MarkInfo << /Marked true >>";
            let more = [
                (
                    30,
                    format!("<< /Type /StructTreeRoot /ParentTree << {node} >> >>").into_bytes(),
                ),
                (31, b"[null 32 0 R]".to_vec()),
                (
                    32,
                    b"<< /Type /StructElem /S /Span /P 30 0 R /ActualText (A) >>".to_vec(),
                ),
                (33, b"<< /Limits [5 9] /Nums [7 31 0 R] >>".to_vec()),
                (34, b"<< /Kids [34 0 R 33 0 R] >>".to_vec()),
            ];
            document(root, page, content, with(private("E000"), &more))
        };
        let first = marked("/MCID 1");
        vec![
            // Names of the Adobe Glyph List, of `ZapfDingbats`, and others.
            ("2b", page("(A) Tj", simple("A")), &[]),
            ("2u", page("(A) Tj", simple("A")), &[]),
            ("2u", page("(A) Tj", type1(AB, "/Flags 32")), &[]),
            ("2u", page("(A) Tj", simple("a12")), &["6.2.11.4.1-2", "6.2.11.5-1"]),
            (
                "2u",
                page("(A) Tj", simple("madeup")),
                &["6.2.11.4.1-2", "6.2.11.5-1", "6.2.11.7.2-1"],
            ),
            ("1a", page("(A) Tj", simple("A")), &["6.3.5-2"]),
            (
                "1a",
                page("(A) Tj", simple("a12")),
                &["6.3.5-1", "6.3.5-2", "6.3.6-1", "6.3.8-1"],
            ),
            (
                "2u",
                page(
                    "(A) Tj",
                    truetype(&format!("{WIDE} /Encoding /WinAnsiEncoding"), "/Flags 32", TTF),
                ),
                &[],
            ),
            (
                "2u",
                page("(A) Tj", truetype(WIDE, "/Flags 4", SYMBOL_TTF)),
                &["6.2.11.7.2-1"],
            ),
            (
                "2u",
                page(
                    "(A) Tj",
                    truetype(&format!("{WIDE} /ToUnicode /Identity-H"), "/Flags 4", SYMBOL_TTF),
                ),
                &[],
            ),
            (
                "2u",
                page(
                    "(A) Tj",
                    truetype(&format!("{WIDE} /ToUnicode /Made-Up"), "/Flags 4", SYMBOL_TTF),
                ),
                &["6.2.11.7.2-1"],
            ),
            (
                "2u",
                page("(A) Tj", compact(AB, "Type1C", CID_CFF)),
                &["6.2.11.4.1-2", "6.2.11.5-1", "6.2.11.7.2-1"],
            ),
            (
                "2u",
                page("(A) Tj", truetype(WIDE, "/Flags 4 /FontFile2 null", TTF)),
                &["6.2.11.4.1-1", "6.2.11.7.2-1"],
            ),
            // Composite fonts: `/ToUnicode`, and the character collections with a map of their own.
            ("2u", page("<0001> Tj", cid(h, "Identity")), &["6.2.11.7.2-1"]),
            ("2u", page("<0001> Tj", cid(h, "Japan1")), &[]),
            ("2u", page("<0001> Tj", cid(h, "KR")), &[]),
            (
                "2u",
                page("<889F> Tj", cid("/Encoding /90ms-RKSJ-H", "Japan1")),
                &["6.2.11.4.1-2", "6.2.11.8-1"],
            ),
            (
                "2u",
                page(
                    "<0001> Tj",
                    with(to("10 0 R"), &[(10, mapped("1 beginbfchar <0001> <0041> endbfchar"))]),
                ),
                &[],
            ),
            (
                "2u",
                page(
                    "<0001> Tj",
                    with(to("10 0 R"), &[(10, mapped("1 beginbfchar <0001> <0000> endbfchar"))]),
                ),
                &["6.2.11.7.2-2"],
            ),
            (
                "4",
                page(
                    "<0001> Tj",
                    with(to("10 0 R"), &[(10, mapped("1 beginbfchar <0001> <FEFF> endbfchar"))]),
                ),
                &["6.2.10.7-1"],
            ),
            ("4", page("<0001> Tj", cid(h, "Identity")), &[]),
            // Private use needs an `/ActualText`, in the marked content, around it or in its structure element.
            ("2u", page("(A) Tj", private("E000")), &[]),
            ("2a", page("(A) Tj", private("0041")), &[]),
            ("2a", page("(A) Tj", private("E000")), &["6.2.11.7.3-1"]),
            ("2a", page("(A) Tj", private("DBC0DC00")), &["6.2.11.7.3-1"]),
            ("2a", page(&marked(""), private("E000")), &["6.2.11.7.3-1"]),
            ("2a", page(&marked(text), private("E000")), &[]),
            (
                "2a",
                page(&marked("/ActualText /A"), private("E000")),
                &["6.2.11.7.3-1"],
            ),
            (
                "2a",
                page(&format!("/Span << {text} >> BDC {} EMC", marked("")), private("E000")),
                &[],
            ),
            (
                "2a",
                page(&format!("{} (A) Tj", marked(text)), private("E000")),
                &["6.2.11.7.3-1"],
            ),
            ("2a", tree("/Nums [7 31 0 R]", "/StructParents 7", &first), &[]),
            ("2a", tree("/Kids [34 0 R 33 0 R]", "/StructParents 7", &first), &[]),
            (
                "2a",
                tree("/Limits [8 9] /Nums [7 31 0 R]", "/StructParents 7", &first),
                &["6.2.11.7.3-1"],
            ),
            (
                "2a",
                tree("/Nums [7 31 0 R]", "/StructParents 8", &first),
                &["6.2.11.7.3-1"],
            ),
            ("2a", tree("/Nums [7 31 0 R]", "", &first), &["6.2.11.7.3-1"]),
            (
                "2a",
                tree("/Nums [7 31 0 R]", "/StructParents 7", &marked("/MCID 0")),
                &["6.2.11.7.3-1"],
            ),
            (
                "2a",
                tree("/Nums [7 31 0 R]", "/StructParents 7", &marked("")),
                &["6.2.11.7.3-1"],
            ),
            ("2a", tree("/Nums [3 32 0 R]", "/StructParent 3", &first), &[]),
            (
                "2a",
                tree("/Nums [7 31 0 R]", "/StructParents 7", &marked("/MCID -1")),
                &["6.2.11.7.3-1"],
            ),
            (
                "2a",
                tree("/Limits [8] /Nums [7 31 0 R]", "/StructParents 7", &first),
                &[],
            ),
            (
                "2a",
                document(
                    "/MarkInfo << /Marked true >>",
                    "/StructParents 7",
                    &first,
                    private("E000"),
                ),
                &["6.2.11.7.3-1"],
            ),
            (
                "2a",
                tree("/Nums [7 31 0 R]", "/StructParents 7", "(A) Tj"),
                &["6.2.11.7.3-1"],
            ),
        ]
    }

    #[test]
    fn truetype_fonts_are_held_to_their_rules() {
        hold(truetype_cases());
    }

    #[test]
    fn type1_fonts_are_held_to_their_rules() {
        hold(type1_cases());
    }

    #[test]
    fn composite_fonts_are_held_to_their_rules() {
        hold(composite_cases());
    }

    #[test]
    fn type3_fonts_are_held_to_their_rules() {
        hold(type3_cases());
    }

    #[test]
    fn the_first_use_of_a_font_counts() {
        hold(use_cases());
    }

    #[test]
    fn glyphs_have_text() {
        hold(unicode_cases());
    }

    #[test]
    fn what_a_token_reader_gives_up_on() {
        assert_eq!(tokens(b"1 (2", false).count(), 1);
        assert_eq!(
            names_in("5 /A /\u{100}"),
            HashSet::from(["A".to_owned(), "?".to_owned()])
        );
    }

    #[test]
    fn nodes_do_not_know_every_property() {
        let bytes = page("", truetype(WIDE, "/Flags 4", SYMBOL_TTF));
        let limits = Limits::default();
        let doc = Document::open_all(&bytes, &limits).unwrap();
        let kept = graphics::Kept::default();
        let cx = Cx::new(&doc, Flavour::from_name("2b").unwrap(), &kept, 0, Rc::default());
        let dict = cx.catalog().unwrap();
        let used = Use::new(&cx, dict);
        let show = Show {
            font: &used,
            mode: 0,
            strings: &[b"A"],
            mark: None,
            owner: dict,
        };
        let shown = glyphs(&cx, &show, &mut Met::new());
        for node in shown.into_iter().chain([font(&cx, dict, 0)]) {
            assert!(node.prop("renderingMode", &cx).is_some() && node.prop("madeUp", &cx).is_none());
        }
    }
}
