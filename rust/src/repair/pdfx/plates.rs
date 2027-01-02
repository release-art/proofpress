//! Everything a file prints put on the plates of the press: colours in contents, in images, in shadings and in patterns.
//! Shapes and letters stay what they are.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::super::content::contents;
use super::super::draft::{Draft, Spot, name, reference};
use super::ASKED;
use super::press::{Colour, Grid, Inks, Press, Target, byte};
use super::samples::{self, Bits, Samples, Written, most};
use super::space::{Profiles, Space, category, resource};
use crate::common::function::evaluate;
use crate::content::{self, Item, Op, Problem};
use crate::document::{Dict, Form, Object, Value};
use crate::graphics::components;

/// The kinds of resources a content names.
const KINDS: [&[u8]; 6] = [b"ColorSpace", b"XObject", b"Pattern", b"Shading", b"Font", b"ExtGState"];

const COVERS: &str = "a spot ink that was printed over others now covers what is beneath it";
const COVERS_IMAGE: &str = "an image that was printed over other inks now covers what is beneath it";

/// The names of resources, by their kind.
type Names = BTreeMap<&'static [u8], BTreeSet<Vec<u8>>>;

/// The colour spaces in force, for fills and strokes; `None` for one set outside the content.
#[derive(Clone, Default)]
struct State {
    fill: Option<Rc<Space>>,
    stroke: Option<Rc<Space>>,
    /// Whether each is printed over what is there, and in which mode: by the file, and as it is written now.
    over_fill: bool,
    over_stroke: bool,
    mode: i64,
    now: i64,
    /// How text is painted (`Tr`).
    text: i64,
}

impl State {
    /// The one a page starts with: black.
    fn first() -> Self {
        let grey = Some(Rc::new(Space::Grey));
        Self {
            fill: grey.clone(),
            stroke: grey,
            ..Self::default()
        }
    }
}

pub(crate) struct Plates<'a> {
    pub(crate) draft: &'a mut Draft,
    on: Target<'a>,
    profiles: Profiles,
    /// What was seen to already.
    done: BTreeSet<Spot>,
    /// The data of the pages' contents as it was, for those that several share.
    contents: BTreeMap<u32, Vec<u8>>,
    /// How many contents deep the one being read is.
    depth: usize,
    /// What was changed, and whether for its ink alone.
    count: BTreeMap<(&'static str, bool), usize>,
}

