//! Colour: a device colour space gets a meaning, from an output intent or a default colour space, and what PDF/A
//! forbids around colour is taken out: transfer functions, bad profiles, inks that mean two things.

use std::collections::{BTreeMap, BTreeSet};

use lcms2::{CIExyY, Flags, Intent, PixelFormat, Profile, ToneCurve, Transform};

use super::content::{contents, inline};
use super::draft::{Draft, Spot, name, reference};
use super::pdfx::overprints;
use crate::common::function::evaluate;
use crate::content::{Loose, read_placed};
use crate::document::{Dict, Document, Form, Object, Value};
use crate::graphics;
use crate::pdfa::Survey;
use crate::pdfa::colour::same_value;
use crate::pdfa::doc::Profile as Read;
use crate::writer::Writer;

/// The CMYK profile for files that say nothing of what their CMYK is: CGATS TR 001 (SWOP), CC0, from
/// <https://github.com/saucecontrol/Compact-ICC-Profiles>. It says what CMYK looks like, not how to print a colour, so a
/// colour space can have it and an output intent cannot.
const SWOP: &[u8] = include_bytes!("CGATS001Compat-v2-micro.icc");

/// A device colour space: its name, the default colour space that takes its place, its profile's signature and
/// components.
struct Device {
    default: &'static [u8],
    space: &'static str,
    components: i64,
}

const GREY: Device = Device {
    default: b"DefaultGray",
    space: "GRAY",
    components: 1,
};
const RGB: Device = Device {
    default: b"DefaultRGB",
    space: "RGB ",
    components: 3,
};
const CMYK: Device = Device {
    default: b"DefaultCMYK",
    space: "CMYK",
    components: 4,
};

/// `print` is whether the result is PDF/X too, where nothing about CMYK may be guessed.
pub(crate) fn mend(draft: &mut Draft, survey: &Survey, cmyk: Option<&[u8]>, print: bool) {
    let mut profiles = Profiles {
        cmyk,
        made: BTreeMap::new(),
    };
    bad_profiles(draft, &mut profiles);
    states(draft, survey);
    inks(draft, survey);
    let failed = |rule: &str| survey.rules.contains(rule);
    let used = [(RGB, "6.2.4.3-2"), (CMYK, "6.2.4.3-3"), (GREY, "6.2.4.3-4")];
    let is_used = |(device, rule): &(Device, &str)| {
        // PDF/X looks at some places PDF/A does not.
        failed(rule)
            || print
                && device.space == RGB.space
                && (!places(draft, device, print).is_empty() || paints(&draft.doc, device))
    };
    let used: Vec<Device> = used.into_iter().filter(is_used).map(|(d, _)| d).collect();
    let intent = intent(draft, &mut profiles, &used, failed("6.2.10-2"));
    let mut overprint = failed("6.2.4.2-2");
    for device in used {
        // Any output intent gives grey its meaning.
        if device.space != GREY.space && intent.as_deref() != Some(device.space) {
            if print && device.space == CMYK.space && cmyk.is_none() {
                // Without a printing condition that has been said already.
                if draft.refused.is_empty() {
                    draft.refuse(
                        "the file is made for another colour space than CMYK and does not say what its CMYK is: \
                         give its profile with --cmyk-profile",
                    );
                }
                continue;
            }
            defaults(draft, &mut profiles, &device, print);
            overprint |= device.space == CMYK.space;
        }
    }
    if overprint {
        overprint_zero(draft, print);
    }
}

/// Set the overprint mode to 0 where anything overprints; the mode is of use to `DeviceCMYK` alone, so with that in it
/// `print` refuses.
pub(crate) fn overprint_zero(draft: &mut Draft, print: bool) {
    let states = draft.resources(b"ExtGState");
    let is_on = |state: &Spot| {
        let flags = [b"OP", b"op"].into_iter().filter_map(|key| draft.get(state, key));
        flags.into_iter().any(|f| draft.is_true(&f))
    };
    if !states.iter().any(is_on) {
        return;
    }
    if print && overprints(&draft.doc, false) {
        draft.refuse(
            "overprint mode 1 is set for DeviceCMYK and for CMYK with a profile, which PDF/X-4 allows for the former only",
        );
        return;
    }
    for state in states {
        if draft.integer(&state, b"OPM") == Some(1) {
            draft.set(&state, b"OPM", Value::Integer(0));
            draft.note(
                "6.2.4.2",
                "overprint mode 1, which PDF/A does not allow with a CMYK profile, is mode 0",
            );
        }
    }
}

/// The profiles this repair adds, each once.
struct Profiles<'a> {
    /// The user's CMYK profile.
    cmyk: Option<&'a [u8]>,
    made: BTreeMap<i64, u32>,
}

impl Profiles<'_> {
    /// The profile for a colour space of so many components, 1, 3 or 4.
    fn data(&self, components: i64) -> Vec<u8> {
        match components {
            1 => srgb_grey(),
            3 => built(Profile::new_srgb()),
            _ => self.cmyk.unwrap_or(SWOP).to_vec(),
        }
    }

    /// The stream of that profile.
    fn stream(&mut self, draft: &mut Draft, components: i64) -> u32 {
        if let Some(num) = self.made.get(&components) {
            return *num;
        }
        let num = draft.add_stream(vec![(b"N", Value::Integer(components))], &self.data(components));
        self.made.insert(components, num);
        num
    }

    /// What the profile is called in a report.
    fn name(&self, components: i64) -> &'static str {
        match components {
            1 => "grey with sRGB's tone curve",
            3 => "sRGB",
            _ if self.cmyk.is_some() => "the CMYK profile given",
            _ => "CGATS TR 001 (SWOP)",
        }
    }
}

/// A profile as a file, of the version every level of PDF/A and PDF/X has, and always the same: the date it was made on is
/// left out.
fn built(mut profile: Profile) -> Vec<u8> {
    profile.set_version(2.1);
    let mut data = profile.icc().unwrap_or_default();
    let made_on = data.iter_mut().skip(24);
    made_on
        .zip([0x07, 0xEA, 0, 1, 0, 1, 0, 0, 0, 0, 0, 0])
        .for_each(|(to, byte)| *to = byte);
    data
}

/// Grey as sRGB shows it.
fn srgb_grey() -> Vec<u8> {
    let white = CIExyY {
        x: 0.3457,
        y: 0.3585,
        Y: 1.0,
    };
    let curve = ToneCurve::new_parametric(4, &[2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.040_45]);
    let grey = curve.and_then(|curve| Profile::new_gray(&white, &curve));
    grey.map_or_default(built)
}

fn read(draft: &Draft, stream: &Spot) -> Read {
    let data = draft.data(stream.num, false).unwrap_or_default();
    Read::of(&data, draft.integer(stream, b"N"))
}

