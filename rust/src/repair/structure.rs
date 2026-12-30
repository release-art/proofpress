//! The file's own structure: streams, numbers, names, page boxes, resources, and what the catalog and pages may not say.

use std::collections::BTreeSet;

use super::draft::{Draft, Spot, name, reference};
use crate::document::{Dict, Object, Value};
use crate::pdfa::fonts::shown_name;
use crate::pdfa::{Borrowed, Survey};

/// Streams without data elsewhere, in filters PDF/A has.
pub(crate) fn streams(draft: &mut Draft) {
    for num in draft.nums() {
        stream(draft, num);
    }
}

/// A node of the page tree.
struct Node {
    num: u32,
    /// The place of the list it is in.
    parent: Option<usize>,
    /// How many pages it leads to.
    pages: i64,
    /// What a list holds, the last first; `None` for a page.
    kids: Option<Vec<u32>>,
}

/// Have the page tree say what it leads to: each node its kind and parent, and each list its nodes and how many pages they
/// come to. Validators stop at one that is wrong about it.
pub(crate) fn page_tree(draft: &mut Draft) {
    let mut nodes: Vec<Node> = Vec::new();
    let mut lists = BTreeSet::new();
    let catalog = draft.catalog();
    let root = draft.get(&catalog, b"Pages").map(|root| (root, None));
    let mut waiting: Vec<_> = root.into_iter().collect();
    while let Some((mut spot, parent)) = waiting.pop() {
        let Some(dict) = draft.dict(&spot).cloned() else {
            continue;
        };
        if !spot.is_object() {
            spot = Spot::object(draft.add(Value::Dict(dict)));
        }
        let kind = draft.name(&spot, b"Type");
        let kids = draft.get(&spot, b"Kids").filter(|kids| {
            draft.at(kids).is_some_and(|k| k.array().is_some()) && (parent.is_none() || kind != Some(b"Page"))
        });
        // One that is come to again leads in a circle, or to the same pages.
        if kids.is_some() && !lists.insert(spot.num) {
            continue;
        }
        let list = Some(nodes.len());
        nodes.push(Node {
            num: spot.num,
            parent,
            pages: i64::from(kids.is_none() && kind != Some(b"Pages")),
            kids: kids.as_ref().map(|_| Vec::new()),
        });
        let kids = kids.map_or_default(|kids| draft.items(&kids));
        waiting.extend(kids.into_iter().rev().map(|kid| (kid, list)));
    }
    // A list comes before what is in it, so this way what a list holds is known when it is its turn.
    let mut done = BTreeSet::new();
    while let Some(Node {
        num,
        parent,
        pages,
        kids,
    }) = nodes.pop()
    {
        // Nothing keeps a node that leads to no page.
        if pages == 0 {
            if parent.is_none() {
                draft.refuse("the file has no pages");
            }
            continue;
        }
        let above = if let Some(list) = parent.and_then(|at| nodes.get_mut(at)) {
            list.pages += pages;
            list.kids.get_or_insert_default().push(num);
            Some(list.num)
        } else {
            // A page alone needs a list of its own.
            let entry = |key: &[u8], value: Value| (key.to_vec(), value.into());
            let list = [
                entry(b"Type", name(b"Pages")),
                entry(b"Kids", Value::Array(vec![reference(num).into()])),
                entry(b"Count", Value::Integer(1)),
            ];
            let list = kids
                .is_none()
                .then(|| draft.add(Value::Dict(Dict::from_entries(list.into()))));
            draft.set(&catalog, b"Pages", reference(list.unwrap_or(num)));
            list
        };
        // A page can be shown twice.
        if !done.insert(num) {
            continue;
        }
        let spot = Spot::object(num);
        let kind: &[u8] = if kids.is_some() { b"Pages" } else { b"Page" };
        let kids: Option<Vec<u32>> = kids.map(|kids| kids.into_iter().rev().collect());
        let said = |key: &[u8]| draft.dict(&spot).and_then(|d| d.get(key)).and_then(Object::reference);
        let holds = |kids: &Vec<u32>| {
            let listed = draft
                .get(&spot, b"Kids")
                .and_then(|k| draft.at(&k))
                .and_then(Object::array);
            let listed = listed.unwrap_or_default().iter().map(Object::reference);
            draft.integer(&spot, b"Count") == Some(pages) && listed.eq(kids.iter().copied().map(Some))
        };
        if said(b"Parent") == above && draft.name(&spot, b"Type") == Some(kind) && kids.as_ref().is_none_or(holds) {
            continue;
        }
        draft.set(&spot, b"Type", name(kind));
        match above {
            Some(list) => draft.set(&spot, b"Parent", reference(list)),
            None => {
                draft.remove(&spot, b"Parent");
            }
        }
        if let Some(kids) = kids {
            let kids = kids.into_iter().map(|kid| reference(kid).into());
            draft.set(&spot, b"Kids", Value::Array(kids.collect()));
            draft.set(&spot, b"Count", Value::Integer(pages));
        }
        draft.note(
            "6.1",
            "a page, or list of pages, that does not say rightly what it is or holds is put right",
        );
    }
}

