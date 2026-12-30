//! The graphics layer of the model: pages' content, images, forms, patterns and transparency.
//!
//! A content's operators are not nodes of their own: what they link to is listed in their place, in their order, since
//! no profile has a rule on an operator other than `q` and the ones PDF does not define.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use super::colour::{self, Space};
use super::cos::{self, Cos, Name, Tree, latin1};
use super::expr::Val;
use super::{Cx, Link, Thing, doc, fonts, interactive};
use crate::common::jpx;
use crate::content::{Loose, read_loosely};
use crate::document::{Dict, Form as Written, Object, Page, Value};

/// Operands that outlive the content they were read from, so that nodes can refer to them.
#[derive(Default)]
pub(crate) struct Kept {
    object: Option<Object>,
    next: OnceCell<Box<Kept>>,
}

impl Drop for Kept {
    /// One after another: letting each drop the next would nest as deep as the list is long.
    fn drop(&mut self) {
        let mut next = self.next.take();
        while let Some(mut kept) = next {
            next = kept.next.take();
        }
    }
}

/// What the graphics nodes of one run share.
pub(crate) struct Shared<'a> {
    kept: Cell<&'a Kept>,
    /// Contents read so far, by what their reading depends on.
    parsed: RefCell<HashMap<String, Rc<Parsed<'a>>>>,
    /// Whose contents were read, and with which resources.
    contents: RefCell<Vec<(Cos<'a>, Rc<Resources<'a>>)>>,
    /// The contents being read, outermost first.
    reading: RefCell<Vec<u32>>,
    /// The blending colour space the walk, or the page being read, is in.
    pub(crate) blending: RefCell<Option<Space<'a>>>,
    pub(crate) separations: RefCell<colour::Separations<'a>>,
}

impl<'a> Shared<'a> {
    pub(crate) fn new(kept: &'a Kept) -> Self {
        Self {
            kept: Cell::new(kept),
            parsed: RefCell::default(),
            contents: RefCell::default(),
            reading: RefCell::default(),
            blending: RefCell::default(),
            separations: RefCell::default(),
        }
    }

    fn keep(&self, object: Object) -> &'a Object {
        const NULL: &Object = &Object {
            value: Value::Null,
            start: 0,
            end: 0,
        };
        // The last of the list, which has no next one.
        let kept = self.kept.get().next.get_or_init(|| {
            Box::new(Kept {
                object: Some(object),
                next: OnceCell::new(),
            })
        });
        self.kept.set(kept);
        kept.object.as_ref().unwrap_or(NULL)
    }

    /// The resources that contents read so far use and only their pages have.
    pub(crate) fn borrowed(&self) -> Vec<super::Borrowed> {
        let contents = self.contents.borrow();
        let borrowed = contents.iter().filter_map(|(owner, resources)| {
            let categories = resources.page.and_then(|page| page.object.dict())?;
            let names = resources.borrowed.borrow();
            let mut entries = Vec::new();
            for (category, listed) in categories.entries() {
                let listed = owner.doc.resolve(listed).and_then(Object::dict);
                let used = listed
                    .map_or_default(Dict::entries)
                    .iter()
                    .filter(|(name, _)| names.contains(&latin1(name)));
                entries.extend(used.map(|(name, value)| (category.clone(), name.clone(), value.clone())));
            }
            let owner = owner.num.filter(|_| !entries.is_empty())?;
            Some(super::Borrowed { owner, entries })
        });
        borrowed.collect()
    }
}

/// Contents nested deeper than this are not entered.
const DEPTH: usize = 100;

/// Where a content looks its resources up: its own first, then its page's.
pub(crate) struct Resources<'a> {
    page: Option<Cos<'a>>,
    /// Whether the page inherits its resources.
    inherited: bool,
    /// Whether these are a form's, pattern's or font's, with its own first.
    nested: bool,
    own: Option<Cos<'a>>,
    /// The fonts used so far from its own resources, and from its page's, which all contents on the page share.
    fonts: Uses<'a>,
    page_fonts: Rc<Uses<'a>>,
    /// The names found in inherited resources.
    pub(crate) borrowed: RefCell<BTreeSet<String>>,
    /// The names not found.
    pub(crate) undefined: RefCell<BTreeSet<String>>,
}

/// Fonts by the name they are used by.
type Uses<'a> = RefCell<HashMap<String, Rc<fonts::Use<'a>>>>;

impl<'a> Resources<'a> {
    pub(crate) fn of_page(page: &Page<'a>, cx: &Cx<'a>) -> Rc<Self> {
        let resources = page.get(b"Resources").and_then(|r| Cos::new(cx.doc, r));
        Rc::new(Self {
            page: resources.filter(|r| r.object.dict().is_some()),
            inherited: page.dict.get(b"Resources").is_none(),
            nested: false,
            own: None,
            fonts: RefCell::default(),
            page_fonts: Rc::default(),
            borrowed: RefCell::default(),
            undefined: RefCell::default(),
        })
    }

    /// These, behind the `/Resources` of `of`.
    pub(crate) fn behind(&self, of: &Cos<'a>) -> Rc<Self> {
        Rc::new(Self {
            page: self.page,
            inherited: false,
            nested: true,
            own: of.get("Resources").filter(Cos::is_dict),
            fonts: RefCell::default(),
            page_fonts: self.page_fonts.clone(),
            borrowed: RefCell::default(),
            undefined: RefCell::default(),
        })
    }

    /// None at all.
    pub(crate) fn none() -> Rc<Self> {
        Rc::new(Self {
            page: None,
            inherited: false,
            nested: false,
            own: None,
            fonts: RefCell::default(),
            page_fonts: Rc::default(),
            borrowed: RefCell::default(),
            undefined: RefCell::default(),
        })
    }

    /// The resource `name` as `find` reads it from one resource dictionary.
    fn find<T>(&self, name: &str, find: impl Fn(&Cos<'a>) -> Option<T>) -> Option<T> {
        if let Some(found) = self.own.as_ref().and_then(&find) {
            return Some(found);
        }
        let found = self.page.as_ref().and_then(&find);
        let set = match found {
            None => &self.undefined,
            Some(_) if self.nested || self.inherited => &self.borrowed,
            Some(_) => return found,
        };
        set.borrow_mut().insert(name.to_owned());
        found
    }

    /// The resource `name` of the category `kind`.
    fn get(&self, kind: &str, name: &str) -> Option<Cos<'a>> {
        self.find(name, |r| entry(r, kind, name))
    }

    /// The font `name`: the same use of it each time these resources are asked.
    fn font(&self, cx: &Cx<'a>, name: &str) -> Option<Rc<fonts::Use<'a>>> {
        let read = |r: &Cos<'a>| entry(r, "Font", name).and_then(fonts::known);
        let font = self.find(name, read)?;
        let own = self.own.as_ref().and_then(read).is_some();
        let mut met = if own { &self.fonts } else { &*self.page_fonts }.borrow_mut();
        let used = met.entry(name.to_owned()).or_insert_with(|| fonts::Use::new(cx, font));
        Some(used.clone())
    }

    /// The resources `Default` colour spaces are looked up in: the content's own when it has any.
    fn defaults(&self) -> Option<Cos<'a>> {
        if self.nested { self.own } else { self.page }
    }