/// Give `ICCBased` colour spaces whose profile is none, or none PDF/A allows, one of as many components.
fn bad_profiles(draft: &mut Draft, profiles: &mut Profiles<'_>) {
    let mut met = BTreeSet::new();
    for array in draft.arrays(b"ICCBased") {
        let items = draft.items(&array);
        let Some(stream) = items.get(1).filter(|s| draft.is_stream(s)).cloned() else {
            continue;
        };
        if !met.insert(stream.num) || read(draft, &stream).is_allowed(false) {
            continue;
        }
        let components = draft.integer(&stream, b"N").unwrap_or(0);
        if matches!(components, 1 | 3 | 4) {
            draft.set_plain(stream.num, &profiles.data(components));
            draft.note(
                "6.2.4.2",
                format!(
                    "a colour profile PDF/A does not allow is replaced by {}",
                    profiles.name(components)
                ),
            );
        }
    }
}

/// Give the soft masks made of `groups`, which are in CMYK and are to be in sRGB, the same backdrop in that.
fn backdrops(draft: &mut Draft, groups: &[Spot]) {
    let of_these = |draft: &Draft, mask: &Spot| {
        let group = draft.get(mask, b"G").and_then(|form| draft.get(&form, b"Group"));
        group.is_some_and(|group| groups.contains(&group))
    };
    let masks: Vec<Spot> = draft.dicts().into_iter().filter(|d| of_these(draft, d)).collect();
    for mask in masks {
        let backdrop = draft.get(&mask, b"BC").map_or_default(|bc| draft.numbers(&bc));
        if let Ok(ink) = <[f64; 4]>::try_from(backdrop) {
            let rgb = srgb(ink).map(|part| Value::Real(part).into());
            draft.set(&mask, b"BC", Value::Array(rgb.into()));
        }
    }
}

/// What a colour in the CMYK of the profile built in is in sRGB. The darkest ink is black.
fn srgb(ink: [f64; 4]) -> [f64; 3] {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a share of 255, kept in range"
    )]
    let ink = [ink.map(|part| (part.clamp(0.0, 1.0) * 255.0).round() as u8)];
    let to = Profile::new_srgb();
    let transform = Profile::new_icc(SWOP).and_then(|from| {
        let (intent, flags) = (Intent::RelativeColorimetric, Flags::BLACKPOINT_COMPENSATION);
        Transform::new_flags(&from, PixelFormat::CMYK_8, &to, PixelFormat::RGB_8, intent, flags)
    });
    let rgb = transform.map_or([[0; 3]], |transform| {
        let mut rgb = [[0_u8; 3]];
        transform.transform_pixels(&ink, &mut rgb);
        rgb
    });
    rgb.as_flattened()
        .first_chunk()
        .map_or([0.0; 3], |rgb| rgb.map(|part| f64::from(part) / 255.0))
}

fn is_of_pdfa(draft: &Draft, intent: &Spot) -> bool {
    draft.name(intent, b"S") == Some(b"GTS_PDFA1")
}

/// The output intents the catalog lists.
pub(crate) fn intents(draft: &Draft) -> Vec<Spot> {
    draft.one_or_more(draft.get(&draft.catalog(), b"OutputIntents"))
}

pub(crate) fn profile_of(draft: &Draft, intent: &Spot) -> Option<Spot> {
    draft.get(intent, b"DestOutputProfile").filter(|p| draft.is_stream(p))
}

/// Take out the output intents PDF/A does not allow: where two do not agree, the one that is no `first`. The survey comes
/// after it: colours such an intent seems to give a meaning have none.
pub(crate) fn bad_intents(draft: &mut Draft, first: &[u8]) {
    let listed = intents(draft);
    let mut kept: Vec<Spot> = Vec::new();
    // The one profile all intents have to share.
    let mut shared: Option<Spot> = None;
    let mut order = listed.clone();
    order.sort_by_key(|i| draft.name(i, b"S") != Some(first));
    for intent in order {
        if draft.remove(&intent, b"DestOutputProfileRef") {
            draft.note(
                "6.2.3",
                "an output intent's reference to a profile outside the file is removed",
            );
        }
        let profile = profile_of(draft, &intent);
        let sound = profile.as_ref().is_none_or(|p| read(draft, p).is_allowed(true));
        let same = |p: &Spot| {
            shared
                .as_ref()
                .is_none_or(|s| s.num == p.num || draft.data(s.num, false) == draft.data(p.num, false))
        };
        if !sound || !profile.as_ref().is_none_or(same) || (profile.is_none() && is_of_pdfa(draft, &intent)) {
            draft.note(
                "6.2.3",
                "an output intent whose profile is not allowed, or is another than the first one's, is removed",
            );
            continue;
        }
        if let Some(profile) = profile {
            let first = shared.get_or_insert(profile).clone();
            draft.set(&intent, b"DestOutputProfile", reference(first.num));
        }
        kept.push(intent);
    }
    if kept.len() < listed.len() {
        list_intents(draft, &kept);
    }
}

pub(crate) fn list_intents(draft: &mut Draft, intents: &[Spot]) {
    let list = intents.iter().filter_map(|i| {
        let own = i.is_object().then(|| reference(i.num).into());
        own.or_else(|| draft.at(i).cloned())
    });
    let list = Value::Array(list.collect());
    let catalog = draft.catalog();
    if intents.is_empty() {
        draft.remove(&catalog, b"OutputIntents");
    } else {
        draft.set(&catalog, b"OutputIntents", list);
    }
}

/// See that there is a PDF/A output intent when one is needed: for the user's CMYK when `used` has CMYK, else sRGB. Says
/// what colour space the intent there is has.
fn intent(draft: &mut Draft, profiles: &mut Profiles<'_>, used: &[Device], blending: bool) -> Option<String> {
    let mut listed = intents(draft);
    let mut shared = listed.iter().find_map(|i| profile_of(draft, i));
    let there = listed.iter().any(|i| is_of_pdfa(draft, i));
    if !there && (!used.is_empty() || blending || shared.is_some()) {
        let (num, what) = if let Some(shared) = &shared {
            (shared.num, "the profile of the output intent there is".to_owned())
        } else {
            let cmyk = profiles.cmyk.is_some() && used.iter().any(|d| d.space == CMYK.space);
            let first = if cmyk { CMYK } else { RGB };
            let what = profiles.name(first.components).to_owned();
            (profiles.stream(draft, first.components), what)
        };
        draft.note("6.2.3", format!("a PDF/A output intent is added, with {what}"));
        shared = Some(Spot::object(num));
        let text = |t: &str| Value::String(t.as_bytes().to_vec(), Form::Literal);
        let entries = [
            (b"Type".as_slice(), name(b"OutputIntent")),
            (b"S", name(b"GTS_PDFA1")),
            (b"OutputConditionIdentifier", text("Custom")),
            (b"Info", text(&what)),
            (b"DestOutputProfile", reference(num)),
        ];
        let entries = entries.into_iter().map(|(k, v)| (k.to_vec(), v.into()));
        let num = draft.add(Value::Dict(Dict::from_entries(entries.collect())));
        listed.push(Spot::object(num));
        list_intents(draft, &listed);
    }
    read(draft, &shared?).space
}

