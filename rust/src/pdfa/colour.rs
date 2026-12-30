//! The colour spaces, shadings and functions of the model.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::cos::{self, Cos, latin1};
use super::doc::Profile;
use super::graphics::{alone, unicode_name};
use super::{Cx, Link, Thing};
use crate::document::{Document, Object, Value};

/// A colour space that is made of others, and the resources their names are looked up in.
#[derive(Clone, Copy)]
pub(crate) struct Special<'a> {
    array: Cos<'a>,
    resources: Option<Cos<'a>>,
    /// Whether it stands in for a device space, whose name then means the device space itself.
    default: bool,
}

/// An `ICCBased` colour space, written in the file or found in JPEG 2000 data.
pub(crate) struct Icc<'a> {
    array: Option<Cos<'a>>,
    stream: Option<Cos<'a>>,
    embedded: Option<Vec<u8>>,
    components: i64,
}

impl Icc<'_> {
    fn profile(&self) -> Option<Profile> {
        let data = self
            .embedded
            .as_ref()
            .map(|data| Profile::of(data, Some(self.components)));
        self.stream.as_ref().map(Profile::read).or(data)
    }

    /// The object its profile is, as veraPDF writes one.
    fn indirect(&self) -> Option<String> {
        self.stream.and_then(|s| s.num).map(|num| format!("{num} 0"))
    }
}