    /// The `Default` colour space that takes the place of the device space `name`: where it is, and its name.
    fn default_name(&self, name: &str) -> Option<(Cos<'a>, &'static str)> {
        let resources = self.defaults()?;
        Some((resources, colour::default_name(&resources, name)?))
    }

    /// That colour space, when it can be read.
    fn default_space(&self, name: &str) -> Option<Space<'a>> {
        let (resources, default) = self.default_name(name)?;
        Space::named(&resources, default, true)
    }

    /// The colour space `name`; a device space's name is as good as a resource.
    pub(crate) fn space(&self, name: &str) -> Option<Space<'a>> {
        let space = if self.default_name(name).is_some() {
            self.default_space(name)
        } else {
            let own = self.own.and_then(|r| Space::named(&r, name, false));
            let device = || Space::device(name);
            // A device space is nobody's, but a page can give its name to another.
            let own = own.or_else(|| device().filter(|_| self.nested));
            let lent = || {
                let space = self.page.and_then(|r| Space::named(&r, name, false))?;
                // A device space is nobody's here either, whatever name led to it.
                if (self.nested || self.inherited) && !matches!(space, Space::Device(_)) {
                    self.borrowed.borrow_mut().insert(name.to_owned());
                }
                Some(space)
            };
            own.or_else(lent).or_else(device)
        };
        if space.is_none() {
            self.undefined.borrow_mut().insert(name.to_owned());
        }
        space
    }

    fn pattern(&self, name: &str) -> Option<Space<'a>> {
        self.find(name, |r| {
            Space::read(entry(r, "Pattern", name)?, None, false).filter(Space::is_pattern)
        })
    }

    /// The dictionaries, the content's own first.
    fn both(&self) -> impl Iterator<Item = Cos<'a>> {
        self.own.into_iter().chain(self.page)
    }
}

/// The resource `name` of the category `kind` in a resource dictionary.
fn entry<'a>(resources: &Cos<'a>, kind: &str, name: &str) -> Option<Cos<'a>> {
    resources.get(kind)?.get(name).filter(|r| r.object.value != Value::Null)
}

/// The part of the graphics state the rules can see.
#[derive(Clone)]
pub(crate) struct State<'a> {
    fill: Option<Space<'a>>,
    stroke: Option<Space<'a>>,
    /// The colour spaces under the last uncoloured patterns.
    under_fill: Option<Space<'a>>,
    under_stroke: Option<Space<'a>>,
    mode: i64,
    font: Option<Rc<fonts::Use<'a>>>,
    overprint_stroke: bool,
    overprint_fill: bool,
    opm: i64,
    /// Whether colour operators count: not in an uncoloured pattern or glyph.
    colours: bool,
    /// The state the content started in, which its patterns start in. Patterns change it for those after them.
    initial: Option<Rc<RefCell<Self>>>,
}

impl<'a> State<'a> {
    fn new(resources: &Resources<'a>) -> Self {
        let grey = resources.space("DeviceGray");
        Self {
            fill: grey.clone(),
            stroke: grey,
            under_fill: None,
            under_stroke: None,
            mode: 0,
            font: None,
            overprint_stroke: false,
            overprint_fill: false,
            opm: 0,
            colours: true,
            initial: None,
        }
    }

    /// What tells two states apart for the content that starts in them.
    fn key(&self) -> String {
        let space = |s: &Option<Space<'a>>| s.as_ref().map_or_default(Space::key);
        format!(
            "{} {} {} {} {} {:?} {} {} {} {}",
            space(&self.fill),
            space(&self.stroke),
            space(&self.under_fill),
            space(&self.under_stroke),
            self.mode,
            self.font.as_ref().map(|f| std::ptr::from_ref(f.font.object)),
            self.overprint_stroke,
            self.overprint_fill,
            self.opm,
            self.colours,
        )
    }

    fn fills(&self) -> bool {
        matches!(self.mode, 0 | 2 | 4 | 6)
    }

    fn strokes(&self) -> bool {
        matches!(self.mode, 1 | 2 | 5 | 6)
    }

    /// `gs`.
    fn apply(&mut self, cx: &Cx<'a>, state: &Cos<'a>) {
        if let Some(font) = state.get("Font").and_then(|f| f.at(0)).and_then(fonts::known) {
            self.font = Some(fonts::Use::new(cx, font));
        }
        let flag = |key: &str| state.get(key).and_then(|f| f.bool());
        self.overprint_stroke = flag("OP").unwrap_or(self.overprint_stroke);
        self.overprint_fill = flag("op").or_else(|| flag("OP")).unwrap_or(self.overprint_fill);
        self.opm = state.get("OPM").and_then(|m| m.int()).unwrap_or(self.opm);
    }
}

/// The part of the graphics state that makes painting transparent.
#[derive(Clone)]
struct Blend {
    mask: bool,
    mode: bool,
    fill: f64,
    stroke: f64,
}

impl Blend {
    /// `gs`: a mask or blend mode it does not name is none again.
    fn apply(&mut self, state: &Cos<'_>) {
        self.mask = state.get("SMask").is_some_and(|m| m.object.dict().is_some());
        self.mode = state.get("BM").is_some_and(|mode| {
            let odd = |m: &Cos<'_>| m.object.name().is_some_and(|n| n != b"Normal");
            match mode.object.value {
                Value::Name(_) => odd(&mode),
                Value::Array(ref items) => items.len() != 1 || mode.items().iter().any(odd),
                _ => true,
            }
        });
        let alpha = |key: &str| state.get(key).and_then(|a| a.object.number());
        self.fill = alpha("ca").unwrap_or(self.fill);
        self.stroke = alpha("CA").unwrap_or(self.stroke);
    }
}

/// A marked content section and the one it is in.
pub(crate) struct Mark<'a> {
    pub(crate) properties: Option<Cos<'a>>,
    pub(crate) parent: Option<Rc<Mark<'a>>>,
}

/// What a content came to.
pub(crate) struct Parsed<'a> {
    links: Vec<Link<'a>>,
    pub(crate) transparent: bool,
    resources: Rc<Resources<'a>>,
}

/// A content: where its data is, whose it is, and what it starts with.
#[derive(Clone)]
pub(crate) struct Stream<'a> {
    /// A stream, or a page's array of them.
    data: Cos<'a>,
    /// The page, form, pattern or font whose content it is.
    owner: Cos<'a>,
    resources: Rc<Resources<'a>>,
    state: Option<State<'a>>,
}