/// What is written of a content.
#[derive(Default)]
pub(crate) struct Made {
    pub(crate) out: Vec<u8>,
    used: Names,
    /// Resources it needs that were not there.
    added: Vec<(&'static [u8], Vec<u8>, u32)>,
}

/// Put all colours on the plates of `press`; the pages that blended in RGB before.
pub(crate) fn convert(draft: &mut Draft, press: &Press) -> BTreeSet<u32> {
    let mut plates = Plates::new(draft, Target::Press(press));
    let pages: Vec<(u32, Dict)> = plates
        .draft
        .doc
        .pages()
        .iter()
        .filter(|p| p.num != 0)
        .map(|page| {
            let resources = page
                .get(b"Resources")
                .and_then(|r| plates.draft.doc.resolve(r))
                .and_then(Object::dict);
            (page.num, resources.cloned().unwrap_or_default())
        })
        .collect();
    let mut rgb = BTreeSet::new();
    for (num, resources) in pages {
        let page = Spot::object(num);
        if plates.blends_in_rgb(&page, &resources) {
            rgb.insert(num);
        }
        plates.page(&page, &resources);
    }
    let into = if press.grey {
        "grey"
    } else {
        "CMYK of the printing condition"
    };
    let count = std::mem::take(&mut plates.count);
    for ((what, heavy), times) in count {
        let done = if heavy {
            format!("{what} with too much ink, now with less, black in the place of some")
        } else {
            format!("{what} in another colour space, now in {into}")
        };
        for _ in 0..times {
            draft.note(ASKED, done.clone());
        }
    }
    rgb
}

/// Make objects of the resources that are written in place, so that they can be told apart.
fn lift(draft: &mut Draft) {
    for kind in KINDS {
        for resource in draft.resources(kind) {
            if !resource.is_object()
                && let Some(value) = draft.at(&resource).map(|o| o.value.clone())
                && matches!(value, Value::Dict(_))
            {
                let num = draft.add(value);
                draft.put(&resource, reference(num));
            }
        }
    }
}

/// Everything `from` leads to, but for the pages; soft masks only when `masks`.
fn reached(draft: &Draft, from: Vec<u32>, masks: bool) -> BTreeSet<u32> {
    fn leads(object: &Object, masks: bool, out: &mut Vec<u32>) {
        match &object.value {
            Value::Reference(num, _) => out.push(*num),
            Value::Array(items) => items.iter().for_each(|item| leads(item, masks, out)),
            Value::Dict(dict) => {
                let on = |key: &[u8]| key != b"Parent" && key != b"P" && (masks || key != b"SMask");
                let entries = dict.entries().iter().filter(|(key, _)| on(key));
                entries.for_each(|(_, value)| leads(value, masks, out));
            }
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    let mut queue = from;
    while let Some(num) = queue.pop() {
        let is_page = |object: &Object| {
            let kind = object.dict().and_then(|d| d.get(b"Type")).and_then(Object::name);
            kind == Some(b"Page") && !out.is_empty()
        };
        if let Some(object) = draft.doc.object(num).filter(|o| !is_page(o))
            && out.insert(num)
        {
            leads(object, masks, &mut queue);
        }
    }
    out
}

/// Give the soft masks that share forms or images with what is printed their own: how light those are in their colours
/// is what such a mask is, so they stay as they are.
fn apart(draft: &mut Draft) {
    let group = |d: Spot| {
        let is_mask = draft.name(&d, b"S") == Some(b"Luminosity");
        draft.get(&d, b"G").filter(|_| is_mask).map(|group| (d, group))
    };
    let masks: Vec<(Spot, Spot)> = draft.dicts().into_iter().filter_map(group).collect();
    if masks.is_empty() {
        return;
    }
    let pages = draft.doc.pages().iter().map(|page| page.num).collect::<Vec<_>>();
    let mut printed = BTreeSet::new();
    for page in pages {
        printed.extend(reached(draft, vec![page], false));
    }
    for (mask, group) in masks {
        let inside = reached(draft, vec![group.num], true);
        let shares = |num: &u32| printed.contains(num) && draft.doc.stream_dict(*num).is_some();
        let is_font = |num: &u32| {
            let dict = draft.doc.stream_dict(*num);
            dict.is_some_and(|d| {
                d.get(b"Subtype")
                    .and_then(Object::name)
                    .is_none_or(|s| s != b"Form" && s != b"Image")
            })
        };
        if !inside.iter().any(|num| shares(num) && !is_font(num)) {
            continue;
        }
        let copies: BTreeMap<u32, u32> = inside.iter().map(|num| (*num, draft.add(Value::Null))).collect();
        for (old, new) in &copies {
            let mut object = draft.doc.object(*old).cloned().unwrap_or(Value::Null.into());
            moved(&mut object, &copies);
            let data = draft.doc.raw_stream(*old).map(<[u8]>::to_vec);
            draft.put(&Spot::object(*new), object.value);
            if let Some(data) = data {
                draft.doc.set_data(*new, data);
            }
        }
        let own = copies.get(&group.num).copied().unwrap_or(group.num);
        draft.set(&mask, b"G", reference(own));
    }
}

/// Lead the references in `object` to the copies.
fn moved(object: &mut Object, copies: &BTreeMap<u32, u32>) {
    match &mut object.value {
        Value::Reference(num, _) => *num = copies.get(num).copied().unwrap_or(*num),
        Value::Array(items) => items.iter_mut().for_each(|item| moved(item, copies)),
        Value::Dict(dict) => {
            for key in dict.entries().iter().map(|(key, _)| key.clone()).collect::<Vec<_>>() {
                dict.get_mut(&key).into_iter().for_each(|value| moved(value, copies));
            }
        }
        _ => {}
    }
}

/// An image of these inks, four a pixel: a grey one when black is all there is, or all that is wanted.
pub(crate) fn inked(width: usize, height: usize, data: Vec<u8>, black: bool) -> Samples {
    let grey = black
        || data
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel.starts_with(&[0, 0, 0]));
    let data = if grey {
        data.iter().skip(3).step_by(4).map(|black| 255 - black).collect()
    } else {
        data
    };
    Samples {
        width,
        height,
        components: if grey { 1 } else { 4 },
        data,
    }
}

/// Where an operator with its operands begins.
pub(super) fn first(op: &Op) -> usize {
    op.operands.first().map_or(op.at.offset, |first| first.start)
}

/// Whether an operator that ends a path fills and strokes it; `None` for any other.
pub(super) fn painted(operator: &[u8]) -> Option<(bool, bool)> {
    match operator {
        b"f" | b"F" | b"f*" => Some((true, false)),
        b"S" | b"s" => Some((false, true)),
        b"B" | b"B*" | b"b" | b"b*" => Some((true, true)),
        b"n" => Some((false, false)),
        _ => None,
    }
}

/// The operator that chooses a colour of one component, of three or of four, for a stroke or a fill.
pub(crate) fn chosen(parts: &[f64], stroke: bool) -> String {
    let word = match (parts.len(), stroke) {
        (1, false) => "g",
        (1, true) => "G",
        (3, false) => "rg",
        (3, true) => "RG",
        (_, false) => "k",
        (_, true) => "K",
    };
    let parts: Vec<String> = parts
        .iter()
        .map(|part| ((part * 1e4).round() / 1e4).to_string())
        .collect();
    format!("{} {word}", parts.join(" "))
}

impl<'a> Plates<'a> {
    pub(crate) fn new(draft: &'a mut Draft, on: Target<'a>) -> Self {
        contents(draft);
        lift(draft);
        apart(draft);
        Self {
            draft,
            on,
            profiles: Profiles::default(),
            done: BTreeSet::new(),
            contents: BTreeMap::new(),
            depth: 0,
            count: BTreeMap::new(),
        }
    }

    /// Say that image `num` is on the plates.
    pub(crate) fn is_done(&mut self, num: u32) {
        self.done.insert(Spot::object(num));
    }

    /// What sets the overprint mode that something painted needs, when that is not in force. Mode 1 spares the plates a
    /// colour has nothing on, and only where it is one in CMYK, or names those it is on. What becomes CMYK now covered all
    /// plates before, and still has to.
    fn mode(&mut self, state: &mut State, fills: bool, strokes: bool, made: &mut Made) -> Option<Vec<u8>> {
        if self.on.is_single() || !self.on.is_press() {
            return None;
        }
        let used = [
            (fills && state.over_fill, &state.fill),
            (strokes && state.over_stroke, &state.stroke),
        ];
        let used = used.into_iter().filter(|(over, _)| *over);
        let spaces: Vec<Rc<Space>> = used.filter_map(|(_, space)| space.clone()).collect();
        if spaces.is_empty() {
            return None;
        }
        let covers = |space: &Rc<Space>| !space.is_plates() && !self.stays(space);
        let wanted = if spaces.iter().any(covers) {
            0
        } else if spaces.iter().any(|space| matches!(**space, Space::Spot { .. })) {
            1
        } else {
            state.mode
        };
        if spaces
            .iter()
            .any(|space| matches!(**space, Space::Spot { .. }) && covers(space))
        {
            self.draft.note(ASKED, COVERS);
        }
        if wanted == state.now {
            return None;
        }
        state.now = wanted;
        let named = format!("PlateMode{wanted}");
        let entries = vec![(b"OPM".to_vec(), Value::Integer(wanted).into())];
        let num = self.draft.add(Value::Dict(Dict::from_entries(entries)));
        let out = format!("/{named} gs ").into_bytes();
        made.added.push((b"ExtGState", named.into_bytes(), num));
        Some(out)
    }

    /// What `gs` says of overprinting.
    fn sets(&self, state: &mut State, resources: &Dict, named: Option<&Object>) {
        let all = category(&self.draft.doc, resources, b"ExtGState");
        let own = all.zip(named.and_then(Object::name));
        let own = own.and_then(|(all, name)| all.get(name));
        let Some(own) = own.and_then(|own| self.draft.doc.resolve(own)).and_then(Object::dict) else {
            return;
        };
        let get = |key: &[u8]| own.get(key).and_then(|value| self.draft.doc.resolve(value));
        let is_on = |value: &Object| value.value == Value::Bool(true);
        if let Some(on) = get(b"OP").map(is_on) {
            (state.over_stroke, state.over_fill) = (on, on);
        }
        state.over_fill = get(b"op").map_or(state.over_fill, is_on);
        if let Some(mode) = get(b"OPM").and_then(Object::integer) {
            (state.mode, state.now) = (mode, mode);
        }
    }

    fn counts(&mut self, what: &'static str, space: &Space) {
        let heavy = matches!(space, Space::Inks) && !self.on.is_single();
        *self.count.entry((what, heavy)).or_default() += 1;
    }

    /// Whether `colours` are inks of the press already, and no more than it takes.
    fn fits(&self, space: &Space, colours: &[Colour]) -> bool {
        let fits = |colour: &Colour| matches!(colour, Colour::Inks(inks) if self.on.holds(*inks));
        matches!(space, Space::Inks) && colours.iter().all(fits)
    }

    fn space(&mut self, resources: &Dict, space: &Object) -> Option<Rc<Space>> {
        self.profiles.read(&self.draft.doc, resources, space).map(Rc::new)
    }

    /// Whether colours in `space` are on the plates as they are.
    fn stays(&self, space: &Space) -> bool {
        match space {
            Space::Grey => self.on.is_press(),
            Space::Inks => self.on.takes_inks(),
            Space::Pattern(base) => base.as_ref().is_none_or(|base| self.stays(base)),
            other => other.is_none(),
        }
    }

    fn blends_in_rgb(&mut self, page: &Spot, resources: &Dict) -> bool {
        let group = self.draft.get(page, b"Group");
        let own = group.and_then(|group| self.draft.get(&group, b"CS"));
        let own = own.and_then(|own| self.draft.at(&own).cloned());
        own.and_then(|own| self.space(resources, &own))
            .is_some_and(|space| space.is_rgb())
    }

    /// What `holder` is made of blends on the plates too.
    fn blends(&mut self, holder: &Spot) {
        let group = self.draft.get(holder, b"Group");
        if let Some(mut group) = group.and_then(|group| self.draft.dict(&group).cloned())
            && group.get(b"CS").is_some()
        {
            group.set(b"CS", name(self.on.device(false)).into());
            self.draft.set(holder, b"Group", Value::Dict(group));
        }
    }

    fn page(&mut self, page: &Spot, resources: &Dict) {
        self.blends(page);
        let Some(content) = self.draft.one_or_more(self.draft.get(page, b"Contents")).pop() else {
            return;
        };
        let first = !self.contents.contains_key(&content.num);
        if first {
            let data = self.draft.data(content.num, false).unwrap_or_default();
            self.contents.insert(content.num, data);
        }
        let data = self.contents.get(&content.num).cloned().unwrap_or_default();
        let made = self.whole(&data, resources);
        if first {
            self.draft.set_plain(content.num, &made.out);
        } else {
            let own = self.draft.add_stream(Vec::new(), &made.out);
            self.draft.set(page, b"Contents", reference(own));
        }
        self.own_resources(page, resources, made);
    }

    /// Give `holder` its own resources: of those there are what its content names, and what is new.
    pub(crate) fn own_resources(&mut self, holder: &Spot, resources: &Dict, made: Made) {
        let mut own = resources.clone();
        for kind in KINDS {
            let Some(mut all) = category(&self.draft.doc, resources, kind).cloned() else {
                continue;
            };
            let used = made.used.get(kind);
            all.retain(|(key, _)| used.is_some_and(|used| used.contains(key)));
            if all.entries().is_empty() {
                own.retain(|(key, _)| key != kind);
            } else {
                own.set(kind, Value::Dict(all).into());
            }
        }
        for (kind, named, num) in made.added {
            let mut all = category(&self.draft.doc, &own, kind).cloned().unwrap_or_default();
            all.set(&named, reference(num).into());
            own.set(kind, Value::Dict(all).into());
        }
        self.draft.set(holder, b"Resources", Value::Dict(own));
    }

    /// The content of a form, drawn with `state`, or of a pattern's cell, which starts with nothing set.
    fn form(&mut self, form: &Spot, resources: &Dict, state: Option<State>) {
        if !self.done.insert(form.clone()) {
            return;
        }
        self.blends(form);
        let own = self
            .draft
            .get(form, b"Resources")
            .and_then(|own| self.draft.dict(&own).cloned());
        let resources = own.as_ref().unwrap_or(resources);
        let Some(data) = self.draft.data(form.num, false) else {
            return;
        };
        let made = match state {
            Some(state) => self.content(&data, resources, state),
            None => self.whole(&data, resources),
        };
        self.draft.set_plain(form.num, &made.out);
        self.own_resources(form, resources, made);
    }

    /// The glyphs of a font that are contents.
    fn font(&mut self, font: &Spot, resources: &Dict, state: &State) {
        if self.draft.name(font, b"Subtype") != Some(b"Type3") || !self.done.insert(font.clone()) {
            return;
        }
        let own = self
            .draft
            .get(font, b"Resources")
            .and_then(|own| self.draft.dict(&own).cloned());
        let resources = own.as_ref().unwrap_or(resources);
        let glyphs = self
            .draft
            .get(font, b"CharProcs")
            .map_or_default(|all| self.draft.values(&all));
        let mut all = Made::default();
        for glyph in glyphs.into_iter().collect::<BTreeSet<_>>() {
            let Some(data) = self.draft.data(glyph.num, false) else {
                continue;
            };
            let mut made = self.content(&data, resources, state.clone());
            self.draft.set_plain(glyph.num, &made.out);
            for (kind, names) in made.used {
                all.used.entry(kind).or_default().extend(names);
            }
            all.added.append(&mut made.added);
        }
        self.own_resources(font, resources, all);
    }

    fn pattern(&mut self, pattern: &Spot, resources: &Dict) {
        if let Some(shading) = self.draft.get(pattern, b"Shading") {
            self.shading(&shading, resources);
        } else {
            self.form(pattern, resources, None);
        }
    }

    /// A content that starts with nothing set, which is with black.
    pub(crate) fn whole(&mut self, data: &[u8], resources: &Dict) -> Made {
        let mut made = self.content(data, resources, State::first());
        if matches!(self.on, Target::Colours) {
            made.out.splice(..0, *b"1 1 1 rg 1 1 1 RG ");
        }
        made
    }

    /// The operator that chooses `inks`.
    fn chosen(&self, inks: &Inks, stroke: bool) -> String {
        chosen(&self.on.parts(inks, false), stroke)
    }

    /// The operator that chooses the colour `parts` in `space`, for a stroke or a fill.
    fn choice(&mut self, space: &Space, parts: &[f64], stroke: bool) -> Option<Vec<u8>> {
        let Some(colour) = space.colour(&self.draft.doc, parts) else {
            self.draft.refuse("a page is painted in a colour that cannot be told");
            return None;
        };
        if !self.fits(space, &[colour]) {
            self.counts("a colour of text, lines or areas", space);
        }
        Some(self.chosen(&self.on.inks(&colour, true), stroke).into_bytes())
    }

    fn content(&mut self, data: &[u8], resources: &Dict, mut state: State) -> Made {
        let limits = *self.draft.doc.limits();
        if self.depth > limits.nesting {
            self.draft.refuse("forms are drawn in forms too many times to follow");
            return Made::default();
        }
        self.depth += 1;
        let count = |name: &[u8]| {
            let space = category(&self.draft.doc, resources, b"ColorSpace").and_then(|all| all.get(name));
            space.and_then(|space| components(&self.draft.doc, space))
        };
        let read = content::read(&[data], &limits, &count);
        let whole = |(_, problem): &(content::At, Problem)| {
            matches!(problem, Problem::UnknownOperator(_) | Problem::Compatibility)
        };
        if !read.problems.iter().all(whole) {
            self.draft
                .refuse("a page has content that cannot be read to its end, and its colours cannot be told");
        }
        let mut made = Made::default();
        let mut saved: Vec<State> = Vec::new();
        let mut done = 0;
        // Whether the glyph whose content this is has the colour of its text.
        let mut stencil = false;
        // Whether a path is being built, in which nothing may be set.
        let mut building = false;
        for (at, item) in read.items.iter().enumerate() {
            if let Some((start, fills, strokes)) = self.paints(
                item,
                read.items.get(at..).unwrap_or_default(),
                &mut building,
                &state,
                resources,
            ) && let Some(mode) = self.mode(&mut state, fills, strokes, &mut made)
            {
                made.out.extend(data.get(done..start).unwrap_or_default());
                made.out.extend(mode);
                done = start;
            }
            let (start, end, instead) = match item {
                Item::Image(image) => {
                    let end = image.data.offset + image.len;
                    let samples = data.get(image.data.offset..end).unwrap_or_default();
                    let ei = data.get(end..).unwrap_or_default().windows(2).position(|w| w == b"EI");
                    let instead = self.inline(&image.dict, samples, resources, state.over_fill, &mut made);
                    (image.at.offset, end + ei.unwrap_or(0) + 2, instead)
                }
                Item::Op(op) => {
                    let start = first(op);
                    match op.name.as_slice() {
                        b"gs" => self.sets(&mut state, resources, op.operands.last()),
                        b"Tr" => state.text = op.operands.last().and_then(Object::integer).unwrap_or(0),
                        b"q" => saved.push(state.clone()),
                        b"Q" => state = saved.pop().unwrap_or(state),
                        b"d1" => stencil = true,
                        _ => {}
                    }
                    let instead = if stencil {
                        None
                    } else {
                        self.colour(op, resources, &mut state, &mut made)
                    };
                    self.names(op, resources, &state, &mut made);
                    (start, op.at.offset + op.name.len(), instead)
                }
            };
            if let Some(instead) = instead {
                made.out.extend(data.get(done..start).unwrap_or_default());
                made.out.extend(instead);
                done = end;
            }
        }
        made.out.extend(data.get(done..).unwrap_or_default());
        self.depth -= 1;
        made
    }

    /// Where what an item starts to paint begins, `rest` being that and all after it, and whether it fills and strokes.
    fn paints(
        &self,
        item: &Item,
        rest: &[Item],
        building: &mut bool,
        state: &State,
        resources: &Dict,
    ) -> Option<(usize, bool, bool)> {
        let op = match item {
            Item::Op(op) => op,
            Item::Image(image) => return Some((image.at.offset, true, false)),
        };
        let start = first(op);
        match op.name.as_slice() {
            b"m" | b"re" if !*building => {
                *building = true;
                let ends = rest.iter().find_map(|item| match item {
                    Item::Op(op) => painted(&op.name),
                    Item::Image(_) => None,
                });
                ends.map(|(fills, strokes)| (start, fills, strokes))
            }
            b"Tj" | b"TJ" | b"'" | b"\"" => Some((
                start,
                matches!(state.text, 0 | 2 | 4 | 6),
                matches!(state.text, 1 | 2 | 5 | 6),
            )),
            b"Do" => resource(&self.draft.doc, resources, b"XObject", op)
                .filter(|own| self.draft.has(own, b"ImageMask"))
                .map(|_| (start, true, false)),
            other => {
                *building &= painted(other).is_none();
                None
            }
        }
    }

    /// See to a resource that an operator names.
    fn names(&mut self, op: &Op, resources: &Dict, state: &State, made: &mut Made) {
        let kind: &'static [u8] = match op.name.as_slice() {
            b"Do" => b"XObject",
            b"sh" => b"Shading",
            b"Tf" => b"Font",
            b"gs" => b"ExtGState",
            b"scn" | b"SCN" => b"Pattern",
            _ => return,
        };
        let named = op.operands.iter().rev().find_map(Object::name);
        let Some(named) = named else { return };
        made.used.entry(kind).or_default().insert(named.to_vec());
        let Some(spot) = resource(&self.draft.doc, resources, kind, op) else {
            return;
        };
        match kind {
            b"XObject" if self.draft.name(&spot, b"Subtype") == Some(b"Image") => {
                self.image(spot.num, resources, state.over_fill);
            }
            b"XObject" => self.form(&spot, resources, Some(state.clone())),
            b"Shading" => self.shading(&spot, resources),
            b"Font" => self.font(&spot, resources, state),
            b"Pattern" => self.pattern(&spot, resources),
            _ => {}
        }
    }

    /// What to write in the place of an operator that sets a colour.
    fn colour(&mut self, op: &Op, resources: &Dict, state: &mut State, made: &mut Made) -> Option<Vec<u8>> {
        let word = op.name.as_slice();
        let stroke = word.first().is_some_and(u8::is_ascii_uppercase);
        let device: Option<&[u8]> = match word {
            b"g" | b"G" => Some(b"DeviceGray"),
            b"rg" | b"RG" => Some(b"DeviceRGB"),
            b"k" | b"K" => Some(b"DeviceCMYK"),
            b"cs" | b"CS" => op.operands.last().and_then(Object::name),
            b"sc" | b"SC" | b"scn" | b"SCN" => None,
            _ => return None,
        };
        let sets = matches!(word, b"cs" | b"CS");
        if let Some(named) = device {
            let space = self.space(resources, &Object::from(name(named)));
            *if stroke { &mut state.stroke } else { &mut state.fill } = space;
        }
        let space = if stroke {
            state.stroke.clone()
        } else {
            state.fill.clone()
        };
        let Some(space) = space else {
            self.draft
                .refuse("a form or a page is painted in a colour space that cannot be told");
            return None;
        };
        if self.stays(&space) {
            if let Some(named) = device.filter(|_| sets) {
                made.used.entry(b"ColorSpace").or_default().insert(named.to_vec());
            }
            return None;
        }
        if let Space::Pattern(Some(base)) = &*space {
            return self.uncoloured(op, base, sets, stroke, made);
        }
        let parts = if sets {
            space.initial()
        } else {
            op.operands.iter().filter_map(Object::number).collect()
        };
        self.choice(&space, &parts, stroke)
    }

    /// A pattern without colours of its own, and the one it is painted in.
    fn uncoloured(&mut self, op: &Op, base: &Rc<Space>, sets: bool, stroke: bool, made: &mut Made) -> Option<Vec<u8>> {
        const NAME: &[u8] = b"PlatePattern";
        if sets {
            let num = self.draft.add(Value::Array(vec![
                name(b"Pattern").into(),
                name(self.on.device(false)).into(),
            ]));
            made.added.push((b"ColorSpace", NAME.to_vec(), num));
            let word: &[u8] = if stroke { b" CS" } else { b" cs" };
            return Some([b"/", NAME, word].concat());
        }
        let parts: Vec<f64> = op.operands.iter().filter_map(Object::number).collect();
        let mut chosen = self.choice(base, &parts, stroke)?;
        // The colour alone, without its operator.
        chosen.truncate(chosen.iter().rposition(|b| *b == b' ').unwrap_or(0));
        let pattern = op.operands.last().and_then(Object::name).unwrap_or_default();
        let word: &[u8] = if stroke { b" SCN" } else { b" scn" };
        Some([&chosen, b" ".as_slice(), &crate::writer::name(pattern), word].concat())
    }

    /// An inline image in colours that go to the plates, as an image of the resources.
    fn inline(&mut self, dict: &Dict, data: &[u8], resources: &Dict, over: bool, made: &mut Made) -> Option<Vec<u8>> {
        let named = dict.get(b"ColorSpace")?;
        let full = |space: &Object| match space.name() {
            Some(b"G") => name(b"DeviceGray").into(),
            Some(b"RGB") => name(b"DeviceRGB").into(),
            Some(b"CMYK") => name(b"DeviceCMYK").into(),
            Some(b"I") => name(b"Indexed").into(),
            _ => space.clone(),
        };
        let whole: Object = match named.array() {
            Some(items) => Value::Array(items.iter().map(full).collect()).into(),
            None => full(named),
        };
        let space = self.space(resources, &whole);
        if space.is_some_and(|space| self.stays(&space)) {
            if let Some(named) = named.name() {
                made.used.entry(b"ColorSpace").or_default().insert(named.to_vec());
            }
            return None;
        }
        let mut dict = dict.clone();
        dict.retain(|(key, _)| key != b"Length" && key != b"L");
        let long = |filter: &Object| match filter.name() {
            Some(b"AHx") => name(b"ASCIIHexDecode"),
            Some(b"A85") => name(b"ASCII85Decode"),
            Some(b"LZW") => name(b"LZWDecode"),
            Some(b"Fl") => name(b"FlateDecode"),
            Some(b"RL") => name(b"RunLengthDecode"),
            Some(b"CCF") => name(b"CCITTFaxDecode"),
            Some(b"DCT") => name(b"DCTDecode"),
            _ => filter.value.clone(),
        };
        let filter = dict.get(b"Filter").map(|filter| match filter.array() {
            Some(all) => Value::Array(all.iter().map(|one| long(one).into()).collect()),
            None => long(filter),
        });
        if let Some(filter) = filter {
            dict.set(b"Filter", filter.into());
        }
        dict.set(b"ColorSpace", whole);
        dict.set(b"Type", name(b"XObject").into());
        dict.set(b"Subtype", name(b"Image").into());
        let num = self.draft.add(Value::Dict(dict));
        self.draft.doc.set_data(num, data.to_vec());
        self.image(num, resources, over);
        let named = format!("Plate{num}");
        let out = format!("/{named} Do").into_bytes();
        made.added.push((b"XObject", named.into_bytes(), num));
        Some(out)
    }

    // ---- Images ----

    /// `over` is whether it is printed over what is there.
    fn image(&mut self, num: u32, resources: &Dict, over: bool) {
        let image = Spot::object(num);
        let is_mask = self
            .draft
            .get(&image, b"ImageMask")
            .is_some_and(|m| self.draft.is_true(&m));
        if is_mask || !self.done.insert(image.clone()) {
            return;
        }
        match self.plated(&image, resources) {
            Ok(None) => {}
            Ok(Some(space)) => {
                self.counts("an image", &space);
                // An image has something on every plate it is on, whatever the overprint mode (ISO 32000-2, 8.6.7).
                if over && !self.on.is_single() && !matches!(*space, Space::Inks) {
                    self.draft.note(ASKED, COVERS_IMAGE);
                }
            }
            Err(why) => self.draft.refuse(format!(
                "the colours of an image (object {num}) cannot be changed: {why}"
            )),
        }
    }

    /// Put `image` on the plates; the colour space it had when it was not.
    fn plated(&mut self, image: &Spot, resources: &Dict) -> Result<Option<Rc<Space>>, &'static str> {
        const UNKNOWN: &str = "its colour space cannot be told";
        let format = samples::format(self.draft, image);
        let is_jpx = format == b"JPXDecode";
        let named = self
            .draft
            .get(image, b"ColorSpace")
            .and_then(|s| self.draft.at(&s).cloned());
        let (space, own) = match named {
            Some(named) => (self.space(resources, &named), None),
            None if is_jpx => {
                let samples = samples::read(self.draft, image.num, 0, 8)?;
                let device: &[u8] = match samples.components {
                    1 | 2 => b"DeviceGray",
                    3 => b"DeviceRGB",
                    _ => b"DeviceCMYK",
                };
                (self.space(resources, &Object::from(name(device))), Some(samples))
            }
            None => (None, None),
        };
        let space = space.ok_or(UNKNOWN)?;
        if self.stays(&space) {
            return Ok(None);
        }
        let matte = self.matte(image);
        let bits = self
            .draft
            .integer(image, b"BitsPerComponent")
            .unwrap_or(if is_jpx || format.starts_with(b"DCT") { 8 } else { 1 });
        let bits = u32::try_from(bits)
            .ok()
            .filter(|bits| (1..=16).contains(bits))
            .ok_or("it has no depth")?;
        let count = space.components();
        let decode = self.draft.get(image, b"Decode").map(|d| self.draft.numbers(&d));
        let decode = decode.filter(|d| d.len() == 2 * count);
        let ranges = decode.map_or_else(
            || space.ranges(bits),
            |d| d.as_chunks().0.iter().map(|[low, high]| (*low, *high)).collect(),
        );
        if count == 1 && bits <= 8 && !is_jpx && matte.is_none() {
            self.table(image, &space, bits, &ranges)?;
            return Ok(Some(space));
        }
        let mut samples = match own {
            Some(samples) => samples,
            None => samples::read(self.draft, image.num, count, bits)?,
        };
        if samples.components != count {
            return Err("it has not as many colours as its colour space");
        }
        if matches!(*space, Space::Inks) && self.on.is_press() {
            let mut pixels = samples.data.chunks_exact(count);
            if pixels.all(|pixel| self.kept(&space, &ranges, pixel).is_some()) {
                return Ok(None);
            }
        }
        self.cut_out(image, &samples, bits);
        if let Some((mask, matte)) = matte {
            self.unblended(image, &mask, &matte, &ranges, &mut samples)?;
        }
        let plated = self.samples(&space, &ranges, &samples).ok_or(UNKNOWN)?;
        samples::store(self.draft, image.num, &plated);
        Ok(Some(space))
    }

