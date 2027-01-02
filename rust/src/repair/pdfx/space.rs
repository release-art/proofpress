//! The colour spaces of a file, and what colour a number in them is.

use std::collections::BTreeMap;
use std::rc::Rc;

use super::super::draft::Spot;
use super::press::{Colour, Device, Inks};
use crate::common::function::evaluate;
use crate::content::Op;
use crate::document::{Dict, Document, Object, Value};

/// How deep colour spaces are made of others: a pattern of an indexed one of a spot ink with a profile.
const DEPTH: usize = 6;

pub(crate) enum Space {
    /// `DeviceGray`, which is black ink.
    Grey,
    /// CMYK of the printing condition.
    Inks,
    Profiled(Rc<Device>),
    /// `CalGray`, by its gamma.
    CalGrey(f64),
    CalRgb {
        gamma: [f64; 3],
        matrix: [f64; 9],
        white: [f64; 3],
    },
    /// The ranges of a* and b*.
    Lab([f64; 4]),
    Indexed {
        base: Box<Space>,
        table: Vec<u8>,
    },
    /// `Separation` and `DeviceN`.
    Spot {
        inks: Vec<Vec<u8>>,
        alternate: Box<Space>,
        tint: Object,
    },
    /// The space of a pattern that has no colours of its own.
    Pattern(Option<Rc<Space>>),
}

/// The profiles of a file, each read once.
#[derive(Default)]
pub(crate) struct Profiles {
    of: BTreeMap<u32, Option<Rc<Device>>>,
    srgb: Option<Rc<Device>>,
}

/// The dictionary a resource category is.
pub(crate) fn category<'a>(doc: &'a Document, resources: &'a Dict, kind: &[u8]) -> Option<&'a Dict> {
    resources
        .get(kind)
        .and_then(|all| doc.resolve(all))
        .and_then(Object::dict)
}

/// The object an operator names among the resources of a kind.
pub(crate) fn resource(doc: &Document, resources: &Dict, kind: &[u8], op: &Op) -> Option<Spot> {
    let name = op.operands.iter().rev().find_map(Object::name);
    let named = category(doc, resources, kind).zip(name);
    let named = named.and_then(|(all, name)| all.get(name)).and_then(Object::reference);
    named.map(Spot::object)
}

fn name_of<'a>(doc: &'a Document, item: &'a Object) -> Option<&'a [u8]> {
    doc.resolve(item).and_then(Object::name)
}

fn numbers(doc: &Document, dict: &Dict, key: &[u8]) -> Option<Vec<f64>> {
    let items = dict.get(key).and_then(|own| doc.resolve(own)).and_then(Object::array);
    items.and_then(|items| items.iter().map(|item| doc.number(item)).collect())
}

impl Profiles {
    fn srgb(&mut self) -> Option<Space> {
        if self.srgb.is_none() {
            self.srgb = Device::srgb().map(Rc::new);
        }
        self.srgb.clone().map(Space::Profiled)
    }

    fn icc(&mut self, doc: &Document, stream: &Object) -> Option<Space> {
        let num = stream.reference().unwrap_or_default();
        let count = doc.stream_dict(num).and_then(|own| own.get(b"N"));
        let count = count.and_then(|n| doc.resolve(n)).and_then(Object::integer);
        let read = self.of.entry(num).or_insert_with(|| {
            let device = Device::of(&doc.stream_data(num).unwrap_or_default());
            device.map(Rc::new)
        });
        let fits = |device: &&Rc<Device>| i64::try_from(device.components()).ok() == count;
        if let Some(device) = read.as_ref().filter(fits) {
            return Some(Space::Profiled(Rc::clone(device)));
        }
        // One nobody can read says no more than how many components there are.
        match count {
            Some(1) => Some(Space::Grey),
            Some(3) => self.srgb(),
            Some(4) => Some(Space::Inks),
            _ => None,
        }
    }

    /// The colour space `space` in a content with `resources`; `None` when it is none PDF has.
    pub(crate) fn read(&mut self, doc: &Document, resources: &Dict, space: &Object) -> Option<Space> {
        self.nested(doc, resources, space, 0)
    }

