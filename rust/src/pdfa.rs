//! PDF/A as veraPDF judges it: the validation profiles veraPDF publishes, run over an object model with its names.
//!
//! A profile (`rust/profiles/`) lists rules: an object type, a test over that type's properties, and a message. The
//! modules here build the objects from a [`Document`]; `judge` walks them in veraPDF's order, because a few properties
//! depend on what was seen before. Where veraPDF and ISO 19005 differ, veraPDF is followed; `docs/interpretations.md`
//! lists those places. A rule that needs a property the model lacks is reported as not evaluated, and fails the file.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use crate::document::{Document, Object};
use crate::findings::{Finding, PDFA};
use crate::pipeline::Limits;

use cos::Cos;
use expr::{Expr, Val};

pub(crate) mod colour;
pub(crate) mod cos;
pub(crate) mod doc;
mod expr;
pub(crate) mod fonts;
mod graphics;
mod interactive;
pub(crate) mod xmp;

/// A PDF/A part and conformance level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flavour {
    /// The name it goes by, such as `2b`.
    pub name: &'static str,
    /// The part of ISO 19005.
    pub part: u8,
    profile: &'static str,
}

macro_rules! flavour {
    ($name:literal, $part:literal, $file:literal) => {
        Flavour {
            name: $name,
            part: $part,
            profile: include_str!(concat!("../profiles/", $file)),
        }
    };
}

/// Every flavour there is a profile for.
pub const FLAVOURS: [Flavour; 11] = [
    flavour!("1a", 1, "PDFA-1A.xml"),
    flavour!("1b", 1, "PDFA-1B.xml"),
    flavour!("2a", 2, "PDFA-2A.xml"),
    flavour!("2b", 2, "PDFA-2B.xml"),
    flavour!("2u", 2, "PDFA-2U.xml"),
    flavour!("3a", 3, "PDFA-3A.xml"),
    flavour!("3b", 3, "PDFA-3B.xml"),
    flavour!("3u", 3, "PDFA-3U.xml"),
    flavour!("4", 4, "PDFA-4.xml"),
    flavour!("4e", 4, "PDFA-4E.xml"),
    flavour!("4f", 4, "PDFA-4F.xml"),
];

impl Flavour {
    /// The flavour `name` stands for, such as `2b`.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        FLAVOURS.into_iter().find(|f| f.name.eq_ignore_ascii_case(name))
    }
}

