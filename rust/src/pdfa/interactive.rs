//! The interactive layer of the model: annotations, forms, signatures, actions, outlines, structure and embedded files.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::rc::Rc;

use super::colour::Space;
use super::cos::{Cos, Name};
use super::graphics::{Form, Resources, alone};
use super::{Cx, Link, Thing, doc, xmp};
use crate::document::{Dict, Document, Object, Page, Value};

/// The embedded file streams of a file specification.
pub(crate) fn embedded_files<'a>(_cx: &Cx<'a>, spec: &Cos<'a>) -> Vec<Link<'a>> {
    let files = spec.get("EF");
    let keys = ["F", "UF", "DOS", "Mac", "Unix"].iter();
    let streams = keys.filter_map(|key| files?.get(key)).filter(Cos::is_stream);
    let file = |value: Cos<'a>| {
        let node = Thing::of("EmbeddedFile", &value).prop("Subtype", value.name_at("Subtype"));
        // Judging it is real work, for when a rule asks.
        let judged = node.ask(move |name, cx| {
            let allowed: &[&str] = match name {
                "isValidPDFA12" => &["1b", "2b"],
                "isValidPDFA124" => &["1b", "2b", "4"],
                _ => return None,
            };
            Some(holds_valid(cx, &value, allowed).into())
        });
        judged.link()
    };
    streams.map(file).collect()
}

/// Whether an embedded file stream holds a PDF that is valid PDF/A of the flavour it claims, one of `allowed`. veraPDF
/// compares flavours, not parts: a valid 1a, 2a or 2u file is not one of 1b and 2b.
fn holds_valid(cx: &Cx<'_>, stream: &Cos<'_>, allowed: &[&str]) -> bool {
    // Nothing left to spend: do not even decode it.
    let data = stream
        .num
        .filter(|_| cx.spend(1))
        .and_then(|num| cx.doc.stream_data(num));
    data.is_some_and(|data| cx.spend(data.len()) && super::embedded_is_valid(cx, &data, allowed))
}

/// The flavour a file's XMP says it is, such as `2b`.
pub(crate) fn claimed_flavour(doc: &Document) -> Option<String> {
    let metadata = Cos::entry(doc, doc.trailer(), "Root").and_then(|catalog| catalog.get("Metadata"));
    let (part, conformance) = xmp::claim(&metadata.filter(Cos::is_stream)?)?;
    Some(format!("{part}{conformance}").to_lowercase())
}

/// Record the files the `/AF` array `files` lists as associated files; the direct ones have no identity to record.
pub(crate) fn associate(cx: &Cx<'_>, files: &Cos<'_>) {
    cx.associated
        .borrow_mut()
        .extend(files.items().iter().filter_map(|file| file.num));
}

/// Record the associated files of the whole document, as veraPDF looks for them: in the catalog, the structure
/// elements, the pages, their annotations, and the `XObjects` that resources and appearances lead to. The files a
/// marked-content operator names are recorded when its content is read.
pub(crate) fn associated_files(cx: &Cx<'_>) {
    let of = |holder: &Cos<'_>| {
        if let Some(files) = holder.get("AF") {
            associate(cx, &files);
        }
    };
    let mut met = HashSet::new();
    let catalog = cx.catalog();
    let mut elements: Vec<Cos<'_>> = catalog.iter().filter_map(|c| c.get("StructTreeRoot")).collect();
    catalog.iter().for_each(of);
    while let Some(parent) = elements.pop() {
        for child in children(&parent) {
            if child.num.is_none_or(|num| met.insert(num)) {
                of(&child);
                elements.push(child);
            }
        }
    }
    // Pages and forms that share their resources lead to the same ones.
    let mut shared = HashSet::new();
    let mut unseen = |r: &Cos<'_>| shared.insert(std::ptr::from_ref(r.object));
    for page in cx.doc.pages() {
        let value = page_value(cx, &page);
        of(&value);
        // What can hold resources, and whether it is an XObject, the only one of them whose /AF counts.
        let mut holders: Vec<(bool, Cos<'_>)> = Vec::new();
        for annotation in value.dicts("Annots") {
            of(&annotation);
            holders.extend(appearances(&annotation).into_iter().map(|stream| (true, stream)));
        }
        let resources = page.get(b"Resources").and_then(|r| Cos::new(cx.doc, r));
        let resources = resources.filter(&mut unseen);
        holders.extend(resources.iter().flat_map(resource_holders));
        while let Some((xobject, holder)) = holders.pop() {
            if holder.num.is_some_and(|num| !met.insert(num)) {
                continue;
            }
            if xobject {
                of(&holder);
            }
            // Only forms, Type 3 fonts and patterns have resources; the last have no subtype.
            let subtype = holder.name_at("Subtype");
            let leaf = subtype.is_some_and(|s| {
                if xobject {
                    s == "Image" || s == "PS"
                } else {
                    s != "Type3"
                }
            });
            let inner = holder.get("Resources").filter(|r| !leaf && unseen(r));
            holders.extend(inner.iter().flat_map(resource_holders));
            // A shading pattern's graphics state, and a graphics state's font.
            holders.extend(holder.get("ExtGState").map(|state| (false, state)));
            let font = holder.get("Font").and_then(|font| font.items().first().copied());
            holders.extend(font.map(|font| (false, font)));
        }
    }
}

/// A dictionary's entries, as they are written.
fn entries<'a>(of: &Cos<'a>) -> &'a [(Vec<u8>, Object)] {
    of.object.dict().map_or_default(Dict::entries)
}

/// A dictionary's values.
fn values<'a>(of: &Cos<'a>) -> impl Iterator<Item = Cos<'a>> {
    let doc = of.doc;
    entries(of).iter().filter_map(move |(_, value)| Cos::new(doc, value))
}

/// The resources that can have resources of their own, each with whether it is an `XObject`.
fn resource_holders<'a>(resources: &Cos<'a>) -> Vec<(bool, Cos<'a>)> {
    let mut out = Vec::new();
    for key in ["XObject", "ExtGState", "Pattern", "Font"] {
        let named = resources.get(key).filter(Cos::is_dict);
        let known = |value: &Cos<'a>| {
            key != "XObject" || matches!(value.name_at("Subtype").as_deref(), Some("Form" | "Image" | "PS"))
        };
        out.extend(
            named
                .iter()
                .flat_map(values)
                .filter(known)
                .map(|value| (key == "XObject", value)),
        );
    }
    out
}

/// The catalog's interactive form.
pub(crate) fn form<'a>(_cx: &Cx<'a>, catalog: &Cos<'a>) -> Option<Link<'a>> {
    let form = catalog.get("AcroForm").filter(|f| f.object.dict().is_some())?;
    // Anything there that is not a boolean counts as true, even a reference to nothing.
    let need = form.has("NeedAppearances");
    let need = need.then(|| form.get("NeedAppearances").and_then(|n| n.bool()).unwrap_or(true));
    let node = Thing::of("PDAcroForm", &form)
        .prop("NeedAppearances", need)
        .prop("containsXFA", form.has("XFA"))
        .links(move |_| form.dicts("Fields").into_iter().map(field).collect());
    Some(node.link())
}

/// A number, or what veraPDF takes for one: a string counts as its length.
fn number(value: &Cos<'_>) -> Option<f64> {
    match &value.object.value {
        Value::String(bytes, _) => u32::try_from(bytes.len()).ok().map(f64::from),
        _ => value.object.number(),
    }
}

/// A number without its fraction, which is how veraPDF reads an integer.
#[expect(
    clippy::cast_possible_truncation,
    reason = "a number out of range becomes the nearest one, as in Java"
)]
fn whole(value: &Cos<'_>) -> Option<i64> {
    number(value).map(|n| n as i64)
}

/// How many parents a field or an annotation can inherit from: enough for any form, and an end to a loop.
const ANCESTORS: usize = 100;

/// The field type of a form field or a widget, its own or its nearest ancestor's.
fn field_type(of: &Cos<'_>) -> Option<String> {
    let chain = std::iter::successors(Some(*of), |field| field.get("Parent"));
    chain.take(ANCESTORS).find_map(|field| field.get("FT"))?.name()
}