pub(crate) fn mend(draft: &mut Draft, survey: &Survey) {
    for num in draft.nums() {
        numbers(draft, num);
    }
    names(draft);
    resources(draft, &survey.borrowed);
    let catalog = draft.catalog();
    if draft.remove(&catalog, b"Requirements") {
        draft.note("6.11", "the catalog's /Requirements is removed");
    }
    if let Some(names) = draft.get(&catalog, b"Names")
        && draft.remove(&names, b"AlternatePresentations")
    {
        draft.note("6.10", "the alternate presentations are removed");
    }
    for page in draft.pages() {
        if draft.remove(&page, b"PresSteps") {
            draft.note("6.10", "a page's presentation steps are removed");
        }
        for key in [b"CropBox".as_slice(), b"BleedBox", b"TrimBox", b"ArtBox"] {
            if draft.get(&page, key).is_some_and(|b| !is_sized(draft, &b)) {
                draft.remove(&page, key);
                draft.note(
                    "6.1.13",
                    format!(
                        "a /{} of a size PDF/A does not allow is removed",
                        String::from_utf8_lossy(key)
                    ),
                );
            }
        }
    }
}

/// Whether a page box is 3 to 14,400 units wide and high.
fn is_sized(draft: &Draft, spot: &Spot) -> bool {
    match draft.numbers(spot).as_slice() {
        [x0, y0, x1, y1] => [x1 - x0, y1 - y0].iter().all(|s| (3.0..=14_400.0).contains(&s.abs())),
        _ => true,
    }
}

/// The filters a stream may have.
const FILTERS: [&[u8]; 8] = [
    b"ASCIIHexDecode",
    b"ASCII85Decode",
    b"FlateDecode",
    b"RunLengthDecode",
    b"CCITTFaxDecode",
    b"JBIG2Decode",
    b"DCTDecode",
    b"JPXDecode",
];

fn stream(draft: &mut Draft, num: u32) {
    let spot = Spot::object(num);
    if !draft.is_stream(&spot) {
        return;
    }
    if draft.has(&spot, b"F") {
        draft.refuse(format!("stream {num} has its data in another file"));
    }
    for key in [b"FFilter".as_slice(), b"FDecodeParms"] {
        if draft.remove(&spot, key) {
            draft.note(
                "6.1.7.1",
                "what a stream says of data in another file, which it has not, is removed",
            );
        }
    }
    let filters = draft.one_or_more(draft.get(&spot, b"Filter"));
    let filters: Vec<Vec<u8>> = filters
        .iter()
        .filter_map(|f| draft.at(f).and_then(Object::name).map(<[u8]>::to_vec))
        .collect();
    let foreign = |f: &&Vec<u8>| !FILTERS.contains(&f.as_slice()) && f.as_slice() != b"Crypt";
    let Some(odd) = filters.iter().find(foreign) else {
        return;
    };
    let what = format!("a stream is encoded without /{}", String::from_utf8_lossy(odd));
    if let Some(data) = draft.data(num, false) {
        draft.set_plain(num, &data);
    } else if !draft.unwrap_image(num) {
        draft.refuse(format!(
            "stream {num} cannot be decoded, so it cannot be encoded as PDF/A asks"
        ));
        return;
    }
    draft.note("6.1.7.2", what);
}

