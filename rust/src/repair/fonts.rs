//! Fonts and the programs embedded for them: every glyph shown has to be in the program, and as wide there as the font's
//! dictionary says. That is where readers take the place of the next glyph from, so it is the program that is changed.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;

use super::draft::{Draft, Spot, name, reference};
use crate::common::encoding::Base;
use crate::common::{glyphs, sfnt};
use crate::document::{Dict, Form, Object, Value};
use crate::pdfa::fonts::cmap::collection;
use crate::pdfa::fonts::names;
use crate::pdfa::fonts::program::{Format, Program, TrueType};
use crate::pdfa::fonts::{Embedded, Shown, Used};
use crate::pdfa::{self, Flavour};

mod cff;
mod missing;
mod truetype;
mod type1;

pub use missing::Font;

/// Which glyph of a program.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Glyph {
    /// By index, or in a CID-keyed program by CID.
    Index(u16),
    Name(Vec<u8>),
}

impl Glyph {
    /// The index of a glyph of a program that goes by them.
    fn index(&self) -> u16 {
        match self {
            Self::Index(index) => *index,
            Self::Name(_) => 0,
        }
    }

    /// The name of a glyph of a program that goes by them.
    fn name(&self) -> &[u8] {
        match self {
            Self::Index(_) => b".notdef",
            Self::Name(name) => name,
        }
    }
}

/// What to do to a program.
pub(crate) struct Edit {
    pub(crate) source: Glyph,
    /// The width to give it, for 1000 units an em.
    pub(crate) width: f64,
    /// To a copy of it, not to the glyph itself.
    pub(crate) new: bool,
    /// The CID of the copy, in a CID-keyed program.
    pub(crate) cid: Option<u16>,
}

/// A name for a copy of the glyph `source` that is not `taken`, from which readers still know its text.
pub(crate) fn fresh(source: &[u8], taken: impl Fn(&[u8]) -> bool) -> Vec<u8> {
    let source = if source == b".notdef" { b"space" } else { source };
    if !taken(source) {
        return source.to_vec();
    }
    let numbered = (1_u32..).map(|n| [source, format!(".{n}").as_bytes()].concat());
    numbered.into_iter().find(|name| !taken(name)).unwrap_or_default()
}

/// What is asked of a font that only sets invisible text, and has no program.
const UNSEEN: [&str; 5] = ["6.2.11.2-4", "6.2.11.2-5", "6.2.11.2-6", "6.2.11.6-2", "6.2.11.6-3"];

const WIDTHS: &str = "a font program's glyph widths are made those its font states, which the text is set with";
const GLYPHS: &str = "a font program gets the glyphs text refers to and it lacks, as readers show them";

/// Mend the fonts when the rules ask for it, and for `print` always: the rules judge a font as it is first used, and one
/// that first sets invisible text may set visible text later on.
pub(crate) fn mend(draft: &mut Draft, flavour: Flavour, rules: &HashSet<String>, given: &[Font], print: bool) {
    let is_asked = |rule: &String| rule.starts_with("6.2.11.") || rule == "6.1.8-1";
    if !print && !rules.iter().any(is_asked) {
        return;
    }
    for font in fonts(draft) {
        dictionary(draft, &font, flavour, rules);
    }
    for mut font in pdfa::fonts_used(&draft.doc, flavour) {
        let spot = Spot::object(font.num);
        let kind = draft.name(&spot, b"Subtype").unwrap_or_default().to_vec();
        if kind == b"Type3" {
            widths(draft, &spot, &mut font);
            procedures(draft, &spot, &font.codes);
            continue;
        }
        let Some((file, program)) = program(draft, &mut font) else {
            // Text nobody sees needs no font; what the rules ask for besides, any will do for.
            if font.visible || UNSEEN.iter().any(|rule| rules.contains(*rule)) {
                missing::mend(draft, &spot, &font.codes, given);
            } else {
                unembedded(draft, &spot, &kind, &font.codes);
            }
            continue;
        };
        if kind == b"Type0" {
            composite(draft, &spot, &file, &program, &font.codes);
            continue;
        }
        widths(draft, &spot, &mut font);
        match &program {
            Program::TrueType(program) if kind == b"TrueType" => {
                truetype(draft, &spot, &file, program, &font.codes);
            }
            _ => named(draft, &spot, &file, &font.codes),
        }
    }
}

/// The program embedded for a font, when it can be read.
fn program(draft: &Draft, font: &mut Used) -> Option<(Embedded, Program)> {
    let file = font.program.take()?;
    let data = draft.data(file.num, false).unwrap_or_default();
    Program::read(file.format, data).map(|program| (file, program))
}

/// The names of the fonts that text is set in and that are not there.
pub(crate) fn lacking(draft: &mut Draft, flavour: Flavour) -> BTreeSet<String> {
    fonts(draft);
    let lacks = |font: &mut Used| {
        draft.name(&Spot::object(font.num), b"Subtype") != Some(b"Type3") && program(draft, font).is_none()
    };
    let mut used = pdfa::fonts_used(&draft.doc, flavour);
    let lacking = used.iter_mut().filter_map(|font| lacks(font).then_some(font.num));
    lacking
        .flat_map(|num| missing::names(draft, &Spot::object(num)))
        .collect()
}

/// Every font resources name, made an object of its own.
fn fonts(draft: &mut Draft) -> Vec<Spot> {
    let holders = draft.dicts();
    let resources = holders.iter().filter_map(|holder| draft.get(holder, b"Resources"));
    let lists: Vec<Spot> = resources.filter_map(|r| draft.get(&r, b"Font")).collect();
    for list in lists {
        for key in draft.keys(&list) {
            if let Some(font) = draft.get(&list, &key).filter(|font| !font.is_object())
                && let Some(value) = draft.at(&font).map(|font| font.value.clone())
            {
                let num = draft.add(value);
                draft.set(&list, &key, reference(num));
            }
        }
    }
    let fonts = draft.resources(b"Font").into_iter();
    fonts
        .filter(|font| font.is_object() && draft.dict(font).is_some())
        .collect()
}

/// The dictionary that describes a font: its own, or its descendant's.
fn own(draft: &Draft, font: &Spot) -> Spot {
    let descendant = draft
        .get(font, b"DescendantFonts")
        .and_then(|d| draft.items(&d).first().cloned());
    descendant.unwrap_or_else(|| font.clone())
}

// ---- What the dictionaries say ----

