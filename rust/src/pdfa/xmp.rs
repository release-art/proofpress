//! The metadata layer of the model: XMP packets, their properties and extension schemas, and the document information.
//!
//! veraPDF reads packets with a fork of Adobe's XMP toolkit, which repairs some broken packets, refuses some sound RDF
//! and keeps the prefixes the rules ask for. `common::xmp` follows the specification instead, for PDF/X, so the tree is
//! built here, from the same XML parser.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::LazyLock;

use regex::{Captures, Regex};
use roxmltree::{Document as Xml, Node as Element, ParsingOptions};

use super::cos::{Cos, Tree};
use super::expr::Val;
use super::{Cx, Link, Node, Thing};
use crate::common::date::days_from_civil;
use crate::common::xmp::{self, RDF};
use crate::document::Value;

const XML: &str = "http://www.w3.org/XML/1998/namespace";
const DC: &str = "http://purl.org/dc/elements/1.1/";
const PDF: &str = "http://ns.adobe.com/pdf/1.3/";
const XMP: &str = "http://ns.adobe.com/xap/1.0/";
const MM: &str = "http://ns.adobe.com/xap/1.0/mm/";
const RIGHTS: &str = "http://ns.adobe.com/xap/1.0/rights/";
const JOBS: &str = "http://ns.adobe.com/xap/1.0/bj/";
const PAGED: &str = "http://ns.adobe.com/xap/1.0/t/pg/";
const MEDIA: &str = "http://ns.adobe.com/xmp/1.0/DynamicMedia/";
const PHOTOSHOP: &str = "http://ns.adobe.com/photoshop/1.0/";
const CAMERA: &str = "http://ns.adobe.com/camera-raw-settings/1.0/";
const TIFF: &str = "http://ns.adobe.com/tiff/1.0/";
const EXIF: &str = "http://ns.adobe.com/exif/1.0/";
const AUX: &str = "http://ns.adobe.com/exif/1.0/aux/";
const PDFA_ID: &str = "http://www.aiim.org/pdfa/ns/id/";
const PDFA_EXTENSION: &str = "http://www.aiim.org/pdfa/ns/extension/";
const PDFA_SCHEMA: &str = "http://www.aiim.org/pdfa/ns/schema#";
const PDFA_PROPERTY: &str = "http://www.aiim.org/pdfa/ns/property#";
const PDFA_TYPE: &str = "http://www.aiim.org/pdfa/ns/type#";
const PDFA_FIELD: &str = "http://www.aiim.org/pdfa/ns/field#";

/// How deep a packet's elements may nest: as deep as recent Java parsers let them. No real one comes near it.
const DEEPEST: usize = 100;

// ---- The packet ----

/// What a value is made of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Form {
    #[default]
    Simple,
    Struct,
    Bag,
    Seq,
    /// An alternative, and whether any item of it has a language.
    Alt(bool),
}

impl Form {
    fn is_array(self) -> bool {
        matches!(self, Self::Bag | Self::Seq | Self::Alt(_))
    }
}

/// A property, a field of a structure or an item of an array.
#[derive(Clone, Debug, Default, PartialEq)]
struct Item {
    /// Its namespace: empty for an array's item.
    ns: String,
    name: String,
    /// The prefix it was written with, unless its namespace is the default one.
    prefix: Option<String>,
    form: Form,
    /// Its text; empty for a structure or an array.
    value: String,
    children: Vec<Item>,
    lang: Option<String>,
    /// The namespaces and names of its other qualifiers.
    qualifiers: Vec<(String, String)>,
}

impl Item {
    fn is(&self, ns: &str, name: &str) -> bool {
        self.ns == ns && self.name == name
    }

    fn child(&self, ns: &str, name: &str) -> Option<&Self> {
        self.children.iter().find(|c| c.is(ns, name))
    }

    /// The child's items, when the child is there and is an array.
    fn array(&self, ns: &str, name: &str) -> Option<&[Self]> {
        let child = self.child(ns, name).filter(|c| c.form.is_array())?;
        Some(&child.children)
    }

    /// The child's text, empty when it is no text.
    fn text(&self, ns: &str, name: &str) -> Option<&str> {
        self.child(ns, name).map(|c| c.value.as_str())
    }

    /// Add a child, `rdf:value` first; `None` where one may not be.
    fn push(&mut self, mut child: Self) -> Option<()> {
        if child.is(RDF, "value") {
            self.children.insert(0, child);
            return (self.form == Form::Struct).then_some(());
        }
        if child.is(RDF, "li") {
            child.ns.clear();
            "[]".clone_into(&mut child.name);
            self.children.push(child);
            return self.form.is_array().then_some(());
        }
        self.children.push(child);
        Some(())
    }

    /// Give it the language `lang`; it can have one only.
    fn speak(&mut self, lang: Option<String>) -> Option<()> {
        let twice = self.lang.is_some() && lang.is_some();
        self.lang = self.lang.take().or(lang);
        (!twice).then_some(())
    }

    /// Finish an item whose children are all there: no two may share a name, a structure with an `rdf:value` is that
    /// value with the other fields as its qualifiers, and an alternative finds its languages.
    fn finish(mut self) -> Option<Self> {
        distinct(&self.children)?;
        if self.children.first().is_some_and(|c| c.is(RDF, "value")) {
            let value = self.children.remove(0);
            self.speak(value.lang)?;
            self.qualifiers.extend(value.qualifiers);
            for field in std::mem::replace(&mut self.children, value.children) {
                if field.is(XML, "lang") {
                    self.speak(Some(field.value))?;
                } else {
                    self.qualifiers.push((field.ns, field.name));
                }
            }
            let met: HashSet<_> = self.qualifiers.iter().collect();
            (met.len() == self.qualifiers.len()).then_some(())?;
            self.form = value.form;
            self.value = value.value;
        } else if matches!(self.form, Form::Alt(_)) && self.children.iter().any(|c| c.lang.is_some()) {
            self.form = Form::Alt(true);
            // The default goes first, and an item it was second to takes its text.
            if let Some(at) = self
                .children
                .iter()
                .skip(1)
                .position(|c| c.lang.as_deref() == Some("x-default"))
            {
                let head = self.children.get_mut(..at + 2).unwrap_or_default();
                head.rotate_right(1);
                if let [default, other] = head {
                    other.value.clone_from(&default.value);
                }
            }
        }
        Some(self)
    }

    /// The text of a language alternative's default, as veraPDF picks it: the default, the first item in a language
    /// starting with x, or the first of all. `None` when an item before it is no text or has no language.
    fn localised(&self) -> Option<&str> {
        let mut pick = None;
        if self.form == Form::Alt(true) {
            for item in &self.children {
                let lang = item.lang.as_deref().filter(|_| item.form == Form::Simple)?;
                if lang == "x-default" {
                    return Some(&item.value);
                }
                if pick.is_none() && lang.starts_with('x') {
                    pick = Some(item);
                }
            }
            pick = pick.or(self.children.first());
        }
        pick.map(|item| item.value.as_str())
    }
}

/// `None` when two items share a name; an array's items have none.
fn distinct(items: &[Item]) -> Option<()> {
    let mut met = HashSet::new();
    items
        .iter()
        .all(|i| i.ns.is_empty() || met.insert((&i.ns, &i.name)))
        .then_some(())
}

/// A packet, as far as the rules look at it. One without an `rdf:RDF` is an empty one, not a broken one.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Packet {
    properties: Vec<Item>,
    /// The container of the extension schemas.
    schemas: Option<Item>,
    /// What the `<?xpacket?>` before the `rdf:RDF` says.
    header: String,
    encoding: Option<&'static str>,
}

/// A character reference to a control character, in the lengths veraPDF looks for.
static REFERENCE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new("&#(x[0-9A-Fa-f]{0,4}|[0-9]{1,5});").ok());

/// A tag that takes a prefix back. `\s` is not for use here: it needs tables of `regex` that only the tests have.
static UNDECLARED: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r#"<(?:[^<>"']|"[^"]*"|'[^']*')*[ \t\r\n]xmlns:[^ \t\r\n=]+[ \t\r\n]*=[ \t\r\n]*(?:""|'')"#).ok()
});

fn is_control(code: u32) -> bool {
    code == 0x7F || code < 0x20 && !matches!(code, 0x09 | 0x0A | 0x0D)
}

/// The packet's text and the encoding it is in by its first bytes. `<?xml encoding?>` never changes the encoding
/// veraPDF names, but Latin-1 is read as declared.
// ponytail: any other declared encoding is read as UTF-8; a table each if a file ever needs one.
fn decode(bytes: &[u8]) -> Option<(String, &'static str)> {
    // A mark tells the reader what it would not find out alone.
    let (mark, encoding): (&[u8], _) = match bytes {
        [0xFE, 0xFF, ..] => (b"", "UTF-16BE"),
        [0xFF, 0xFE, 0, 0, ..] => (b"", "UTF-32"),
        [0xFF, 0xFE, ..] => (b"", "UTF-16LE"),
        [0, 0, 0xFE, 0xFF, ..] => (b"", "UTF-32BE"),
        [0, 0, 0, b'<', ..] => (&[0, 0, 0xFE, 0xFF], "ISO-10646-UCS-4"),
        [b'<', 0, 0, 0, ..] => (&[0xFF, 0xFE, 0, 0], "ISO-10646-UCS-4"),
        [0, b'<', ..] => (&[0xFE, 0xFF], "UTF-16BE"),
        [b'<', 0, ..] => (&[0xFF, 0xFE], "UTF-16LE"),
        _ => (b"", "UTF-8"),
    };
    let declaration = bytes
        .strip_prefix(b"<?xml ")
        .and_then(|b| b.split(|b| *b == b'>').next());
    let declaration = declaration.unwrap_or_default().to_ascii_lowercase();
    if declaration.windows(10).any(|w| w == b"iso-8859-1") {
        return Some((super::cos::latin1(bytes), encoding));
    }
    Some((xmp::decode(&[mark, bytes].concat())?, encoding))
}

/// The characters Windows-1252 has for 0x80 to 0x9F, with a space for those it leaves out.
const CP1252: &str = "€ ‚ƒ„…†‡ˆ‰Š‹Œ Ž  ‘’“”•–—˜™š›œ žŸ";

/// What veraPDF makes of a packet no XML parser takes: bytes that are no UTF-8 are read as Windows-1252, and control
/// characters, or references to them, as spaces.
fn repair(bytes: &[u8]) -> Option<(String, &'static str)> {
    // The mark of UTF-8 is not taken off again.
    (!bytes.starts_with(b"\xEF\xBB\xBF")).then_some(())?;
    let (text, encoding) = match decode(bytes) {
        Some(found) if found.1 != "UTF-8" => found,
        _ => {
            let mut text = String::new();
            for chunk in bytes.utf8_chunks() {
                text.push_str(chunk.valid());
                text.extend(chunk.invalid().iter().map(|&b| {
                    let special = b.checked_sub(0x80).and_then(|at| CP1252.chars().nth(at.into()));
                    special.unwrap_or(char::from(b))
                }));
            }
            (text, "UTF-8")
        }
    };
    let text: String = text
        .chars()
        .map(|c| if is_control(c.into()) { ' ' } else { c })
        .collect();
    let space = |found: &Captures<'_>| {
        let digits = found.get(1).map_or("", |m| m.as_str());
        let code = digits
            .strip_prefix('x')
            .map_or_else(|| digits.parse(), |hex| u32::from_str_radix(hex, 16));
        let code = code.unwrap_or(0);
        // The code is cut to sixteen bits.
        let text = if is_control(code & 0xFFFF) {
            " "
        } else {
            found.get(0).map_or("", |m| m.as_str())
        };
        text.to_owned()
    };
    Some((
        REFERENCE
            .iter()
            .fold(text, |text, r| r.replace_all(&text, space).into_owned()),
        encoding,
    ))
}

impl Packet {
    /// The packet in `bytes`, or `None` where veraPDF cannot read one.
    fn parse(bytes: &[u8]) -> Option<Self> {
        let read = |(text, encoding): (String, &'static str)| {
            let options = ParsingOptions {
                allow_dtd: false,
                ..ParsingOptions::default()
            };
            // The outer `None` is no XML, which can be repaired; the inner one is no XMP, which cannot.
            Xml::parse_with_options(&text, options)
                .ok()
                .map(|xml| Self::read(&xml, encoding))
        };
        decode(bytes).and_then(read).or_else(|| repair(bytes).and_then(read))?
    }