/// A colour space.
#[derive(Clone)]
pub(crate) enum Space<'a> {
    Device(&'static str),
    /// `CalGray`, `CalRGB` or `Lab`, which no rule is on.
    Cie(&'static str, Option<Cos<'a>>),
    Icc(Rc<Icc<'a>>),
    Separation(Special<'a>),
    DeviceN(Special<'a>),
    Indexed(Special<'a>),
    /// The `Pattern` space itself, and the one under it.
    Pattern(Option<Rc<Space<'a>>>),
    Tiling(Cos<'a>),
    /// A shading pattern, and the resources that named it.
    Shading(Cos<'a>, Option<Cos<'a>>),
}

/// The name of the colour space that stands in for the device space `name` in `resources`, if it is there.
pub(crate) fn default_name(resources: &Cos<'_>, name: &str) -> Option<&'static str> {
    let default = match name {
        "DeviceGray" => "DefaultGray",
        "DeviceRGB" => "DefaultRGB",
        "DeviceCMYK" => "DefaultCMYK",
        _ => return None,
    };
    let there = resources.get("ColorSpace")?.get(default)?.object.value != Value::Null;
    there.then_some(default)
}

/// Colour spaces that name each other are followed this far.
const DEPTH: usize = 32;

impl<'a> Space<'a> {
    /// The device space `name`, or the `Pattern` space.
    pub(crate) fn device(name: &str) -> Option<Self> {
        Some(match name {
            "DeviceGray" => Self::Device("DeviceGray"),
            "DeviceRGB" => Self::Device("DeviceRGB"),
            "DeviceCMYK" => Self::Device("DeviceCMYK"),
            "Pattern" => Self::Pattern(None),
            _ => return None,
        })
    }

    /// The colour space of JPEG 2000 data.
    pub(crate) fn embedded(components: i64, profile: Option<Vec<u8>>) -> Self {
        Self::Icc(Rc::new(Icc {
            array: None,
            stream: None,
            embedded: profile,
            components,
        }))
    }

    /// The colour space `name` in `resources`, or the device space of that name.
    pub(crate) fn named(resources: &Cos<'a>, name: &str, default: bool) -> Option<Self> {
        Self::named_at(resources, name, default, 0)
    }

    fn named_at(resources: &Cos<'a>, name: &str, default: bool, depth: usize) -> Option<Self> {
        match Self::listed(resources, name) {
            Some(found) => Self::read_at(found, Some(*resources), default, depth + 1),
            None => Self::from_name(name, Some(*resources), default, depth),
        }
    }

    /// What `resources` have for the colour space `name`.
    fn listed(resources: &Cos<'a>, name: &str) -> Option<Cos<'a>> {
        let listed = resources.get("ColorSpace")?.get(name);
        listed.filter(|c| c.object.value != Value::Null)
    }

    fn from_name(name: &str, resources: Option<Cos<'a>>, default: bool, depth: usize) -> Option<Self> {
        if let Some(resources) = resources.filter(|_| !default)
            && let Some(instead) = default_name(&resources, name)
        {
            return Self::named_at(&resources, instead, true, depth);
        }
        Self::device(name).or_else(|| {
            let found = Self::listed(&resources?, name)?;
            Self::read_at(found, resources, false, depth + 1)
        })
    }

    /// The colour space, or the pattern, a value describes.
    pub(crate) fn read(value: Cos<'a>, resources: Option<Cos<'a>>, default: bool) -> Option<Self> {
        Self::read_at(value, resources, default, 0)
    }

    fn read_at(value: Cos<'a>, resources: Option<Cos<'a>>, default: bool, depth: usize) -> Option<Self> {
        if depth > DEPTH {
            return None;
        }
        if let Some(name) = value.name() {
            return Self::from_name(&name, resources, default, depth);
        }
        if value.object.dict().is_some() {
            return match value.get("PatternType").and_then(|t| t.int()) {
                Some(1) => Some(Self::Tiling(value)),
                Some(2) => Some(Self::Shading(value, resources)),
                _ => None,
            };
        }
        let first = value.at(0)?;
        if value.object.array().is_some_and(|a| a.len() == 1) {
            return Self::read_at(first, resources, default, depth + 1);
        }
        let special = Special {
            array: value,
            resources,
            default,
        };
        Some(match first.name()?.as_str() {
            "CalGray" => Self::Cie("CalGray", Some(value)),
            "CalRGB" => Self::Cie("CalRGB", Some(value)),
            "Lab" => Self::Cie("Lab", Some(value)),
            "ICCBased" => {
                let stream = value.at(1).filter(Cos::is_stream);
                let components = stream.and_then(|s| s.get("N")?.int()).unwrap_or(-1);
                Self::Icc(Rc::new(Icc {
                    array: Some(value),
                    stream,
                    embedded: None,
                    components,
                }))
            }
            "Separation" => Self::Separation(special),
            "DeviceN" => Self::DeviceN(special),
            "Indexed" => Self::Indexed(Special {
                default: false,
                ..special
            }),
            "Pattern" => {
                let under = value.at(1).and_then(|u| Self::read_at(u, resources, false, depth + 1));
                Self::Pattern(under.map(Rc::new))
            }
            "CalCMYK" => return Self::from_name("DeviceCMYK", resources, default, depth),
            _ => return None,
        })
    }

    pub(crate) fn is_pattern(&self) -> bool {
        matches!(self, Self::Pattern(_) | Self::Tiling(_) | Self::Shading(..))
    }

    /// The space under a `Pattern` space.
    pub(crate) fn under(&self) -> Option<Self> {
        match self {
            Self::Pattern(under) => under.as_deref().cloned(),
            _ => None,
        }
    }

    /// The object it was read from.
    fn object(&self) -> Option<Cos<'a>> {
        match self {
            Self::Icc(icc) => icc.array,
            Self::Cie(_, array) => *array,
            Self::Separation(s) | Self::DeviceN(s) | Self::Indexed(s) => Some(s.array),
            Self::Tiling(value) | Self::Shading(value, _) => Some(*value),
            Self::Device(_) | Self::Pattern(_) => None,
        }
    }

    /// What tells it from another colour space of the same document.
    pub(crate) fn key(&self) -> String {
        match (self, self.object()) {
            (_, Some(object)) => format!("{:p}", object.object),
            (Self::Device(name) | Self::Cie(name, _), _) => (*name).to_owned(),
            _ => format!("Pattern {}", self.under().map_or_default(|u| u.key())),
        }
    }

    /// Its type as a blending colour space's: a profile goes by its own colour space.
    pub(crate) fn type_name(&self) -> Option<String> {
        Some(match self {
            Self::Device(name) | Self::Cie(name, _) => (*name).to_owned(),
            Self::Icc(icc) => return icc.profile().and_then(|p| p.space),
            Self::Separation(_) => "Separation".to_owned(),
            Self::DeviceN(_) => "DeviceN".to_owned(),
            Self::Indexed(_) => "Indexed".to_owned(),
            Self::Pattern(_) | Self::Tiling(_) | Self::Shading(..) => "Pattern".to_owned(),
        })
    }

    /// Whether a group in this device space adds nothing inside one in `around`, which defines the same colours.
    pub(crate) fn is_covered_by(&self, around: &Self) -> bool {
        let Self::Device(name) = self else {
            return false;
        };
        let components = match around {
            Self::Icc(icc) => icc.components,
            _ => 0,
        };
        match *name {
            "DeviceRGB" => components == 3 || matches!(around, Self::Cie("CalRGB" | "Lab", _)),
            "DeviceGray" => components == 1 || matches!(around, Self::Cie("CalGray", _)),
            _ => components == 4,
        }
    }

    /// The names of its inks, which have to be Unicode.
    pub(crate) fn colorant_names(&self) -> Vec<Link<'a>> {
        let names = match self {
            Self::Separation(s) => s.array.at(1).into_iter().collect(),
            Self::DeviceN(s) => s.array.at(1).map_or_default(|n| n.items()),
            _ => Vec::new(),
        };
        names.iter().filter_map(unicode_name).collect()
    }

    /// Its node; a tiling pattern's is made where its content's resources are known.
    pub(crate) fn node(&self, cx: &Cx<'a>, overprint: bool, opm: i64) -> Option<Link<'a>> {
        Some(match self {
            Self::Device(name) => Thing::new(match *name {
                "DeviceGray" => "PDDeviceGray",
                "DeviceRGB" => "PDDeviceRGB",
                _ => "PDDeviceCMYK",
            })
            .link(),
            Self::Icc(icc) => icc_based(icc.clone(), overprint, opm),
            Self::Separation(s) => separation(cx, *s),
            Self::DeviceN(s) => device_n(cx, *s),
            Self::Indexed(s) => {
                let s = *s;
                s.thing(cx, "PDIndexed")
                    .links(move |cx| s.other_node(cx, 1).into_iter().collect())
                    .link()
            }
            Self::Shading(pattern, resources) => {
                let (pattern, resources) = (*pattern, *resources);
                Thing::of("PDShadingPattern", &pattern)
                    .links(move |_| {
                        let found = pattern.get("Shading").filter(|s| s.object.dict().is_some());
                        found.map(|s| shading(s, resources)).into_iter().collect()
                    })
                    .link()
            }
            Self::Cie(..) | Self::Pattern(_) | Self::Tiling(_) => return None,
        })
    }
}

impl<'a> Special<'a> {
    /// Its node, entered once. One that is no object of its own has to be told by all its rules depend on: through names in
    /// the resources it can lead back to itself, or to others many times over.
    fn thing(&self, cx: &Cx<'a>, kind: &'static str) -> Thing<'a> {
        let thing = Thing::of(kind, &self.array);
        if self.array.num.is_some() {
            return thing;
        }
        let resources = self.resources.map(|r| std::ptr::from_ref(r.object));
        let blending = cx.graphics.blending.borrow().as_ref().map(Space::key);
        let default = self.default;
        thing.id(format!(
            "{:p} {resources:?} {default} {blending:?} {kind}",
            self.array.object
        ))
    }

    /// The colour space at `place` of the array, as a node: veraPDF takes one it cannot read for `DeviceGray`.
    fn other_node(&self, cx: &Cx<'a>, place: usize) -> Option<Link<'a>> {
        alone(cx, &self.other(place).unwrap_or(Space::Device("DeviceGray")))
    }

    /// The colour space at `place` of the array.
    fn other(&self, place: usize) -> Option<Space<'a>> {
        Space::read(self.array.at(place)?, self.resources, self.default)
    }
}

fn icc_based(icc: Rc<Icc<'_>>, overprint: bool, opm: i64) -> Link<'_> {
    let kind = if icc.components == 4 {
        "PDICCBasedCMYK"
    } else {
        "PDICCBased"
    };
    let mut thing = Thing::new(kind);
    if let Some(num) = icc.array.and_then(|a| a.num) {
        thing = thing.id(format!("{num} {kind} {opm} {overprint}"));
    }
    let asked = icc.clone();
    thing
        .prop("nrComponents", icc.components)
        .prop("OPM", opm)
        .prop("overprintFlag", overprint)
        .prop("ICCProfileIndirect", icc.indirect())
        .ask(move |name, cx| {
            let around = || match &*cx.graphics.blending.borrow() {
                Some(Space::Icc(icc)) => Some(icc.clone()),
                _ => None,
            };
            Some(match name {
                "ICCProfileMD5" => asked.profile().and_then(|p| p.id).into(),
                "currentTransparencyProfileIndirect" => around().and_then(|icc| icc.indirect()).into(),
                "currentTransparencyICCProfileMD5" => around().and_then(|icc| icc.profile()?.id).into(),
                _ => return None,
            })
        })
        .links(move |_| {
            let mut out = Vec::new();
            if let Some(profile) = icc.profile() {
                let mut node = profile.node("ICCInputProfile");
                // The rules on a profile look at the profile alone.
                if let Some(num) = icc.stream.and_then(|s| s.num) {
                    node = node.id(format!("{num} ICCInputProfile"));
                }
                out.push(node.link());
            }
            out
        })
        .link()
}

/// How many components a profile's colour space has, by the signature in its header.
pub(crate) fn profile_components(profile: &[u8]) -> Option<i64> {
    Some(match profile.get(16..20)? {
        b"GRAY" => 1,
        b"XYZ " | b"Lab " | b"Luv " | b"YCbr" | b"Yxy " | b"RGB " | b"HSV " | b"HLS " | b"CMY " => 3,
        b"CMYK" => 4,
        [digit, b'C', b'L', b'R'] => i64::from(char::from(*digit).to_digit(16).filter(|d| *d > 1)?),
        _ => return None,
    })
}

/// The first definition met of each spot colour, and the names of those another definition was met of.
#[derive(Default)]
pub(crate) struct Separations<'a> {
    first: HashMap<String, Special<'a>>,
    inconsistent: HashSet<String>,
}

/// A spot colour's node; making it is what registers its definition.
fn separation<'a>(cx: &Cx<'a>, space: Special<'a>) -> Link<'a> {
    let name = space
        .array
        .at(1)
        .and_then(|n| n.name().or_else(|| n.text()))
        .unwrap_or_default();
    {
        let met = &mut *cx.graphics.separations.borrow_mut();
        let first = *met.first.entry(name.clone()).or_insert(space);
        if !std::ptr::eq(first.array.object, space.array.object) && !same_ink(&first, &space) {
            met.inconsistent.insert(name.clone());
        }
    }
    space
        .thing(cx, "PDSeparation")
        .prop("name", name.clone())
        .ask(move |property, cx| {
            let consistent = || !cx.graphics.separations.borrow().inconsistent.contains(&name);
            (property == "areTintAndAlternateConsistent").then(|| consistent().into())
        })
        .links(move |cx| {
            let mut out: Vec<Link<'a>> = function(space.array.at(3)).into_iter().collect();
            out.extend(space.other_node(cx, 2));
            out.extend(Space::Separation(space).colorant_names());
            out
        })
        .link()
}

/// Whether two definitions have the same alternate colour space and tint transform.
fn same_ink(left: &Special<'_>, right: &Special<'_>) -> bool {
    let alternate = match (left.other(2), right.other(2)) {
        (Some(l), Some(r)) => match (l.object(), r.object()) {
            (Some(l), Some(r)) => same(&l, &r, 0),
            (None, None) => l.key() == r.key(),
            _ => false,
        },
        // veraPDF has no verdict on a file with a spot colour it cannot read the alternate of.
        _ => false,
    };
    alternate
        && match (left.array.at(3), right.array.at(3)) {
            (Some(l), Some(r)) => same(&l, &r, 0),
            (l, r) => l.is_none() && r.is_none(),
        }
}

/// Whether two values of a document are the same as [`same`] compares them; none is the same as none.
pub(crate) fn same_value(doc: &Document, left: &Object, right: &Object, depth: usize) -> bool {
    match (Cos::new(doc, left), Cos::new(doc, right)) {
        (Some(l), Some(r)) => same(&l, &r, depth),
        (l, r) => l.is_none() && r.is_none(),
    }
}

/// Whether two values are the same as veraPDF compares them: references followed, an integer never a real, and streams
/// by their data as stored, whatever its filters.
fn same(left: &Cos<'_>, right: &Cos<'_>, depth: usize) -> bool {
    if std::ptr::eq(left.object, right.object) || depth > 64 {
        return true;
    }
    match (&left.object.value, &right.object.value) {
        (Value::Array(lefts), Value::Array(rights)) => {
            let same = |(l, r): (&Object, &Object)| same_value(left.doc, l, r, depth + 1);
            lefts.len() == rights.len() && lefts.iter().zip(rights).all(same)
        }
        (Value::Dict(_), Value::Dict(_)) => {
            let stream = left.is_stream();
            if stream != right.is_stream() {
                return false;
            }
            let keys = |of: &Cos<'_>| {
                let mut keys = of.keys();
                keys.retain(|key| !stream || !matches!(key.as_str(), "Filter" | "DecodeParms" | "Length"));
                keys.sort();
                keys.dedup();
                keys
            };
            let raw = |of: &Cos<'_>| of.num.and_then(|num| of.doc.raw_stream(num)).map(<[u8]>::to_vec);
            keys(left) == keys(right)
                && keys(left).iter().all(|key| match (left.get(key), right.get(key)) {
                    (Some(l), Some(r)) => same(&l, &r, depth + 1),
                    (l, r) => l.is_none() && r.is_none(),
                })
                && (!stream || raw(left) == raw(right))
        }
        (Value::String(l, _), Value::String(r, _)) => l == r,
        (l, r) => l == r,
    }
}

fn device_n<'a>(cx: &Cx<'a>, space: Special<'a>) -> Link<'a> {
    let array = space.array;
    let names = array.at(1).map_or_default(|n| n.items());
    let attributes = array.at(4).filter(Cos::is_dict);
    let inks = attributes.and_then(|a| a.get("Colorants")).filter(Cos::is_dict);
    let process = attributes.and_then(|a| a.get("Process"));
    let mut described = inks.map_or_default(|c| c.keys());
    let components = process.and_then(|p| p.get("Components")).map_or_default(|c| c.items());
    described.extend(components.iter().filter_map(Cos::name));
    let present = names.iter().all(|name| {
        let name = name.name().unwrap_or_default();
        matches!(name.as_str(), "None" | "Cyan" | "Magenta" | "Yellow" | "Black") || described.contains(&name)
    });
    let count = array.at(1).and_then(|n| n.object.array()).map_or(0, <[Object]>::len);
    space
        .thing(cx, "PDDeviceN")
        .prop("areColorantsPresent", present)
        .prop("nrComponents", count)
        .links(move |cx| {
            let mut out: Vec<Link<'_>> = function(array.at(3)).into_iter().collect();
            out.extend(space.other_node(cx, 2));
            out.extend(Space::DeviceN(space).colorant_names());
            for ink in inks.map_or_default(|c| c.values()) {
                let ink = Space::read(ink, space.resources, false);
                out.extend(
                    ink.filter(|s| matches!(s, Space::Separation(_)))
                        .and_then(|s| alone(cx, &s)),
                );
            }
            let own = process.filter(Cos::is_dict).and_then(|p| p.get("ColorSpace"));
            let own = own.and_then(|s| Space::read(s, space.resources, space.default));
            out.extend(own.and_then(|s| alone(cx, &s)));
            out
        })
        .link()
}

/// A shading, and the resources the names in it are looked up in.
pub(crate) fn shading<'a>(value: Cos<'a>, resources: Option<Cos<'a>>) -> Link<'a> {
    Thing::of("PDShading", &value)
        .links(move |cx| {
            let space = value.get("ColorSpace").and_then(|s| Space::read(s, resources, false));
            space.and_then(|s| alone(cx, &s)).into_iter().collect()
        })
        .link()
}

/// A function: only the numbers in a `PostScript` calculator can fail a rule.
pub(crate) fn function(value: Option<Cos<'_>>) -> Option<Link<'_>> {
    function_at(value?, 0)
}

fn function_at(value: Cos<'_>, depth: usize) -> Option<Link<'_>> {
    value.object.dict()?;
    let kind = value.get("FunctionType").and_then(|t| t.int());
    let name = match kind {
        Some(3) => "PDType3Function",
        Some(4) => "PDType4Function",
        _ => "PDFunction",
    };
    let links = move |_cx: &Cx<'_>| match kind {
        Some(3) if depth < DEPTH => {
            let functions = value.get("Functions").map_or_default(|f| f.items());
            functions
                .into_iter()
                .filter_map(|f| function_at(f, depth + 1))
                .collect()
        }
        Some(4) => calculator(&value.data()),
        _ => Vec::new(),
    };
    Some(Thing::of(name, &value).links(links).link())
}

/// The numbers of a `PostScript` calculator function.
fn calculator<'a>(code: &[u8]) -> Vec<Link<'a>> {
    let mut out = Vec::new();
    for line in latin1(code).split(['\r', '\n']) {
        let line = line.split('%').next().unwrap_or_default();
        for word in line.split(|c: char| c.is_ascii_whitespace() || c == '{' || c == '}' || c == '\0') {
            let kind = if word.parse::<i64>().is_ok() {
                "CosInteger"
            } else {
                "CosReal"
            };
            if word.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '+' | '-' | '.'))
                && let Ok(number) = word.parse()
            {
                out.push(cos::number(kind, number));
            }
        }
    }
    out
}