fn dictionary(draft: &mut Draft, font: &Spot, flavour: Flavour, rules: &HashSet<String>) {
    let own = own(draft, font);
    let descriptor = draft.get(&own, b"FontDescriptor");
    for dict in [font, &own] {
        if draft.name(dict, b"Type") != Some(b"Font") {
            draft.set(dict, b"Type", name(b"Font"));
            draft.note("6.2.11.2", "a font says that it is one");
        }
        if draft.name(dict, b"BaseFont").is_none() && draft.name(dict, b"Subtype") != Some(b"Type3") {
            let given = descriptor.as_ref().and_then(|d| draft.name(d, b"FontName"));
            let given = given.unwrap_or(b"Unnamed").to_vec();
            draft.set(dict, b"BaseFont", name(&given));
            draft.note("6.2.11.2", "a font without a name gets one");
        }
    }
    let encoding = draft.get(font, b"Encoding");
    if let Some(descriptor) = descriptor {
        for key in [b"FontFile".as_slice(), b"FontFile2"] {
            if let Some(file) = draft.get(&descriptor, key)
                && draft.remove(&file, b"Subtype")
            {
                draft.note(
                    "6.2.11.2",
                    "a font program's /Subtype, which its kind has not, is removed",
                );
            }
        }
        for (key, rule) in [(b"CharSet".as_slice(), "6.2.11.4.2-1"), (b"CIDSet", "6.2.11.4.2-2")] {
            if rules.contains(rule) && draft.remove(&descriptor, key) {
                draft.note(
                    "6.2.11.4.2",
                    format!(
                        "the list of a font's glyphs (/{}), which need not be there and is wrong, is removed",
                        String::from_utf8_lossy(key)
                    ),
                );
            }
        }
        if draft.name(&own, b"Subtype") == Some(b"CIDFontType2")
            && draft.has(&descriptor, b"FontFile2")
            && draft.name(&own, b"CIDToGIDMap") != Some(b"Identity")
            && !draft.get(&own, b"CIDToGIDMap").is_some_and(|map| draft.is_stream(&map))
        {
            draft.set(&own, b"CIDToGIDMap", name(b"Identity"));
            draft.note(
                "6.2.11.3.2",
                "a font says that its CIDs are glyph indices, as readers assume",
            );
        }
    }
    if rules.contains("6.2.11.3.1-1")
        && let Some(encoding) = encoding
    {
        system(draft, &own, &encoding, flavour.part);
    }
}

/// See that a composite font has the character collection of its `CMap`.
fn system(draft: &mut Draft, own: &Spot, encoding: &Spot, part: u8) {
    let text = |text: &[u8]| Value::String(text.to_vec(), Form::Literal);
    let info = if draft.is_stream(encoding) {
        let info = |of: &Spot| {
            let info = draft.get(of, b"CIDSystemInfo");
            info.and_then(|info| draft.at(&info)).map(|info| info.value.clone())
        };
        let Some(info) = info(encoding) else {
            if let Some(given) = info(own) {
                draft.set(encoding, b"CIDSystemInfo", given);
                draft.note(
                    "6.2.11.3.1",
                    "a CMap says which character collection it is for: its font's",
                );
            }
            return;
        };
        info
    } else {
        let cmap = draft.at(encoding).and_then(Object::name).unwrap_or_default();
        let Some((ordering, supplement)) = collection(&String::from_utf8_lossy(cmap), part) else {
            return;
        };
        let entries = vec![
            (b"Registry".to_vec(), text(b"Adobe").into()),
            (b"Ordering".to_vec(), text(ordering.as_bytes()).into()),
            (b"Supplement".to_vec(), Value::Integer(supplement).into()),
        ];
        Value::Dict(Dict::from_entries(entries))
    };
    draft.set(own, b"CIDSystemInfo", info);
    draft.note("6.2.11.3.1", "a font gets the character collection its CMap is for");
}

/// See that a simple font has as many `/Widths` as it says it has codes, from what readers go by.
fn widths(draft: &mut Draft, font: &Spot, used: &mut Used) {
    let count = draft.get(font, b"Widths").map_or_default(|w| draft.items(&w).len());
    let count = i64::try_from(count).unwrap_or_default();
    let first = draft.integer(font, b"FirstChar");
    let end = first.map(|first| first.saturating_add(count).saturating_sub(1));
    if end.is_some() && end == draft.integer(font, b"LastChar") {
        return;
    }
    if let Some((first, end)) = first.zip(end).filter(|_| count > 0) {
        draft.set(font, b"LastChar", Value::Integer(end));
        let all = draft.get(font, b"Widths").map_or_default(|w| draft.numbers(&w));
        for shown in &mut used.codes {
            let place = usize::try_from(i64::from(shown.code).saturating_sub(first)).ok();
            if let Some(width) = place.and_then(|p| all.get(p)) {
                shown.stated = *width;
            }
        }
    } else {
        used.codes.iter_mut().for_each(|shown| shown.stated = shown.width);
        let codes = used.codes.iter().map(|shown| shown.code);
        let (first, last) = (codes.clone().min().unwrap_or(0), codes.max().unwrap_or(0));
        let of = |code| used.codes.iter().find(|shown| shown.code == code);
        let all: Vec<f64> = (first..=last)
            .map(|code| of(code).map_or(0.0, |shown| shown.width))
            .collect();
        draft.set(font, b"FirstChar", Value::Integer(first.into()));
        draft.set(font, b"LastChar", Value::Integer(last.into()));
        draft.set(font, b"Widths", numbers(&all));
    }
    draft.note("6.2.11.2", "a font without widths for all of its codes gets them");
}

fn numbers(all: &[f64]) -> Value {
    Value::Array(all.iter().map(|n| Value::Real(*n).into()).collect())
}

// ---- What the programs lack ----

/// What a font's program needs, and which code each of the new glyphs is for.
struct Plan {
    edits: Vec<Edit>,
    /// The place in `edits` of the glyph a code gets instead of its own.
    moved: BTreeMap<i32, usize>,
}

/// How far a glyph's width in the program may be from the stated one.
const CLOSE: f64 = 1.0;

/// Plan what `codes` need. `source` says which glyph each has, or the one its new glyph is to look like.
fn plan(codes: &[Shown], source: impl Fn(&Shown) -> Result<Glyph, Glyph>) -> Plan {
    let mut edits: Vec<Edit> = Vec::new();
    let mut moved = BTreeMap::new();
    // How wide each glyph is in the end.
    let mut settled: HashMap<Glyph, f64> = HashMap::new();
    for shown in codes {
        let near = |width: f64| (width - shown.stated).abs() <= CLOSE;
        let looks = match source(shown) {
            Ok(_) if !shown.visible => continue,
            Ok(glyph) => match settled.get(&glyph) {
                Some(width) if near(*width) => continue,
                Some(_) => glyph,
                None => {
                    if near(shown.width) {
                        settled.insert(glyph, shown.width);
                    } else {
                        settled.insert(glyph.clone(), shown.stated);
                        edits.push(Edit {
                            source: glyph,
                            width: shown.stated,
                            new: false,
                            cid: None,
                        });
                    }
                    continue;
                }
            },
            Err(looks) => looks,
        };
        let same = edits.iter().position(|e| e.new && e.source == looks && near(e.width));
        moved.insert(shown.code, same.unwrap_or(edits.len()));
        if same.is_none() {
            edits.push(Edit {
                source: looks,
                width: shown.stated,
                new: true,
                cid: None,
            });
        }
    }
    Plan { edits, moved }
}

fn note_edits(draft: &mut Draft, plan: &Plan) {
    if plan.edits.iter().any(|edit| !edit.new) {
        draft.note("6.2.11.5", WIDTHS);
    }
    if plan.edits.iter().any(|edit| edit.new) {
        draft.note("6.2.11.4.1", GLYPHS);
    }
}

/// Give the font described at `own` another program under `key`: a descriptor of its own, as others may share the old.
fn set_program(draft: &mut Draft, own: &Spot, key: &[u8], entries: Vec<(&[u8], Value)>, data: &[u8]) {
    let file = draft.add_program(entries, data);
    let old = draft.get(own, b"FontDescriptor").and_then(|d| draft.dict(&d)).cloned();
    let descriptor = Spot::object(draft.add(Value::Dict(old.unwrap_or_default())));
    for stale in [
        b"FontFile".as_slice(),
        b"FontFile2",
        b"FontFile3",
        b"CharSet",
        b"CIDSet",
    ] {
        draft.remove(&descriptor, stale);
    }
    draft.set(&descriptor, key, reference(file));
    draft.set(own, b"FontDescriptor", reference(descriptor.num));
}