    fn read(xml: &Xml<'_>, encoding: &'static str) -> Option<Self> {
        // An element's ancestors are itself, the elements around it and the document.
        if xml
            .descendants()
            .any(|n| n.is_element() && n.ancestors().nth(DEEPEST + 1).is_some())
        {
            return None;
        }
        let mut header = String::new();
        let Some(rdf) = find_rdf(xml.root(), &mut header) else {
            return Some(Self::default());
        };
        let source = Source(xml.input_text());
        // Two things XML does not allow and the parser lets pass: an instruction named xml, or with no space after
        // its name, and a prefix taken back.
        let bad_instruction = |node: Element<'_, '_>| {
            node.pi().is_some_and(|pi| {
                let text = source
                    .0
                    .get(node.range())
                    .and_then(|s| s.get(2 + pi.target.len()..))
                    .unwrap_or_default();
                let apart = text.starts_with("?>") || text.starts_with([' ', '\t', '\r', '\n']);
                !apart || pi.target.eq_ignore_ascii_case("xml")
            })
        };
        if xml.descendants().any(bad_instruction) || UNDECLARED.iter().any(|r| r.is_match(source.0)) {
            return None;
        }
        // The parser takes a CDATA section for no text, and nothing else may be there.
        if source.0.get(rdf.range()).is_some_and(|s| s.contains("<![CDATA[")) {
            return None;
        }
        let mut about = "";
        let mut root = Item::default();
        for node in content(rdf) {
            let subject = source
                .attributes(node)
                .into_iter()
                .find(|(name, _)| special(name) == Some("about"));
            let subject = subject.map_or("", |(_, value)| value);
            // Every description is about the same thing, or does not say.
            (about.is_empty() || subject.is_empty() || subject == about).then_some(())?;
            about = if about.is_empty() { subject } else { about };
            (special(&source.element(node)) == Some("Description")).then_some(())?;
            source.node(&mut root, node)?;
        }
        distinct(&root.children)?;
        let is_schemas = |item: &Item| item.is(PDFA_EXTENSION, "schemas");
        let at = root.children.iter().position(is_schemas);
        Some(Self {
            schemas: at.map(|at| root.children.remove(at)),
            properties: root.children,
            header,
            encoding: Some(encoding),
        })
    }

    fn get(&self, ns: &str, name: &str) -> Option<&Item> {
        self.properties.iter().find(|p| p.is(ns, name))
    }

    /// The text of a simple property.
    fn simple(&self, ns: &str, name: &str) -> Option<&str> {
        self.get(ns, name)
            .filter(|p| p.form == Form::Simple)
            .map(|p| p.value.as_str())
    }
}

/// The first `rdf:RDF` under `node`, putting what the last `<?xpacket?>` on the way to it says in `header`. An
/// `x:xmpmeta` ends the search on its level, with an `rdf:RDF` or without.
fn find_rdf<'a, 'i>(node: Element<'a, 'i>, header: &mut String) -> Option<Element<'a, 'i>> {
    for child in node.children() {
        if let Some(pi) = child.pi().filter(|pi| pi.target == "xpacket") {
            pi.value.unwrap_or_default().clone_into(header);
        }
        let name = child.tag_name();
        if name.namespace() == Some(RDF) && name.name() == "RDF" {
            return Some(child);
        }
        let meta = name.namespace() == Some("adobe:ns:meta/") && matches!(name.name(), "xmpmeta" | "xapmeta");
        let found = find_rdf(child, header);
        if meta || found.is_some() {
            return found;
        }
    }
    None
}

/// A name as XML has it.
struct Name<'a> {
    ns: Option<&'a str>,
    local: &'a str,
    /// With its prefix, as written.
    written: &'a str,
}

impl Name<'_> {
    fn is(&self, ns: &str, local: &str) -> bool {
        self.ns == Some(ns) && self.local == local
    }

    /// An item of this name, which must have a namespace.
    fn item(&self, value: &str) -> Option<Item> {
        // An old name of Dublin Core.
        let ns = self
            .ns
            .map(|ns| if ns == "http://purl.org/dc/1.1/" { DC } else { ns })?;
        Some(Item {
            ns: ns.to_owned(),
            name: self.local.to_owned(),
            prefix: self.written.split_once(':').map(|(prefix, _)| prefix.to_owned()),
            value: value.to_owned(),
            ..Item::default()
        })
    }
}

/// The local name, when it is one RDF gives a meaning of its own.
fn special<'a>(name: &Name<'a>) -> Option<&'a str> {
    const NAMES: [&str; 12] = [
        "RDF",
        "ID",
        "about",
        "parseType",
        "resource",
        "nodeID",
        "datatype",
        "Description",
        "li",
        "aboutEach",
        "aboutEachPrefix",
        "bagID",
    ];
    (name.ns == Some(RDF) && NAMES.contains(&name.local)).then_some(name.local)
}

/// A node's children; comments are nothing.
fn content<'a, 'i>(node: Element<'a, 'i>) -> impl Iterator<Item = Element<'a, 'i>> {
    node.children().filter(|n| !n.is_comment() && !is_blank(*n))
}

/// Whether a node is white space, by Java's reckoning.
fn is_blank(node: Element<'_, '_>) -> bool {
    let space = |c: char| c.is_whitespace() && !matches!(c, '\u{85}' | '\u{A0}' | '\u{2007}' | '\u{202F}');
    node.is_text() && node.text().unwrap_or_default().chars().all(space)
}

/// A language tag in the case veraPDF gives it. Only `x-default` as written is the default.
fn language(tag: &str) -> String {
    if tag == "x-default" {
        return tag.to_owned();
    }
    let tag = tag.replace(' ', "").replace('_', "-");
    let parts = tag.split('-').enumerate();
    let parts = parts.map(|(at, part)| {
        if at == 1 {
            part.to_uppercase()
        } else {
            part.to_lowercase()
        }
    });
    parts.collect::<Vec<_>>().join("-")
}

/// The packet's text: names as written are cut from it.
struct Source<'a>(&'a str);

