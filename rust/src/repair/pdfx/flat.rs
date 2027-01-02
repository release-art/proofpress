//! Transparency, which PDF/X-1a and PDF/X-3 have not, made into what looks the same without it.
//!
//! What lies on one even colour is painted in the colour the two make: a text stays a text, a line a line, a picture a
//! picture of as many pixels. Of the rest only the part of a page where transparency shows becomes a picture, which lies
//! above what is under it and below what comes after it. Where that is, and what colour things are there, is seen in
//! pictures of the page with and without them, each of the inks it has (see [`Target`]).

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::super::draft::{Draft, Spot, reference};
use super::super::{write, written};
use super::ASKED;
use super::paint::alone;
use super::plates::{Plates, chosen, inked};
use super::press::{Colour, Inks, Press, Screen, Target, byte};
use super::samples::{self, Samples};
use super::space::{Profiles, category, resource};
use crate::common::rect::{Rect, rect};
use crate::content::{self, Item, Op};
use crate::document::{Dict, Document, Object, Value};
use crate::graphics::{self, Matrix, components, mul};
use crate::preview::{Picture, crop};

/// The resolution what shows is looked for at.
const COARSE: f64 = 100.0;
/// How many transparent things a page may have that are looked at one by one; more are all made one picture where they
/// show.
const MOST: usize = 100;
/// How far an ink may be from what it was, of 255, in a page that is made anew.
const FAR: u8 = 64;
/// How far the light a screen shows may be from that of the inks, of 255, before the two are taken to blend otherwise; and
/// from where on anybody sees it, on which share of a page.
const NEAR: u8 = 6;
const SHOWS: u8 = 25;
const LEAST: f64 = 0.002;
/// How many forms in forms are followed.
const DEPTH: usize = 20;

const EVEN: &str = "something transparent on an even colour is painted in the colour the two make";
const NOTHING: &str = "something transparent that does not show is removed";
const TONE: &str = "a page blends in RGB, and in CMYK that would look otherwise, so its transparency is taken out";
const OVERPRINT: &str = "what is printed over other inks covers them where there was transparency";

/// What is in force where something is painted.
#[derive(Clone)]
struct State {
    ctm: Matrix,
    fill: Paint,
    stroke: Paint,
    blend: Vec<u8>,
    masked: bool,
    /// How text is painted (`Tr`), whether its glyphs are contents, and whether those have transparency of their own.
    text: i64,
    drawn: bool,
    glyphs: bool,
}

/// How areas are painted, or lines.
#[derive(Clone)]
struct Paint {
    share: f64,
    /// The colour, unless it is a pattern.
    inks: Option<Inks>,
    /// The operator that chose it.
    chosen: Vec<u8>,
    /// Whether the pattern has transparency of its own.
    pattern: bool,
    overprint: bool,
}

impl State {
    fn first() -> Self {
        let paint = |stroke| Paint {
            share: 1.0,
            inks: Some([0.0, 0.0, 0.0, 1.0]),
            chosen: chosen(&[0.0], stroke).into_bytes(),
            pattern: false,
            overprint: false,
        };
        Self {
            ctm: graphics::IDENTITY,
            fill: paint(false),
            stroke: paint(true),
            blend: b"Normal".to_vec(),
            masked: false,
            text: 0,
            drawn: false,
            glyphs: false,
        }
    }

    /// Whether what is painted covers what is beneath it, but for its share.
    fn covers(&self) -> bool {
        !self.masked && matches!(self.blend.as_slice(), b"Normal" | b"Compatible")
    }

    fn is_plain(&self) -> bool {
        self.covers() && self.fill.share >= 1.0 && self.stroke.share >= 1.0
    }

    /// Whether areas are painted by the text mode, and lines.
    fn letters(&self) -> (bool, bool) {
        (matches!(self.text, 0 | 2 | 4 | 6), matches!(self.text, 1 | 2 | 5 | 6))
    }
}

/// What a content has in it.
#[expect(clippy::struct_excessive_bools, reason = "independent facts about a content")]
#[derive(Clone, Copy, Default)]
struct Inside {
    /// Something transparent.
    clear: bool,
    /// Something in another blend mode than the normal one.
    blends: bool,
    /// Something that keeps it from being written in the place it is drawn at.
    odd: bool,
    /// Something at all, and something transparent that comes after that.
    paints: bool,
    over: bool,
    /// A group in which that knocks out what is under it, which our renderer does not know.
    knocks: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Areas, lines, or both, in one colour or a pattern.
    Shape(bool, bool),
    Image,
    Other,
}

/// Something in a content that paints.
struct Painting {
    /// Where the operator that does it is, with its operands.
    at: (usize, usize),
    name: Vec<u8>,
    /// The image or the form it draws.
    object: Option<Spot>,
    kind: Kind,
    /// Whether it is transparent, and whether in a blend mode to which blank paper is not white.
    clear: bool,
    blends: bool,
    state: State,
}

/// A part of a content that stays together: a path with what paints it, a text object, or one operator.
struct Piece {
    at: (usize, usize),
    paintings: Vec<Painting>,
    /// What is in force after it, and how many clips that is within.
    ctm: Matrix,
    clips: usize,
    /// Whether it sets something for what comes after it; `Some` for `q` and `Q`, and which of them it is.
    sets: bool,
    saves: Option<bool>,
}

/// Where an operator with its operands is.
fn range(op: &Op) -> (usize, usize) {
    let start = op.operands.first().map_or(op.at.offset, |first| first.start);
    (start, op.at.offset + op.name.len())
}

/// The kind of the resource an operator names.
fn category_of(op: &Op) -> Option<&'static [u8]> {
    Some(match op.name.as_slice() {
        b"Do" => b"XObject",
        b"sh" => b"Shading",
        b"Tf" => b"Font",
        b"gs" => b"ExtGState",
        b"scn" | b"SCN" => b"Pattern",
        b"cs" | b"CS" => b"ColorSpace",
        _ => return None,
    })
}

/// Reads contents and what they paint with.
struct Reader<'a> {
    draft: &'a Draft,
    profiles: Profiles,
    inside: BTreeMap<u32, Inside>,
    depth: usize,
}

impl<'a> Reader<'a> {
    fn new(draft: &'a Draft) -> Self {
        Self {
            draft,
            profiles: Profiles::default(),
            inside: BTreeMap::new(),
            depth: 0,
        }
    }

    fn items(&self, data: &[u8], resources: &Dict) -> Vec<Item> {
        let doc = &self.draft.doc;
        let count = |name: &[u8]| {
            let space = self.named(resources, b"ColorSpace", name);
            space.and_then(|space| components(doc, space))
        };
        content::read(&[data], doc.limits(), &count).items
    }

    fn named<'d>(&'d self, resources: &'d Dict, kind: &[u8], name: &[u8]) -> Option<&'d Object> {
        category(&self.draft.doc, resources, kind).and_then(|all| all.get(name))
    }

    fn object(&self, op: &Op, resources: &Dict, kind: &[u8]) -> Option<Spot> {
        resource(&self.draft.doc, resources, kind, op)
    }

    /// What of `state` an operator changes, `saved` being those to go back to.
    fn step(&mut self, op: &Op, resources: &Dict, state: &mut State, saved: &mut Vec<State>) {
        let numbers = || op.operands.iter().map(Object::number);
        match op.name.as_slice() {
            b"q" => saved.push(state.clone()),
            b"Q" => saved.pop().into_iter().for_each(|last| *state = last),
            b"cm" => state.ctm = mul(&graphics::matrix(numbers()), &state.ctm),
            b"Tr" => state.text = op.operands.last().and_then(Object::integer).unwrap_or(0),
            b"Tf" => {
                let font = self.object(op, resources, b"Font");
                state.drawn = font
                    .as_ref()
                    .is_some_and(|font| self.draft.name(font, b"Subtype") == Some(b"Type3"));
                state.glyphs = font.is_some_and(|font| state.drawn && self.glyphs(&font));
            }
            b"gs" => self.sets(op, resources, state),
            word @ (b"g" | b"G" | b"k" | b"K" | b"cs" | b"CS" | b"sc" | b"SC" | b"scn" | b"SCN") => {
                let stroke = word.first().is_some_and(u8::is_ascii_uppercase);
                let parts: Vec<f64> = numbers().flatten().collect();
                let inks = match parts.as_slice() {
                    [grey] if matches!(word, b"g" | b"G") => Some([0.0, 0.0, 0.0, 1.0 - grey]),
                    _ => Inks::try_from(parts.as_slice())
                        .ok()
                        .filter(|_| matches!(word, b"k" | b"K")),
                };
                let pattern = matches!(word, b"scn" | b"SCN")
                    && self
                        .object(op, resources, b"Pattern")
                        .is_some_and(|pattern| self.of(&pattern).clear);
                let paint = if stroke { &mut state.stroke } else { &mut state.fill };
                (paint.inks, paint.pattern) = (inks, pattern);
                paint.chosen = inks.map_or_default(|_| chosen(&parts, stroke).into_bytes());
            }
            _ => {}
        }
    }

    /// What `gs` changes.
    fn sets(&self, op: &Op, resources: &Dict, state: &mut State) {
        let name = op.operands.last().and_then(Object::name).unwrap_or_default();
        let named = self.named(resources, b"ExtGState", name);
        let own = named.and_then(|own| self.draft.doc.resolve(own)).and_then(Object::dict);
        let get = |key: &[u8]| {
            let value = own.and_then(|own| own.get(key));
            value.and_then(|value| self.draft.doc.resolve(value))
        };
        for (key, paint) in [(b"ca", &mut state.fill), (b"CA", &mut state.stroke)] {
            paint.share = get(key).and_then(Object::number).unwrap_or(paint.share);
        }
        let is_on = |value: &Object| value.value == Value::Bool(true);
        if let Some(on) = get(b"OP").map(is_on) {
            (state.stroke.overprint, state.fill.overprint) = (on, on);
        }
        state.fill.overprint = get(b"op").map_or(state.fill.overprint, is_on);
        if let Some(mask) = get(b"SMask") {
            state.masked = mask.dict().is_some();
        }
        if let Some(blend) = get(b"BM") {
            // The first of several that a reader knows; all know those there are.
            let first = blend
                .array()
                .and_then(<[_]>::first)
                .and_then(|first| self.draft.doc.resolve(first));
            state.blend = first.unwrap_or(blend).name().unwrap_or(b"Normal").to_vec();
        }
    }

    fn glyphs(&mut self, font: &Spot) -> bool {
        let own = self.resources(font);
        let all = self.draft.get(font, b"CharProcs");
        let glyphs = all.map_or_default(|all| self.draft.values(&all));
        glyphs.iter().any(|glyph| self.content(glyph.num, &own).clear)
    }

    /// The resources of a form, a pattern or a font, each of which has been given all it uses.
    fn resources(&self, holder: &Spot) -> Dict {
        let own = self.draft.get(holder, b"Resources");
        own.and_then(|own| self.draft.dict(&own)).cloned().unwrap_or_default()
    }

    /// Whether the transparency group of a form or a page has `key` on.
    fn group_is(&self, holder: &Spot, key: &[u8]) -> bool {
        let group = self.draft.get(holder, b"Group");
        let value = group.and_then(|group| self.draft.get(&group, key));
        value.is_some_and(|value| self.draft.is_true(&value))
    }

    /// What there is in a form or a pattern.
    fn of(&mut self, form: &Spot) -> Inside {
        let own = self.resources(form);
        self.content(form.num, &own)
    }

    fn content(&mut self, num: u32, resources: &Dict) -> Inside {
        if let Some(inside) = self.inside.get(&num) {
            return *inside;
        }
        let odd = Inside {
            odd: true,
            ..Inside::default()
        };
        // One that is in itself, or too deep.
        self.inside.insert(num, odd);
        if self.depth > DEPTH {
            return odd;
        }
        self.depth += 1;
        let data = self.draft.data(num, false).unwrap_or_default();
        let mut inside = Inside::default();
        let (mut state, mut saved) = (State::first(), Vec::new());
        let items = self.items(&data, resources);
        for item in &items {
            match item {
                Item::Op(op) if op.name == b"Q" && saved.is_empty() => inside.odd = true,
                Item::Op(op) => {
                    self.step(op, resources, &mut state, &mut saved);
                    inside.blends |= !matches!(state.blend.as_slice(), b"Normal" | b"Compatible");
                    if op.name == b"Do"
                        && let Some(form) = self.object(op, resources, b"XObject")
                        && self.draft.name(&form, b"Subtype") == Some(b"Form")
                    {
                        let own = self.of(&form);
                        inside.blends |= own.blends;
                        inside.knocks |= own.knocks || own.over && self.group_is(&form, b"K");
                        // What is in no group of its own is in this one.
                        inside.over |= !self.draft.has(&form, b"Group") && (own.over || !state.is_plain());
                    }
                }
                // Its colour space may be one of the form's.
                Item::Image(image) => {
                    let space = image.dict.get(b"ColorSpace").and_then(Object::name);
                    inside.odd |= space.is_some_and(|space| self.named(resources, b"ColorSpace", space).is_some());
                }
            }
            if let Some((_, clear)) = self.paints(item, resources, &state) {
                inside.over |= clear && inside.paints;
                inside.clear |= clear;
                inside.paints = true;
            }
        }
        inside.odd |= !saved.is_empty();
        self.depth -= 1;
        self.inside.insert(num, inside);
        inside
    }