/// Add the default colour space for `device` to every resource dictionary, and give every content one. For `print`, what
/// is no content's own names it itself: spot inks and transparency groups.
fn defaults(draft: &mut Draft, profiles: &mut Profiles<'_>, device: &Device, print: bool) {
    let profile = profiles.stream(draft, device.components);
    let space = draft.add(Value::Array(vec![name(b"ICCBased").into(), reference(profile).into()]));
    let empty = || Value::Dict(Dict::default());
    for page in draft
        .doc
        .pages()
        .iter()
        .filter(|p| p.num != 0 && p.get(b"Resources").is_none())
        .map(|p| p.num)
        .collect::<Vec<_>>()
    {
        draft.set(&Spot::object(page), b"Resources", empty());
    }
    let mut all = BTreeSet::new();
    for holder in draft.dicts() {
        let is = |key: &[u8], value: &[u8]| draft.name(&holder, key) == Some(value);
        let content = draft.is_stream(&holder)
            && (is(b"Subtype", b"Form") || draft.integer(&holder, b"PatternType") == Some(1))
            || is(b"Subtype", b"Type3") && draft.has(&holder, b"CharProcs");
        if content && draft.get(&holder, b"Resources").is_none() {
            draft.set(&holder, b"Resources", empty());
        }
        all.extend(draft.get(&holder, b"Resources").filter(|r| draft.dict(r).is_some()));
    }
    let mut own = BTreeSet::new();
    for resources in &all {
        let spaces = draft.within(resources, b"ColorSpace");
        // One that is a device space itself says nothing.
        let there = draft.get(&spaces, device.default);
        if let Some(there) = there.filter(|s| draft.at(s).is_some_and(|s| s.array().is_some())) {
            own.extend(there.is_object().then_some(there.num));
        } else {
            draft.set(&spaces, device.default, reference(space));
        }
    }
    // What the file says itself of this colour space holds for the rest too.
    let space = match own.into_iter().collect::<Vec<_>>().as_slice() {
        [one] => *one,
        _ => space,
    };
    for place in places(draft, device, print) {
        draft.put(&place, reference(space));
    }
    if print {
        inline_tables(draft, &all, device, space);
    }
    let name = format!("Device{}", device.space.trim());
    // The CMYK profile built in only leads out of CMYK, so nothing can be blended in it.
    if device.components == 4 && profiles.cmyk.is_none() {
        let is_group =
            |d: &Spot| draft.name(d, b"S") == Some(b"Transparency") && draft.name(d, b"CS") == Some(name.as_bytes());
        let groups: Vec<Spot> = draft.dicts().into_iter().filter(is_group).collect();
        if !groups.is_empty() {
            let rgb = profiles.stream(draft, 3);
            let rgb = draft.add(Value::Array(vec![
                super::draft::name(b"ICCBased").into(),
                reference(rgb).into(),
            ]));
            backdrops(draft, &groups);
            for group in groups {
                draft.set(&group, b"CS", reference(rgb));
                draft.note(
                    "6.2.4.3",
                    "a transparency group blends in sRGB, no longer in DeviceCMYK; give a profile with --cmyk-profile to keep it in CMYK",
                );
            }
        }
    }
    draft.note(
        "6.2.4.3",
        format!(
            "{} is given to colours in {name} by a default colour space",
            profiles.name(device.components)
        ),
    );
}

/// Whether anything is painted in `device` itself, or in a table of its colours.
fn paints(doc: &Document, device: &Device) -> bool {
    let name = format!("Device{}", device.space.trim());
    let is_device = |space: &Object| graphics::plain_name(doc, space) == Some(name.as_bytes());
    let events = graphics::walk(doc);
    let mut uses = events.iter().filter_map(|event| match event {
        graphics::Event::Paint { uses, .. } => Some(uses),
        _ => None,
    });
    uses.any(|uses| {
        uses.iter().any(|used| {
            let table = doc.resolve(&used.space).and_then(Object::array);
            is_device(&used.space) || table.and_then(|t| t.get(1)).is_some_and(is_device)
        })
    })
}

/// Inline images with a table of colours in `device`. No default colour space counts there, and content cannot refer to
/// an object, so the table goes to the resources, `all` of them, in `space`.
fn inline_tables(draft: &mut Draft, all: &BTreeSet<Spot>, device: &Device, space: u32) {
    let short = device.space.trim().as_bytes();
    let limits = *draft.doc.limits();
    // Each table as it is written, and its name.
    let mut names: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
    for num in contents(draft) {
        let data = draft.data(num, false).unwrap_or_default();
        let mut out = Vec::new();
        let mut done = 0;
        for (place, item) in read_placed(&data, &limits) {
            let Loose::Image(mut dict, _) = item else { continue };
            let table = dict.get(b"ColorSpace").and_then(Object::array);
            let Some([kind, base, count, colours]) = table else {
                continue;
            };
            let is_named = base
                .name()
                .is_some_and(|b| b.strip_prefix(b"Device").unwrap_or(b) == short);
            if !is_named || !matches!(kind.name(), Some(b"Indexed" | b"I")) {
                continue;
            }
            let table = [
                name(b"Indexed").into(),
                reference(space).into(),
                count.clone(),
                colours.clone(),
            ];
            let table = Value::Array(table.into());
            let written = Writer::new(&draft.doc).value(&table.clone().into());
            let called = names.entry(written).or_insert_with(|| {
                let made = draft.add(table);
                let called = format!("Inline{made}").into_bytes();
                for resources in all {
                    let spaces = draft.within(resources, b"ColorSpace");
                    draft.set(&spaces, &called, reference(made));
                }
                called
            });
            dict.set(b"ColorSpace", name(called).into());
            out.extend(data.get(done..place.start).unwrap_or_default());
            out.extend(inline(&draft.doc, &dict));
            done = place.end;
        }
        if done > 0 {
            out.extend(data.get(done..).unwrap_or_default());
            draft.set_plain(num, &out);
        }
    }
}