fn field(field: Cos<'_>) -> Link<'_> {
    let signs = field_type(&field).as_deref() == Some("Sig");
    Thing::of(if signs { "PDSignatureField" } else { "PDFormField" }, &field)
        .prop("containsAA", field.has("AA"))
        .links(move |cx| {
            let mut out: Vec<Link<'_>> = Vec::new();
            out.extend(field.get("V").filter(|v| signs && v.is_dict()).map(signature));
            out.extend(additional_actions(&field, "FormField"));
            out.extend(struct_parent(cx, &field).and_then(|parent| doc::lang(&parent)));
            // A kid without a name of its own is a widget, not a field.
            out.extend(
                field
                    .dicts("Kids")
                    .into_iter()
                    .filter(|kid| kid.has("T"))
                    .map(self::field),
            );
            out
        })
        .link()
}

fn signature(value: Cos<'_>) -> Link<'_> {
    let covers = move |name: &str, cx: &Cx<'_>| {
        (name == "doesByteRangeCoverEntireDocument").then(|| covers_file(cx, &value).into())
    };
    let thing = Thing::of("PDSignature", &value).ask(covers).links(move |cx| {
        let mut out: Vec<Link<'_>> = Vec::new();
        if let Some(Value::String(contents, _)) = value.get("Contents").map(|c| &c.object.value) {
            let (signers, certificate) = signed_data(contents).unwrap_or_default();
            let node = Thing::new("PKCSDataObject")
                .prop("SignerInfoCount", signers)
                .prop("signingCertificatePresent", certificate);
            out.push(node.link());
        }
        let permissions = cx.catalog().and_then(|c| c.get("Perms")).filter(Cos::is_dict);
        let certifies = permissions.is_some_and(|p| p.has("DocMDP"));
        let references = value.dicts("Reference");
        out.extend(
            references
                .iter()
                .map(|r| Thing::of("PDSigRef", r).prop("permsContainDocMDP", certifies).link()),
        );
        out
    });
    thing.link()
}

/// Whether a signature's `/ByteRange` is the file up to its `/Contents`, then from there to the end of the revision it
/// is in. veraPDF reads the dictionary again where the cross-reference says it is, so a signature written directly in
/// its field, or in an object stream, covers nothing.
fn covers_file(cx: &Cx<'_>, signature: &Cos<'_>) -> bool {
    let (file, own) = (cx.doc.file(), signature.num.is_some_and(|num| cx.doc.in_file(num)));
    let mut before = false;
    let (mut from, mut start, mut end) = (signature.object.start, 0, 0);
    // As written: a repeated key does not hide the first.
    let repeated = signature
        .object
        .dict()
        .into_iter()
        .flat_map(|d| d.overridden.iter().flatten());
    let mut written: Vec<_> = entries(signature).iter().chain(repeated).collect();
    written.sort_by_key(|(_, value)| value.start);
    for (key, value) in written {
        // Its second reading of the dictionary takes an integer and the number that is the next key's value for the
        // start of a reference, and gives up.
        if before && file.get(value.start).is_some_and(u8::is_ascii_digit) {
            return false;
        }
        if key == b"Contents" {
            // It takes a comment before the value for a part of it.
            let gap = file.get(from..value.start).unwrap_or_default();
            let name = gap
                .windows(9)
                .rposition(|w| w == b"/Contents")
                .map_or(gap.len(), |at| at + 9);
            let spaces = gap
                .iter()
                .skip(name)
                .take_while(|b| b.is_ascii_whitespace() || **b == 0)
                .count();
            (start, end) = (from + name + spaces, value.end);
            break;
        }
        from = value.end;
        before = matches!(value.value, Value::Integer(_));
    }
    // It also forgets that the header may not be at the start of the file.
    if !own || cx.doc.header() != 0 {
        return false;
    }
    let range = signature.get("ByteRange").map_or_default(|r| r.items());
    let range: Vec<_> = range.iter().filter_map(|n| usize::try_from(whole(n)?).ok()).collect();
    let [0, before, after, length, ..] = range.as_slice() else {
        return false;
    };
    if (*before, *after) != (start, end) || !cx.spend(file.len().saturating_sub(end)) {
        return false;
    }
    let sections = cx.doc.sections().iter().map(|s| s.at);
    let (stop, loose) = end_of_revision(file, sections.filter(|at| *at > end).min().unwrap_or(end));
    let length = after + length;
    // Another revision follows: the end of line after this one's %%EOF may be left out.
    if stop == file.len() {
        length == stop
    } else {
        (stop - loose..=stop).contains(&length)
    }
}

/// Where the revision ends whose last cross-reference section is at `from`: after the first `%%EOF` that starts a line,
/// streams left out, and its end of line, whose length comes second; or the end of the file.
fn end_of_revision(file: &[u8], from: usize) -> (usize, usize) {
    let at = |at: usize, word: &[u8]| file.get(at..).is_some_and(|rest| rest.starts_with(word));
    let eol = |at: usize| matches!(file.get(at), Some(b'\r' | b'\n'));
    let (mut pos, mut inside) = (from, false);
    loop {
        if !inside && at(pos, b"%%EOF") && pos.checked_sub(1).is_some_and(eol) {
            let stop = pos + 5;
            let loose = if at(stop, b"\r\n") { 2 } else { usize::from(eol(stop)) };
            return (stop + loose, loose);
        }
        let word: &[u8] = if inside { b"endstream" } else { b"stream" };
        if at(pos + 1, word) {
            inside = !inside;
            pos += word.len();
        } else {
            pos += 1;
        }
        // veraPDF looks no further than the last five bytes, and does not look at those.
        if pos + 5 >= file.len() {
            return (file.len(), 0);
        }
    }
}

/// How deep values of indefinite length may nest.
const DER_DEPTH: usize = 32;

/// The first DER or BER value of `bytes`: its tag, its content, and what follows it.
fn der(bytes: &[u8], depth: usize) -> Option<(u8, &[u8], &[u8])> {
    let (tag, bytes) = bytes.split_first()?;
    let (first, bytes) = bytes.split_first()?;
    let (length, bytes) = match *first {
        0x80 => {
            let mut rest = bytes;
            loop {
                if let Some(after) = rest.strip_prefix(&[0, 0]) {
                    let content = bytes.get(..bytes.len() - rest.len()).unwrap_or_default();
                    return Some((*tag, content, after));
                }
                (_, _, rest) = der(rest, depth.checked_sub(1)?)?;
            }
        }
        long @ 0x81..=0x84 => {
            let (digits, bytes) = bytes.split_at_checked(usize::from(long & 0x7F))?;
            let length = digits.iter().fold(0, |n, digit| (n << 8) | usize::from(*digit));
            // DER writes a length in as few bytes as it takes.
            (Some(length).filter(|n| *n > 0x7F && digits.first() != Some(&0))?, bytes)
        }
        short => (Some(usize::from(short)).filter(|n| *n < 0x80)?, bytes),
    };
    let (content, rest) = bytes.split_at_checked(length)?;
    Some((*tag, content, rest))
}

/// The values a constructed value's content is made of: tag and content.
fn der_values(mut content: &[u8]) -> Option<Vec<(u8, &[u8])>> {
    let mut out = Vec::new();
    while !content.is_empty() {
        let (tag, value, rest) = der(content, DER_DEPTH)?;
        out.push((tag, value));
        content = rest;
    }
    Some(out)
}

const INTEGER: u8 = 0x02;
const BITS: u8 = 0x03;
const OID: u8 = 0x06;
const SEQUENCE: u8 = 0x30;
const SET: u8 = 0x31;

/// How many signers the CMS `SignedData` in a signature's `/Contents` has, and whether it holds a certificate; `None`
/// when it is not that. What follows it, such as padding, is not looked at.
///
/// ponytail: a certificate is known by its three parts alone; veraPDF reads on into its fields, and takes all of a
/// signature with a certificate it cannot read for none. Read the fields if a real file ever differs.
fn signed_data(contents: &[u8]) -> Option<(usize, bool)> {
    let (SEQUENCE, info, _) = der(contents, DER_DEPTH)? else {
        return None;
    };
    let info = der_values(info)?;
    // 1.2.840.113549.1.7.2
    let [(OID, [0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 1, 7, 2]), (_, content)] = info.as_slice() else {
        return None;
    };
    let (SEQUENCE | SET, signed, _) = der(content, DER_DEPTH)? else {
        return None;
    };
    let signed = der_values(signed)?;
    let [(INTEGER, _), (SET, _), (SEQUENCE, _), rest @ ..] = signed.as_slice() else {
        return None;
    };
    let (certificates, rest) = match rest {
        [(0xA0, certificates), rest @ ..] => (der_values(certificates)?, rest),
        _ => (Vec::new(), rest),
    };
    let ([(0xA1, _), (SET, signers), ..] | [(SET, signers), ..]) = rest else {
        return None;
    };
    // The other kinds of certificate have other tags, and are not looked at.
    let mut present = false;
    for (_, certificate) in certificates.iter().filter(|(tag, _)| *tag == SEQUENCE) {
        let [(SEQUENCE, _), (SEQUENCE, _), (BITS, _)] = der_values(certificate)?.as_slice() else {
            return None;
        };
        present = true;
    }
    Some((der_values(signers)?.len(), present))
}

/// The additional actions of a dictionary; `parent` is what veraPDF calls the kind of thing it is: `Catalog`, `Page`,
/// `FormField`, `WidgetAnnot` or `Annot`. An action under a key that kind of thing does not have is not looked at.
pub(crate) fn additional_actions<'a>(of: &Cos<'a>, parent: &'static str) -> Option<Link<'a>> {
    let actions = of.get("AA").filter(Cos::is_dict)?;
    let keys: &[&str] = match parent {
        "Catalog" => &["WC", "WS", "DS", "WP", "DP"],
        "Page" => &["O", "C"],
        "FormField" => &["K", "F", "V", "C"],
        _ => &["E", "X", "D", "U", "Fo", "Bl", "PO", "PC", "PV", "PI"],
    };
    let node = Thing::of("PDAdditionalActions", &actions)
        .prop("parentType", parent)
        .links(move |_| keys.iter().filter_map(|key| action(actions.get(key))).collect());
    Some(node.link())
}

/// An action dictionary's action.
pub(crate) fn action(action: Option<Cos<'_>>) -> Option<Link<'_>> {
    action.filter(Cos::is_dict).map(performed)
}

fn performed(value: Cos<'_>) -> Link<'_> {
    let subtype = value.name_at("S");
    let named = subtype.as_deref() == Some("Named");
    let node = Thing::of(if named { "PDNamedAction" } else { "PDAction" }, &value)
        .prop("S", subtype)
        .prop("N", value.name_at("N"))
        .links(move |_| {
            let next = value.get("Next").into_iter();
            next.flat_map(|n| if n.object.array().is_some() { n.items() } else { vec![n] })
                .filter_map(|next| action(Some(next)))
                .collect()
        });
    node.link()
}

/// The catalog's outline items.
pub(crate) fn outlines<'a>(catalog: &Cos<'a>) -> Vec<Link<'a>> {
    let item = |of: &Cos<'a>, key: &str| of.get(key).filter(|i| i.object.dict().is_some());
    let mut queue: VecDeque<Cos<'a>> = item(catalog, "Outlines")
        .and_then(|o| item(&o, "First"))
        .into_iter()
        .collect();
    // By object number: of the items written directly in others, veraPDF keeps the last it meets.
    let mut items: BTreeMap<Option<u32>, Cos<'a>> = BTreeMap::new();
    while let Some(next) = queue.pop_front() {
        if next.num.is_some() && items.contains_key(&next.num) {
            continue;
        }
        let more = [item(&next, "Next"), item(&next, "First")].into_iter().flatten();
        queue.extend(more.filter(|i| !items.contains_key(&i.num)));
        items.insert(next.num, next);
    }
    let node = |item: Cos<'a>| {
        let links = move |_: &Cx<'a>| {
            let title = doc::string(&item, "Title", "CosTextString");
            // Even a stream passes for an action here.
            let act = item.get("A").filter(|a| a.object.dict().is_some()).map(performed);
            act.into_iter().chain(title).collect()
        };
        Thing::of("PDOutline", &item).links(links).link()
    };
    items.into_values().map(node).collect()
}