impl<'a> Source<'a> {
    fn element(&self, node: Element<'a, '_>) -> Name<'a> {
        let tag = self.0.get(node.range()).unwrap_or_default().trim_start_matches('<');
        Name {
            ns: node.tag_name().namespace(),
            local: node.tag_name().name(),
            written: tag
                .split(|c: char| c.is_whitespace() || matches!(c, '/' | '>'))
                .next()
                .unwrap_or_default(),
        }
    }

    /// The attributes, in the order Java's parser keeps them: by name as written.
    fn attributes(&self, node: Element<'a, '_>) -> Vec<(Name<'a>, &'a str)> {
        let named = |a: roxmltree::Attribute<'a, '_>| {
            let written = self.0.get(a.range_qname()).unwrap_or_default();
            // In an element of RDF, two attributes may leave the namespace out.
            let short = a.namespace().is_none() && matches!(a.name(), "about" | "ID");
            let ns = if short && node.tag_name().namespace() == Some(RDF) {
                Some(RDF)
            } else {
                a.namespace()
            };
            (
                Name {
                    ns,
                    local: a.name(),
                    written,
                },
                a.value(),
            )
        };
        let mut out: Vec<_> = node.attributes().map(named).collect();
        out.sort_by_key(|(name, _)| name.written);
        out
    }

    /// A node element's attributes and children, added to `parent`. `None` for what the toolkit refuses, here and below.
    fn node(&self, parent: &mut Item, node: Element<'a, '_>) -> Option<()> {
        matches!(special(&self.element(node)), None | Some("Description")).then_some(())?;
        let mut subjects = 0;
        for (name, value) in self.attributes(node) {
            match special(&name) {
                None => parent.push(name.item(value)?)?,
                Some("about" | "ID" | "nodeID") => subjects += 1,
                Some(_) => return None,
            }
        }
        (subjects < 2).then_some(())?;
        self.properties(parent, node)
    }

    fn properties(&self, parent: &mut Item, node: Element<'a, '_>) -> Option<()> {
        content(node).try_for_each(|child| self.property(parent, child))
    }

    fn property(&self, parent: &mut Item, node: Element<'a, '_>) -> Option<()> {
        let name = self.element(node);
        // Text is no element, and has no namespace.
        if !matches!(special(&name), None | Some("li")) {
            return None;
        }
        let attributes = self.attributes(node);
        let empty = !node.children().any(|n| !n.is_comment());
        let deciding = attributes.iter().find(|(name, _)| !name.is(XML, "lang"));
        let item = name.item("")?;
        let item = match deciding {
            Some((name, _)) if attributes.len() < 4 && name.is(RDF, "datatype") => {
                Self::literal(item, node, &attributes)
            }
            Some((name, "Resource")) if attributes.len() < 4 && name.is(RDF, "parseType") => {
                self.resource(item, node, &attributes)
            }
            None if !empty && node.children().all(|n| n.is_text() || n.is_comment()) => {
                Self::literal(item, node, &attributes)
            }
            None if !empty => {
                // An old form of history, passed over whole in the packet itself, which has no name.
                if parent.name.is_empty() && name.written == "iX:changes" {
                    return Some(());
                }
                self.compound(item, node, &attributes)
            }
            _ if empty => Self::attributed(item, &attributes),
            _ => None,
        };
        parent.push(item?)
    }

    /// A property whose value is an array or a description.
    fn compound(&self, mut item: Item, node: Element<'a, '_>, attributes: &[(Name<'a>, &str)]) -> Option<Item> {
        // The only attribute that gets here is a language.
        item.lang = attributes.first().map(|(_, value)| language(value));
        let mut children = content(node);
        let value = children.next().filter(Element::is_element)?;
        children.next().is_none().then_some(())?;
        let name = self.element(value);
        item.form = match name.local {
            "Bag" if name.ns == Some(RDF) => Form::Bag,
            "Seq" if name.ns == Some(RDF) => Form::Seq,
            "Alt" if name.ns == Some(RDF) => Form::Alt(false),
            _ => Form::Struct,
        };
        if name.ns != Some(RDF) && name.local != "Description" {
            name.ns?;
            item.qualifiers.push((RDF.to_owned(), "type".to_owned()));
        }
        self.node(&mut item, value)?;
        item.finish()
    }

    /// A property that is text.
    fn literal(mut item: Item, node: Element<'a, '_>, attributes: &[(Name<'a>, &str)]) -> Option<Item> {
        for (name, value) in attributes {
            if name.is(XML, "lang") {
                item.lang = Some(language(value));
            } else if !name.is(RDF, "ID") && !name.is(RDF, "datatype") {
                return None;
            }
        }
        for child in node.children().filter(|n| !n.is_comment()) {
            item.value.push_str(child.text().filter(|_| child.is_text())?);
        }
        Some(item)
    }

    /// A structure whose fields are the property's own children.
    fn resource(&self, mut item: Item, node: Element<'a, '_>, attributes: &[(Name<'a>, &str)]) -> Option<Item> {
        for (name, value) in attributes {
            if name.is(XML, "lang") {
                item.lang = Some(language(value));
            } else if !name.is(RDF, "ID") && !name.is(RDF, "parseType") {
                return None;
            }
        }
        item.form = Form::Struct;
        self.properties(&mut item, node)?;
        item.finish()
    }

    /// A property without content: its attributes are its value, or its fields.
    fn attributed(mut item: Item, attributes: &[(Name<'a>, &str)]) -> Option<Item> {
        let mut texts = Vec::new();
        let mut others = Vec::new();
        let mut node_id = false;
        for (name, value) in attributes {
            match special(name) {
                Some("ID") => {}
                Some("nodeID") => node_id = true,
                Some("resource") => texts.push((true, *value)),
                None if name.is(RDF, "value") => texts.push((false, *value)),
                None if name.is(XML, "lang") => item.lang = Some(language(value)),
                None => others.push((name, *value)),
                Some(_) => return None,
            }
        }
        match texts.as_slice() {
            [] if others.is_empty() => {}
            [] => {
                item.form = Form::Struct;
                for (name, value) in others {
                    item.children.push(name.item(value)?);
                }
                distinct(&item.children)?;
            }
            [(resource, _)] if *resource && node_id => return None,
            [(_, value)] => {
                (*value).clone_into(&mut item.value);
                let qualifier =
                    |(name, _): (&Name<'a>, &str)| (name.ns.unwrap_or_default().to_owned(), name.local.to_owned());
                item.qualifiers.extend(others.into_iter().map(qualifier));
            }
            _ => return None,
        }
        Some(item)
    }
}

// ---- Types ----

/// The properties XMP predefines, by namespace and type, with the parts of PDF/A that know them: 0 for all of them, 1
/// for part 1 (XMP 2004) and 2 for the others (XMP 2005). A closed choice is only held to its type.
#[rustfmt::skip]
const PROPERTIES: [(u8, &str, &str, &str); 72] = [
    (0, PDFA_ID, "integer", "part"),
    (0, PDFA_ID, "text", "amd conformance"),
    (2, PDFA_ID, "text", "corr"),
    (0, DC, "bag propername", "contributor publisher"),
    (0, DC, "seq propername", "creator"),
    (0, DC, "seq date", "date"),
    (0, DC, "lang alt", "description rights title"),
    (0, DC, "mimetype", "format"),
    (0, DC, "bag locale", "language"),
    (0, DC, "bag text", "relation subject type"),
    (0, DC, "text", "coverage identifier source"),
    (0, XMP, "bag text", "Advisory Identifier"),
    (0, XMP, "url", "BaseURL"),
    (0, XMP, "date", "CreateDate MetadataDate ModifyDate"),
    (0, XMP, "agentname", "CreatorTool"),
    (0, XMP, "text", "Nickname"),
    (0, XMP, "alt thumbnail", "Thumbnails"),
    (2, XMP, "text", "Label"),
    (2, XMP, "real", "Rating"),
    (0, RIGHTS, "url", "Certificate WebStatement"),
    (0, RIGHTS, "boolean", "Marked"),
    (0, RIGHTS, "bag propername", "Owner"),
    (0, RIGHTS, "lang alt", "UsageTerms"),
    (0, MM, "resourceref", "DerivedFrom ManagedFrom RenditionOf"),
    (0, MM, "uri", "DocumentID InstanceID LastURL ManageTo ManageUI"),
    (0, MM, "seq resourceevent", "History"),
    (0, MM, "seq version", "Versions"),
    (0, MM, "text", "Manager ManagerVariant RenditionClass RenditionParams VersionID"),
    (0, MM, "integer", "SaveID"),
    (0, JOBS, "bag job", "JobRef"),
    (0, PAGED, "dimensions", "MaxPageSize"),
    (0, PAGED, "integer", "NPages"),
    (2, PAGED, "bag font", "Fonts"),
    (2, PAGED, "seq colorant", "Colorants"),
    (2, PAGED, "seq text", "PlateNames"),
    (0, PDF, "text", "Keywords PDFVersion Producer"),
    (0, PHOTOSHOP, "text", "AuthorsPosition CaptionWriter Category City Country Credit Headline Instructions Source \
        State TransmissionReference"),
    (0, PHOTOSHOP, "date", "DateCreated"),
    (0, PHOTOSHOP, "integer", "Urgency"),
    (1, PHOTOSHOP, "text", "SupplementalCategories"),
    (2, PHOTOSHOP, "bag text", "SupplementalCategories"),
    (0, TIFF, "integer", "Compression ImageLength ImageWidth Orientation PhotometricInterpretation PlanarConfiguration \
        ResolutionUnit SamplesPerPixel YCbCrPositioning"),
    (0, TIFF, "seq integer", "BitsPerSample TransferFunction YCbCrSubSampling"),
    (0, TIFF, "text", "Artist Make Model Software XResolution YResolution"),
    (0, TIFF, "seq rational", "PrimaryChromaticities ReferenceBlackWhite WhitePoint YCbCrCoefficients"),
    (0, TIFF, "date", "DateTime"),
    (0, TIFF, "lang alt", "Copyright ImageDescription"),
    (0, EXIF, "integer", "ColorSpace Contrast CustomRendered ExposureMode ExposureProgram FileSource \
        FocalLengthIn35mmFilm FocalPlaneResolutionUnit GPSAltitudeRef GPSDifferential GainControl LightSource \
        MeteringMode PixelXDimension PixelYDimension Saturation SceneCaptureType SceneType SensingMethod Sharpness \
        SubjectDistanceRange WhiteBalance"),
    (0, EXIF, "text", "ApertureValue BrightnessValue CompressedBitsPerPixel DigitalZoomRatio ExifVersion \
        ExposureBiasValue ExposureIndex ExposureTime FNumber FlashEnergy FlashpixVersion FocalLength \
        FocalPlaneXResolution FocalPlaneYResolution GPSAltitude GPSAreaInformation GPSDOP GPSDestBearing \
        GPSDestBearingRef GPSDestDistance GPSDestDistanceRef GPSImgDirection GPSImgDirectionRef GPSMapDatum \
        GPSProcessingMethod GPSSatellites GPSSpeed GPSSpeedRef GPSStatus GPSTrack GPSTrackRef GPSVersionID \
        ImageUniqueID MaxApertureValue RelatedSoundFile ShutterSpeedValue SpectralSensitivity SubjectDistance"),
    (0, EXIF, "date", "DateTimeDigitized DateTimeOriginal GPSTimeStamp"),
    (0, EXIF, "gpscoordinate", "GPSDestLatitude GPSDestLongitude GPSLatitude GPSLongitude"),
    (0, EXIF, "seq integer", "ComponentsConfiguration ISOSpeedRatings SubjectArea SubjectLocation"),
    (0, EXIF, "lang alt", "UserComment"),
    (0, EXIF, "oecf/sfr", "OECF SpatialFrequencyResponse"),
    (0, EXIF, "flash", "Flash"),
    (0, EXIF, "cfapattern", "CFAPattern"),
    (0, EXIF, "devicesettings", "DeviceSettingDescription"),
    (1, EXIF, "text", "MakerNote"),
    (1, EXIF, "integer", "GPSMeasureMode"),
    (2, EXIF, "text", "GPSMeasureMode"),
    (2, AUX, "text", "Lens SerialNumber"),
    (2, CAMERA, "boolean", "AutoBrightness AutoContrast AutoExposure AutoShadows HasCrop HasSettings"),
    (2, CAMERA, "integer", "BlueHue BlueSaturation Brightness ChromaticAberrationB ChromaticAberrationR \
        ColorNoiseReduction Contrast CropUnits GreenHue GreenSaturation LuminanceSmoothing RedHue RedSaturation \
        Saturation ShadowTint Shadows Sharpness Temperature Tint VignetteAmount VignetteMidpoint"),
    (2, CAMERA, "real", "CropAngle CropBottom CropHeight CropLeft CropRight CropTop CropWidth Exposure"),
    (2, CAMERA, "text", "CameraProfile RawFileName ToneCurveName Version WhiteBalance"),
    (2, CAMERA, "seq text", "ToneCurve"),
    (2, MEDIA, "text", "absPeakAudioFilePath album altTapeName artist audioChannelType audioCompressor \
        audioSampleType composer copyright engineer fileDataRate genre instrument key logComment pullDown \
        relativePeakAudioFilePath scaleType scene shotLocation shotName speakerPlacement stretchMode tapeName \
        timeSignature videoAlphaMode videoColorSpace videoCompressor videoFieldOrder videoFrameRate \
        videoPixelAspectRatio videoPixelDepth"),
    (2, MEDIA, "date", "audioModDate metadataModDate releaseDate shotDate videoModDate"),
    (2, MEDIA, "time", "duration introTime outCue relativeTimestamp"),
    (2, MEDIA, "boolean", "loop videoAlphaUnityIsTransparent"),
    (2, MEDIA, "real", "numberOfBeats tempo"),
    (2, MEDIA, "integer", "audioSampleRate trackNumber"),
];

/// The rest of the dynamic media schema: one property each.
#[rustfmt::skip]
const MEDIA_PROPERTIES: [(&str, &str); 10] = [
    ("projectRef", "projectlink"), ("videoFrameSize", "dimensions"), ("videoAlphaPremultipleColor", "colorant"),
    ("startTimecode", "timecode"), ("altTimecode", "timecode"), ("markers", "seq marker"),
    ("contributedMedia", "bag media"), ("timeScaleParams", "timescalestretch"), ("resampleParams", "resamplestretch"),
    ("beatSpliceParams", "beatsplicestretch"),
];

/// The fields of each type of a predefined structure.
type KnownFields = &'static [(&'static str, &'static str)];

/// The structures XMP predefines: the parts that know them, their name, their fields' namespace, and the fields of each
/// type.
#[rustfmt::skip]
const STRUCTURES: [(u8, &str, &str, KnownFields); 20] = [
    (0, "dimensions", "http://ns.adobe.com/xap/1.0/sType/Dimensions#", &[("real", "w h"), ("text", "unit")]),
    (0, "thumbnail", "http://ns.adobe.com/xap/1.0/g/img/", &[("integer", "height width"), ("text", "format image")]),
    (0, "resourceevent", "http://ns.adobe.com/xap/1.0/sType/ResourceEvent#",
        &[("text", "action instanceID parameters softwareAgent"), ("date", "when")]),
    (0, "resourceref", "http://ns.adobe.com/xap/1.0/sType/ResourceRef#", &[("text", "documentID instanceID manageTo \
        manageUI manager managerVariant renditionClass renditionParams versionID")]),
    (0, "version", "http://ns.adobe.com/xap/1.0/sType/Version#",
        &[("text", "comments modifier version"), ("date", "modifyDate"), ("resourceevent", "event")]),
    (0, "job", "http://ns.adobe.com/xap/1.0/sType/Job#", &[("text", "id name url")]),
    (0, "flash", EXIF, &[("boolean", "Fired Function RedEyeMode"), ("text", "Mode Return")]),
    (0, "oecf/sfr", EXIF, &[("integer", "Columns Rows"), ("seq text", "Names"), ("seq rational", "Values")]),
    (0, "cfapattern", EXIF, &[("integer", "Columns Rows"), ("seq integer", "Values")]),
    (0, "devicesettings", EXIF, &[("integer", "Columns Rows"), ("seq text", "Settings")]),
    (2, "colorant", "http://ns.adobe.com/xap/1.0/g/", &[("text", "mode swatchName type"),
        ("real", "L black cyan magenta yellow"), ("integer", "A B blue green red")]),
    (2, "font", "http://ns.adobe.com/xap/1.0/sType/Font#", &[("boolean", "composite"), ("seq text", "childFontFiles"),
        ("text", "fontFace fontFamily fontFileName fontName fontType versionString")]),
    (2, "beatsplicestretch", MEDIA,
        &[("boolean", "useFileBeatsMarker"), ("real", "riseInDecibel"), ("time", "riseInTimeDuration")]),
    (2, "marker", MEDIA, &[("any", "duration startTime"), ("text", "comment location name target type")]),
    (2, "media", MEDIA, &[("text", "path track webStatement"), ("time", "duration startTime"), ("boolean", "managed")]),
    (2, "projectlink", MEDIA, &[("text", "path type")]),
    (2, "resamplestretch", MEDIA, &[("text", "quality")]),
    (2, "time", MEDIA, &[("integer", "value"), ("rational", "scale")]),
    (2, "timecode", MEDIA, &[("text", "timeFormat timeValue")]),
    (2, "timescalestretch", MEDIA, &[("real", "frameOverlappingPercentage frameSize"), ("text", "quality")]),
];

/// The type XMP predefines for a property.
fn predefined(level: Level, ns: &str, name: &str) -> Option<&'static str> {
    let mut rows = PROPERTIES.iter().filter(|row| row.1 == ns && level.knows(row.0));
    let found = rows.find(|row| row.3.split(' ').any(|n| n == name)).map(|row| row.2);
    let mut media = MEDIA_PROPERTIES.iter().filter(|_| ns == MEDIA && level.knows(2));
    found.or_else(|| media.find(|row| row.0 == name).map(|row| row.1))
}

/// Which types are known before any extension schema.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Level {
    /// The basic ones alone.
    Basic,
    /// Those of XMP 2004, for part 1.
    First,
    /// Those of XMP 2005.
    Later,
}

impl Level {
    fn knows(self, parts: u8) -> bool {
        match self {
            Self::Basic => false,
            Self::First => parts != 2,
            Self::Later => parts != 1,
        }
    }
}

/// The types one extension schema's properties may have.
struct Types {
    level: Level,
    /// Those it defines; `None` for a type that is text.
    own: HashMap<String, Option<OwnFields>>,
    /// Those of the main packet's schema for the same namespace, which it adds to.
    main: Option<Rc<Types>>,
}

/// The namespace of a structure's fields, and their types.
type OwnFields = (String, HashMap<String, String>);

/// What a type asks of a value.
enum Type<'a> {
    Any,
    Text(fn(&str) -> bool),
    LangAlt,
    Struct(&'a str, Fields<'a>),
}

/// The fields of a structure.
enum Fields<'a> {
    Own(&'a HashMap<String, String>),
    Known(KnownFields),
}

impl<'a> Fields<'a> {
    /// The type of the field `name`.
    fn get(&self, name: &str) -> Option<&'a str> {
        match self {
            Self::Own(fields) => fields.get(name).map(String::as_str),
            Self::Known(rows) => rows
                .iter()
                .find(|row| row.1.split(' ').any(|n| n == name))
                .map(|row| row.0),
        }
    }
}

/// The words a choice is declared with, which say nothing of its type.
static CHOICE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new("(?:open |closed )?(?:choice |choice$)(?:of )?").ok());

/// A type's name as veraPDF compares it: a choice is what it is a choice of, no type is text, and an array that does
/// not say of what is one of text.
fn plain(name: &str) -> String {
    // Long enough for any type, and short enough to compare for every item of an array.
    let name = name.chars().take(1000).collect::<String>().to_lowercase();
    let name = CHOICE
        .iter()
        .fold(name, |name, r| r.replace_all(&name, "").into_owned());
    let name = name.trim_matches(|c| c <= ' ');
    if name.is_empty() {
        "text".to_owned()
    } else if !name.ends_with("lang alt") && ["bag", "alt", "seq"].iter().any(|array| name.ends_with(array)) {
        format!("{name} text")
    } else {
        name.to_owned()
    }
}

/// The array a type's name starts with, and the type of its items.
fn array_of(name: &str) -> Option<(&str, &str)> {
    name.split_once(' ')
        .filter(|(array, _)| matches!(*array, "bag" | "alt" | "seq"))
}

impl Types {
    fn new(level: Level) -> Self {
        Self {
            level,
            own: HashMap::new(),
            main: None,
        }
    }

    /// The type of a plain name, and the types its fields are looked up in.
    fn find(&self, name: &str) -> Option<(&Self, Type<'_>)> {
        if let Some(own) = self.own.get(name) {
            let own = own.as_ref().map(|(ns, fields)| Type::Struct(ns, Fields::Own(fields)));
            return Some((self, own.unwrap_or(Type::Text(|_| true))));
        }
        if let Some(main) = &self.main {
            return main.find(name);
        }
        let text: fn(&str) -> bool = match (name, self.level) {
            ("text" | "propername" | "agentname" | "rational" | "renditionclass" | "uri" | "url", _)
            | ("locale", Level::First | Level::Later) => |_| true,
            // ponytail: veraPDF compiles the path; add an XPath grammar if a schema ever uses the type.
            ("xpath", _) => |_| true,
            ("boolean", _) => |v| matches!(v, "True" | "False"),
            ("integer", _) => |v| digits(v.strip_prefix(['+', '-']).unwrap_or(v), 1, usize::MAX),
            ("real", _) => is_real,
            ("mimetype", _) => is_mime_type,
            ("date", _) => |v| iso_date(v).is_some(),
            ("gpscoordinate", Level::First) => |v| is_coordinate(v, true),
            ("gpscoordinate", Level::Later) => |v| is_coordinate(v, false),
            ("lang alt", _) => return Some((self, Type::LangAlt)),
            _ => {
                let row = STRUCTURES.iter().find(|row| row.1 == name && self.level.knows(row.0))?;
                return Some((self, Type::Struct(row.2, Fields::Known(row.3))));
            }
        };
        Some((self, Type::Text(text)))
    }

    /// Whether a type is one of these, or an array of one.
    fn knows(&self, name: &str) -> bool {
        let name = plain(name);
        let mut name = name.as_str();
        while let Some((_, item)) = array_of(name) {
            name = item;
        }
        self.find(name).is_some()
    }

    /// Whether `item` is of the type `name`.
    fn fit(&self, item: &Item, name: &str) -> bool {
        let name = plain(name);
        if let Some((array, of)) = array_of(&name) {
            let form = match item.form {
                Form::Bag => "bag",
                Form::Seq => "seq",
                Form::Alt(_) => "alt",
                Form::Simple | Form::Struct => "",
            };
            // A schema that adds to the main packet's looks an array's items up there alone.
            let types = self.main.as_deref().unwrap_or(self);
            return form == array && item.children.iter().all(|child| types.fit(child, of));
        }
        let found = if name == "any" {
            Some((self, Type::Any))
        } else {
            self.find(&name)
        };
        match found {
            None => false,
            Some((_, Type::Any)) => true,
            Some((_, Type::Text(valid))) => item.form == Form::Simple && valid(&item.value),
            // One item with a language is enough, and so is no item.
            Some((_, Type::LangAlt)) => {
                item.form == Form::Alt(true) || item.form == Form::Alt(false) && item.children.is_empty()
            }
            Some((types, Type::Struct(ns, fields))) => {
                let field = |c: &Item| c.ns == ns && fields.get(&c.name).is_some_and(|of| types.fit(c, of));
                item.form == Form::Struct && item.children.iter().all(field)
            }
        }
    }

    /// Add the types an extension schema defines.
    fn define(&mut self, types: &[Item]) {
        for definition in types {
            let text = |name| definition.text(PDFA_TYPE, name);
            let mut fields = HashMap::new();
            for field in definition.array(PDFA_TYPE, "field").unwrap_or_default() {
                let text = |name| field.text(PDFA_FIELD, name).map(str::to_owned);
                fields.extend(text("name").zip(text("valueType")));
            }
            let own = match text("namespaceURI") {
                _ if fields.is_empty() => Some(None),
                ns => ns.map(|ns| Some((ns.to_owned(), fields))),
            };
            self.own.extend(text("type").map(plain).zip(own));
        }
    }
}

/// Whether `text` is `least` to `most` digits.
fn digits(text: &str, least: usize, most: usize) -> bool {
    (least..=most).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

fn is_real(text: &str) -> bool {
    let text = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    digits(whole, 0, usize::MAX) && digits(fraction, 0, usize::MAX) && !(whole.is_empty() && fraction.is_empty())
}

fn is_mime_type(text: &str) -> bool {
    let part = |p: &str| {
        !p.is_empty()
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'+' | b'.'))
    };
    text.split_once('/').is_some_and(|(kind, of)| part(kind) && part(of))
}

/// Whether `text` is a coordinate. Part 1 wants two digits everywhere, and takes a fraction of a minute of two.
fn is_coordinate(text: &str, first: bool) -> bool {
    let text = text.strip_suffix(['N', 'S', 'E', 'W']).unwrap_or("");
    let (degrees, rest) = text.split_once(',').unwrap_or_default();
    let at = rest.find([',', '.']).unwrap_or(rest.len());
    let (minutes, last) = rest.split_at(at);
    if first {
        return digits(degrees, 2, 2) && digits(minutes, 2, 2) && digits(last.get(1..).unwrap_or_default(), 2, 2);
    }
    let last = match last.strip_prefix('.') {
        Some(fraction) => digits(fraction, 1, usize::MAX),
        None => digits(last.get(1..).unwrap_or_default(), 1, 2),
    };
    digits(degrees, 1, 3) && digits(minutes, 1, 2) && last
}

// ---- Dates ----

/// The milliseconds from 1970 to a date whose parts may be out of range, as Java's calendar counts them.
fn instant(year: i64, month: i64, day: i64, seconds: i64) -> i64 {
    let months = year * 12 + month - 1;
    // The remainder of twelve is a month.
    let month = u8::try_from(months.rem_euclid(12) + 1).unwrap_or(1);
    ((days_from_civil(months.div_euclid(12), month, 1) + day - 1) * 86_400 + seconds) * 1000
}

/// Reads a date from its start.
struct Scan<'a>(&'a [u8]);

impl Scan<'_> {
    fn eat(&mut self, byte: u8) -> bool {
        let rest = self.0.strip_prefix(&[byte]);
        self.0 = rest.unwrap_or(self.0);
        rest.is_some()
    }

    /// The number the next digits are, at most `most`; one too long for Java's integers wraps as they do.
    fn number(&mut self, most: i32) -> Option<i64> {
        let end = self.0.iter().position(|b| !b.is_ascii_digit()).unwrap_or(self.0.len());
        let (digits, rest) = self.0.split_at(end);
        self.0 = rest;
        let number = digits
            .iter()
            .fold(0_i32, |n, d| n.wrapping_mul(10).wrapping_add(i32::from(d - b'0')));
        (!digits.is_empty()).then(|| number.clamp(0, most).into())
    }

    /// The next two digits, or `none` at the end.
    fn two(&mut self, none: i64) -> Option<i64> {
        if self.0.is_empty() {
            return Some(none);
        }
        let (pair, rest) = self.0.split_at_checked(2)?;
        self.0 = rest;
        Scan(pair).number(99).filter(|_| pair.iter().all(u8::is_ascii_digit))
    }
}