fn unreadable(draft: &mut Draft, font: &Spot) {
    let base = String::from_utf8_lossy(draft.name(font, b"BaseFont").unwrap_or_default()).into_owned();
    draft.refuse(format!(
        "the program embedded for the font {base} cannot be edited, which it has to be"
    ));
}

/// Edit the CFF or Type 1 program `file`, and give it to the font described at `own`.
fn edit_outlines(draft: &mut Draft, own: &Spot, file: &Embedded, edits: &[Edit]) -> Option<Vec<Glyph>> {
    let data = draft.data(file.num, false).unwrap_or_default();
    let integer = |n: usize| i64::try_from(n).map_or(Value::Null, Value::Integer);
    if file.format == Format::Type1 {
        let ((data, [head, private, tail]), glyphs) = type1::edit(&data, edits)?;
        let lengths = vec![
            (b"Length1".as_slice(), integer(head)),
            (b"Length2", integer(private)),
            (b"Length3", integer(tail)),
        ];
        set_program(draft, own, b"FontFile", lengths, &data);
        return Some(glyphs);
    }
    let kind = draft
        .name(&Spot::object(file.num), b"Subtype")
        .unwrap_or_default()
        .to_vec();
    let is_table = file.format == Format::OpenTypeCff;
    let table = if is_table {
        sfnt::table(&data, *b"CFF ")
    } else {
        Some(data.as_slice())
    };
    let (table, glyphs) = cff::edit(table.unwrap_or_default(), edits)?;
    let data = if is_table {
        sfnt::with_tables(&data, vec![(*b"CFF ", Some(table))])
    } else {
        Some(table)
    };
    data.map(|data| {
        set_program(draft, own, b"FontFile3", vec![(b"Subtype", name(&kind))], &data);
        glyphs
    })
}

/// Let `codes` of a simple font have the glyphs of these names.
/// Nothing when there are none.
fn set_differences(draft: &mut Draft, font: &Spot, codes: Vec<(i32, Vec<u8>)>) {
    if codes.is_empty() {
        return;
    }
    let old = draft.get(font, b"Encoding");
    let named = old.as_ref().and_then(|e| draft.at(e)).and_then(Object::name);
    let named = named.map(<[u8]>::to_vec);
    let mut encoding = old.and_then(|e| draft.dict(&e)).cloned().unwrap_or_default();
    if let Some(named) = named {
        encoding.set(b"BaseEncoding", name(&named).into());
    }
    encoding.set(b"Type", name(b"Encoding").into());
    let encoding = Spot::object(draft.add(Value::Dict(encoding)));
    let differences = draft.get(&encoding, b"Differences");
    let mut list = differences
        .and_then(|d| draft.at(&d))
        .and_then(Object::array)
        .unwrap_or_default()
        .to_vec();
    for (code, glyph) in codes {
        list.push(Value::Integer(code.into()).into());
        list.push(name(&glyph).into());
    }
    draft.set(&encoding, b"Differences", Value::Array(list));
    draft.set(font, b"Encoding", reference(encoding.num));
}

/// A simple font whose program knows its glyphs by name.
fn named(draft: &mut Draft, font: &Spot, file: &Embedded, codes: &[Shown]) {
    let plan = plan(codes, |shown| {
        let glyph = shown
            .glyph
            .as_deref()
            .filter(|_| shown.present && shown.name.as_deref() != Some(".notdef"));
        glyph
            .map(|glyph| Glyph::Name(glyph.as_bytes().to_vec()))
            .ok_or_else(|| Glyph::Name(b".notdef".to_vec()))
    });
    if plan.edits.is_empty() {
        return;
    }
    let Some(glyphs) = edit_outlines(draft, font, file, &plan.edits) else {
        unreadable(draft, font);
        return;
    };
    note_edits(draft, &plan);
    let names = plan
        .moved
        .iter()
        .filter_map(|(code, at)| Some(*code).zip(glyphs.get(*at)));
    let names = names.map(|(code, glyph)| (code, glyph.name().to_vec()));
    set_differences(draft, font, names.collect());
}

/// A font without a program, for text nobody sees: a code without a glyph name gets one.
fn unembedded(draft: &mut Draft, font: &Spot, kind: &[u8], codes: &[Shown]) {
    let nameless = codes.iter().filter(|shown| shown.name.as_deref() == Some(".notdef"));
    let nameless: Vec<(i32, Vec<u8>)> = nameless.map(|shown| (shown.code, b"space".to_vec())).collect();
    if kind != b"Type0" && !nameless.is_empty() {
        set_differences(draft, font, nameless);
        draft.note(
            "6.2.11.8",
            "a code of an invisible text without a glyph stands for a space",
        );
    }
}

// ---- TrueType ----

/// The flags of a font descriptor.
const SYMBOLIC: i64 = 4;
const NONSYMBOLIC: i64 = 32;

/// Whether the font says how its codes lead to glyphs as PDF/A asks, given its program.
fn is_told(draft: &Draft, font: &Spot, program: &TrueType, symbolic: bool) -> bool {
    let encoding = draft.get(font, b"Encoding");
    let base = encoding.as_ref().and_then(|e| {
        let own = draft.at(e).and_then(Object::name);
        own.or_else(|| draft.name(e, b"BaseEncoding"))
    });
    let (count, symbols) = (program.cmaps(), program.has_cmap(3, 0));
    if symbolic {
        return base.is_none() && (count == 1 || symbols);
    }
    let differences = encoding.and_then(|e| draft.get(&e, b"Differences"));
    let known = differences.is_none_or(|d| {
        let names = draft.items(&d);
        let mut names = names.iter().filter_map(|n| draft.at(n).and_then(Object::name));
        program.has_cmap(3, 1) && names.all(|n| names::unicode(&String::from_utf8_lossy(n)).is_some())
    });
    matches!(base, Some(b"MacRomanEncoding" | b"WinAnsiEncoding")) && known && count > usize::from(symbols)
}