impl<'a> Stream<'a> {
    /// Read it, or recall it. One that is being read already is empty (a form that paints itself).
    // ponytail: a loop's inner contents are kept as first read, with the loop cut where that reading met it
    pub(crate) fn parse(&self, cx: &Cx<'a>) -> Rc<Parsed<'a>> {
        let at = |c: &Cos<'a>| std::ptr::from_ref(c.object);
        let state = self.state.as_ref().map_or_default(State::key);
        let page = self.resources.page.as_ref().map(at);
        let own = self.resources.own.as_ref().map(at);
        let key = format!("{:?} {:?} {page:?} {own:?} {state}", at(&self.data), at(&self.owner));
        if let Some(parsed) = cx.graphics.parsed.borrow().get(&key) {
            return parsed.clone();
        }
        let looped = self
            .data
            .num
            .is_some_and(|num| cx.graphics.reading.borrow().contains(&num));
        if looped || cx.graphics.reading.borrow().len() >= DEPTH {
            return Rc::new(Parsed {
                links: Vec::new(),
                transparent: false,
                resources: self.resources.clone(),
            });
        }
        cx.graphics.reading.borrow_mut().push(self.data.num.unwrap_or(0));
        let parsed = Rc::new(self.read(cx));
        cx.graphics.reading.borrow_mut().pop();
        let content = (self.owner, self.resources.clone());
        cx.graphics.contents.borrow_mut().push(content);
        cx.graphics.parsed.borrow_mut().insert(key, parsed.clone());
        parsed
    }

    fn read(&self, cx: &Cx<'a>) -> Parsed<'a> {
        let streams = if self.data.object.array().is_some() {
            self.data.items()
        } else {
            vec![self.data]
        };
        let data: Vec<Vec<u8>> = streams.iter().map(Cos::data).collect();
        let data: Vec<&[u8]> = data.iter().map(Vec::as_slice).collect();
        let mut state = self.state.clone().unwrap_or_else(|| State::new(&self.resources));
        state.initial = Some(Rc::new(RefCell::new(state.clone())));
        let mut reader = Reader {
            cx,
            stream: self,
            state,
            blend: Blend {
                mask: false,
                mode: false,
                fill: 1.0,
                stroke: 1.0,
            },
            saved: Vec::new(),
            mark: None,
            met: HashSet::new(),
            shown: fonts::Met::new(),
            links: Vec::new(),
            transparent: false,
        };
        for item in read_loosely(&data, cx.doc.limits().nesting) {
            match item {
                Loose::Op(name, operands) => reader.op(&name, &operands),
                Loose::Image(dict, _) => reader.inline_image(dict),
            }
        }
        Parsed {
            links: reader.links,
            transparent: reader.transparent,
            resources: self.resources.clone(),
        }
    }

    /// Its node.
    pub(crate) fn node(self) -> Link<'a> {
        let asked = self.clone();
        let mut thing = Thing::new("PDContentStream");
        if let Some(num) = self.data.num {
            thing = thing.id(format!("{num} PDContentStream"));
        }
        thing
            .ask(move |name, cx| {
                let resources = asked.parse(cx).resources.clone();
                let names = match name {
                    "inheritedResourceNames" => resources.borrowed.borrow(),
                    "undefinedResourceNames" => resources.undefined.borrow(),
                    _ => return None,
                };
                Some(names.iter().cloned().collect::<Vec<_>>().join(",").into())
            })
            .links(move |cx| {
                // Each in an object of its own, as veraPDF has operators: the walk marks what one object links to all at
                // once and enters the last first, so of two uses of a font in one list the later would count.
                let apart = |link: &Link<'a>| {
                    let link = link.clone();
                    if link.id().is_none() {
                        return link;
                    }
                    Thing::new("Operator").links(move |_| vec![link.clone()]).link()
                };
                let mut out: Vec<Link<'a>> = self.parse(cx).links.iter().map(apart).collect();
                out.extend(self.resources.own.map(resource_names));
                out
            })
            .link()
    }
}

/// The names in a resource dictionary that have to be Unicode: its fonts' and its spot colours'.
fn resource_names(resources: Cos<'_>) -> Link<'_> {
    Thing::of("PDResources", &resources)
        .links(move |_| {
            let category = |kind: &str| resources.get(kind).filter(Cos::is_dict);
            let mut out: Vec<Link<'_>> = Vec::new();
            for font in category("Font")
                .map_or_default(|f| f.values())
                .into_iter()
                .filter_map(fonts::known)
            {
                out.extend(font.get("BaseFont").and_then(|n| unicode_name(&n)));
            }
            for name in category("ColorSpace").map_or_default(|c| c.keys()) {
                out.extend(Space::named(&resources, &name, false).map_or_default(|s| s.colorant_names()));
            }
            out
        })
        .link()
}

/// A name that has to be Unicode, when the value is a name.
pub(crate) fn unicode_name<'a>(value: &Cos<'a>) -> Option<Link<'a>> {
    named("CosUnicodeName", value)
}

/// The node of a type that extends `CosName` for a value that is a name.
fn named<'a>(kind: &'static str, value: &Cos<'a>) -> Option<Link<'a>> {
    value.object.name().map(|n| Rc::new(Name::new(kind, n)) as Link<'a>)
}

/// Whether a rule of any profile could fail on an operand. Contents hold millions of numbers and short strings, and
/// the limits are far from what they are, so most never become nodes.
fn suspect(object: &Object) -> bool {
    match &object.value {
        Value::Integer(i) => i.unsigned_abs() > 0x7FFF_0000,
        Value::Real(r) => r.abs() > 32_000.0 || (*r != 0.0 && r.abs() < 1e-30),
        Value::Name(name) => name.len() > 100,
        Value::String(bytes, form) => matches!(form, Written::Hex { odd, bad } if *odd || *bad) || bytes.len() > 32_000,
        Value::Array(items) => items.len() > 8000 || items.iter().any(suspect),
        Value::Dict(dict) => {
            dict.entries().len() > 4000 || dict.entries().iter().any(|(key, v)| key.len() > 100 || suspect(v))
        }
        Value::Null | Value::Bool(_) | Value::Reference(..) => false,
    }
}

/// The operators that are not looked at where the content may set no colours.
const COLOUR_OPERATORS: [&[u8]; 12] = [
    b"g", b"G", b"rg", b"RG", b"k", b"K", b"cs", b"CS", b"sc", b"SC", b"scn", b"SCN",
];

/// The operands of an operator that rules look at, which are the ones veraPDF expects of it, where it expects them.
fn linked<'o>(name: &[u8], operands: &'o [Object]) -> Vec<&'o Object> {
    let back = |places: &[usize], fits: fn(&Object) -> bool| {
        let places = places.iter().filter_map(|n| operands.len().checked_sub(*n));
        places
            .filter_map(|at| operands.get(at))
            .filter(|o| fits(o))
            .collect::<Vec<_>>()
    };
    let number = |o: &Object| o.number().is_some();
    let named = |o: &Object| o.name().is_some();
    let array = |o: &Object| o.array().is_some();
    let numbers = || operands.iter().filter(|o| number(o));
    match name {
        b"w" | b"M" | b"i" | b"Tc" | b"Tw" | b"TL" | b"Tz" | b"Ts" => back(&[1], number),
        b"J" | b"j" => back(&[1], |o| o.integer().is_some()),
        b"Td" | b"TD" | b"d0" => back(&[2, 1], number),
        b"d" => [back(&[2], array), back(&[1], number)].concat(),
        b"Tf" => [back(&[2], named), back(&[1], number)].concat(),
        b"Tj" | b"'" => back(&[1], |o| string(o).is_some()),
        b"\"" => [back(&[3, 2], number), back(&[1], |o| string(o).is_some())].concat(),
        b"TJ" => back(&[1], array),
        b"MP" | b"BMC" => back(&[1], named),
        b"BDC" | b"DP" => back(&[2], named),
        b"cm" | b"m" | b"l" | b"c" | b"v" | b"y" | b"re" | b"Tm" | b"d1" => operands
            .iter()
            .flat_map(|o| o.array().unwrap_or(std::slice::from_ref(o)))
            .filter(|o| number(o))
            .collect(),
        b"sc" | b"SC" => numbers().collect(),
        _ if COLOUR_OPERATORS.contains(&name) => numbers().chain(back(&[1], named)).collect(),
        _ => Vec::new(),
    }
}

