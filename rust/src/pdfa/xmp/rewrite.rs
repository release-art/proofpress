//! Writing a packet anew so that it breaks no rule: what a property holds is kept in the form its schema gives it, a
//! property no schema has is declared in an extension schema of its own, and only what fits neither is left out.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use super::super::cos::Cos;
use super::super::{Flavour, Run, packet_is_valid, profile};
use super::{
    AUX, CAMERA, DC, EXIF, Form, Item, JOBS, Level, MEDIA, MM, PAGED, PDF, PDFA_EXTENSION, PDFA_FIELD, PDFA_ID,
    PDFA_PROPERTY, PDFA_SCHEMA, PDFA_TYPE, PHOTOSHOP, Packet, RDF, RIGHTS, Schemas, TIFF, Type, Types, XMP, array_of,
    container_node, packet, plain, predefined, schemas,
};
use crate::common::date;
use crate::document::Document;
use crate::findings::Level as XLevel;

/// A packet to put in a metadata stream's place, and what changed in it.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Rewritten {
    /// The packet; `None` when nothing of it is left, so the stream can go.
    pub(crate) packet: Option<Vec<u8>>,
    pub(crate) changes: Vec<String>,
}

/// What a PDF/X file says of itself, for [`rewrite`].
pub(crate) struct Pdfx<'a> {
    pub(crate) level: XLevel,
    /// What to call a document that has no title.
    pub(crate) title: &'a str,
    /// Whether the document information says that the file is trapped, when it says so either way.
    pub(crate) trapped: Option<bool>,
}

/// The prefixes the schemas' own specifications give them.
const PREFIXES: [(&str, &str); 20] = [
    (DC, "dc"),
    (PDF, "pdf"),
    (XMP, "xmp"),
    (MM, "xmpMM"),
    (RIGHTS, "xmpRights"),
    (JOBS, "xmpBJ"),
    (PAGED, "xmpTPg"),
    (MEDIA, "xmpDM"),
    (PHOTOSHOP, "photoshop"),
    (CAMERA, "crs"),
    (TIFF, "tiff"),
    (EXIF, "exif"),
    (AUX, "aux"),
    (PDFA_ID, "pdfaid"),
    (PDFA_EXTENSION, "pdfaExtension"),
    (PDFA_SCHEMA, "pdfaSchema"),
    (PDFA_PROPERTY, "pdfaProperty"),
    (PDFA_TYPE, "pdfaType"),
    (PDFA_FIELD, "pdfaField"),
    (PDFX_ID, "pdfxid"),
];

/// PDF/X's own namespace from X-4 on (ISO 15930-7, 6.11), and the one its older parts' entries of the document information
/// are copied to.
const PDFX_ID: &str = "http://www.npes.org/pdfx/ns/id/";
pub(crate) const PDFX: &str = "http://ns.adobe.com/pdfx/1.3/";

/// The document information's entries and the properties that say the same (ISO 19005-1, 6.7.3), with their types.
const INFO: [(&str, &str, &str, &str); 8] = [
    ("Title", DC, "title", "lang alt"),
    ("Author", DC, "creator", "seq text"),
    ("Subject", DC, "description", "lang alt"),
    ("Keywords", PDF, "Keywords", "text"),
    ("Creator", XMP, "CreatorTool", "text"),
    ("Producer", PDF, "Producer", "text"),
    ("CreationDate", XMP, "CreateDate", "date"),
    ("ModDate", XMP, "ModifyDate", "date"),
];