/// An XMP date in milliseconds, read as Adobe's toolkit reads one: numbers of any length, cut to their range, and even
/// no text at all. A month or a day left out is the one before the first. A date without a zone is veraPDF's own local
/// time, which cannot be known here: it is taken for UTC.
fn iso_date(text: &str) -> Option<i64> {
    let mut scan = Scan(text.as_bytes());
    let (mut month, mut day, mut seconds, mut thousandths) = (0, 0, 0, 0);
    if text.is_empty() {
        return Some(instant(0, month, day, seconds));
    }
    scan.eat(b'-');
    let year = scan.number(9999)?;
    if scan.eat(b'-') {
        month = scan.number(12)?.max(1);
        if scan.eat(b'-') {
            day = scan.number(31)?.max(1);
            if scan.eat(b'T') {
                seconds = scan.number(23)? * 3600;
                if scan.eat(b':') {
                    seconds += scan.number(59)? * 60;
                    if scan.eat(b':') {
                        seconds += scan.number(59)?;
                        if scan.eat(b'.') {
                            let before = scan.0.len();
                            let number = scan.number(999_999_999)?;
                            let length = before - scan.0.len();
                            let scale = |by: usize| 10_i64.saturating_pow(u32::try_from(by).unwrap_or(u32::MAX));
                            thousandths =
                                number * scale(9_usize.saturating_sub(length)) / scale(length.saturating_sub(9));
                            thousandths /= 1_000_000;
                        }
                    }
                }
                if !scan.0.is_empty() && !scan.eat(b'Z') {
                    let sign = if scan.eat(b'+') { 1 } else { -1 };
                    (sign == 1 || scan.eat(b'-')).then_some(())?;
                    let hours = scan.number(23)?;
                    let minutes = if scan.eat(b':') { scan.number(59)? } else { 0 };
                    seconds -= sign * (hours * 3600 + minutes * 60);
                }
            }
        }
    }
    scan.0
        .is_empty()
        .then(|| instant(year, month, day, seconds) + thousandths)
}

/// A PDF date in milliseconds, as veraPDF reads one: with its `D:`, numbers out of range counted on, and a zone out of
/// range taken for UTC.
fn pdf_date(text: &str) -> Option<i64> {
    let text = text.strip_prefix("D:")?;
    let text = text.strip_suffix('\'').unwrap_or(text);
    let mut scan = Scan(text.as_bytes());
    (scan.0.len() >= 4).then_some(())?;
    let year = scan.two(0)? * 100 + scan.two(0)?;
    let (month, day) = (scan.two(1)?, scan.two(1)?);
    let seconds = scan.two(0)? * 3600 + scan.two(0)? * 60 + scan.two(0)?;
    let utc = scan.eat(b'Z');
    let sign = if scan.eat(b'-') { -1 } else { 1 };
    // Nothing follows the seconds but a zone.
    let zone = utc || sign == -1 || scan.eat(b'+') || scan.0.is_empty();
    let hours = scan.two(0)?;
    // An apostrophe alone was one of two at the end.
    let minutes = if scan.eat(b'\'') {
        scan.two(-1).filter(|m| *m >= 0)?
    } else {
        0
    };
    if !zone || !scan.0.is_empty() || utc && (hours, minutes) != (0, 0) {
        return None;
    }
    let offset = if hours < 24 && minutes < 60 {
        sign * (hours * 3600 + minutes * 60)
    } else {
        0
    };
    let shift = if year * 10_000 + month * 100 + day < 15_821_015 {
        // Java counts the days before October 1582 in the Julian calendar.
        let year = year - i64::from(month < 3);
        year.div_euclid(100) - year.div_euclid(400) - 2
    } else {
        0
    };
    Some(instant(year, month, day + shift, seconds - offset))
}

// ---- Schemas ----

/// An extension schema: its types, and its properties by name.
pub(super) struct Schema {
    types: Rc<Types>,
    properties: HashMap<String, String>,
}

/// The extension schemas of a packet by their namespace, `main` being those of the main packet they add to.
pub(super) type Schemas = HashMap<String, Schema>;

fn schemas(container: Option<&Item>, main: &Schemas, level: Level) -> Schemas {
    let mut out = Schemas::new();
    let container = container.filter(|c| c.form.is_array());
    for schema in container.map_or_default(|c| c.children.as_slice()) {
        let found = schema
            .text(PDFA_SCHEMA, "namespaceURI")
            .zip(schema.array(PDFA_SCHEMA, "property"));
        let Some((ns, listed)) = found else {
            continue;
        };
        let mut types = Types::new(level);
        types.main = main.get(ns).map(|schema| schema.types.clone());
        types.define(schema.array(PDFA_SCHEMA, "valueType").unwrap_or_default());
        let mut properties = HashMap::new();
        for property in listed {
            let text = |name| property.text(PDFA_PROPERTY, name);
            // A property of a type nobody knows is not defined, and the first of a name counts.
            if let Some((name, of)) = text("name").zip(text("valueType")).filter(|(_, of)| types.knows(of)) {
                properties.entry(name.to_owned()).or_insert_with(|| of.to_owned());
            }
        }
        out.insert(
            ns.to_owned(),
            Schema {
                types: Rc::new(types),
                properties,
            },
        );
    }
    out
}

// ---- Nodes ----

/// The packet of the catalog's metadata, which the packets of other streams and the document information look at too:
/// `None` without a stream, and an error when it cannot be read.
fn main_packet<'x>(cx: &'x Cx<'_>) -> Option<Result<&'x Packet, &'x ()>> {
    let read = || {
        cx.catalog()
            .and_then(|catalog| catalog.get("Metadata"))
            .filter(Cos::is_stream)
            .map(|stream| packet(&stream).ok_or(()))
    };
    cx.main_packet.get_or_init(read).as_ref().map(Result::as_ref)
}

fn packet(stream: &Cos<'_>) -> Option<Packet> {
    stream.num.and_then(|num| Packet::parse(&stream.doc.stream_data(num)?))
}

/// The part and the conformance a metadata stream claims for its file.
pub(super) fn claim(stream: &Cos<'_>) -> Option<(i32, String)> {
    let packet = packet(stream)?;
    let part = packet.simple(PDFA_ID, "part")?.parse().ok()?;
    let conformance = packet.simple(PDFA_ID, "conformance").unwrap_or_default();
    Some((part, conformance.to_owned()))
}