/// An object of the model.
pub(crate) trait Node<'a> {
    /// Its type, as the profiles name it.
    fn kind(&self) -> &'static str;

    /// What veraPDF tells it by: an object whose identity was already met is not entered again.
    fn id(&self) -> Option<String> {
        None
    }

    /// The property or link size `name`, or `None` when the model does not have it.
    fn prop(&self, name: &str, cx: &Cx<'a>) -> Option<Val>;

    /// The objects it links to, in the order of its links.
    fn links(&self, _cx: &Cx<'a>) -> Vec<Link<'a>> {
        Vec::new()
    }
}

/// A node, shared: a deferred rule looks at it again after the walk.
pub(crate) type Link<'a> = Rc<dyn Node<'a> + 'a>;

/// A node whose properties are known when it is made: most of them.
pub(crate) struct Thing<'a> {
    kind: &'static str,
    id: Option<String>,
    props: Vec<(&'static str, Val)>,
    #[expect(clippy::type_complexity, reason = "one closure, named by its field")]
    ask: Option<Box<dyn Fn(&str, &Cx<'a>) -> Option<Val> + 'a>>,
    #[expect(clippy::type_complexity, reason = "one closure, named by its field")]
    links: Option<Box<dyn Fn(&Cx<'a>) -> Vec<Link<'a>> + 'a>>,
}

impl<'a> Thing<'a> {
    pub(crate) fn new(kind: &'static str) -> Self {
        Self {
            kind,
            id: None,
            props: Vec::new(),
            ask: None,
            links: None,
        }
    }

    /// The node of `value`: it is entered once if `value` is an indirect object, and knows its keys.
    pub(crate) fn of(kind: &'static str, value: &Cos<'a>) -> Self {
        Self {
            id: value.num.map(|num| format!("{num} {kind}")),
            ..Self::new(kind).prop("entries", value.keys().join("&"))
        }
    }

    pub(crate) fn id(mut self, id: String) -> Self {
        self.id = Some(id);
        self
    }

    pub(crate) fn prop(mut self, name: &'static str, value: impl Into<Val>) -> Self {
        self.props.push((name, value.into()));
        self
    }

    /// The properties that depend on what was met before, or that take work: `ask` answers when a rule wants one.
    pub(crate) fn ask(mut self, ask: impl Fn(&str, &Cx<'a>) -> Option<Val> + 'a) -> Self {
        self.ask = Some(Box::new(ask));
        self
    }

    /// What the node links to, asked for when it is entered.
    pub(crate) fn links(mut self, links: impl Fn(&Cx<'a>) -> Vec<Link<'a>> + 'a) -> Self {
        self.links = Some(Box::new(links));
        self
    }

    pub(crate) fn link(self) -> Link<'a> {
        Rc::new(self)
    }
}

impl<'a> Node<'a> for Thing<'a> {
    fn kind(&self) -> &'static str {
        self.kind
    }

    fn id(&self) -> Option<String> {
        self.id.clone()
    }

    fn prop(&self, name: &str, cx: &Cx<'a>) -> Option<Val> {
        let known = self.props.iter().find(|(n, _)| *n == name).map(|(_, v)| v.clone());
        known.or_else(|| self.ask.as_ref()?(name, cx))
    }

    fn links(&self, cx: &Cx<'a>) -> Vec<Link<'a>> {
        self.links.as_ref().map_or_default(|links| links(cx))
    }
}

/// What the nodes of one run share.
pub(crate) struct Cx<'a> {
    pub(crate) doc: &'a Document,
    pub(crate) flavour: Flavour,
    pub(crate) graphics: graphics::Shared<'a>,
    pub(crate) fonts: fonts::Shared<'a>,
    /// The packet of the catalog's metadata, once it was asked for: an error when it cannot be read.
    main_packet: OnceCell<Option<Result<xmp::Packet, ()>>>,
    /// The extension schemas in it.
    main_schemas: OnceCell<xmp::Schemas>,
    /// The object numbers of the associated files met so far: those `/AF` arrays list.
    associated: RefCell<HashSet<u32>>,
    /// The structure elements `/StructParent` numbers stand for, once one is asked for.
    struct_parents: OnceCell<HashMap<i64, Option<Cos<'a>>>>,
    /// How many files the document is embedded in.
    depth: usize,
    /// Bytes that may still be read again: see [`Cx::spend`].
    budget: Rc<Cell<usize>>,
    /// Objects entered so far, for the walk alone.
    visited: Cell<usize>,
}

impl<'a> Cx<'a> {
    fn new(
        doc: &'a Document,
        flavour: Flavour,
        kept: &'a graphics::Kept,
        depth: usize,
        budget: Rc<Cell<usize>>,
    ) -> Self {
        Self {
            doc,
            flavour,
            graphics: graphics::Shared::new(kept),
            fonts: fonts::Shared::default(),
            main_packet: OnceCell::new(),
            main_schemas: OnceCell::new(),
            associated: RefCell::default(),
            struct_parents: OnceCell::new(),
            depth,
            budget,
            visited: Cell::new(0),
        }
    }

    /// Take `bytes` from what the run, its embedded files included, may read more than once; false when there are not
    /// that many left, and then there are none. A file must not make us read it, or files in it, without end.
    fn spend(&self, bytes: usize) -> bool {
        let left = self.budget.get().checked_sub(bytes);
        self.budget.set(left.unwrap_or(0));
        left.is_some()
    }

    /// The document's trailer.
    pub(crate) fn trailer(&self) -> &'a crate::document::Dict {
        self.doc.trailer()
    }

    /// The document catalog.
    pub(crate) fn catalog(&self) -> Option<Cos<'a>> {
        Cos::entry(self.doc, self.trailer(), "Root").filter(Cos::is_dict)
    }
}