    /// The soft mask of an image whose colours are blended with one already, and that colour.
    fn matte(&self, image: &Spot) -> Option<(Spot, Vec<f64>)> {
        let mask = self.draft.get(image, b"SMask")?;
        let matte = self.draft.numbers(&self.draft.get(&mask, b"Matte")?);
        Some((mask, matte))
    }

    /// Undo that blending (ISO 32000-2, 11.6.5.2), as it is no more the same in other colours.
    fn unblended(
        &mut self,
        image: &Spot,
        mask: &Spot,
        matte: &[f64],
        ranges: &[(f64, f64)],
        samples: &mut Samples,
    ) -> Result<(), &'static str> {
        const ODD: &str = "it is blended with a colour, and its soft mask is of another size";
        let bits = self
            .draft
            .integer(mask, b"BitsPerComponent")
            .and_then(|bits| u32::try_from(bits).ok());
        let shares = samples::read(self.draft, mask.num, 1, bits.unwrap_or(8))?;
        if (shares.width, shares.height, shares.components) != (samples.width, samples.height, 1) {
            return Err(ODD);
        }
        let matte: Vec<f64> = matte
            .iter()
            .zip(ranges)
            .map(|(part, (low, high))| (part - low) / (high - low) * 255.0)
            .collect();
        for (pixel, share) in samples.data.chunks_exact_mut(samples.components).zip(&shares.data) {
            for (part, matte) in pixel.iter_mut().zip(&matte) {
                if *share > 0 {
                    let own = matte + (f64::from(*part) - matte) * 255.0 / f64::from(*share);
                    *part = byte(own / 255.0);
                }
            }
        }
        // Another image may have the same mask.
        let mut dict = self.draft.dict(mask).cloned().unwrap_or_default();
        dict.retain(|(key, _)| key != b"Matte");
        let data = self.draft.doc.raw_stream(mask.num).unwrap_or_default().to_vec();
        let own = self.draft.add(Value::Dict(dict));
        self.draft.doc.set_data(own, data);
        self.draft.set(image, b"SMask", reference(own));
        Ok(())
    }

    /// An image of one component: its samples stay, and a table says what each is.
    fn table(&mut self, image: &Spot, space: &Space, bits: u32, ranges: &[(f64, f64)]) -> Result<(), &'static str> {
        let (low, high) = ranges.first().copied().unwrap_or_default();
        let steps = most(bits);
        #[expect(clippy::cast_precision_loss, reason = "at most 255")]
        let part = |step: u64| low + (high - low) * step as f64 / steps as f64;
        let colours = (0..=steps).map(|step| space.colour(&self.draft.doc, &[part(step)]));
        let colours: Vec<Colour> = colours.collect::<Option<_>>().ok_or("its colours cannot be told")?;
        let (inks, grey) = self.together(&colours);
        let mut bytes: Vec<u8> = Vec::new();
        for inks in &inks {
            bytes.extend(self.on.parts(inks, grey).into_iter().map(byte));
        }
        let base = self.on.device(grey);
        let even = |(step, byte): (u64, &u8)| u64::from(*byte) * steps == step * 255;
        let table = if grey && (0..).zip(&bytes).all(even) {
            name(base)
        } else {
            let steps = i64::try_from(steps).unwrap_or_default();
            Value::Array(vec![
                name(b"Indexed").into(),
                name(base).into(),
                Value::Integer(steps).into(),
                Value::String(bytes, Form::Literal).into(),
            ])
        };
        self.draft.set(image, b"ColorSpace", table);
        self.draft.remove(image, b"Decode");
        Ok(())
    }

    /// The inks of colours that are seen together, and whether they are black alone, which is all of them or none.
    fn together(&self, colours: &[Colour]) -> (Vec<Inks>, bool) {
        let grey = colours.iter().all(|colour| self.on.is_grey(colour));
        (colours.iter().map(|colour| self.on.inks(colour, grey)).collect(), grey)
    }

    /// The samples of an image of several components on the plates.
    fn samples(&self, space: &Space, ranges: &[(f64, f64)], given: &Samples) -> Option<Samples> {
        let count = given.components;
        let doc = &self.draft.doc;
        let colour = |parts: &[f64]| {
            let parts = parts
                .iter()
                .zip(ranges)
                .map(|(part, (low, high))| low + part * (high - low));
            space.colour(doc, &parts.collect::<Vec<f64>>())
        };
        let pixels = given.data.chunks_exact(count);
        // Even greys, which a photograph stored as JPEG has only nearly.
        let is_even = |pixel: &[u8]| {
            pixel
                .iter()
                .max()
                .zip(pixel.iter().min())
                .is_some_and(|(most, least)| most - least <= 2)
        };
        let even =
            space.is_rgb() && ranges.windows(2).all(|two| two.first() == two.last()) && pixels.clone().all(is_even);
        let mut data = Vec::with_capacity(given.width.saturating_mul(given.height).saturating_mul(4));
        if count == 1 || even {
            // As many colours as a sample has values.
            let colours = (0..=255_u8).map(|step| colour(&vec![f64::from(step) / 255.0; count]));
            let (inks, _) = self.together(&colours.collect::<Option<Vec<_>>>()?);
            for pixel in pixels {
                let middle = pixel.get(count / 2).copied().unwrap_or_default();
                data.extend(inks.get(usize::from(middle)).copied().unwrap_or_default().map(byte));
            }
        } else {
            let inks = |parts: &[f64]| Some(self.on.inks(&colour(parts)?, false));
            let mut known: BTreeMap<&[u8], [u8; 4]> = BTreeMap::new();
            let grid = if matches!(count, 3 | 4) {
                Some(Grid::new(count, inks)?)
            } else {
                None
            };
            for pixel in pixels {
                let own = match (&grid, known.get(pixel)) {
                    (_, Some(own)) => *own,
                    (Some(grid), _) => self.kept(space, ranges, pixel).unwrap_or_else(|| grid.at(pixel)),
                    (None, None) => {
                        let parts: Vec<f64> = pixel.iter().map(|part| f64::from(*part) / 255.0).collect();
                        let own = inks(&parts)?.map(byte);
                        known.insert(pixel, own);
                        own
                    }
                };
                data.extend(own);
            }
        }
        if self.on.is_light() {
            let light = data
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|[red, green, blue, _]| [red, green, blue].map(|ink| 255 - ink));
            return Some(Samples {
                width: given.width,
                height: given.height,
                components: 3,
                data: light.collect(),
            });
        }
        Some(inked(given.width, given.height, data, self.on.is_single()))
    }

    /// A pixel that is CMYK of the press already and within its limit.
    fn kept(&self, space: &Space, ranges: &[(f64, f64)], pixel: &[u8]) -> Option<[u8; 4]> {
        if !matches!(space, Space::Inks) {
            return None;
        }
        let parts = pixel
            .iter()
            .zip(ranges)
            .map(|(part, (low, high))| low + f64::from(*part) / 255.0 * (high - low));
        let inks = Inks::try_from(parts.collect::<Vec<f64>>()).unwrap_or_default();
        (self.on.holds(inks) || matches!(self.on, Target::Colours | Target::Black)).then(|| inks.map(byte))
    }

    /// Colours that are left out of an image are given by its samples as they were, so they become a mask.
    fn cut_out(&mut self, image: &Spot, samples: &Samples, bits: u32) {
        let mask = self
            .draft
            .get(image, b"Mask")
            .map_or_default(|mask| self.draft.numbers(&mask));
        if mask.len() != 2 * samples.components {
            return;
        }
        #[expect(clippy::cast_precision_loss, reason = "at most 65535")]
        let scale = 255.0 / most(bits) as f64;
        let left_out = |pixel: &[u8]| {
            let mut parts = pixel.iter().zip(mask.as_chunks().0);
            parts.all(|(part, [low, high])| {
                let part = f64::from(*part);
                (low * scale).floor() <= part && part <= (high * scale).ceil()
            })
        };
        let mut out = Written::default();
        let row = samples.width.saturating_mul(samples.components).max(1);
        for row in samples.data.chunks_exact(row) {
            for pixel in row.chunks_exact(samples.components) {
                out.put(u64::from(left_out(pixel)), 1);
            }
            out.align();
        }
        let whole = |n: usize| Value::Integer(i64::try_from(n).unwrap_or_default());
        let dict = vec![
            (b"Type".as_slice(), name(b"XObject")),
            (b"Subtype", name(b"Image")),
            (b"ImageMask", Value::Bool(true)),
            (b"BitsPerComponent", Value::Integer(1)),
            (b"Width", whole(samples.width)),
            (b"Height", whole(samples.height)),
        ];
        let made = self.draft.add_stream(dict, &out.data);
        self.draft.set(image, b"Mask", reference(made));
    }

    // ---- Shadings ----

    fn shading(&mut self, shading: &Spot, resources: &Dict) {
        if !self.done.insert(shading.clone()) {
            return;
        }
        match self.shaded(shading, resources) {
            Some(None) => {}
            Some(Some(space)) => self.counts("a shading", &space),
            None => self.draft.refuse(format!(
                "the colours of a shading (object {}) cannot be changed",
                shading.num
            )),
        }
    }

    /// Put a shading on the plates; the colour space it had when it was not. `None` when that cannot be.
    #[expect(clippy::option_option, reason = "whether it can be, and whether it was not")]
    fn shaded(&mut self, shading: &Spot, resources: &Dict) -> Option<Option<Rc<Space>>> {
        let named = self
            .draft
            .get(shading, b"ColorSpace")
            .and_then(|s| self.draft.at(&s).cloned());
        let space = named.and_then(|named| self.space(resources, &named))?;
        if self.stays(&space) {
            return Some(None);
        }
        let numbers = |plates: &Self, key: &[u8]| plates.draft.get(shading, key).map(|n| plates.draft.numbers(&n));
        let kind = self.draft.integer(shading, b"ShadingType")?;
        let background = numbers(self, b"Background");
        let function = self.draft.get(shading, b"Function");
        let mut colours: Vec<Colour> = Vec::new();
        let decode = numbers(self, b"Decode").unwrap_or_default();
        let mut mesh = None;
        let mut domain = Vec::new();
        // How many samples a function gets each way: enough for what jumps to look as if it still did.
        let side: u32 = if kind == 1 { 65 } else { 1025 };
        if let Some(function) = &function {
            let functions = self.draft.one_or_more(Some(function.clone()));
            // By reference, which is what leads to a stream's data.
            let refers = |f: &Spot| {
                if f.is_object() {
                    Some(reference(f.num).into())
                } else {
                    self.draft.at(f).cloned()
                }
            };
            let functions: Vec<Object> = functions.iter().filter_map(refers).collect();
            domain = match kind {
                1 => numbers(self, b"Domain").unwrap_or(vec![0.0, 1.0, 0.0, 1.0]),
                2 | 3 => numbers(self, b"Domain").unwrap_or(vec![0.0, 1.0]),
                _ => decode.get(4..6)?.to_vec(),
            };
            let across = |at: u32, low: f64, high: f64| low + (high - low) * f64::from(at) / f64::from(side - 1);
            let points: Vec<Vec<f64>> = match domain.as_slice() {
                [low, high] => (0..side).map(|at| vec![across(at, *low, *high)]).collect(),
                [x0, x1, y0, y1] => (0..side)
                    .flat_map(|y| (0..side).map(move |x| (x, y)))
                    .map(|(x, y)| vec![across(x, *x0, *x1), across(y, *y0, *y1)])
                    .collect(),
                _ => return None,
            };
            for point in points {
                let mut parts = Vec::new();
                for function in &functions {
                    parts.extend(evaluate(&self.draft.doc, function, &point)?);
                }
                colours.push(space.colour(&self.draft.doc, &parts)?);
            }
        } else {
            let read = Mesh::read(self.draft, shading, kind, &decode, space.components())?;
            for parts in &read.colours {
                colours.push(space.colour(&self.draft.doc, parts)?);
            }
            mesh = Some(read);
        }
        let is_there = background.is_some();
        if let Some(parts) = background {
            colours.push(space.colour(&self.draft.doc, &parts)?);
        }
        if self.fits(&space, &colours) {
            return Some(None);
        }
        let (mut inks, grey) = self.together(&colours);
        let parts = |inks: &Inks| self.on.parts(inks, grey);
        let list = |numbers: Vec<f64>| Value::Array(numbers.into_iter().map(|n| Value::Real(n).into()).collect());
        if is_there && let Some(inks) = inks.pop() {
            let background = list(parts(&inks));
            self.draft.set(shading, b"Background", background);
        }
        let count = parts(&[0.0; 4]).len();
        if let Some(mesh) = mesh {
            let colours: Vec<Vec<f64>> = inks.iter().map(parts).collect();
            let (data, depth) = mesh.written(&colours);
            self.draft.set_plain(shading.num, &data);
            self.draft.set(shading, b"BitsPerComponent", Value::Integer(depth));
            let ranges = decode.iter().take(4).copied().chain([0.0, 1.0].repeat(count));
            self.draft.set(shading, b"Decode", list(ranges.collect()));
        } else {
            let samples: Vec<u8> = inks.iter().flat_map(&parts).map(byte).collect();
            let sides = vec![Value::Integer(side.into()).into(); domain.len() / 2];
            let dict = vec![
                (b"FunctionType".as_slice(), Value::Integer(0)),
                (b"Domain", list(domain)),
                (b"Range", list([0.0, 1.0].repeat(count))),
                (b"Size", Value::Array(sides)),
                (b"BitsPerSample", Value::Integer(8)),
            ];
            let made = self.draft.add_stream(dict, &samples);
            self.draft.set(shading, b"Function", reference(made));
        }
        self.draft.set(shading, b"ColorSpace", name(self.on.device(grey)));
        Some(Some(space))
    }
}