/// Where `device` is named and no default colour space counts, or not for every reader. A shading pattern stands in no
/// content's resources, so what it is made of has to say it itself; and with it every ink, since those of a name have to
/// be the same. For `print` those are looked for in any case, and all shadings and transparency groups.
fn places(draft: &Draft, device: &Device, print: bool) -> Vec<Spot> {
    let is_shading = |p: &Spot| draft.get(p, b"Shading").is_some() && draft.integer(p, b"PatternType") == Some(2);
    let mut shadings: Vec<Spot> = draft.dicts().into_iter().filter(is_shading).collect();
    shadings = shadings.iter().filter_map(|p| draft.get(p, b"Shading")).collect();
    let mut places: Vec<Spot> = Vec::new();
    if print {
        shadings = draft
            .dicts()
            .into_iter()
            .filter(|d| draft.has(d, b"ShadingType"))
            .collect();
        let is_group = |d: &Spot| draft.name(d, b"S") == Some(b"Transparency");
        let groups = draft.dicts().into_iter().filter(is_group);
        places.extend(groups.map(|group| group.key(b"CS")));
        // What a pattern without colours of its own is painted in.
        places.extend(draft.arrays(b"Pattern").iter().map(|array| array.item(1)));
    }
    if print || !shadings.is_empty() {
        let inks = [draft.arrays(b"Separation"), draft.arrays(b"DeviceN")].concat();
        places.extend(inks.iter().map(|array| array.item(2)));
        let attributes = inks.iter().filter_map(|array| draft.items(array).into_iter().nth(4));
        places.extend(
            attributes
                .filter_map(|a| draft.get(&a, b"Process"))
                .map(|process| process.key(b"ColorSpace")),
        );
        places.extend(draft.arrays(b"Indexed").iter().map(|array| array.item(1)));
        places.extend(shadings.iter().map(|shading| shading.key(b"ColorSpace")));
    }
    let name = format!("Device{}", device.space.trim());
    let is_device = |place: &Spot| {
        let there = draft.at(place).and_then(|o| graphics::plain_name(&draft.doc, o));
        there == Some(name.as_bytes())
    };
    places.retain(is_device);
    places
}

/// Graphics states: no transfer functions, halftones PDF/A allows, blend modes and rendering intents that exist.
fn states(draft: &mut Draft, survey: &Survey) {
    let rules = ["6.2.5-4", "6.2.5-5", "6.2.5-6"];
    let halftones = rules.iter().any(|rule| survey.rules.contains(*rule));
    let modes = survey.rules.contains("6.2.10-1");
    for state in draft.resources(b"ExtGState") {
        if transfers(draft, &state) {
            draft.refuse(format!(
                "colours are changed by a transfer function (object {}), which PDF/A does not allow and removing would show",
                state.num
            ));
        }
        for key in [b"TR".as_slice(), b"TR2", b"HTP"] {
            let allowed = key == b"TR2" && draft.name(&state, key) == Some(b"Default");
            if !allowed && draft.remove(&state, key) {
                draft.note(
                    "6.2.5",
                    format!(
                        "a graphics state's /{}, which changes nothing, is removed",
                        String::from_utf8_lossy(key)
                    ),
                );
            }
        }
        if halftones && draft.remove(&state, b"HT") {
            draft.note("6.2.5", "a halftone PDF/A does not allow is removed");
        }
        if modes && !blends(draft, &state) {
            draft.set(&state, b"BM", name(b"Normal"));
            draft.note(
                "6.2.10",
                "a blend mode PDF does not have, which is as good as none, is Normal",
            );
        }
        super::image::intent(draft, &state, b"RI");
    }
}

/// Whether a graphics state has a transfer function that changes colours: more than by a step of the 256 a screen has.
fn transfers(draft: &Draft, state: &Spot) -> bool {
    let given = draft.get(state, b"TR2").or_else(|| draft.get(state, b"TR"));
    let functions = draft.one_or_more(given);
    functions
        .iter()
        .filter_map(|function| draft.at(function))
        .any(|function| {
            let moves = |step: u32| {
                let tint = f64::from(step) / 16.0;
                let made = evaluate(&draft.doc, function, &[tint]);
                made.and_then(|made| made.first().copied())
                    .is_none_or(|made| (made - tint).abs() > 1.0 / 255.0)
            };
            function.name().is_none() && (0..=16).any(moves)
        })
}

/// Whether the blend modes of a graphics state are PDF's.
fn blends(draft: &Draft, state: &Spot) -> bool {
    const MODES: [&[u8]; 17] = [
        b"Normal",
        b"Compatible",
        b"Multiply",
        b"Screen",
        b"Overlay",
        b"Darken",
        b"Lighten",
        b"ColorDodge",
        b"ColorBurn",
        b"HardLight",
        b"SoftLight",
        b"Difference",
        b"Exclusion",
        b"Hue",
        b"Saturation",
        b"Color",
        b"Luminosity",
    ];
    let modes = draft.one_or_more(draft.get(state, b"BM"));
    modes
        .iter()
        .all(|m| draft.at(m).and_then(Object::name).is_some_and(|m| MODES.contains(&m)))
}

/// See that an ink is the same wherever it is, and that `DeviceN` colour spaces say what each of theirs is.
fn inks(draft: &mut Draft, survey: &Survey) {
    if survey.rules.contains("6.2.4.4-1") {
        colorants(draft);
    }
    if !survey.rules.contains("6.2.4.4-2") {
        return;
    }
    let mut first: BTreeMap<Vec<u8>, (Object, Object)> = BTreeMap::new();
    for array in draft.arrays(b"Separation") {
        let Some([_, ink, alternate, tint, ..]) = draft.at(&array).and_then(Object::array) else {
            continue;
        };
        let Some(ink) = draft.doc.resolve(ink).and_then(Object::name).map(<[u8]>::to_vec) else {
            continue;
        };
        let own = (alternate.clone(), tint.clone());
        let kept = first.entry(ink.clone()).or_insert_with(|| own.clone()).clone();
        if same_value(&draft.doc, &kept.0, &own.0, 0) && same_value(&draft.doc, &kept.1, &own.1, 0) {
            continue;
        }
        if shows_otherwise(&draft.doc, &kept, &own) {
            draft.refuse(format!(
                "the ink {} is defined in ways that show different colours",
                String::from_utf8_lossy(&ink)
            ));
            continue;
        }
        draft.put(&array.item(2), kept.0.value);
        draft.put(&array.item(3), kept.1.value);
        draft.note(
            "6.2.4.4",
            format!(
                "the ink {} has one definition, the first there is",
                String::from_utf8_lossy(&ink)
            ),
        );
    }
}

/// Whether two definitions of an ink, each a colour space and a tint transform, clearly show different colours. Those in
/// different colour spaces are not compared here, only on the pages.
fn shows_otherwise(doc: &Document, one: &(Object, Object), other: &(Object, Object)) -> bool {
    if !same_value(doc, &one.0, &other.0, 0) {
        return false;
    }
    let shown = |tint: &Object| -> Vec<f64> {
        let tints = [0.0, 0.25, 0.5, 0.75, 1.0].into_iter();
        tints
            .flat_map(|t| evaluate(doc, tint, &[t]).unwrap_or_default())
            .collect()
    };
    let (one, other) = (shown(&one.1), shown(&other.1));
    // Colours go up to 1, or in Lab to 100 and more.
    let scale = one
        .iter()
        .chain(&other)
        .fold(1.0, |most: f64, value| most.max(value.abs()));
    one.iter().zip(&other).any(|(a, b)| (a - b).abs() > scale * 0.2)
}

