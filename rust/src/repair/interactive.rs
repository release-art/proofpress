//! What a reader can click, fill in, switch or take out: annotations, forms, signatures, actions, layers and attached
//! files.

use std::collections::{BTreeSet, HashSet};

use super::draft::{Draft, Spot, name, reference};
use crate::document::{Dict, Form, Object, Value};

/// `drawn` learns the rules that colours drawn here would break without an output intent.
pub(crate) fn mend(draft: &mut Draft, flavour: u8, drawn: &mut HashSet<String>) {
    let catalog = draft.catalog();
    form(draft, &catalog);
    for page in draft.pages() {
        annotations(draft, &page, drawn);
        if draft.remove(&page, b"AA") {
            draft.note("6.5.2", "a page's additional actions are removed");
        }
    }
    if draft.remove(&catalog, b"AA") {
        draft.note("6.5.2", "the document's additional actions are removed");
    }
    if let Some(names) = draft.get(&catalog, b"Names")
        && draft.remove(&names, b"JavaScript")
    {
        draft.note("6.5.1", "the document's scripts are removed");
    }
    for holder in draft.dicts() {
        for key in [b"A".as_slice(), b"OpenAction"] {
            action(draft, &holder, key);
        }
        if let Some(more) = draft.get(&holder, b"AA").filter(|a| draft.dict(a).is_some()) {
            for key in draft.keys(&more) {
                action(draft, &more, &key);
            }
        }
    }
    layers(draft, &catalog);
    files(draft, &catalog, flavour);
}

// ---- Actions ----

const ACTIONS: [&[u8]; 7] = [b"GoTo", b"GoToR", b"GoToE", b"Thread", b"URI", b"Named", b"SubmitForm"];

/// Whether PDF/A allows the action at `spot`, whatever comes after it.
fn is_allowed(draft: &Draft, spot: &Spot) -> bool {
    let kind = draft.name(spot, b"S").unwrap_or_default();
    ACTIONS.contains(&kind)
        && (kind != b"Named"
            || matches!(
                draft.name(spot, b"N"),
                Some(b"NextPage" | b"PrevPage" | b"FirstPage" | b"LastPage")
            ))
}

/// Take out of the chain of actions under `key` those PDF/A forbids.
fn action(draft: &mut Draft, holder: &Spot, key: &[u8]) {
    let mut holder = holder.clone();
    let mut key = key.to_vec();
    let mut met = BTreeSet::new();
    while let Some(first) = draft.get(&holder, &key) {
        // An attribute of a structure element, or a destination, stands under the same keys.
        let is_action = draft.has(&first, b"S") || draft.name(&first, b"Type") == Some(b"Action");
        if !is_action || !met.insert(first.clone()) {
            return;
        }
        if is_allowed(draft, &first) {
            let next = draft.get(&first, b"Next");
            if let Some(list) = next.filter(|n| draft.at(n).is_some_and(|n| n.array().is_some())) {
                let before = draft.items(&list).len();
                draft.retain(&list, &mut |draft, action| is_allowed(draft, action));
                for _ in draft.items(&list).len()..before {
                    draft.note("6.5.1", "an action PDF/A forbids is removed");
                }
                return;
            }
            (holder, key) = (first, b"Next".to_vec());
            continue;
        }
        let kind = String::from_utf8_lossy(draft.name(&first, b"S").unwrap_or(b"none")).into_owned();
        draft.note(
            "6.5.1",
            format!("an action of type {kind}, which PDF/A forbids, is removed"),
        );
        // What came after it comes in its place, unless that is several.
        let next = draft.dict(&first).and_then(|d| d.get(b"Next")).cloned();
        let one = draft.get(&first, b"Next").is_some_and(|n| draft.dict(&n).is_some());
        match next.filter(|_| one) {
            Some(next) => draft.set(&holder, &key, next.value),
            None => {
                draft.remove(&holder, &key);
            }
        }
    }
}

// ---- Forms ----

/// How many parents a field can inherit from: enough for any form, and an end to a loop.
const ANCESTORS: usize = 100;

/// What a field has for `key`, its own or its nearest ancestor's.
fn inherited(draft: &Draft, field: &Spot, key: &[u8]) -> Option<Spot> {
    let chain = std::iter::successors(Some(field.clone()), |f| draft.get(f, b"Parent"));
    chain.take(ANCESTORS).find_map(|f| draft.get(&f, key))
}

fn field_type(draft: &Draft, field: &Spot) -> Vec<u8> {
    let kind = inherited(draft, field, b"FT");
    kind.and_then(|k| draft.at(&k))
        .and_then(Object::name)
        .unwrap_or_default()
        .to_vec()
}