/// The packet of `stream`, the catalog's when `main`, written so that it is valid in `flavour`, or `None` when it is. The catalog's says
/// that the file is `flavour`, and what the document information `info` has that it lacks.
pub(crate) fn rewrite(
    doc: &Document,
    flavour: Flavour,
    stream: Option<Cos<'_>>,
    main: bool,
    info: Option<&Cos<'_>>,
    pdfx: Option<&Pdfx<'_>>,
) -> Option<Rewritten> {
    let claimed = stream.and_then(|s| super::claim(&s));
    let claim = (i32::from(flavour.part), conformance(flavour));
    let read = stream.as_ref().and_then(packet);
    if pdfx.is_none()
        && stream.is_some_and(|s| packet_is_valid(doc, flavour, s, main))
        && (!main || claimed.as_ref() == Some(&claim))
    {
        return None;
    }
    let mut changes = Vec::new();
    if stream.is_some() && read.is_none() {
        changes.push("metadata that cannot be read as XMP is replaced".to_owned());
    }
    // PDF/A-1, whose schemas are fewer, is not written.
    let level = Level::Later;
    // The other packets are read with the extension schemas of the catalog's.
    let extended = doc
        .catalog()
        .filter(|_| !main)
        .and_then(|catalog| Cos::entry(doc, catalog, "Metadata"))
        .and_then(|stream| packet(&stream));
    let extended = schemas(extended.and_then(|p| p.schemas).as_ref(), &Schemas::new(), level);
    let mut sound = Sound::new(doc, flavour, &extended, level, read.unwrap_or_default(), &mut changes);
    if main {
        let texts = INFO.iter().filter(|(_, ns, name, _)| sound.get(ns, name).is_none());
        let texts: Vec<Item> = texts
            .filter_map(|(key, ns, name, of)| {
                let text = info.and_then(|info| info.get(key)).and_then(|value| value.text())?;
                let text = text.trim_end_matches('\0');
                let simple = leaf(ns, name, text);
                (!escaped(text).trim().is_empty())
                    .then(|| mend(&Types::new(level), &simple, of))
                    .flatten()
            })
            .collect();
        for item in texts {
            changes.push(format!("{} is taken over from the document information", shown(&item)));
            sound.properties.push(item);
        }
        if let Some(pdfx) = pdfx {
            sound.pdfx(pdfx, doc, &mut changes);
        }
        if claimed.as_ref() != Some(&claim) {
            changes.push(match &claimed {
                Some((part, level)) => format!(
                    "the file is labelled PDF/A-{} and no longer PDF/A-{part}{}",
                    flavour.name,
                    level.to_lowercase()
                ),
                None => format!("the file is labelled PDF/A-{}", flavour.name),
            });
        }
        sound.properties.push(leaf(PDFA_ID, "part", &claim.0.to_string()));
        sound.properties.push(leaf(PDFA_ID, "conformance", &claim.1));
    }
    if changes.is_empty() {
        changes.push("the metadata packet is written anew, in UTF-8".to_owned());
    }
    Some(Rewritten {
        packet: (!sound.properties.is_empty()).then(|| sound.write()),
        changes,
    })
}

/// The conformance level a flavour's label has: `B` for `2b`.
fn conformance(flavour: Flavour) -> String {
    flavour.name.chars().skip(1).collect::<String>().to_uppercase()
}

fn leaf(ns: &str, name: &str, value: &str) -> Item {
    Item {
        ns: ns.to_owned(),
        name: name.to_owned(),
        value: value.to_owned(),
        ..Item::default()
    }
}

/// An array of `items`.
fn list(ns: &str, name: &str, form: Form, items: Vec<Item>) -> Item {
    Item {
        form,
        children: items,
        ..leaf(ns, name, "")
    }
}

/// A property as a reader knows it.
fn shown(item: &Item) -> String {
    let known = PREFIXES
        .iter()
        .find(|(ns, _)| *ns == item.ns)
        .map(|(_, prefix)| *prefix);
    match known.or(item.prefix.as_deref()) {
        Some(prefix) => format!("{prefix}:{}", item.name),
        None => item.name.clone(),
    }
}

/// The properties and the extension schemas of a packet that break no rule.
struct Sound {
    properties: Vec<Item>,
    container: Vec<Item>,
}