/// A number PDF/A allows in place of one it does not.
pub(crate) fn allowed(value: &Value) -> Option<Value> {
    match *value {
        #[expect(clippy::cast_precision_loss, reason = "a real is as near as PDF/A lets it be")]
        Value::Integer(i) if i32::try_from(i).is_err() => Some(Value::Real(i as f64)),
        Value::Real(r) if r != 0.0 && r.abs() < 1.175e-38 => Some(Value::Real(0.0)),
        Value::Real(r) if r.abs() > 3.403e38 => Some(Value::Real(3.4e38_f64.copysign(r))),
        _ => None,
    }
}

fn numbers(draft: &mut Draft, num: u32) {
    fn replace(object: &mut Object) -> usize {
        if let Some(value) = allowed(&object.value) {
            object.value = value;
            return 1;
        }
        match &mut object.value {
            Value::Array(items) => items.iter_mut().map(replace).sum(),
            Value::Dict(dict) => dict.values_mut().map(replace).sum(),
            _ => 0,
        }
    }
    fn any(object: &Object) -> bool {
        match &object.value {
            Value::Array(items) => items.iter().any(any),
            Value::Dict(dict) => dict.entries().iter().any(|(_, v)| any(v)),
            value => allowed(value).is_some(),
        }
    }
    if draft.doc.object(num).is_some_and(any)
        && let Some(object) = draft.doc.object_mut(num)
    {
        for _ in 0..replace(object) {
            draft.note("6.1.13", "a number out of PDF/A's range is brought into it");
        }
    }
}

/// `name` with each byte outside ASCII written as `_XX`.
fn ascii(name: &[u8]) -> Vec<u8> {
    let byte = |b: &u8| {
        if b.is_ascii() {
            char::from(*b).to_string()
        } else {
            format!("_{b:02X}")
        }
    };
    name.iter().map(byte).collect::<String>().into_bytes()
}

fn is_utf8(name: &[u8]) -> bool {
    std::str::from_utf8(name).is_ok()
}

/// Write in ASCII the names that have to be UTF-8 and are not: fonts', inks' and structure types'.
fn names(draft: &mut Draft) {
    const WHAT: &str = "a font, ink or structure type name that is no UTF-8 to validators is written in ASCII";
    let mut found: Vec<Spot> = Vec::new();
    let mut keyed: Vec<Spot> = Vec::new();
    for (num, object, ..) in draft.doc.objects() {
        collect(object, &Spot::object(num), &mut found, &mut keyed);
    }
    for spot in found {
        // Validators read a font's name in a second way.
        let font = matches!(spot.last_key(), Some(b"BaseFont" | b"FontName"));
        let name = draft.at(&spot).and_then(Object::name);
        if let Some(name) = name.filter(|n| !is_utf8(n) || font && !is_utf8(&shown_name(n))) {
            let name = Value::Name(ascii(name));
            draft.put(&spot, name);
            draft.note("6.1.8", WHAT);
        }
    }
    for spot in keyed {
        let Some(dict) = draft
            .dict(&spot)
            .filter(|d| d.entries().iter().any(|(k, _)| !is_utf8(k)))
        else {
            continue;
        };
        let renamed = dict
            .entries()
            .iter()
            .cloned()
            .map(|(k, v)| (if is_utf8(&k) { k } else { ascii(&k) }, v));
        let renamed = Value::Dict(Dict::from_entries(renamed.collect()));
        draft.put(&spot, renamed);
        draft.note("6.1.8", WHAT);
    }
}