/// A content being read.
struct Reader<'a, 'r> {
    cx: &'r Cx<'a>,
    stream: &'r Stream<'a>,
    state: State<'a>,
    blend: Blend,
    saved: Vec<(State<'a>, Blend)>,
    mark: Option<Rc<Mark<'a>>>,
    /// The nodes listed so far, by a key: the second use of a colour space adds nothing.
    met: HashSet<String>,
    /// The glyphs listed so far.
    shown: fonts::Met,
    links: Vec<Link<'a>>,
    transparent: bool,
}

impl<'a> Reader<'a, '_> {
    fn keep(&self, object: &Object) -> Cos<'a> {
        Cos {
            doc: self.cx.doc,
            num: None,
            object: self.cx.graphics.keep(object.clone()),
        }
    }

    /// An operand's node, if a rule could fail on it.
    fn operand(&mut self, object: &Object) {
        if suspect(object) {
            self.links.extend(cos::value(self.keep(object)));
        }
    }

    fn op(&mut self, name: &[u8], operands: &[Object]) {
        if self.state.colours || !COLOUR_OPERATORS.contains(&name) {
            for operand in linked(name, operands) {
                self.operand(operand);
            }
        }
        let last = operands.last().and_then(Object::name).map(latin1);
        let resources = &self.stream.resources;
        match name {
            b"d1" => self.state.colours = false,
            b"ri" if self.state.colours => {
                let intent = operands.last().map(|o| self.keep(o));
                self.links.extend(intent.and_then(|i| named("CosRenderingIntent", &i)));
            }
            b"gs" => {
                let Some(state) = last.and_then(|name| resources.get("ExtGState", &name)) else {
                    return;
                };
                self.state.apply(self.cx, &state);
                self.blend.apply(&state);
                self.once(format!("{:p}", state.object), |_| Some(ext_g_state(state)));
            }
            b"g" => self.device("DeviceGray", false),
            b"rg" => self.device("DeviceRGB", false),
            b"k" => self.device("DeviceCMYK", false),
            b"G" => self.device("DeviceGray", true),
            b"RG" => self.device("DeviceRGB", true),
            b"K" => self.device("DeviceCMYK", true),
            b"cs" | b"CS" if self.state.colours => {
                let space = last.and_then(|name| resources.space(&name));
                self.set_colour(space.as_ref(), name == b"CS");
            }
            b"scn" | b"SCN" if self.state.colours => self.colour_or_pattern(name == b"SCN", last),
            b"b" | b"B" | b"b*" | b"B*" => self.paint(true, true),
            b"f" | b"F" | b"f*" => self.paint(true, false),
            b"s" | b"S" => self.paint(false, true),
            b"sh" => {
                if self.state.colours
                    && let Some((shading, from)) =
                        last.and_then(|name| resources.find(&name, |r| Some((entry(r, "Shading", &name)?, *r))))
                {
                    self.once(format!("{:p}", shading.object), |_| {
                        Some(colour::shading(shading, Some(from)))
                    });
                }
                self.transparent |= self.blend.mask || self.blend.mode || self.blend.fill < 1.0;
            }
            b"Tr" => {
                let mode = operands.first().and_then(Object::integer);
                self.state.mode = mode.filter(|m| (0..=7).contains(m)).unwrap_or(0);
            }
            b"Tf" => {
                let name = operands.first().and_then(Object::name).map(latin1);
                self.state.font = name.and_then(|name| resources.font(self.cx, &name));
            }
            b"Tj" | b"'" | b"\"" | b"TJ" => self.show(operands),
            b"q" => {
                self.saved.push((self.state.clone(), self.blend.clone()));
                self.links
                    .push(Thing::new("Op_q_gsave").prop("nestingLevel", self.saved.len()).link());
            }
            b"Q" => {
                if let Some((state, blend)) = self.saved.pop() {
                    (self.state, self.blend) = (state, blend);
                }
            }
            b"Do" => self.x_object(last),
            b"BMC" => {
                self.mark = Some(Rc::new(Mark {
                    properties: None,
                    parent: self.mark.take(),
                }));
            }
            b"BDC" | b"DP" => self.marked(operands, name == b"BDC"),
            b"EMC" => self.mark = self.mark.take().and_then(|mark| mark.parent.clone()),
            b"w" | b"J" | b"j" | b"M" | b"d" | b"i" | b"cm" | b"m" | b"l" | b"c" | b"v" | b"y" | b"re" | b"h"
            | b"n" | b"W" | b"W*" | b"BT" | b"ET" | b"T*" | b"Tm" | b"Td" | b"TD" | b"Tz" | b"Tc" | b"TL" | b"Ts"
            | b"Tw" | b"ri" | b"cs" | b"CS" | b"scn" | b"SCN" | b"sc" | b"SC" | b"MP" | b"d0" | b"BX" | b"EX" => {}
            name => self
                .links
                .push(Thing::new("Op_Undefined").prop("name", latin1(name)).link()),
        }
    }

    /// List a node unless one of the same key is listed.
    fn once(&mut self, key: String, node: impl FnOnce(&Cx<'a>) -> Option<Link<'a>>) {
        if self.met.insert(key) {
            self.links.extend(node(self.cx));
        }
    }

    /// `g`, `rg` and `k`, and their stroking forms.
    fn device(&mut self, name: &'static str, stroke: bool) {
        if self.state.colours {
            let space = self.stream.resources.space(name).or_else(|| Space::device(name));
            self.set_colour(space.as_ref(), stroke);
        }
    }

    /// `scn` and `SCN`: in a pattern space, the last operand names the pattern.
    fn colour_or_pattern(&mut self, stroke: bool, last: Option<String>) {
        let resources = &self.stream.resources;
        let mut space = if stroke {
            self.state.stroke.clone()
        } else {
            self.state.fill.clone()
        };
        if let Some(pattern) = space.as_ref().filter(|s| s.is_pattern()) {
            let under = pattern.under();
            let set = if stroke {
                &mut self.state.under_stroke
            } else {
                &mut self.state.under_fill
            };
            *set = under;
            space = last.and_then(|name| resources.pattern(&name));
        }
        self.set_colour(space.as_ref(), stroke);
    }

    fn set_colour(&mut self, space: Option<&Space<'a>>, stroke: bool) {
        let set = if stroke {
            &mut self.state.stroke
        } else {
            &mut self.state.fill
        };
        *set = space.cloned();
        self.colour(space, true, false, 0);
    }

    /// List a colour space, and say whether painting with it is transparent.
    fn colour(&mut self, space: Option<&Space<'a>>, listed: bool, overprint: bool, opm: i64) -> bool {
        // veraPDF takes a colour space it cannot find for `DeviceGray`.
        let space = space.unwrap_or(&Space::Device("DeviceGray"));
        if let Space::Tiling(pattern) = space {
            let content = tiling(*pattern, &self.stream.resources, Some(&self.state));
            let node = tiling_node(*pattern, content.clone());
            if listed && self.met.insert(space.key()) {
                self.links.push(node);
            }
            return tiling_stream(pattern, &content).parse(self.cx).transparent;
        }
        if listed {
            self.once(format!("{} {opm} {overprint}", space.key()), |cx| {
                space.node(cx, overprint, opm)
            });
        }
        false
    }

    /// Paint with the fill or stroke colour, or both.
    fn paint(&mut self, fill: bool, stroke: bool) {
        let state = self.state.clone();
        self.transparent |= self.blend.mask || self.blend.mode;
        if fill {
            let blended = self.colour(state.fill.as_ref(), state.colours, state.overprint_fill, state.opm);
            self.transparent |= blended || self.blend.fill < 1.0;
        }
        if stroke {
            let blended = self.colour(state.stroke.as_ref(), state.colours, state.overprint_stroke, state.opm);
            self.transparent |= blended || self.blend.stroke < 1.0;
        }
    }

    fn show(&mut self, operands: &[Object]) {
        let strings: Vec<&[u8]> = match operands.first().map(|o| &o.value) {
            Some(Value::Array(items)) => items.iter().filter_map(string).collect(),
            _ => operands.first().and_then(string).into_iter().collect(),
        };
        if let Some(used) = self.state.font.clone() {
            let font = used.font;
            if fonts::is_type3(&font) {
                let procedures = char_procs(&font, &self.stream.resources, &self.state);
                if matches!(self.state.mode, 0..=2 | 4..=6) {
                    let shown: BTreeSet<u8> = strings.iter().flat_map(|s| s.iter().copied()).collect();
                    let names: Vec<String> = shown.into_iter().filter_map(|c| fonts::type3_name(&font, c)).collect();
                    let mut shown = procedures.iter().filter(|(name, _)| names.contains(name));
                    self.transparent |= shown.any(|(_, stream)| stream.parse(self.cx).transparent);
                }
                let mode = self.state.mode;
                self.once(format!("{:p} {mode}", font.object), |cx| {
                    Some(fonts::type3(
                        cx,
                        font,
                        mode,
                        procedures.into_iter().map(|(_, s)| s.node()).collect(),
                    ))
                });
            } else {
                let mode = self.state.mode;
                self.once(format!("{:p} {mode}", font.object), |cx| {
                    Some(fonts::font(cx, font, mode))
                });
            }
            let show = fonts::Show {
                font: &used,
                mode: self.state.mode,
                strings: &strings,
                mark: self.mark.as_ref(),
                owner: self.stream.owner,
            };
            self.links.extend(fonts::glyphs(self.cx, &show, &mut self.shown));
        }
        let (fills, strokes) = (self.state.fills(), self.state.strokes());
        if fills || strokes {
            self.paint(fills, strokes);
        }
    }

    fn marked(&mut self, operands: &[Object], opens: bool) {
        let properties = operands.last().and_then(|o| match &o.value {
            Value::Dict(_) => Some(self.keep(o)),
            Value::Name(name) => self
                .stream
                .resources
                .get("Properties", &latin1(name))
                .filter(Cos::is_dict),
            _ => None,
        });
        if let [.., tag, name] = operands
            && self.cx.flavour.part == 3
            && opens
            && tag.name() == Some(b"AF")
            && let Some(name) = name.name()
            && let Some(files) = self.stream.resources.get("Properties", &latin1(name))
        {
            interactive::associate(self.cx, &files);
        }
        if let Some(properties) = properties {
            self.once(format!("{:p}", properties.object), |_| cos::value(properties));
            if opens {
                self.links.extend(doc::lang(&properties));
            }
            self.links
                .extend(doc::string(&properties, "ActualText", "CosActualText"));
        }
        if opens {
            self.mark = Some(Rc::new(Mark {
                properties,
                parent: self.mark.take(),
            }));
        }
    }

    fn x_object(&mut self, name: Option<String>) {
        self.transparent |= self.blend.mask || self.blend.mode || self.blend.fill < 1.0;
        let known = |name: &str, r: &Cos<'a>| {
            let found = entry(r, "XObject", name)?;
            let kind = found.name_at("Subtype")?;
            matches!(kind.as_str(), "Image" | "Form" | "PS").then_some((found, kind, *r))
        };
        let resources = &self.stream.resources;
        let Some((object, kind, from)) = name.and_then(|name| resources.find(&name, |r| known(&name, r))) else {
            return;
        };
        match kind.as_str() {
            "Form" => {
                let form = Form::new(self.cx, object, resources, Some(self.state.clone()));
                self.transparent |= form.transparent(self.cx);
                self.links.push(form.node());
            }
            "Image" => {
                let masked = object.get("SMask").is_some_and(|m| m.is_stream());
                self.transparent |= masked || object.get("SMaskInData").and_then(|m| m.int()).is_some_and(|m| m > 0);
                let fill = self.state.fill.clone();
                let resources = resources.clone();
                self.once(format!("{:p}", object.object), |_| {
                    Some(image(Image {
                        kind: "PDXImage",
                        object,
                        from: Some(from),
                        resources,
                        fill,
                    }))
                });
            }
            _ => self.links.push(x_object("PDXObject", &object).link()),
        }
    }

    fn inline_image(&mut self, image: Dict) {
        self.transparent |= self.blend.mask || self.blend.mode || self.blend.fill < 1.0;
        let mask = matches!(image.get(b"ImageMask").map(|m| &m.value), Some(Value::Bool(true)));
        if !self.state.colours && !mask {
            return;
        }
        let dict = self.keep(&Object {
            value: Value::Dict(image),
            start: 0,
            end: 0,
        });
        if suspect(dict.object) {
            self.links.extend(cos::value(dict));
        }
        let space = if mask {
            self.state.fill.clone()
        } else {
            // veraPDF takes one that is missing or cannot be read for `DeviceGray`.
            Some(inline_space(&dict, &self.stream.resources).unwrap_or(Space::Device("DeviceGray")))
        };
        let filters = match dict.get("Filter") {
            Some(f) if f.object.array().is_some() => f.items(),
            other => other.into_iter().collect(),
        };
        self.links.push(
            x_object("PDInlineImage", &dict)
                .prop(
                    "Interpolate",
                    dict.get("Interpolate").and_then(|i| i.bool()).unwrap_or(false),
                )
                .prop("containsAlternates", dict.has("Alternates"))
                .prop("BitsPerComponent", dict.get("BitsPerComponent").and_then(|b| b.int()))
                .prop("isMask", false)
                .links(move |cx| {
                    let mut out: Vec<Link<'a>> = filters.iter().filter_map(|f| named("CosIIFilter", f)).collect();
                    out.extend(space.as_ref().and_then(|s| alone(cx, s)));
                    out.extend(dict.get("Intent").and_then(|i| named("CosRenderingIntent", &i)));
                    out
                })
                .link(),
        );
    }
}