    fn nested(&mut self, doc: &Document, resources: &Dict, space: &Object, depth: usize) -> Option<Space> {
        if depth > DEPTH {
            return None;
        }
        let items = match doc.resolve(space).map(|space| &space.value) {
            Some(Value::Name(name)) => return self.named(doc, resources, name, depth),
            Some(Value::Array(items)) => items.as_slice(),
            _ => return None,
        };
        let (family, second) = match items {
            [family] => return self.named(doc, resources, name_of(doc, family)?, depth),
            [family, second, ..] => (name_of(doc, family)?, second),
            [] => return None,
        };
        let parameters = doc.resolve(second).and_then(Object::dict);
        let list = |key: &[u8]| parameters.and_then(|p| numbers(doc, p, key));
        match family {
            b"ICCBased" => self.icc(doc, second),
            b"CalGray" => {
                let gamma = parameters.and_then(|p| p.get(b"Gamma")).and_then(|g| doc.number(g));
                Some(Space::CalGrey(gamma.unwrap_or(1.0)))
            }
            b"CalRGB" => list(b"WhitePoint")
                .and_then(|w| w.try_into().ok())
                .map(|white| Space::CalRgb {
                    gamma: list(b"Gamma").and_then(|g| g.try_into().ok()).unwrap_or([1.0; 3]),
                    matrix: list(b"Matrix")
                        .and_then(|m| m.try_into().ok())
                        .unwrap_or([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]),
                    white,
                }),
            b"Lab" => {
                let range = list(b"Range").and_then(|r| r.try_into().ok());
                Some(Space::Lab(range.unwrap_or([-100.0, 100.0, -100.0, 100.0])))
            }
            b"Indexed" => {
                let base = self.nested(doc, resources, second, depth + 1);
                let table = items
                    .get(3)
                    .and_then(|table| match doc.resolve(table).map(|own| &own.value) {
                        Some(Value::String(bytes, _)) => Some(bytes.clone()),
                        _ => table.reference().and_then(|num| doc.stream_data(num)),
                    });
                base.zip(table).map(|(base, table)| Space::Indexed {
                    base: Box::new(base),
                    table,
                })
            }
            b"Separation" | b"DeviceN" => {
                let names = doc.resolve(second).and_then(Object::array);
                let names = names.unwrap_or(std::slice::from_ref(second));
                let inks: Option<Vec<_>> = names
                    .iter()
                    .map(|name| name_of(doc, name).map(<[u8]>::to_vec))
                    .collect();
                let [_, _, alternate, tint, ..] = items else {
                    return None;
                };
                let alternate = self.nested(doc, resources, alternate, depth + 1);
                inks.zip(alternate).map(|(inks, alternate)| Space::Spot {
                    inks,
                    alternate: Box::new(alternate),
                    tint: tint.clone(),
                })
            }
            b"Pattern" => {
                let base = self.nested(doc, resources, second, depth + 1);
                base.map(|base| Space::Pattern(Some(Rc::new(base))))
            }
            _ => None,
        }
    }

    fn named(&mut self, doc: &Document, resources: &Dict, name: &[u8], depth: usize) -> Option<Space> {
        let own = |name: &[u8]| category(doc, resources, b"ColorSpace")?.get(name);
        let default: &[u8] = match name {
            b"DeviceGray" => b"DefaultGray",
            b"DeviceRGB" => b"DefaultRGB",
            b"DeviceCMYK" => b"DefaultCMYK",
            b"Pattern" => return Some(Space::Pattern(None)),
            _ => return self.nested(doc, resources, own(name)?, depth + 1),
        };
        // One that is a device's itself says nothing.
        let default = own(default).filter(|space| doc.resolve(space).is_some_and(|s| s.array().is_some()));
        match (default, name) {
            (Some(space), _) => self.nested(doc, resources, space, depth + 1),
            (None, b"DeviceGray") => Some(Space::Grey),
            (None, b"DeviceRGB") => self.srgb(),
            _ => Some(Space::Inks),
        }
    }
}

impl Space {
    pub(crate) fn components(&self) -> usize {
        match self {
            Self::Grey | Self::CalGrey(_) | Self::Indexed { .. } => 1,
            Self::Inks => 4,
            Self::Profiled(device) => device.components(),
            Self::CalRgb { .. } | Self::Lab(_) => 3,
            Self::Spot { inks, .. } => inks.len(),
            Self::Pattern(base) => base.as_ref().map_or(0, |base| base.components()),
        }
    }

    /// Whether its greys are colours whose three components are the same.
    pub(crate) fn is_rgb(&self) -> bool {
        matches!(self, Self::CalRgb { .. }) || matches!(self, Self::Profiled(device) if device.components() == 3)
    }

    /// Whether nothing is painted in it on any plate.
    pub(crate) fn is_none(&self) -> bool {
        matches!(self, Self::Spot { inks, .. } if inks.iter().all(|ink| ink == b"None"))
    }