/// The XMP packet of a metadata stream; `main` for the catalog's. Part 1 looks at no other.
pub(crate) fn package<'a>(cx: &Cx<'a>, stream: Cos<'a>, main: bool) -> Option<Link<'a>> {
    if !main && cx.flavour.part == 1 {
        return None;
    }
    let first = main_packet(cx);
    let main_packet = first.and_then(Result::ok);
    // A main packet that cannot be read makes the others unreadable too.
    let read = if main || matches!(first, Some(Err(()))) {
        None
    } else {
        packet(&stream)
    };
    let packet = if main { main_packet } else { read.as_ref() };
    let empty = Packet::default();
    let own = packet.unwrap_or(&empty);
    let level = if cx.flavour.part == 1 {
        Level::First
    } else {
        Level::Later
    };
    let extended = cx
        .main_schemas
        .get_or_init(|| schemas(main_packet.and_then(|p| p.schemas.as_ref()), &Schemas::new(), level));
    let added = if main {
        None
    } else {
        Some(schemas(own.schemas.as_ref(), extended, level))
    };
    let current = added.as_ref().unwrap_or(extended);

    let mut links: Vec<Link<'a>> = Vec::new();
    links.extend(own.properties.iter().map(|p| property(p, current, extended, level)));
    links.extend(own.schemas.as_ref().map(|container| container_node(container, current)));
    let identified = main && own.properties.iter().any(|p| p.ns == PDFA_ID);
    links.extend(identified.then(|| identification(own)));
    let node = Thing::new(if main { "MainXMPPackage" } else { "XMPPackage" })
        .prop("isSerializationValid", packet.is_some())
        .prop("actualEncoding", own.encoding)
        .prop("bytes", pseudo_attribute(&own.header, "bytes"))
        .prop("encoding", pseudo_attribute(&own.header, "encoding"))
        .prop("containsPDFAIdentification", identified)
        .links(move |_| links.clone());
    Some(node.link())
}

/// The value of `name="..."` in the packet's header, wherever `name` is.
fn pseudo_attribute(header: &str, name: &str) -> Option<String> {
    header.match_indices(name).find_map(|(at, _)| {
        let rest = header.get(at + name.len()..).unwrap_or_default().trim_start();
        let value = rest.strip_prefix('=')?.trim_start();
        let quoted = |quote: char| value.strip_prefix(quote)?.split_once(quote);
        quoted('"').or_else(|| quoted('\'')).map(|(value, _)| value.to_owned())
    })
}

/// A property. Two of a name, even in two packets, are one to veraPDF, which judges the one it comes to first.
fn property<'a>(item: &Item, current: &Schemas, main: &Schemas, level: Level) -> Link<'a> {
    let find = |schemas: &Schemas| {
        let schema = schemas.get(&item.ns)?;
        schema
            .properties
            .get(&item.name)
            .map(|of| (schema.types.clone(), of.clone()))
    };
    let known = predefined(level, &item.ns, &item.name);
    let (own, extended) = (find(current), find(main));
    let thing = Thing::new("XMPProperty")
        .id(format!(
            "{} - {}:{}",
            item.ns,
            item.prefix.as_deref().unwrap_or("null"),
            item.name
        ))
        .prop("isPredefinedInXMP2004", known.is_some())
        .prop("isPredefinedInXMP2005", known.is_some())
        .prop("isDefinedInCurrentPackage", own.is_some())
        .prop("isDefinedInMainPackage", extended.is_some());
    let of = own
        .or(extended)
        .or_else(|| known.map(|of| (Rc::new(Types::new(level)), of.to_owned())));
    thing
        .prop("isValueTypeCorrect", of.as_ref().map(|(types, of)| types.fit(item, of)))
        .prop("predefinedType", of.map(|(_, of)| of))
        .link()
}

fn identification<'a>(packet: &Packet) -> Link<'a> {
    let prefix = |name: &str| packet.get(PDFA_ID, name).and_then(|p| p.prefix.clone());
    let text = |name: &str| packet.simple(PDFA_ID, name);
    Thing::new("PDFAIdentification")
        .prop("part", text("part").and_then(|p| p.parse::<i32>().ok()).map(i64::from))
        .prop("conformance", text("conformance"))
        .prop("rev", text("rev"))
        .prop("partPrefix", prefix("part"))
        .prop("conformancePrefix", prefix("conformance"))
        .prop("amdPrefix", prefix("amd"))
        .prop("corrPrefix", prefix("corr"))
        .prop("revPrefix", prefix("rev"))
        .link()
}

/// What the rules ask of an entry of an extension schema: its name, whether it is a sequence rather than text, and the
/// names of the properties that say it is one and with which prefix.
type Entry = (&'static str, bool, &'static str, &'static str);

const DEFINITION: [Entry; 5] = [
    ("schema", false, "isSchemaValidText", "schemaPrefix"),
    ("namespaceURI", false, "isNamespaceURIValidURI", "namespaceURIPrefix"),
    ("prefix", false, "isPrefixValidText", "prefixPrefix"),
    ("property", true, "isPropertyValidSeq", "propertyPrefix"),
    ("valueType", true, "isValueTypeValidSeq", "valueTypePrefix"),
];
const PROPERTY: [Entry; 4] = [
    ("name", false, "isNameValidText", "namePrefix"),
    ("valueType", false, "isValueTypeValidText", "valueTypePrefix"),
    ("category", false, "isCategoryValidText", "categoryPrefix"),
    ("description", false, "isDescriptionValidText", "descriptionPrefix"),
];
const VALUE_TYPE: [Entry; 5] = [
    ("type", false, "isTypeValidText", "typePrefix"),
    ("namespaceURI", false, "isNamespaceURIValidURI", "namespaceURIPrefix"),
    ("prefix", false, "isPrefixValidText", "prefixPrefix"),
    ("description", false, "isDescriptionValidText", "descriptionPrefix"),
    ("field", true, "isFieldValidSeq", "fieldPrefix"),
];
const FIELD: [Entry; 3] = [
    ("name", false, "isNameValidText", "namePrefix"),
    ("valueType", false, "isValueTypeValidText", "valueTypePrefix"),
    ("description", false, "isDescriptionValidText", "descriptionPrefix"),
];

/// An object of an extension schema, with the entries it may have.
fn schema_object<'a>(kind: &'static str, item: &Item, ns: &str, entries: &[Entry]) -> Thing<'a> {
    let known = |c: &&Item| c.ns == ns && entries.iter().any(|entry| entry.0 == c.name);
    let undefined = item
        .children
        .iter()
        .filter(|c| !known(c))
        .map(|c| format!("{}({})", c.name, c.ns));
    let undefined: Vec<String> = undefined.collect();
    let mut thing = Thing::new(kind)
        .prop("containsUndefinedFields", !undefined.is_empty())
        .prop("undefinedFields", undefined.join(","));
    for (name, sequence, valid, prefix) in entries {
        let child = item.child(ns, name);
        // An alternative is ordered too, so it passes for a sequence.
        let fits = child.is_none_or(|c| match c.form {
            Form::Simple => !sequence,
            Form::Seq | Form::Alt(_) => *sequence,
            Form::Struct | Form::Bag => false,
        });
        thing = thing
            .prop(valid, fits)
            .prop(prefix, child.and_then(|c| c.prefix.clone()));
    }
    thing
}

/// The container of the extension schemas, and all that is in it.
fn container_node<'a>(container: &Item, schemas: &Schemas) -> Link<'a> {
    let basic = Types::new(Level::Basic);
    let mut definitions: Vec<Link<'a>> = Vec::new();
    for schema in container.children.iter().filter(|_| container.form.is_array()) {
        let types = schema.text(PDFA_SCHEMA, "namespaceURI").and_then(|ns| schemas.get(ns));
        // A schema that defines no property knows the basic types alone.
        let types = types.map_or(&basic, |schema| &*schema.types);
        let known = |item: &Item, ns: &str| item.text(ns, "valueType").is_none_or(|of| types.knows(of));
        let mut links: Vec<Link<'a>> = Vec::new();
        for item in schema.array(PDFA_SCHEMA, "property").unwrap_or_default() {
            let node = schema_object("ExtensionSchemaProperty", item, PDFA_PROPERTY, &PROPERTY)
                .prop("isValueTypeDefined", known(item, PDFA_PROPERTY))
                .prop("category", item.text(PDFA_PROPERTY, "category"));
            links.push(node.link());
        }
        for item in schema.array(PDFA_SCHEMA, "valueType").unwrap_or_default() {
            let fields = item.array(PDFA_TYPE, "field").unwrap_or_default().iter().map(|field| {
                let node = schema_object("ExtensionSchemaField", field, PDFA_FIELD, &FIELD);
                node.prop("isValueTypeDefined", known(field, PDFA_FIELD)).link()
            });
            let fields: Vec<Link<'a>> = fields.collect();
            let node = schema_object("ExtensionSchemaValueType", item, PDFA_TYPE, &VALUE_TYPE);
            links.push(node.links(move |_| fields.clone()).link());
        }
        let node = schema_object("ExtensionSchemaDefinition", schema, PDFA_SCHEMA, &DEFINITION);
        definitions.push(node.links(move |_| links.clone()).link());
    }
    Thing::new("ExtensionSchemasContainer")
        .prop("isValidBag", container.form == Form::Bag)
        .prop("prefix", container.prefix.clone())
        .links(move |_| definitions.clone())
        .link()
}

// ---- Document information ----

/// The document information dictionary, which part 1 compares with the main packet.
struct Info<'a>(Tree<'a>);

pub(crate) fn info<'a>(_cx: &Cx<'a>, info: Cos<'a>) -> Link<'a> {
    Rc::new(Info(Tree {
        kind: "CosInfo",
        value: info,
    }))
}

impl Info<'_> {
    /// An entry's text, without one zero at its end.
    fn text(&self, key: &str) -> Option<String> {
        let value = self.0.value.get(key)?;
        Some(match (&value.object.value, value.text()) {
            (Value::Null, _) => return None,
            (_, Some(text)) => text.strip_suffix('\0').unwrap_or(&text).to_owned(),
            (Value::Name(name), _) => format!("/{}", super::cos::latin1(name)),
            (Value::Integer(number), _) => number.to_string(),
            // ponytail: veraPDF prints these too; only a packet with the same print would tell.
            _ => "not text".to_owned(),
        })
    }

    /// Whether the date `key` is the packet's; null without one.
    fn same_date(&self, key: &str, xmp: Option<&str>) -> Option<bool> {
        let date = pdf_date(&self.0.value.get(key)?.text()?);
        Some(date.is_some() && date == xmp.and_then(iso_date))
    }
}