fn string(object: &Object) -> Option<&[u8]> {
    match &object.value {
        Value::String(bytes, _) => Some(bytes),
        _ => None,
    }
}

/// An inline image's colour space: a name may be abbreviated, and is looked up in one resource dictionary at a time.
fn inline_space<'a>(dict: &Cos<'a>, resources: &Resources<'a>) -> Option<Space<'a>> {
    let written = dict.get("ColorSpace")?;
    let Some(name) = written.name() else {
        return resources
            .own
            .and_then(|own| Space::read(written, Some(own), false))
            .or_else(|| Space::read(written, resources.page, false));
    };
    let name = match name.as_str() {
        "G" => "DeviceGray",
        "RGB" => "DeviceRGB",
        "CMYK" => "DeviceCMYK",
        "I" => "Indexed",
        other => other,
    };
    if let Some(space) = resources.default_space(name) {
        return Some(space);
    }
    let named = resources.both().find_map(|r| Space::named(&r, name, false));
    named.or_else(|| Space::device(name))
}

/// The node of a colour space met outside a content's painting: a pattern there starts from nothing.
pub(crate) fn alone<'a>(cx: &Cx<'a>, space: &Space<'a>) -> Option<Link<'a>> {
    if let Space::Tiling(pattern) = space {
        return Some(tiling_node(*pattern, tiling(*pattern, &Resources::none(), None)));
    }
    space.node(cx, false, 0)
}