fn form(draft: &mut Draft, catalog: &Spot) {
    let form = draft.get(catalog, b"AcroForm").filter(|f| draft.dict(f).is_some());
    let has_xfa = form.as_ref().is_some_and(|f| draft.has(f, b"XFA"));
    let rendering = draft.get(catalog, b"NeedsRendering").is_some_and(|r| draft.is_true(&r));
    if has_xfa && rendering {
        draft.refuse("the document is an XFA form, whose pages only Adobe's programs make; print it to a PDF first");
    }
    if draft.remove(catalog, b"NeedsRendering") {
        draft.note("6.4.2", "the catalog's /NeedsRendering is removed");
    }
    signatures(draft, catalog, form.as_ref());
    let Some(form) = form else { return };
    if draft.remove(&form, b"XFA") {
        draft.note("6.4.2", "the form's XFA copy is removed; its fields stay");
    }
    if draft.remove(&form, b"NeedAppearances") {
        draft.note("6.4.1", "readers are no longer asked to draw the form's fields anew");
    }
    let mut fields = draft.get(&form, b"Fields").map_or_default(|f| draft.items(&f));
    let mut met: BTreeSet<Spot> = fields.iter().cloned().collect();
    while let Some(field) = fields.pop() {
        if draft.remove(&field, b"AA") {
            draft.note(
                "6.4.1",
                "a form field's additional actions, such as checks and sums, are removed",
            );
        }
        let kids = draft.get(&field, b"Kids").map_or_default(|k| draft.items(&k));
        fields.extend(kids.into_iter().filter(|kid| met.insert(kid.clone())));
    }
}

/// A signature signs the bytes of the file it is in, which a new file does not have.
fn signatures(draft: &mut Draft, catalog: &Spot, form: Option<&Spot>) {
    for key in [b"Perms".as_slice(), b"DSS"] {
        if draft.remove(catalog, key) {
            draft.note("6.4.3", "what the file says of its signatures is removed with them");
        }
    }
    for field in draft.dicts() {
        if draft.has(&field, b"V") && field_type(draft, &field) == b"Sig" {
            draft.remove(&field, b"V");
            draft.remove(&field, b"Lock");
            draft.note(
                "6.4.3",
                "a digital signature, which holds only for the file it was made on, is removed; what it looks like stays",
            );
        }
    }
    if let Some(form) = form {
        draft.remove(form, b"SigFlags");
    }
}

// ---- Annotations ----

const ANNOTATIONS: [&[u8]; 20] = [
    b"Text",
    b"Link",
    b"FreeText",
    b"Line",
    b"Square",
    b"Circle",
    b"Polygon",
    b"PolyLine",
    b"Highlight",
    b"Underline",
    b"Squiggly",
    b"StrikeOut",
    b"Stamp",
    b"Caret",
    b"Ink",
    b"Popup",
    b"FileAttachment",
    b"Widget",
    b"PrinterMark",
    b"TrapNet",
];

fn annotations(draft: &mut Draft, page: &Spot, drawn: &mut HashSet<String>) {
    let Some(list) = draft.get(page, b"Annots") else {
        return;
    };
    draft.retain(&list, &mut |draft, annotation| {
        let kind = String::from_utf8_lossy(draft.name(annotation, b"Subtype").unwrap_or_default()).into_owned();
        // Invisible is for kinds a reader does not know.
        let hidden = draft.integer(annotation, b"F").unwrap_or(0) & (2 | 32) != 0;
        if hidden && kind != "Popup" {
            draft.note(
                "6.3.2",
                format!("a hidden {kind} annotation, which PDF/A would have shown, is taken off its page"),
            );
            return false;
        }
        if ANNOTATIONS.contains(&kind.as_bytes()) || draft.dict(annotation).is_none() {
            return true;
        }
        if normal(draft, annotation).is_none() {
            draft.note(
                "6.3.1",
                format!("an annotation of type {kind}, which PDF/A forbids and nothing shows, is removed"),
            );
            return false;
        }
        draft.note(
            "6.3.1",
            format!("an annotation of type {kind}, which PDF/A forbids, keeps only its picture, as a Stamp"),
        );
        draft.set(annotation, b"Subtype", name(b"Stamp"));
        let kept: [&[u8]; 12] = [
            b"Type",
            b"Subtype",
            b"Rect",
            b"Contents",
            b"P",
            b"NM",
            b"M",
            b"F",
            b"AP",
            b"AS",
            b"StructParent",
            b"OC",
        ];
        for key in draft
            .keys(annotation)
            .iter()
            .filter(|key| !kept.contains(&key.as_slice()))
        {
            draft.remove(annotation, key);
        }
        true
    });
    let mut links = Vec::new();
    for annotation in draft.items(&list) {
        flags(draft, &annotation);
        if draft.name(&annotation, b"Subtype") == Some(b"Widget") {
            links.extend(widget_action(draft, &annotation));
        }
        appearance(draft, &annotation, drawn);
    }
    draft.append(&list, links.into_iter().map(reference));
}