/// The names in `object` that have to be UTF-8, and the dictionaries whose keys have to be.
fn collect(object: &Object, spot: &Spot, found: &mut Vec<Spot>, keyed: &mut Vec<Spot>) {
    match &object.value {
        Value::Array(items) => {
            let first = items.first().and_then(Object::name);
            if matches!(first, Some(b"Separation" | b"DeviceN")) {
                found.push(spot.item(1));
                let inks = items.get(1).and_then(Object::array).unwrap_or_default();
                found.extend((0..inks.len()).map(|i| spot.item(1).item(i)));
            }
            for (i, item) in items.iter().enumerate() {
                collect(item, &spot.item(i), found, keyed);
            }
        }
        Value::Dict(dict) => {
            let element = dict.get(b"K").is_some() || dict.get(b"P").is_some();
            for (key, value) in dict.entries() {
                let here = spot.key(key);
                match key.as_slice() {
                    b"BaseFont" | b"FontName" => found.push(here.clone()),
                    b"S" if element => found.push(here.clone()),
                    b"RoleMap" | b"Colorants" => {
                        keyed.push(here.clone());
                        let named = value.dict().map_or_default(Dict::entries);
                        found.extend(named.iter().map(|(k, _)| here.key(k)));
                    }
                    b"Components" => {
                        let count = value.array().map_or(0, <[Object]>::len);
                        found.extend((0..count).map(|i| here.item(i)));
                    }
                    _ => {}
                }
                collect(value, &here, found, keyed);
            }
        }
        _ => {}
    }
}
/// Give each content the resources it uses that only its page has.
fn resources(draft: &mut Draft, borrowed: &[Borrowed]) {
    for Borrowed { owner, entries } in borrowed {
        let owner = Spot::object(*owner);
        // A page's own resources take the place of all it inherits, its default colour spaces too.
        let inherited = draft.doc.pages().into_iter().find(|p| p.num == owner.num);
        let inherited = inherited.and_then(|p| p.get(b"Resources").cloned());
        if let Some(inherited) = inherited.filter(|_| !draft.has(&owner, b"Resources")) {
            draft.set(&owner, b"Resources", inherited.value);
        }
        let resources = draft.within(&owner, b"Resources");
        for (category, name, value) in entries {
            let listed = draft.within(&resources, category);
            let there = draft.dict(&listed).and_then(|d| d.get(name)).map(|v| v.value.clone());
            match there {
                None => draft.set(&listed, name, value.value.clone()),
                Some(there) if there != value.value => draft.refuse(format!(
                    "object {} is used on pages that mean different things by its resource /{}",
                    owner.num,
                    String::from_utf8_lossy(name)
                )),
                Some(_) => {}
            }
        }
        draft.note("6.2.2", "a content is given the resources it took from its page");
    }
}

#[cfg(test)]
mod tests {
    use crate::repair::testing::{file, made, refused, stream};

