//! The document layer of the model: the catalog, pages, output intents, layers and metadata streams.

use std::rc::Rc;

use super::cos::{Cos, Text, Tree};
use super::expr::Val;
use super::{Cx, Link, Thing, graphics, interactive, xmp};
use crate::common::icc;
use crate::document::Value;

pub(crate) fn document<'a>(cx: &Cx<'a>, catalog: Cos<'a>) -> Link<'a> {
    let metadata = catalog.get("Metadata").filter(is_metadata);
    let names = catalog.get("Names");
    Thing::new("PDDocument")
        .prop("Version", catalog.name_at("Version"))
        .prop("containsAA", catalog.has("AA"))
        .prop("containsMetadata", metadata.is_some())
        .prop(
            "containsAlternatePresentations",
            names.is_some_and(|n| n.has("AlternatePresentations")),
        )
        .prop(
            "containsStructTreeRoot",
            catalog.get("StructTreeRoot").is_some_and(|s| s.is_dict()),
        )
        .prop("containsXRefStream", cx.doc.sections().iter().any(|s| s.stream))
        .prop("outputColorSpace", output_colour_space(&catalog))
        .links(move |cx| {
            let mut out: Vec<Link<'a>> = output_intents(&catalog).into_iter().collect();
            out.extend(cx.doc.pages().iter().map(|page| graphics::page(cx, page)));
            out.extend(metadata.map(|m| self::metadata(cx, m, true)));
            out.extend(interactive::form(cx, &catalog));
            out.extend(interactive::additional_actions(&catalog, "Catalog"));
            out.extend(interactive::action(catalog.get("OpenAction")));
            out.extend(interactive::outlines(&catalog));
            out.extend(catalog.get("OCProperties").filter(Cos::is_dict).map(layers));
            out.extend(interactive::structure(&catalog));
            out.extend(lang(&catalog));
            out.extend(
                catalog
                    .get("Perms")
                    .filter(|p| p.object.dict().is_some())
                    .map(|p| Thing::of("PDPerms", &p).link()),
            );
            out
        })
        .link()
}

/// The `/Lang` of a dictionary, when it is a string.
pub(crate) fn lang<'a>(of: &Cos<'a>) -> Option<Link<'a>> {
    string(of, "Lang", "CosLang")
}

/// The string under `key` of a dictionary, as a node of a type that extends `CosString`.
pub(crate) fn string<'a>(of: &Cos<'a>, key: &str, kind: &'static str) -> Option<Link<'a>> {
    match &of.get(key)?.object.value {
        Value::String(bytes, form) => Some(Rc::new(Text::new(kind, bytes, *form))),
        _ => None,
    }
}

/// Whether a value is a metadata stream by its keys.
pub(crate) fn is_metadata(value: &Cos<'_>) -> bool {
    value.is_stream()
        && value.name_at("Type").as_deref() == Some("Metadata")
        && value.name_at("Subtype").as_deref() == Some("XML")
}

pub(crate) fn metadata<'a>(_cx: &Cx<'a>, stream: Cos<'a>, main: bool) -> Link<'a> {
    let filters = stream
        .get("Filter")
        .map(|f| if f.object.array().is_some() { f.items() } else { vec![f] });
    let filters: Vec<String> = filters.unwrap_or_default().iter().filter_map(Cos::name).collect();
    Thing::of("PDMetadata", &stream)
        .prop("isCatalogMetadata", main)
        .prop("Filter", (!filters.is_empty()).then(|| filters.join(" ")))
        .links(move |cx| {
            let mut out: Vec<Link<'a>> = xmp::package(cx, stream, main).into_iter().collect();
            out.push(Rc::new(Tree {
                kind: "CosStream",
                value: stream,
            }));
            out
        })
        .link()
}

/// The output intents of the catalog or, in PDF/A-4, a page.
fn intents<'a>(of: &Cos<'a>) -> Vec<Cos<'a>> {
    let items = of.get("OutputIntents").map_or_default(|o| o.items());
    items.into_iter().filter(|o| o.object.dict().is_some()).collect()
}

/// An output intent's profile, when it is a stream.
fn profile<'a>(intent: &Cos<'a>) -> Option<Cos<'a>> {
    intent.get("DestOutputProfile").filter(Cos::is_stream)
}

/// The colour space of the first PDF/A output intent that has a profile.
pub(crate) fn output_colour_space(of: &Cos<'_>) -> Option<String> {
    let mut pdfa = intents(of)
        .into_iter()
        .filter(|i| i.name_at("S").as_deref() == Some("GTS_PDFA1"));
    pdfa.find_map(|i| Profile::read(&profile(&i)?).space)
}

pub(crate) fn output_intents<'a>(of: &Cos<'a>) -> Option<Link<'a>> {
    let intents = intents(of);
    let object = |intent: &Cos<'a>| intent.get("DestOutputProfile")?.num;
    let mut profiles: Vec<u32> = Vec::new();
    for num in intents.iter().filter_map(object) {
        if !profiles.contains(&num) {
            profiles.push(num);
        }
    }
    let listed: Vec<String> = profiles.iter().map(|num| format!("{num} 0")).collect();
    (!intents.is_empty()).then(|| {
        Thing::new("OutputIntents")
            .prop("sameOutputProfileIndirect", profiles.len() < 2)
            .prop("outputProfileIndirects", listed.join(","))
            .links(move |_| intents.iter().copied().map(output_intent).collect())
            .link()
    })
}