/// The type `kind` extends, for the types whose rules an object of another type also answers to.
fn parent(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "CosTrailer" | "CosInfo" | "CosStream" | "CosFileSpecification" => "CosDict",
        "CosBBox" => "CosArray",
        "CosUnicodeName" | "CosBM" | "CosFilter" | "CosIIFilter" | "CosRenderingIntent" => "CosName",
        "CosLang" | "CosTextString" | "CosActualText" => "CosString",
        "MainXMPPackage" => "XMPPackage",
        "ExtensionSchemaDefinition"
        | "ExtensionSchemaProperty"
        | "ExtensionSchemaValueType"
        | "ExtensionSchemaField" => "ExtensionSchemaObject",
        "ICCInputProfile" | "ICCOutputProfile" => "ICCProfile",
        "PDICCBasedCMYK" => "PDICCBased",
        "PDTrueTypeFont" | "PDType1Font" | "PDType3Font" => "PDSimpleFont",
        "PDSimpleFont" | "PDCIDFont" | "PDType0Font" => "PDFont",
        "PDReferencedCMap" => "PDCMap",
        "PDSMaskImage" | "PDMaskImage" | "PDInlineImage" => "PDXImage",
        "PDXImage" | "PDXForm" => "PDXObject",
        "CIDGlyph" => "Glyph",
        "PDWidgetAnnot" => "PDAnnot",
        "PDNamedAction" => "PDAction",
        "PDSignatureField" => "PDFormField",
        _ => return None,
    })
}

struct Rule {
    /// The clause and test number: `6.1.2-1`.
    id: (String, String),
    object: String,
    deferred: bool,
    description: String,
    test: Expr,
    message: String,
    arguments: Vec<Option<Expr>>,
}

struct Variable {
    name: String,
    object: String,
    value: Option<Expr>,
}

struct Profile {
    rules: Vec<Rule>,
    variables: Vec<Variable>,
}

/// Read a profile. The profiles are part of the program, so what cannot be read is a rule that is never evaluated,
/// which fails every file; the tests read them all.
fn profile(text: &str) -> Profile {
    let xml = roxmltree::Document::parse(text).ok();
    let nodes = |tag: &'static str| {
        xml.iter()
            .flat_map(roxmltree::Document::descendants)
            .filter(move |n| n.has_tag_name(("http://www.verapdf.org/ValidationProfile", tag)))
    };
    let text = |node: roxmltree::Node<'_, '_>, tag: &str| {
        let found = node.descendants().find(|n| n.tag_name().name() == tag);
        found.and_then(|n| n.text()).unwrap_or_default().trim().to_owned()
    };
    let attribute = |node: roxmltree::Node<'_, '_>, name: &str| node.attribute(name).unwrap_or_default().to_owned();
    let rules = nodes("rule").map(|rule| {
        let id = rule.children().find(|n| n.tag_name().name() == "id");
        let id = |name| id.map_or_default(|id| attribute(id, name));
        Rule {
            id: (id("clause"), id("testNumber")),
            object: attribute(rule, "object"),
            deferred: attribute(rule, "deferred") == "true",
            description: text(rule, "description"),
            test: Expr::parse(&text(rule, "test")).unwrap_or(Expr::Name("its test".to_owned())),
            message: text(rule, "message"),
            arguments: rule
                .descendants()
                .filter(|n| n.tag_name().name() == "argument")
                .map(|n| Expr::parse(n.text().unwrap_or_default()))
                .collect(),
        }
    });
    let variables = nodes("variable").map(|variable| Variable {
        name: attribute(variable, "name"),
        object: attribute(variable, "object"),
        value: Expr::parse(&text(variable, "value")),
    });
    Profile {
        rules: rules.collect(),
        variables: variables.collect(),
    }
}

/// How one rule failed: the first object's message, and on how many objects.
struct Failure {
    message: String,
    count: usize,
}

/// What a run came to: the failed rules and the ones that could not be evaluated, by the rule's place in the profile.
#[derive(Default)]
struct Outcome {
    failed: BTreeMap<usize, Failure>,
    missing: BTreeMap<usize, String>,
}