/// The role map: what each structure type stands for.
type Roles<'a> = BTreeMap<&'a [u8], &'a [u8]>;

/// How many types a role map is followed through. It is a loop if it goes on for longer.
const ROLES: usize = 100;

/// The catalog's structure tree.
pub(crate) fn structure<'a>(catalog: &Cos<'a>) -> Option<Link<'a>> {
    let root = catalog.get("StructTreeRoot").filter(Cos::is_dict)?;
    let map = root.get("RoleMap").filter(Cos::is_dict);
    let role = |value: &'a Object| Cos::new(root.doc, value)?.object.name();
    let entries = map.iter().flat_map(entries);
    let roles: Roles<'a> = entries
        .filter_map(|(key, value)| Some((key.as_slice(), role(value)?)))
        .collect();
    let roles = Rc::new(roles);
    let node = Thing::of("PDStructTreeRoot", &root).links(move |cx| {
        let elements = children(&root).into_iter().map(|child| element(cx, child, &roles));
        let names = roles.iter().flat_map(|(from, to)| [from, to]);
        elements
            .chain(names.map(|name| Rc::new(Name::new("CosUnicodeName", name)) as Link<'a>))
            .collect()
    });
    Some(node.link())
}

/// The structure elements under one, or under the root.
fn children<'a>(of: &Cos<'a>) -> Vec<Cos<'a>> {
    let kids = of
        .get("K")
        .map(|k| if k.object.array().is_some() { k.items() } else { vec![k] });
    let element = |kid: &Cos<'a>| kid.is_dict() && kid.name_at("Type").is_none_or(|t| t == "StructElem");
    kids.unwrap_or_default().into_iter().filter(element).collect()
}

/// Whether `name` is a standard structure type: of PDF 1.4 for part 1, of PDF 1.7 for the others.
fn is_standard(name: &[u8], part: u8) -> bool {
    match name {
        b"Document" | b"Part" | b"Art" | b"Sect" | b"Div" | b"BlockQuote" | b"Caption" | b"TOC" | b"TOCI"
        | b"Index" | b"NonStruct" | b"Private" | b"P" | b"H" | b"H1" | b"H2" | b"H3" | b"H4" | b"H5" | b"H6" | b"L"
        | b"LI" | b"Lbl" | b"LBody" | b"Table" | b"TR" | b"TH" | b"TD" | b"Span" | b"Quote" | b"Note"
        | b"Reference" | b"BibEntry" | b"Code" | b"Link" | b"Figure" | b"Formula" | b"Form" => true,
        b"THead" | b"TBody" | b"TFoot" | b"Annot" | b"Ruby" | b"RB" | b"RT" | b"RP" | b"Warichu" | b"WT" | b"WP" => {
            part != 1
        }
        _ => false,
    }
}

/// How a structure type fares against the standard types.
struct Role {
    /// It is one, or the role map leads from it to one.
    standard: bool,
    /// It is one itself, whatever the role map makes of it.
    own: bool,
    circular: bool,
}

/// Follow `name` through the role map. Part 1 stops at a standard type; the later parts ask a standard type that is
/// mapped to lead to a standard type too.
fn role(name: &[u8], roles: &Roles<'_>, part: u8) -> Role {
    let most = roles.len().min(ROLES) + 1;
    let mapped = std::iter::successors(roles.get(name), |name| roles.get(*name));
    let chain: Vec<&&[u8]> = mapped.take(most).collect();
    let own = is_standard(name, part);
    let kept = part == 1 || chain.first().is_none_or(|to| **to == name);
    Role {
        standard: own && kept || chain.iter().any(|to| **to != name && is_standard(to, part)),
        own,
        // As many steps as there are entries, and one more, repeat an entry.
        circular: chain.len() == most,
    }
}

fn element<'a>(cx: &Cx<'a>, element: Cos<'a>, roles: &Rc<Roles<'a>>) -> Link<'a> {
    let name = element.get("S").and_then(|s| s.object.name());
    let role = name.map(|name| role(name, roles, cx.flavour.part));
    let standard = role.as_ref().is_some_and(|r| r.standard);
    let subtype = element.name_at("S");
    let circular = role.as_ref().map(|r| r.circular);
    // A standard type that the role map leads to nowhere.
    let lost = subtype.clone().filter(|_| role.is_some_and(|r| r.own && !r.standard));
    let mut node = Thing::of(if standard { "PDStructElem" } else { "SENonStandard" }, &element);
    if let Some(subtype) = &subtype {
        // veraPDF takes the elements that are no objects of their own for one element, if their types are the same.
        node = node.id(format!("{} PDStructElem {subtype}", element.num.unwrap_or(0)));
    }
    let roles = roles.clone();
    node.prop("valueS", subtype)
        .prop("circularMappingExist", circular)
        .prop("isNotMappedToStandardType", lost.is_none() && circular != Some(true))
        .prop("remappedStandardType", lost)
        .links(move |cx| {
            let mut out: Vec<Link<'a>> = children(&element)
                .into_iter()
                .map(|child| self::element(cx, child, &roles))
                .collect();
            out.extend(name.map(|name| Rc::new(Name::new("CosUnicodeName", name)) as Link<'a>));
            out.extend(doc::lang(&element));
            out.extend(doc::string(&element, "ActualText", "CosActualText"));
            out
        })
        .link()
}

/// The structure element an annotation or a field belongs to, by its `/StructParent`.
pub(crate) fn struct_parent<'a>(cx: &Cx<'a>, of: &Cos<'a>) -> Option<Cos<'a>> {
    parent_at(cx, whole(&of.get("StructParent")?)?)
}

/// What the structure tree's `/ParentTree` has for `key`.
pub(crate) fn parent_at<'a>(cx: &Cx<'a>, key: i64) -> Option<Cos<'a>> {
    *cx.struct_parents.get_or_init(|| parent_tree(cx)).get(&key)?
}