impl Sound {
    fn new(
        doc: &Document,
        flavour: Flavour,
        main: &Schemas,
        level: Level,
        read: Packet,
        changes: &mut Vec<String>,
    ) -> Self {
        let sound = |container: &Item| {
            let kept = super::super::graphics::Kept::default();
            let cx = super::super::Cx::new(doc, flavour, &kept, 0, std::rc::Rc::default());
            let known = schemas(Some(container), main, level);
            let profile = profile(flavour.profile);
            Run::new(&profile)
                .walk(container_node(container, &known), &cx)
                .failed
                .is_empty()
        };
        let mut container = read.schemas;
        if container.as_ref().is_some_and(|c| !sound(c)) {
            container = None;
            changes.push("extension schemas that break PDF/A's rules for them are left out".to_owned());
        }
        let known = schemas(container.as_ref(), main, level);
        let mut out = Self {
            properties: Vec::new(),
            container: container.map_or_default(|c| c.children),
        };
        for item in read.properties.into_iter().filter(|p| p.ns != PDFA_ID) {
            let find = |schemas: &'_ Schemas| {
                let schema = schemas.get(&item.ns)?;
                Some((schema.types.clone(), schema.properties.get(&item.name)?.clone()))
            };
            let extended = find(&known).or_else(|| find(main));
            let basic = || {
                Some((
                    std::rc::Rc::new(Types::new(level)),
                    predefined(level, &item.ns, &item.name)?.to_owned(),
                ))
            };
            let declared = extended.or_else(basic);
            let name = shown(&item);
            match declared {
                Some((types, of)) if types.fit(&item, &of) => out.properties.push(item),
                Some((types, of)) => match mend(&types, &item, &of) {
                    Some(mended) => {
                        changes.push(format!("{name} is written as the {of} its schema makes it"));
                        out.properties.push(mended);
                    }
                    None => changes.push(format!("{name} is left out: it is no {of}, as its schema makes it")),
                },
                None => match unknown(&item) {
                    Some(of) => {
                        out.declare(&item, of);
                        changes.push(format!(
                            "{name}, which no schema defines, is declared in an extension schema"
                        ));
                        out.properties.push(item);
                    }
                    None => changes.push(format!(
                        "{name} is left out: no schema defines it, and it is no plain value"
                    )),
                },
            }
        }
        out
    }

    fn get(&self, ns: &str, name: &str) -> Option<&Item> {
        self.properties.iter().find(|p| p.is(ns, name))
    }

    /// Say `value` under `name` alone, in the extension schema of the namespace when no other has it.
    fn put(&mut self, ns: &str, name: &str, value: &str) {
        self.properties.retain(|p| !p.is(ns, name));
        let item = leaf(ns, name, value);
        let of_it = |s: &&Item| s.text(PDFA_SCHEMA, "namespaceURI") == Some(ns);
        let mut listed = self
            .container
            .iter()
            .filter(of_it)
            .flat_map(|s| &s.children)
            .flat_map(|c| &c.children);
        let declared = listed.any(|p| p.text(PDFA_PROPERTY, "name") == Some(name));
        if !declared && predefined(Level::Later, ns, name).is_none() {
            let prefix = PREFIXES
                .iter()
                .find(|(known, _)| *known == ns)
                .map(|(_, prefix)| (*prefix).to_owned());
            self.declare(&Item { prefix, ..item.clone() }, "Text");
        }
        self.properties.push(item);
    }

    /// Say what PDF/X-4 asks for (ISO 15930-7, 6.9 to 6.11): what the packet has stays.
    fn pdfx(&mut self, pdfx: &Pdfx<'_>, doc: &Document, changes: &mut Vec<String>) {
        let now = date::Date::now().xmp();
        let has = |own: &Self, ns, name| own.get(ns, name).is_some_and(|p| !p.value.trim().is_empty());
        let mut added = Vec::new();
        for (name, value) in [("CreateDate", &now), ("ModifyDate", &now)] {
            if self.get(XMP, name).is_none_or(|p| date::parse_xmp(&p.value).is_none()) {
                self.put(XMP, name, value);
                added.push(format!("xmp:{name}"));
            }
        }
        self.put(XMP, "MetadataDate", &now);
        let id = md5::compute([doc.file(), now.as_bytes()].concat())
            .0
            .map(|b| format!("{b:02x}"))
            .concat();
        let id: Vec<&str> = [0..8, 8..12, 12..16, 16..20, 20..32]
            .into_iter()
            .filter_map(|part| id.get(part))
            .collect();
        let id = format!("uuid:{}", id.join("-"));
        for (name, value) in [
            ("DocumentID", id.as_str()),
            ("VersionID", "1"),
            ("RenditionClass", "default"),
        ] {
            if !has(self, MM, name) {
                self.put(MM, name, value);
                added.push(format!("xmpMM:{name}"));
            }
        }
        if !added.is_empty() {
            changes.push(format!("{}, which PDF/X asks for, are added", added.join(", ")));
        }
        let titled = self
            .get(DC, "title")
            .is_some_and(|t| t.children.iter().any(|c| !c.value.trim().is_empty()));
        if !titled {
            self.properties.retain(|p| !p.is(DC, "title"));
            let title = Item {
                lang: Some("x-default".to_owned()),
                ..leaf("", "[]", pdfx.title)
            };
            self.properties.push(list(DC, "title", Form::Alt(true), vec![title]));
            changes.push(format!("the document has no title and is called \"{}\"", pdfx.title));
        }
        let said = self.get(PDF, "Trapped").and_then(|t| match t.value.as_str() {
            "True" => Some(true),
            "False" => Some(false),
            _ => None,
        });
        let trapped = pdfx.trapped.or(said);
        self.put(PDF, "Trapped", if trapped == Some(true) { "True" } else { "False" });
        if trapped.is_none() {
            changes.push("the file does not say that it is trapped, so it says that it is not".to_owned());
        }
        self.properties.retain(|p| p.ns != PDFX_ID);
        self.properties
            .retain(|p| p.ns != PDFX || !p.name.starts_with("GTS_PDFX"));
        // The older parts have the label in the document information alone.
        if pdfx.level == XLevel::X4 {
            self.put(PDFX_ID, "GTS_PDFXVersion", "PDF/X-4");
        }
        changes.push(format!(
            "the file is labelled {}",
            pdfx.level.title().unwrap_or_default()
        ));
    }

    /// Add `item`, whose type is `of`, to the extension schema of its namespace.
    fn declare(&mut self, item: &Item, of: &str) {
        // Of several for one namespace the last counts.
        let at = self
            .container
            .iter()
            .rposition(|s| s.text(PDFA_SCHEMA, "namespaceURI") == Some(&item.ns));
        let at = at.unwrap_or_else(|| {
            self.container.push(Item {
                form: Form::Struct,
                children: vec![
                    leaf(PDFA_SCHEMA, "schema", &format!("Properties of {}", item.ns)),
                    leaf(PDFA_SCHEMA, "namespaceURI", &item.ns),
                    leaf(PDFA_SCHEMA, "prefix", &prefix_of(item)),
                    list(PDFA_SCHEMA, "property", Form::Seq, Vec::new()),
                ],
                ..Item::default()
            });
            self.container.len() - 1
        });
        let entry = Item {
            form: Form::Struct,
            children: vec![
                leaf(PDFA_PROPERTY, "name", &item.name),
                leaf(PDFA_PROPERTY, "valueType", of),
                leaf(PDFA_PROPERTY, "category", "external"),
                leaf(
                    PDFA_PROPERTY,
                    "description",
                    &format!("{}, as the file had it", item.name),
                ),
            ],
            ..Item::default()
        };
        let schema = self.container.get_mut(at).into_iter();
        let listed = schema.flat_map(|s| {
            if !s.children.iter().any(|c| c.is(PDFA_SCHEMA, "property")) {
                s.children.push(list(PDFA_SCHEMA, "property", Form::Seq, Vec::new()));
            }
            &mut s.children
        });
        for properties in listed.filter(|c| c.is(PDFA_SCHEMA, "property")) {
            properties.children.push(entry.clone());
        }
    }

    /// The packet as text.
    fn write(&self) -> Vec<u8> {
        let mut items: Vec<Item> = self.properties.clone();
        if !self.container.is_empty() {
            items.push(list(PDFA_EXTENSION, "schemas", Form::Bag, self.container.clone()));
        }
        let mut names = Names::default();
        for item in &items {
            names.meet(item);
        }
        let mut out = String::from("<?xpacket begin=\"\u{FEFF}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n");
        let _ = write!(
            out,
            "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"{RDF}\">\n<rdf:Description rdf:about=\"\""
        );
        for (ns, prefix) in &names.0 {
            let _ = write!(out, " xmlns:{prefix}=\"{}\"", escaped(ns));
        }
        out.push_str(">\n");
        for item in &items {
            names.element(item, &mut out);
            out.push('\n');
        }
        out.push_str("</rdf:Description>\n</rdf:RDF></x:xmpmeta>\n<?xpacket end=\"w\"?>");
        out.into_bytes()
    }
}