struct Run<'p> {
    profile: &'p Profile,
    /// The rules and variables of each object type, by their place in the profile.
    rules: HashMap<&'p str, Vec<(usize, &'p Rule)>>,
    values: HashMap<&'p str, Val>,
    outcome: Outcome,
}

impl<'p> Run<'p> {
    fn new(profile: &'p Profile) -> Self {
        let mut rules: HashMap<&str, Vec<(usize, &Rule)>> = HashMap::new();
        for (i, rule) in profile.rules.iter().enumerate() {
            rules.entry(&rule.object).or_default().push((i, rule));
        }
        Self {
            profile,
            rules,
            // Every profile starts every variable at null.
            values: profile.variables.iter().map(|v| (v.name.as_str(), Val::Null)).collect(),
            outcome: Outcome::default(),
        }
    }

    fn check<'a>(&mut self, place: usize, rule: &Rule, node: &dyn Node<'a>, cx: &Cx<'a>) {
        let names = |name: &str| self.values.get(name).cloned().or_else(|| node.prop(name, cx));
        match rule.test.eval(&names) {
            Ok(value) if value.equals(&true.into()) => {}
            Ok(_) => {
                let failure = self.outcome.failed.entry(place).or_insert_with(|| Failure {
                    message: message(rule, &names),
                    count: 0,
                });
                failure.count += 1;
            }
            Err(name) => {
                self.outcome.missing.entry(place).or_insert(name);
            }
        }
    }

    fn walk<'a>(mut self, root: Link<'a>, cx: &Cx<'a>) -> Outcome {
        let mut met: HashSet<String> = root.id().into_iter().collect();
        let mut stack = vec![root];
        let mut deferred: Vec<(usize, &Rule, Link<'a>)> = Vec::new();
        while let Some(node) = stack.pop() {
            cx.visited.set(cx.visited.get() + 1);
            let kinds = std::iter::successors(Some(node.kind()), |kind| parent(kind));
            for kind in kinds.clone() {
                for (place, rule) in self.rules.get(kind).cloned().unwrap_or_default() {
                    if rule.deferred {
                        deferred.push((place, rule, node.clone()));
                    } else {
                        self.check(place, rule, &*node, cx);
                    }
                }
            }
            for variable in &self.profile.variables {
                if kinds.clone().any(|kind| kind == variable.object) {
                    let names = |name: &str| self.values.get(name).cloned().or_else(|| node.prop(name, cx));
                    let value = variable.value.as_ref().and_then(|v| v.eval(&names).ok());
                    self.values.insert(&variable.name, value.unwrap_or(Val::Null));
                }
            }
            for link in node.links(cx).into_iter().rev() {
                if link.id().is_none_or(|id| met.insert(id)) {
                    stack.push(link);
                }
            }
        }
        for (place, rule, node) in deferred {
            self.check(place, rule, &*node, cx);
        }
        self.outcome
    }
}

/// The rule's message with its arguments filled in, the last first, so `%1` does not eat the start of `%10`.
fn message(rule: &Rule, names: &expr::Names<'_>) -> String {
    let mut text = rule.message.clone();
    for (i, argument) in rule.arguments.iter().enumerate().rev() {
        let value = argument.as_ref().and_then(|a| a.eval(names).ok()).unwrap_or(Val::Null);
        text = text.replace(&format!("%{}", i + 1), &value.shown());
    }
    text
}

/// Every way `bytes` fails PDF/A `flavour`, one finding a rule.
#[must_use]
pub fn verify(bytes: &[u8], flavour: Flavour, limits: &Limits) -> Vec<Finding> {
    let limits = Limits {
        lenient: true,
        ..*limits
    };
    match Document::open_all(bytes, &limits) {
        Ok(doc) => survey(&doc, flavour).findings,
        Err(refused) => vec![error(flavour, &format!("cannot be judged: {}", refused.message))],
    }
}

/// What a run over a document found, for `repair`, which mends it.
#[derive(Default)]
pub(crate) struct Survey {
    pub(crate) findings: Vec<Finding>,
    /// The rules that failed, as `6.2.8-3`.
    pub(crate) rules: HashSet<String>,
    /// The contents that use resources they do not have themselves.
    pub(crate) borrowed: Vec<Borrowed>,
}