    /// What an item paints, and whether that is transparent.
    fn paints(&mut self, item: &Item, resources: &Dict, state: &State) -> Option<(Kind, bool)> {
        let by = |fills: bool, strokes: bool| {
            let clear = |paint: &Paint| paint.share < 1.0 || paint.pattern;
            !state.covers() || fills && clear(&state.fill) || strokes && clear(&state.stroke)
        };
        let op = match item {
            Item::Op(op) => op,
            Item::Image(_) => return Some((Kind::Other, by(true, false))),
        };
        let path = |fills, strokes| Some((Kind::Shape(fills, strokes), by(fills, strokes)));
        match op.name.as_slice() {
            b"f" | b"F" | b"f*" => path(true, false),
            b"S" | b"s" => path(false, true),
            b"B" | b"B*" | b"b" | b"b*" => path(true, true),
            b"Tj" | b"TJ" | b"'" | b"\"" => {
                let (fills, strokes) = state.letters();
                (fills || strokes).then_some((Kind::Shape(fills, strokes), state.glyphs || by(fills, strokes)))
            }
            b"sh" => Some((Kind::Other, by(true, false))),
            b"Do" => self.object(op, resources, b"XObject").map(|object| {
                if self.draft.name(&object, b"Subtype") == Some(b"Form") {
                    let inside = self.of(&object);
                    return (Kind::Other, inside.clear || !state.is_plain());
                }
                let stencil = self.draft.get(&object, b"ImageMask");
                if stencil.is_some_and(|mask| self.draft.is_true(&mask)) {
                    return (Kind::Shape(true, false), by(true, false));
                }
                let masked = self.draft.has(&object, b"SMask") || has_shares(self.draft, &object);
                (Kind::Image, masked || by(true, false))
            }),
            _ => None,
        }
    }
}

/// The form that names a resource, the kind of that and its name.
type Named = (u32, &'static [u8], Vec<u8>);

/// Whether an image has shares of its own in its data, in a way few use.
fn has_shares(draft: &Draft, image: &Spot) -> bool {
    !matches!(draft.integer(image, b"SMaskInData"), None | Some(0))
}

/// The resources of a page, to which those of its forms are added.
struct Merged {
    all: Dict,
    names: BTreeMap<Named, Vec<u8>>,
    /// The start of the names of what is added.
    prefix: String,
}

impl Merged {
    fn new(doc: &Document, all: Dict) -> Self {
        Self {
            prefix: prefix(doc, &all),
            all,
            names: BTreeMap::new(),
        }
    }

    fn add(&mut self, doc: &Document, kind: &'static [u8], name: &[u8], what: Object) {
        let mut own = category(doc, &self.all, kind).cloned().unwrap_or_default();
        own.set(name, what);
        self.all.set(kind, Value::Dict(own).into());
    }
}

/// The content `data` with the forms that have transparency written where they are drawn, where that is the same.
fn unfolded(
    reader: &mut Reader<'_>,
    merged: &mut Merged,
    data: &[u8],
    from: Option<(u32, &Dict)>,
    state: State,
) -> Vec<u8> {
    let page = merged.all.clone();
    let resources = from.map_or(&page, |(_, resources)| resources);
    let (mut state, mut saved) = (state, Vec::new());
    let mut out = Vec::new();
    let mut done = 0;
    reader.depth += 1;
    for item in reader.items(data, resources) {
        let Item::Op(op) = &item else { continue };
        reader.step(op, resources, &mut state, &mut saved);
        let (start, end) = range(op);
        let instead = instead(reader, merged, op, resources, &state).or_else(|| {
            // What a form is part of in the document's structure is of the form, not of the page.
            let marks = matches!(op.name.as_slice(), b"BMC" | b"BDC" | b"EMC" | b"MP" | b"DP");
            from.and_then(|(num, _)| {
                if marks {
                    Some(Vec::new())
                } else {
                    renamed(reader, merged, op, (num, resources), data)
                }
            })
        });
        if let Some(instead) = instead {
            out.extend(data.get(done..start).unwrap_or_default());
            out.extend(instead);
            done = end;
        }
    }
    reader.depth -= 1;
    out.extend(data.get(done..).unwrap_or_default());
    out
}

/// The content of the form `op` draws, to be written in its place; `None` when it stays a form.
fn instead(reader: &mut Reader<'_>, merged: &mut Merged, op: &Op, resources: &Dict, state: &State) -> Option<Vec<u8>> {
    let draft = reader.draft;
    let form = Some(op).filter(|op| op.name == b"Do" && reader.depth <= DEPTH);
    let form = form.and_then(|form| reader.object(form, resources, b"XObject"));
    let form = form.filter(|form| draft.name(form, b"Subtype") == Some(b"Form"))?;
    let inside = reader.of(&form);
    // In a group that covers what is beneath it as it is, what covers does so there or here, and what blends does unless
    // the group is by itself.
    let same = if draft.has(&form, b"Group") {
        let alone = reader.group_is(&form, b"I") && inside.blends;
        state.is_plain() && inside.clear && !reader.group_is(&form, b"K") && !alone
    } else {
        inside.clear || !state.is_plain()
    };
    let numbers = |key: &[u8]| draft.get(&form, key).map_or_default(|n| draft.numbers(&n));
    let bounds = <[f64; 4]>::try_from(numbers(b"BBox"))
        .ok()
        .filter(|_| same && !inside.odd && !draft.has(&form, b"OC"))?;
    let written = |numbers: &[f64]| numbers.iter().map(|n| format!("{n} ")).collect::<Vec<_>>().concat();
    let matrix = graphics::matrix(numbers(b"Matrix").into_iter().map(Some));
    let [x0, y0, x1, y1] = bounds;
    let mut out = format!(
        "q {}cm {}re W n ",
        written(&matrix),
        written(&[x0, y0, x1 - x0, y1 - y0])
    )
    .into_bytes();
    let data = draft.data(form.num, false).unwrap_or_default();
    let own = reader.resources(&form);
    let mut state = state.clone();
    state.ctm = mul(&matrix, &state.ctm);
    out.extend(unfolded(reader, merged, &data, Some((form.num, &own)), state));
    out.extend(b" Q");
    Some(out)
}

/// `op` of a form's content with the name of its resource made one of the page's.
fn renamed(
    reader: &Reader<'_>,
    merged: &mut Merged,
    op: &Op,
    (num, resources): (u32, &Dict),
    data: &[u8],
) -> Option<Vec<u8>> {
    let (kind, operand, name, what) = category_of(op).and_then(|kind| {
        let mut names = op
            .operands
            .iter()
            .filter_map(|operand| operand.name().zip(Some(operand)));
        names.find_map(|(name, operand)| {
            let what = reader.named(resources, kind, name).cloned();
            what.map(|what| (kind, operand, name, what))
        })
    })?;
    let count = merged.names.len();
    let key = (num, kind, name.to_vec());
    let new = if let Some(new) = merged.names.get(&key) {
        new.clone()
    } else {
        let new = format!("{}{count}", merged.prefix).into_bytes();
        merged.names.insert(key, new.clone());
        merged.add(&reader.draft.doc, kind, &new, what);
        new
    };
    let (start, end) = range(op);
    let before = data.get(start..operand.start).unwrap_or_default();
    let after = data.get(operand.end..end).unwrap_or_default();
    Some([before, b"/", &new, after].concat())
}

/// How a page looks: its inks, four a pixel.
#[derive(Default)]
struct Seen {
    width: usize,
    height: usize,
    inks: Vec<[u8; 4]>,
    /// What a screen shows of it, when the page blends in RGB: what is lacking of red, green and blue, and nothing.
    screen: Vec<[u8; 4]>,
    /// Which share of it anybody sees to blend otherwise in CMYK.
    off: f64,
}

/// What one picture of a page shows.
#[derive(Clone, Copy, PartialEq)]
enum Shows {
    Black,
    Colours,
    Screen,
}

impl Seen {
    /// The part of this picture of `sheet` that is of `own`, both by their sides on the page.
    fn cut(&self, sheet: [usize; 4], own: [usize; 4]) -> Self {
        let ([x0, y0, ..], [left, top, right, bottom]) = (sheet, own);
        let part = |all: &[[u8; 4]]| {
            let rows = all.chunks(self.width.max(1)).skip(top - y0).take(bottom - top);
            let rows = rows.flat_map(|row| row.get(left - x0..right - x0).unwrap_or_default());
            rows.copied().collect()
        };
        Self {
            width: right - left,
            height: bottom - top,
            inks: part(&self.inks),
            screen: part(&self.screen),
            ..Self::default()
        }
    }

    /// The light of one picture of it: what black leaves, or what the other inks do, or what a screen shows.
    fn light(&self, shows: Shows) -> Vec<u8> {
        let light = |[cyan, magenta, yellow, _]: &[u8; 4]| [255 - cyan, 255 - magenta, 255 - yellow];
        match shows {
            Shows::Black => self.inks.iter().map(|[.., black]| 255 - black).collect(),
            Shows::Colours => self.inks.iter().flat_map(light).collect(),
            Shows::Screen => self.screen.iter().flat_map(light).collect(),
        }
    }

    /// Have it be what `light` shows, where that is not what a screen shows of the inks.
    fn blend(&mut self, screen: &Screen, light: &[[u8; 3]]) {
        let mut off = Vec::with_capacity(light.len());
        for (inks, light) in self.inks.iter_mut().zip(light) {
            let [red, green, blue] = light.map(|part| 255 - part);
            let light = [red, green, blue, 0];
            let far = apart(screen.shown(*inks), light);
            if far > NEAR {
                *inks = screen.printed(light);
            }
            off.push(far > SHOWS);
            self.screen.push(light);
        }
        // An edge is another mixture in every kind of colours, so only areas count.
        let width = self.width.max(1);
        let is_area = |at: &usize| {
            let rows = [Some(*at), at.checked_sub(width), at.checked_sub(2 * width)];
            let mut rows = rows.into_iter();
            at % width >= 2 && rows.all(|end| end.and_then(|end| off.get(end - 2..=end)) == Some(&[true; 3]))
        };
        self.off = whole((0..off.len()).filter(is_area).count()) / whole(off.len().max(1));
    }

    /// Where there is the one colour that is wherever `other` differs, and around that; nothing when there are several.
    fn even(&self, other: &Self) -> Option<usize> {
        let differs = |(own, other): (&[u8; 4], &[u8; 4])| own != other;
        let mut under: Option<([u8; 4], usize)> = None;
        let changed = self.inks.iter().zip(&other.inks).enumerate();
        for (at, _) in changed.filter(|(_, pair)| differs(*pair)) {
            let row = at / self.width * self.width;
            let lines = [row.checked_sub(self.width), Some(row), Some(row + self.width)];
            for line in lines.into_iter().flatten() {
                let from = (line + at % self.width).saturating_sub(1).max(line);
                let to = (line + at % self.width + 2).min(line + self.width);
                for own in self.inks.get(from..to).unwrap_or_default() {
                    if under.get_or_insert((*own, at)).0 != *own {
                        return None;
                    }
                }
            }
        }
        under.map(|(_, at)| at)
    }

    /// This picture, but as `other` where the two are like each other within a pixel: what is painted another way has its
    /// edges a little elsewhere, and other mixtures at them.
    fn beside(&self, other: &Self) -> Self {
        // Whether an ink at a place in one is between those around it in the other, or not far from that.
        let fits = |one: &[[u8; 4]], two: &[[u8; 4]], at: usize, ink: usize| {
            let of = |all: &[[u8; 4]], at: usize| all.get(at).and_then(|inks| inks.get(ink)).copied();
            let rows = [at.checked_sub(self.width), Some(at), Some(at + self.width)];
            let around = rows.into_iter().flatten().flat_map(|at| at.saturating_sub(1)..at + 2);
            let around: Vec<u8> = around.filter_map(|at| of(two, at)).collect();
            let (least, most) = (around.iter().min(), around.iter().max());
            of(one, at).zip(least.zip(most)).is_some_and(|(own, (least, most))| {
                (least.saturating_sub(FAR)..=most.saturating_add(FAR)).contains(&own)
            })
        };
        let all = |one: &[[u8; 4]], two: &[[u8; 4]]| {
            let pixel = |(at, (own, there)): (usize, (&[u8; 4], &[u8; 4]))| {
                let is_like = own == there || (0..4).all(|ink| fits(one, two, at, ink) && fits(two, one, at, ink));
                if is_like { *there } else { *own }
            };
            one.iter().zip(two).enumerate().map(pixel).collect()
        };
        Self {
            width: self.width,
            height: self.height,
            inks: all(&self.inks, &other.inks),
            screen: all(&self.screen, &other.screen),
            off: self.off,
        }
    }

    /// Whether nobody would tell them apart.
    fn is_like(&self, other: &Self) -> bool {
        // One step of what a screen shows may be several of ink.
        let inks = if self.screen.is_empty() { 3 } else { 8 };
        self.differing(other, inks, NEAR).next().is_none()
    }

    /// The pixels whose inks are further from those of `other` than `inks`, and what a screen shows of them than `screen`:
    /// several mixtures of inks look the same.
    fn differing(&self, other: &Self, inks: u8, screen: u8) -> impl Iterator<Item = usize> {
        let mut screens = self.screen.iter().zip(&other.screen);
        let pairs = self.inks.iter().zip(&other.inks).enumerate();
        pairs.filter_map(move |(at, (own, other))| {
            let is_shown = screens.next().is_none_or(|(own, other)| apart(*own, *other) > screen);
            (is_shown && apart(*own, *other) > inks).then_some(at)
        })
    }
}

/// A count of pixels as a measure.
fn whole(count: usize) -> f64 {
    u32::try_from(count).map_or(f64::INFINITY, f64::from)
}

/// The rectangles of pixels, as their sides, where two pictures of the same size differ by more than `least`.
fn places(before: &Seen, after: &Seen, least: u8) -> Vec<[usize; 4]> {
    /// The side of the tiles the page is looked at in.
    const TILE: usize = 16;
    let width = before.width.max(1);
    // What of each tile differs, by its row and its column.
    let mut tiles: BTreeMap<(usize, usize), [usize; 4]> = BTreeMap::new();
    for at in before.differing(after, least, least) {
        let (x, y) = (at % width, at / width);
        let own = tiles.entry((y / TILE, x / TILE)).or_insert([x, y, x + 1, y + 1]);
        *own = joined(*own, [x, y, x + 1, y + 1]);
    }
    let mut out = Vec::new();
    while let Some(first) = tiles.keys().next().copied() {
        let mut group = BTreeMap::new();
        let mut queue = vec![first];
        while let Some((row, column)) = queue.pop() {
            if let Some(own) = tiles.remove(&(row, column)) {
                group.insert((row, column), own);
                let around = |at: usize| at.saturating_sub(1)..at + 2;
                queue.extend(around(row).flat_map(|row| around(column).map(move |column| (row, column))));
            }
        }
        let sides = |of: fn(&(usize, usize)) -> usize| {
            let (least, most) = (group.keys().map(of).min(), group.keys().map(of).max());
            most.zip(least).map_or(0, |(most, least)| most - least + 1)
        };
        // One picture of all of it, unless most of that would be of what is between.
        if group.len() * 2 >= sides(|tile| tile.0) * sides(|tile| tile.1) {
            out.extend(group.values().copied().reduce(joined));
            continue;
        }
        // Else one of each run of tiles, with those beneath it that are as wide.
        let mut runs: Vec<([usize; 3], [usize; 4])> = Vec::new();
        let mut open: Option<([usize; 3], [usize; 4])> = None;
        let mut rows: Vec<([usize; 3], [usize; 4])> = Vec::new();
        for ((row, column), own) in group {
            open = match open {
                Some(([above, from, to], all)) if above == row && to == column => {
                    Some(([row, from, column + 1], joined(all, own)))
                }
                other => {
                    rows.extend(other);
                    Some(([row, column, column + 1], own))
                }
            };
        }
        rows.extend(open);
        for ([row, from, to], own) in rows {
            let above = runs.iter_mut().find(|(run, _)| *run == [row.wrapping_sub(1), from, to]);
            if let Some((run, all)) = above {
                (*run, *all) = ([row, from, to], joined(*all, own));
            } else {
                runs.push(([row, from, to], own));
            }
        }
        out.extend(runs.into_iter().map(|(_, all)| all));
    }
    let around = |[left, top, right, bottom]: [usize; 4]| {
        [
            left.saturating_sub(1),
            top.saturating_sub(1),
            (right + 1).min(before.width),
            (bottom + 1).min(before.height),
        ]
    };
    out.into_iter().map(around).collect()
}

fn joined(one: [usize; 4], other: [usize; 4]) -> [usize; 4] {
    let [left, top, right, bottom] = one;
    let [x0, y0, x1, y1] = other;
    [left.min(x0), top.min(y0), right.max(x1), bottom.max(y1)]
}

#[expect(clippy::many_single_char_names, reason = "as the standard names them")]
fn inverse([a, b, c, d, e, f]: &Matrix) -> Option<Matrix> {
    let size = a * d - b * c;
    let out = [
        d / size,
        -b / size,
        -c / size,
        a / size,
        (c * f - d * e) / size,
        (b * e - a * f) / size,
    ];
    out.iter().all(|n| n.is_finite()).then_some(out)
}

/// How far two samples are from each other, by the part that differs most.
fn apart(one: [u8; 4], other: [u8; 4]) -> u8 {
    let parts = one.iter().zip(other).map(|(one, other)| one.abs_diff(other));
    parts.max().unwrap_or_default()
}

/// What `inks` with this `share` over `under` make; `None` for a blend mode that is left to the renderer.
fn mixed(blend: &[u8], share: f64, inks: &Inks, under: &Inks) -> Option<Inks> {
    let both: fn(f64, f64) -> f64 = match blend {
        b"Normal" | b"Compatible" => |own, _| own,
        b"Multiply" => |own, under| 1.0 - (1.0 - own) * (1.0 - under),
        b"Darken" => f64::max,
        _ => return None,
    };
    let mut out = *under;
    for (under, own) in out.iter_mut().zip(inks) {
        *under += share.clamp(0.0, 1.0) * (both(*own, *under) - *under);
    }
    Some(out)
}

/// The start of names that no resource has.
fn prefix(doc: &Document, resources: &Dict) -> String {
    let kinds = resources
        .entries()
        .iter()
        .filter_map(|(_, kind)| doc.resolve(kind).and_then(Object::dict));
    let names: BTreeSet<&[u8]> = kinds
        .flat_map(|kind| kind.entries().iter().map(|(name, _)| name.as_slice()))
        .collect();
    let mut prefix = "Flat".to_owned();
    while names.iter().any(|name| name.starts_with(prefix.as_bytes())) {
        prefix.push('x');
    }
    prefix
}

/// What transparency is taken out by.
struct Given<'a> {
    press: &'a Press,
    screen: Option<Screen>,
    rgb: &'a BTreeSet<u32>,
    dpi: f64,
    live: bool,
}