    /// Whether it names plates of the press itself, and nothing else.
    pub(crate) fn is_plates(&self) -> bool {
        matches!(self, Self::Inks)
            || matches!(self, Self::Spot { inks, .. } if inks.iter().all(|ink| plate(ink).is_some()))
    }

    /// The colour there is before one is chosen (ISO 32000-2, 8.6.5 and 8.6.6).
    pub(crate) fn initial(&self) -> Vec<f64> {
        match self {
            Self::Inks => vec![0.0, 0.0, 0.0, 1.0],
            Self::Spot { inks, .. } => vec![1.0; inks.len()],
            _ => vec![0.0; self.components()],
        }
    }

    /// The least and the most of each component, as the samples of an image are read.
    pub(crate) fn ranges(&self, bits: u32) -> Vec<(f64, f64)> {
        match self {
            Self::Lab([low_a, high_a, low_b, high_b]) => vec![(0.0, 100.0), (*low_a, *high_a), (*low_b, *high_b)],
            Self::Indexed { .. } => vec![(0.0, f64::from((1_u32 << bits.min(16)) - 1))],
            _ => vec![(0.0, 1.0); self.components()],
        }
    }

    /// The colour `parts` are; `None` when it cannot be told.
    pub(crate) fn colour(&self, doc: &Document, parts: &[f64]) -> Option<Colour> {
        let kept = |part: f64| part.clamp(0.0, 1.0);
        if parts.len() != self.components() {
            return None;
        }
        // As many as there are.
        let first = parts.first().copied().unwrap_or_default();
        let three = || <[f64; 3]>::try_from(parts).unwrap_or_default();
        match self {
            Self::Grey => Some(Colour::Inks([0.0, 0.0, 0.0, 1.0 - kept(first)])),
            Self::Inks => Some(Colour::Inks(Inks::try_from(parts).unwrap_or_default().map(kept))),
            Self::Profiled(device) => {
                let parts: Vec<f64> = parts.iter().map(|part| kept(*part)).collect();
                Some(Colour::Lab(device.lab(&parts)))
            }
            Self::CalGrey(gamma) => Some(Colour::Lab([lightness(kept(first).powf(*gamma)), 0.0, 0.0])),
            Self::CalRgb { gamma, matrix, white } => {
                let mut light = [0.0; 3];
                let columns = matrix.as_chunks::<3>().0;
                for ((part, gamma), column) in three().iter().zip(gamma).zip(columns) {
                    let part = kept(*part).powf(*gamma);
                    light
                        .iter_mut()
                        .zip(column)
                        .for_each(|(sum, share)| *sum += part * share);
                }
                for (own, white) in light.iter_mut().zip(white) {
                    *own = curve(*own / white);
                }
                let [x, y, z] = light;
                Some(Colour::Lab([116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z)]))
            }
            Self::Lab([low_a, high_a, low_b, high_b]) => {
                let [lightness, a, b] = three();
                let within = |part: f64, low: f64, high: f64| part.max(low).min(high);
                Some(Colour::Lab([
                    lightness.clamp(0.0, 100.0),
                    within(a, *low_a, *high_a),
                    within(b, *low_b, *high_b),
                ]))
            }
            Self::Indexed { base, table } => {
                #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "an index")]
                let index = first.round().max(0.0) as usize;
                let count = base.components();
                let entry = table.chunks_exact(count.max(1));
                // Readers take the last colour for one beyond the table.
                let entry = entry.clone().nth(index).or(entry.last())?;
                let parts = entry.iter().zip(base.ranges(8));
                let parts: Vec<f64> = parts
                    .map(|(part, (low, high))| low + f64::from(*part) / 255.0 * (high - low))
                    .collect();
                base.colour(doc, &parts)
            }
            Self::Spot { inks, alternate, tint } => {
                let parts: Vec<f64> = parts.iter().map(|part| kept(*part)).collect();
                if inks.len() == 1 && inks.first().is_some_and(|ink| ink == b"All") {
                    return Some(Colour::Inks([kept(first); 4]));
                }
                // The plates of the press itself need nothing to stand in for them.
                let mut plates = [0.0; 4];
                let own = inks.iter().zip(&parts).all(|(ink, part)| {
                    let plate = plate(ink).and_then(|plate| plates.get_mut(plate));
                    let known = plate.is_some() || ink == b"None";
                    if let Some(plate) = plate {
                        *plate = *part;
                    }
                    known
                });
                if own {
                    return Some(Colour::Inks(plates));
                }
                evaluate(doc, tint, &parts).and_then(|parts| alternate.colour(doc, &parts))
            }
            Self::Pattern(_) => None,
        }
    }
}