fn prefix_of(item: &Item) -> String {
    item.prefix.clone().unwrap_or_else(|| "ns".to_owned())
}

/// The type to declare for a property no schema defines, when it is text or a list of texts.
fn unknown(item: &Item) -> Option<&'static str> {
    let texts = item.children.iter().all(|c| c.form == Form::Simple);
    Some(match item.form {
        Form::Simple => "Text",
        Form::Bag if texts => "bag Text",
        Form::Seq if texts => "seq Text",
        Form::Alt(true) if texts => "Lang Alt",
        Form::Alt(false) if texts => "alt Text",
        _ => return None,
    })
}

/// `item` with what it says in the form of the type `name`; `None` when it says nothing that fits.
fn mend(types: &Types, item: &Item, name: &str) -> Option<Item> {
    if types.fit(item, name) {
        return Some(item.clone());
    }
    let name = plain(name);
    let shell = |form| Item {
        form,
        value: String::new(),
        children: Vec::new(),
        ..item.clone()
    };
    if let Some((array, of)) = array_of(&name) {
        let form = match array {
            "bag" => Form::Bag,
            "seq" => Form::Seq,
            _ => Form::Alt(false),
        };
        let children = match item.form {
            Form::Simple if item.value.is_empty() => Vec::new(),
            Form::Simple | Form::Struct => vec![Item {
                ns: String::new(),
                name: "[]".to_owned(),
                ..item.clone()
            }],
            _ => item.children.clone(),
        };
        let fit: Vec<Item> = children.iter().filter_map(|c| mend(types, c, of)).collect();
        return (children.is_empty() || !fit.is_empty()).then(|| Item {
            children: fit,
            ..shell(form)
        });
    }
    types.find(&name).and_then(|(inner, found)| match found {
        Type::Text(valid) => {
            let texts = item.children.iter().filter(|c| c.form == Form::Simple);
            let texts: Vec<&str> = match item.form {
                Form::Simple => vec![&item.value],
                Form::Struct => return None,
                _ => texts.map(|c| c.value.as_str()).collect(),
            };
            let text = texts.join(", ");
            let text = text.trim();
            let dated = || date::parse_pdf(text).or_else(|| date::parse_xmp(text)).map(|d| d.xmp());
            let written = match (name.as_str(), text.to_lowercase().as_str()) {
                ("boolean", "true" | "1" | "yes") => "True".to_owned(),
                ("boolean", "false" | "0" | "no") => "False".to_owned(),
                ("date", _) => dated()?,
                _ => text.to_owned(),
            };
            valid(&written).then(|| Item {
                value: written,
                ..shell(Form::Simple)
            })
        }
        Type::LangAlt => {
            let mut children: Vec<Item> = match item.form {
                Form::Simple => vec![leaf("", "[]", &item.value)],
                Form::Struct => return None,
                _ => item
                    .children
                    .iter()
                    .filter(|c| c.form == Form::Simple)
                    .cloned()
                    .collect(),
            };
            children.first_mut()?.lang.get_or_insert("x-default".to_owned());
            let mut met = BTreeSet::from([None]);
            children.retain(|c| met.insert(c.lang.clone()));
            Some(Item {
                children,
                ..shell(Form::Alt(true))
            })
        }
        Type::Struct(ns, fields) => {
            let field = |c: &Item| {
                let of = fields.get(&c.name).filter(|_| c.ns == ns)?;
                mend(inner, c, of)
            };
            let children: Vec<Item> = item.children.iter().filter_map(field).collect();
            (item.form == Form::Struct && !children.is_empty()).then(|| Item {
                children,
                ..shell(Form::Struct)
            })
        }
    })
}