fn truetype(draft: &mut Draft, font: &Spot, file: &Embedded, program: &TrueType, codes: &[Shown]) {
    let data = draft.data(file.num, false).unwrap_or_default();
    let descriptor = draft.get(font, b"FontDescriptor");
    let flags = descriptor
        .as_ref()
        .and_then(|d| draft.integer(d, b"Flags"))
        .unwrap_or(0);
    let symbolic = flags & SYMBOLIC != 0;
    // As 9.6.6.4 says, and as readers do for a symbolic font with a named encoding.
    let named = !symbolic
        || draft
            .get(font, b"Encoding")
            .is_some_and(|e| draft.at(&e).is_some_and(|e| e.name().is_some()));
    let reader = |shown: &Shown| {
        u8::try_from(shown.code).ok().and_then(|code| {
            let name = shown.glyph.clone().or_else(|| Base::Standard.name(code));
            glyphs::shown(&data, code, &name.unwrap_or_default(), named)
        })
    };
    let given = codes;
    let codes = codes.iter().map(|shown| {
        let gid = reader(shown);
        Shown {
            gid,
            width: gid.map_or(shown.width, |gid| program.glyph_width(gid).into()),
            ..shown.clone()
        }
    });
    let codes = &codes.collect::<Vec<_>>();
    // Nor is it told where the rules do not find a glyph that is there, or find another.
    let same = |(rules, readers): (&Shown, &Shown)| {
        readers.gid.is_none() || readers.present && (rules.width - readers.width).abs() <= CLOSE
    };
    let told = is_told(draft, font, program, symbolic) && given.iter().zip(codes).all(same);
    let plan = plan(codes, |shown| {
        let gid = shown.gid.filter(|_| shown.name.as_deref() != Some(".notdef"));
        gid.map(Glyph::Index).ok_or(Glyph::Index(shown.gid.unwrap_or(0)))
    });
    if told && plan.edits.is_empty() {
        return;
    }
    // Readers that find CFF outlines here go by those, whatever `cmap` is made.
    if sfnt::table(&data, *b"CFF ").is_some() {
        unreadable(draft, font);
        return;
    }
    let edited = if plan.edits.is_empty() {
        Some((data, Vec::new()))
    } else {
        truetype::edit(&data, &plan.edits)
    };
    let Some((mut data, glyphs)) = edited else {
        unreadable(draft, font);
        return;
    };
    note_edits(draft, &plan);
    if !told || !plan.moved.is_empty() {
        let glyph = |shown: &Shown| {
            let moved = plan.moved.get(&shown.code).and_then(|at| glyphs.get(*at));
            moved.map(Glyph::index).or(shown.gid)
        };
        // Without its /Encoding the font may already lead to the same glyphs.
        let same = symbolic
            && plan.moved.is_empty()
            && (program.cmaps() == 1 || program.has_cmap(3, 0))
            && codes.iter().all(|shown| {
                let code = u32::try_from(shown.code).unwrap_or_default();
                program.has(code, None) && program.by_code(code) == shown.gid
            });
        if !same {
            let codes = codes
                .iter()
                .filter_map(|shown| u8::try_from(shown.code).ok().zip(glyph(shown)));
            data = truetype::with_codes(&data, &codes.collect::<Vec<_>>());
        }
        if draft.remove(font, b"Encoding") {
            to_unicode(draft, font, codes);
        }
        draft.note(
            "6.2.11.6",
            "a TrueType font leads from codes to glyphs as PDF/A asks, to the same ones as before",
        );
        if !symbolic {
            let old = descriptor.and_then(|d| draft.dict(&d)).cloned().unwrap_or_default();
            let own = Spot::object(draft.add(Value::Dict(old)));
            draft.set(&own, b"Flags", Value::Integer((flags | SYMBOLIC) & !NONSYMBOLIC));
            draft.set(font, b"FontDescriptor", reference(own.num));
        } else if same && plan.edits.is_empty() {
            return;
        }
    }
    let length = i64::try_from(data.len()).unwrap_or_default();
    let key: &[u8] = if draft
        .get(font, b"FontDescriptor")
        .is_some_and(|d| draft.has(&d, b"FontFile2"))
    {
        b"FontFile2"
    } else {
        b"FontFile3"
    };
    let mut entries = vec![(b"Length1".as_slice(), Value::Integer(length))];
    if key == b"FontFile3" {
        entries.push((b"Subtype", name(b"OpenType")));
    }
    set_program(draft, font, key, entries, &data);
}

/// Keep what the glyph names of an `/Encoding` say of the text, for a font that loses it.
fn to_unicode(draft: &mut Draft, font: &Spot, codes: &[Shown]) {
    if draft.has(font, b"ToUnicode") {
        return;
    }
    let texts = codes
        .iter()
        .filter_map(|shown| Some((shown.code, shown.text.as_deref()?)));
    let lines: Vec<String> = texts
        .map(|(code, text)| {
            let units: Vec<String> = text.encode_utf16().map(|unit| format!("{unit:04X}")).collect();
            format!("<{code:02X}> <{}>", units.concat())
        })
        .collect();
    let mut map = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) \
         /Ordering (UCS) /Supplement 0 >> def\n/CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n\
         1 begincodespacerange\n<00> <FF>\nendcodespacerange\n",
    );
    for some in lines.chunks(100) {
        let _ = write!(map, "{} beginbfchar\n{}\nendbfchar\n", some.len(), some.join("\n"));
    }
    map += "endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n";
    let map = draft.add_stream(Vec::new(), map.as_bytes());
    draft.set(font, b"ToUnicode", reference(map));
}

// ---- Composite fonts ----

fn composite(draft: &mut Draft, font: &Spot, file: &Embedded, program: &Program, codes: &[Shown]) {
    let mut plan = chosen(program, codes);
    if plan.edits.is_empty() {
        return;
    }
    // Others may share the descendant.
    let descendant = own(draft, font);
    let copy = draft.at(&descendant).map_or(Value::Null, |d| d.value.clone());
    let own = Spot::object(draft.add(copy));
    draft.set(font, b"DescendantFonts", Value::Array(vec![reference(own.num).into()]));

    let moved = codes
        .iter()
        .filter_map(|shown| Some(shown).zip(plan.moved.get(&shown.code).copied()));
    let moved: Vec<(&Shown, usize)> = moved.collect();
    let most = codes.iter().map(|shown| shown.cid).max().unwrap_or(0);
    // The first CID nothing has.
    let mut free = i64::from(most).max(match program {
        Program::Keyed(keyed) => keyed.glyphs.keys().max().copied().unwrap_or(0).into(),
        Program::TrueType(program) => i64::from(program.count) - 1,
        Program::Named(_) => 0,
    }) + 1;
    let mut cids: BTreeMap<i32, u16> = BTreeMap::new();
    // Those that move have a CID in the end: the one asked for, which the program lacks, or a free one.
    let mut settle = |shown: &Shown| {
        let cid = u16::try_from(if shown.cid == 0 { free } else { shown.cid.into() }).ok();
        free += i64::from(shown.cid == 0);
        cid
    };
    if let Program::Keyed(_) = program {
        plan.edits.retain(|edit| !edit.new);
        for (shown, _) in &moved {
            let Some(cid) = settle(shown) else { continue };
            cids.insert(shown.code, cid);
            plan.edits.push(Edit {
                source: Glyph::Index(0),
                width: shown.stated,
                new: true,
                cid: Some(cid),
            });
        }
    }
    let glyphs = if let Program::TrueType(_) = program {
        let data = draft
            .data(file.num, false)
            .and_then(|data| truetype::edit(&data, &plan.edits));
        data.map(|(data, glyphs)| {
            let length = i64::try_from(data.len()).unwrap_or_default();
            set_program(
                draft,
                &own,
                b"FontFile2",
                vec![(b"Length1", Value::Integer(length))],
                &data,
            );
            glyphs
        })
    } else {
        edit_outlines(draft, &own, file, &plan.edits)
    };
    let Some(glyphs) = glyphs else {
        unreadable(draft, font);
        return;
    };
    note_edits(draft, &plan);
    let glyph = |at: usize| glyphs.get(at).map_or(0, Glyph::index);
    match program {
        Program::Keyed(_) => {}
        Program::Named(_) => cids.extend(moved.iter().map(|(shown, at)| (shown.code, glyph(*at)))),
        Program::TrueType(program) => {
            if !moved.is_empty() {
                let old = draft.get(&own, b"CIDToGIDMap").filter(|map| draft.is_stream(map));
                let old = old.and_then(|map| draft.data(map.num, false));
                let mut map = old.unwrap_or_else(|| (0..program.count).flat_map(u16::to_be_bytes).collect());
                for (shown, at) in &moved {
                    let Some(cid) = settle(shown) else { continue };
                    cids.insert(shown.code, cid);
                    let place = 2 * usize::from(cid);
                    map.resize(map.len().max(place + 2), 0);
                    let own = map.iter_mut().skip(place);
                    own.zip(glyph(*at).to_be_bytes()).for_each(|(to, byte)| *to = byte);
                }
                let map = draft.add_stream(Vec::new(), &map);
                draft.set(&own, b"CIDToGIDMap", reference(map));
            }
        }
    }
    renumber(draft, font, &own, codes, cids);
}