/// Printed, and neither hidden nor waiting to be.
fn flags(draft: &mut Draft, annotation: &Spot) {
    const PRINT: i64 = 4;
    const FORBIDDEN: i64 = 1 | 2 | 32 | 256;
    if draft.name(annotation, b"Subtype") == Some(b"Popup") {
        if draft
            .integer(annotation, b"F")
            .is_some_and(|f| f & FORBIDDEN != 0 || f & PRINT == 0)
        {
            draft.remove(annotation, b"F");
            draft.note("6.3.2", "a pop-up's flags are removed");
        }
        return;
    }
    let flags = draft.integer(annotation, b"F");
    let better = (flags.unwrap_or(0) | PRINT) & !FORBIDDEN;
    if flags != Some(better) {
        draft.set(annotation, b"F", Value::Integer(better));
        draft.note("6.3.2", "an annotation is set to print with its page");
    }
}

/// Take a widget's actions off it; a link in the same place does what PDF/A allows of them.
fn widget_action(draft: &mut Draft, widget: &Spot) -> Option<u32> {
    if draft.remove(widget, b"AA") {
        draft.note(
            "6.4.1",
            "a form field's additional actions, such as checks and sums, are removed",
        );
    }
    action(draft, widget, b"A");
    let own = |key: &[u8]| draft.dict(widget).and_then(|d| d.get(key)).cloned();
    let (link, rect) = (own(b"A")?, own(b"Rect"));
    draft.remove(widget, b"A");
    draft.note("6.4.1", "a button's action is given to a link over it");
    let border = Value::Array(vec![Value::Integer(0).into(); 3]);
    let entries = [
        (b"Type".to_vec(), name(b"Annot").into()),
        (b"Subtype".to_vec(), name(b"Link").into()),
        (b"Rect".to_vec(), rect?),
        (b"F".to_vec(), Value::Integer(4).into()),
        (b"Border".to_vec(), border.into()),
        (b"A".to_vec(), link),
    ];
    Some(draft.add(Value::Dict(Dict::from_entries(entries.into()))))
}

/// The stream an annotation is drawn with as it is.
pub(crate) fn normal(draft: &Draft, annotation: &Spot) -> Option<Spot> {
    let drawn = draft.get(annotation, b"AP").and_then(|all| draft.get(&all, b"N"))?;
    if draft.is_stream(&drawn) {
        return Some(drawn);
    }
    let state = draft.name(annotation, b"AS").and_then(|state| draft.get(&drawn, state));
    state.filter(|s| draft.is_stream(s))
}

/// See that an annotation has one normal appearance, of the form its kind asks for.
fn appearance(draft: &mut Draft, annotation: &Spot, drawn: &mut HashSet<String>) {
    let kind = draft.name(annotation, b"Subtype").unwrap_or_default().to_vec();
    let button = kind == b"Widget" && field_type(draft, annotation) == b"Btn";
    let there = draft.get(annotation, b"AP").filter(|a| draft.dict(a).is_some());
    if let Some(all) = &there {
        for key in draft.keys(all).iter().filter(|key| key.as_slice() != b"N") {
            draft.remove(all, key);
            draft.note(
                "6.3.3",
                "how an annotation looks while it is pointed at or pressed is removed",
            );
        }
    }
    let rect = draft.get(annotation, b"Rect").map_or_default(|r| draft.numbers(&r));
    let (width, height) = match rect.as_slice() {
        [x0, y0, x1, y1] => ((x1 - x0).abs(), (y1 - y0).abs()),
        _ => (0.0, 0.0),
    };
    let states = there.and_then(|a| draft.get(&a, b"N"));
    let any = states
        .as_ref()
        .is_some_and(|n| draft.is_stream(n) || draft.values(n).iter().any(|state| draft.is_stream(state)));
    let optional = matches!(kind.as_slice(), b"Popup" | b"Link") || (width == 0.0 && height == 0.0);
    if !any && optional {
        if draft.remove(annotation, b"AP") {
            draft.note("6.3.3", "an appearance that shows nothing is removed");
        }
        return;
    }
    let one = states.as_ref().is_some_and(|n| draft.is_stream(n));
    let stream = if any && one != button {
        return;
    } else if any {
        // A button has to have states, and nothing else may.
        let there = normal(draft, annotation).map(|stream| stream.num);
        there.unwrap_or_else(|| blank(draft, width, height, &[], None))
    } else {
        match drawing(draft, annotation, &kind, (width, height), drawn) {
            Ok((content, opacity)) => blank(draft, width, height, &content, opacity),
            Err(why) => {
                draft.refuse(why);
                return;
            }
        }
    };
    let shown = if button {
        let state = b"Off";
        draft.set(annotation, b"AS", name(state));
        Value::Dict(Dict::from_entries(vec![(state.to_vec(), reference(stream).into())]))
    } else {
        reference(stream)
    };
    let all = Dict::from_entries(vec![(b"N".to_vec(), shown.into())]);
    draft.set(annotation, b"AP", Value::Dict(all));
    draft.note(
        "6.3.3",
        if any {
            "an annotation's appearance is put in the form its kind asks for"
        } else {
            "an annotation without an appearance gets one, as readers draw it"
        },
    );
}