/// Which plate of the press an ink is by its name.
fn plate(ink: &[u8]) -> Option<usize> {
    let plates = [b"Cyan".as_slice(), b"Magenta", b"Yellow", b"Black"];
    plates.iter().position(|plate| *plate == ink)
}

/// The cube root of CIE L*a*b*, straight near black.
fn curve(share: f64) -> f64 {
    const BEND: f64 = 6.0 / 29.0;
    if share > BEND.powi(3) {
        share.cbrt()
    } else {
        share / (3.0 * BEND * BEND) + 4.0 / 29.0
    }
}

/// The lightness of so much light beside white.
fn lightness(light: f64) -> f64 {
    116.0 * curve(light) - 16.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::Limits;
    use crate::repair::testing::{file, press, stream};

    /// A file with these objects, from 4 on.
    fn holding(more: &[&str]) -> Document {
        let odd = stream("/N 4", b"none");
        let own = stream("/N 4", &press());
        let mut all: Vec<&[u8]> = vec![&odd, &own];
        all.extend(more.iter().map(|one| one.as_bytes()));
        let list: Vec<String> = (4..4 + all.len()).map(|num| format!("{num} 0 R")).collect();
        let list = list.join(" ");
        Document::open(&file("", &format!("/All [{list}]"), &all), &Limits::default()).unwrap()
    }

    /// The space that object 6 is.
    fn space(given: &str) -> (Document, Option<Space>) {
        let doc = holding(&[given]);
        let space = Profiles::default().read(&doc, &Dict::default(), &Value::Reference(6, 0).into());
        (doc, space)
    }

    #[test]
    fn what_is_no_colour_space_is_none() {
        for given in [
            "7",
            "[]",
            "[7]",
            "[7 7]",
            "/Other",
            "[/Other]",
            "[/Other 7]",
            "[/ICCBased 7]",
            "[/ICCBased 3 0 R]",
            "[/CalRGB << >>]",
            "[/CalRGB << /WhitePoint [1 1] >>]",
            "[/CalRGB << /WhitePoint [1 1 /X] >>]",
            "[/Indexed /DeviceRGB 1]",
            "[/Indexed /DeviceRGB 1 7]",
            "[/Indexed /Other 1 <00>]",
            "[/Separation /Ink /DeviceGray]",
            "[/Separation 7 /DeviceGray << >>]",
            "[/Separation /Ink /Other << >>]",
            "[/DeviceN [/Ink 7] /DeviceGray << >>]",
            "[/Pattern /Other]",
        ] {
            assert!(space(given).1.is_none(), "{given}");
        }
    }

    #[test]
    fn colours_have_as_many_components_as_their_space() {
        for (given, count) in [
            ("/DeviceGray", 1),
            ("/DeviceRGB", 3),
            ("/DeviceCMYK", 4),
            ("[/ICCBased 4 0 R]", 4),
            ("[/ICCBased 5 0 R]", 4),
            ("[/CalGray << /WhitePoint [1 1 1] >>]", 1),
            ("[/CalRGB << /WhitePoint [1 1 1] >>]", 3),
            ("[/Lab << /WhitePoint [1 1 1] >>]", 3),
            ("[/Indexed /DeviceCMYK 0 <00000000>]", 1),
            ("[/Separation /All /DeviceGray << >>]", 1),
            ("[/DeviceN [/Cyan /None] /DeviceGray << >>]", 2),
        ] {
            let (doc, space) = space(given);
            let space = space.unwrap();
            assert_eq!(
                (space.components(), space.initial().len(), space.ranges(8).len()),
                (count, count, count)
            );
            assert!(space.colour(&doc, &vec![0.5; count]).is_some(), "{given}");
            assert!(space.colour(&doc, &vec![0.5; count + 1]).is_none(), "{given}");
        }
        // A table without colours, a tint that is none, and patterns, which are no colours.
        for (given, count) in [
            ("[/Indexed /DeviceCMYK 0 <00>]", 1),
            ("[/Separation /Ink /DeviceGray << >>]", 1),
            ("/Pattern", 0),
            ("[/Pattern /DeviceCMYK]", 4),
        ] {
            let (doc, space) = space(given);
            let space = space.unwrap();
            assert_eq!(space.components(), count, "{given}");
            assert!(space.colour(&doc, &vec![0.5; count]).is_none(), "{given}");
        }
    }
}