/// Describe each ink of a `DeviceN` colour space that is not described.
fn colorants(draft: &mut Draft) {
    let inks = draft.arrays(b"Separation").into_iter();
    let inks = inks.filter_map(|array| match draft.at(&array).and_then(Object::array) {
        Some([_, ink, alternate, tint, ..]) => Some((
            ink.name().unwrap_or_default().to_vec(),
            (alternate.clone(), tint.clone()),
        )),
        _ => None,
    });
    let mut known: BTreeMap<Vec<u8>, (Object, Object)> = inks.collect();
    for array in draft.arrays(b"DeviceN") {
        let items = draft.at(&array).and_then(Object::array).unwrap_or_default();
        let [_, _, alternate, tint, ..] = items else { continue };
        let (alternate, tint) = (alternate.clone(), tint.clone());
        let names = draft.items(&array).get(1).map_or_default(|names| draft.items(names));
        let names: Vec<Vec<u8>> = names
            .iter()
            .filter_map(|n| draft.at(n).and_then(Object::name).map(<[u8]>::to_vec))
            .collect();
        if draft.items(&array).get(4).is_none() {
            // A null in its place says nothing.
            draft.retain(&array, &mut |_, _| true);
            draft.append(&array, [Value::Dict(Dict::default())]);
        }
        let attributes = draft.items(&array).get(4).cloned().unwrap_or(array.item(4));
        let colorants = draft.within(&attributes, b"Colorants");
        for (at, ink) in names.iter().enumerate() {
            if ink == b"None" || draft.has(&colorants, ink) {
                continue;
            }
            let own = known.get(ink).cloned();
            let own = own.or_else(|| Some(alternate.clone()).zip(one_ink(draft, &tint, at, names.len())));
            let Some((alternate, tint)) = own else {
                draft.refuse(format!(
                    "the ink {} is described nowhere on its own",
                    String::from_utf8_lossy(ink)
                ));
                continue;
            };
            known.insert(ink.clone(), (alternate.clone(), tint.clone()));
            let space = vec![name(b"Separation").into(), name(ink).into(), alternate, tint];
            draft.set(&colorants, ink, Value::Array(space));
            draft.note(
                "6.2.4.4",
                format!("the ink {} is described on its own", String::from_utf8_lossy(ink)),
            );
        }
    }
}

/// The tint transform `tint` of `count` inks for the one at `at` alone, the others left out.
fn one_ink(draft: &mut Draft, tint: &Object, at: usize, count: usize) -> Option<Object> {
    if count == 1 {
        return Some(tint.clone());
    }
    let spot = Spot::object(tint.reference()?);
    let data = draft.data(spot.num, false)?;
    let numbers = |key: &[u8]| draft.get(&spot, key).map_or_default(|a| draft.numbers(&a));
    let list = |numbers: &[f64]| Value::Array(numbers.iter().map(|n| Value::Real(*n).into()).collect());
    let range = numbers(b"Range");
    let mut dict = vec![(b"Domain".as_slice(), list(&[0.0, 1.0])), (b"Range", list(&range))];
    let kind = draft.integer(&spot, b"FunctionType").unwrap_or(-1);
    dict.push((b"FunctionType", Value::Integer(kind)));
    let data = match kind {
        0 => {
            let size: Vec<usize> = numbers(b"Size").iter().map(|n| whole(*n)).collect();
            let bits = draft.integer(&spot, b"BitsPerSample").unwrap_or(0);
            let encode = numbers(b"Encode");
            let encode = |i: usize| match (encode.get(2 * i), encode.get(2 * i + 1)) {
                (Some(low), Some(high)) => (*low, *high),
                _ => (0.0, size.get(i).map_or(0.0, |s| edge(*s))),
            };
            let strides = size.iter().scan(1_usize, |stride, s| {
                let own = *stride;
                *stride = stride.saturating_mul(*s);
                Some(own)
            });
            let strides: Vec<usize> = strides.collect();
            let others = strides.iter().enumerate().filter(|(i, _)| *i != at);
            let first = others.fold(0_usize, |sum, (i, stride)| {
                sum.saturating_add(whole(encode(i).0).saturating_mul(*stride))
            });
            let width = usize::try_from(bits).unwrap_or(0).saturating_mul(range.len() / 2);
            let bit = |i: usize| data.get(i / 8).is_some_and(|b| b >> (7 - i % 8) & 1 == 1);
            let (own, stride) = (
                size.get(at).copied().unwrap_or(0),
                strides.get(at).copied().unwrap_or(0),
            );
            let all = own.saturating_mul(width);
            let taken = |i: usize| {
                let sample = first.saturating_add((i / width).saturating_mul(stride));
                bit(sample.saturating_mul(width).saturating_add(i % width))
            };
            let taken: Vec<bool> = (0..all).take(data.len().saturating_mul(8)).map(taken).collect();
            let bytes = taken.chunks(8).map(|byte| {
                let bits = byte.iter().zip([128, 64, 32, 16, 8, 4, 2, 1]);
                bits.filter(|(on, _)| **on).map(|(_, bit)| bit).sum::<u8>()
            });
            let (low, high) = encode(at);
            dict.push((b"Encode", list(&[low, high])));
            let own = i64::try_from(own).unwrap_or(0);
            dict.push((b"Size", Value::Array(vec![Value::Integer(own).into()])));
            dict.push((b"BitsPerSample", Value::Integer(bits)));
            let decode = numbers(b"Decode");
            if !decode.is_empty() {
                dict.push((b"Decode", list(&decode)));
            }
            // As much as it says, or it is no function.
            (all > 0 && taken.len() == all).then(|| bytes.collect::<Vec<u8>>())
        }
        4 => data.splitn(2, |b| *b == b'{').nth(1).map(|body| {
            let others = b"0 ".repeat(count.saturating_sub(at + 1));
            [b"{ ", b"0 exch ".repeat(at).as_slice(), &others, body].concat()
        }),
        _ => None,
    };
    let made = draft.add_stream(dict, &data?);
    Some(reference(made).into())
}

/// A sample's place, as PDF writes one.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a table is far smaller"
)]
fn whole(number: f64) -> usize {
    number.round().max(0.0) as usize
}

/// The place of the last of so many samples.
#[expect(clippy::cast_precision_loss, reason = "a table is far smaller")]
fn edge(size: usize) -> f64 {
    size.saturating_sub(1) as f64
}

#[cfg(test)]
mod tests {
    use super::{Document, Profile, SWOP, built, srgb_grey};
    use crate::repair::testing::{file, given, made, made_with, print, refused, refused_with, stream};

    const FILL: &[u8] = b"0 0 0 1 k 0 0 9 9 re f";
    const BY_DEFAULT: &str = "CGATS TR 001 (SWOP) is given to colours in DeviceCMYK by a default colour space";