/// What to do for each code of a composite font with this program.
fn chosen(program: &Program, codes: &[Shown]) -> Plan {
    plan(codes, |shown| {
        let cid = u16::try_from(shown.cid).unwrap_or(0);
        let there = shown.present && shown.name.as_deref() != Some(".notdef") && cid != 0;
        match program {
            Program::TrueType(_) if cid == 0 => Err(Glyph::Index(0)),
            // Readers show nothing for a glyph beyond the last.
            Program::TrueType(_) => shown.gid.map(Glyph::Index).ok_or(Glyph::Index(u16::MAX)),
            _ if there => Ok(Glyph::Index(cid)),
            _ => Err(Glyph::Index(0)),
        }
    })
}

/// Let codes of a composite font stand for these CIDs, as wide as they are.
fn renumber(draft: &mut Draft, font: &Spot, own: &Spot, codes: &[Shown], mut cids: BTreeMap<i32, u16>) {
    let shown = |code: &i32| codes.iter().find(|shown| shown.code == *code);
    cids.retain(|code, cid| shown(code).is_some_and(|shown| shown.cid != i32::from(*cid)));
    if cids.is_empty() {
        return;
    }
    let widths = draft.get(own, b"W");
    let widths = widths.and_then(|w| draft.at(&w)).and_then(Object::array);
    let mut widths = widths.unwrap_or_default().to_vec();
    for (code, cid) in &cids {
        widths.push(Value::Integer((*cid).into()).into());
        widths.push(numbers(&[shown(code).map_or(0.0, |shown| shown.stated)]).into());
    }
    draft.set(own, b"W", Value::Array(widths));
    recode(draft, font, own, &cids, false);
}

/// Let these codes of a composite font stand for other CIDs; `all` when they are all it shows.
fn recode(draft: &mut Draft, font: &Spot, own: &Spot, cids: &BTreeMap<i32, u16>, all: bool) {
    let encoding = draft.get(font, b"Encoding").unwrap_or(font.key(b"Encoding"));
    let info = draft
        .get(own, b"CIDSystemInfo")
        .and_then(|info| draft.dict(&info))
        .cloned();
    let info = info.unwrap_or_else(|| {
        let text = |text: &[u8]| Value::String(text.to_vec(), Form::Literal);
        Dict::from_entries(vec![
            (b"Registry".to_vec(), text(b"Adobe").into()),
            (b"Ordering".to_vec(), text(b"Identity").into()),
            (b"Supplement".to_vec(), Value::Integer(0).into()),
        ])
    });
    let mut chars = String::new();
    for some in cids.iter().collect::<Vec<_>>().chunks(100) {
        let lines: Vec<String> = some.iter().map(|(code, cid)| format!("<{code:04X}> {cid}\n")).collect();
        let _ = write!(chars, "{} begincidchar\n{}endcidchar\n", some.len(), lines.concat());
    }
    if draft.is_stream(&encoding) {
        let data = draft.data(encoding.num, false).unwrap_or_default();
        let end = data.windows(7).rposition(|w| w == b"endcmap").unwrap_or(data.len());
        let (head, tail) = data.split_at_checked(end).unwrap_or((&data, &[]));
        let entries = draft.dict(&encoding).cloned().unwrap_or_default();
        let num = draft.add_stream(Vec::new(), &[head, chars.as_bytes(), tail].concat());
        for (key, value) in entries.entries() {
            if !matches!(key.as_slice(), b"Length" | b"Filter" | b"DecodeParms") {
                draft.set(&Spot::object(num), key, value.value.clone());
            }
        }
        draft.set(font, b"Encoding", reference(num));
    } else {
        let base = draft.at(&encoding).and_then(Object::name).unwrap_or_default().to_vec();
        let text = String::from_utf8_lossy(&base).into_owned();
        let vertical = i64::from(base.ends_with(b"V"));
        let space = "1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n";
        let (start, uses) = if all && cids.keys().all(|code| *code <= 0xFFFF) {
            (space.to_owned(), false)
        } else if base.starts_with(b"Identity-") {
            // All codes but these are their own CIDs.
            let mut from = 0;
            let mut ranges = Vec::new();
            for code in cids.keys().copied().chain([0x1_0000]) {
                if from < code {
                    ranges.push(format!("<{from:04X}> <{:04X}> {from}\n", code - 1));
                }
                from = code + 1;
            }
            let ranges: Vec<String> = ranges
                .chunks(100)
                .map(|some| format!("{} begincidrange\n{}endcidrange\n", some.len(), some.concat()))
                .collect();
            (format!("{space}{}", ranges.concat()), false)
        } else {
            (String::new(), true)
        };
        let using = if uses {
            format!("/{text} usecmap\n")
        } else {
            String::new()
        };
        let map = format!(
            "%!PS-Adobe-3.0 Resource-CMap\n/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n{using}\
             /CMapName /{text}-Mended def\n/CMapType 1 def\n/WMode {vertical} def\n{start}{chars}endcmap\n\
             CMapName currentdict /CMap defineresource pop\nend\nend\n"
        );
        let mut entries = vec![
            (b"Type".as_slice(), name(b"CMap")),
            (b"CMapName", name(format!("{text}-Mended").as_bytes())),
            (b"CIDSystemInfo", Value::Dict(info.clone())),
            (b"WMode", Value::Integer(vertical)),
        ];
        if uses {
            entries.push((b"UseCMap", name(&base)));
        }
        let num = draft.add_stream(entries, map.as_bytes());
        draft.set(font, b"Encoding", reference(num));
        draft.set(own, b"CIDSystemInfo", Value::Dict(info));
    }
}

// ---- Type 3 ----