/// Take the transparency out of everything that is printed; `None` for `press` when the colours are not on its plates. The
/// pages of `rgb` blend in RGB. When transparency may stay (`live`), it is only taken out of those of them that would look
/// otherwise with it.
pub(crate) fn flatten(draft: &mut Draft, press: Option<&Press>, dpi: f64, rgb: &BTreeSet<u32>, live: bool) {
    super::super::content::contents(draft);
    let pages: Vec<(usize, u32, Option<Rect>, Dict)> = draft
        .doc
        .pages()
        .iter()
        .enumerate()
        .filter(|(_, page)| !live || rgb.contains(&page.num))
        .map(|(index, page)| {
            let get = |key: &[u8]| page.get(key).and_then(|value| draft.doc.resolve(value));
            let resources = get(b"Resources").and_then(Object::dict).cloned();
            let media = page.get(b"MediaBox").and_then(|b| rect(&draft.doc, b));
            (index, page.num, media, resources.unwrap_or_default())
        })
        .collect();
    let mut clear = Vec::new();
    let mut knocks = Vec::new();
    let mut reader = Reader::new(draft);
    for (index, num, media, resources) in pages {
        let content = reader.draft.get(&Spot::object(num), b"Contents");
        let content = reader.draft.one_or_more(content).pop();
        let Some((content, media)) = content.map(|content| content.num).zip(media) else {
            continue;
        };
        // On whole pixels: one that is partly on the page would be paler each time it is looked at.
        let most = |length: f64| (length * COARSE / 72.0 - 1e-6).ceil() * 72.0 / COARSE;
        let media = Rect {
            y0: media.y1 - most(media.y1 - media.y0),
            x1: media.x0 + most(media.x1 - media.x0),
            ..media
        };
        // Pages may share a content and have other resources.
        reader.inside.remove(&content);
        let inside = reader.content(content, &resources);
        let knocked = inside.knocks || inside.over && reader.group_is(&Spot::object(num), b"K");
        if knocked {
            knocks.push(index + 1);
        }
        if inside.clear && !(live && knocked) {
            let data = reader.draft.data(content, false).unwrap_or_default();
            let mut merged = Merged::new(&reader.draft.doc, resources);
            let data = unfolded(&mut reader, &mut merged, &data, None, State::first());
            clear.push((index, num, media, data, merged.all));
        }
    }
    if let Some((index, ..)) = clear.first() {
        let Some(press) = press else {
            draft.refuse(format!(
                "page {} has transparency, which this level of PDF/X has not; with --to-cmyk or --to-gray it can be \
                 taken out without a change in how the page looks",
                index + 1
            ));
            return;
        };
        for page in knocks.iter().filter(|_| !live) {
            draft.refuse(format!(
                "page {page} has a group in which something transparent knocks out what is under it, and that cannot be \
                 taken out"
            ));
        }
        if !draft.refused.is_empty() {
            return;
        }
        let mut pages = Vec::new();
        let blends = clear.iter().any(|(_, num, ..)| rgb.contains(num));
        let given = Given {
            press,
            screen: blends.then(|| Screen::new(press)).flatten(),
            rgb,
            dpi,
            live,
        };
        for (index, num, media, data, resources) in clear {
            let spot = Spot::object(num);
            let was = draft.dict(&spot).cloned();
            let content = draft.add_stream(Vec::new(), &data);
            draft.set(&spot, b"Contents", reference(content));
            draft.set(&spot, b"Resources", Value::Dict(resources.clone()));
            pages.push((
                index,
                was,
                Page {
                    spot,
                    media,
                    data,
                    resources,
                },
            ));
        }
        let file = write(&draft.doc).ok();
        for (index, was, page) in pages {
            let spot = page.spot.clone();
            let alone = file.as_deref().and_then(|file| single(file, index, page.media, draft));
            match one(draft, &given, alone.as_deref(), page) {
                Some(true) => {}
                None if !live => draft.refuse(format!("the transparency of page {} cannot be taken out", index + 1)),
                // It may stay, so the page is as it was.
                _ => was.into_iter().for_each(|was| draft.put(&spot, Value::Dict(was))),
            }
        }
    }
    if !live {
        neutral(draft);
    }
}

/// What of a graphics state says how something transparent is painted.
const CLEAR: [&[u8]; 6] = [b"ca", b"CA", b"BM", b"SMask", b"AIS", b"TK"];

/// What says how something transparent is painted goes, as nothing is any more.
fn neutral(draft: &mut Draft) {
    for state in draft.resources(b"ExtGState") {
        for key in CLEAR {
            draft.remove(&state, key);
        }
    }
    for holder in draft.dicts() {
        let group = draft.get(&holder, b"Group");
        if group.is_some_and(|group| draft.name(&group, b"S") == Some(b"Transparency")) {
            draft.remove(&holder, b"Group");
        }
    }
}

/// A file of page `index` of `file` alone, upright and uncut.
fn single(file: &[u8], index: usize, media: Rect, draft: &Draft) -> Option<Vec<u8>> {
    let doc = Document::open(file, draft.doc.limits()).ok();
    doc.map(|doc| written(&by_itself(doc, index, media).doc, b"1.7"))
}

fn by_itself(doc: Document, index: usize, media: Rect) -> Draft {
    let mut draft = Draft::new(doc);
    let page = draft.doc.pages().get(index).map_or(0, |page| page.num);
    let page = Spot::object(page);
    let sides = [media.x0, media.y0, media.x1, media.y1].map(|side| Value::Real(side).into());
    let pages = draft.add(Value::Dict(Dict::from_entries(vec![
        (b"Type".to_vec(), Value::Name(b"Pages".to_vec()).into()),
        (b"Kids".to_vec(), Value::Array(vec![reference(page.num).into()]).into()),
        (b"Count".to_vec(), Value::Integer(1).into()),
    ])));
    for key in draft.keys(&page) {
        if !matches!(key.as_slice(), b"Type" | b"Contents" | b"Resources") {
            draft.remove(&page, &key);
        }
    }
    draft.set(&page, b"Parent", reference(pages));
    draft.set(&page, b"MediaBox", Value::Array(sides.into()));
    let catalog = draft.catalog();
    for key in draft.keys(&catalog) {
        if !matches!(key.as_slice(), b"Type" | b"OCProperties") {
            draft.remove(&catalog, &key);
        }
    }
    draft.set(&catalog, b"Pages", reference(pages));
    draft
}

/// A new image of `samples`.
fn image(draft: &mut Draft, samples: &Samples) -> u32 {
    let dict = vec![
        (b"Type".as_slice(), Value::Name(b"XObject".to_vec())),
        (b"Subtype", Value::Name(b"Image".to_vec())),
    ];
    let num = draft.add_stream(dict, &[]);
    samples::store(draft, num, samples);
    num
}