/// The structure tree's `/ParentTree`, read whole: its nodes in order, each key where a node whose `/Limits` allow it
/// has it first. In one node the last value for a key counts.
fn parent_tree<'a>(cx: &Cx<'a>) -> HashMap<i64, Option<Cos<'a>>> {
    let root = cx.catalog().and_then(|c| c.get("StructTreeRoot")).filter(Cos::is_dict);
    let mut stack: Vec<_> = root
        .and_then(|r| r.get("ParentTree"))
        .map(|tree| (tree, i64::MIN, i64::MAX))
        .into_iter()
        .collect();
    let mut met = HashSet::new();
    let mut out = HashMap::new();
    while let Some((node, mut low, mut high)) = stack.pop() {
        if node.num.is_some_and(|num| !met.insert(num)) {
            continue;
        }
        let limits = node.get("Limits").map_or_default(|l| l.items());
        if let [Some(first), Some(last), ..] = limits.iter().map(|l| l.object.integer()).collect::<Vec<_>>().as_slice()
        {
            (low, high) = (low.max(*first), high.min(*last));
        }
        if node.has("Nums") {
            let nums = node.get("Nums").and_then(|n| n.object.array()).unwrap_or_default();
            for [key, value] in nums.as_chunks::<2>().0.iter().rev() {
                if let Some(key) = Cos::new(cx.doc, key).and_then(|k| k.object.integer())
                    && (low..=high).contains(&key)
                {
                    out.entry(key).or_insert(Cos::new(cx.doc, value));
                }
            }
        } else {
            let kids = node.get("Kids").map_or_default(|k| k.items());
            stack.extend(kids.into_iter().rev().map(|kid| (kid, low, high)));
        }
    }
    out
}

/// A page, as a value.
fn page_value<'a>(cx: &Cx<'a>, page: &Page<'a>) -> Cos<'a> {
    Cos {
        doc: cx.doc,
        num: (page.num != 0).then_some(page.num),
        object: page.object,
    }
}

/// The streams of an entry of an annotation's `/AP`: the entry itself, or one for each appearance state.
fn states<'a>(entry: &Cos<'a>) -> Vec<Cos<'a>> {
    if entry.is_stream() {
        return vec![*entry];
    }
    values(entry).filter(Cos::is_stream).collect()
}

/// An annotation's appearance streams: the normal ones, then those for a button held down, then for the mouse over it.
fn appearances<'a>(annotation: &Cos<'a>) -> Vec<Cos<'a>> {
    let all = annotation.get("AP").filter(Cos::is_dict);
    ["N", "D", "R"]
        .iter()
        .filter_map(|key| all?.get(key))
        .flat_map(|entry| states(&entry))
        .collect()
}

/// The forms an annotation is drawn with, on a page that has `resources`.
fn forms<'a>(cx: &Cx<'a>, annotation: &Cos<'a>, resources: &Resources<'a>) -> Vec<Form<'a>> {
    let streams = appearances(annotation).into_iter();
    streams.map(|stream| Form::new(cx, stream, resources, None)).collect()
}

/// Its blend mode, which came with PDF 2.0.
fn blend_mode<'a>(cx: &Cx<'a>, annotation: &Cos<'a>) -> Option<&'a [u8]> {
    let mode = annotation.get("BM").filter(|_| cx.flavour.part == 4)?;
    mode.object.name()
}

/// Whether drawing an annotation is transparent.
pub(crate) fn is_transparent<'a>(cx: &Cx<'a>, annotation: &Cos<'a>, resources: &Resources<'a>) -> bool {
    // Every form is read even when the answer is known, as in `Form::transparent`.
    let forms = forms(cx, annotation, resources);
    let drawn = forms.iter().filter(|form| form.transparent(cx)).count();
    drawn > 0 || blend_mode(cx, annotation).is_some_and(|mode| mode != b"Normal")
}