/// A form of an annotation's size that shows `content`.
fn blank(draft: &mut Draft, width: f64, height: f64, content: &[u8], opacity: Option<f64>) -> u32 {
    let mut resources = Dict::default();
    if let Some(opacity) = opacity {
        let state = [b"ca", b"CA"].map(|key| (key.to_vec(), Value::Real(opacity).into()));
        let states = vec![(b"O".to_vec(), Value::Dict(Dict::from_entries(state.into())).into())];
        resources.set(b"ExtGState", Value::Dict(Dict::from_entries(states)).into());
    }
    let sides = [0.0, 0.0, width, height].map(|n| Value::Real(n).into());
    let entries = vec![
        (b"Type".as_slice(), name(b"XObject")),
        (b"Subtype", name(b"Form")),
        (b"BBox", Value::Array(sides.into())),
        (b"Resources", Value::Dict(resources)),
    ];
    draft.add_stream(entries, content)
}

/// What a reader draws for an annotation that has no appearance, and how opaque; or why that is not known.
fn drawing(
    draft: &Draft,
    annotation: &Spot,
    kind: &[u8],
    (width, height): (f64, f64),
    drawn: &mut HashSet<String>,
) -> Result<(Vec<u8>, Option<f64>), String> {
    const FILL: [&str; 3] = ["g", "rg", "k"];
    const STROKE: [&str; 3] = ["G", "RG", "K"];
    let shown = String::from_utf8_lossy(kind);
    let line = draft.get(annotation, b"BS").and_then(|b| draft.get(&b, b"W"));
    let line = line.or_else(|| draft.items(&draft.get(annotation, b"Border")?).get(2).cloned());
    let line = line.and_then(|w| draft.at(&w).and_then(Object::number)).unwrap_or(1.0);
    let mut colour = |holder: &Spot, key: &[u8], operators: [&str; 3]| -> Option<String> {
        let parts = draft.get(holder, key).map_or_default(|c| draft.numbers(&c));
        let (operator, rule) = match parts.len() {
            1 => (operators[0], "6.2.4.3-4"),
            3 => (operators[1], "6.2.4.3-2"),
            4 => (operators[2], "6.2.4.3-3"),
            _ => return None,
        };
        drawn.insert(rule.to_owned());
        let parts: Vec<String> = parts.iter().map(ToString::to_string).collect();
        Some(format!("{} {operator} ", parts.join(" ")))
    };
    let (fill, stroke, opacity) = match kind {
        b"Widget" => {
            let field = field_type(draft, annotation);
            let value = inherited(draft, annotation, b"V");
            let says = value.and_then(|v| draft.at(&v)).is_some_and(|v| match &v.value {
                Value::String(text, _) => text.iter().any(|b| !matches!(b, 0 | b' ' | 0xFE | 0xFF)),
                Value::Name(state) => state != b"Off",
                Value::Array(chosen) => !chosen.is_empty(),
                _ => false,
            });
            let looks = draft.get(annotation, b"MK");
            let pushed = inherited(draft, annotation, b"Ff").and_then(|f| draft.at(&f).and_then(Object::integer));
            let pushed = pushed.is_some_and(|f| f & (1 << 16) != 0);
            let caption = field == b"Btn" && pushed && looks.as_ref().is_some_and(|m| draft.has(m, b"CA"));
            if (says && field != b"Sig") || caption {
                return Err(
                    "a form field has a text and no appearance; open the file in a PDF editor and save it, \
                            which draws the field"
                        .to_owned(),
                );
            }
            let fill = looks.as_ref().and_then(|m| colour(m, b"BG", FILL));
            (fill, looks.as_ref().and_then(|m| colour(m, b"BC", STROKE)), None)
        }
        b"Square" | b"Circle" => {
            let opacity = draft
                .get(annotation, b"CA")
                .and_then(|c| draft.at(&c).and_then(Object::number));
            (
                colour(annotation, b"IC", FILL),
                colour(annotation, b"C", STROKE),
                opacity.filter(|o| *o < 1.0),
            )
        }
        _ => {
            return Err(format!(
                "an annotation of type {shown} has no appearance, so what it looks like is not known"
            ));
        }
    };
    let stroke = stroke.filter(|_| line > 0.0);
    let painted = match (&fill, &stroke) {
        (None, None) => return Ok((Vec::new(), None)),
        (Some(_), None) => "f",
        (None, Some(_)) => "S",
        (Some(_), Some(_)) => "B",
    };
    let inset = if stroke.is_some() { line / 2.0 } else { 0.0 };
    let gaps = draft.get(annotation, b"RD").map_or_default(|r| draft.numbers(&r));
    let [left, bottom, right, top] = <[f64; 4]>::try_from(gaps).unwrap_or_default();
    let (x0, y0) = (left + inset, bottom + inset);
    let (x1, y1) = (width - right - inset, height - top - inset);
    let path = if kind == b"Circle" {
        // A quarter of a circle as one curve.
        const ROUND: f64 = 0.552_284_75;
        let (cx, cy, rx, ry) = (
            f64::midpoint(x0, x1),
            f64::midpoint(y0, y1),
            (x1 - x0) / 2.0,
            (y1 - y0) / 2.0,
        );
        let (kx, ky) = (rx * ROUND, ry * ROUND);
        format!(
            "{x1} {cy} m {x1} {} {} {y1} {cx} {y1} c {} {y1} {x0} {} {x0} {cy} c {x0} {} {} {y0} {cx} {y0} c \
             {} {y0} {x1} {} {x1} {cy} c h",
            cy + ky,
            cx + kx,
            cx - kx,
            cy + ky,
            cy - ky,
            cx - kx,
            cx + kx,
            cy - ky
        )
    } else {
        format!("{x0} {y0} {} {} re", x1 - x0, y1 - y0)
    };
    let state = if opacity.is_some() { "/O gs " } else { "" };
    let (fill, stroke) = (fill.unwrap_or_default(), stroke.unwrap_or_default());
    Ok((
        format!("{state}{fill}{stroke}{line} w {path} {painted}").into_bytes(),
        opacity,
    ))
}