/// The resources and the starting state of a tiling pattern's content. The state is shared with the pattern's
/// siblings, and what one changes stays changed.
type Tile<'a> = (Rc<Resources<'a>>, Rc<RefCell<State<'a>>>);

fn tiling<'a>(pattern: Cos<'a>, resources: &Resources<'a>, state: Option<&State<'a>>) -> Tile<'a> {
    let own = resources.behind(&pattern);
    let initial = state.and_then(|s| s.initial.clone());
    let initial = initial.unwrap_or_else(|| Rc::new(RefCell::new(State::new(&own))));
    if let Some(state) = state {
        let mut start = initial.borrow_mut();
        if state.under_fill.is_some() {
            start.fill.clone_from(&state.under_fill);
        }
        if state.under_stroke.is_some() {
            start.stroke.clone_from(&state.under_stroke);
        }
    }
    if pattern.get("PaintType").and_then(|t| t.int()) == Some(2) {
        initial.borrow_mut().colours = false;
    }
    (own, initial)
}

fn tiling_stream<'a>(pattern: &Cos<'a>, (resources, state): &Tile<'a>) -> Stream<'a> {
    Stream {
        data: *pattern,
        owner: *pattern,
        resources: resources.clone(),
        state: Some(state.borrow().clone()),
    }
}

fn tiling_node<'a>(pattern: Cos<'a>, content: Tile<'a>) -> Link<'a> {
    Thing::of("PDTilingPattern", &pattern)
        .links(move |_| {
            let stream = pattern.is_stream().then(|| tiling_stream(&pattern, &content).node());
            stream.into_iter().collect()
        })
        .link()
}

/// The contents of a Type 3 font's glyphs, by name.
fn char_procs<'a>(font: &Cos<'a>, resources: &Resources<'a>, state: &State<'a>) -> Vec<(String, Stream<'a>)> {
    let shared = resources.behind(font);
    let Some(procedures) = font.get("CharProcs").filter(Cos::is_dict) else {
        return Vec::new();
    };
    let streams = procedures.keys().into_iter().filter_map(|name| {
        let data = procedures.get(&name).filter(Cos::is_stream)?;
        let resources = if data.has("Resources") {
            shared.behind(&data)
        } else {
            shared.clone()
        };
        Some((
            name,
            Stream {
                data,
                owner: *font,
                resources,
                state: Some(state.clone()),
            },
        ))
    });
    streams.collect()
}

/// A form being painted.
#[derive(Clone)]
pub(crate) struct Form<'a> {
    stream: Stream<'a>,
    /// Its own blending colour space, when that differs from the one around it.
    blending: Option<Space<'a>>,
}

impl<'a> Form<'a> {
    /// The form `object` painted where `resources` and `state` hold; an annotation's appearance has no state.
    pub(crate) fn new(cx: &Cx<'a>, object: Cos<'a>, resources: &Resources<'a>, state: Option<State<'a>>) -> Self {
        let resources = resources.behind(&object);
        let isolated = |g: &Cos<'a>| g.get("I").and_then(|i| i.bool()) == Some(true);
        let group = group(&object).filter(is_transparency).filter(isolated);
        let own = group.and_then(|g| Space::read(g.get("CS")?, None, false));
        let around = cx.graphics.blending.borrow();
        let blending = own.filter(|own| !around.as_ref().is_some_and(|around| own.is_covered_by(around)));
        Self {
            stream: Stream {
                data: object,
                owner: object,
                resources,
                state,
            },
            blending,
        }
    }

    /// Whether painting it is transparent: it is a transparency group, or its content is transparent.
    pub(crate) fn transparent(&self, cx: &Cx<'a>) -> bool {
        // The content is read even when the answer is known: the walk counts on what reading it registers.
        let content = self.stream.parse(cx).transparent;
        content || group(&self.stream.data).is_some_and(|g| is_transparency(&g))
    }

    pub(crate) fn node(self) -> Link<'a> {
        let object = self.stream.data;
        x_object("PDXForm", &object)
            .prop("Subtype2", object.name_at("Subtype2"))
            .prop("containsPS", object.has("PS"))
            .prop("containsRef", object.has("Ref"))
            .links(move |cx| {
                let around = cx.graphics.blending.borrow().clone();
                let mut out: Vec<Link<'a>> = self
                    .blending
                    .clone()
                    .map(|own| blending(Some(own)))
                    .into_iter()
                    .collect();
                out.push(self.stream.clone().node());
                if let Some(own) = &self.blending {
                    out.push(blending(around));
                    cx.graphics.blending.replace(Some(own.clone()));
                }
                out.extend(group(&object).map(|g| group_node(g, self.stream.resources.own)));
                out
            })
            .link()
    }
}

/// The `/Group` of a page or a form.
fn group<'a>(of: &Cos<'a>) -> Option<Cos<'a>> {
    of.get("Group").filter(Cos::is_dict)
}