/// A page to be made anew.
struct Page {
    spot: Spot,
    media: Rect,
    data: Vec<u8>,
    resources: Dict,
}

/// Make a page anew, `file` being it alone; `None` when it cannot be seen how it looks.
fn one(draft: &mut Draft, given: &Given<'_>, file: Option<&[u8]>, page: Page) -> Option<bool> {
    let Given { press, dpi, live, .. } = *given;
    let screen = given.screen.as_ref().filter(|_| given.rgb.contains(&page.spot.num));
    let open = || file.and_then(|file| Document::open(file, draft.doc.limits()).ok().map(Draft::new));
    let mut targets = vec![Target::Black];
    // In black ink alone there is nothing else.
    targets.extend((!press.grey).then_some(Target::Colours));
    targets.extend(screen.map(|_| Target::Screen(press)));
    let files: Option<Vec<Draft>> = targets.iter().map(|_| open()).collect();
    let mut files = files?;
    let views = files.iter_mut().zip(targets);
    let views = views
        .map(|(view, target)| View::new(view, target, page.media))
        .collect();
    let mut flat = Flat {
        prefix: prefix(&draft.doc, &page.resources),
        views,
        media: page.media,
        press,
        screen,
        dpi,
        out: Vec::new(),
        with: Vec::new(),
        pending: None,
        base: Rc::new(Seen::default()),
        there: Vec::new(),
        since: Vec::new(),
        here: Vec::new(),
        saved: Vec::new(),
        spare: Spare::default(),
        images: Vec::new(),
        states: Vec::new(),
        notes: Vec::new(),
        failed: false,
    };
    if live {
        if flat.coarse(&page.data).off < LEAST {
            return Some(false);
        }
        flat.notes.push(TONE.to_owned());
    }
    flat.page(&mut Reader::new(draft), &page.data, &page.resources);
    if flat.failed {
        return None;
    }
    let Flat {
        out,
        images,
        states,
        notes,
        ..
    } = flat;
    let mut merged = Merged::new(&draft.doc, page.resources);
    for (name, state) in states {
        merged.add(&draft.doc, b"ExtGState", name.as_bytes(), Value::Dict(state).into());
    }
    for (name, samples) in images {
        let num = image(draft, &samples);
        merged.add(&draft.doc, b"XObject", name.as_bytes(), reference(num).into());
    }
    // What the page no longer draws.
    let mut used: BTreeSet<(&[u8], Vec<u8>)> = BTreeSet::new();
    for item in Reader::new(draft).items(&out, &merged.all) {
        if let Item::Op(op) = &item
            && let Some((kind, name)) = category_of(op).zip(op.operands.iter().rev().find_map(Object::name))
        {
            used.insert((kind, name.to_vec()));
        }
    }
    for kind in [b"XObject".as_slice(), b"Shading", b"Font", b"ExtGState", b"Pattern"] {
        if let Some(mut own) = category(&draft.doc, &merged.all, kind).cloned() {
            own.retain(|(name, _)| used.contains(&(kind, name.clone())));
            merged.all.set(kind, Value::Dict(own).into());
        }
    }
    for note in notes {
        draft.note(ASKED, note);
    }
    let content = draft.add_stream(Vec::new(), &out);
    draft.set(&page.spot, b"Contents", reference(content));
    if live {
        // Of this page alone.
        draft.remove(&page.spot, b"Group");
        let states = category(&draft.doc, &merged.all, b"ExtGState")
            .cloned()
            .unwrap_or_default();
        for (name, state) in states.entries() {
            let own = draft.doc.resolve(state).and_then(Object::dict).cloned();
            let mut own = own.unwrap_or_default();
            own.retain(|(key, _)| !CLEAR.contains(&key.as_slice()));
            merged.add(&draft.doc, b"ExtGState", name, Value::Dict(own).into());
        }
    }
    draft.set(&page.spot, b"Resources", Value::Dict(merged.all));
    Some(true)
}

/// One of the two pictures of a page (see [`Target`]): a file with nothing but a group, which the contents to be looked at
/// are put in.
struct View<'a> {
    shows: Shows,
    plates: Plates<'a>,
    /// The group, as what blends in a page does so in one (ISO 32000-1, 11.4.7).
    group: Spot,
    resources: Dict,
    /// The image that stands for what is painted already.
    under: Option<u32>,
}

impl<'a> View<'a> {
    fn new(draft: &'a mut Draft, target: Target<'a>, media: Rect) -> Self {
        let page = draft.doc.pages().first().map_or(0, |page| page.num);
        let page = Spot::object(page);
        let resources = draft.get(&page, b"Resources").and_then(|own| draft.dict(&own).cloned());
        let sides = [media.x0, media.y0, media.x1, media.y1].map(|side| Value::Real(side).into());
        let isolated = vec![
            (b"S".to_vec(), Value::Name(b"Transparency".to_vec()).into()),
            (b"I".to_vec(), Value::Bool(true).into()),
        ];
        let group = vec![
            (b"Type".as_slice(), Value::Name(b"XObject".to_vec())),
            (b"Subtype", Value::Name(b"Form".to_vec())),
            (b"BBox", Value::Array(sides.into())),
            (b"Group", Value::Dict(Dict::from_entries(isolated))),
        ];
        let group = Spot::object(draft.add_stream(group, &[]));
        let content = draft.add_stream(Vec::new(), b"/Page Do");
        draft.set(&page, b"Contents", reference(content));
        draft.set(&page, b"Resources", Value::Dict(Dict::default()));
        let own = draft.within(&page, b"Resources");
        let forms = draft.within(&own, b"XObject");
        draft.set(&forms, b"Page", reference(group.num));
        let shows = match target {
            Target::Black => Shows::Black,
            Target::Screen(_) => Shows::Screen,
            _ => Shows::Colours,
        };
        Self {
            shows,
            plates: Plates::new(draft, target),
            group,
            resources: resources.unwrap_or_default(),
            under: None,
        }
    }

    fn add(&mut self, kind: &'static [u8], name: &str, what: Object) {
        let mut merged = Merged {
            all: std::mem::take(&mut self.resources),
            names: BTreeMap::new(),
            prefix: String::new(),
        };
        merged.add(&self.plates.draft.doc, kind, name.as_bytes(), what);
        self.resources = merged.all;
    }

    /// Have the image of the resources that the page so far is be this one, by its samples.
    fn lay(&mut self, name: &str, seen: &Seen) {
        let data = seen.light(self.shows);
        let whole = |n: usize| Value::Integer(i64::try_from(n).unwrap_or_default());
        let space: &[u8] = if data.len() == seen.inks.len() {
            b"DeviceGray"
        } else {
            b"DeviceRGB"
        };
        let entries = vec![
            (b"Type".to_vec(), Value::Name(b"XObject".to_vec()).into()),
            (b"Subtype".to_vec(), Value::Name(b"Image".to_vec()).into()),
            (b"Width".to_vec(), whole(seen.width).into()),
            (b"Height".to_vec(), whole(seen.height).into()),
            (b"BitsPerComponent".to_vec(), Value::Integer(8).into()),
            (b"ColorSpace".to_vec(), Value::Name(space.to_vec()).into()),
        ];
        let dict = Value::Dict(Dict::from_entries(entries));
        let num = if let Some(num) = self.under {
            self.plates.draft.put(&Spot::object(num), dict);
            num
        } else {
            let num = self.plates.draft.add(dict);
            self.plates.is_done(num);
            self.add(b"XObject", name, reference(num).into());
            self.under = Some(num);
            num
        };
        self.plates.draft.doc.set_data(num, data);
    }

    fn look(&mut self, content: &[u8], areas: &[Rect], dpi: f64) -> Option<Vec<Picture>> {
        let made = self.plates.whole(content, &self.resources);
        self.plates.draft.remove(&self.group, b"Filter");
        self.plates.draft.doc.set_data(self.group.num, made.out.clone());
        self.plates.own_resources(&self.group, &self.resources, made);
        let file = written(&self.plates.draft.doc, b"1.7");
        let sides = areas.iter().map(|area| [area.x0, area.y0, area.x1, area.y1]);
        crop(&file, dpi, &sides.collect::<Vec<_>>())
    }
}

/// Where in what is written a picture can be put: after all that is under it, and in no clip that is narrower than that of
/// something in it.
struct Spare {
    at: usize,
    /// What undoes the matrix that is in force there.
    back: Matrix,
    clips: usize,
}

impl Default for Spare {
    fn default() -> Self {
        Self {
            at: 0,
            back: graphics::IDENTITY,
            clips: 0,
        }
    }
}

/// A page being made anew.
struct Flat<'a, 'v> {
    /// The start of the names of what is added.
    prefix: String,
    views: Vec<View<'v>>,
    media: Rect,
    press: &'a Press,
    /// Where the page blends in RGB.
    screen: Option<&'a Screen>,
    dpi: f64,
    /// What is written, and the same with what is still to become a picture.
    out: Vec<u8>,
    with: Vec<u8>,
    /// How the page looked before what is still to become one.
    pending: Option<Rc<Seen>>,
    /// How the page looked at some place, what was in force there, and what came after it: enough to see how it looks now,
    /// without all that is painted already.
    base: Rc<Seen>,
    there: Vec<u8>,
    since: Vec<u8>,
    /// What is in force now, and how much of that was at each `q` that is open.
    here: Vec<u8>,
    saved: Vec<usize>,
    spare: Spare,
    /// The pictures and the states that were made, by their names.
    images: Vec<(String, Samples)>,
    states: Vec<(String, Dict)>,
    notes: Vec<String>,
    /// Whether it could not be seen once how the page looks, so that nothing of this is of use.
    failed: bool,
}

impl Flat<'_, '_> {
    /// The name of a graphics state.
    fn state(&mut self, paints: [&Paint; 2], blend: &[u8]) -> String {
        let [fill, stroke] = paints;
        let state = Dict::from_entries(vec![
            (b"ca".to_vec(), Value::Real(fill.share).into()),
            (b"CA".to_vec(), Value::Real(stroke.share).into()),
            (b"op".to_vec(), Value::Bool(fill.overprint).into()),
            (b"OP".to_vec(), Value::Bool(stroke.overprint).into()),
            (b"BM".to_vec(), Value::Name(blend.to_vec()).into()),
            (b"SMask".to_vec(), Value::Name(b"None".to_vec()).into()),
        ]);
        if let Some((name, _)) = self.states.iter().find(|(_, own)| *own == state) {
            return name.clone();
        }
        let name = format!("{}State{}", self.prefix, self.states.len());
        for view in &mut self.views {
            view.add(b"ExtGState", &name, Value::Dict(state.clone()).into());
        }
        self.states.push((name.clone(), state));
        name
    }

    /// The name of the state in which everything covers what is beneath it.
    fn plain(&mut self) -> String {
        let State { fill, stroke, .. } = State::first();
        self.state([&fill, &stroke], b"Normal")
    }

    /// The name of an image of these inks.
    fn image(&mut self, mut seen: Seen) -> String {
        for inks in &mut seen.inks {
            let shares = inks.map(|ink| f64::from(ink) / 255.0);
            *inks = self.press.within(shares).map(byte);
        }
        let name = format!("{}Image{}", self.prefix, self.images.len());
        // The light there was, where that is known: no ink may show all of it, and what lies on it blends with it.
        if let Some(screen) = self.screen.filter(|_| seen.screen.is_empty()) {
            seen.screen = seen.inks.iter().map(|inks| screen.shown(*inks)).collect();
        }
        for view in &mut self.views {
            let samples = Samples {
                width: seen.width,
                height: seen.height,
                components: if view.shows == Shows::Black { 1 } else { 3 },
                data: seen.light(view.shows),
            };
            let num = image(view.plates.draft, &samples);
            view.plates.is_done(num);
            view.add(b"XObject", &name, reference(num).into());
        }
        let data = seen.inks.into_iter().flatten().collect();
        let samples = inked(seen.width, seen.height, data, self.press.grey);
        self.images.push((name.clone(), samples));
        name
    }

    /// How the page looks with this content, at a coarse resolution.
    fn coarse(&mut self, content: &[u8]) -> Seen {
        let mut seen = self.look(content, &[self.media], COARSE).pop().unwrap_or_default();
        // The last pixels across and down may be on the page in part, so they are taken to be as those before them.
        for all in [&mut seen.inks, &mut seen.screen] {
            for row in all.chunks_exact_mut(seen.width.max(1)) {
                let last = row.len().saturating_sub(1);
                row.copy_within(last.saturating_sub(1)..last, last);
            }
            let last = all.len().saturating_sub(seen.width);
            all.copy_within(last.saturating_sub(seen.width)..last, last);
        }
        seen
    }