/// The points of a shading that has its colours at them: triangles, or patches with curved sides.
struct Mesh {
    /// What is read before each group of colours, and with how many bits: a flag and coordinates.
    places: Vec<Vec<(u64, u32)>>,
    /// How many colours there are after each.
    groups: Vec<usize>,
    colours: Vec<Vec<f64>>,
    aligned: bool,
}

impl Mesh {
    fn read(draft: &Draft, shading: &Spot, kind: i64, decode: &[f64], count: usize) -> Option<Self> {
        let bits = |key: &[u8]| {
            draft
                .integer(shading, key)
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| (1..=32).contains(n))
        };
        let (coordinate, component) = (bits(b"BitsPerCoordinate")?, bits(b"BitsPerComponent")?);
        let flag = if kind == 5 { 0 } else { bits(b"BitsPerFlag")? };
        let ranges = decode.get(4..)?.as_chunks::<2>().0;
        if ranges.len() != count {
            return None;
        }
        let data = draft.data(shading.num, false)?;
        let mut reader = Bits::new(&data);
        let mut mesh = Self {
            places: Vec::new(),
            groups: Vec::new(),
            colours: Vec::new(),
            aligned: matches!(kind, 4 | 5),
        };
        loop {
            // What is cut short is not there.
            let Some(first) = reader.take(flag) else {
                return Some(mesh);
            };
            // A patch that goes on from the one before shares a side with it.
            let shares = first & 3 != 0;
            let (points, corners) = match kind {
                4 | 5 => (1, 1),
                6 => {
                    if shares {
                        (8, 2)
                    } else {
                        (12, 4)
                    }
                }
                7 => {
                    if shares {
                        (12, 2)
                    } else {
                        (16, 4)
                    }
                }
                _ => return None,
            };
            let mut place = vec![(first, flag)];
            for _ in 0..2 * points {
                let Some(own) = reader.take(coordinate) else {
                    return Some(mesh);
                };
                place.push((own, coordinate));
            }
            let mut colours = Vec::new();
            for _ in 0..corners {
                let mut parts = Vec::new();
                for [low, high] in ranges {
                    let Some(own) = reader.take(component) else {
                        return Some(mesh);
                    };
                    #[expect(clippy::cast_precision_loss, reason = "a share")]
                    parts.push(low + (high - low) * own as f64 / most(component) as f64);
                }
                colours.push(parts);
            }
            mesh.places.push(place);
            mesh.groups.push(corners);
            mesh.colours.extend(colours);
            if mesh.aligned {
                reader.align();
            }
        }
    }

    /// The data with other colours, and how many bits each of their components has.
    fn written(&self, colours: &[Vec<f64>]) -> (Vec<u8>, i64) {
        let mut out = Written::default();
        let mut colours = colours.iter();
        for (place, count) in self.places.iter().zip(&self.groups) {
            for (number, bits) in place {
                out.put(*number, *bits);
            }
            for colour in colours.by_ref().take(*count) {
                for part in colour {
                    out.put(byte(*part).into(), 8);
                }
            }
            if self.aligned {
                out.align();
            }
        }
        (out.data, 8)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::document::Document;
    use crate::pipeline::Limits;
    use crate::repair::testing::{Made, file, made_with, press, print, refused_with, stream};
    use crate::repair::{Colours, Options, Print};

    /// Eight by eight pixels of red.
    const RED: &[u8] = include_bytes!("red.jpg");

    pub(crate) fn asked(colours: Colours, max_ink: Option<f64>) -> Options {
        let given = print();
        Options {
            print: Some(Print {
                colours: Some(colours),
                max_ink,
                ..given.print.unwrap()
            }),
            cmyk_profile: Some(press()),
            ..given
        }
    }

    fn cmyk() -> Options {
        asked(Colours::Cmyk, None)
    }

    /// A page with these resources and this content as object 4, and `more` from 5 on.
    pub(crate) fn job(resources: &str, content: &str, more: &[&[u8]]) -> Vec<u8> {
        let content = stream("", content.as_bytes());
        let mut all: Vec<&[u8]> = vec![&content];
        all.extend(more);
        file("", &format!("/Contents 4 0 R /Resources << {resources} >>"), &all)
    }

    #[track_caller]
    fn with(resources: &str, content: &str, more: &[&[u8]]) -> Made {
        made_with(&job(resources, content, more), &cmyk())
    }

    #[track_caller]
    fn not(resources: &str, content: &str, more: &[&[u8]]) -> String {
        refused_with(&job(resources, content, more), &cmyk())
    }

    pub(crate) fn open(made: &Made) -> Document {
        Document::open(&made.file, &Limits::default()).unwrap()
    }

    /// The page's content.
    pub(crate) fn content(made: &Made) -> String {
        let doc = open(made);
        let page = &doc.pages()[0];
        let num = page.get(b"Contents").and_then(Object::reference).unwrap();
        String::from_utf8(doc.stream_data(num).unwrap()).unwrap()
    }

    /// The dictionary and the data of the first object that has `key` with this name.
    #[track_caller]
    pub(crate) fn found(made: &Made, key: &[u8], named: &[u8]) -> (Dict, Vec<u8>) {
        let doc = open(made);
        let is = |object: &Object| object.dict().and_then(|d| d.get(key)).and_then(Object::name) == Some(named);
        let (num, object) = doc
            .objects()
            .map(|(num, object, ..)| (num, object))
            .find(|(_, o)| is(o))
            .unwrap();
        (object.dict().unwrap().clone(), doc.stream_data(num).unwrap_or_default())
    }

    /// The image there is.
    #[track_caller]
    pub(crate) fn image(made: &Made) -> (Dict, Vec<u8>) {
        found(made, b"Subtype", b"Image")
    }

    /// The numbers before the last `operator`.
    #[track_caller]
    fn colour(content: &str, operator: &str) -> Vec<f64> {
        let words: Vec<&str> = content.split_whitespace().collect();
        let at = words.iter().rposition(|w| *w == operator).expect(content);
        let numbers = words[..at].iter().rev().map_while(|w| w.parse().ok());
        let mut numbers: Vec<f64> = numbers.collect();
        numbers.reverse();
        numbers
    }

    #[test]
    fn colours_of_text_and_lines_go_to_cmyk() {
        let made = with(
            "",
            "0 0 0 rg 0 0 9 9 re f 0.5 0.5 0.5 RG 0 0 9 9 re S 1 0 0 rg 0 0 9 9 re f",
            &[],
        );
        made.did(&[
            "asked a colour of text, lines or areas in another colour space, now in CMYK of the printing condition x3",
        ]);
        let text = content(&made);
        assert!(text.starts_with("0 0 0 1 k 0 0 9 9 re f 0 0 0 0."), "{text}");
        let red = colour(&text, "k");
        assert!(
            red.len() == 4 && red[0] < 0.1 && red[1] > 0.8 && red[2] > 0.8 && red[3] < 0.1,
            "{red:?}"
        );
        // Black ink, white and CMYK stay as they are.
        let same = "0 g 0 0 9 9 re f 0.2 G 0 0 9 9 re S 0.1 0.2 0.3 0.4 k 0 0 9 9 re f";
        let made = with("", same, &[]);
        assert_eq!(content(&made), same);
        assert!(!made.changes.contains("asked"), "{}", made.changes);
    }

    #[test]
    fn everything_goes_to_black_ink_for_a_black_and_white_interior() {
        let given = job(
            "",
            "0 0 0 rg 0 0 9 9 re f 1 0 0 RG 0 0 9 9 re S 0.1 0.2 0.9 0.4 k 0 0 9 9 re f",
            &[],
        );
        let made = made_with(&given, &asked(Colours::Grey, None));
        made.did(&["now in grey x3"]).lacks(&["DeviceCMYK"]);
        let text = content(&made);
        assert!(text.starts_with("0 g 0 0 9 9 re f 0.") && !text.contains('k'), "{text}");
        assert_eq!((colour(&text, "G").len(), colour(&text, "g").len()), (1, 1));
    }

    #[test]
    fn too_much_ink_is_made_less() {
        let given = job(
            "",
            "0 0 0 1 k 0 0 9 9 re f 1 1 1 1 K 0 0 9 9 re S 0.9 0.8 0.9 0 k 0 0 9 9 re f",
            &[],
        );
        let made = made_with(&given, &asked(Colours::Cmyk, Some(240.0)));
        made.did(&[
            "asked a colour of text, lines or areas with too much ink, now with less, black in the place of some x2",
        ]);
        let text = content(&made);
        assert!(text.starts_with("0 0 0 1 k "), "{text}");
        for operator in ["k", "K"] {
            let sum: f64 = colour(&text, operator).iter().sum();
            assert!((2.0..=2.4).contains(&sum), "{text}");
        }
    }

    #[test]
    fn colour_spaces_are_told() {
        let tint = b"<< /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [1 0 0] /N 1 >>";
        let table = stream("", &[0, 0, 0, 255, 0, 0]);
        let odd = stream("/N 3", b"no profile");
        let spaces = "/ColorSpace << /S [/Separation /Our#20red /DeviceRGB 5 0 R] /A [/Separation /All /DeviceRGB 5 0 R] \
             /K [/Separation /Black /DeviceRGB 5 0 R] /D [/DeviceN [/Magenta /None] /DeviceRGB 5 0 R] \
             /N [/Separation /None /DeviceRGB 5 0 R] /I [/Indexed /DeviceRGB 1 <000000FF0000>] \
             /T [/Indexed [/DeviceRGB] 1 6 0 R] /O [/ICCBased 7 0 R] \
             /G [/CalGray << /WhitePoint [0.95 1 1.09] /Gamma 2.2 >>] /H [/CalGray << /WhitePoint [0.95 1 1.09] >>] \
             /R [/CalRGB << /WhitePoint [0.9505 1 1.089] /Gamma [2.2 2.2 2.2] \
             /Matrix [0.4124 0.2126 0.0193 0.3576 0.7152 0.1192 0.1805 0.7219 0.9505] >>] \
             /Q [/CalRGB << /WhitePoint [1 1 1] >>] \
             /L [/Lab << /WhitePoint [0.96 1 0.82] >>] /M [/Lab << /WhitePoint [0.96 1 0.82] /Range [-9 9 -9 9] >>] >>";
        let more: [&[u8]; 3] = [tint, &table, &odd];
        let said = |content_: &str| content(&with(spaces, &format!("{content_} 0 0 9 9 re f"), &more));
        let red = |text: &str| {
            let red = colour(text, "k");
            assert!(red[1] > 0.8 && red[2] > 0.8 && red[3] < 0.1, "{text}");
        };
        // The first colour of a spot ink is all of it.
        for chosen in [
            "/S cs",
            "/S cs 1 scn",
            "/I cs 1 sc",
            "/T cs 1 sc",
            "/T cs 7 sc",
            "/O cs 1 0 0 sc",
            "/R cs 1 0 0 sc",
        ] {
            red(&said(chosen));
        }
        red(&said("/L cs 55 75 65 scn"));
        // All light there is, without a matrix.
        assert_eq!(colour(&said("/Q cs 1 1 1 sc"), "k"), [0.0; 4]);
        assert_eq!(said("/A cs 0.4 scn"), "1 1 1 1 k 0.4 0.4 0.4 0.4 k 0 0 9 9 re f");
        assert_eq!(said("/K cs 0.4 scn"), "0 0 0 1 k 0 0 0 0.4 k 0 0 9 9 re f");
        assert_eq!(said("/D cs 0.4 1 scn"), "0 1 0 0 k 0 0.4 0 0 k 0 0 9 9 re f");
        assert_eq!(said("/N cs 0.4 scn"), "/N cs 0.4 scn 0 0 9 9 re f");
        assert_eq!(said("/I cs"), "0 0 0 1 k 0 0 9 9 re f");
        let ink = |text: &str| colour(text, "k")[3];
        let (gamma, straight) = (said("/G cs 0.5 sc"), said("/H cs 0.5 sc"));
        assert!(ink(&gamma) > ink(&straight), "{gamma} {straight}");
        assert!(ink(&said("/G cs 0.01 sc")) > 0.95);
        // Colours are cut to what their space has.
        assert_eq!(
            colour(&said("/M cs 50 90 0 scn"), "k"),
            colour(&said("/L cs 50 9 0 scn"), "k")
        );
        let why = not(spaces, "/D cs 0.4 scn 0 0 9 9 re f", &more);
        assert!(
            why.contains("a page is painted in a colour that cannot be told"),
            "{why}"
        );
    }

    #[test]
    fn profiles_and_defaults_are_used() {
        let own = |n: u8, profile: &[u8]| stream(&format!("/N {n}"), profile);
        let rgb = own(3, &lcms2::Profile::new_srgb().icc().unwrap());
        let curve = lcms2::ToneCurve::new(1.0);
        let white = lcms2::CIExyY {
            x: 0.3457,
            y: 0.3585,
            Y: 1.0,
        };
        let grey = own(1, &lcms2::Profile::new_gray(&white, &curve).unwrap().icc().unwrap());
        // One that is not the very profile of the printing condition, whose CMYK is that of the press.
        let mut other = press();
        other[4] = b'x';
        let press = own(4, &other);
        let more: [&[u8]; 3] = [&rgb, &grey, &press];
        let spaces = "/ColorSpace << /DefaultRGB [/ICCBased 5 0 R] /DefaultGray [/ICCBased 6 0 R] /P [/ICCBased 7 0 R] \
                      /DefaultCMYK /DeviceCMYK >>";
        let made = with(
            spaces,
            "1 0 0 rg 0 0 9 9 re f 0.5 g 0 0 9 9 re f 0.1 0.9 0.2 0 k 0 0 9 9 re f",
            &more,
        );
        let text = content(&made);
        // Even light is far from a grey as the eye sees it, which black ink of one half is.
        let middle = text.split(" f ").nth(1).unwrap();
        assert!(middle.starts_with("0 0 0 0.") && colour(middle, "k")[3] < 0.4, "{text}");
        assert!(text.ends_with("0.1 0.9 0.2 0 k 0 0 9 9 re f"), "{text}");
        let text = content(&with(
            spaces,
            "/P cs 0 0 0 0.5 scn 0 0 9 9 re f /P cs 0 1 0 0 scn 0 0 9 9 re f",
            &more,
        ));
        let grey = colour(text.split(" f ").next().unwrap(), "k");
        assert!(grey[..3] == [0.0; 3] && (grey[3] - 0.5).abs() < 0.05, "{text}");
        // What cannot be read counts by its components, and by nothing more.
        for (n, parts) in [(1, "0.5"), (4, "0 0 0 0.5")] {
            let paint = format!("/P cs {parts} scn 0 0 9 9 re f");
            let draft = converted("/ColorSpace << /P [/ICCBased 5 0 R] >>", &paint, &[&own(n, b"none")]);
            assert!(
                draft.refused.is_empty() && converted_content(&draft).contains(parts),
                "{n}"
            );
        }
    }

    #[test]
    fn what_cannot_be_told_is_refused() {
        let deep = (5..13).map(|n| format!("[/Indexed {} 0 R 0 <00>]", n + 1).into_bytes());
        let deep: Vec<Vec<u8>> = deep.chain([b"/DeviceRGB".to_vec()]).collect();
        let deep: Vec<&[u8]> = deep.iter().map(Vec::as_slice).collect();
        let why = not("/ColorSpace << /S 5 0 R >>", "/S cs 0 scn 0 0 9 9 re f", &deep);
        assert!(why.contains("a colour space that cannot be told"), "{why}");
        for space in [
            "[/Odd 1]",
            "(odd)",
            "[/Indexed /DeviceRGB 1 7]",
            "[/ICCBased 4 0 R]",
            "/Missing",
        ] {
            let why = not(
                &format!("/ColorSpace << /S {space} >>"),
                "/S cs 0 scn 0 0 9 9 re f",
                &[],
            );
            assert!(!why.is_empty(), "{space}");
        }
        let why = not("", "0 0 0 rg (cut", &[]);
        assert!(why.contains("content that cannot be read to its end"), "{why}");
        // Forms in forms, without an end.
        let form = |next: u32| {
            let dict =
                format!("/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Resources << /XObject << /F {next} 0 R >> >>");
            stream(&dict, b"/F Do 1 0 0 rg 0 0 1 1 re f")
        };
        let many: Vec<Vec<u8>> = (6..400).map(form).collect();
        let many: Vec<&[u8]> = many.iter().map(Vec::as_slice).collect();
        let why = not("/XObject << /F 5 0 R >>", "/F Do", &many);
        assert!(why.contains("too many times"), "{why}");
    }

    #[test]
    fn overprint_keeps_what_it_did() {
        let states = "/ExtGState << /O << /OP true /OPM 1 >> /N << /op false /OP false >> /E 9 >> \
                      /ColorSpace << /K [/Separation /Black /DeviceGray 5 0 R] /S [/Separation /Gold /DeviceCMYK 6 0 R] >> \
                      /XObject << /I 7 0 R /M 8 0 R >>";
        let grey = b"<< /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >>";
        let gold = b"<< /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 0.2 0.8 0] /N 1 >>";
        let size = "/Type /XObject /Subtype /Image /Width 1 /Height 1";
        let image = stream(
            &format!("{size} /ColorSpace /DeviceRGB /BitsPerComponent 8"),
            &[9, 99, 199],
        );
        let mask = stream(&format!("{size} /ImageMask true"), &[0]);
        let more: [&[u8]; 4] = [grey, gold, &image, &mask];
        let made = |paint: &str| with(states, paint, &more);
        // CMYK that spares the plates it has nothing on does so still; RGB never did.
        let given = made("/O gs 0 0 0 1 k 0 0 9 9 re f 1 0 0 rg 0 0 9 9 re f 0 0 1 9 re f 0 1 0 0 k 0 0 9 9 re f");
        let text = content(&given);
        assert_eq!(
            (
                text.matches("/PlateMode0 gs 0 0 9 9 re").count(),
                text.matches("PlateMode").count()
            ),
            (1, 2),
            "{text}"
        );
        assert!(text.ends_with("0 1 0 0 k /PlateMode1 gs 0 0 9 9 re f"), "{text}");
        given.has(&["/OPM 0", "/OPM 1"]);
        // An ink of the press by its name spares the others.
        let text = content(&made("/N gs /O gs /K cs 1 scn 0 0 m 9 9 l B"));
        assert!(!text.contains("PlateMode"), "{text}");
        let text = content(&made("/O gs /S cs 1 scn 0 0 m 9 9 l B"));
        assert!(text.contains("k /PlateMode0 gs 0 0 m"), "{text}");
        made("/O gs /S cs 1 scn 0 0 9 9 re f")
            .did(&["a spot ink that was printed over others now covers what is beneath it x1"]);
        made("/O gs /I Do").did(&["an image that was printed over other inks now covers what is beneath it x1"]);
        let text = content(&made("/E gs /O gs 1 0 0 rg /M Do /N gs /M Do 0 0 1 1 re W n"));
        assert_eq!(text.matches("PlateMode").count(), 1, "{text}");
        // Text, by how it is painted.
        let text = content(&made("/O gs 0 0 0 1 K 1 0 0 rg BT 1 Tr () Tj 0 Tr () Tj ET"));
        assert!(text.ends_with("BT 1 Tr () Tj 0 Tr /PlateMode0 gs () Tj ET"), "{text}");
        let paint = "/O gs 1 0 0 rg 0 0 9 9 re f";
        let grey = made_with(&job(states, paint, &more), &asked(Colours::Grey, None));
        assert!(!content(&grey).contains("PlateMode"));
    }

    #[test]
    fn forms_patterns_and_glyphs_go_too() {
        let form = stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Group << /S /Transparency /CS /DeviceRGB >>",
            b"0 0 0 rg 0 0 9 9 re f",
        );
        let tile = stream(
            "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 9 9] /XStep 9 /YStep 9 /Resources << >>",
            b"0 0 0 rg 0 0 9 9 re f",
        );
        let plain = stream(
            "/PatternType 1 /PaintType 2 /TilingType 1 /BBox [0 0 9 9] /XStep 9 /YStep 9 /Resources << >>",
            b"0 0 9 9 re f",
        );
        let more: [&[u8]; 3] = [&form, &tile, &plain];
        let resources = "/XObject << /F 5 0 R /Unused 5 0 R >> /Pattern << /P 6 0 R /U 7 0 R >> \
                         /ColorSpace << /C [/Pattern /DeviceRGB] >>";
        let paint = "/F Do /F Do /Pattern cs /P scn 0 0 9 9 re f /C cs 0 0 0 /U scn 0 0 9 9 re f /C CS 1 1 1 /U SCN 0 0 9 9 re S";
        let made = with(resources, paint, &more);
        made.lacks(&["DeviceRGB", "/Unused"]).holds(b"0 0 0 1 k 0 0 9 9 re f");
        let text = content(&made);
        assert!(
            text.contains("/PlatePattern cs 0 0 0 1 /U scn") && text.contains("/PlatePattern CS 0 0 0 0 /U SCN"),
            "{text}"
        );
        let grey = made_with(&job(resources, paint, &more), &asked(Colours::Grey, None));
        assert!(
            content(&grey).contains("/PlatePattern cs 0 /U scn"),
            "{}",
            content(&grey)
        );
        // A glyph has colours of its own (d0), or the one of its text (d1).
        let coloured = stream("", b"9 0 d0 0 0 0 rg 0 0 9 9 re f");
        let stencil = stream("", b"9 0 0 0 9 9 d1 0 0 9 9 re f");
        let font = b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 9 9] /FontMatrix [0.1 0 0 0.1 0 0] /FirstChar 65 \
                     /LastChar 66 /Widths [9 9] /Encoding << /Differences [65 /a /b] >> /CharProcs << /a 5 0 R /b 6 0 R >> \
                     /Resources << >> >>";
        with(
            "/Font << /F 7 0 R >>",
            "BT /F 9 Tf (AB) Tj ET BT /F 9 Tf (AB) Tj ET",
            &[&coloured, &stencil, font],
        )
        .holds(b"9 0 d0 0 0 0 1 k 0 0 9 9 re f")
        .holds(b"9 0 0 0 9 9 d1 0 0 9 9 re f");
    }

    #[test]
    fn soft_masks_stay_as_light_as_they_are() {
        let group = "/Group << /S /Transparency /CS /DeviceRGB >>";
        let form = stream(
            &format!("/Type /XObject /Subtype /Form /BBox [0 0 9 9] {group} /Resources << /XObject << /I 7 0 R >> >>"),
            b"0.5 0.5 0.5 rg 0 0 9 9 re f",
        );
        let state = b"<< /Type /ExtGState /SMask << /S /Luminosity /G 5 0 R >> >>";
        let image = stream(
            "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8",
            &[9, 9, 9],
        );
        // The form is both a mask and printed itself.
        let resources = "/ExtGState << /G 6 0 R >> /XObject << /F 5 0 R >>";
        let made = with(resources, "/F Do /G gs 0 0 0 rg 0 0 9 9 re f", &[&form, state, &image]);
        made.holds(b"0.5 0.5 0.5 rg 0 0 9 9 re f");
        let text = content(&made);
        assert!(text.contains("/F Do /G gs 0 0 0 1 k"), "{text}");
        let shares = made.text.matches("/Subtype /Form").count();
        assert_eq!(shares, 2, "{}", made.text);
        // So with a picture, and with whatever leads to that and is no picture itself, or is not there.
        let form = stream(
            &format!("/Type /XObject /Subtype /Form /BBox [0 0 9 9] {group} /Resources 8 0 R"),
            b"/I Do",
        );
        let own = b"<< /XObject << /I 7 0 R /J 7 0 R >> /Properties << /P 99 0 R >> >>";
        let resources = "/ExtGState << /G 6 0 R >> /XObject << /I 7 0 R >>";
        let made = with(
            resources,
            "/I Do /G gs 0 0 0 rg 0 0 9 9 re f",
            &[&form, state, &image, own],
        );
        assert_eq!(made.text.matches("/Subtype /Image").count(), 2, "{}", made.text);
        let form = stream(
            &format!("/Type /XObject /Subtype /Form /BBox [0 0 9 9] {group} /Resources << /XObject << /I 7 0 R >> >>"),
            b"0.5 0.5 0.5 rg 0 0 9 9 re f",
        );
        // One that is only a mask is left alone.
        let made = with(
            "/ExtGState << /G 6 0 R >>",
            "/G gs 0 0 9 9 re f",
            &[&form, state, &image],
        );
        assert_eq!(made.text.matches("/Subtype /Form").count(), 1);
    }

    fn picture(more: &str, data: &[u8]) -> Vec<u8> {
        stream(&format!("/Type /XObject /Subtype /Image {more}"), data)
    }

    #[track_caller]
    fn shown(more: &str, data: &[u8], others: &[&[u8]]) -> Made {
        let own = picture(more, data);
        let mut all: Vec<&[u8]> = vec![&own];
        all.extend(others);
        with("/XObject << /I 5 0 R >>", "/I Do", &all)
    }

    #[test]
    fn images_go_to_cmyk() {
        let made = shown(
            "/Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8",
            &[255, 0, 0, 0, 0, 255],
            &[],
        );
        made.did(&["asked an image in another colour space, now in CMYK of the printing condition x1"]);
        let (dict, data) = image(&made);
        assert_eq!(
            dict.get(b"ColorSpace").and_then(Object::name),
            Some(b"DeviceCMYK".as_slice())
        );
        assert!(
            data.len() == 8 && data[0] < 30 && data[1] > 200 && data[2] > 200 && data[4] > 200,
            "{data:?}"
        );
        // Greys are one plate: black ink, whatever they were in.
        let made = shown(
            "/Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8",
            &[0, 0, 0, 255, 254, 255],
            &[],
        );
        let (dict, data) = image(&made);
        assert_eq!(
            dict.get(b"ColorSpace").and_then(Object::name),
            Some(b"DeviceGray".as_slice())
        );
        assert!(data[0] == 0 && data[1] >= 254, "{data:?}");
        // 16, 4 and 2 bits a sample, and a mask by colours.
        let made = shown(
            "/Width 1 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 16",
            &[255, 255, 0, 0, 0, 0],
            &[],
        );
        assert!(image(&made).1[1] > 200);
        let made = shown(
            "/Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 4 /Mask [15 15 0 0 0 0] /Decode [0 1 0 1 0 1]",
            &[0xf0, 0x00, 0xf0],
            &[],
        );
        let (dict, _) = image(&made);
        assert!(dict.get(b"Mask").and_then(Object::reference).is_some());
        made.has(&["/ImageMask true"]).holds(&[0x80]);
    }

    #[test]
    fn an_image_of_one_component_keeps_its_samples() {
        // One bit: black and red.
        let red = "[/Indexed /DeviceRGB 1 <000000FF0000>]";
        let made = shown(
            &format!("/Width 8 /Height 1 /ColorSpace {red} /BitsPerComponent 1"),
            &[0xa5],
            &[],
        );
        made.holds(&[0xa5]).has(&["/Indexed /DeviceCMYK 1"]);
        // Greys need no table, or one of greys.
        let even = "[/Indexed /DeviceRGB 1 <000000FFFFFF>]";
        let made = shown(
            &format!("/Width 8 /Height 1 /ColorSpace {even} /BitsPerComponent 1"),
            &[0xa5],
            &[],
        );
        assert_eq!(
            image(&made).0.get(b"ColorSpace").and_then(Object::name),
            Some(b"DeviceGray".as_slice())
        );
        let made = shown(
            &format!("/Width 8 /Height 1 /ColorSpace {even} /BitsPerComponent 1 /Decode [1 0]"),
            &[0xa5],
            &[],
        );
        made.holds(&[0xa5]).has(&["/Indexed /DeviceGray 1"]).lacks(&["/Decode"]);
        // A spot ink of more bits than a table has places for.
        let gold = b"<< /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 0.2 0.8 0] /N 1 >>";
        let spot = "/Width 1 /Height 1 /ColorSpace [/Separation /Gold /DeviceCMYK 6 0 R] /BitsPerComponent 16";
        let made = shown(spot, &[255, 255], &[gold]);
        assert_eq!(image(&made).1, [0, 51, 204, 0]);
        // Two inks, each colour told but once.
        let two =
            b"<< /FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1 0 1 0 1] /Length 9 >>\nstream\n{0 0}    \nendstream";
        let spot = "/Width 2 /Height 1 /ColorSpace [/DeviceN [/Gold /Silver] /DeviceCMYK 6 0 R] /BitsPerComponent 8";
        let made = shown(spot, &[255, 0, 255, 0], &[two]);
        assert_eq!(image(&made).1, [255, 0, 0, 0, 255, 0, 0, 0]);
    }

    #[test]
    fn the_colour_an_image_is_blended_with_is_taken_out() {
        let mask = picture(
            "/Width 2 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Matte [1 1 1]",
            &[128, 0],
        );
        let own = "/Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMask 6 0 R";
        // Half of black on white is grey: the image itself is black.
        let made = shown(own, &[127, 127, 127, 255, 255, 255], &[&mask]);
        made.lacks(&["/Matte"]);
        let doc = open(&made);
        let of = |(_, object, ..): &(u32, &Object, _, _)| object.dict().is_some_and(|d| d.get(b"SMask").is_some());
        let (num, ..) = doc.objects().find(of).unwrap();
        assert!(doc.stream_data(num).unwrap()[0] <= 1);
        let small = picture(
            "/Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Matte [1 1 1]",
            &[128],
        );
        let given = picture(own, &[0; 6]);
        let why = not("/XObject << /I 5 0 R >>", "/I Do", &[&given, &small]);
        assert!(why.contains("its soft mask is of another size"), "{why}");
    }

    #[test]
    fn an_image_with_too_much_ink_is_made_anew() {
        let one = |data: &[u8]| {
            let own = picture("/Width 2 /Height 1 /ColorSpace /DeviceCMYK /BitsPerComponent 8", data);
            let given = job("/XObject << /I 5 0 R >>", "/I Do", &[&own]);
            made_with(&given, &asked(Colours::Cmyk, Some(240.0)))
        };
        let made = one(&[255, 255, 255, 255, 9, 9, 9, 9]);
        made.did(&["asked an image with too much ink, now with less, black in the place of some x1"]);
        let (_, data) = image(&made);
        let sum: u32 = data[..4].iter().map(|part| u32::from(*part)).sum();
        assert!(sum <= 612, "{data:?}");
        assert_eq!(data[4..], [9; 4]);
        let made = one(&[9; 8]);
        assert!(!made.changes.contains("asked"), "{}", made.changes);
        made.holds(&[9; 8]);
        // To grey, by how light it is.
        let own = picture(
            "/Width 1 /Height 1 /ColorSpace /DeviceCMYK /BitsPerComponent 8",
            &[0, 255, 0, 0],
        );
        let made = made_with(
            &job("/XObject << /I 5 0 R >>", "/I Do", &[&own]),
            &asked(Colours::Grey, None),
        );
        assert_eq!(image(&made).1.len(), 1);
    }

    #[test]
    fn inline_images_become_images_of_the_resources() {
        let paint = "q BI /W 1 /H 1 /BPC 8 /CS /RGB /F /AHx ID ff0000> EI Q \
                     q BI /W 1 /H 1 /BPC 8 /CS /G ID a EI Q \
                     q BI /W 1 /H 1 /BPC 8 /CS /Own ID a EI Q \
                     q BI /W 1 /H 1 /IM true ID a EI Q";
        let made = with("/ColorSpace << /Own /DeviceGray >>", paint, &[]);
        let text = content(&made);
        assert_eq!(
            (text.matches(" Do").count(), text.matches("BI ").count()),
            (1, 3),
            "{text}"
        );
        made.has(&["/Own "]);
        let (_, data) = image(&made);
        assert!(data[0] < 30 && data[1] > 200 && data[2] > 200, "{data:?}");
        let raw = |space: &str, filter: &str, data: &str| {
            let paint = format!("BI /W 1 /H 1 /BPC 8 /CS {space} {filter} ID {data} EI");
            image(&with("", &paint, &[])).1
        };
        assert!(raw("[/I /RGB 0 <ff0000>]", "/F [/AHx]", "00>") == [0]);
        for (filter, data) in [
            ("/A85", "rr<$~>"),
            ("[/AHx /A85]", "72723c247e3e>"),
            ("[/AHx /RL]", "02ff000080>"),
            ("[/AHx /LZW]", "803fc0000808>"),
            ("[/AHx /Fl]", "789cfbcfc0000003000100>"),
        ] {
            assert!(raw("/RGB", &format!("/F {filter}"), data)[1] > 200, "{filter}");
        }
        // The rest are told by their short names too, and hold nothing here.
        for filter in ["/CCF", "/DCT", "/Odd"] {
            let why = not(
                "",
                &format!("BI /W 1 /H 1 /BPC 8 /CS /RGB /F [/AHx {filter}] ID 00> EI"),
                &[],
            );
            assert!(!why.is_empty(), "{filter}");
        }
        assert!(content(&with("", "BI /W 1 /H 1 /BPC 8 /CS /CMYK ID abcd EI", &[])).starts_with("BI"));
    }

    #[test]
    fn pictures_in_other_formats_are_read() {
        // One red pixel, and one of CMYK, as cjpeg and magick make them.
        let made = shown(
            "/Width 8 /Height 8 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode",
            RED,
            &[],
        );
        let (_, data) = image(&made);
        assert!(
            data.len() == 256 && data[0] < 30 && data[1] > 200 && data[2] > 200,
            "{:?}",
            &data[..4]
        );
        let why = |more: &str, data: &[u8]| {
            let own = picture(&format!("/Width 1 /Height 1 {more}"), data);
            not("/XObject << /I 5 0 R >>", "/I Do", &[&own])
        };
        for (more, data, wanted) in [
            (
                "/ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode",
                b"odd".as_slice(),
                "its data cannot be decoded",
            ),
            (
                "/ColorSpace [/Odd 1] /BitsPerComponent 8",
                b"odd",
                "its colour space cannot be told",
            ),
            ("/BitsPerComponent 8", b"odd", "its colour space cannot be told"),
            (
                "/ColorSpace /DeviceRGB /BitsPerComponent 8",
                b"od",
                "its data is shorter than its size",
            ),
            ("/ColorSpace /DeviceRGB /BitsPerComponent 99", b"odd", "it has no depth"),
            ("/Filter /JPXDecode", b"odd", "its data cannot be decoded"),
        ] {
            let why = why(more, data);
            assert!(why.contains(wanted), "{more}: {why}");
        }
    }

    #[test]
    fn shadings_go_to_cmyk() {
        let red = b"<< /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [1 0 0] /N 1 >>";
        let one = |shading: &str| with("/Shading << /S 6 0 R >>", "/S sh", &[red, shading.as_bytes()]);
        let space = "/Coords [0 0 9 0] /ColorSpace /DeviceRGB /Function 5 0 R";
        let made = one(&format!("<< /ShadingType 2 {space} /Background [1 0 0] >>"));
        made.did(&["asked a shading in another colour space, now in CMYK of the printing condition x1"]);
        let doc = open(&made);
        let of = |object: &Object| object.dict().is_some_and(|d| d.get(b"FunctionType").is_some());
        let samples = |doc: &Document| {
            let (num, ..) = doc.objects().find(|(_, object, ..)| of(object)).unwrap();
            doc.stream_data(num).unwrap()
        };
        let data = samples(&doc);
        assert_eq!(data.len(), 1025 * 4);
        assert!(data[..4] == [0; 4] && data[4097] > 200, "{:?}", &data[4096..]);
        // Greys are black ink; what is CMYK already stays.
        let ramp = "<< /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [0 0 0] /N 1 >>";
        let made = one(&format!(
            "<< /ShadingType 2 /Coords [0 0 9 0] /ColorSpace /DeviceRGB /Function {ramp} /Domain [0 1] >>"
        ));
        assert_eq!(samples(&open(&made)).len(), 1025);
        let given = "<< /ShadingType 2 /Coords [0 0 9 0] /ColorSpace /DeviceCMYK /Function << /FunctionType 2 /Domain [0 1] \
                     /C0 [0 0 0 0] /C1 [0 1 1 0] /N 1 >> >>";
        assert!(!one(given).changes.contains("asked"));
        let less = |space: &str| {
            let given = job(
                "/Shading << /S 6 0 R >>",
                "/S sh",
                &[red, given.replace("/C1 [0 1 1 0]", space).as_bytes()],
            );
            made_with(&given, &asked(Colours::Cmyk, Some(240.0))).changes
        };
        assert!(!less("/C1 [0 1 1 0]").contains("asked"));
        assert!(less("/C1 [1 1 1 0]").contains("asked a shading with too much ink"));
        // One over an area, in functions for each component, and a pattern of it.
        let area = "{ add 2 div }";
        let area = stream("/FunctionType 4 /Domain [0 1 0 1] /Range [0 1]", area.as_bytes());
        let shading = b"<< /ShadingType 1 /ColorSpace /DeviceRGB /Function [5 0 R 5 0 R 5 0 R] >>";
        let pattern = b"<< /PatternType 2 /Shading 6 0 R >>";
        let paint = "/Pattern cs /P scn 0 0 9 9 re f";
        let made = with("/Pattern << /P 7 0 R >>", paint, &[&area, shading, pattern]);
        assert_eq!(samples(&open(&made)).len(), 65 * 65);
    }

    #[test]
    fn meshes_go_to_cmyk() {
        let shading = |kind: u8, more: &str, data: &[u8]| {
            let dict = format!(
                "/ShadingType {kind} /ColorSpace /DeviceRGB /BitsPerCoordinate 8 /BitsPerComponent 8 {more} \
                 /Decode [0 9 0 9 0 1 0 1 0 1]"
            );
            stream(&dict, data)
        };
        let one = |shading: &[u8]| with("/Shading << /S 5 0 R >>", "/S sh", &[shading]);
        let red = |made: &Made, at: usize| {
            let (_, data) = found(made, b"ColorSpace", b"DeviceCMYK");
            assert!(data[at] < 30 && data[at + 1] > 200 && data[at + 2] > 200, "{data:?}");
            data.len()
        };
        // A flag, a place and a colour each; what is cut short is left out.
        let point = [0, 1, 2, 255, 0, 0];
        let made = one(&shading(
            4,
            "/BitsPerFlag 8",
            &[point.as_slice(), &point, &point, &[0]].concat(),
        ));
        assert_eq!(red(&made, 3), 3 * 7);
        let made = one(&shading(5, "/VerticesPerRow 2", &point[1..].repeat(4)));
        assert_eq!(red(&made, 2), 4 * 6);
        for (kind, first, next) in [(6, 24, 16), (7, 32, 24)] {
            let mut data = [vec![0], vec![1; first], [255, 0, 0].repeat(4)].concat();
            data.extend([vec![1], vec![1; next], [255, 0, 0].repeat(2), vec![1, 1]].concat());
            let made = one(&shading(kind, "/BitsPerFlag 8", &data));
            assert_eq!(red(&made, first + 1), first + next + 2 + 6 * 4);
        }
        // With a function there is but a number at each point.
        let ramp = b"<< /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [1 0 0] /N 1 >>";
        let given = "/ShadingType 4 /ColorSpace /DeviceRGB /BitsPerCoordinate 8 /BitsPerComponent 8 /BitsPerFlag 8 \
                     /Decode [0 9 0 9 0 1] /Function 6 0 R";
        let given = stream(given, &[0, 1, 2, 255].repeat(3));
        with("/Shading << /S 5 0 R >>", "/S sh", &[&given, ramp]).holds(&[0, 1, 2, 255].repeat(3));
        for (kind, more, data) in [(4, "", vec![0; 9]), (9, "/BitsPerFlag 8", vec![0; 99])] {
            let given = shading(kind, more, &data);
            let why = not("/Shading << /S 5 0 R >>", "/S sh", &[&given]);
            assert!(!why.is_empty(), "{kind}");
        }
        let cut = shading(7, "/BitsPerFlag 8", &[vec![0], vec![1; 32], vec![255]].concat());
        assert_ne!(one(&cut).changes, "");
    }

    /// What `convert` alone makes of a page, whatever else is wrong with that.
    fn converted(resources: &str, content: &str, more: &[&[u8]]) -> Draft {
        let file = job(resources, content, more);
        let mut draft = Draft::new(Document::open(&file, &Limits::default()).unwrap());
        convert(&mut draft, &Press::new(&press(), false, None).unwrap());
        draft
    }

    /// The content of the page of such a file.
    fn converted_content(draft: &Draft) -> String {
        String::from_utf8(draft.data(4, false).unwrap()).unwrap()
    }

    #[test]
    fn shadings_that_cannot_be_told_are_refused() {
        let ramp = "/Function << /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [1 0 0] /N 1 >>";
        let odd = "/ColorSpace [/Separation /Ink /DeviceRGB << >>]";
        let mesh = "/ShadingType 4 /BitsPerCoordinate 8 /BitsPerComponent 8 /BitsPerFlag 8";
        for given in [
            String::new(),
            "/ColorSpace /Odd /ShadingType 2".to_owned(),
            format!("/ColorSpace /DeviceRGB {ramp}"),
            format!("/ColorSpace /DeviceRGB /ShadingType 4 {ramp}"),
            format!("/ColorSpace /DeviceRGB /ShadingType 2 /Domain [0] {ramp}"),
            "/ColorSpace /DeviceRGB /ShadingType 2 /Function << >>".to_owned(),
            format!("{odd} /ShadingType 2 {ramp}"),
            format!("/ColorSpace /DeviceRGB /ShadingType 2 /Background [1] {ramp}"),
            "/ColorSpace /DeviceRGB /ShadingType 4".to_owned(),
            "/ColorSpace /DeviceRGB /ShadingType 4 /BitsPerCoordinate 8".to_owned(),
            format!("/ColorSpace /DeviceRGB {mesh}"),
            format!("/ColorSpace /DeviceRGB {mesh} /Decode [0 1 0 1 0 1]"),
            format!("{odd} {mesh} /Decode [0 1 0 1 0 1]"),
        ] {
            let shading = stream(&given, &[0; 12]);
            let draft = converted("/Shading << /S 5 0 R >>", "/S sh", &[&shading]);
            assert_eq!(
                draft.refused,
                ["the colours of a shading (object 5) cannot be changed"],
                "{given}"
            );
        }
        // A mesh without data.
        let bare = format!("<< /ColorSpace /DeviceRGB {mesh} /Decode [0 1 0 1 0 1 0 1 0 1] >>");
        let draft = converted("/Shading << /S 5 0 R >>", "/S sh", &[bare.as_bytes()]);
        assert_eq!(draft.refused.len(), 1);
    }

    #[test]
    fn images_that_cannot_be_told_are_refused() {
        let odd = |inks: &str| format!("/Width 1 /Height 1 /ColorSpace [/DeviceN [{inks}] /DeviceRGB << >>]");
        let cases: [(String, &[u8], &str); 6] = [
            (odd("/A") + " /BitsPerComponent 8", &[9], "its colours cannot be told"),
            (
                odd("/A") + " /BitsPerComponent 16",
                &[9; 2],
                "its colour space cannot be told",
            ),
            (
                odd("/A /B") + " /BitsPerComponent 8",
                &[9; 2],
                "its colour space cannot be told",
            ),
            (
                odd("/A /B /C") + " /BitsPerComponent 8",
                &[9; 3],
                "its colour space cannot be told",
            ),
            (
                "/ColorSpace [/DeviceN [/A /B] /DeviceRGB << >>] /Filter /DCTDecode".to_owned(),
                RED,
                "it has not as many colours as its colour space",
            ),
            (
                "/Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceRGB /SMask 6 0 R".to_owned(),
                &[9; 3],
                "its data is shorter than its size",
            ),
        ];
        for (more, data, wanted) in cases {
            let own = picture(&more, data);
            let mask = picture("/Width 9 /Height 9 /Matte [0 0 0]", &[]);
            let draft = converted("/XObject << /I 5 0 R >>", "/I Do", &[&own, &mask]);
            let why = format!("the colours of an image (object 5) cannot be changed: {wanted}");
            assert_eq!(draft.refused, [why], "{more}");
        }
    }

    #[test]
    fn jpeg_2000_says_its_colours_itself() {
        for (data, space) in [
            (include_bytes!("red.jp2").as_slice(), Some(b"DeviceCMYK".as_slice())),
            (&crate::common::raster::tests::JP2, None),
        ] {
            let own = picture("/Filter /JPXDecode", data);
            let draft = converted("/XObject << /I 5 0 R >>", "/I Do", &[&own]);
            assert!(draft.refused.is_empty(), "{:?}", draft.refused);
            assert_eq!(draft.name(&Spot::object(5), b"ColorSpace"), space);
        }
        // One of greys, which has a second component for what shows of it.
        let grey = picture("/Filter /JPXDecode", include_bytes!("grey.jp2"));
        let draft = converted("/XObject << /I 5 0 R >>", "/I Do", &[&grey]);
        assert!(draft.refused.is_empty(), "{:?}", draft.refused);
    }

    #[test]
    fn names_of_nothing_are_passed_by() {
        let given = "/Odd gs /Odd Do Do /Odd sh BT /Odd 9 Tf ET 0 0 9 9 re BI /W 1 /H 1 /BPC 8 /CS [/DeviceGray] /F /AHx ID 00> EI f 1 0 0 rg";
        for resources in ["", "/XObject << >> /ExtGState << >> /Font << >> /ColorSpace << >>"] {
            let draft = converted(resources, given, &[]);
            assert!(converted_content(&draft).contains("/Odd gs /Odd Do Do"));
            assert!(converted_content(&draft).ends_with(" k"));
        }
        // Forms and glyphs without a content.
        let draft = converted("/XObject << /F 5 0 R >>", "/F Do 1 0 0 rg", &[b"<< /Subtype /Form >>"]);
        assert!(draft.refused.is_empty() && converted_content(&draft).ends_with(" k"));
        let font = b"<< /Subtype /Type3 /CharProcs << /a << >> /b 6 0 R >> /Resources << /XObject << /F 7 0 R /G 7 0 R >> >> >>";
        let glyph = stream("", b"9 0 d0 /F Do");
        let form = stream("/Subtype /Form", b"1 0 0 rg 0 0 9 9 re f");
        let draft = converted("/Font << /T 5 0 R >>", "BT /T 9 Tf ET", &[font, &glyph, &form]);
        assert!(draft.data(7, false).unwrap().ends_with(b"k 0 0 9 9 re f"));
        let forms = draft.get(&Spot::object(5), b"Resources").unwrap();
        assert_eq!(draft.keys(&draft.get(&forms, b"XObject").unwrap()), [b"F"]);
        // A colour for a pattern that is none.
        let draft = converted(
            "/ColorSpace << /C [/Pattern /DeviceRGB] >> /Pattern << /P 5 0 R >>",
            "/C cs 1 0 /P scn",
            &[b"<< >>"],
        );
        assert_eq!(draft.refused, ["a page is painted in a colour that cannot be told"]);
    }

    #[test]
    fn pages_with_the_same_content_get_their_own() {
        let page = |space: &str| {
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 99 99] /Contents 6 0 R /Resources << /ColorSpace << /S {space} \
                 >> >> >>"
            )
        };
        let (one, two) = (
            page("/DeviceCMYK"),
            page("[/DeviceN [/Black /None /None /None] /DeviceCMYK << >>]"),
        );
        let paint = stream("", b"/S cs 1 0 0 0 sc 0 0 9 9 re f");
        let file = crate::document::test_pdf::classic(
            &[
                (1, b"<< /Type /Catalog /Pages 2 0 R >>"),
                (2, b"<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>"),
                (3, one.as_bytes()),
                (4, two.as_bytes()),
                (5, b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 99 99] >>"),
                (6, &paint),
            ],
            "<< /Size SIZE /Root 1 0 R >>",
        );
        let mut draft = Draft::new(Document::open(&file, &Limits::default()).unwrap());
        convert(&mut draft, &Press::new(&press(), false, None).unwrap());
        let content = |page: u32| {
            let own = draft.get(&Spot::object(page), b"Contents").unwrap();
            String::from_utf8(draft.data(own.num, false).unwrap()).unwrap()
        };
        assert_eq!(content(3), "/S cs 1 0 0 0 sc 0 0 9 9 re f");
        assert_eq!(content(4), "0 0 0 1 k 0 0 0 1 k 0 0 9 9 re f");
    }
}