fn is_transparency(group: &Cos<'_>) -> bool {
    group.name_at("S").as_deref() == Some("Transparency")
}

fn group_node<'a>(group: Cos<'a>, resources: Option<Cos<'a>>) -> Link<'a> {
    Thing::of("PDGroup", &group)
        .prop("S", group.name_at("S"))
        .links(move |cx| {
            let space = group.get("CS").and_then(|s| Space::read(s, resources, false));
            space.and_then(|s| alone(cx, &s)).into_iter().collect()
        })
        .link()
}

/// The blending colour space the objects after it are painted in; being asked for its type puts it in force.
fn blending(space: Option<Space<'_>>) -> Link<'_> {
    Thing::new("TransparencyColorSpace")
        .ask(move |name, cx| {
            (name == "colorSpaceType").then(|| {
                cx.graphics.blending.replace(space.clone());
                space.as_ref().and_then(Space::type_name).into()
            })
        })
        .link()
}

/// What every external object says of itself.
fn x_object<'a>(kind: &'static str, object: &Cos<'a>) -> Thing<'a> {
    Thing::of(kind, object)
        .prop("Subtype", object.name_at("Subtype"))
        .prop("containsOPI", object.has("OPI"))
        .prop("containsSMask", object.has("SMask"))
}

/// An image, and where it was found.
struct Image<'a> {
    /// `PDXImage`, or the type of a mask.
    kind: &'static str,
    object: Cos<'a>,
    /// The resource dictionary that named it, for the names in its colour space.
    from: Option<Cos<'a>>,
    resources: Rc<Resources<'a>>,
    /// The fill colour space, which an image mask is painted in.
    fill: Option<Space<'a>>,
}

fn image(image: Image<'_>) -> Link<'_> {
    let object = image.object;
    x_object(image.kind, &object)
        .prop(
            "Interpolate",
            object.get("Interpolate").and_then(|i| i.bool()).unwrap_or(false),
        )
        .prop("containsAlternates", object.has("Alternates"))
        .prop("BitsPerComponent", object.get("BitsPerComponent").and_then(|b| b.int()))
        .prop("isMask", image.kind == "PDMaskImage")
        .links(move |cx| image.links(cx))
        .link()
}

impl<'a> Image<'a> {
    fn links(&self, cx: &Cx<'a>) -> Vec<Link<'a>> {
        let filters = match self.object.get("Filter") {
            Some(f) if f.object.array().is_some() => f.items(),
            other => other.into_iter().collect(),
        };
        let jpx = filters.iter().any(|f| f.object.name() == Some(b"JPXDecode"));
        // As the file holds it: veraPDF undoes no filter in front of it.
        let jpx = jpx.then(|| {
            let data = self.object.num.and_then(|num| cx.doc.raw_stream(num));
            Jpeg2000::read(data.unwrap_or_default())
        });
        let mut out: Vec<Link<'a>> = Vec::new();
        if self.kind == "PDXImage" {
            out.extend(self.space(jpx.as_ref()).and_then(|s| alone(cx, &s)));
        }
        if self.kind != "PDSMaskImage" {
            let other = |object, kind| {
                image(Image {
                    kind,
                    object,
                    from: self.from,
                    resources: self.resources.clone(),
                    fill: self.fill.clone(),
                })
            };
            for alternate in self.object.dicts("Alternates") {
                let found = alternate.get("Image").filter(Cos::is_stream);
                out.extend(found.map(|object| other(object, "PDXImage")));
            }
        }
        if self.kind != "PDMaskImage" {
            out.extend(self.object.get("Intent").and_then(|i| named("CosRenderingIntent", &i)));
        }
        out.extend(jpx.map(|jpx| jpx.node(self.object.has("ColorSpace"))));
        for (key, kind) in [("SMask", "PDSMaskImage"), ("Mask", "PDMaskImage")] {
            if self.kind == "PDXImage" || (self.kind == "PDMaskImage" && key == "SMask") {
                let mask = self.object.get(key).filter(Cos::is_stream);
                out.extend(mask.map(|object| {
                    image(Image {
                        kind,
                        object,
                        from: None,
                        resources: self.resources.clone(),
                        fill: None,
                    })
                }));
            }
        }
        out
    }

    /// The colour space it is painted in: its own, else the one in its JPEG 2000 data.
    fn space(&self, jpx: Option<&Jpeg2000<'a>>) -> Option<Space<'a>> {
        if self.object.get("ImageMask").and_then(|m| m.bool()) == Some(true) {
            return self.fill.clone();
        }
        let written = self.object.get("ColorSpace");
        let single = written
            .filter(|w| w.object.array().is_some_and(|a| a.len() == 1))
            .and_then(|w| w.at(0));
        if let Some(name) = written.and_then(|w| w.name()).or_else(|| single.and_then(|s| s.name())) {
            return self.resources.space(&name);
        }
        let array = written.filter(|w| w.object.array().is_some());
        let own = match array {
            Some(array) => Space::read(array, self.from, false),
            None => jpx.and_then(|j| j.space.clone()),
        }?;
        let Space::Device(name) = own else {
            return Some(own);
        };
        self.resources.default_space(name).or(Some(own))
    }
}

/// What the header boxes of JPEG 2000 data say, as veraPDF reads them.
struct Jpeg2000<'a> {
    channels: i64,
    depth: i64,
    /// Whether there is a Bits Per Component box.
    depths: bool,
    specifications: usize,
    approximate: usize,
    method: i64,
    enumerated: Option<i64>,
    space: Option<Space<'a>>,
}

impl<'a> Jpeg2000<'a> {
    fn read(data: &[u8]) -> Self {
        let mut out = Self {
            channels: 0,
            depth: 0,
            depths: false,
            specifications: 0,
            approximate: 0,
            method: 0,
            enumerated: None,
            space: None,
        };
        let head = jpx::head(data);
        // The one box whose approximation is 1 is the one that counts, else the only box.
        let mut chosen: Option<(u8, &[u8])> = None;
        for (kind, content) in &head {
            match (kind, content) {
                (b"ihdr", [_, _, _, _, _, _, _, _, high, low, depth, ..]) => {
                    out.channels = i64::from(u16::from_be_bytes([*high, *low]));
                    // A depth of 255 says the depths vary; veraPDF reads the byte with its sign.
                    out.depth = i64::from(depth.cast_signed()) + 1;
                }
                (b"bpcc", _) => out.depths = true,
                (b"colr", [method, _, approx, rest @ ..]) => {
                    out.specifications += 1;
                    if *approx == 1 {
                        out.approximate += 1;
                    }
                    if (*approx == 1 && out.approximate == 1) || chosen.is_none() {
                        chosen = Some((*method, rest));
                    }
                }
                _ => {}
            }
        }
        if out.approximate > 0 || out.specifications == 1 {
            let (method, rest) = chosen.unwrap_or_default();
            out.method = i64::from(method);
            let number = rest
                .first_chunk::<4>()
                .map(|b| u32::from_be_bytes(*b))
                .filter(|_| method == 1);
            out.enumerated = number.map(i64::from);
            out.space = match (method, number) {
                (1, Some(12)) => Space::device("DeviceCMYK"),
                (1, Some(14)) => Some(Space::Cie("Lab", None)),
                (1, Some(17)) => Some(Space::embedded(1, None)),
                (1, Some(16 | 18 | 20 | 21 | 24)) => Some(Space::embedded(3, None)),
                (2, _) => colour::profile_components(rest).map(|n| Space::embedded(n, Some(rest.to_vec()))),
                _ => None,
            };
        }
        out
    }

    fn node(&self, coloured: bool) -> Link<'a> {
        Thing::new("JPEG2000")
            .prop("nrColorChannels", self.channels)
            .prop("nrColorSpaceSpecs", self.specifications)
            .prop("nrColorSpacesWithApproxField", self.approximate)
            .prop("colrMethod", self.method)
            .prop("colrEnumCS", self.enumerated)
            .prop("bitDepth", self.depth)
            .prop("bpccBoxPresent", self.depths)
            .prop("hasColorSpace", coloured)
            .link()
    }
}

/// An extended graphics state.
fn ext_g_state(state: Cos<'_>) -> Link<'_> {
    // A value that is no number fails the rules on it.
    let alpha = |key: &str| Val::from(state.get(key).map(|a| a.object.number().unwrap_or(2.0)));
    let mut thing = Thing::of("PDExtGState", &state)
        .prop("ca", alpha("ca"))
        .prop("CA", alpha("CA"));
    for (property, key) in [
        ("containsTR", "TR"),
        ("containsTR2", "TR2"),
        ("containsHTP", "HTP"),
        ("containsHTO", "HTO"),
        ("containsSMask", "SMask"),
        ("containsBM", "BM"),
    ] {
        thing = thing.prop(property, state.has(key));
    }
    for (property, key) in [
        ("TR2NameValue", "TR2"),
        ("SMaskNameValue", "SMask"),
        ("BMNameValue", "BM"),
    ] {
        thing = thing.prop(property, state.name_at(key));
    }
    thing
        .links(move |cx| {
            let screen = state
                .get("HT")
                .filter(|h| h.object.name().is_some() || h.object.dict().is_some());
            let mut out: Vec<Link<'_>> = screen.map(|h| halftone(h, None)).into_iter().collect();
            let mode = state.get("BM").and_then(|mode| match mode.object.value {
                Value::Array(_) if cx.flavour.part != 4 => mode.items().into_iter().find(|m| m.object.name().is_some()),
                _ => Some(mode),
            });
            out.extend(mode.and_then(|m| named("CosBM", &m)));
            out.extend(state.get("RI").and_then(|r| named("CosRenderingIntent", &r)));
            for key in ["TR", "TR2"] {
                let functions = state.get(key).map(|f| if f.is_stream() { vec![f] } else { f.items() });
                out.extend(
                    functions
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|f| colour::function(Some(f))),
                );
            }
            out
        })
        .link()
}

/// A halftone, or one ink's in a halftone of type 5.
fn halftone<'a>(value: Cos<'a>, colorant: Option<String>) -> Link<'a> {
    let default = value.object.name() == Some(b"Default");
    let kind = if default {
        Some(1)
    } else {
        value.get("HalftoneType").and_then(|t| t.int())
    };
    let named = value.get("HalftoneName").and_then(|n| n.text());
    let transfer = value
        .get("TransferFunction")
        .map(|t| t.name().unwrap_or_else(|| "a function".to_owned()));
    Thing::of("PDHalftone", &value)
        .prop("HalftoneType", kind)
        .prop("HalftoneName", if default { None } else { value.name().or(named) })
        .prop("TransferFunction", transfer)
        .prop("colorantName", colorant)
        .links(move |_| {
            let mut out: Vec<Link<'a>> = colour::function(value.get("TransferFunction")).into_iter().collect();
            if kind == Some(5) {
                for key in value.keys() {
                    let ink = value.get(&key).filter(|v| v.object.dict().is_some());
                    out.extend(ink.map(|v| halftone(v, Some(key))));
                }
            }
            out
        })
        .link()
}