/// The resources a content uses that only its page has.
pub(crate) struct Borrowed {
    /// The page, form, pattern or font whose content it is.
    pub(crate) owner: u32,
    /// Each one's category, name and value.
    pub(crate) entries: Vec<(Vec<u8>, Vec<u8>, Object)>,
}

/// Judge `doc`, and say where what it breaks is.
pub(crate) fn survey(doc: &Document, flavour: Flavour) -> Survey {
    let kept = graphics::Kept::default();
    let cx = Cx::new(doc, flavour, &kept, 0, Rc::new(Cell::new(doc.limits().decoded_bytes)));
    let (findings, rules) = judge(&cx);
    Survey {
        findings,
        rules,
        borrowed: cx.graphics.borrowed(),
    }
}

/// The fonts `doc` shows text in, as the rules see them.
pub(crate) fn fonts_used(doc: &Document, flavour: Flavour) -> Vec<fonts::Used> {
    let kept = graphics::Kept::default();
    let cx = Cx::new(doc, flavour, &kept, 0, Rc::new(Cell::new(doc.limits().decoded_bytes)));
    let _ = judge(&cx);
    cx.fonts.used(&cx)
}

/// Whether `bytes`, embedded in the document of `cx`, is a PDF that is valid in the flavour it claims, one of `allowed`.
/// A file embedded too deep is not looked at, and so not valid.
fn embedded_is_valid(cx: &Cx<'_>, bytes: &[u8], allowed: &[&str]) -> bool {
    let limits = cx.doc.limits();
    let doc = (cx.depth < limits.target_depth).then(|| Document::open_all(bytes, limits));
    doc.and_then(Result::ok).is_some_and(|doc| {
        let claimed = interactive::claimed_flavour(&doc).filter(|name| allowed.contains(&name.as_str()));
        claimed
            .and_then(|name| Flavour::from_name(&name))
            .is_some_and(|flavour| {
                let kept = graphics::Kept::default();
                judge(&Cx::new(&doc, flavour, &kept, cx.depth + 1, cx.budget.clone()))
                    .0
                    .is_empty()
            })
    })
}

/// Whether nothing the packet of `stream` holds, the catalog's when `main`, breaks a rule of `flavour`.
fn packet_is_valid(doc: &Document, flavour: Flavour, stream: Cos<'_>, main: bool) -> bool {
    let kept = graphics::Kept::default();
    let cx = Cx::new(doc, flavour, &kept, 0, Rc::new(Cell::new(doc.limits().decoded_bytes)));
    let profile = profile(flavour.profile);
    let outcome = xmp::package(&cx, stream, main).map(|node| Run::new(&profile).walk(node, &cx));
    outcome.is_none_or(|o| o.failed.is_empty() && o.missing.is_empty())
}

fn error(flavour: Flavour, message: &str) -> Finding {
    Finding::new(PDFA, format!("PDF/A-{} {message}", flavour.name))
}