    #[test]
    fn a_content_is_given_what_it_took_from_its_page() {
        let form = stream("/Type /XObject /Subtype /Form /BBox [0 0 9 9]", b"/G gs");
        let resources =
            "/Resources << /XObject << /X 4 0 R >> /ExtGState << /G << /LW 1 >> >> /Bad 1 >> /Contents 5 0 R";
        let paint = stream("", b"/X Do");
        made(&file("", resources, &[&form, &paint]))
            .has(&["/Resources <</ExtGState <</G <</LW 1>>>>>>"])
            .did(&["6.2.2 a content is given the resources it took from its page x1"]);
        // One it has already, and a page that only inherits what it takes.
        let twice = resources.replace("/Bad 1", "/Font << >>");
        let both = stream("/Type /XObject /Subtype /Form /BBox [0 0 9 9]", b"/G gs /G gs");
        made(&file("", &twice, &[&both, &paint]));
        let inherits = file("", "/Contents 4 0 R", &[&stream("", b"/G gs")]);
        let inherits = String::from_utf8(inherits).unwrap();
        let inherits = inherits.replace("/Count 1", "/Count 1 /Resources << /ExtGState << /G << /LW 1 >> >> >>");
        made(inherits.as_bytes()).did(&["6.2.2 a content is given the resources it took from its page x1"]);
        // Two pages that mean different things by the same name.
        let other = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 99 99] /Contents 5 0 R /Resources << \
                     /XObject << /X 4 0 R >> /ExtGState << /G << /LW 2 >> >> >> >>";
        let two = file("", resources, &[&form, &paint, other.as_bytes()]);
        let two = String::from_utf8_lossy(&two).replace("/Kids [3 0 R]", "/Kids [3 0 R 6 0 R]");
        assert!(refused(two.as_bytes()).contains("on pages that mean different things by its resource /G"));
    }

    #[test]
    fn a_page_tree_says_what_it_holds() {
        const PUT_RIGHT: &str =
            "6.1 a page, or list of pages, that does not say rightly what it is or holds is put right";
        let tree = |root: &str, page: &str, more: &[&[u8]]| {
            let text = String::from_utf8(file("", "/Rotate 90", more)).unwrap();
            let text = text.replace("/Type /Pages /Kids [3 0 R] /Count 1", root);
            text.replace("/Type /Page /Parent 2 0 R", page).into_bytes()
        };
        let (root, page) = ("/Type /Pages /Kids [3 0 R] /Count 1", "/Type /Page /Parent 2 0 R");
        made(&tree(root, page, &[])).lacks(&["is put right"]);
        // What it is, or how many there are, is wrong or left out.
        for (root, page) in [
            (root, "/Parent 2 0 R"),
            (root, "/Type /Page"),
            ("/Type /Pages /Kids [3 0 R]", page),
            ("/Type /Pages /Kids [3 0 R null 7] /Count 9", page),
            ("/Type /Page /Kids [3 0 R] /Count 1", page),
            ("/Type /Pages /Parent 3 0 R /Kids [3 0 R] /Count 1", page),
        ] {
            let made = made(&tree(root, page, &[]));
            assert_eq!(made.text.matches("/Type /Page").count(), 2);
            made.has(&["/Kids [4 0 R]", "/Count 1", "/Type /Pages", "/Parent 2 0 R"])
                .lacks(&["/Parent 4 0 R"])
                .did(&[&format!("{PUT_RIGHT} x1")]);
        }

        // A page that is no object of its own, a list without pages, and one that leads back.
        let direct = "/Type /Pages /Kids [3 0 R << /MediaBox [0 0 9 9] >> 4 0 R 5 0 R] /Count 4";
        let empty = b"<< /Type /Pages /Parent 2 0 R /Count 0 >>";
        let back = b"<< /Type /Pages /Parent 2 0 R /Kids [2 0 R 3 0 R] /Count 1 >>";
        made(&tree(direct, page, &[empty, back]))
            .has(&["/Count 3"])
            .did(&[PUT_RIGHT]);
        // The same page twice is no mistake.
        made(&tree("/Type /Pages /Kids [3 0 R 3 0 R] /Count 2", page, &[])).has(&["/Kids [4 0 R 4 0 R]"]);
        assert!(refused(&tree("/Type /Pages /Count 1", page, &[])).contains("the file has no pages"));
        // A page where the list has to be, and a list in the catalog itself.
        made(&tree("/MediaBox [0 0 9 9]", page, &[]))
            .has(&["/Type /Pages/Kids [", "/Count 1", "/Parent"])
            .did(&[PUT_RIGHT]);
        let catalog = String::from_utf8(tree(root, page, &[])).unwrap();
        let direct = catalog.replace("/Pages 2 0 R", "/Pages << /Type /Pages /Kids [3 0 R] /Count 1 >>");
        made(direct.as_bytes()).lacks(&["/Pages <<"]).did(&[PUT_RIGHT]);
    }

    #[test]
    fn a_stream_has_its_data_in_the_file_in_a_filter_pdfa_knows() {
        let page = |dict: &str, data: &[u8]| file("", "/Contents 4 0 R", &[&stream(dict, data)]);
        assert!(refused(&page("/F (other)", b"")).contains("stream 4 has its data in another file"));
        made(&page("/FFilter /FlateDecode", b"")).did(&["6.1.7.1 what a stream says of data in another file"]);
        let lzw = [0x80, 0x0B, 0x60, 0x50, 0x22, 0x0C, 0x0C, 0x85, 0x01];
        made(&file("", "/Metadata2 4 0 R", &[&stream("/Filter /LZWDecode", &lzw)]))
            .did(&["6.1.7.2 a stream is encoded without /LZWDecode x1"]);
        // What it holds counts too: `1 g`, and a rectangle painted with it.
        let hex = stream("/Filter /AHx", b"31206720302030203920392072652066>");
        made(&file("", "/Contents 4 0 R", &[&hex])).did(&["is added, with sRGB"]);
    }

    #[test]
    fn names_that_are_no_text_are_written_in_ascii() {
        let page = "/Resources << /ColorSpace << /S [/Separation /I#FF /DeviceGray 4 0 R] >> >>";
        let function = b"<< /FunctionType 2 /Domain [0 1] /N 1 >>";
        let roles = b"<< /Type /StructTreeRoot /RoleMap << /R#FF /P /Q /P >> >>";
        made(&file("/StructTreeRoot 5 0 R", page, &[function, roles]))
            .has(&["/I_FF", "/R_FF /P", "/Q /P"])
            .did(&["6.1.8"]);
    }
}