// ---- Layers ----

fn layers(draft: &mut Draft, catalog: &Spot) {
    let Some(properties) = draft.get(catalog, b"OCProperties").filter(|p| draft.dict(p).is_some()) else {
        return;
    };
    let text = |draft: &Draft, of: &Spot| match draft.get(of, b"Name").and_then(|n| draft.at(&n)).map(|n| &n.value) {
        Some(Value::String(text, _)) => text.clone(),
        _ => Vec::new(),
    };
    let groups = draft.get(&properties, b"OCGs").map_or_default(|g| draft.items(&g));
    let mut names: BTreeSet<Vec<u8>> = BTreeSet::new();
    let configs = draft.get(&properties, b"Configs").map_or_default(|c| draft.items(&c));
    let configs = draft.get(&properties, b"D").into_iter().chain(configs);
    for config in configs.filter(|c| draft.dict(c).is_some()).collect::<Vec<_>>() {
        let mut own = text(draft, &config);
        if own.is_empty() || names.contains(&own) {
            let spare = (1..).map(|n| {
                if n == 1 {
                    b"Default".to_vec()
                } else {
                    format!("Layers {n}").into_bytes()
                }
            });
            own = spare.into_iter().find(|n| !names.contains(n)).unwrap_or_default();
            draft.set(&config, b"Name", Value::String(own.clone(), Form::Literal));
            draft.note("6.9", "a layer configuration gets a name of its own");
        }
        names.insert(own);
        if draft.remove(&config, b"AS") {
            draft.note("6.9", "layers are no longer switched by viewing, printing or exporting");
        }
        let Some(order) = draft
            .get(&config, b"Order")
            .filter(|o| draft.at(o).is_some_and(|o| o.array().is_some()))
        else {
            continue;
        };
        let mut listed = BTreeSet::new();
        let mut stack = vec![order.clone()];
        let mut met = BTreeSet::new();
        while let Some(list) = stack.pop().filter(|l| met.insert(l.clone())) {
            for item in draft.items(&list) {
                match draft.at(&item).map(|o| &o.value) {
                    Some(Value::Array(_)) => stack.push(item),
                    Some(Value::Dict(_)) => {
                        listed.insert(item);
                    }
                    _ => {}
                }
            }
        }
        let missing = groups.iter().filter(|g| g.is_object() && !listed.contains(g));
        let missing: Vec<Value> = missing.map(|g| reference(g.num)).collect();
        if !missing.is_empty() {
            draft.append(&order, missing);
            draft.note("6.9", "layers missing from the list readers show are added to it");
        }
    }
}

// ---- Attached files ----