    fn page(paint: &str, resources: &str, more: &[&[u8]]) -> Vec<u8> {
        let mut all = vec![stream("", paint.as_bytes())];
        all.extend(more.iter().map(|m| m.to_vec()));
        let all: Vec<&[u8]> = all.iter().map(Vec::as_slice).collect();
        file("", &format!("/Contents 4 0 R /Resources << {resources} >>"), &all)
    }

    #[test]
    fn device_colours_get_a_meaning() {
        let with = |paint: &str| file("", "/Contents 4 0 R", &[&stream("", paint.as_bytes())]);
        made(&with("1 0 0 rg 0 0 9 9 re f")).did(&["6.2.3 a PDF/A output intent is added, with sRGB x1"]);
        made(&with("1 g 0 0 9 9 re f")).did(&["6.2.3 a PDF/A output intent is added, with sRGB x1"]);
        let cmyk = with("0 0 0 1 k 0 0 9 9 re f");
        made(&cmyk).did(&[BY_DEFAULT]).has(&["/DefaultCMYK"]);
        made_with(&cmyk, &given())
            .did(&["6.2.3 a PDF/A output intent is added, with the CMYK profile given x1"])
            .lacks(&["/DefaultCMYK"]);
        let both = with("0 0 0 1 k 1 0 0 rg 0 0 9 9 re f");
        made_with(&both, &given()).did(&["sRGB is given to colours in DeviceRGB by a default colour space"]);
    }