    /// How each of `areas` looks with this content, at `dpi`; none of them when that cannot be told.
    fn look(&mut self, content: &[u8], areas: &[Rect], dpi: f64) -> Vec<Seen> {
        /// More than the largest sheets have at any resolution that is printed.
        const PIXELS: f64 = 4e8;
        let size: f64 = areas.iter().map(|area| (area.x1 - area.x0) * (area.y1 - area.y0)).sum();
        let views = self.views.iter_mut().filter(|_| size * (dpi / 72.0).powi(2) <= PIXELS);
        let views: Option<Vec<Vec<Picture>>> = views.map(|view| view.look(content, areas, dpi)).collect();
        let mut views = views.unwrap_or_default().into_iter();
        let Some(blacks) = views.next() else {
            self.failed = true;
            return Vec::new();
        };
        let lights = self.screen.and_then(|_| views.next_back());
        let mut lights = lights.into_iter().flatten();
        let mut colours = views.next().into_iter().flatten();
        let seen = blacks.into_iter().map(|Picture { width, height, data }| {
            let mut inks: Vec<[u8; 4]> = data.iter().map(|[grey, ..]| [0, 0, 0, 255 - grey]).collect();
            if let Some(colours) = colours.next() {
                for (inks, light) in inks.iter_mut().zip(colours.data) {
                    let [cyan, magenta, yellow] = light.map(|part| 255 - part);
                    *inks = [cyan, magenta, yellow, inks[3]];
                }
            }
            let mut seen = Seen {
                width,
                height,
                inks,
                ..Seen::default()
            };
            if let Some((screen, light)) = self.screen.zip(lights.next()) {
                seen.blend(screen, &light.data);
            }
            seen
        });
        seen.collect()
    }

    /// Look at the page on from here.
    fn rest(&mut self, seen: Rc<Seen>) {
        let name = format!("{}Seen", self.prefix);
        for view in &mut self.views {
            view.lay(&name, &seen);
        }
        self.base = seen;
        self.there.clone_from(&self.here);
        self.since.clear();
    }

    /// How the page looks now, and what it is in force there.
    fn now(&mut self) -> Rc<Seen> {
        if !self.since.is_empty() {
            let seen = self.over(&[]);
            self.rest(seen);
        }
        Rc::clone(&self.base)
    }

    /// How the page would look now with `piece`, for a blend mode to which blank paper is white.
    fn over(&mut self, piece: &[u8]) -> Rc<Seen> {
        let point = 72.0 / COARSE;
        let (wide, high) = (whole(self.base.width) * point, whole(self.base.height) * point);
        let (left, low) = (self.media.x0, self.media.y1 - high);
        let under = format!("q {wide} 0 0 {high} {left} {low} cm /{}Seen Do Q\n", self.prefix);
        let content = [under.as_bytes(), &self.there, &self.since, piece].concat();
        Rc::new(self.coarse(&content))
    }

    /// Write `piece` as `out`, which looks like `with`.
    fn put(&mut self, data: &[u8], piece: &Piece, out: &[u8], with: &[u8]) {
        for (all, own) in [(&mut self.out, out), (&mut self.with, with), (&mut self.since, with)] {
            all.extend(own);
            all.push(b'\n');
        }
        match piece.saves {
            Some(true) => self.saved.push(self.here.len()),
            Some(false) => {
                let at = self.saved.pop().unwrap_or(self.here.len());
                self.here.truncate(at);
                return;
            }
            None => {}
        }
        if piece.sets {
            self.here.extend(omitted(data, piece));
            self.here.push(b'\n');
        }
    }

    /// Put pictures where what is still to become one shows.
    fn settle(&mut self) {
        if let Some(before) = self.pending.take() {
            let after = self.now();
            let content = self.with.clone();
            let patches = self.patches(&places(&before, &after, 1), &content);
            self.out.splice(self.spare.at..self.spare.at, patches);
            self.with.clone_from(&self.out);
        }
    }

    /// Pictures of `content` at `places`, to be drawn where there is room for them.
    fn patches(&mut self, places: &[[usize; 4]], content: &[u8]) -> Vec<u8> {
        /// The most pixels to look at together, more than an A2 sheet has at 200 dpi.
        const SHEET: usize = 1 << 24;
        if places.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        // On whole pixels of the picture, which are of the page.
        let fine = self.dpi / 72.0;
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a count of pixels, and a saturating cast"
        )]
        let boxes = places.iter().map(|sides| {
            let [left, top, right, bottom] = sides.map(|at| whole(at) * self.dpi / COARSE);
            [left.floor(), top.floor(), right.ceil(), bottom.ceil()].map(|at| at as usize)
        });
        let boxes: Vec<[usize; 4]> = boxes.collect();
        let area = |sides: &[usize; 4]| {
            let [left, top, right, bottom] = sides.map(|at| whole(at) / fine);
            Rect {
                x0: self.media.x0 + left,
                y0: self.media.y1 - bottom,
                x1: self.media.x0 + right,
                y1: self.media.y1 - top,
            }
        };
        // To look at a page takes reading all of it, however little of it is looked at.
        let mut sheets: Vec<([usize; 4], usize)> = Vec::new();
        for own in &boxes {
            let all = sheets.last().map(|(sheet, _)| joined(*sheet, *own));
            let fits = |[left, top, right, bottom]: &[usize; 4]| (right - left).saturating_mul(bottom - top) <= SHEET;
            match all.filter(fits).zip(sheets.last_mut()) {
                Some((all, last)) => *last = (all, last.1 + 1),
                None => sheets.push((*own, 1)),
            }
        }
        let areas: Vec<Rect> = sheets.iter().map(|(sheet, _)| area(sheet)).collect();
        let places: Vec<(Rect, [usize; 4])> = boxes.iter().map(|own| (area(own), *own)).collect();
        let seen = self.look(content, &areas, self.dpi);
        let seen = sheets
            .iter()
            .zip(&seen)
            .flat_map(|(sheet, seen)| std::iter::repeat_n((sheet.0, seen), sheet.1));
        for ((area, own), (sheet, seen)) in places.iter().zip(seen) {
            let seen = seen.cut(sheet, *own);
            let (name, plain) = (self.image(seen), self.plain());
            let place = [area.x1 - area.x0, 0.0, 0.0, area.y1 - area.y0, area.x0, area.y0];
            let place = mul(&place, &self.spare.back).map(|n| format!("{n:.6}")).join(" ");
            out.extend(format!("q /{plain} gs {place} cm /{name} Do Q\n").as_bytes());
            self.notes.push(format!(
                "where transparency shows, the page is now a picture of {} dpi, under what is printed over it",
                self.dpi
            ));
        }
        out
    }

    /// Write the page anew.
    fn page(&mut self, reader: &mut Reader<'_>, data: &[u8], resources: &Dict) {
        let pieces = pieces(reader, data, resources);
        let is_clear = |piece: &&Piece| piece.paintings.iter().any(|painting| painting.clear);
        let many = pieces.iter().filter(is_clear).count() > MOST;
        let blank = self.coarse(&[]);
        self.rest(Rc::new(blank));
        for piece in &pieces {
            let own = data.get(piece.at.0..piece.at.1).unwrap_or_default();
            let mut is_over = false;
            if !is_clear(&piece) {
                is_over = !piece.paintings.is_empty() && !many;
                if is_over {
                    self.settle();
                }
                self.put(data, piece, own, own);
            } else if many {
                self.put(data, piece, &omitted(data, piece), own);
            } else if let Some((instead, seen)) = self.even(reader, resources, data, piece) {
                self.notes.push(if seen.is_some() { EVEN } else { NOTHING }.to_owned());
                is_over = seen.is_some();
                if is_over {
                    self.settle();
                }
                self.put(data, piece, &instead, &instead);
                if let Some(seen) = seen {
                    self.rest(seen);
                }
            } else {
                if self.pending.is_none() {
                    self.pending = Some(self.now());
                }
                self.put(data, piece, &omitted(data, piece), own);
                if piece.paintings.iter().any(|painting| painting.blends) {
                    let content = self.with.clone();
                    let seen = self.coarse(&content);
                    self.rest(Rc::new(seen));
                }
            }
            // Under a matrix that cannot be undone nothing shows, so nothing need be above it.
            let back = inverse(&piece.ctm).filter(|_| is_over || piece.clips < self.spare.clips);
            if let Some(back) = back {
                self.spare = Spare {
                    at: self.out.len(),
                    back,
                    clips: piece.clips,
                };
            }
        }
        self.settle();
        // All of it at once: where there is too much to look at one by one, and where anything went wrong.
        let made = self.out.clone();
        let (made, wanted) = (self.coarse(&made), self.coarse(data));
        let left = if many {
            places(&made, &wanted, 1)
        } else {
            places(&made.beside(&wanted), &wanted, FAR)
        };
        if !left.is_empty() {
            self.out = alone(reader.draft, &self.out);
            self.out.push(b'\n');
            self.spare = Spare::default();
            let patches = self.patches(&left, data);
            self.out.extend(patches);
        }
        let overprints = |painting: &Painting| {
            let state = &painting.state;
            (painting.clear || !self.images.is_empty()) && (state.fill.overprint || state.stroke.overprint)
        };
        if pieces.iter().flat_map(|piece| &piece.paintings).any(overprints) {
            self.notes.push(OVERPRINT.to_owned());
        }
    }

    /// What to write for `piece` when all it is painted on is of one colour, and how the page looks with that, unless it does
    /// not show at all; nothing when it is not of one, or when that looks otherwise.
    fn even(
        &mut self,
        reader: &mut Reader<'_>,
        resources: &Dict,
        data: &[u8],
        piece: &Piece,
    ) -> Option<(Vec<u8>, Option<Rc<Seen>>)> {
        // Not worth a look when it cannot be.
        let mut clear = piece.paintings.iter().filter(|painting| painting.clear);
        let is_left = |painting: &Painting| {
            let state = &painting.state;
            painting.kind == Kind::Other || painting.blends || state.masked || state.glyphs
        };
        if clear.any(is_left) {
            return None;
        }
        let own = data.get(piece.at.0..piece.at.1).unwrap_or_default();
        let (before, after) = (self.now(), self.over(own));
        if before.inks == after.inks {
            return Some((omitted(data, piece), None));
        }
        let under = before.even(&after);
        let under = under.map(|at| [&before.inks, &before.screen].map(|all| all.get(at).copied().unwrap_or_default()));
        let made = under.and_then(|under| self.opaque(reader, resources, data, piece, under))?;
        let seen = self.over(&made);
        seen.is_like(&after).then_some((made, Some(seen)))
    }

    /// What `inks` with this `share` make of what is under them, that being inks and what a screen shows of them.
    fn mix(&self, blend: &[u8], share: f64, inks: &Inks, [under, light]: [[u8; 4]; 2]) -> Option<Inks> {
        let shares = |parts: [u8; 4]| parts.map(|part| f64::from(part) / 255.0);
        let is_whole = share >= 1.0 && matches!(blend, b"Normal" | b"Compatible");
        let Some(screen) = self.screen.filter(|_| !is_whole) else {
            return mixed(blend, share, inks, &shares(under));
        };
        let own = shares(screen.shown(inks.map(byte)));
        let made = mixed(blend, share, inks, &shares(under)).zip(mixed(blend, share, &own, &shares(light)));
        made.map(|(inks, light)| {
            let light = light.map(byte);
            if apart(screen.shown(inks.map(byte)), light) > NEAR {
                shares(screen.printed(light))
            } else {
                inks
            }
        })
    }

    /// `piece` in the colours it makes with the one that is under it.
    fn opaque(
        &mut self,
        reader: &mut Reader<'_>,
        resources: &Dict,
        data: &[u8],
        piece: &Piece,
        under: [[u8; 4]; 2],
    ) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        let mut done = piece.at.0;
        for painting in piece.paintings.iter().filter(|painting| painting.clear) {
            let state = &painting.state;
            if let Kind::Shape(fills, strokes) = painting.kind {
                let mut choices = (String::new(), Vec::new());
                for (paint, stroke) in [(&state.fill, false), (&state.stroke, true)] {
                    if if stroke { strokes } else { fills } {
                        let inks = paint.inks.as_ref();
                        let inks = inks.and_then(|inks| self.mix(&state.blend, paint.share, inks, under));
                        let inks = inks.filter(|inks| self.press.allows(*inks))?;
                        let parts = Target::Press(self.press).parts(&inks, false);
                        choices.0 += &(chosen(&parts, stroke) + " ");
                        choices.1.extend(&paint.chosen);
                        choices.1.push(b' ');
                    }
                }
                let (plain, back) = (self.plain(), self.state([&state.fill, &state.stroke], &state.blend));
                // Nothing can be set while a path is built.
                let is_text = matches!(painting.name.as_slice(), b"Tj" | b"TJ" | b"'" | b"\"" | b"Do");
                let from = if is_text { painting.at.0 } else { piece.at.0 };
                out.extend(data.get(done..from).unwrap_or_default());
                out.extend(format!(" /{plain} gs {}", choices.0).as_bytes());
                out.extend(data.get(from..painting.at.1).unwrap_or_default());
                out.extend(format!(" /{back} gs ").as_bytes());
                out.extend(&choices.1);
            } else {
                let mix = |inks: &Inks, share| self.mix(&state.blend, state.fill.share * share, inks, under);
                let own = composed(reader, resources, painting, &mix)?;
                let (name, plain) = (self.image(own), self.plain());
                out.extend(data.get(done..painting.at.0).unwrap_or_default());
                out.extend(format!("q /{plain} gs /{name} Do Q").as_bytes());
            }
            done = painting.at.1;
        }
        out.extend(data.get(done..piece.at.1).unwrap_or_default());
        Some(out)
    }
}