/// An annotation on a page that has `resources`.
pub(crate) fn annotation<'a>(cx: &Cx<'a>, value: Cos<'a>, resources: &Rc<Resources<'a>>) -> Link<'a> {
    let subtype = value.name_at("Subtype");
    let widget = subtype.as_deref() == Some("Widget");
    let drawn = value.get("AP").filter(Cos::is_dict);
    let normal = drawn.and_then(|a| a.get("N")).filter(|n| n.object.dict().is_some());
    let number = |key: &str| value.get(key).as_ref().and_then(number);
    let rect = value.get("Rect").and_then(|r| r.object.array()).unwrap_or_default();
    let rect: Vec<f64> = rect
        .iter()
        .map(|n| self::number(&Cos::new(cx.doc, n)?))
        .collect::<Option<_>>()
        .unwrap_or_default();
    let side = |low: usize| rect.get(low + 2).zip(rect.get(low)).map(|(high, low)| high - low);
    let array = |key: &str| value.get(key).is_some_and(|c| c.object.array().is_some());
    let parent = struct_parent(cx, &value);
    let stream_3d = value.get("3DD").filter(|_| subtype.as_deref() == Some("3D"));
    let resources = resources.clone();
    Thing::of(if widget { "PDWidgetAnnot" } else { "PDAnnot" }, &value)
        .prop("Subtype", subtype)
        .prop("AP", drawn.map(|a| a.keys().join("&")))
        .prop("N_type", normal.map(|n| if n.is_stream() { "Stream" } else { "Dict" }))
        // Asked only of a widget whose normal appearance is a dictionary of states.
        .prop("containsAppearances", normal.is_some_and(|n| !states(&n).is_empty()))
        .prop("F", number("F").map(f64::trunc))
        .prop("CA", number("CA"))
        .prop("FT", field_type(&value))
        .prop("width", side(0))
        .prop("height", side(1))
        .prop("containsC", array("C"))
        .prop("containsIC", array("IC"))
        .prop("containsA", value.has("A"))
        .prop("containsAA", value.has("AA"))
        .links(move |cx| {
            let drawn = forms(cx, &value, &resources).into_iter();
            let mut out: Vec<Link<'a>> = drawn.map(Form::node).collect();
            out.extend(action(value.get("A")));
            out.extend(additional_actions(&value, if widget { "WidgetAnnot" } else { "Annot" }));
            out.extend(parent.and_then(|parent| doc::lang(&parent)));
            out.extend(blend_mode(cx, &value).map(|mode| Rc::new(Name::new("CosBM", mode)) as Link<'a>));
            out.extend(stream_3d.and_then(|stream| artwork(stream, &resources)));
            out
        })
        .link()
}

/// The stream of a 3D annotation, given directly or through a 3D reference dictionary.
fn artwork<'a>(value: Cos<'a>, resources: &Resources<'a>) -> Option<Link<'a>> {
    let refers = value.is_dict() && value.name_at("Type").as_deref() == Some("3DRef");
    let stream = if refers { value.get("3DD") } else { Some(value) };
    let stream = stream.filter(|s| s.is_stream() && s.name_at("Type").as_deref() == Some("3D"))?;
    let space = stream.get("ColorSpace").and_then(|space| {
        let items = space.items();
        let alone = if let [one] = items.as_slice() { one } else { &space };
        match alone.name() {
            Some(name) => resources.space(&name),
            None => (!items.is_empty()).then(|| Space::read(space, None, false)).flatten(),
        }
    });
    let node = Thing::of("PD3DStream", &stream)
        .prop("Subtype", stream.name_at("Subtype"))
        .links(move |cx| space.as_ref().and_then(|s| alone(cx, s)).into_iter().collect());
    Some(node.link())
}

#[cfg(test)]
mod tests {
    use super::super::{Flavour, verify};
    use super::*;
    use crate::document::test_pdf::{classic, object_stream, with_xref_stream};
    use crate::pipeline::Limits;

    fn flavour(name: &str) -> Flavour {
        Flavour::from_name(name).unwrap()
    }

    /// Whether `bytes` fail `rule` of the flavour `name`.
    fn fails(bytes: &[u8], name: &str, rule: &str) -> bool {
        let start = format!("PDF/A-{name} {rule}: ");
        let found = verify(bytes, flavour(name), &Limits::default());
        found
            .iter()
            .any(|f| f.message.starts_with(&start) && !f.message.contains("not evaluated"))
    }

    /// A page, `page` in its dictionary and `catalog` in the catalog's, and more objects from number 4 on.
    fn document(catalog: &str, page: &str, more: &[(u32, &str)]) -> Vec<u8> {
        let catalog = format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>");
        let page = format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] {page} >>");
        let pages = "<< /Type /Pages /Kids [3 0 R] /Count 1 >>";
        let mut objects: Vec<(u32, &[u8])> = vec![(1, catalog.as_bytes()), (2, pages.as_bytes()), (3, page.as_bytes())];
        objects.extend(more.iter().map(|(num, body)| (*num, body.as_bytes())));
        classic(&objects, "<< /Size SIZE /Root 1 0 R >>")
    }

    /// Metadata that is XMP, but makes no claim.
    const NO_CLAIM: &str = "<< /Length 124 >>\nstream\n<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF \
                            xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"></rdf:RDF></x:xmpmeta>\nendstream";
    const EMPTY: &str = "<< /Length 0 >>\nstream\n\nendstream";

    #[test]
    fn annotations_are_held_to_their_rules() {
        for (annotation, name, rule, expected) in [
            ("/Subtype /Text", "2b", "6.3.1-1", false),
            ("/Subtype /Movie", "2b", "6.3.1-1", true),
            ("/Subtype /Text", "2b", "6.3.2-1", true),
            ("/Subtype /Popup", "2b", "6.3.2-1", false),
            ("/Subtype /Text /F 4", "2b", "6.3.2-2", false),
            ("/Subtype /Text /F 4.9", "2b", "6.3.2-2", false),
            ("/Subtype /Text /F (four)", "2b", "6.3.2-2", false),
            ("/Subtype /Text /F 6", "2b", "6.3.2-2", true),
            ("/Subtype /Text /Rect [1 1 1 1]", "2b", "6.3.3-1", false),
            ("/Subtype /Text /Rect [1 1 1 2]", "2b", "6.3.3-1", true),
            ("/Subtype /Text /Rect [1 1 /X 1]", "2b", "6.3.3-1", true),
            ("/Subtype /Text /Rect [1 1 99 0 R 1]", "2b", "6.3.3-1", true),
            ("/Subtype /Text /AP << /N 9 0 R >>", "2b", "6.3.3-2", false),
            ("/Subtype /Text /AP << /N 9 0 R /D 9 0 R >>", "2b", "6.3.3-2", true),
            ("/Subtype /Widget /FT /Btn /AP << /N 9 0 R >>", "2b", "6.3.3-3", true),
            (
                "/Subtype /Widget /Parent 8 0 R /AP << /N 9 0 R >>",
                "2b",
                "6.3.3-3",
                true,
            ),
            (
                "/Subtype /Widget /FT /Btn /AP << /N << /A 9 0 R >> >>",
                "2b",
                "6.3.3-3",
                false,
            ),
            ("/Subtype /Widget /FT /Btn /AP << /N << >> >>", "2b", "6.3.3-3", true),
            ("/Subtype /Text /AP << /N 9 0 R >>", "2b", "6.3.3-4", false),
            ("/Subtype /Text /AP << /N << /A 9 0 R >> >>", "2b", "6.3.3-4", true),
            ("/Subtype /Widget /A << /S /GoTo >>", "2b", "6.4.1-1", true),
            ("/Subtype /Widget", "2b", "6.4.1-1", false),
            ("/Subtype /Text /CA 0.5", "1b", "6.5.3-1", true),
            ("/Subtype /Text /CA 1", "1b", "6.5.3-1", false),
            ("/Subtype /Text /C [1]", "1b", "6.5.3-3", true),
            ("/Subtype /Text /C 1", "1b", "6.5.3-3", false),
            ("/Subtype /3D /3DD 7 0 R", "4e", "6.1.6.1-3", true),
            (
                "/Subtype /3D /3DD << /Type /3DRef /3DD 7 0 R >>",
                "4e",
                "6.1.6.1-3",
                true,
            ),
            ("/Subtype /3D /3DD << /3DD 7 0 R >>", "4e", "6.1.6.1-3", false),
            ("/Subtype /Text /3DD 7 0 R", "4e", "6.1.6.1-3", false),
            ("/Subtype /Text /BM /Foo", "4", "6.2.9-1", true),
            ("/Subtype /Text /BM /Normal", "4", "6.2.9-1", false),
        ] {
            let page = format!("/Annots [<< {annotation} >>]");
            let model = "<< /Type /3D /Subtype /XYZ /Length 0 >>\nstream\n\nendstream";
            let bytes = document("", &page, &[(7, model), (8, "<< /FT /Btn >>"), (9, EMPTY)]);
            assert_eq!(fails(&bytes, name, rule), expected, "{annotation}: {name} {rule}");
        }
    }

    #[test]
    fn actions_are_held_to_their_rules() {
        let launch = "<< /S /Launch >>";
        for (catalog, page, name, rule, expected) in [
            ("/OpenAction << /S /GoTo >>", "", "2b", "6.5.1-1", false),
            ("/OpenAction 4 0 R", "", "2b", "6.5.1-1", true),
            ("/OpenAction [3 0 R /Fit]", "", "2b", "6.5.1-1", false),
            ("/OpenAction << /S /GoTo /Next 4 0 R >>", "", "2b", "6.5.1-1", true),
            (
                "/OpenAction << /S /GoTo /Next [<< /S /URI >> 4 0 R] >>",
                "",
                "2b",
                "6.5.1-1",
                true,
            ),
            ("/OpenAction << /S /GoTo /Next (x) >>", "", "2b", "6.5.1-1", false),
            ("/OpenAction << /S /Named /N /LastPage >>", "", "2b", "6.5.1-2", false),
            ("/OpenAction << /S /Named /N /Find >>", "", "2b", "6.5.1-2", true),
            ("/AA << /WC 4 0 R >>", "", "2b", "6.5.1-1", true),
            ("/AA << /O 4 0 R >>", "", "2b", "6.5.1-1", false),
            ("", "/AA << /O 4 0 R >>", "2b", "6.5.1-1", true),
            ("", "/AA << /O 4 0 R >>", "4", "6.6.3-1", true),
            (
                "",
                "/Annots [<< /Subtype /Text /AA << /E 4 0 R >> >>]",
                "4",
                "6.6.3-1",
                false,
            ),
            (
                "",
                "/Annots [<< /Subtype /Text /AA << /PO 4 0 R >> >>]",
                "4",
                "6.6.3-1",
                true,
            ),
            (
                "",
                "/Annots [<< /Subtype /Widget /AA << /PO 4 0 R >> >>]",
                "4",
                "6.6.3-1",
                false,
            ),
            (
                "",
                "/Annots [<< /Subtype /Widget /AA << /PO 4 0 R >> >>]",
                "4",
                "6.6.1-1",
                true,
            ),
            ("/Outlines << /First 5 0 R >>", "", "2b", "6.5.1-1", true),
            ("/Outlines << /First 7 0 R >>", "", "2b", "6.5.1-1", false),
            ("/Outlines << /First 8 0 R >>", "", "2b", "6.5.1-1", true),
        ] {
            let more = [
                (4, launch),
                // A loop of items, an action in the second.
                (5, "<< /Next 6 0 R /First 6 0 R >>"),
                (6, "<< /Title (t) /First 5 0 R /Next 5 0 R /A 4 0 R >>"),
                // Of two items that are no objects of their own, only the last is looked at.
                (7, "<< /Next << /A 4 0 R >> /First << /A << /S /GoTo >> >> >>"),
                (8, "<< /A 9 0 R >>"),
                (9, "<< /S /Launch /Length 0 >>\nstream\n\nendstream"),
            ];
            let bytes = document(catalog, page, &more);
            assert_eq!(fails(&bytes, name, rule), expected, "{catalog} {page}: {name} {rule}");
        }
    }

    #[test]
    fn presentations_count_even_when_they_lead_nowhere() {
        for (value, expected) in [("<< >>", true), ("99 0 R", true), ("null", false)] {
            let names = document(&format!("/Names << /AlternatePresentations {value} >>"), "", &[]);
            assert_eq!(fails(&names, "2b", "6.10-1"), expected, "{value}");
            let steps = document("", &format!("/PresSteps {value}"), &[]);
            assert_eq!(fails(&steps, "2b", "6.10-2"), expected, "{value}");
        }
    }

    #[test]
    fn forms_are_held_to_their_rules() {
        for (form, name, rule, expected) in [
            ("", "2b", "6.4.1-3", false),
            ("/NeedAppearances false", "2b", "6.4.1-3", false),
            ("/NeedAppearances true", "2b", "6.4.1-3", true),
            ("/NeedAppearances 99 0 R", "2b", "6.4.1-3", true),
            ("/XFA (x)", "2b", "6.4.2-1", true),
            ("", "2b", "6.4.2-1", false),
            ("/Fields [<< /T (a) >>]", "2b", "6.4.1-2", false),
            ("/Fields [<< /AA << >> >>]", "2b", "6.4.1-2", true),
            ("/Fields [<< /Kids [<< /T (b) /AA << >> >>] >>]", "2b", "6.4.1-2", true),
            ("/Fields [<< /Kids [<< /AA << >> >>] >>]", "2b", "6.4.1-2", false),
            ("/Fields [4 0 R]", "2b", "6.4.1-2", false),
            ("/Fields [<< /AA << /K << /S /Launch >> >> >>]", "2b", "6.5.1-1", true),
        ] {
            // A field that is its own parent and kid.
            let more = [(4, "<< /T (a) /Parent 4 0 R /Kids [4 0 R] >>")];
            let bytes = document(&format!("/AcroForm << {form} >>"), "", &more);
            assert_eq!(fails(&bytes, name, rule), expected, "{form}: {name} {rule}");
        }
    }

    /// A DER value.
    fn tlv(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
        let content = parts.concat();
        let length = u8::try_from(content.len()).unwrap();
        let long: &[u8] = if length > 0x7F { &[0x81] } else { &[] };
        [&[tag], long, &[length], &content].concat()
    }

    /// The content information that holds a `SignedData` of these parts, after its first three.
    fn signed(rest: &[&[u8]]) -> Vec<u8> {
        let head: [&[u8]; 3] = [&[2, 1, 1], &[0x31, 0], &[0x30, 0]];
        let signed = tlv(SEQUENCE, &[&head.concat(), &rest.concat()]);
        tlv(
            SEQUENCE,
            &[
                &tlv(OID, &[&[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 1, 7, 2]]),
                &tlv(0xA0, &[&signed]),
            ],
        )
    }

    #[test]
    fn signers_and_certificates_are_counted() {
        let certificate = tlv(SEQUENCE, &[&[0x30, 0], &[0x30, 0], &[3, 1, 0]]);
        let certificates = tlv(0xA0, &[&certificate]);
        let (one, two) = (tlv(SET, &[&[0x30, 0]]), tlv(SET, &[&[0x30, 0], &[0x30, 0]]));
        let indefinite = [&[0xA0, 0x80], certificate.as_slice(), &[0, 0]].concat();
        let deep = [[0x30, 0x80].repeat(40), vec![0; 80]].concat();
        let pad = [0; 130];
        let (mut padded, long) = (signed(&[&one]), signed(&[&tlv(0xA1, &[&pad[..100]]), &one]));
        padded.extend([0; 9]);
        for (what, bytes, expected) in [
            (
                "one signer, one certificate",
                signed(&[&certificates, &one]),
                Some((1, true)),
            ),
            ("two signers, no certificate", signed(&[&two]), Some((2, false))),
            (
                "another kind of certificate",
                signed(&[&tlv(0xA0, &[&[0xA1, 0]]), &one]),
                Some((1, false)),
            ),
            ("a revocation list and a long length", long, Some((1, false))),
            ("padding", padded, Some((1, false))),
            ("an indefinite length", signed(&[&indefinite, &one]), Some((1, true))),
            ("no signers", signed(&[&certificates]), None),
            ("a broken certificate", signed(&[&tlv(0xA0, &[&[0x30, 0]]), &one]), None),
            (
                "a certificate cut short",
                signed(&[&tlv(0xA0, &[&[0x30, 2, 0x30, 9]]), &one]),
                None,
            ),
            (
                "certificates cut short",
                signed(&[&tlv(0xA0, &[&[0x30, 9]]), &one]),
                None,
            ),
            ("signers cut short", signed(&[&tlv(SET, &[&[0x30, 9]])]), None),
            ("signed data that is not three things", tlv(SEQUENCE, &[&[6, 9]]), None),
            ("no signed data", tlv(SEQUENCE, &[&[6, 1, 1], &[0xA0, 0]]), None),
            ("something else", vec![4, 0], None),
            ("nothing", vec![], None),
            ("no length", vec![0x30], None),
            ("a length cut short", vec![0x30, 0x82, 1], None),
            ("a length written too long", [&[0x30, 0x81, 1], &pad[..]].concat(), None),
            (
                "a length with a zero before it",
                [&[0x30, 0x82, 0, 0x80], &pad[..]].concat(),
                None,
            ),
            ("a length of too many bytes", vec![0x30, 0x85, 1, 1, 1, 1, 1], None),
            ("an indefinite length without an end", vec![0x30, 0x80, 4, 0], None),
            ("too deep", deep, None),
        ] {
            assert_eq!(signed_data(&bytes), expected, "{what}");
        }
        let oid = tlv(OID, &[&[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 1, 7, 2]]);
        for (what, content) in [
            ("empty", tlv(0xA0, &[])),
            ("not a sequence", tlv(0xA0, &[&[4, 0]])),
            ("cut short", tlv(0xA0, &[&[0x30, 2, 2, 9]])),
            ("without its parts", tlv(0xA0, &[&[0x30, 0]])),
        ] {
            assert_eq!(signed_data(&tlv(SEQUENCE, &[&oid, &content])), None, "{what}");
        }
    }

    /// A file with a signature whose dictionary is `before /Contents <00> after`, its byte range right but for `off`.
    fn signature(before: &str, after: &str, off: [i32; 3]) -> Vec<u8> {
        let contents = if before.contains("<00>") { "" } else { "/Contents <00>" };
        let body = format!("<< {before} {contents} {after} /ByteRange [0 AAAAAA BBBBBB CCCCCC] >>");
        let form = "/AcroForm << /Fields [<< /FT /Sig /T (s) /V 4 0 R >>] >>";
        let mut bytes = document(form, "", &[(4, &body)]);
        let at = bytes.windows(4).position(|w| w == b"<00>").unwrap();
        for (mark, value, off) in [
            ("AAAAAA", at, off[0]),
            ("BBBBBB", at + 4, off[1]),
            ("CCCCCC", bytes.len() - at - 4, off[2]),
        ] {
            let start = bytes.windows(6).position(|w| w == mark.as_bytes()).unwrap();
            let value = format!("{:06}", i32::try_from(value).unwrap() + off);
            bytes.splice(start..start + 6, value.bytes());
        }
        bytes
    }

    /// Another revision after `file`, its new object `body`.
    fn updated(mut file: Vec<u8>, body: &str) -> Vec<u8> {
        let text = String::from_utf8_lossy(&file).into_owned();
        let last = text
            .rsplit("startxref\n")
            .next()
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .to_owned();
        let at = file.len();
        file.extend(format!("9 0 obj\n{body}\nendobj\n").bytes());
        let xref = file.len();
        let trailer = format!("trailer\n<< /Size 10 /Root 1 0 R /Prev {last} >>\nstartxref\n{xref}\n%%EOF\n");
        file.extend(format!("xref\n9 1\n{at:010} 00000 n\r\n{trailer}").bytes());
        file
    }

    #[test]
    fn a_signature_covers_the_file_or_its_revision() {
        let right = [0, 0, 0];
        let tail = |bytes: Vec<u8>, tail: &[u8]| [bytes, tail.to_vec()].concat();
        let crlf = |mut bytes: Vec<u8>| {
            bytes.pop();
            tail(bytes, b"\r\n")
        };
        for (what, bytes, covered) in [
            ("all of it", signature("", "", right), true),
            ("a byte short", signature("", "", [0, 0, -1]), false),
            ("a wrong start", signature("", "", [1, 0, 0]), false),
            ("a wrong end", signature("", "", [0, 1, -1]), false),
            (
                "bytes after the end",
                tail(signature("", "", right), b"some more bytes"),
                true,
            ),
            ("its revision", updated(signature("", "", right), "1"), true),
            (
                "without the end of line",
                updated(signature("", "", [0, 0, -1]), "1"),
                true,
            ),
            (
                "without the end of file",
                updated(signature("", "", [0, 0, -2]), "1"),
                false,
            ),
            (
                "a revision ended CR LF",
                updated(crlf(signature("", "", [0, 0, -1])), "1"),
                true,
            ),
            (
                "a stream with an end of file in it",
                updated(
                    signature("", "", right),
                    "<< /Length 7 >>\nstream\n\n%%EOF\n\nendstream",
                ),
                true,
            ),
            ("an integer", signature("/R 1", "", right), true),
            ("two integers", signature("/V 0 /R 1", "", right), false),
            ("a comment", signature("%/Contents\n", "", right), true),
            (
                "a comment before the value",
                signature("/Contents %\n <00>", "", right),
                false,
            ),
            ("an escaped key", signature("/#43ontents <00>", "", right), true),
            (
                "two contents, the first right",
                signature("", "/Contents <01>", right),
                true,
            ),
            (
                "two contents, the last right",
                signature("/Contents <01>", "", right),
                false,
            ),
            ("two integers after", signature("", "/V 0 /R 1", right), true),
            (
                "a header that is not first",
                tail(b"junk\n".to_vec(), &signature("", "", right)),
                false,
            ),
        ] {
            assert_eq!(fails(&bytes, "2b", "6.4.3-1"), !covered, "{what}");
        }
        let field = |value: &str| format!("/AcroForm << /Fields [<< /FT /Sig /T (s) /V {value} >>] >>");
        for (value, body, covered) in [
            ("<< /ByteRange [0 0 0 9999] >>", "null", false),
            ("4 0 R", "<< /Contents (x) >>", false),
            ("4 0 R", "<< /Contents (x) /ByteRange [0 1 2] >>", false),
            ("4 0 R", "<< /Contents (x) /ByteRange [0 /X 2 3] >>", false),
            ("(x)", "null", true),
        ] {
            let bytes = document(&field(value), "", &[(4, body)]);
            assert_eq!(fails(&bytes, "2b", "6.4.3-1"), !covered, "{value} {body}");
        }
        assert_eq!(end_of_revision(b"\nstream\n%%EOF\nendstream\n%%EOF\nmore", 0), (30, 1));
        assert_eq!(end_of_revision(b"%%EOF", 0), (5, 0));
        assert_eq!(end_of_revision(b"\n%%EOF x stream", 1), (6, 0));
        // In an object stream there is no place in the file to compare with.
        let catalog = format!("<< /Type /Catalog /Pages 2 0 R {} >>", field("4 0 R"));
        let members = object_stream(&[(4, "<< /Contents (x) /ByteRange [0 0 0 9999] >>")]);
        let objects: [(u32, &[u8]); 4] = [
            (1, catalog.as_bytes()),
            (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>"),
            (3, b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] >>"),
            (5, &members),
        ];
        let bytes = with_xref_stream(&objects, &[(4, 5, 0)], 6, "/Root 1 0 R");
        assert!(fails(&bytes, "2b", "6.4.3-1"));
    }

    #[test]
    fn a_signature_past_the_budget_covers_nothing() {
        let bytes = signature("", "", [0, 0, 0]);
        let doc = Document::open_all(&bytes, &Limits::default()).unwrap();
        for (decoded_bytes, covered) in [(100_000, true), (100, false)] {
            let limits = Limits {
                decoded_bytes,
                ..Limits::default()
            };
            let budget = Rc::new(std::cell::Cell::new(limits.decoded_bytes));
            let kept = crate::pdfa::graphics::Kept::default();
            let cx = Cx::new(&doc, flavour("2b"), &kept, 0, budget);
            let form = cx.catalog().unwrap().get("AcroForm").unwrap();
            assert_eq!(covers_file(&cx, &form.dicts("Fields")[0].get("V").unwrap()), covered);
        }
    }

    #[test]
    fn signatures_are_held_to_their_rules() {
        let certificate = tlv(SEQUENCE, &[&[0x30, 0], &[0x30, 0], &[3, 1, 0]]);
        let good = signed(&[&tlv(0xA0, &[&certificate]), &tlv(SET, &[&[0x30, 0]])]);
        let good = good
            .iter()
            .fold(String::new(), |text, byte| format!("{text}{byte:02X}"));
        let reference = "/Reference [<< /DigestMethod /MD5 >>]";
        for (value, catalog, rule, expected) in [
            (format!("/Contents <{good}>"), "", "6.4.3-2", false),
            (format!("/Contents <{good}>"), "", "6.4.3-3", false),
            ("/Contents (x)".to_owned(), "", "6.4.3-2", true),
            ("/Contents (x)".to_owned(), "", "6.4.3-3", true),
            ("/Contents /X".to_owned(), "", "6.4.3-3", false),
            (reference.to_owned(), "/Perms << /DocMDP 4 0 R >>", "6.1.12-2", true),
            (reference.to_owned(), "/Perms << /UR3 4 0 R >>", "6.1.12-2", false),
            (reference.to_owned(), "", "6.1.12-2", false),
        ] {
            let catalog = format!("{catalog} /AcroForm << /Fields [<< /FT /Sig /V 4 0 R >>] >>");
            let bytes = document(&catalog, "", &[(4, &format!("<< {value} >>"))]);
            assert_eq!(fails(&bytes, "2b", rule), expected, "{value} {catalog} {rule}");
        }
    }

    #[test]
    fn structure_types_are_followed_through_the_role_map() {
        // For each type and role map, which of the three rules of 1a and of 2a it fails.
        for (subtype, roles, part_1, part_2) in [
            ("/S /P", "", [false; 3], [false; 3]),
            ("/S /Foo", "", [true, false, false], [true, false, false]),
            ("/S /Foo", "/Foo /P", [false; 3], [false; 3]),
            ("/S /Foo", "/Foo /Bar /Bar /Sect", [false; 3], [false; 3]),
            ("/S /Foo", "/Foo /Bar", [true, false, false], [true, false, false]),
            (
                "/S /Foo",
                "/Foo /Bar /Bar /Foo",
                [false, true, false],
                [false, true, false],
            ),
            ("/S /P", "/P /P", [false; 3], [false; 3]),
            ("/S /P", "/P /Foo", [false; 3], [false, false, true]),
            ("/S /P", "/P /H1", [false; 3], [false; 3]),
            ("/S /P", "/P (x) /H1 99 0 R", [false; 3], [false; 3]),
            ("/S /THead", "", [true, false, false], [false; 3]),
            ("", "", [true, false, false], [true, false, false]),
        ] {
            let root = format!("/StructTreeRoot << /K << {subtype} >> /RoleMap << {roles} >> >>");
            let bytes = document(&root, "", &[]);
            let of = |name, rules: [&str; 3]| rules.map(|rule| fails(&bytes, name, rule));
            assert_eq!(
                of("1a", ["6.8.3.4-1", "6.8.3.4-2", "6.8.3.4-3"]),
                part_1,
                "{subtype} {roles}"
            );
            assert_eq!(
                of("2a", ["6.7.3.4-1", "6.7.3.4-2", "6.7.3.4-3"]),
                part_2,
                "{subtype} {roles}"
            );
        }
    }

    #[test]
    fn structure_elements_are_entered_once() {
        let bad = "<< /S /P /Lang (!) >>";
        for (kids, expected) in [
            (bad.to_owned(), true),
            (format!("[<< /S /Sect /K [0 {bad}] >>]"), true),
            // Of two that are no objects of their own, and of one type, only one is looked at.
            (format!("[<< /S /P /Lang (en) >> {bad}]"), true),
            (format!("[{bad} << /S /P /Lang (en) >>]"), false),
            (format!("[<< /S /H1 /Lang (en) >> {bad}]"), true),
            ("<< /Type /MCR /S /P /Lang (!) >>".to_owned(), false),
            ("5 0 R".to_owned(), false),
        ] {
            let bytes = document(
                "/StructTreeRoot 4 0 R",
                "",
                &[(4, &format!("<< /K {kids} >>")), (5, "<< /K 5 0 R >>")],
            );
            assert_eq!(fails(&bytes, "2a", "6.7.4-1"), expected, "{kids}");
        }
        let text = "/StructTreeRoot << /K << /S /P /ActualText <FEFFE000> >> >>";
        assert!(fails(&document(text, "", &[]), "4", "6.2.10.8-1"));
        let name = "/StructTreeRoot << /RoleMap << /A#FF /P >> >>";
        assert!(fails(&document(name, "", &[]), "2b", "6.1.8-1"));
    }

    #[test]
    fn annotations_and_fields_have_the_language_of_their_element() {
        for (tree, expected) in [
            ("/Nums [0 5 0 R]", true),
            ("/Nums [0 6 0 R]", false),
            ("/Nums [1 5 0 R]", false),
            ("/Nums [/X 5 0 R]", false),
            ("/Nums [0 5 0 R 0 6 0 R]", false),
            ("/Nums [0 5 0 R 0 99 0 R]", false),
            ("/Limits [0 1] /Nums [0 5 0 R]", true),
            ("/Limits [1 2] /Nums [0 5 0 R]", false),
            ("/Kids [<< /Nums [0 5 0 R] >> << /Nums [0 6 0 R] >>]", true),
            ("/Kids [7 0 R]", false),
        ] {
            let root = format!("/StructTreeRoot << /ParentTree << {tree} >> >>");
            let more = [
                (5, "<< /S /P /Lang (!) >>"),
                (6, "<< /S /P /Lang (en) >>"),
                (7, "<< /Kids [7 0 R] >>"),
            ];
            let annotation = document(&root, "/Annots [<< /Subtype /Link /StructParent 0 >>]", &more);
            let field = document(
                &format!("{root} /AcroForm << /Fields [<< /StructParent 0 >>] >>"),
                "",
                &more,
            );
            let none = document(&root, "/Annots [<< /Subtype /Link /StructParent /X >>]", &more);
            assert!(!fails(&none, "2a", "6.7.4-1"));
            for bytes in [annotation, field] {
                assert_eq!(fails(&bytes, "2a", "6.7.4-1"), expected, "{tree}");
            }
        }
    }

    #[test]
    fn file_specifications_are_held_to_their_rules() {
        for (spec, name, rule, expected) in [
            ("/EF << /F 5 0 R >>", "3b", "6.8-1", true),
            ("/EF << /DOS 5 0 R >>", "3b", "6.8-1", true),
            ("/EF << /Foo 5 0 R >>", "3b", "6.8-1", false),
            ("/EF << /F 6 0 R >>", "3b", "6.8-1", false),
            ("", "3b", "6.8-1", false),
            ("/EF << /F 5 0 R >>", "2b", "6.8-5", true),
            ("/EF << /F 5 0 R >>", "4", "6.9-3", true),
        ] {
            let more = [
                (4, &*format!("<< /Type /Filespec {spec} >>")),
                (5, EMPTY),
                (6, "<< /Subtype /application#2Fpdf /Length 0 >>\nstream\n\nendstream"),
            ];
            let bytes = document("/Names << /EmbeddedFiles << /Names [(a) 4 0 R] >> >>", "", &more);
            assert_eq!(fails(&bytes, name, rule), expected, "{spec}: {name} {rule}");
        }
    }

    /// A file that is valid in the flavour its XMP claims, but for what `files` embedded in it may do.
    fn claiming(part: &str, conformance: &str, files: &[&[u8]]) -> Vec<u8> {
        let xmp = format!(
            "<?xpacket begin=\"\u{FEFF}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?><x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF \
             xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\" \
             xmlns:pdfaid=\"http://www.aiim.org/pdfa/ns/id/\"><pdfaid:part>{part}</pdfaid:part>\
             <pdfaid:conformance>{conformance}</pdfaid:conformance></rdf:Description></rdf:RDF></x:xmpmeta>\
             <?xpacket end=\"w\"?>"
        );
        let stream = |entries: &str, data: &[u8]| {
            let head = format!("<< {entries} /Length {} >>\nstream\n", data.len());
            [head.as_bytes(), data, b"\nendstream"].concat()
        };
        let mut list = String::new();
        let mut objects = vec![
            (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec()),
            (3, b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] >>".to_vec()),
            (4, stream("/Type /Metadata /Subtype /XML", xmp.as_bytes())),
        ];
        for (num, data) in (5..).step_by(2).zip(files) {
            list = format!("{list}(f{num}) {num} 0 R ");
            let spec = format!("<< /Type /Filespec /F (f) /UF (f) /EF << /F {} 0 R >> >>", num + 1);
            objects.push((num, spec.into_bytes()));
            objects.push((num + 1, stream("/Type /EmbeddedFile /Subtype /application#2Fpdf", data)));
        }
        let names = format!("/Names << /EmbeddedFiles << /Names [{list}] >> >>");
        let names = if files.is_empty() { "" } else { &names };
        let catalog = format!("<< /Type /Catalog /Pages 2 0 R /Metadata 4 0 R {names} >>");
        objects.insert(0, (1, catalog.into_bytes()));
        let objects: Vec<(u32, &[u8])> = objects.iter().map(|(num, body)| (*num, body.as_slice())).collect();
        let bytes = classic(&objects, "<< /Size SIZE /Root 1 0 R /ID [<00> <00>] >>");
        // The comment that marks a binary file moves all that follows the header.
        let comment = b"%\xE2\xE3\xCF\xD3\n";
        let table = bytes.windows(7).rposition(|w| w == b"xref\n0 ").unwrap();
        let moved = String::from_utf8_lossy(&bytes[table..]).into_owned();
        let moved = moved.split_inclusive('\n').map(|line| {
            let digits = line.find(|c: char| !c.is_ascii_digit()).unwrap();
            let rest = &line[digits..];
            match line[..digits].parse::<usize>() {
                Ok(at) if rest != " 65535 f\r\n" && !rest.starts_with(' ') || rest == " 00000 n\r\n" => {
                    format!("{:010}{rest}", at + comment.len())
                }
                _ => line.to_owned(),
            }
        });
        [
            &bytes[..9],
            comment,
            &bytes[9..table],
            moved.collect::<String>().as_bytes(),
        ]
        .concat()
    }

    #[test]
    fn embedded_files_are_valid_in_the_flavour_they_claim() {
        let valid = |files: &[&[u8]], limits: Limits| {
            let found = verify(&claiming("2", "B", files), flavour("2b"), &limits);
            !found.iter().any(|f| f.message.contains(" 6.8-5: "))
        };
        let limits = Limits::default();
        let good = claiming("1", "B", &[]);
        let no_filter = NO_CLAIM.replace("/Length", "/Filter /FlateDecode /Length");
        let no_pages = String::from_utf8_lossy(&good).replace("[3 0 R] /Count 1", "[     ] /Count 0");
        for (what, file, expected) in [
            ("valid", good.clone(), true),
            ("not valid", claiming("1", "B", &[b"x"]), false),
            ("one that is not valid in the other", claiming("2", "B", &[b"x"]), false),
            ("a claim to 2u", claiming("2", "U", &[]), false),
            ("no conformance", claiming("2", "", &[]), false),
            ("no such part", claiming("x", "B", &[]), false),
            ("no pages", no_pages.into_bytes(), false),
            ("no metadata", document("", "", &[]), false),
            (
                "metadata that is no XML",
                document("/Metadata 4 0 R", "", &[(4, EMPTY)]),
                false,
            ),
            (
                "metadata that cannot be decoded",
                document("/Metadata 4 0 R", "", &[(4, &no_filter)]),
                false,
            ),
            (
                "metadata without a claim",
                document("/Metadata 4 0 R", "", &[(4, NO_CLAIM)]),
                false,
            ),
            ("no PDF", b"x".to_vec(), false),
        ] {
            assert_eq!(valid(&[&file], limits), expected, "{what}");
        }
        // Past the bounds, a file is not looked at and so not valid.
        assert!(!valid(
            &[&good],
            Limits {
                target_depth: 0,
                ..limits
            }
        ));
        let small = Limits {
            decoded_bytes: good.len() * 3 / 2,
            ..limits
        };
        assert!(valid(&[&good], small));
        assert!(!valid(&[&good, &good], small));
        assert!(!valid(&[&good, &good, &good], small));
    }

    #[test]
    fn associated_files_are_looked_for_all_over() {
        let form = |entries: &str| format!("<< /Subtype /Form {entries} /Length 0 >>\nstream\n\nendstream");
        let holds = form("/AF [4 0 R]");
        let leads = "/Resources << /XObject << /X 6 0 R >> >>";
        let (inner, none) = (form(leads), "null".to_owned());
        let font = format!("<< /Type /Font /Subtype /Type3 {leads} >>");
        let type_1 = format!("<< /Type /Font /Subtype /Type1 {leads} >>");
        let pattern = format!("<< /PatternType 1 {leads} /Length 0 >>\nstream\n\nendstream");
        for (catalog, page, five, found) in [
            ("", "", &none, false),
            ("/AF [4 0 R]", "", &none, true),
            ("/AF 4 0 R", "", &none, false),
            ("", "/AF [4 0 R]", &none, true),
            ("", "/Annots [<< /AF [4 0 R] >>]", &none, true),
            ("", "/Annots [<< /AP << /N << /A 6 0 R >> >> >>]", &none, true),
            ("", "/Annots [<< /AP << /R 5 0 R >> >>]", &inner, true),
            (
                "/StructTreeRoot << /K << /K 5 0 R >> >>",
                "",
                &"<< /K [5 0 R << /AF [4 0 R] >>] >>".to_owned(),
                true,
            ),
            ("", leads, &none, true),
            ("", "/Resources << /XObject << /X 5 0 R >> >>", &inner, true),
            (
                "",
                "/Resources << /XObject << /X 5 0 R /Y 5 0 R >> >>",
                &form("/Resources 7 0 R"),
                true,
            ),
            ("", "/Resources 7 0 R", &none, true),
            (
                "",
                "/Resources << /XObject << /X 5 0 R >> >>",
                &inner.replace("Form", "Image"),
                false,
            ),
            (
                "",
                "/Resources << /XObject << /X 5 0 R >> >>",
                &holds.replace("Form", "Foo"),
                false,
            ),
            ("", "/Resources << /Pattern << /P 5 0 R >> >>", &pattern, true),
            (
                "",
                "/Resources << /Pattern << /P << /ExtGState << /Font [5 0 R 1] >> >> >> >>",
                &font,
                true,
            ),
            ("", "/Resources << /Font << /F 5 0 R >> >>", &font, true),
            ("", "/Resources << /Font << /F 5 0 R >> >>", &type_1, false),
            (
                "",
                "/Resources << /ExtGState << /G << /Font [5 0 R 1] >> >> >>",
                &font,
                true,
            ),
        ] {
            let bytes = document(
                catalog,
                page,
                &[
                    (4, "<< /Type /Filespec /EF << >> >>"),
                    (5, five),
                    (6, &holds),
                    (7, "<< /XObject << /X 6 0 R >> >>"),
                ],
            );
            assert_eq!(fails(&bytes, "3b", "6.8-4"), !found, "{catalog} {page} {five}");
        }
    }
}