/// Every way an open document fails the flavour of `cx`, and the rules that failed.
fn judge(cx: &Cx<'_>) -> (Vec<Finding>, HashSet<String>) {
    // veraPDF cannot read a file without pages.
    if cx.doc.pages().is_empty() {
        let none = error(cx.flavour, "cannot be judged: the file has no pages");
        return (vec![none], HashSet::new());
    }
    if cx.flavour.part == 3 {
        interactive::associated_files(cx);
    }
    let profile = profile(cx.flavour.profile);
    let outcome = Run::new(&profile).walk(Rc::new(cos::Root), cx);
    let mut out: Vec<Finding> = Vec::new();
    let id = |rule: &Rule| format!("{}-{}", rule.id.0, rule.id.1);
    let failed = profile.rules.iter().enumerate();
    let failed = failed.filter(|(place, _)| outcome.failed.contains_key(place));
    let rules = failed.map(|(_, rule)| id(rule)).collect();
    for (place, rule) in profile.rules.iter().enumerate() {
        let name = format!("{}: {}", id(rule), rule.description);
        if let Some(failure) = outcome.failed.get(&place) {
            // 6.2.4.3 is "a device colour space needs an output intent"; its message names the symptom, not the fix.
            let hint = if failure.message.to_lowercase().contains("output intent") && rule.id.0 == "6.2.4.3" {
                " (hint: the file has no PDF/A output intent for this colour space; declare one with an ICC profile, \
                 or avoid device colour operators)"
            } else {
                ""
            };
            out.push(error(cx.flavour, &format!("{name} -- {}{hint}", failure.message)));
        } else if let Some(missing) = outcome.missing.get(&place) {
            out.push(error(cx.flavour, &format!("{name} -- not evaluated: {missing}")));
        }
    }
    if cx.doc.damaged() {
        out.push(error(
            cx.flavour,
            "cannot be confirmed: an object of the file cannot be read",
        ));
    }
    (out, rules)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::test_pdf::classic;

    /// The rules a one-page file fails, `page` being the rest of its page and `more` its objects from 4 on.
    fn failed(flavour: &str, page: &str, more: &[&str]) -> Vec<String> {
        let page = format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] {page} >>");
        let mut bodies = vec![
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            &page,
        ];
        bodies.extend(more);
        let objects: Vec<(u32, &[u8])> = (1..).zip(bodies.iter().map(|b| b.as_bytes())).collect();
        let file = classic(&objects, "<< /Size SIZE /Root 1 0 R >>");
        let found = verify(&file, Flavour::from_name(flavour).unwrap(), &Limits::default());
        found.into_iter().map(|f| f.message).collect()
    }

    #[test]
    fn a_file_that_cannot_be_read_is_not_judged() {
        let flavour = Flavour::from_name("2b").unwrap();
        let found = verify(b"no PDF at all", flavour, &Limits::default());
        assert_eq!(found.len(), 1);
        assert!(
            found[0].message.starts_with("PDF/A-2b cannot be judged: "),
            "{}",
            found[0].message
        );
        let found = failed("2b", "", &["<< /Length 1 >>\nstream\nnever ended"]);
        assert_eq!(
            found.last().unwrap(),
            "PDF/A-2b cannot be confirmed: an object of the file cannot be read"
        );
    }

    #[test]
    fn a_rule_that_cannot_be_asked_is_reported() {
        let rule = |clause: u8, test: &str| {
            format!(
                "<rule object=\"PDPage\"><id clause=\"{clause}\" testNumber=\"1\"/><description>D</description>\
                 <test>{test}</test><error><message>M</message><arguments/></error></rule>"
            )
        };
        let rules = [
            rule(1, "gone == 1"),
            rule(2, "? ?"),
            rule(3, "true == true"),
            rule(4, "false"),
        ]
        .concat();
        let profile =
            format!("<profile xmlns=\"http://www.verapdf.org/ValidationProfile\"><rules>{rules}</rules></profile>");
        let page = b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] >>";
        let pages = |kids: &str| {
            let tree = format!("<< /Type /Pages /Kids [{kids}] /Count 1 >>");
            let objects: [(u32, &[u8]); 3] = [
                (1, b"<< /Type /Catalog /Pages 2 0 R >>"),
                (2, tree.as_bytes()),
                (3, page),
            ];
            let flavour = Flavour {
                name: "2b",
                part: 2,
                profile: profile.clone().leak(),
            };
            let found = verify(
                &classic(&objects, "<< /Size SIZE /Root 1 0 R >>"),
                flavour,
                &Limits::default(),
            );
            found.into_iter().map(|f| f.message).collect::<Vec<_>>()
        };
        assert_eq!(
            pages("3 0 R"),
            [
                "PDF/A-2b 1-1: D -- not evaluated: gone",
                "PDF/A-2b 2-1: D -- not evaluated: its test",
                "PDF/A-2b 4-1: D -- M"
            ]
        );
        assert_eq!(pages(""), ["PDF/A-2b cannot be judged: the file has no pages"]);
    }

    /// veraPDF has no verdict on these: it stops with an error of its own.
    #[test]
    fn what_leads_back_to_itself_ends() {
        let used = "<< >>\nstream\n/A cs 0 0 9 9 re f /B cs 0 0 9 9 re f 0 g 0 0 9 9 re f\nendstream";
        let spaces = |spaces: &str| {
            let page = format!("/Contents 4 0 R /Resources << /ColorSpace << {spaces} >> >>");
            failed(
                "2b",
                &page,
                &[
                    used,
                    "[5 0 R]",
                    "[/Pattern 6 0 R]",
                    "<< /FunctionType 3 /Functions [7 0 R] >>",
                ],
            )
        };
        for loops in [
            "/A /B /B /A",
            "/A 5 0 R",
            "/A 6 0 R",
            "/A [/Separation /X /DeviceGray 7 0 R]",
            "/A [/Separation /X /Y 7 0 R] /B [/Separation /X /Z 7 0 R]",
            "/DefaultGray /A /A /DeviceGray",
            "/A [/Indexed /A 1 <0000>]",
            "/DefaultGray [/DeviceN [/X /Y] /DeviceGray 7 0 R << /Colorants << /X [/Separation /X /DeviceGray 7 0 R] \
             /Y [/Separation /Y /DeviceGray 7 0 R] >> >>]",
            "/A [/Separation /X /DeviceGray << /Y [99 0 R] >>] /B [/Separation /X /DeviceGray << /Y [99 0 R] >>]",
        ] {
            assert!(!spaces(loops).is_empty(), "{loops}");
        }
        let page =
            "/Contents 4 0 R /Resources << /XObject << /X 5 0 R >> >> /Group << /S /Transparency /CS /Pattern >>";
        let paint = "<< >>\nstream\n/X Do\nendstream";
        let form = "<< /Subtype /Form /Group << /S /Transparency >> >>\nstream\n0 g 0 0 9 9 re f\nendstream";
        assert_ne!(failed("4", page, &[paint, form]), Vec::<String>::new());
        let names = classic(
            &[
                (1, b"<< /Pages 2 0 R /Names << /EmbeddedFiles 3 0 R >> >>"),
                (2, b"<< /Kids [2 0 R 5 0 R << /Type /Page >>] >>"),
                (3, b"<< /Kids [3 0 R 4 0 R] >>"),
                (4, b"<< /Kids [3 0 R] >>"),
                (5, b"5"),
            ],
            "<< /Size SIZE /Root 1 0 R >>",
        );
        let found = verify(&names, Flavour::from_name("2b").unwrap(), &Limits::default());
        assert_ne!(found, []);
    }

    /// A rule on a property the model does not have has to be reported as not evaluated, not to pass or fail; and no rule
    /// of a profile is on one.
    #[test]
    fn no_object_answers_for_a_property_it_does_not_have() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/fixtures/pdfa");
        let mut kinds = HashSet::new();
        for file in std::fs::read_dir(folder).unwrap() {
            let path = file.unwrap().path();
            if path.extension().is_none_or(|e| e != "pdf") {
                continue;
            }
            let limits = Limits {
                lenient: true,
                ..Limits::default()
            };
            let bytes = std::fs::read(&path).unwrap();
            for flavour in ["2b", "4"] {
                let found = verify(&bytes, Flavour::from_name(flavour).unwrap(), &limits);
                assert!(found.iter().all(|f| !f.message.contains("not evaluated")), "{found:?}");
            }
            let doc = Document::open_all(&bytes, &limits).unwrap();
            let kept = graphics::Kept::default();
            let flavour = Flavour::from_name("2a").unwrap();
            let cx = Cx::new(&doc, flavour, &kept, 0, Rc::new(Cell::new(limits.decoded_bytes)));
            let mut met = HashSet::new();
            let mut stack: Vec<Link<'_>> = vec![Rc::new(cos::Root)];
            while let Some(node) = stack.pop() {
                kinds.insert(node.kind());
                assert_eq!(node.prop("no such property", &cx), None, "{}", node.kind());
                stack.extend(
                    node.links(&cx)
                        .into_iter()
                        .filter(|l| l.id().is_none_or(|id| met.insert(id))),
                );
            }
        }
        assert!(kinds.len() > 40, "{kinds:?}");
    }
}