fn files(draft: &mut Draft, catalog: &Spot, flavour: u8) {
    for spec in draft.dicts() {
        let Some(streams) = draft.get(&spec, b"EF").filter(|f| draft.dict(f).is_some()) else {
            // A link's: the file is not in this one, and what says so by its type is taken for one that is.
            if flavour == 3 && draft.name(&spec, b"Type") == Some(b"Filespec") {
                draft.remove(&spec, b"Type");
                draft.note(
                    "6.8",
                    "a link to another file no longer has the type of an attached one",
                );
            }
            continue;
        };
        for (key, other) in [(b"UF".as_slice(), b"F".as_slice()), (b"F", b"UF")] {
            if !draft.has(&spec, key) {
                let given = draft.dict(&spec).and_then(|d| d.get(other)).cloned();
                let given = given.map_or(Value::String(b"attachment".to_vec(), Form::Literal), |g| g.value);
                draft.set(&spec, key, given);
                draft.note("6.8", "an attached file has its name under both keys for it");
            }
        }
        if flavour < 3 {
            continue;
        }
        for stream in draft.values(&streams) {
            let kind = draft.name(&stream, b"Subtype").unwrap_or_default();
            let word = |w: &[u8]| !w.is_empty() && w.iter().all(|b| b.is_ascii_alphanumeric() || b"-_+.".contains(b));
            let is_mime = kind.iter().position(|b| *b == b'/').is_some_and(|at| {
                let (kind, rest) = kind.split_at(at);
                word(kind) && word(rest.get(1..).unwrap_or_default())
            });
            if !is_mime {
                draft.set(&stream, b"Subtype", name(b"application/octet-stream"));
                draft.note("6.8", "an attached file of no known type says so");
            }
        }
        if !draft.has(&spec, b"AFRelationship") {
            draft.set(&spec, b"AFRelationship", name(b"Unspecified"));
            draft.note(
                "6.8",
                "an attached file says that its relation to the document is not specified",
            );
        }
        // The catalog lists it, which an object of its own is needed for.
        let num = if spec.is_object() {
            spec.num
        } else {
            let value = draft.at(&spec).map_or(Value::Null, |o| o.value.clone());
            let num = draft.add(value);
            draft.put(&spec, reference(num));
            num
        };
        if draft.get(catalog, b"AF").is_none() {
            draft.set(catalog, b"AF", Value::Array(Vec::new()));
        }
        let list = draft.get(catalog, b"AF").unwrap_or(catalog.key(b"AF"));
        if !draft.items(&list).contains(&Spot::object(num)) {
            draft.append(&list, [reference(num)]);
            draft.note("6.8", "an attached file is associated with the document");
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::repair::testing::{Made, file, made, made_with, options, refused, stream};

    fn form(content: &str) -> Vec<u8> {
        stream("/Type /XObject /Subtype /Form /BBox [0 0 9 9]", content.as_bytes())
    }

    /// A page with this annotation, object 4, and `more` from 5 on.
    fn annotated(annotation: &str, more: &[&[u8]]) -> Vec<u8> {
        let annotation = format!("<< /Type /Annot {annotation} >>");
        file("", "/Annots [4 0 R]", &[&[annotation.as_bytes()], more].concat())
    }

    fn drawn(annotation: &str) -> Made {
        made(&annotated(&format!("/Rect [10 10 30 50] /F 4 {annotation}"), &[]))
    }

    #[test]
    fn actions_pdfa_forbids_are_taken_out_of_their_chain() {
        let opening = |action: &str| {
            made(&file(
                &format!("/OpenAction {action}"),
                "",
                &[b"<< /S /GoTo /D [3 0 R /Fit] /Next 4 0 R >>"],
            ))
        };
        opening("<< /S /Launch /Next << /S /GoTo /D [3 0 R /Fit] >> >>")
            .has(&["/OpenAction <</S /GoTo/D ["])
            .did(&["6.5.1 an action of type Launch, which PDF/A forbids, is removed x1"]);
        opening("<< /S /JavaScript /JS (1) /Next [<< /S /GoTo >>] >>").lacks(&["/OpenAction"]);
        opening("<< /S /URI /URI (a) /Next [<< /S /Hide >> << /S /Named /N /NextPage >> << /S /Named /N /Print >>] >>")
            .has(&["/Next [<</S /Named/N /NextPage>>]"])
            .did(&["an action PDF/A forbids is removed x2"]);
        opening("<< /S /JavaScript /Next 4 0 R >>").has(&["/OpenAction "]);
        opening("<< /Type /Action /URI (a) >>")
            .lacks(&["/OpenAction"])
            .did(&["an action of type none"]);
        made(&file(
            "/Names << /JavaScript << /Names [(a) << /S /JavaScript >>] >> >> /AA << /WC << /S /GoTo >> >>",
            "",
            &[],
        ))
        .lacks(&["/JavaScript", "/AA"])
        .did(&[
            "6.5.1 the document's scripts are removed",
            "6.5.2 the document's additional actions",
        ]);
        made(&file("", "/AA << /O << /S /GoTo >> >>", &[])).did(&["6.5.2 a page's additional actions are removed"]);
        // What another annotation does besides stays, but for the actions PDF/A forbids.
        let link = "/Subtype /Link /F 4 /Rect [0 0 9 9] /AA << /E << /S /Hide >> /X << /S /GoTo /D [3 0 R /Fit] >> >>";
        made(&annotated(link, &[])).did(&["an action of type Hide, which PDF/A forbids, is removed"]);
    }

    #[test]
    fn forms_lose_what_is_worked_out_as_they_are_used() {
        let field =
            "/Subtype /Widget /FT /Tx /F 4 /Rect [0 0 9 9] /AP << /N 5 0 R >> /AA << /K << /S /JavaScript >> >>";
        let page = |catalog: &str| {
            let field = format!("<< {field} >>");
            file(catalog, "/Annots [4 0 R]", &[field.as_bytes(), &form("")])
        };
        made(&page("/AcroForm << /Fields [4 0 R] /XFA (x) /NeedAppearances true >>"))
            .lacks(&["/XFA", "/NeedAppearances", "/AA"])
            .did(&[
                "the form's XFA copy is removed; its fields stay",
                "readers are no longer asked",
                "checks and sums",
            ]);
        made(&page("/NeedsRendering false")).did(&["/NeedsRendering is removed"]);
        assert!(refused(&page("/AcroForm << /XFA (x) >> /NeedsRendering true")).contains("is an XFA form"));
    }

    #[test]
    fn a_signature_leaves_with_what_it_signed() {
        let signed =
            "<< /Type /Annot /Subtype /Widget /F 4 /Rect [0 0 0 0] /V << /Type /Sig >> /Lock << >> /Parent 5 0 R >>";
        let form = "/AcroForm << /Fields [5 0 R] /SigFlags 3 >> /Perms << >> /DSS << >>";
        made(&file(
            form,
            "/Annots [4 0 R]",
            &[signed.as_bytes(), b"<< /FT /Sig /Kids [4 0 R] >>"],
        ))
        .lacks(&["/SigFlags", "/Perms", "/DSS", "/V ", "/Lock"])
        .did(&["a digital signature", "what the file says of its signatures"]);
    }

    #[test]
    fn annotations_nobody_may_see_leave_and_the_others_print() {
        for (flags, left) in [("/F 2", false), ("/F 36", false), ("/F 1", true), ("", true)] {
            let made = made(&annotated(&format!("/Subtype /Link /Rect [0 0 9 9] {flags}"), &[]));
            assert_eq!(made.text.contains("/Subtype /Link"), left, "{flags}");
            assert_eq!(made.text.contains("/F 4"), left, "{flags}");
        }
        made(&annotated(
            "/Subtype /Popup /F 2 /Rect [0 0 9 9] /AP << /N null >>",
            &[],
        ))
        .lacks(&["/F ", "/AP"])
        .did(&[
            "a pop-up's flags are removed",
            "an appearance that shows nothing is removed",
        ]);
        for (flags, gone) in [("/F 0", true), ("/F 28", false)] {
            let popup = made(&annotated(&format!("/Subtype /Popup /Rect [0 0 9 9] {flags}"), &[]));
            assert_eq!(popup.text.contains("/F "), !gone, "{flags}");
        }
        let movie = "/Subtype /Movie /Rect [0 0 9 9] /F 4 /Movie << >>";
        made(&annotated(movie, &[]))
            .lacks(&["/Movie"])
            .did(&["an annotation of type Movie, which PDF/A forbids and nothing shows"]);
        made(&annotated(
            &format!("{movie} /AP << /N << /On 5 0 R >> >> /AS /On"),
            &[&form("")],
        ))
        .lacks(&["/Movie"])
        .has(&["/Subtype /Stamp"])
        .did(&["keeps only its picture, as a Stamp"]);
    }

    #[test]
    fn a_buttons_action_moves_to_a_link() {
        let button =
            "/Subtype /Widget /FT /Btn /F 4 /AP << /N << /Off 5 0 R >> /D 5 0 R >> /AS /Off /A << /S /URI /URI (a) >>";
        made(&annotated(&format!("{button} /Rect [1 2 3 4]"), &[&form("")]))
            .has(&["/Subtype /Link/Rect [1 2 3 4]/F 4/Border [0 0 0]/A <</S /URI"])
            .did(&[
                "a button's action is given to a link over it",
                "while it is pointed at or pressed",
            ]);
        // Without a place there is nothing to press.
        assert!(!made(&annotated(button, &[&form("")])).text.contains("/Link"));
    }

    #[test]
    fn an_appearance_takes_the_form_its_kind_asks_for() {
        const FORM: &str = "an annotation's appearance is put in the form its kind asks for";
        let widget = "/Subtype /Widget /F 4 /Rect [0 0 9 9]";
        made(&annotated(
            &format!("{widget} /FT /Btn /AP << /N 5 0 R >>"),
            &[&form("")],
        ))
        .has(&["/AP <</N <</Off ", "/AS /Off"])
        .did(&[FORM]);
        let states = "/AP << /N << /On 5 0 R >> >>";
        made(&annotated(
            &format!("{widget} /FT /Tx {states} /AS /On"),
            &[&form("0 0 5 5 re f")],
        ))
        .did(&[FORM]);
        made(&annotated(
            &format!("{widget} /FT /Tx {states} /AS /Off"),
            &[&form("0 0 5 5 re f")],
        ))
        .has(&["/BBox [0.0 0.0 9.0 9.0]"])
        .did(&[FORM]);
    }

    #[test]
    fn an_annotation_without_an_appearance_is_drawn_as_readers_do() {
        let content = |made: &Made| {
            let doc = crate::document::Document::open(&made.file, &crate::pipeline::Limits::default()).unwrap();
            let form = doc
                .objects()
                .find(|(_, o, ..)| o.dict().and_then(|d| d.get(b"Subtype")?.name()) == Some(b"Form"));
            String::from_utf8(doc.stream_data(form.unwrap().0).unwrap()).unwrap()
        };
        for (annotation, expected) in [
            ("/Subtype /Square /C [1 0 0]", "1 0 0 RG 1 w 0.5 0.5 19 39 re S"),
            (
                "/Subtype /Square /C [1] /IC [0 0 1] /BS << /W 2 >>",
                "0 0 1 rg 1 G 2 w 1 1 18 38 re B",
            ),
            (
                "/Subtype /Square /C [1] /IC [.5] /Border [0 0 0] /RD [1 2 3 4]",
                "0.5 g 0 w 1 2 16 34 re f",
            ),
            ("/Subtype /Square /C []", ""),
            ("/Subtype /Widget /FT /Tx", ""),
            (
                "/Subtype /Widget /FT /Tx /V () /MK << /BG [0 0 0 1] /BC [1 1 1] >>",
                "0 0 0 1 k 1 1 1 RG 1 w 0.5 0.5 19 39 re B",
            ),
            ("/Subtype /Widget /FT /Ch /V []", ""),
            ("/Subtype /Widget /FT /Tx /V 5", ""),
            ("/Subtype /Widget /FT /Btn /V /Off /Ff 65536", ""),
        ] {
            assert_eq!(content(&drawn(annotation)), expected, "{annotation}");
        }
        let round = drawn("/Subtype /Circle /C [0 0 0 0] /CA .5");
        round.has(&["/ExtGState <</O <</ca 0.5/CA 0.5>>>>"]);
        assert!(content(&round).starts_with("/O gs 0 0 0 0 K 1 w 19.5 20 m 19.5 "));
        for (annotation, why) in [
            (
                "/Subtype /Widget /FT /Tx /V (text)",
                "a form field has a text and no appearance",
            ),
            (
                "/Subtype /Widget /FT /Btn /Ff 65536 /MK << /CA (Go) >>",
                "a form field has a text",
            ),
            ("/Subtype /Ink", "an annotation of type Ink has no appearance"),
        ] {
            let annotation = format!("/Rect [10 10 30 50] /F 4 {annotation}");
            assert!(refused(&annotated(&annotation, &[])).contains(why));
        }
        // One without a size shows nothing.
        made(&annotated("/Subtype /Ink /F 4 /Rect [9 9 9 9]", &[]));
        assert!(refused(&annotated("/Subtype /Ink /F 4 /Rect [9]", &[])).contains("6.3.3-1"));
    }

    #[test]
    fn layers_are_named_and_listed() {
        let group = b"<< /Type /OCG /Name (L) >>";
        let properties = "/OCProperties << /OCGs [4 0 R 5 0 R] /D << /Order [(A) [4 0 R]] /AS [<< >>] >> \
                          /Configs [<< /Name (Default) >> << /Name (Mine) >> << >> 9] >>";
        made(&file(properties, "", &[group, group])).lacks(&["/AS "]).did(&[
            "6.9 a layer configuration gets a name of its own x3",
            "layers missing from the list readers show are added to it",
            "layers are no longer switched",
        ]);
        made(&file(
            "/OCProperties << /OCGs [] /D << /Name (A) /Order 5 >> /Configs [<< /Name (B) /Order [(A)] >>] >>",
            "",
            &[],
        ));
    }

    #[test]
    fn a_link_to_another_file_is_no_attached_file() {
        let link = b"<< /Type /Annot /Subtype /Link /Rect [0 0 9 9] /A << /S /GoToR /D (a) /F 5 0 R >> >>";
        let linked = file(
            "",
            "/Annots [4 0 R]",
            &[link.as_slice(), b"<< /Type /Filespec /F (a.pdf) >>"],
        );
        made_with(&linked, &options("3b"))
            .has(&["<</F <612E706466>>>"])
            .did(&["6.8 a link to another file"]);
        made(&linked).has(&["/Type /Filespec"]);
    }

    #[test]
    fn attached_files_are_described_and_listed_in_part_3() {
        let names = "/Names << /EmbeddedFiles << /Names [(a) << /Type /Filespec /F (a.txt) /EF << /F 4 0 R >> >> (b) 5 0 R] >> >>";
        let attached = stream("/Type /EmbeddedFile /Subtype /text", b"text");
        let typed = stream("/Type /EmbeddedFile /Subtype /text#2Fplain", b"text");
        let nameless = b"<< /Type /Filespec /EF << /F 6 0 R >> /AFRelationship /Source >>";
        let file = file(names, "", &[&attached, nameless, &typed]);
        // One the catalog lists already.
        let listed = String::from_utf8(file.clone())
            .unwrap()
            .replace("/Names <<", "/AF [5 0 R] /Names <<");
        let listed = listed.replace("text#2Fplain", "image#2Fsvg+xml");
        made_with(listed.as_bytes(), &options("3b"))
            .did(&["an attached file is associated with the document x1"])
            .has(&["/image#2Fsvg+xml"]);
        made_with(&file, &options("3b"))
            .has(&[
                "/Subtype /application#2Foctet-stream",
                "/AFRelationship /Unspecified",
                "/AF [",
                "/UF <612E747874>",
            ])
            .did(&[
                "an attached file is associated with the document x2",
                "an attached file of no known type says so x1",
            ]);
        assert!(refused(&file).contains("--flavour 3b"));
    }
}