pub(crate) fn page<'a>(cx: &Cx<'a>, page: &Page<'a>) -> Link<'a> {
    let value = Cos {
        doc: cx.doc,
        num: (page.num != 0).then_some(page.num),
        object: page.object,
    };
    let resources = Resources::of_page(page, cx);
    let boxes: Vec<Cos<'a>> = ["MediaBox", "CropBox", "BleedBox", "TrimBox", "ArtBox"]
        .iter()
        .filter_map(|key| Cos::new(cx.doc, page.get(key.as_bytes())?))
        .filter(|b| b.object.array().is_some())
        .collect();
    let content = value
        .get("Contents")
        .filter(|c| c.is_stream() || c.object.array().is_some());
    let content = content.map(|data| Stream {
        data,
        owner: value,
        resources: resources.clone(),
        state: None,
    });
    let own = group(&value).and_then(|g| Space::read(g.get("CS")?, None, false));
    let around = own
        .clone()
        .filter(|_| group(&value).is_some_and(|g| is_transparency(&g)));
    let intents = (cx.flavour.part == 4).then_some(value);
    let (read, blend, drawn) = (content.clone(), around.clone(), resources.clone());
    Thing::of("PDPage", &value)
        .prop("containsAA", value.has("AA"))
        .prop("containsPresSteps", value.has("PresSteps"))
        .prop("containsGroupCS", own.is_some())
        .prop("outputColorSpace", intents.and_then(|v| doc::output_colour_space(&v)))
        .ask(move |name, cx| {
            (name == "containsTransparency").then(|| {
                cx.graphics.blending.replace(blend.clone());
                let content = read.as_ref().is_some_and(|c| c.parse(cx).transparent);
                let annotations = value.dicts("Annots");
                let drawn = |any, a| interactive::is_transparent(cx, a, &drawn) || any;
                annotations.iter().fold(content, drawn).into()
            })
        })
        .links(move |cx| {
            let mut out: Vec<Link<'a>> = intents.and_then(|v| doc::output_intents(&v)).into_iter().collect();
            out.extend(interactive::additional_actions(&value, "Page"));
            out.extend(around.clone().map(|own| blending(Some(own))));
            out.extend(content.clone().map(Stream::node));
            // Made only here: pages may share them, and all pages wait at once.
            let annotations = value.dicts("Annots").into_iter();
            out.extend(annotations.map(|a| interactive::annotation(cx, a, &resources)));
            if let Some(own) = &around {
                out.push(blending(None));
                cx.graphics.blending.replace(Some(own.clone()));
            }
            out.extend(group(&value).map(|g| group_node(g, resources.page)));
            out.extend(boxes.iter().map(|b| {
                Rc::new(Tree {
                    kind: "CosBBox",
                    value: *b,
                }) as Link<'a>
            }));
            out.extend(resources.page.map(resource_names));
            out
        })
        .link()
}