fn output_intent(intent: Cos<'_>) -> Link<'_> {
    let subtype = intent.name_at("S");
    let stream = profile(&intent);
    let object = intent.get("DestOutputProfile").and_then(|p| p.num);
    Thing::of("PDOutputIntent", &intent)
        .prop("S", subtype.clone())
        .prop("containsDestOutputProfileRef", intent.has("DestOutputProfileRef"))
        .prop("destOutputProfileIndirect", object.map(|num| num.to_string()))
        .prop("ICCProfileMD5", stream.and_then(|p| Profile::read(&p).id))
        .links(move |_| {
            let node = stream.map(|p| {
                Profile::read(&p)
                    .node("ICCOutputProfile")
                    .prop("S", subtype.clone())
                    .link()
            });
            node.into_iter().collect()
        })
        .link()
}

/// An ICC profile stream, as far as its header goes.
pub(crate) struct Profile {
    /// `/N` of the stream.
    components: Option<i64>,
    class: Option<String>,
    pub(crate) space: Option<String>,
    version: Option<f64>,
    /// What tells two profiles apart: the ID in the header, or the MD5 of the profile.
    pub(crate) id: Option<String>,
}

impl Profile {
    pub(crate) fn read(stream: &Cos<'_>) -> Self {
        Self::of(&stream.data(), stream.get("N").and_then(|n| n.int()))
    }

    /// The profile `data`, for a colour space of so many components.
    pub(crate) fn of(data: &[u8], components: Option<i64>) -> Self {
        // Four zero bytes are no signature.
        let signature = |at: usize| data.get(at..at + 4).filter(|b| **b != [0; 4]).map(super::cos::latin1);
        let version = data.get(8).zip(data.get(9)).map(|(major, minor)| {
            // veraPDF shifts the minor version's byte with its sign.
            #[expect(
                clippy::cast_possible_wrap,
                clippy::cast_sign_loss,
                reason = "veraPDF's own arithmetic"
            )]
            let minor = (*minor as i8 >> 4) as u8;
            format!("{major}.{minor}").parse().unwrap_or(f64::NAN)
        });
        Self {
            components,
            class: signature(12),
            space: signature(16),
            version,
            id: icc::identity(data).map(|id| super::cos::latin1(&id)),
        }
    }

    /// Whether the rules let a colour space, or an output intent when `output`, have it.
    pub(crate) fn is_allowed(&self, output: bool) -> bool {
        let class = self.class.as_deref();
        let space = self.space.as_deref();
        (matches!(class, Some("prtr" | "mntr")) || (!output && matches!(class, Some("scnr" | "spac"))))
            && (matches!(space, Some("RGB " | "CMYK" | "GRAY")) || (!output && space == Some("Lab ")))
            && self.version.is_some_and(|v| v < 5.0)
    }

    pub(crate) fn node<'a>(&self, kind: &'static str) -> Thing<'a> {
        Thing::new(kind)
            .prop("N", self.components)
            .prop("deviceClass", self.class.clone())
            .prop("colorSpace", self.space.clone())
            .prop("version", self.version)
    }
}

/// `/OCProperties`: the default configuration, then the others.
fn layers(properties: Cos<'_>) -> Link<'_> {
    Thing::of("PDOCProperties", &properties)
        .links(move |_| {
            let mut groups: Vec<String> = Vec::new();
            for group in properties.dicts("OCGs") {
                groups.push(group.get("Name").and_then(|n| n.text()).unwrap_or_default());
            }
            groups.sort();
            groups.dedup();
            let default = properties.get("D").filter(Cos::is_dict);
            let mut names: Vec<String> = Vec::new();
            let mut out = Vec::new();
            for config in default.into_iter().chain(properties.dicts("Configs")) {
                let name = config.get("Name").and_then(|n| n.text());
                let repeated = name.as_ref().is_some_and(|n| names.contains(n));
                names.extend(name.clone());
                let node = Thing::of("PDOCConfig", &config)
                    .prop("Name", name)
                    .prop("hasDuplicateName", repeated)
                    .prop("AS", usage_events(&config))
                    .prop("OCGsNotContainedInOrder", unordered(&config, &groups));
                out.push(node.link());
            }
            out
        })
        .link()
}

/// The events of `/AS`, run together; `None` without `/AS`.
fn usage_events(config: &Cos<'_>) -> Val {
    let events = config
        .get("AS")
        .map(|a| a.items().iter().filter_map(|e| e.name_at("Event")).collect::<String>());
    events.into()
}

/// The layers `/Order` leaves out, when there is an `/Order`.
fn unordered(config: &Cos<'_>, groups: &[String]) -> Option<String> {
    let order = config.get("Order").filter(|o| o.object.array().is_some())?;
    let mut left = groups.to_vec();
    let mut stack = vec![(order, 0)];
    while let Some((array, depth)) = stack.pop() {
        for item in array.items() {
            if let Some(name) = item.get("Name").and_then(|n| n.text()) {
                left.retain(|group| *group != name);
            }
            // An array that holds itself would never end.
            if item.object.array().is_some() && depth < 64 {
                stack.push((item, depth + 1));
            }
        }
    }
    (!left.is_empty()).then(|| left.join(","))
}