/// `piece` without what shows of it: its texts stay, to be found, and its clips.
fn omitted(data: &[u8], piece: &Piece) -> Vec<u8> {
    let mut out = Vec::new();
    let mut done = piece.at.0;
    for Painting { at, name, state, .. } in &piece.paintings {
        out.extend(data.get(done..at.0).unwrap_or_default());
        done = at.1;
        match (name.as_slice(), state.drawn) {
            // What draws the glyphs of a font that has contents for them goes by no mode.
            (b"Tj" | b"TJ" | b"'" | b"\"", false) => {
                let hidden = if state.text >= 4 { 7 } else { 3 };
                out.extend(format!("{hidden} Tr ").as_bytes());
                out.extend(data.get(at.0..at.1).unwrap_or_default());
                out.extend(format!(" {} Tr", state.text).as_bytes());
            }
            (b"f" | b"F" | b"f*" | b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*", _) => out.extend(b" n"),
            _ => {}
        }
    }
    out.extend(data.get(done..piece.at.1).unwrap_or_default());
    out
}

/// An image with the share of it that shows, over one colour: what inks and a share make with that is by `mix`.
fn composed(
    reader: &mut Reader<'_>,
    resources: &Dict,
    painting: &Painting,
    mix: &dyn Fn(&Inks, f64) -> Option<Inks>,
) -> Option<Seen> {
    let draft = reader.draft;
    let image = painting.object.as_ref()?;
    if has_shares(draft, image) || draft.has(image, b"Mask") {
        return None;
    }
    let depth = |image: &Spot| {
        let bits = draft.integer(image, b"BitsPerComponent");
        bits.map_or(Some(8), |bits| {
            u32::try_from(bits).ok().filter(|bits| (1..=16).contains(bits))
        })
    };
    let decode = |image: &Spot| draft.get(image, b"Decode").map(|own| draft.numbers(&own));
    let named = draft.get(image, b"ColorSpace");
    let named = named.as_ref().and_then(|named| draft.at(named));
    let space = named.and_then(|named| reader.profiles.read(&draft.doc, resources, named));
    let (space, bits) = space.zip(depth(image))?;
    let count = space.components();
    let own = samples::read(draft, image.num, count, bits).ok()?;
    let ranges: Vec<(f64, f64)> = match decode(image) {
        Some(own) if own.len() == 2 * count => own.as_chunks().0.iter().map(|[low, high]| (*low, *high)).collect(),
        _ => space.ranges(bits),
    };
    let mut shares = Samples {
        width: 1,
        height: 1,
        components: 1,
        data: vec![255],
    };
    if let Some(mask) = draft.get(image, b"SMask") {
        shares = depth(&mask).and_then(|bits| samples::read(draft, mask.num, 1, bits).ok())?;
        if let Some([low, high]) = decode(&mask).as_deref() {
            for share in &mut shares.data {
                *share = byte(low + (high - low) * f64::from(*share) / 255.0);
            }
        }
    }
    if own.components != count || shares.components != 1 {
        return None;
    }
    let mut known: BTreeMap<(&[u8], u8), [u8; 4]> = BTreeMap::new();
    // As fine as the finer of the two.
    let (width, height) = (own.width.max(shares.width), own.height.max(shares.height));
    let mut inks = Vec::new();
    for row in 0..height {
        for column in 0..width {
            let at = |of: &Samples| (row * of.height / height) * of.width + column * of.width / width;
            let from = at(&own) * count;
            let share = shares.data.get(at(&shares)).copied().unwrap_or_default();
            let key = (own.data.get(from..from + count).unwrap_or_default(), share);
            if let Some(made) = known.get(&key) {
                inks.push(*made);
                continue;
            }
            let parts = key.0.iter().zip(&ranges);
            let parts = parts.map(|(part, (low, high))| low + f64::from(*part) / 255.0 * (high - low));
            let made = match space.colour(&draft.doc, &parts.collect::<Vec<f64>>()) {
                Some(Colour::Inks(colour)) => mix(&colour, f64::from(key.1) / 255.0),
                _ => None,
            };
            let made = made?.map(byte);
            known.insert(key, made);
            inks.push(made);
        }
    }
    Some(Seen {
        width,
        height,
        inks,
        ..Seen::default()
    })
}

/// The parts of a content that stay together, in order.
fn pieces(reader: &mut Reader<'_>, data: &[u8], resources: &Dict) -> Vec<Piece> {
    let (mut state, mut saved) = (State::first(), Vec::new());
    let (mut clips, mut outer) = (0, Vec::new());
    let mut out: Vec<Piece> = Vec::new();
    // Where a path or a text object started, what it paints, and whether it is a clip for what comes after.
    let mut open: Option<(usize, Vec<Painting>)> = None;
    let (mut narrows, mut in_text) = (false, false);
    for item in reader.items(data, resources) {
        let (at, name) = match &item {
            Item::Op(op) => {
                reader.step(op, resources, &mut state, &mut saved);
                (range(op), op.name.clone())
            }
            Item::Image(image) => {
                let end = image.data.offset + image.len;
                let ei = data
                    .get(end..)
                    .unwrap_or_default()
                    .windows(2)
                    .position(|two| two == b"EI");
                ((image.at.offset, end + ei.unwrap_or(0) + 2), Vec::new())
            }
        };
        let mut paintings = Vec::new();
        if let Some((kind, clear)) = reader.paints(&item, resources, &state) {
            let object = match &item {
                Item::Op(op) if name == b"Do" => reader.object(op, resources, b"XObject"),
                _ => None,
            };
            let is_odd = mixed(&state.blend, 1.0, &[0.0; 4], &[0.0; 4]).is_none();
            let inside = object.as_ref().filter(|_| kind == Kind::Other);
            let blends = is_odd || inside.is_some_and(|form| reader.of(form).blends);
            paintings.push(Painting {
                at,
                name: name.clone(),
                object,
                kind,
                clear,
                blends,
                state: state.clone(),
            });
        }
        match name.as_slice() {
            b"q" => outer.push(clips),
            b"Q" => clips = outer.pop().unwrap_or(clips),
            b"BT" => in_text = true,
            b"ET" => in_text = false,
            b"W" | b"W*" => narrows = true,
            b"Tj" | b"TJ" | b"'" | b"\"" => narrows |= state.text >= 4,
            _ => {}
        }
        let builds = matches!(
            name.as_slice(),
            b"m" | b"l" | b"c" | b"v" | b"y" | b"re" | b"h" | b"W" | b"W*"
        );
        let (from, mut all) = open.take().unwrap_or((at.0, Vec::new()));
        all.append(&mut paintings);
        if builds || in_text {
            open = Some((from, all));
            continue;
        }
        let narrows = std::mem::take(&mut narrows);
        clips += usize::from(narrows);
        out.push(Piece {
            at: (from, at.1),
            sets: narrows || name == b"ET" || (all.is_empty() && name != b"n"),
            saves: matches!(name.as_slice(), b"q" | b"Q").then_some(name == b"q"),
            paintings: all,
            ctm: state.ctm,
            clips,
        });
    }
    // What ends within a path or a text object.
    if let Some((from, paintings)) = open {
        out.push(Piece {
            at: (from, data.len()),
            paintings,
            ctm: state.ctm,
            clips,
            sets: false,
            saves: None,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::plates::tests::{asked, content, job, open};
    use super::*;
    use crate::findings::Level;
    use crate::pipeline::Limits;
    use crate::repair::testing::{Made, made_with, print, refused_with, stream};
    use crate::repair::{Colours, Options, Print};

    /// Cyan on the left, magenta on the right.
    const HALVES: &str = "1 0 0 0 k 0 0 50 99 re f 0 1 0 0 k 50 0 49 99 re f";
    /// Half there; and what is under it times what is on it.
    const STATES: &str = "/ExtGState << /H << /ca 0.5 /CA 0.5 >> /M << /BM /Multiply >> /D << /BM [/Difference] >> >>";

    fn older(colours: Colours) -> Options {
        let given = asked(colours, None);
        Options {
            print: Some(Print {
                level: Level::X1a2001,
                flatten_dpi: 150.0,
                ..given.print.unwrap()
            }),
            ..given
        }
    }

    #[track_caller]
    fn with(resources: &str, content: &str, more: &[&[u8]]) -> Made {
        let made = made_with(&job(resources, content, more), &older(Colours::Cmyk));
        made.lacks(&["/SMask", "/Multiply", "/Transparency", "/ca "]);
        made
    }

    /// The images of a file, by their sizes, and what their four inks are at a share of the way across and down.
    fn images(made: &Made) -> Vec<(usize, usize, Vec<u8>)> {
        let doc = open(made);
        let mut out = Vec::new();
        for (num, object, ..) in doc.objects() {
            let side = |key: &[u8]| {
                let own = object.dict().and_then(|dict| dict.get(key));
                own.and_then(Object::integer).map(|n| usize::try_from(n).unwrap())
            };
            if let (Some(width), Some(height)) = (side(b"Width"), side(b"Height")) {
                out.push((width, height, doc.stream_data(num).unwrap()));
            }
        }
        out
    }

    /// The inks of the only image there is, at shares of its width and height.
    #[track_caller]
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a place in an image"
    )]
    fn at(made: &Made, across: f64, down: f64) -> [u8; 4] {
        let [(width, height, data)] = <[_; 1]>::try_from(images(made)).unwrap();
        let part = |share: f64, all: usize| (share * whole(all)) as usize;
        let from = (part(down, height) * width + part(across, width)) * 4;
        data[from..from + 4].try_into().unwrap()
    }

    #[track_caller]
    fn near(own: [u8; 4], wanted: [u8; 4]) {
        let far = own.iter().zip(wanted).any(|(own, wanted)| own.abs_diff(wanted) > 4);
        assert!(!far, "{own:?} is not {wanted:?}");
    }

    #[test]
    fn what_is_on_an_even_colour_is_painted_in_what_the_two_make() {
        let made = with(STATES, "0 1 0 0 k 0 0 99 99 re f /H gs 1 0 0 0 k 9 9 20 20 re f", &[]);
        made.did(&[EVEN]);
        assert!(
            content(&made).contains("0.5 0.5 0 0 k 9 9 20 20 re f"),
            "{}",
            content(&made)
        );
        // What comes next has its own colour again.
        let made = with(
            STATES,
            "0 1 0 0 k 0 0 99 99 re f /M gs 1 0 0 0 k 1 0 0 0 K 9 9 20 20 re B* 0 0 3 3 re f",
            &[],
        );
        let text = content(&made);
        assert!(text.contains("1 1 0 0 k") && text.contains("B*"), "{text}");
        assert_eq!(images(&made), []);
        // Nothing is printed over it.
        let over = "/ExtGState << /O << /ca 0.5 /op true /OPM 1 >> >>";
        let made = with(over, "0 1 0 0 k 0 0 99 99 re f /O gs 1 0 0 0 k 9 9 20 20 re f", &[]);
        assert!(content(&made).contains("0.5 0.5 0 0 k"), "{}", content(&made));
        made.did(&[OVERPRINT]);
        // A pattern has more colours than one, and so may a picture that is a mask of its own.
        let tile = stream(
            "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 9 9] /XStep 9 /YStep 9 /Resources << >>",
            b"0 0 0 1 k 0 0 9 9 re f",
        );
        let picture = "/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray";
        let picture = stream(&format!("{picture} /Mask 7 0 R"), &[0]);
        let stencil = stream(
            "/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 1 /ImageMask true",
            &[0],
        );
        let resources = format!("{STATES} /Pattern << /P 5 0 R >> /XObject << /I 6 0 R >>");
        for paint in ["/Pattern cs /P scn 40 40 20 20 re f", "20 0 0 20 40 40 cm /I Do"] {
            let paint = format!("0 1 0 0 k 0 0 99 99 re f /H gs {paint}");
            let made = with(&resources, &paint, &[&tile, &picture, &stencil]);
            near(at(&made, 0.5, 0.5), [0, 128, 0, 128]);
        }
        // Greys are.
        let made = made_with(
            &job(STATES, "0.5 g 0 0 99 99 re f /H gs 0 g 9 9 20 20 re f", &[]),
            &older(Colours::Grey),
        );
        assert!(content(&made).contains("0.25"), "{}", content(&made));
    }

    #[test]
    fn what_does_not_show_goes() {
        let made = with(STATES, "/H gs 0 0 0 0 k 9 9 20 20 re f 1 0 0 0 k 200 9 9 9 re S", &[]);
        made.did(&[NOTHING]);
        let text = content(&made);
        assert!(text.contains(" n") && !text.contains(" f"), "{text}");
        assert_eq!(images(&made), []);
        // So with what cannot be told by its colour.
        assert_eq!(images(&with(STATES, "/D gs 1 0 0 0 k 200 9 9 9 re f", &[])), []);
    }

    #[test]
    fn a_picture_is_made_only_where_transparency_shows() {
        let paint = format!("{HALVES} q /H gs 0 0 0 1 k 40 40 20 20 re f Q 0 0 1 0 k 45 45 3 3 re f");
        let made = with(STATES, &paint, &[]);
        made.did(&["is now a picture of 150 dpi"]);
        near(at(&made, 0.25, 0.5), [128, 0, 0, 128]);
        near(at(&made, 0.75, 0.5), [0, 128, 0, 128]);
        // Under what comes after it, over what was there.
        let (text, [(width, height, _)]) = (content(&made), images(&made).try_into().unwrap());
        assert!(
            (42..=50).contains(&width) && (42..=50).contains(&height),
            "{width} {height}"
        );
        let place = |part: &str| text.find(part).expect(part);
        assert!(place("50 0 49 99 re f") < place(" Do") && place(" Do") < place("45 45 3 3 re f"));
        // Two that are apart are two, and one that has blended with blank paper.
        let paint = format!("{HALVES} /H gs 0 0 0 1 k 45 5 10 10 re f 45 80 10 10 re f");
        // Looked at together, and with too much between them for that.
        for dpi in [150.0, 4000.0] {
            let mut options = older(Colours::Cmyk);
            options.print.as_mut().unwrap().flatten_dpi = dpi;
            let made = made_with(&job(STATES, &paint, &[]), &options);
            let images = images(&made);
            assert_eq!(images.len(), 2);
            for (width, height, data) in images {
                let row = &data[height / 2 * width * 4..][..width * 4];
                near(row[width / 4 * 4..][..4].try_into().unwrap(), [128, 0, 0, 128]);
                near(row[width * 3 / 4 * 4..][..4].try_into().unwrap(), [0, 128, 0, 128]);
            }
        }
        let made = with(STATES, "/D gs 1 0 0 0 k 40 40 20 20 re f", &[]);
        assert!(images(&made).len() <= 1);
        // What was printed over the others covers them there.
        let over = "/ExtGState << /H << /ca 0.5 /OP true >> >>";
        let paint = format!("{HALVES} /H gs 0 0 0 1 k 40 40 20 20 re f");
        with(over, &paint, &[]).did(&[OVERPRINT]);
    }

    #[test]
    fn many_are_made_one_by_one_no_more() {
        let mut paint = format!("{HALVES} /H gs 0 0 0 1 k ");
        for _ in 0..=MOST {
            paint += "45 45 10 10 re f ";
        }
        let made = with(STATES, &paint, &[]);
        near(at(&made, 0.25, 0.5), [0, 0, 0, 255]);
    }

    #[test]
    fn forms_are_written_where_they_are_drawn() {
        let form = |more: &str, data: &str| {
            stream(
                &format!("/Type /XObject /Subtype /Form /BBox [0 0 99 99] {more}"),
                data.as_bytes(),
            )
        };
        let group = "/Group << /S /Transparency >>";
        let own = format!("/Resources << /ExtGState << /H << /ca 0.5 >> >> /XObject << /I 6 0 R >> >> {group}");
        let outer = form(&own, "/P BMC /H gs 1 0 0 0 k 9 9 20 20 re f /I Do EMC");
        let inner = form("/Matrix [1 0 0 1 9 9]", "0 0 5 5 re f");
        let cover = "0 1 0 0 k 0 0 99 99 re f";
        let made = with("/XObject << /F 5 0 R >>", &format!("{cover} /F Do"), &[&outer, &inner]);
        let text = content(&made);
        assert!(text.contains("0.5 0.5 0 0 k") && !text.contains("BMC"), "{text}");
        // One that is by itself and blends is drawn as it is.
        let own = "/Resources << /ExtGState << /M << /BM /Multiply >> >> >> /Group << /S /Transparency /I true >>";
        let alone = form(own, "/M gs 1 0 0 0 k 40 40 20 20 re f");
        let made = with("/XObject << /F 5 0 R >>", &format!("{HALVES} /F Do"), &[&alone]);
        near(at(&made, 0.75, 0.5), [255, 0, 0, 0]);
        // One that is in itself has an end.
        let own = "/Resources << /ExtGState << /H << /ca 0.5 >> >> /XObject << /F 5 0 R >> >>";
        let round = form(own, "/H gs 1 0 0 0 k 9 9 20 20 re f /F Do");
        let made = made_with(
            &job("/XObject << /F 5 0 R >>", "/F Do", &[&round]),
            &older(Colours::Cmyk),
        );
        made.lacks(&["/ca "]);
    }

    #[test]
    fn a_picture_with_a_mask_keeps_its_pixels() {
        let picture = |more: &str, data: &[u8]| {
            let own = format!("/Type /XObject /Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8 {more}");
            stream(&own, data)
        };
        let own = picture("/ColorSpace /DeviceCMYK /SMask 6 0 R", &[255, 0, 0, 0, 255, 0, 0, 0]);
        let paint = "0 1 0 0 k 0 0 99 99 re f q 50 0 0 50 9 9 cm /I Do Q";
        let mask = picture("/ColorSpace /DeviceGray", &[255, 0]);
        let made = with("/XObject << /I 5 0 R >>", paint, &[&own, &mask]);
        assert_eq!(images(&made), [(2, 1, vec![255, 0, 0, 0, 0, 255, 0, 0])]);
        // The other way round.
        let mask = picture("/ColorSpace /DeviceGray /Decode [1 0]", &[255, 0]);
        let made = with("/XObject << /I 5 0 R >>", paint, &[&own, &mask]);
        assert_eq!(images(&made), [(2, 1, vec![0, 255, 0, 0, 255, 0, 0, 0])]);
        // On two colours it is a part of the page that becomes one.
        let paint = format!("{HALVES} q 50 0 0 50 25 25 cm /I Do Q");
        let made = with("/XObject << /I 5 0 R >>", &paint, &[&own, &mask]);
        assert!(images(&made)[0].0 > 2);
    }

    #[test]
    fn whatever_else_paints_is_looked_at() {
        let shown = |resources: &str, paint: &str, more: &[&[u8]]| {
            let made = with(resources, &format!("{HALVES} {paint}"), more);
            assert!(!images(&made).is_empty(), "{paint}: {}", content(&made));
        };
        let group = stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 99 99] /Group << /S /Transparency /CS /DeviceGray >>",
            b"0.5 g 0 0 99 99 re f",
        );
        let masked = "/ExtGState << /S << /SMask << /S /Luminosity /G 5 0 R >> >> >>";
        shown(masked, "/S gs 0 0 0 1 k 40 40 20 20 re f", &[&group]);
        let shading = "/Shading << /S << /ShadingType 2 /ColorSpace /DeviceCMYK /Coords [0 0 99 0] /Function \
                       << /FunctionType 2 /Domain [0 1] /N 1 /C0 [0 0 0 1] /C1 [0 0 1 0] >> >> >>";
        shown(
            &format!("{STATES} {shading}"),
            "q 40 40 20 20 re W n /H gs /S sh Q",
            &[],
        );
        shown(
            STATES,
            "/H gs q 20 0 0 20 40 40 cm BI /W 1 /H 1 /BPC 8 /CS /G ID a EI Q",
            &[],
        );
        let tile = stream(
            "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 9 9] /XStep 9 /YStep 9 /Resources << \
             /ExtGState << /H << /ca 0.5 >> >> >>",
            b"/H gs 0 0 0 1 k 0 0 9 9 re f",
        );
        shown(
            "/Pattern << /P 5 0 R >>",
            "/Pattern cs /P scn 40 40 20 20 re f",
            &[&tile],
        );
        let stencil = stream(
            "/Type /XObject /Subtype /Image /ImageMask true /Width 1 /Height 1 /BitsPerComponent 1",
            &[0],
        );
        let resources = format!("{STATES} /XObject << /I 5 0 R >>");
        shown(&resources, "/H gs 0 0 0 1 k q 20 0 0 20 40 40 cm /I Do Q", &[&stencil]);
    }

    #[test]
    fn transparency_cannot_go_without_a_press() {
        let given = print();
        let options = Options {
            print: Some(Print {
                level: Level::X32002,
                ..given.print.unwrap()
            }),
            ..given
        };
        let why = refused_with(&job(STATES, "/H gs 9 9 9 9 re f", &[]), &options);
        assert!(
            why.contains("page 1 has transparency") && why.contains("--to-cmyk or --to-gray"),
            "{why}"
        );
        // A state no one uses is none.
        let made = made_with(&job(STATES, "0 0 0 1 k 9 9 9 9 re f", &[]), &options);
        made.lacks(&["/ca ", "/Multiply"]);
    }

    #[test]
    fn differences_are_found_in_rectangles() {
        let marked = |marks: &[(usize, usize)], ink: u8| {
            let mut inks = vec![[0; 4]; 100 * 100];
            for (x, y) in marks {
                inks[y * 100 + x] = [ink; 4];
            }
            Seen {
                width: 100,
                height: 100,
                inks,
                ..Seen::default()
            }
        };
        let seen = |marks: &[(usize, usize)]| marked(marks, 9);
        let far = |marks: &[(usize, usize)]| marked(marks, 200);
        let blank = seen(&[]);
        let found = |marks: &[(usize, usize)], least| places(&blank, &seen(marks), least);
        assert!(found(&[], 1).is_empty() && found(&[(5, 5)], 9).is_empty());
        assert_eq!(found(&[(5, 5), (20, 5)], 1), [[4, 4, 22, 7]]);
        assert_eq!(found(&[(0, 0), (99, 99)], 1).len(), 2);
        // Along two sides and not what is between them.
        let sides: Vec<(usize, usize)> = (0..100).step_by(8).flat_map(|at| [(at, 0), (0, at)]).collect();
        assert_eq!(found(&sides, 1), [[0, 0, 98, 10], [0, 15, 2, 98]]);
        // What it lies on.
        assert!(blank.even(&seen(&[(5, 5)])).is_some_and(|at| blank.inks[at] == [0; 4]));
        assert_eq!(blank.even(&blank), None);
        assert_eq!(seen(&[(4, 4)]).even(&seen(&[(5, 5)])), None);
        // Other inks that a screen shows as the same are no difference.
        let shown = |ink: u8, light: u8| Seen {
            screen: vec![[light; 4]; 100 * 100],
            ..marked(&[(5, 5)], ink)
        };
        assert!(shown(9, 50).is_like(&shown(200, 52)) && !shown(9, 50).is_like(&shown(200, 80)));
        assert!(shown(9, 50).is_like(&shown(10, 80)));
        // Moved by a pixel it is the same, by two it is not.
        assert_eq!(
            places(&far(&[(5, 5)]).beside(&far(&[(6, 6)])), &far(&[(6, 6)]), FAR),
            [[0; 4]; 0]
        );
        assert_ne!(
            places(&far(&[(5, 5)]).beside(&far(&[(7, 5)])), &far(&[(7, 5)]), FAR),
            [[0; 4]; 0]
        );
        assert!(!blank.is_like(&seen(&[(5, 5)])) && inverse(&[0.0; 6]).is_none());
    }

    #[test]
    fn texts_stay_texts() {
        let font = b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /FirstChar 65 /LastChar 65 \
                     /Widths [1] /Encoding << /Differences [65 /a] >> /CharProcs << /a 6 0 R >> /Resources << /ExtGState << /H \
                     << /ca 0.5 >> >> >> >>";
        let plain = stream("", b"1 0 0 0 1 1 d1 0 0 1 1 re f");
        let clear = stream("", b"1 0 d0 /H gs 0 0 0 1 k 0 0 1 1 re f");
        let resources = format!("{STATES} /Font << /F 5 0 R >>");
        let cover = "0 1 0 0 k 0 0 99 99 re f";
        let text = "BT /H gs 1 0 0 0 k /F 20 Tf 40 40 Td (A) Tj ET";
        let made = with(&resources, &format!("{cover} {text}"), &[font, &plain]);
        let own = content(&made);
        assert!(own.contains("0.5 0.5 0 0 k") && own.contains("(A) Tj"), "{own}");
        // What is painted as a picture is not painted as a text too.
        let made = with(&resources, &format!("{HALVES} {text}"), &[font, &plain]);
        assert!(!content(&made).contains("Tj"), "{}", content(&made));
        // Cyan on cyan does not show.
        near(at(&made, 0.5, 0.5), [128, 128, 0, 0]);
        // A glyph may be transparent itself.
        let text = "BT 0 0 0 1 k /F 20 Tf 40 40 Td (A) Tj ET";
        let made = with(&resources, &format!("{HALVES} {text}"), &[font, &clear]);
        near(at(&made, 0.25, 0.5), [128, 0, 0, 128]);
    }

    #[test]
    fn hidden_texts_are_still_found() {
        let content = b"BT /H gs (a) Tj 1 Tr (b) Tj 6 Tr (c) Tj 3 Tr (d) ' ET 0 0 9 9 re W n q Q 0 0 m";
        let read = job(STATES, "", &[]);
        let draft = Draft::new(Document::open(&read, &Limits::default()).unwrap());
        let resources = draft.doc.pages()[0].get(b"Resources").and_then(Object::dict).cloned();
        let mut reader = Reader::new(&draft);
        let pieces = pieces(&mut reader, content, &resources.unwrap());
        let [text, clip, save, _, open] = <[_; 5]>::try_from(pieces).ok().unwrap();
        assert_eq!(
            omitted(content, &text),
            b"BT /H gs 3 Tr (a) Tj 0 Tr 1 Tr 3 Tr (b) Tj 1 Tr 6 Tr 7 Tr (c) Tj 6 Tr 3 Tr (d) ' ET"
        );
        assert_eq!((text.clips, clip.clips, save.saves), (1, 2, Some(true)));
        assert_eq!(open.at, (content.len() - 5, content.len()));
    }

    #[test]
    fn forms_in_forms_are_followed() {
        let form = |more: &str, data: &str| {
            stream(
                &format!("/Type /XObject /Subtype /Form /BBox [0 0 99 99] {more}"),
                data.as_bytes(),
            )
        };
        let cover = "0 1 0 0 k 0 0 99 99 re f";
        // What the inner one names, and has not itself, is of the outer one; both name what is not there.
        let ramp = "<< /ShadingType 2 /ColorSpace /DeviceCMYK /Coords [0 0 9 0] /Function << /FunctionType 2 /Domain [0 1] \
                    /N 1 /C0 [0 0 0 1] /C1 [0 0 1 0] >> >>";
        let own = format!(
            "/Resources << /ExtGState << /H << /ca 0.5 >> >> /Shading << /S {ramp} >> /XObject << /I 6 0 R >> >>"
        );
        let outer = form(&own, "/I Do q 9 0 0 9 80 80 cm 0 0 1 1 re W n /S sh Q");
        let inner = form("", "/H gs 1 0 0 0 k 9 9 20 20 re f");
        let made = with("/XObject << /F 5 0 R >>", &format!("{cover} /F Do"), &[&outer, &inner]);
        let text = content(&made);
        assert!(text.contains("0.5 0.5 0 0 k") && text.contains(" sh"), "{text}");
        // One that takes back more than it saved, and one of colours for its pictures, are drawn as they are.
        for data in [
            "/H gs 1 0 0 0 k 40 40 20 20 re f Q",
            "q /H gs 1 0 0 0 k 40 40 20 20 re f",
            "/H gs q 20 0 0 20 40 40 cm BI /W 1 /H 1 /BPC 8 /CS /N ID a EI Q",
        ] {
            let own = "/Resources << /ExtGState << /H << /ca 0.5 >> >> /ColorSpace << /N [/Indexed /DeviceCMYK 0 <000000FF>] \
                       >> >>";
            let own = form(own, data);
            let draft = Draft::new(Document::open(&job("/X 5 0 R", "", &[&own]), &Limits::default()).unwrap());
            let inside = Reader::new(&draft).of(&Spot::object(5));
            assert!(inside.odd && inside.clear, "{data}");
        }
        // Deeper than anyone draws, so what is in there is not known.
        let deep: Vec<Vec<u8>> = (6..34)
            .map(|next| form(&format!("/Resources << /XObject << /F {next} 0 R >> >>"), "/F Do"))
            .collect();
        let deep: Vec<&[u8]> = deep.iter().map(Vec::as_slice).collect();
        let draft = Draft::new(Document::open(&job("/X 5 0 R", "", &deep), &Limits::default()).unwrap());
        let mut reader = Reader::new(&draft);
        assert!(!reader.of(&Spot::object(5)).odd);
        assert!(reader.inside.values().any(|inside| inside.odd) && reader.inside.len() < deep.len());
    }

    #[test]
    fn what_cannot_be_seen_is_refused() {
        let given = older(Colours::Cmyk);
        let fine = Options {
            print: Some(Print {
                flatten_dpi: 100_000.0,
                ..given.print.unwrap()
            }),
            ..given
        };
        let paint = format!("{HALVES} /H gs 0 0 0 1 k 40 40 20 20 re f");
        let why = refused_with(&job(STATES, &paint, &[]), &fine);
        assert_eq!(why, "the transparency of page 1 cannot be taken out");
        // Nor can a file that has lost some of what it holds.
        let lost = stream("/Filter /FlateDecode", b"lost");
        let given = job(&format!("{STATES} /X 5 0 R"), &paint, &[&lost]);
        let mut draft = Draft::new(Document::open(&given, &Limits::default()).unwrap());
        let press = Press::new(&crate::repair::testing::press(), false, None);
        flatten(&mut draft, press.as_ref(), 150.0, &BTreeSet::new(), false);
        assert_eq!(draft.refused, [why]);
    }

    /// What `content` makes of a page that blends in RGB, at a level and in colours.
    #[track_caller]
    fn in_rgb(level: Level, colours: Colours, content: &str, more: &[&[u8]]) -> Made {
        let given = older(colours);
        let given = Options {
            print: Some(Print {
                level,
                ..given.print.unwrap()
            }),
            ..given
        };
        let states = STATES.strip_suffix(">>").unwrap();
        let resources = format!(
            "{states} /O << /BM /Overlay /ca 0.5 >> >> /XObject << /I 5 0 R /F 7 0 R >> >> \
             /Group << /S /Transparency /CS /DeviceRGB"
        );
        let image = stream(
            "/Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceRGB /SMask 6 0 R",
            &[0, 255, 255, 0, 255, 255],
        );
        let mask = stream(
            "/Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray",
            &[128, 0],
        );
        let all: Vec<&[u8]> = [&image[..], &mask].into_iter().chain(more.iter().copied()).collect();
        made_with(&job(&resources, content, &all), &given)
    }

    #[test]
    fn what_blends_in_rgb_does_so_before_it_is_ink() {
        let cover = "0 g 0 0 99 99 re f /H gs 0 1 1 rg";
        // Half a light cyan over black is a dark one, not a grey with some cyan on it.
        let is_dark = |inks: [u8; 4]| {
            let [cyan, magenta, _, black] = inks;
            assert!(cyan > 200 && magenta > 50 && black < 100, "{inks:?}");
        };
        let made = in_rgb(Level::X1a2001, Colours::Cmyk, &format!("{cover} 20 20 40 40 re f"), &[]);
        made.lacks(&["/ca ", "/Transparency"]);
        assert_eq!(images(&made).len(), 0);
        let text = content(&made);
        let chosen = text.lines().rfind(|line| line.contains(" k ")).unwrap();
        let inks: Vec<f64> = chosen
            .split(" k ")
            .next()
            .unwrap()
            .split_whitespace()
            .rev()
            .take(4)
            .map(|n| n.parse().unwrap())
            .collect();
        is_dark([3, 2, 1, 0].map(|at| byte(inks[at])));
        // So is a picture, and what lies on several colours.
        let picture = "0 g 0 0 99 99 re f 40 0 0 40 20 20 cm /I Do";
        let made = in_rgb(Level::X1a2001, Colours::Cmyk, picture, &[]);
        is_dark(images(&made)[0].2[..4].try_into().unwrap());
        let halves = "1 0 0 rg 0 0 50 99 re f 0 g 50 0 49 99 re f /H gs 0 1 1 rg 20 20 60 40 re f";
        let made = in_rgb(Level::X1a2001, Colours::Cmyk, halves, &[]);
        let all = images(&made);
        let mut dots = all.iter().flat_map(|(.., data)| data.as_chunks::<4>().0);
        // Black alone is around it, and red with cyan on it beside it.
        is_dark(*dots.find(|dot| dot[0] > 200).unwrap());
        // Everything in black.
        let made = in_rgb(Level::X1a2001, Colours::Grey, &format!("{cover} 20 20 40 40 re f"), &[]);
        assert!(content(&made).contains(" g "));
    }

    #[test]
    fn transparency_that_may_stay_goes_only_where_it_would_look_otherwise() {
        let over = |under: &str| format!("{under} 0 0 99 99 re f /H gs 0 1 1 rg 20 20 40 40 re f");
        let made = in_rgb(Level::X4, Colours::Cmyk, &over("0 g"), &[]);
        made.did(&[TONE]);
        made.lacks(&["/ca 0.5", "/Transparency"]);
        let made = in_rgb(Level::X4, Colours::Cmyk, &over("1 g"), &[]);
        assert!(!made.changes.contains(TONE));
        made.has(&["/ca 0.5", "/Transparency"]);
        // Nor where there is a group that cannot be taken out.
        let knocks = stream(
            &format!(
                "/Subtype /Form /BBox [0 0 99 99] /Resources << {STATES} >> /Group << /S /Transparency /K true >>"
            ),
            over("0 g").as_bytes(),
        );
        let made = in_rgb(Level::X4, Colours::Cmyk, "/F Do", &[&knocks]);
        assert!(!made.changes.contains(TONE));
    }

    #[test]
    fn what_knocks_out_what_is_under_it_is_refused() {
        let tried = |knocks: &str, paint: &str, inner: &str| {
            let own = format!("/Subtype /Form /BBox [0 0 99 99] /Resources << {STATES} /XObject << /G 6 0 R >> >>");
            let group = format!("/Group << /S /Transparency /K {knocks} >>");
            let outer = stream(&format!("{own} {group}"), paint.as_bytes());
            let inner = stream(&format!("/Subtype /Form /BBox [0 0 99 99] {inner}"), b"0 0 9 9 re f");
            job("/XObject << /F 5 0 R >>", "/F Do", &[&outer, &inner])
        };
        let over = "0 0 9 9 re f /H gs 5 5 9 9 re f";
        let page = job(&format!("{STATES} >> /Group << /S /Transparency /K true"), over, &[]);
        for file in [tried("true", over, ""), tried("true", "/H gs /G Do", ""), page] {
            let why = refused_with(&file, &older(Colours::Cmyk));
            assert!(why.contains("transparent knocks out what is under it"), "{why}");
        }
        // Without the group's word for it, or with nothing under it or nothing transparent, nothing is knocked out.
        let first = "/H gs 5 5 9 9 re f";
        let group = "/Group << /S /Transparency >>";
        for (knocks, paint) in [
            ("false", over),
            ("true", first),
            ("true", "/H gs /G Do"),
            ("true", "0 0 9 9 re f /G Do"),
        ] {
            let made = made_with(&tried(knocks, paint, group), &older(Colours::Cmyk));
            made.lacks(&["/ca "]);
        }
    }

    #[test]
    fn pictures_that_cannot_be_composed_are_left() {
        let of = |more: &str, data: &[u8], mask: &str, blend: &[u8]| {
            let own = stream(&format!("/Subtype /Image {more}"), data);
            let mask = stream(&format!("/Subtype /Image {mask}"), &[128]);
            let draft =
                Draft::new(Document::open(&job("/X [5 0 R 6 0 R]", "", &[&own, &mask]), &Limits::default()).unwrap());
            let painting = Painting {
                at: (0, 0),
                name: b"Do".to_vec(),
                object: (!more.is_empty()).then(|| Spot::object(5)),
                kind: Kind::Image,
                clear: true,
                blends: false,
                state: State {
                    blend: blend.to_vec(),
                    ..State::first()
                },
            };
            composed(&mut Reader::new(&draft), &Dict::default(), &painting, &|inks, share| {
                mixed(blend, share, inks, &[0.0; 4])
            })
            .map(|seen| seen.inks)
        };
        let one = "/Width 1 /Height 1";
        let half = format!("{one} /ColorSpace /DeviceGray");
        let cmyk = format!("{one} /ColorSpace /DeviceCMYK /SMask 6 0 R");
        assert_eq!(of(&cmyk, &[255; 4], &half, b"Normal"), Some(vec![[128; 4]]));
        let two = cmyk.replace("/Width 1", "/Width 2");
        assert_eq!(of(&two, &[255; 8], &half, b"Normal"), Some(vec![[128; 4]; 2]));
        let turned = format!("{cmyk} /Decode [1 0 1 0 0 1 0 1]");
        assert_eq!(of(&turned, &[255; 4], &half, b"Darken"), Some(vec![[0, 0, 128, 128]]));
        for (more, data, mask, blend) in [
            ("", [0; 4].as_slice(), "", b"Normal".as_slice()),
            (&format!("{cmyk} /Mask [0 0 0 0 0 0 0 0]"), &[0; 4], &half, b"Normal"),
            (one, &[0; 4], "", b"Normal"),
            (&format!("{cmyk} /BitsPerComponent 99"), &[0; 4], &half, b"Normal"),
            (&cmyk, &[0; 3], &half, b"Normal"),
            (&cmyk, &[0; 4], "", b"Normal"),
            (&cmyk, &[0; 4], &half, b"Screen"),
            (&format!("{one} /ColorSpace /DeviceRGB"), &[0; 3], "", b"Normal"),
        ] {
            assert_eq!(of(more, data, mask, blend), None, "{more}");
        }
        let grey = include_bytes!("red.jpg");
        assert_eq!(
            of("/ColorSpace /DeviceGray /Filter /DCTDecode", grey, "", b"Normal"),
            None
        );
    }
}