impl<'a> Node<'a> for Info<'a> {
    fn kind(&self) -> &'static str {
        self.0.kind
    }

    fn prop(&self, name: &str, cx: &Cx<'a>) -> Option<Val> {
        let empty = Packet::default();
        let xmp = main_packet(cx).and_then(Result::ok).unwrap_or(&empty);
        let creators = || {
            let ordered = |p: &&Item| matches!(p.form, Form::Seq | Form::Alt(_));
            let list = xmp.get(DC, "creator").filter(ordered).map(|p| p.children.as_slice());
            list.filter(|list| list.iter().all(|c| c.form == Form::Simple))
        };
        Some(match name {
            "Title" | "Author" | "Subject" | "Keywords" | "Creator" | "Producer" => self.text(name).into(),
            "CreationDate" | "ModDate" => self.0.value.get(name).and_then(|v| v.text()).into(),
            "XMPTitle" => xmp.get(DC, "title").and_then(Item::localised).into(),
            "XMPDescription" => xmp.get(DC, "description").and_then(Item::localised).into(),
            "XMPCreator" => creators()
                .map(|list| match list {
                    [one] => one.value.clone(),
                    _ => format!(
                        "[{}]",
                        list.iter().map(|c| c.value.as_str()).collect::<Vec<_>>().join(",")
                    ),
                })
                .into(),
            "XMPCreatorSize" => creators().map(<[Item]>::len).into(),
            "XMPKeywords" => xmp.simple(PDF, "Keywords").into(),
            "XMPProducer" => xmp.simple(PDF, "Producer").into(),
            "XMPCreatorTool" => xmp.simple(XMP, "CreatorTool").into(),
            "XMPCreateDate" => xmp.simple(XMP, "CreateDate").into(),
            "XMPModifyDate" => xmp.simple(XMP, "ModifyDate").into(),
            "doCreationDatesMatch" => self.same_date("CreationDate", xmp.simple(XMP, "CreateDate")).into(),
            "doModDatesMatch" => self.same_date("ModDate", xmp.simple(XMP, "ModifyDate")).into(),
            _ => return self.0.prop(name, cx),
        })
    }

    fn links(&self, cx: &Cx<'a>) -> Vec<Link<'a>> {
        self.0.links(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::test_pdf::classic;
    use crate::pipeline::Limits;

    const NAMES: &str = "xmlns:dc='http://purl.org/dc/elements/1.1/' xmlns:pdf='http://ns.adobe.com/pdf/1.3/' \
        xmlns:xmp='http://ns.adobe.com/xap/1.0/' xmlns:mm='http://ns.adobe.com/xap/1.0/mm/' \
        xmlns:ref='http://ns.adobe.com/xap/1.0/sType/ResourceRef#' xmlns:my='http://my/' xmlns:two='http://two/' \
        xmlns:pdfaExtension='http://www.aiim.org/pdfa/ns/extension/' xmlns:pdfaSchema='http://www.aiim.org/pdfa/ns/schema#' \
        xmlns:pdfaProperty='http://www.aiim.org/pdfa/ns/property#' xmlns:pdfaType='http://www.aiim.org/pdfa/ns/type#' \
        xmlns:pdfaField='http://www.aiim.org/pdfa/ns/field#' xmlns:pdfaid='http://www.aiim.org/pdfa/ns/id/'";

    /// A packet of `descriptions`.
    fn rdf(descriptions: &str) -> String {
        format!(
            "<?xpacket begin='' id=''?><x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF \
            xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#' {NAMES}>{descriptions}</rdf:RDF></x:xmpmeta>\
            <?xpacket end='w'?>"
        )
    }

    fn describe(body: &str) -> String {
        rdf(&format!("<rdf:Description rdf:about=''>{body}</rdf:Description>"))
    }

    /// A packet that says it is PDF/A of `part`, with `body`.
    fn claim(part: u8, body: &str) -> String {
        describe(&format!(
            "<pdfaid:part>{part}</pdfaid:part><pdfaid:conformance>B</pdfaid:conformance>{body}"
        ))
    }

    /// A file with `main` as its metadata, `other` as its page's and `info` as its document information.
    fn file(main: Option<&[u8]>, filter: &str, other: Option<&str>, info: &str) -> Vec<u8> {
        let stream = |data: &[u8], filter: &str| {
            let head = format!(
                "<< /Type /Metadata /Subtype /XML {filter} /Length {} >>\nstream\n",
                data.len()
            );
            [head.as_bytes(), data, b"\nendstream"].concat()
        };
        let main = main.map(|data| stream(data, filter));
        let other = other.map(|data| stream(data.as_bytes(), ""));
        let catalog = if main.is_some() { "/Metadata 4 0 R" } else { "" };
        let catalog = format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>");
        let mut objects: Vec<(u32, &[u8])> = vec![
            (1, catalog.as_bytes()),
            (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>"),
            (
                3,
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] /Metadata 6 0 R >>",
            ),
            (5, info.as_bytes()),
            (7, b"null"),
        ];
        objects.extend(main.as_ref().map(|m| (4, m.as_slice())));
        objects.extend(other.as_ref().map(|m| (6, m.as_slice())));
        classic(&objects, "<< /Size SIZE /Root 1 0 R /Info 5 0 R >>")
    }

    /// The rules about metadata a file fails, without `under`, the clause they are all in.
    fn failed(bytes: &[u8], flavour: &str, under: &str) -> String {
        let flavour = super::super::Flavour::from_name(flavour).unwrap();
        let found = super::super::verify(bytes, flavour, &Limits::default());
        let rules = found
            .iter()
            .map(|f| f.message.split([' ', ':']).nth(1).unwrap())
            .filter_map(|r| r.strip_prefix(under));
        rules.collect::<Vec<_>>().join(" ")
    }

    /// An item in short: its name, `@` its language, `?` for each qualifier, then its text, `{fields}`, `[bag]`,
    /// `<sequence>`, or `(alternative)`, with a `~` for one of languages.
    fn show(item: &Item) -> String {
        let children = item.children.iter().map(show).collect::<Vec<_>>().join(" ");
        let value = match item.form {
            Form::Simple => format!("={}", item.value),
            Form::Struct => format!("{{{children}}}"),
            Form::Bag => format!("[{children}]"),
            Form::Seq => format!("<{children}>"),
            Form::Alt(false) => format!("({children})"),
            Form::Alt(true) => format!("~({children})"),
        };
        let lang = item.lang.as_ref().map_or_default(|lang| format!("@{lang}"));
        format!("{}{lang}{}{value}", item.name, "?".repeat(item.qualifiers.len()))
    }

    fn read(packet: &str) -> Option<String> {
        let packet = Packet::parse(packet.as_bytes())?;
        Some(packet.properties.iter().map(show).collect::<Vec<_>>().join(" "))
    }

    fn check(cases: &[(&str, Option<&str>)]) {
        for (body, expected) in cases {
            assert_eq!(read(&describe(body)).as_deref(), *expected, "{body}");
        }
    }

    #[test]
    fn rdf_is_read_as_the_toolkit_reads_it() {
        check(&[
            (
                "<pdf:Producer>a<!-- c -->b</pdf:Producer> <!-- c -->",
                Some("Producer=ab"),
            ),
            ("<pdf:Producer><!-- c --></pdf:Producer>", Some("Producer=")),
            (
                "<pdf:Producer xml:lang='EN_gb x'>a</pdf:Producer>",
                Some("Producer@en-GBX=a"),
            ),
            (
                "<pdf:Producer rdf:datatype='x' xml:lang='x-default'>a</pdf:Producer>",
                Some("Producer@x-default=a"),
            ),
            // The first attribute decides, and capitals come first.
            ("<pdf:Producer rdf:datatype='x' rdf:ID='i'>a</pdf:Producer>", None),
            (
                "<pdf:Producer rdf:datatype='x' z:ID='i' xmlns:z='http://www.w3.org/1999/02/22-rdf-syntax-ns#'>a</pdf:Producer>",
                Some("Producer=a"),
            ),
            ("<pdf:Producer rdf:datatype='x' my:a='b'>a</pdf:Producer>", None),
            ("<pdf:Producer rdf:datatype='x' two:a='b'>a</pdf:Producer>", None),
            ("<pdf:Producer rdf:datatype='x'><my:a/></pdf:Producer>", None),
            ("<pdf:Producer rdf:ID='i'>a</pdf:Producer>", None),
            ("<pdf:Producer rdf:ID='i'/>", Some("Producer=")),
            ("<my:a rdf:resource='r' xml:lang='de' my:b='c'/>", Some("a@de?=r")),
            ("<my:a rdf:value='v'/>", Some("a=v")),
            ("<my:a rdf:value='v' rdf:resource='r'/>", None),
            ("<my:a rdf:nodeID='n'/>", Some("a=")),
            ("<my:a rdf:nodeID='n' rdf:resource='r'/>", None),
            ("<my:a rdf:bagID='n'/>", None),
            ("<my:a my:b='1' my:c='2'/>", Some("a{b=1 c=2}")),
            (
                "<my:a my:b='1' my:c='2' my:d='3' my:e='4'/>",
                Some("a{b=1 c=2 d=3 e=4}"),
            ),
            ("<my:a b='1'/>", None),
            ("<my:a rdf:li='1'/>", None),
            (
                "<my:a rdf:parseType='Resource' xml:lang='de'><my:b>1</my:b></my:a>",
                Some("a@de{b=1}"),
            ),
            ("<my:a rdf:parseType='Resource' my:b='c'/>", None),
            ("<my:a rdf:parseType='Resource'><b/></my:a>", None),
            ("<my:a rdf:parseType='Resource' two:b='c'/>", None),
            ("<my:a rdf:parseType='Literal'>b</my:a>", None),
            (
                "<my:a><rdf:Description my:b='1'><my:c/></rdf:Description></my:a>",
                Some("a{b=1 c=}"),
            ),
            ("<my:a><my:T my:b='1'/></my:a>", Some("a?{b=1}")),
            ("<my:a><T/></my:a>", None),
            ("<my:a><rdf:li/></my:a>", None),
            ("<my:a><rdf:Description rdf:about='x' rdf:ID='y'/></my:a>", None),
            ("<my:a><rdf:Description rdf:resource='x'/></my:a>", None),
            ("<my:a><rdf:Description/><rdf:Description/></my:a>", None),
            ("<my:a>x<rdf:Description/></my:a>", None),
            ("<my:a><rdf:Description><b/></rdf:Description></my:a>", None),
            (
                "<my:a><rdf:Bag><rdf:li>1</rdf:li><rdf:li>1</rdf:li></rdf:Bag></my:a>",
                Some("a[[]=1 []=1]"),
            ),
            ("<my:a><rdf:Seq><rdf:li>1</rdf:li></rdf:Seq></my:a>", Some("a<[]=1>")),
            ("<my:a><rdf:Alt><rdf:li>1</rdf:li></rdf:Alt></my:a>", Some("a([]=1)")),
            (
                "<my:a><rdf:Description><rdf:li>1</rdf:li></rdf:Description></my:a>",
                None,
            ),
            ("<rdf:li>1</rdf:li>", None),
            ("<rdf:value>1</rdf:value>", None),
            ("<rdf:ID>1</rdf:ID>", None),
            ("<b/>", None),
            ("text", None),
            ("<my:a/><my:a/>", None),
            ("<my:a><rdf:Description my:b='1'><my:b/></rdf:Description></my:a>", None),
            ("<my:a><rdf:Description b='1'/></my:a>", None),
            ("<my:a><rdf:Bag rdf:value='1'/></my:a>", None),
            (
                "<my:a dc:format='' o:format='' xmlns:o='http://purl.org/dc/1.1/'/>",
                None,
            ),
            ("<my:a my:b='1'><!-- c --></my:a>", Some("a{b=1}")),
            ("<my:a my:b='1' two:b='1'/>", Some("a{b=1 b=1}")),
            ("<o:format xmlns:o='http://purl.org/dc/1.1/'/><dc:format/>", None),
            ("<my:a><![CDATA[b]]></my:a>", None),
            (
                "<iX:changes xmlns:iX='http://ns.adobe.com/iX/1.0/'><my:b/><my:b/></iX:changes>",
                Some(""),
            ),
        ]);
    }

    #[test]
    fn values_and_languages() {
        check(&[
            (
                "<my:a><rdf:Description><my:q/><rdf:value>v</rdf:value></rdf:Description></my:a>",
                Some("a?=v"),
            ),
            (
                "<my:a rdf:parseType='Resource'><rdf:value xml:lang='de'>v</rdf:value></my:a>",
                Some("a@de=v"),
            ),
            (
                "<my:a xml:lang='de'><rdf:Description><rdf:value xml:lang='de'>v</rdf:value></rdf:Description></my:a>",
                None,
            ),
            (
                "<my:a><rdf:Description xml:lang='de'><rdf:value>v</rdf:value></rdf:Description></my:a>",
                Some("a@de=v"),
            ),
            (
                "<my:a xml:lang='de'><rdf:Description xml:lang='de'><rdf:value/></rdf:Description></my:a>",
                None,
            ),
            (
                "<my:a><rdf:Description><rdf:value rdf:value='v' my:q=''/><my:q/></rdf:Description></my:a>",
                None,
            ),
            // The default language goes first.
            (
                "<my:a><rdf:Alt><rdf:li xml:lang='de'>1</rdf:li><rdf:li xml:lang='x-default'>2</rdf:li></rdf:Alt></my:a>",
                Some("a~([]@x-default=2 []@de=2)"),
            ),
            (
                "<my:a><rdf:Alt><rdf:li xml:lang='de'>1</rdf:li><rdf:li>2</rdf:li>\
                    <rdf:li xml:lang='x-default'>3</rdf:li></rdf:Alt></my:a>",
                Some("a~([]@x-default=3 []@de=1 []=2)"),
            ),
        ]);
    }

    #[test]
    fn packets() {
        let deep = |n: usize| {
            describe(&format!(
                "{}{}",
                "<my:a rdf:parseType='Resource'>".repeat(n),
                "</my:a>".repeat(n)
            ))
        };
        for (packet, expected) in [
            (
                rdf("<rdf:Description rdf:about='a'/><rdf:Description about='a'/><rdf:Description/>"),
                Some(""),
            ),
            (
                rdf("<rdf:Description rdf:about='a'/><rdf:Description rdf:about='b'/>"),
                None,
            ),
            (rdf("<my:Thing/>"), None),
            (rdf("text"), None),
            (describe("<my:a>\u{A0}</my:a>\u{2003}"), Some("a=\u{A0}")),
            (describe("\u{A0}"), None),
            (describe("").replace("<rdf:RDF", "<?other?><rdf:RDF"), Some("")),
            (describe("<?other?>"), None),
            (describe("").replace("end='w'", "=end"), Some("")),
            (describe("").replace(" end='w'", "=end"), None),
            (describe("").replace("xpacket end='w'", "XML end"), None),
            (describe("").replace("xmlns:my='http://my/'", "xmlns:my=''"), None),
            (describe("").replace("xmlns:my='http://my/'", "xmlns:my = \"\""), None),
            (describe("<my:a>xmlns:my=''</my:a>"), Some("a=xmlns:my=''")),
            ("<a/>".to_owned(), Some("")),
            ("<a><x:xapmeta xmlns:x='adobe:ns:meta/'/><b/></a>".to_owned(), Some("")),
            ("<!DOCTYPE a><a/>".to_owned(), None),
            (String::new(), None),
            (deep(98), None),
        ] {
            assert_eq!(read(&packet).as_deref(), expected, "{packet}");
        }
        assert!(read(&deep(97)).is_some());
        let found = Packet::parse(describe("").as_bytes()).unwrap();
        assert_eq!(
            (found.header.as_str(), found.encoding),
            ("begin='' id=''", Some("UTF-8"))
        );
        assert_eq!(Packet::parse(b"<a/>"), Some(Packet::default()));
    }

    #[test]
    fn encodings_and_repairs() {
        let packet = describe("<my:a>\u{e9}</my:a>");
        let wide = |mark: &[u8], unit: fn(u32) -> Vec<u8>| {
            [mark, &packet.chars().flat_map(|c| unit(c.into())).collect::<Vec<_>>()].concat()
        };
        let be16 = |c: u32| u16::try_from(c).unwrap().to_be_bytes().to_vec();
        let le16 = |c: u32| u16::try_from(c).unwrap().to_le_bytes().to_vec();
        let latin: Vec<u8> = packet.chars().map(|c| u8::try_from(c).unwrap()).collect();
        let declared = [b"<?xml version='1.0' encoding='ISO-8859-1'?>", latin.as_slice()].concat();
        let odd = packet.replace('\u{e9}', "&#x1;&#31;&#x10007;&#65;&#x;") + "\0";
        let odd16: Vec<u8> = packet
            .replace('\u{e9}', "\u{1}")
            .chars()
            .flat_map(|c| be16(c.into()))
            .collect();
        for (bytes, value, encoding) in [
            (packet.clone().into_bytes(), "\u{e9}", "UTF-8"),
            (
                wide(b"\xEF\xBB\xBF", |c| char::from_u32(c).unwrap().to_string().into_bytes()),
                "\u{e9}",
                "UTF-8",
            ),
            (wide(b"\xFE\xFF", be16), "\u{e9}", "UTF-16BE"),
            (wide(b"", be16), "\u{e9}", "UTF-16BE"),
            (wide(b"\xFF\xFE", le16), "\u{e9}", "UTF-16LE"),
            (wide(b"", le16), "\u{e9}", "UTF-16LE"),
            (
                wide(b"\0\0\xFE\xFF", |c| c.to_be_bytes().to_vec()),
                "\u{e9}",
                "UTF-32BE",
            ),
            (wide(b"", |c| c.to_be_bytes().to_vec()), "\u{e9}", "ISO-10646-UCS-4"),
            (wide(b"\xFF\xFE\0\0", |c| c.to_le_bytes().to_vec()), "\u{e9}", "UTF-32"),
            (wide(b"", |c| c.to_le_bytes().to_vec()), "\u{e9}", "ISO-10646-UCS-4"),
            (declared, "\u{e9}", "UTF-8"),
            // Read again with what is no XML taken out.
            (latin, "\u{e9}", "UTF-8"),
            (packet.replace('\u{e9}', "\u{1}\u{7F}").into_bytes(), "  ", "UTF-8"),
            (odd16, " ", "UTF-16BE"),
        ] {
            let packet = Packet::parse(&bytes).unwrap();
            let read = packet.simple("http://my/", "a").unwrap();
            assert_eq!((read, packet.encoding), (value, Some(encoding)));
        }
        let (text, _) = repair(odd.as_bytes()).unwrap();
        assert!(
            text.contains("<my:a>  &#x10007;&#65; </my:a>") && text.ends_with(' '),
            "{text}"
        );
        assert_eq!(repair(b"\x80\x81\xC3\xA9\xA9").unwrap().0, "\u{20AC} \u{e9}\u{A9}");
        for refused in [
            b"\xEF\xBB\xBF<a/>\0".as_slice(),
            b"\xFE\xFF\xD8\x00",
            b"\0<",
            b"<\0\xD8",
            b"\0\0\0<\0",
        ] {
            assert_eq!(Packet::parse(refused), None, "{refused:?}");
        }
    }

    #[test]
    fn pseudo_attributes() {
        for (header, expected) in [
            ("bytes='12'", Some("12")),
            ("begin='' bytes = \"1'2\" id=''", Some("1'2")),
            ("bytes bytes=2 bytes='3'", Some("3")),
            ("bytes='3", None),
            ("begin=''", None),
        ] {
            assert_eq!(pseudo_attribute(header, "bytes").as_deref(), expected, "{header}");
        }
    }

    #[test]
    fn dates() {
        for (text, expected) in [
            ("1970-01-01T00:00:00Z", Some(0)),
            ("1970-01-01T00:00:00.0019Z", Some(1)),
            ("1970-01-01T00:00:00.00200000000Z", Some(2)),
            ("1970-01-01T01:01+01:00", Some(60_000)),
            ("1970-01-01T01-01", Some(7_200_000)),
            ("1970-01-01T00:00", Some(0)),
            // Numbers are cut to their range, and a part left out is the one before the first.
            ("1970-13-45T24", Some(364 * 86_400_000 + 23 * 3_600_000)),
            ("1970-02", Some(30 * 86_400_000)),
            ("1970-01", Some(-86_400_000)),
            ("-1970-01-01", Some(0)),
            ("4294969266-01-01", Some(0)),
            ("1971", Some(334 * 86_400_000 - 86_400_000)),
            ("", Some(-62_169_984_000_000)),
            ("-", None),
            ("1970-", None),
            ("1970-01-", None),
            ("1970-01-01T", None),
            ("1970-01-01T00:", None),
            ("1970-01-01T00:00:", None),
            ("1970-01-01T00:00:00.", None),
            ("1970-01-01T00x", None),
            ("1970-01-01T00+", None),
            ("1970-01-01T00+00:", None),
            ("1970-01-01T00ZZ", None),
        ] {
            assert_eq!(iso_date(text), expected, "{text}");
        }
        for (text, expected) in [
            ("D:1970", Some(0)),
            ("D:19700101000001Z", Some(1000)),
            ("D:19700101000001Z00'00'", Some(1000)),
            ("D:19700101000000-01'30'", Some(5_400_000)),
            ("D:19700101000000+0130", None),
            ("D:19700101000000+01'", Some(-3_600_000)),
            ("D:19700101000000+01'30", Some(-5_400_000)),
            ("D:19700101000000+", Some(0)),
            ("D:19700101000000+24'00'", Some(0)),
            ("D:19700101000000+23'60'", Some(0)),
            ("D:19691301", Some(0)),
            ("D:15821015", Some(-12_219_292_800_000)),
            ("D:15821004", Some(-12_219_292_800_000 - 86_400_000)),
            ("D:15820204", Some(-12_219_292_800_000 - 243 * 86_400_000)),
            ("1970", None),
            ("D:197", None),
            ("D:19x0", None),
            ("D:x970", None),
            ("D:19700", None),
            ("D:197001x", None),
            ("D:1970010101x", None),
            ("D:197001010101x", None),
            ("D:19700101010101x", None),
            ("D:197001010101010", None),
            ("D:19700101000000Z01'00'", None),
            ("D:19700101000000Z0", None),
            ("D:19700101000000+01'0", None),
            ("D:19700101000000+01''", None),
            ("D:19700101000000+01'00'00", None),
            ("D:19700101xx", None),
        ] {
            assert_eq!(pdf_date(text), expected, "{text}");
        }
    }

    #[test]
    fn plain_values() {
        let types = |level| Types::new(level);
        let item = |value: &str| Item {
            value: value.to_owned(),
            ..Item::default()
        };
        for (of, valid, invalid) in [
            ("Boolean", "True False", "true 1"),
            ("Integer", "1 +1 -12", "+ 1.0 x"),
            ("Real", "1 1. .5 -1.5", ". - 1.2.3 1e5"),
            ("MIMEType", "a/b image/x-a+b.c_d", "a a/ /b a/b/c a/\u{e9}"),
            ("Date", "2020 2020-01", "x"),
            (
                "GPSCoordinate",
                "1,2,3N 1,2.345E 100,20,30S",
                "1,2N 1,2.N 1,2,345W 1,2,3 1000,2,3N N",
            ),
            ("Text", "a", ""),
            ("Locale", "a", ""),
            ("XPath", "a", ""),
            ("Closed Choice of Integer", "1", "x"),
            ("open choice", "x", ""),
            ("Any", "x", ""),
            ("Bag Text", "", "x"),
            ("Bag", "", "x"),
            ("Lang Alt", "", "x"),
            ("Dimensions", "", "x"),
            ("Foo", "", "x"),
        ] {
            for (values, fits) in [(valid, true), (invalid, false)] {
                for value in values.split_whitespace() {
                    assert_eq!(types(Level::Later).fit(&item(value), of), fits, "{of} {value}");
                }
            }
        }
        for (value, fits) in [
            ("10,20.30N", true),
            ("10,20,30N", true),
            ("1,20.30N", false),
            ("10,20.3N", false),
        ] {
            assert_eq!(types(Level::First).fit(&item(value), "GPSCoordinate"), fits, "{value}");
        }
        assert!(!types(Level::Basic).knows("Bag Locale") && types(Level::Basic).knows("Seq Bag Date"));
        assert!(types(Level::Later).knows("Font") && !types(Level::First).knows("Font"));
        assert_eq!(
            (plain(" Bag "), plain("Cobalt")),
            ("bag text".to_owned(), "cobalt text".to_owned())
        );
    }

    #[test]
    fn predefined_properties() {
        for (body, two, one) in [
            ("<pdf:Producer>a</pdf:Producer><pdf:Foo/>", "3.1-1 3.1-2", "2 3"),
            ("<pdf:Producer><rdf:Bag/></pdf:Producer>", "3.1-2", "3"),
            ("<xmp:Label>a</xmp:Label>", "", "2 3"),
            ("<my:a/>", "3.1-1 3.1-2", "2 3"),
            ("<dc:title><rdf:Alt/></dc:title>", "", ""),
            (
                "<dc:title><rdf:Alt><rdf:li xml:lang='de'/></rdf:Alt></dc:title>",
                "",
                "",
            ),
            ("<dc:title><rdf:Alt><rdf:li/></rdf:Alt></dc:title>", "3.1-2", "3"),
            ("<dc:creator><rdf:Seq><rdf:li>a</rdf:li></rdf:Seq></dc:creator>", "", ""),
            (
                "<dc:creator><rdf:Bag><rdf:li>a</rdf:li></rdf:Bag></dc:creator>",
                "3.1-2",
                "3",
            ),
            ("<dc:date><rdf:Seq><rdf:li>a</rdf:li></rdf:Seq></dc:date>", "3.1-2", "3"),
            ("<xmp:Thumbnails><rdf:Alt/></xmp:Thumbnails>", "", ""),
            ("<mm:DerivedFrom ref:instanceID='a'/>", "", ""),
            ("<mm:DerivedFrom ref:foo='a'/>", "3.1-2", "3"),
            ("<mm:DerivedFrom my:instanceID='a'/>", "3.1-2", "3"),
            (
                "<mm:DerivedFrom rdf:parseType='Resource'><ref:instanceID><rdf:Bag/></ref:instanceID></mm:DerivedFrom>",
                "3.1-2",
                "3",
            ),
            (
                "<d:videoFrameSize xmlns:d='http://ns.adobe.com/xmp/1.0/DynamicMedia/' \
                    xmlns:w='http://ns.adobe.com/xap/1.0/sType/Dimensions#' w:w='1'/>",
                "",
                "2 3",
            ),
        ] {
            let judge = |part, flavour, under| {
                failed(
                    &file(Some(claim(part, body).as_bytes()), "", None, "<< >>"),
                    flavour,
                    under,
                )
            };
            assert_eq!(judge(2, "2b", "6.6.2."), two, "{body}");
            assert_eq!(judge(1, "1b", "6.7.9-"), one, "{body}");
        }
    }

    #[test]
    fn identification_and_serialisation() {
        let id = |attributes: &str| rdf(&format!("<rdf:Description rdf:about='' {attributes}/>"));
        let ns = "http://www.aiim.org/pdfa/ns/id/";
        for (packet, flavour, expected) in [
            (claim(2, ""), "2b", ""),
            (claim(3, ""), "2b", "6.4-2"),
            (
                id("pdfaid:part='x' pdfaid:conformance='b'"),
                "2b",
                "6.2.3.1-2 6.4-2 6.4-3",
            ),
            (id("pdfaid:part='2'"), "2b", "6.4-3"),
            (
                id(&format!(
                    "xmlns:q='{ns}' q:part='2' q:conformance='B' q:amd='1' q:corr='1'"
                )),
                "2b",
                "6.4-4 6.4-5 6.4-6 6.4-7",
            ),
            (claim(2, &format!("<amd xmlns='{ns}'>1</amd>")), "2b", ""),
            (describe(""), "2b", "6.4-1"),
            ("<a".to_owned(), "2b", "6.2.1-4 6.2.1-5 6.4-1"),
            ("<a/>".to_owned(), "2b", "6.2.1-5 6.4-1"),
            (
                claim(2, "").replace("id=''", "bytes='1' encoding='UTF-8'"),
                "2b",
                "6.2.1-2 6.2.1-3",
            ),
            (id("pdfaid:part='4' pdfaid:rev='2020'"), "4", ""),
            (id("pdfaid:part='4'"), "4", "7.3-5"),
        ] {
            let found = failed(&file(Some(packet.as_bytes()), "", None, "<< >>"), flavour, "6.");
            // Part 4 has its other rules for the file in the clauses before.
            let clause = if flavour == "2b" { "6." } else { "7." };
            let found: Vec<_> = found.split(' ').filter(|r| r.starts_with(clause)).collect();
            assert_eq!(found.join(" "), expected, "{packet}");
        }
    }

    #[test]
    fn a_crypt_filter_that_does_nothing() {
        for (filter, expected) in [
            ("/Filter /Crypt", ""),
            ("/Filter [/Crypt] /DecodeParms [<< /Name /Identity >>]", ""),
            ("/Filter /Crypt /DecodeParms << /Name /StdCF >>", "2.1-4 2.1-5 4-1"),
            ("/Filter /Foo", "2.1-4 2.1-5 4-1"),
        ] {
            assert_eq!(
                failed(
                    &file(Some(claim(2, "").as_bytes()), filter, None, "<< >>"),
                    "2b",
                    "6.6."
                ),
                expected
            );
        }
    }

    const FOO: &str = "<my:foo>x</my:foo>";

    /// A list of structures under `name`.
    fn list(name: &str, kind: &str, items: &[&str]) -> String {
        let items = items
            .iter()
            .map(|i| format!("<rdf:li rdf:parseType='Resource'>{i}</rdf:li>"));
        format!(
            "<{name}><rdf:{kind}>{}</rdf:{kind}></{name}>",
            items.collect::<String>()
        )
    }

    /// The definition of a property `foo` of the type `of`.
    fn foo(of: &str) -> String {
        format!(
            "<pdfaProperty:name>foo</pdfaProperty:name><pdfaProperty:valueType>{of}</pdfaProperty:valueType><pdfaProperty:category>external</pdfaProperty:category>\
            <pdfaProperty:description>d</pdfaProperty:description>"
        )
    }

    fn schema(properties: &[&str], more: &str) -> String {
        format!(
            "<pdfaSchema:schema>a</pdfaSchema:schema><pdfaSchema:namespaceURI>http://my/</pdfaSchema:namespaceURI><pdfaSchema:prefix>my</pdfaSchema:prefix>{}{more}",
            list("pdfaSchema:property", "Seq", properties)
        )
    }

    const TYPE: &str = "<pdfaType:type>Mine</pdfaType:type><pdfaType:namespaceURI>http://two/</pdfaType:namespaceURI><pdfaType:prefix>two</pdfaType:prefix>\
        <pdfaType:description>d</pdfaType:description>";
    const FIELD_A: &str = "<pdfaField:name>a</pdfaField:name><pdfaField:valueType>Integer</pdfaField:valueType><pdfaField:description>d</pdfaField:description>";

    #[test]
    fn extension_schemas() {
        let mine = |fields: &[&str]| {
            let fields = list("pdfaType:field", "Seq", fields);
            list("pdfaSchema:valueType", "Seq", &[&format!("{TYPE}{fields}")])
        };
        let text = list("pdfaSchema:valueType", "Seq", &[TYPE]);
        let of = |schemas: &[&str]| list("pdfaExtension:schemas", "Bag", schemas);
        for (body, expected) in [
            (of(&[&schema(&[&foo("Text")], "")]) + FOO, ""),
            (of(&[&schema(&[&foo("Integer")], "")]) + FOO, "3.1-2"),
            (of(&[&schema(&[&foo("Text"), &foo("Integer")], "")]) + FOO, ""),
            (of(&[&schema(&[&foo("Foo")], "")]) + FOO, "3.1-1 3.1-2 3.3-8"),
            (of(&[&schema(&[&foo("Mine")], &text)]) + FOO, ""),
            (
                of(&[&schema(&[&foo("Bag Mine")], &text)]) + "<my:foo><rdf:Bag><rdf:li>1</rdf:li></rdf:Bag></my:foo>",
                "",
            ),
            (
                of(&[&schema(&[&foo("Mine")], &mine(&[FIELD_A]))]) + "<my:foo two:a='1'/>",
                "",
            ),
            (
                of(&[&schema(&[&foo("Mine")], &mine(&[FIELD_A]))]) + "<my:foo two:a='x'/>",
                "3.1-2",
            ),
            (
                of(&[&schema(&[&foo("Mine")], &mine(&[FIELD_A]))]) + "<my:foo two:b='1'/>",
                "3.1-2",
            ),
            // A structure needs a namespace.
            (
                of(&[&schema(
                    &[&foo("Mine")],
                    &mine(&[FIELD_A]).replace("pdfaType:namespaceURI", "pdfaType:foo"),
                )]) + FOO,
                "3.1-1 3.1-2 3.2-1 3.3-8 3.3-12",
            ),
            (
                of(&[&schema(&[&foo("Text")], &mine(&["<pdfaField:name>a</pdfaField:name>"]))]) + FOO,
                "3.3-17 3.3-18",
            ),
            // A schema that is not there knows the basic types alone.
            (
                of(&[&schema(&[&foo("Dimensions")], "").replace("pdfaSchema:namespaceURI", "pdfaSchema:foo")]),
                "3.2-1 3.3-3 3.3-8",
            ),
            (of(&["<pdfaSchema:schema>a</pdfaSchema:schema>"]), "3.3-3 3.3-4"),
            (
                list("pdfaExtension:schemas", "Seq", &[&schema(&[&foo("Text")], "")]) + FOO,
                "3.3-1",
            ),
            (
                "<pdfaExtension:schemas>a</pdfaExtension:schemas>".to_owned() + FOO,
                "3.1-1 3.1-2 3.3-1",
            ),
            (of(&[&schema(&[&foo("Text")], "").replace("Seq", "Alt")]) + FOO, ""),
            (of(&[&schema(&[&foo("Text")], "").replace("Seq", "Bag")]) + FOO, "3.3-5"),
            (
                of(&[&schema(&[&foo("Text")], "").replace(">a<", "><rdf:Bag/><")]) + FOO,
                "3.3-2",
            ),
            (
                of(&[&schema(&[&foo("Text")], "").replace("external", "x")]) + FOO,
                "3.3-9",
            ),
        ] {
            let found = failed(
                &file(Some(claim(2, &body).as_bytes()), "", None, "<< >>"),
                "2b",
                "6.6.2.",
            );
            assert_eq!(found, expected, "{body}");
        }
    }

    #[test]
    fn other_packets_are_judged_with_the_main_one() {
        let defined = |body: &str| {
            claim(
                2,
                &(list("pdfaExtension:schemas", "Bag", &[&schema(&[&foo("Text")], "")]) + body),
            )
        };
        let bar = schema(
            &[&foo("Bag Mine").replace("foo", "bar")],
            &list("pdfaSchema:valueType", "Seq", &[TYPE]),
        );
        let bar =
            list("pdfaExtension:schemas", "Bag", &[&bar]) + "<my:bar><rdf:Bag><rdf:li>1</rdf:li></rdf:Bag></my:bar>";
        let undefined = "2.3.1-1 2.3.1-2";
        for (main, other, flavour, expected) in [
            (Some(defined("")), describe(FOO), "2b", ""),
            (Some(claim(2, "")), describe(FOO), "2b", undefined),
            (Some(claim(2, "")), defined(FOO), "2b", ""),
            (Some(claim(2, "")), "<a".to_owned(), "2b", "2.1-4 2.1-5"),
            // Broken as the main one is, and named once.
            (Some("<a".to_owned()), describe(FOO), "2b", "2.1-4 2.1-5"),
            (None, describe(FOO), "2b", "2.1-1 2.3.1-1 2.3.1-2"),
            // An array's items are of the main packet's types alone.
            (Some(claim(2, "")), describe(&bar), "2b", ""),
            (Some(defined("")), describe(&bar), "2b", "2.3.1-2"),
            (
                Some(defined("")),
                describe(&bar.replace("Bag Mine", "Bag Text")),
                "2b",
                "",
            ),
            (
                Some(defined("")),
                describe(&bar.replace("Bag Mine", "Text")),
                "2b",
                "2.3.1-2",
            ),
            // One of a name is judged for all: the page's, which the walk comes to first.
            (
                Some(claim(2, "<pdf:Producer><rdf:Bag/></pdf:Producer>")),
                describe("<pdf:Producer/>"),
                "2b",
                "",
            ),
            (Some(claim(1, "")), "<a".to_owned(), "1b", ""),
        ] {
            let bytes = file(main.as_deref().map(str::as_bytes), "", Some(&other), "<< >>");
            let found = failed(&bytes, flavour, if flavour == "2b" { "6.6." } else { "6.7." });
            let found: Vec<_> = found.split(' ').filter(|r| *r != "4-1").collect();
            assert_eq!(found.join(" "), expected, "{main:?} {other}");
        }
    }

    #[test]
    fn document_information() {
        let title = |items: &str| format!("<dc:title><rdf:Alt>{items}</rdf:Alt></dc:title>");
        let li = |lang: &str, text: &str| format!("<rdf:li xml:lang='{lang}'>{text}</rdf:li>");
        let creators = |kind: &str, items: &str| format!("<dc:creator><rdf:{kind}>{items}</rdf:{kind}></dc:creator>");
        let dates =
            |date: &str| format!("<xmp:CreateDate>{date}</xmp:CreateDate><xmp:ModifyDate>{date}</xmp:ModifyDate>");
        for (info, body, expected) in [
            ("", String::new(), ""),
            ("/Title (T)", title(&li("x-default", "T")), ""),
            ("/Title (T\\000)", title(&li("x-default", "T")), ""),
            ("/Title (T)", title(&li("x-default", "U")), "2"),
            ("/Title (T)", String::new(), "2"),
            ("/Title null", String::new(), ""),
            ("/Title 7 0 R", String::new(), ""),
            ("/Title /T", title(&li("x-default", "/T")), ""),
            ("/Title 5", title(&li("x-default", "5")), ""),
            ("/Title true", title(&li("x-default", "true")), "2"),
            (
                "/Title (T)",
                title(&(li("de", "A") + &li("fr", "B") + &li("x-default", "T"))),
                "",
            ),
            ("/Title (T)", title(&(li("T", "T") + &li("fr", "B"))), ""),
            (
                "/Title (T)",
                title(&(li("de", "A") + &li("x-one", "T") + &li("x-two", "B"))),
                "",
            ),
            ("/Title (T)", title(&(li("de", "T") + "<rdf:li>T</rdf:li>")), "2"),
            ("/Title (T)", title("<rdf:li>T</rdf:li>"), "2"),
            ("/Title (T)", "<dc:title>T</dc:title>".to_owned(), "2"),
            (
                "/Subject (T)",
                title(&li("x-default", "T")).replace("title", "description"),
                "",
            ),
            ("/Author (T)", creators("Seq", "<rdf:li>T</rdf:li>"), ""),
            ("/Author (T)", creators("Alt", "<rdf:li>T</rdf:li>"), ""),
            ("/Author (T)", creators("Bag", "<rdf:li>T</rdf:li>"), "3"),
            (
                "/Author (T, U)",
                creators("Seq", "<rdf:li>T</rdf:li><rdf:li>U</rdf:li>"),
                "3",
            ),
            ("/Author (T)", creators("Seq", "<rdf:li><rdf:Bag/></rdf:li>"), "3"),
            (
                "/Keywords (K) /Producer (P)",
                "<pdf:Keywords>K</pdf:Keywords><pdf:Producer>P</pdf:Producer>".to_owned(),
                "",
            ),
            ("/Creator (C)", "<xmp:CreatorTool>C</xmp:CreatorTool>".to_owned(), ""),
            (
                "/Creator (C)",
                "<xmp:CreatorTool><rdf:Bag/></xmp:CreatorTool>".to_owned(),
                "6",
            ),
            ("/CreationDate (D:2020) /ModDate (D:2020)", dates("2020-01-01"), ""),
            ("/CreationDate (D:2020) /ModDate (D:2020)", dates("2020-01-02"), "1 8"),
            ("/CreationDate (2020) /ModDate (2020)", dates("x"), "1 8"),
            ("/CreationDate (D:2020)", String::new(), "1"),
            ("/CreationDate /a", String::new(), ""),
        ] {
            let bytes = file(Some(claim(1, &body).as_bytes()), "", None, &format!("<< {info} >>"));
            assert_eq!(failed(&bytes, "1b", "6.7.3-"), expected, "{info} {body}");
        }
        assert_eq!(
            failed(&file(None, "", None, "<< /Title (T) /Trapped /True >>"), "1b", "6.7.3-"),
            "2"
        );
        for (info, expected) in [
            ("/ModDate (D:2020)", ""),
            ("/ModDate (D:2020) /Title (T)", "3-5"),
            ("/Title (T)", "3-5"),
        ] {
            let bytes = file(Some(claim(4, "").as_bytes()), "", None, &format!("<< {info} >>"));
            let found = failed(&bytes, "4", "6.1.");
            assert_eq!(
                found.split(' ').find(|r| *r == "3-5").unwrap_or_default(),
                expected,
                "{info}"
            );
        }
    }
}