/// A Type 3 font, whose glyphs are contents that begin with their widths.
fn procedures(draft: &mut Draft, font: &Spot, codes: &[Shown]) {
    let Some(old) = draft.get(font, b"CharProcs") else {
        return;
    };
    let plan = plan(codes, |shown| {
        let glyph = shown.name.as_ref().filter(|name| shown.present && *name != ".notdef");
        glyph
            .map(|name| Glyph::Name(name.as_bytes().to_vec()))
            .ok_or_else(|| Glyph::Name(b".notdef".to_vec()))
    });
    if plan.edits.is_empty() {
        return;
    }
    let copy = draft.dict(&old).cloned().unwrap_or_default();
    let glyphs = Spot::object(draft.add(Value::Dict(copy)));
    draft.set(font, b"CharProcs", reference(glyphs.num));
    let mut names = Vec::new();
    for edit in &plan.edits {
        let source = edit.source.name();
        let content = draft
            .get(&glyphs, source)
            .and_then(|glyph| draft.data(glyph.num, false));
        let content = match content {
            Some(content) if !content.trim_ascii().is_empty() => {
                let start = content.iter().take_while(|b| b.is_ascii_whitespace()).count();
                let rest = content.get(start..).unwrap_or_default();
                let end = rest.iter().take_while(|b| !b.is_ascii_whitespace()).count();
                [edit.width.to_string().as_bytes(), rest.get(end..).unwrap_or_default()].concat()
            }
            // Readers show nothing.
            _ => format!("{} 0 d0", edit.width).into_bytes(),
        };
        let name = if edit.new {
            fresh(source, |name| draft.has(&glyphs, name))
        } else {
            source.to_vec()
        };
        let num = draft.add_stream(Vec::new(), &content);
        draft.set(&glyphs, &name, reference(num));
        names.push(name);
    }
    note_edits(draft, &plan);
    let moved = plan.moved.iter();
    let moved = moved.map(|(code, at)| (*code, names.get(*at).cloned().unwrap_or_default()));
    set_differences(draft, font, moved.collect());
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::pdfa::fonts::tests::{
        AB, CFF, CFF_OTF, CID_CFF, IDENTITY, SYMBOL_TTF, T1, TTF, WIDE, cmap, composite, page, simple_font, truetype,
    };
    use crate::repair::testing::{self, made, refused};

    pub(crate) fn edited(source: Glyph, width: f64, new: bool) -> Edit {
        Edit {
            source,
            width,
            new,
            cid: None,
        }
    }

    /// Where to cut something of `length` bytes: everywhere near its start, and here and there later on.
    pub(crate) fn lengths(length: usize) -> impl Iterator<Item = usize> {
        (0..length).filter(|at| *at < 400 || at % 97 == 0)
    }

    fn font_file() -> Vec<u8> {
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec()
    }

    const WIDTHS_MADE: &str = "a font program's glyph widths are made those";
    const GLYPHS_MADE: &str = "a font program gets the glyphs text refers to";
    const NONSYMBOLIC: &str = "/Flags 32";
    const TYPE1C: (&str, &str) = ("FontFile3", "/Subtype /Type1C");

    #[test]
    fn a_simple_fonts_program_gets_the_widths_and_glyphs_text_asks_for() {
        let programs: [(&str, (&str, &str), &[u8]); 3] = [
            ("proof.t1", ("FontFile", ""), T1),
            ("proof.cff", TYPE1C, CFF),
            ("proof-cff.otf", ("FontFile3", "/Subtype /OpenType"), CFF_OTF),
        ];
        for (name, file, program) in programs {
            let font = |entries: &str| {
                made(&page(
                    "(ABC) Tj",
                    simple_font("Type1", entries, NONSYMBOLIC, file, program),
                ))
            };
            // A is wider than its glyph, and C has none.
            font("/FirstChar 65 /LastChar 67 /Widths [650 700 300]")
                .did(&[WIDTHS_MADE, GLYPHS_MADE])
                .has(&["/Differences [67 /space]"]);
            // The same glyph for two codes with different widths, over an encoding there is.
            for encoding in ["<< /Differences [66 /A /A] >>", "/WinAnsiEncoding"] {
                let entries = format!("/FirstChar 65 /LastChar 67 /Widths [600 650 650] /Encoding {encoding}");
                let made = font(&entries);
                assert!(made.changes.contains(GLYPHS_MADE), "{name}");
            }
        }
        // One width for all its codes, and the glyph itself.
        let entries = "/FirstChar 65 /LastChar 66 /Widths [650 650] /Encoding << /Differences [66 /A] >>";
        let same = made(&page(
            "(AB) Tj",
            simple_font("Type1", entries, NONSYMBOLIC, TYPE1C, CFF),
        ));
        same.did(&[WIDTHS_MADE]);
        assert!(!same.changes.contains(GLYPHS_MADE));
        // An /Encoding by name stays under what is new.
        let entries = "/FirstChar 65 /LastChar 67 /Widths [600 700 300] /Encoding /WinAnsiEncoding";
        made(&page(
            "(ABC) Tj",
            simple_font("Type1", entries, NONSYMBOLIC, TYPE1C, CFF),
        ))
        .has(&["/BaseEncoding /WinAnsiEncoding", "/Differences [67 /space]"]);
    }

    #[test]
    fn a_truetype_program_gets_them_too() {
        let font = |entries: &str, flags: &str, file: (&str, &str), program: &[u8]| {
            made(&page(
                "<41428081> Tj",
                simple_font("TrueType", entries, flags, file, program),
            ))
        };
        let widths = "/FirstChar 65 /LastChar 129 /Widths [650 600";
        let widths = format!("{widths} {} 0 300]", "0 ".repeat(61));
        // Copies of one glyph, as wide as each code says, and the codes that lead to them.
        let entries = format!("{widths} /Encoding << /BaseEncoding /WinAnsiEncoding /Differences [66 /A] >>");
        for file in [("FontFile2", ""), ("FontFile3", "/Subtype /OpenType")] {
            font(&entries, "/Flags 32", file, TTF)
                .did(&[WIDTHS_MADE, GLYPHS_MADE, "a TrueType font leads from codes to glyphs"])
                .has(&["/ToUnicode", "/Flags 4", file.0])
                .lacks(&["/Encoding"]);
        }
        font(
            &format!("{widths} /ToUnicode 9 0 R"),
            "/Flags 4",
            ("FontFile2", ""),
            SYMBOL_TTF,
        )
        .did(&[WIDTHS_MADE]);
        // A program with several tables of codes, none of them for a symbolic font.
        made(&page("(A) Tj", truetype(WIDE, "/Flags 4", TTF))).did(&["a TrueType font leads from codes to glyphs"]);
        // An encoding symbolic fonts have not leaves, and the text it told is kept.
        let told = made(&page(
            "(A) Tj",
            truetype(&format!("{WIDE} /Encoding /WinAnsiEncoding"), "/Flags 4", SYMBOL_TTF),
        ));
        told.lacks(&["/Encoding"]).has(&["/ToUnicode"]);
        // To veraPDF, fonts that share a program have the names of the first, and so the widths of other glyphs.
        let of = |name: &str, width: u32| {
            format!("/FirstChar 65 /LastChar 65 /Widths [{width}] /Encoding << /Differences [65 /{name}] >>")
        };
        // Every glyph with a width of its own, 600 but for the 35th, B.
        let count = sfnt::table(TTF, *b"maxp").unwrap()[4..6].to_vec();
        let glyphs = 0..u16::from_be_bytes([count[0], count[1]]);
        let widths = glyphs.flat_map(|gid| [if gid == 35 { 700_u16 } else { 600 }, 0]);
        let widths: Vec<u8> = widths.flat_map(u16::to_be_bytes).collect();
        let mut header = sfnt::table(TTF, *b"hhea").unwrap().to_vec();
        header.splice(34.., count);
        let program = sfnt::with_tables(TTF, vec![(*b"hhea", Some(header)), (*b"hmtx", Some(widths))]).unwrap();
        let mut both = truetype(&of("A", 600), "/Flags 32", &program);
        let mut second = both.iter().find(|(num, _)| *num == 5).unwrap().1.clone();
        second = String::from_utf8(second)
            .unwrap()
            .replace(&of("A", 600), &of("B", 700))
            .into_bytes();
        both.push((15, second));
        let shared = made(&page("(A) Tj /G 1 Tf (A) Tj", both));
        shared.did(&["a TrueType font leads from codes to glyphs"]);
        assert!(!shared.changes.contains(WIDTHS_MADE), "{}", shared.changes);
    }

    /// A width that is another, and codes the program has no glyph for, in each kind of program.
    #[test]
    fn a_composite_fonts_codes_get_glyphs_of_their_own() {
        let own = format!("{IDENTITY} /DW 600 /W [2 [650] 9 [300]]");
        let compact = ("FontFile3", "/Subtype /CIDFontType0C");
        let show = "<0002000500090000> Tj";
        for encoding in ["/Identity-H", "9 0 R"] {
            let font = |kind: &str, file: (&str, &str), program: &[u8]| {
                let encoding = format!("/Encoding {encoding}");
                let mut objects = composite(&encoding, kind, &own, "/Flags 4", file, program);
                objects.push((9, cmap(IDENTITY, "1 begincidrange <0000> <FFFF> 0 endcidrange")));
                made(&page(show, objects))
            };
            font("CIDFontType0", compact, CID_CFF).did(&[WIDTHS_MADE, GLYPHS_MADE]);
            font("CIDFontType0", compact, CFF).did(&[WIDTHS_MADE, GLYPHS_MADE]);
            font("CIDFontType2", ("FontFile2", ""), TTF).did(&[WIDTHS_MADE, GLYPHS_MADE]);
        }
        // A width alone.
        let own = format!("{IDENTITY} /DW 650 /CIDToGIDMap /Identity");
        let font = composite(
            "/Encoding /Identity-H",
            "CIDFontType2",
            &own,
            "/Flags 4",
            ("FontFile2", ""),
            TTF,
        );
        let wider = made(&page("<0002> Tj", font));
        assert!(wider.did(&[WIDTHS_MADE]).text.contains("/CIDToGIDMap /Identity"));
        // Glyphs beyond the last, through a map that is too short.
        let own = format!("{IDENTITY} /DW 600 /CIDToGIDMap 9 0 R");
        let mut objects = composite(
            "/Encoding /Identity-V",
            "CIDFontType2",
            &own,
            "/Flags 4",
            ("FontFile2", ""),
            TTF,
        );
        objects.push((9, testing::stream("", &[0, 0, 0, 1, 0xFF, 0])));
        made(&page("<0000000100020005> Tj", objects))
            .did(&[GLYPHS_MADE])
            .has(&["/WMode 1"]);
    }

    /// Codes for the first glyph, which is none, get a CID that is free, as long as there is one.
    #[test]
    fn a_code_without_a_glyph_gets_a_free_cid() {
        let compact = ("FontFile3", "/Subtype /CIDFontType0C");
        for (kind, file, program) in [
            ("CIDFontType0", compact, CID_CFF),
            ("CIDFontType2", ("FontFile2", ""), TTF),
        ] {
            let font = || {
                composite(
                    "/Encoding /Identity-H",
                    kind,
                    "/DW 600 /CIDToGIDMap /Identity",
                    "/Flags 4",
                    file,
                    program,
                )
            };
            made(&page("<0000> Tj", font()))
                .did(&[GLYPHS_MADE])
                .has(&["/Ordering <4964656E74697479>"]);
            assert!(refused(&page("<0000FFFF> Tj", font())).contains("6.2.11.8"));
        }
    }

    /// The codes of a `CMap` that comes with readers are changed on top of it.
    #[test]
    fn a_known_cmap_is_built_upon() {
        let own = "/CIDSystemInfo << /Registry (Adobe) /Ordering (Japan1) /Supplement 2 >> /DW 600";
        let file = ("FontFile3", "/Subtype /CIDFontType0C");
        let font = composite(
            "/Encoding /UniJIS-UCS2-H",
            "CIDFontType0",
            own,
            "/Flags 4",
            file,
            CID_CFF,
        );
        let made = made(&page("<0041FFFF> Tj", font));
        made.did(&[GLYPHS_MADE])
            .has(&["/UseCMap /UniJIS-UCS2-H", "/CMapName /UniJIS-UCS2-H-Mended"]);
    }

    #[test]
    fn dictionaries_say_what_they_have_to() {
        let file = ("FontFile2", "/Subtype /Other");
        let nameless = |objects: Vec<(u32, Vec<u8>)>, from: &str, to: &str| -> Vec<(u32, Vec<u8>)> {
            let change = |body: Vec<u8>| match String::from_utf8(body) {
                Ok(text) => text.replace(from, to).into_bytes(),
                Err(body) => body.into_bytes(),
            };
            objects.into_iter().map(|(num, body)| (num, change(body))).collect()
        };
        let entries = format!("{AB} /Encoding /WinAnsiEncoding");
        let font = simple_font("TrueType", &entries, NONSYMBOLIC, file, TTF);
        let font = nameless(font, "/Type /Font /BaseFont /ABCDEF+Proof", "");
        made(&page("(A) Tj", font)).has(&["/BaseFont /Proof"]).did(&[
            "a font says that it is one",
            "a font without a name gets one",
            "a font program's /Subtype",
        ]);
        let list = format!("{NONSYMBOLIC} /CharSet (/Z)");
        made(&page("(A) Tj", simple_font("Type1", AB, &list, TYPE1C, CFF))).lacks(&["/CharSet"]);
        // CIDs that are glyph indices, and a font that is not an object of its own.
        let own = format!("{IDENTITY} /DW 600");
        let font = composite(
            "/Encoding /Identity-H",
            "CIDFontType2",
            &own,
            "/Flags 4",
            ("FontFile2", ""),
            TTF,
        );
        made(&page("<0002> Tj", nameless(font, "/CIDToGIDMap /Identity", ""))).has(&["/CIDToGIDMap /Identity"]);
        let direct =
            "/Resources << /Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >> /Contents 4 0 R";
        made(&testing::file(
            "",
            direct,
            &[&testing::stream("", b"BT /F 9 Tf (A) Tj ET")],
        ))
        .did(&["is replaced"]);
    }

    /// The character collection of a font and of its `CMap` are the same.
    #[test]
    fn a_font_has_the_collection_of_its_cmap() {
        let file = ("FontFile2", "");
        let font = |encoding: &str, own: &str, dict: &str| {
            let own = format!("{own} /DW 600 /CIDToGIDMap /Identity");
            let encoding = format!("/Encoding {encoding}");
            let mut objects = composite(&encoding, "CIDFontType2", &own, "/Flags 4", file, TTF);
            objects.push((9, cmap(dict, "1 begincidchar <0002> 2 endcidchar")));
            page("<0002> Tj", objects)
        };
        let other = "/CIDSystemInfo << /Registry (Adobe) /Ordering (Other) /Supplement 0 >>";
        let font_is = "6.2.11.3.1 a font gets the character collection its CMap is for";
        made(&font("9 0 R", other, IDENTITY)).did(&[font_is]);
        made(&font("9 0 R", other, "")).did(&["6.2.11.3.1 a CMap says which character collection it is for"]);
        made(&font("/UniJIS-UCS2-H", other, ""))
            .did(&[font_is])
            .has(&["/Ordering <4A6170616E31>"]);
        assert!(refused(&font("9 0 R", "", "")).contains("6.2.11.3.1"));
        assert!(refused(&font("/Own-H", other, "")).contains("6.2.11.3"));
    }

    #[test]
    fn a_simple_font_has_as_many_widths_as_codes() {
        const GIVEN: &str = "a font without widths for all of its codes gets them";
        let font = |entries: &str| {
            let entries = format!("{entries} /Encoding /WinAnsiEncoding");
            made(&page(
                "(BC) Tj",
                simple_font("TrueType", &entries, NONSYMBOLIC, ("FontFile2", ""), TTF),
            ))
        };
        font("")
            .did(&[GIVEN])
            .has(&["/FirstChar 66", "/LastChar 67", "/Widths [600.0 600.0]"]);
        // The list there is counts, from the first code on.
        font("/FirstChar 65 /LastChar 90 /Widths [1 700]")
            .did(&[GIVEN, WIDTHS_MADE])
            .has(&["/LastChar 66"]);
    }

    #[test]
    fn a_program_that_cannot_be_edited_is_said() {
        // Widths in subroutines, or a table that is not there.
        let why = "the program embedded for the font ABCDEF+Proof cannot be edited";
        // Outlines readers take by their names, not by a `cmap`.
        let named = truetype(
            &format!("{WIDE} /Encoding << /Differences [65 /B] >>"),
            "/Flags 4",
            CFF_OTF,
        );
        assert!(refused(&page("(A) Tj", named)).contains(why));
        let short = sfnt::with_tables(TTF, vec![(*b"loca", None)]).unwrap();
        let font = truetype(
            "/FirstChar 65 /LastChar 66 /Widths [600 650] /Encoding << /BaseEncoding /WinAnsiEncoding /Differences [66 /A] >>",
            NONSYMBOLIC,
            &short,
        );
        assert!(refused(&page("(AB) Tj", font)).contains(why));
        let own = format!("{IDENTITY} /DW 600");
        let font = composite(
            "/Encoding /Identity-H",
            "CIDFontType2",
            &own,
            "/Flags 4",
            ("FontFile2", ""),
            &short,
        );
        assert!(refused(&page("<0000> Tj", font)).contains(why));
        // A glyph whose program begins with an operator there is none of, and one that begins with a call.
        let entries = "/FirstChar 65 /LastChar 66 /Widths [750 700]";
        let font = simple_font("Type1", entries, NONSYMBOLIC, ("FontFile", ""), &type1::tests::called());
        assert!(refused(&page("(AB) Tj", font)).contains(why));
        let place = CFF.windows(4).position(|w| w == [0xF9, 0x50, 0xBD, 22]).unwrap();
        let mut damaged = CFF.to_vec();
        damaged[place + 3] = 2;
        let entries = "/FirstChar 65 /LastChar 66 /Widths [600 750]";
        let font = simple_font("Type1", entries, NONSYMBOLIC, TYPE1C, &damaged);
        assert!(refused(&page("(AB) Tj", font)).contains(why));
    }

    /// A font whose text nobody sees needs no program, but its codes have to have glyphs.
    #[test]
    fn text_nobody_sees_gets_what_the_rules_ask_for() {
        let bare = |entries: &str| {
            let font = format!("<< /Type /Font /Subtype /TrueType /BaseFont /Own {entries} >>");
            page("3 Tr (A\\001) Tj", vec![(5, font.into_bytes())])
        };
        let whole = "/FirstChar 1 /LastChar 1 /Widths [0] /Encoding /WinAnsiEncoding";
        made(&bare(whole))
            .did(&["6.2.11.8 a code of an invisible text"])
            .lacks(&["/FontFile"]);
        let own = format!("<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Own /CIDToGIDMap /Identity {IDENTITY} >>");
        let font = "<< /Type /Font /Subtype /Type0 /BaseFont /Own /Encoding /Identity-H /DescendantFonts [8 0 R] >>";
        let composite = made(&page("3 Tr <0041> Tj", vec![(5, font.into()), (8, own.into())]));
        assert!(!composite.changes.contains("6.2.11"), "{}", composite.changes);
        // A line end in a string is also shown as a line feed.
        let entries = "/FirstChar 13 /LastChar 13 /Widths [650] /Encoding << /Differences [10 /A 13 /A] >>";
        made(&page(
            "(\r) Tj",
            simple_font("Type1", entries, NONSYMBOLIC, TYPE1C, CFF),
        ))
        .has(&["10 /A 13 /A 10 /A.1]"]);
        // The same glyph for a text that is seen and one that is not.
        let entries = "/FirstChar 65 /LastChar 66 /Widths [600 900] /Encoding << /Differences [66 /A] >>";
        let hidden = made(&page(
            "(A) Tj 3 Tr (B) Tj 0 Tr <43> Tj",
            simple_font("Type1", entries, NONSYMBOLIC, TYPE1C, CFF),
        ));
        assert!(!hidden.changes.contains(WIDTHS_MADE), "{}", hidden.changes);
        // A font only a graphics state has, and not as an object.
        let direct = "/Font [<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> 9]";
        let state = (25, format!("<< /Type /ExtGState {direct} >>").into_bytes());
        assert!(refused(&page("/E gs (A) Tj", vec![(5, font_file()), state])).contains("6.2.11.4.1-1"));
        made(&bare("")).did(&["6.2.11.4.1 the font Own, which is not in the file, is replaced"]);
    }

    #[test]
    fn a_font_first_used_unseen_is_embedded_for_print() {
        let file = page("3 Tr (a) Tj 0 Tr (b) Tj", vec![(5, font_file())]);
        made(&file).lacks(&["/FontFile"]);
        testing::made_with(&file, &testing::print()).has(&["/FontFile"]);
    }

    #[test]
    fn a_type_3_fonts_procedures_begin_with_its_widths() {
        let procedure = |text: &str| testing::stream("", text.as_bytes());
        let font = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 9 9] /FontMatrix [1 0 0 1 0 0] /FirstChar 65 \
                    /LastChar 69 /Widths [50 60 70 80 90] /Resources << >> /CharProcs << /a 6 0 R /b 7 0 R /.notdef 8 0 R >> \
                    /Encoding << /Differences [65 /a /a /b /c] >> >>";
        let objects = vec![
            (5, font.into()),
            (6, procedure(" 40 0 d0 1 1 m")),
            (7, procedure("70 0 d0")),
            (8, procedure("  ")),
        ];
        made(&page("(ABCDE) Tj", objects))
            .did(&[WIDTHS_MADE, GLYPHS_MADE])
            .has(&["/a.1 ", "/space "]);
    }

    /// Fonts that lack nothing, beside one that does.
    #[test]
    fn a_font_without_fault_stays_as_it_is() {
        let widths = "/FirstChar 65 /LastChar 65 /Widths [40]";
        let drawn = "/Type /Font /Subtype /Type3 /FontBBox [0 0 9 9] /FontMatrix [1 0 0 1 0 0] /Resources << >>";
        let drawn = format!("<< {drawn} {widths} /Encoding << /Differences [65 /a] >>");
        let unseen = format!("<< /Type /Font /Subtype /TrueType /BaseFont /Own /Encoding /WinAnsiEncoding {widths} >>");
        for font in [format!("{drawn} /CharProcs << /a 6 0 R >> >>"), unseen] {
            let objects = vec![
                (5, font.clone().into()),
                (6, testing::stream("", b"40 0 d0 1 1 m")),
                (15, font_file()),
            ];
            let made = made(&page("3 Tr (A) Tj 0 Tr /G 1 Tf (A) Tj", objects));
            assert_eq!(
                made.did(&["the font Helvetica"]).changes.matches("6.2.11").count(),
                1,
                "{}",
                made.changes
            );
        }
        // One without any glyphs at all.
        let none = refused(&page("(A) Tj", vec![(5, format!("{drawn} >>").into())]));
        assert!(none.contains("6.2.11"), "{none}");
    }

    #[test]
    fn a_copys_name_still_tells_its_text() {
        let taken = |name: &[u8]| matches!(name, b"A" | b"A.1" | b"B");
        assert_eq!(fresh(b"A", taken), b"A.2");
        assert_eq!(fresh(b"C", taken), b"C");
        assert_eq!(fresh(b".notdef", taken), b"space");
        let (index, name) = (Glyph::Index(3), Glyph::Name(b"A".to_vec()));
        assert_eq!((index.index(), name.index()), (3, 0));
        assert_eq!((index.name(), name.name()), (&b".notdef"[..], &b"A"[..]));
    }
}