    /// Forms, patterns and glyphs that have no resources get some for the default colour space.
    #[test]
    fn every_content_gets_the_default_colour_space() {
        let resources = "/XObject << /X 5 0 R /Y 12 0 R >> /Pattern << /P 6 0 R >> /Font << /F 7 0 R >> /ColorSpace << /DefaultCMYK /DeviceCMYK /R 9 0 R /I 10 0 R >>";
        let form = stream("/Type /XObject /Subtype /Form /BBox [0 0 9 9]", FILL);
        // One that has it already keeps it.
        let own = "/Resources << /ColorSpace << /DefaultCMYK [/ICCBased 11 0 R] >> >> /Type /XObject /Subtype /Form /BBox [0 0 9 9]";
        let tile = "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 9 9] /XStep 9 /YStep 9";
        let font = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 9 9] /FontMatrix [1 0 0 1 0 0] /FirstChar 65 /LastChar 65 \
                    /Widths [9] /Encoding << /Differences [65 /a] >> /CharProcs << /a 8 0 R >> >>";
        let paint =
            "/R cs 1 scn /I cs 0 sc 0 0 9 9 re f /X Do /Y Do /Pattern cs /P scn 0 0 9 9 re f BT /F 9 Tf (A) Tj ET";
        let ink = format!("[/Separation /Ink /DeviceRGB {TINT}]");
        let more: [&[u8]; 8] = [
            &form,
            &stream(tile, FILL),
            font.as_bytes(),
            &stream("", b"9 0 d0 0 0 0 1 k 0 0 9 9 re f"),
            ink.as_bytes(),
            b"[/Indexed /DeviceRGB 0 <000000>]",
            &stream("/N 4", SWOP),
            &stream(own, FILL),
        ];
        let made = made(&page(paint, resources, &more));
        assert_eq!(
            made.did(&[BY_DEFAULT]).text.matches("/DefaultCMYK").count(),
            5,
            "{}",
            made.text
        );
    }

    #[test]
    fn a_group_blends_in_srgb_unless_there_is_a_profile_for_cmyk() {
        let group = "/Contents 4 0 R /Group << /S /Transparency /CS /DeviceCMYK >>";
        let file = file("", group, &[&stream("", FILL)]);
        made(&file).did(&["6.2.4.3 a transparency group blends in sRGB, no longer in DeviceCMYK"]);
        made_with(&file, &given()).has(&["/CS /DeviceCMYK"]);
        // The backdrop of a soft mask is a colour of its group's: all inks are black, which four times 1 is not in RGB.
        let state = "/Resources << /ExtGState << /G << /SMask << /S /Luminosity /G 5 0 R /BC [1 1 1 1] >> >> >> >>";
        let mask = stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Group << /S /Transparency /CS /DeviceCMYK >>",
            FILL,
        );
        let paint = [b"/G gs ", FILL].concat();
        let masked = |state: &str| {
            super::super::testing::file("", &format!("/Contents 4 0 R {state}"), &[&stream("", &paint), &mask])
        };
        made(&masked(state)).has(&["/BC [0.0 0.0 0.0]"]);
        made(&masked(&state.replace("/BC [1 1 1 1]", ""))).lacks(&["/BC"]);
    }

    /// Overprint mode 1 is only a matter where the CMYK has a profile.
    #[test]
    fn overprint_mode_1_is_mode_0_with_a_cmyk_profile() {
        let with = |state: &str| {
            page(
                "/G gs 0 0 0 1 k 0 0 9 9 re f",
                &format!("/ExtGState << /G << {state} >> /H << /OPM 0 >> >>"),
                &[],
            )
        };
        made(&with("/op true /OPM 1"))
            .did(&["6.2.4.2 overprint mode 1"])
            .lacks(&["/OPM 1"]);
        made(&with("/op false /OPM 1")).has(&["/OPM 1"]);
    }

    #[test]
    fn a_profile_that_is_none_is_replaced() {
        let with = |n: u8| {
            let spaces = "/ColorSpace << /A [/ICCBased 5 0 R] /B [/ICCBased 5 0 R] >>";
            let tints = "0 ".repeat(n.into());
            page(
                &format!("/A cs {tints} sc /B cs {tints} sc 0 0 9 9 re f"),
                spaces,
                &[&stream(&format!("/N {n}"), b"none")],
            )
        };
        for (n, by) in [
            (1, "grey with sRGB's tone curve"),
            (3, "sRGB"),
            (4, "CGATS TR 001 (SWOP)"),
        ] {
            made(&with(n)).did(&[&format!(
                "6.2.4.2 a colour profile PDF/A does not allow is replaced by {by} x1"
            )]);
        }
        assert!(refused(&with(2)).contains("6.2.4.2"));
        // One without a profile is none, which the checks pass over.
        made(&page("/A cs", "/ColorSpace << /A [/ICCBased 5] >>", &[])).has(&["[/ICCBased 5]"]);
    }

    #[test]
    fn output_intents_share_one_profile() {
        let (rgb, grey) = (built(Profile::new_srgb()), srgb_grey());
        let with = |intents: &str| {
            let paint = stream("", b"1 g 0 0 9 9 re f");
            let profiles = [
                stream("/N 3", &rgb),
                stream("/N 3", &rgb),
                stream("/N 1", &grey),
                stream("/N 3", b"none"),
            ];
            let intent = |kind: &str, profile: u8| {
                format!("<< /S /{kind} /OutputConditionIdentifier (I) /DestOutputProfile {profile} 0 R >>").into_bytes()
            };
            let (first, other) = (intent("GTS_PDFA1", 5), intent("GTS_PDFX", 6));
            let [a, b, c, d] = &profiles;
            let catalog = format!("/OutputIntents [{intents}]");
            made(&file(
                &catalog,
                "/Contents 4 0 R",
                &[&paint, a, b, c, d, &first, &other],
            ))
        };
        let removed =
            "an output intent whose profile is not allowed, or is another than the first one's, is removed x1";
        let direct = |kind: &str, rest: &str| format!("<< /S /{kind} /OutputConditionIdentifier (I) {rest} >>");
        // Two streams with the same profile are made one.
        let same = with("9 0 R 10 0 R");
        assert!(!same.changes.contains("6.2.3"), "{}", same.changes);
        with("9 0 R 7 0 R").has(&["/OutputIntents"]);
        let grey = format!("10 0 R {} 9 0 R", direct("GTS_PDFX", "/DestOutputProfile 7 0 R"));
        with(&grey).did(&[removed]).lacks(&["added"]);
        with(&format!("{} 9 0 R", direct("GTS_PDFX", "/DestOutputProfile 8 0 R"))).did(&[removed]);
        // One of another kind lends its profile.
        with("10 0 R").did(&["a PDF/A output intent is added, with the profile of the output intent there is"]);
        // One without a profile, and one inside the list.
        let kept = format!(
            "{} {}",
            direct("GTS_PDFA1", ""),
            direct("GTS_PDFX", "/DestOutputProfileRef << >>")
        );
        with(&kept)
            .did(&[
                removed,
                "is added, with sRGB",
                "an output intent's reference to a profile outside the file is removed",
            ])
            .has(&["/S /GTS_PDFX"]);
    }

    /// The last output intent goes, and nothing needs one.
    #[test]
    fn a_list_of_no_output_intents_is_removed() {
        let intents = "/OutputIntents [<< /S /GTS_PDFX /DestOutputProfile 4 0 R >>]";
        made(&file(intents, "", &[&stream("/N 3", b"none")])).lacks(&["/OutputIntents"]);
    }

    /// A shading pattern has its colour space's meaning in itself.
    #[test]
    fn shading_patterns_say_what_their_colours_are() {
        let tint = "<< /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 0 0 1] /N 1 >>";
        let shading = |space: &str| {
            let of_one = "<< /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1 >>";
            let function = if space == "/DeviceCMYK" { tint } else { of_one };
            format!(
                "<< /PatternType 2 /Shading << /ShadingType 2 /ColorSpace {space} /Coords [0 0 9 9] /Function {function} >> >>"
            )
        };
        let ink = format!("[/Separation /Ink /DeviceCMYK {tint}]");
        // As has what the attributes of inks say they are mixed from.
        let mixed = "<< /Subtype /NChannel /Process << /ColorSpace /DeviceCMYK /Components [/Black] >> >>";
        let mixed = format!("[/DeviceN [/Black] /DeviceCMYK {tint} {mixed}]");
        let resources = format!(
            "/Pattern << /P {} /Q {} /R {} >>",
            shading("/DeviceCMYK"),
            shading(&ink),
            shading(&mixed)
        );
        let made = made(&page(
            "/Pattern cs /P scn 0 0 9 9 re f /Q scn 0 0 9 9 re f /R scn 0 0 9 9 re f",
            &resources,
            &[],
        ));
        made.did(&[BY_DEFAULT])
            .lacks(&["/ColorSpace /DeviceCMYK", "/Ink /DeviceCMYK"]);
    }

    /// PDF/X has inks, shadings and groups say in which RGB they are, though every page has a default one.
    #[test]
    fn for_print_rgb_is_named_where_a_default_is_not_enough() {
        let shading = "<< /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 9 9] \
                       /Function << /FunctionType 2 /Domain [0 1] /C0 [0 0 0] /C1 [1 0 0] /N 1 >> >>";
        let form = |default: &str| {
            let own =
                format!("/Group << /S /Transparency /CS /DeviceRGB >> /Resources << /ColorSpace << {default} >> >>");
            stream(
                &format!("/Type /XObject /Subtype /Form /BBox [0 0 9 9] {own}"),
                b"0 0 3 3 re f",
            )
        };
        let with = |default: &str| {
            let resources = format!(
                "/Shading << /S {shading} >> /XObject << /X 5 0 R >> /ColorSpace << /A [/Separation /Ink /DeviceRGB {TINT}] /P [/Pattern /DeviceRGB] {default} >>"
            );
            let rgb = built(Profile::new_srgb());
            page(
                "/S sh /X Do /A cs 1 scn 0 0 9 9 re f",
                &resources,
                &[&form(default), &stream("/N 3", &rgb), b"[/ICCBased 6 0 R]"],
            )
        };
        let gone = [
            "/ColorSpace /DeviceRGB",
            "/CS /DeviceRGB",
            "/Ink /DeviceRGB",
            "[/Pattern /DeviceRGB]",
        ];
        made_with(&with(""), &print())
            .did(&["6.2.4.3 sRGB is given to colours in DeviceRGB by a default colour space"])
            .lacks(&gone);
        // The file's own, where it has one.
        let own = made_with(&with("/DefaultRGB [/ICCBased 6 0 R]"), &print());
        own.lacks(&gone);
        let shared = made_with(&with("/DefaultRGB 7 0 R"), &print());
        shared.lacks(&gone);
        assert_eq!(shared.text.matches("/ICCBased").count(), 1, "{}", shared.text);
        // Something that no page paints with is looked at too.
        let idle = file("", "/Group << /S /Transparency /CS /DeviceRGB >>", &[]);
        made_with(&idle, &print()).lacks(&gone);
    }

    #[test]
    fn for_print_rgb_in_an_array_or_an_inline_image_gets_a_profile() {
        let image = |space: &str, data: &str| format!("9 0 0 9 0 0 cm BI /W 1 /H 1 /BPC 8 /CS {space} ID {data} EI\n");
        let text = |paint: &str| {
            let made = made_with(&page(paint, "/ColorSpace << /A [/DeviceRGB] >>", &[]), &print());
            made.did(&["6.2.4.3 sRGB is given to colours in DeviceRGB by a default colour space x1"]);
            let doc = Document::open(&made.file, &crate::pipeline::Limits::default()).unwrap();
            let streams: Vec<Vec<u8>> = doc.objects().filter_map(|(num, ..)| doc.stream_data(num)).collect();
            format!("{}{}", made.text, String::from_utf8_lossy(&streams.concat()))
        };
        text("/A cs 1 0 0 sc 0 0 9 9 re f");
        text(&image("/RGB", "xyz"));
        // One table for the two that are the same; grey needs none, and what is no table is left alone.
        let (red, blue) = (
            image("[/I /RGB 0 <ff0000>]", "\0"),
            image("[/Indexed /DeviceRGB 0 (abc)]", "\0"),
        );
        let tables = [
            red.as_str(),
            &red,
            &blue,
            &image("[/I /G 0 <00>]", "\0"),
            &image("/G", "x"),
        ]
        .concat();
        let text = text(&tables);
        assert_eq!(text.matches("/ColorSpace /Inline").count(), 3, "{text}");
        assert_eq!(text.matches("[/Indexed").count(), 2, "{text}");
        assert!(text.contains("/CS [/I /G"), "{text}");
    }

    #[test]
    fn for_print_cmyk_is_not_guessed() {
        let mut rgb = built(Profile::new_srgb());
        rgb[12..16].copy_from_slice(b"prtr");
        let intent =
            "/OutputIntents [<< /S /GTS_PDFX /OutputConditionIdentifier (Ours) /Info (I) /DestOutputProfile 5 0 R >>]";
        let job = file(intent, "/Contents 4 0 R", &[&stream("", FILL), &stream("/N 3", &rgb)]);
        let mut options = print();
        options.print.as_mut().unwrap().condition = None;
        made_with(&job, &options).has(&["/DefaultCMYK"]);
        options.cmyk_profile = None;
        let why = refused_with(&job, &options);
        assert!(why.contains("made for another colour space than CMYK"), "{why}");
    }

    #[test]
    fn graphics_states_keep_what_pdfa_allows() {
        let with = |state: &str, more: &[&[u8]]| {
            page(
                "/G gs 0 0 9 9 re f",
                &format!("/ExtGState << /G << {state} >> >>"),
                more,
            )
        };
        let same = "<< /FunctionType 2 /Domain [0 1] /N 1 >>";
        made(&with(&format!("/TR {same} /TR2 /Default /HTP [0 0]"), &[]))
            .did(&[
                "6.2.5 a graphics state's /TR, which changes nothing, is removed",
                "/HTP",
            ])
            .has(&["/TR2 /Default"]);
        made(&with("/TR2 [/Identity]", &[])).lacks(&["/TR2"]);
        let other = "<< /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >>";
        assert!(refused(&with(&format!("/TR {other}"), &[])).contains("a transfer function"));
        assert!(refused(&with("/TR 9", &[])).contains("a transfer function"));
        made(&with("/HT << /HalftoneType 6 >>", &[])).did(&["6.2.5 a halftone PDF/A does not allow is removed"]);
        made(&with("/BM /Odd", &[]))
            .did(&["6.2.10 a blend mode PDF does not have"])
            .has(&["/BM /Normal"]);
    }

    const TINT: &str = "<< /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [1 0 0] /N 1 >>";
    const NEAR: &str = "<< /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [0.9 0 0] /N 1 >>";
    const OTHER: &str = "<< /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [0 1 0] /N 1 >>";

    #[test]
    fn an_ink_is_the_same_everywhere() {
        let spaces = format!(
            "/ColorSpace << /A [/Separation /Ink /DeviceRGB {TINT}] /B [/Separation /Ink /DeviceRGB {NEAR}] \
             /C [/Separation /Own /DeviceRGB {NEAR}] /D [/Separation /Ink /DeviceCMYK {TINT}] /E [/Separation] /F [/Separation 1 2 3] >>"
        );
        let paint = "/A cs 1 sc /B cs 1 sc /C cs 1 sc /D cs 1 sc 0 0 9 9 re f";
        let made = made(&page(paint, &spaces, &[]));
        made.did(&["6.2.4.4 the ink Ink has one definition, the first there is x2"]);
        assert_eq!(made.text.matches("/C1 [0.9 0 0]").count(), 1, "{}", made.text);
        let clash = page(paint, &spaces.replace(NEAR, OTHER), &[]);
        assert!(refused(&clash).contains("the ink Ink is defined in ways that show different colours"));
    }

    /// The inks of a `DeviceN` colour space, taken out of its function.
    #[test]
    fn the_inks_of_a_device_n_space_are_described() {
        let with = |names: &str, rest: &str, tint: &[u8]| {
            let spaces = format!(
                "/ColorSpace << /N [/DeviceN [{names}] /DeviceRGB 5 0 R {rest}] /S [/Separation /Known /DeviceRGB {TINT}] /M [/DeviceN] /E [/Separation] >>"
            );
            let tints = "1 ".repeat(names.matches('/').count());
            page(&format!("/N cs {tints} scn /S cs 1 scn 0 0 9 9 re f"), &spaces, &[tint])
        };
        let calculator = stream("/FunctionType 4 /Domain [0 1 0 1 0 1] /Range [0 1 0 1 0 1]", b"{ }");
        made(&with("/One /Known /None", "null", &calculator))
            .did(&[
                "6.2.4.4 the ink One is described on its own x1",
                "the ink Known is described on its own x1",
            ])
            .holds(b"{ 0 0  }");
        made(&with("/One /Two /Three", "<< /Subtype /DeviceN >>", &calculator))
            .holds(b"{ 0 exch 0  }")
            .holds(b"{ 0 exch 0 exch  }");
        // Two inks of two samples each, in three colours of 4 bits: 000 and 0AF for the first alone.
        let samples = |rest: &str| {
            let dict = "/FunctionType 0 /Domain [0 1 0 1] /Range [0 1 0 1 0 1] /Size [2 2]";
            stream(&format!("{dict} {rest}"), &[0x00, 0x00, 0xAF, 0x12, 0x34, 0x56])
        };
        let mended = |rest: &str| made(&with("/One /Two", "", &samples(&format!("/BitsPerSample 4 {rest}"))));
        let made = mended("");
        made.has(&["/Encode [0.0 1.0]", "/Size [2]"]);
        made.holds(&[0x00, 0x00, 0xAF]);
        made.holds(&[0x00, 0x01, 0x23]);
        // Read from its end, and with colours of its own range.
        let back = mended("/Encode [1 0 1 0] /Decode [0 1 0 1 0 0.5]");
        back.has(&["/Decode [0.0 1.0 0.0 1.0 0.0 0.5]"]);
        back.holds(&[0x12, 0x34, 0x56]);
        // Functions that do not have what they say, or that nothing can be taken out of.
        let whole = b"<< /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [1 0 0] /N 1 >>";
        let short = [
            samples("/BitsPerSample 32"),
            samples(""),
            stream("/FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1 0 1]", b"none"),
            stream("/FunctionType 5", b""),
            whole.to_vec(),
        ];
        for function in short {
            assert!(refused(&with("/One /Two", "", &function)).contains("the ink One is described nowhere on its own"));
        }
        made_one(&with("/One", "", whole));
        let direct = with("/One /Two", "", whole);
        let direct = String::from_utf8(direct)
            .unwrap()
            .replace("/DeviceRGB 5 0 R", "/DeviceRGB /None");
        assert!(refused(direct.as_bytes()).contains("the ink One"));
    }

    #[track_caller]
    fn made_one(file: &[u8]) {
        made(file).did(&["the ink One is described on its own"]);
    }
}