/// The prefix each namespace is written with.
#[derive(Default)]
struct Names(BTreeMap<String, String>);

impl Names {
    /// Give the namespaces of `item` and all in it a prefix.
    fn meet(&mut self, item: &Item) {
        if !item.ns.is_empty() && !self.0.contains_key(&item.ns) {
            let known = PREFIXES.iter().find(|(ns, _)| *ns == item.ns);
            let own = known.map_or_else(|| prefix_of(item), |(_, prefix)| (*prefix).to_owned());
            let taken = |p: &str| {
                matches!(p, "rdf" | "x" | "xml" | "xmlns")
                    || self.0.values().any(|v| v == p)
                    || known.is_none() && PREFIXES.iter().any(|(_, known)| *known == p)
            };
            let spare = (1..).map(|n| format!("ns{n}"));
            let prefix = std::iter::once(own).chain(spare).find(|p| !taken(p));
            self.0.insert(item.ns.clone(), prefix.unwrap_or_default());
        }
        item.children.iter().for_each(|c| self.meet(c));
    }

    fn element(&self, item: &Item, out: &mut String) {
        let prefix = self.0.get(&item.ns).map(String::as_str);
        let name = match prefix {
            Some(prefix) => format!("{prefix}:{}", item.name),
            None => "rdf:li".to_owned(),
        };
        let _ = write!(out, "<{name}");
        if let Some(lang) = &item.lang {
            let _ = write!(out, " xml:lang=\"{}\"", escaped(lang));
        }
        let array = match item.form {
            Form::Simple => {
                let _ = write!(out, ">{}</{name}>", escaped(&item.value));
                return;
            }
            Form::Struct => {
                out.push_str(" rdf:parseType=\"Resource\">");
                None
            }
            Form::Bag => Some("Bag"),
            Form::Seq => Some("Seq"),
            Form::Alt(_) => Some("Alt"),
        };
        if let Some(array) = array {
            let _ = write!(out, "><rdf:{array}>");
        }
        item.children.iter().for_each(|c| self.element(c, out));
        if let Some(array) = array {
            let _ = write!(out, "</rdf:{array}>");
        }
        let _ = write!(out, "</{name}>");
    }
}

/// `text` for an element or an attribute, without the characters XML has none of.
fn escaped(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\r' => out.push_str("&#xD;"),
            '\t' | '\n' => out.push(c),
            '\0'..='\x1F' | '\x7F' | '\u{FFFE}' | '\u{FFFF}' => out.push(' '),
            _ => out.push(c),
        }
    }
    out
}
