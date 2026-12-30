//! A document being changed: values are found by where they are, so that a change can follow what was just read, and
//! every change is written down.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::Change;
use crate::document::{Decoded, Dict, Document, Object, Value};

/// A step into a value.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Step {
    Key(Vec<u8>),
    Index(usize),
}

/// Where a value is: in which indirect object, and how far into it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Spot {
    pub(crate) num: u32,
    path: Vec<Step>,
}

impl Spot {
    pub(crate) fn object(num: u32) -> Self {
        Self { num, path: Vec::new() }
    }

    pub(crate) fn key(&self, key: &[u8]) -> Self {
        self.step(Step::Key(key.to_vec()))
    }

    pub(crate) fn item(&self, at: usize) -> Self {
        self.step(Step::Index(at))
    }

    /// Whether it is an indirect object itself.
    pub(crate) fn is_object(&self) -> bool {
        self.path.is_empty()
    }

    /// The key it is the value of, unless it is an array's item.
    pub(crate) fn last_key(&self) -> Option<&[u8]> {
        match self.path.last() {
            Some(Step::Key(key)) => Some(key),
            _ => None,
        }
    }

    fn step(&self, step: Step) -> Self {
        let mut path = self.path.clone();
        path.push(step);
        Self { num: self.num, path }
    }
}

/// The document, and what was done to it.
pub(crate) struct Draft {
    pub(crate) doc: Document,
    changes: BTreeMap<(&'static str, String), usize>,
    /// Why it cannot be repaired.
    pub(crate) refused: Vec<String>,
    /// The font programs that were added: what each is, and its number.
    programs: HashMap<([u8; 16], Option<Vec<u8>>), u32>,
}

impl Draft {
    pub(crate) fn new(doc: Document) -> Self {
        Self {
            doc,
            changes: BTreeMap::new(),
            refused: Vec::new(),
            programs: HashMap::new(),
        }
    }

    /// Write down a change that `clause` of the standard asks for.
    pub(crate) fn note(&mut self, clause: &'static str, what: impl Into<String>) {
        *self.changes.entry((clause, what.into())).or_default() += 1;
    }

    pub(crate) fn refuse(&mut self, why: impl Into<String>) {
        let why = why.into();
        if !self.refused.contains(&why) {
            self.refused.push(why);
        }
    }

    pub(crate) fn changes(&self) -> Vec<Change> {
        let changes = self.changes.iter();
        changes
            .map(|((clause, what), count)| Change {
                clause: (*clause).to_owned(),
                what: what.clone(),
                count: *count,
            })
            .collect()
    }

    /// The number of every object there is.
    pub(crate) fn nums(&self) -> Vec<u32> {
        self.doc.objects().map(|(num, ..)| num).collect()
    }

    /// Every dictionary there is, however deep in an object.
    pub(crate) fn dicts(&self) -> Vec<Spot> {
        self.find(|o| o.dict().is_some())
    }

    /// Every array there is whose first item is the name `first`.
    pub(crate) fn arrays(&self, first: &[u8]) -> Vec<Spot> {
        self.find(|o| {
            let head = o.array().and_then(|items| self.doc.resolve(items.first()?));
            head.and_then(Object::name) == Some(first)
        })
    }

    /// Every value that is `wanted`, however deep in an object.
    fn find(&self, wanted: impl Fn(&Object) -> bool) -> Vec<Spot> {
        fn walk(object: &Object, spot: &mut Spot, wanted: &dyn Fn(&Object) -> bool, out: &mut Vec<Spot>) {
            if wanted(object) {
                out.push(spot.clone());
            }
            let nested = |o: &Object| matches!(o.value, Value::Array(_) | Value::Dict(_));
            let mut enter = |step, o: &Object, spot: &mut Spot| {
                spot.path.push(step);
                walk(o, spot, wanted, out);
                spot.path.pop();
            };
            match &object.value {
                Value::Array(items) => {
                    for (i, o) in items.iter().enumerate().filter(|(_, o)| nested(o)) {
                        enter(Step::Index(i), o, spot);
                    }
                }
                Value::Dict(dict) => {
                    for (key, o) in dict.entries().iter().filter(|(_, o)| nested(o)) {
                        enter(Step::Key(key.clone()), o, spot);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for (num, object, ..) in self.doc.objects() {
            walk(object, &mut Spot::object(num), &wanted, &mut out);
        }
        out
    }

    /// The resources of a kind (`ExtGState`) in every resource dictionary there is, each once.
    pub(crate) fn resources(&self, kind: &[u8]) -> BTreeSet<Spot> {
        let holders = self.dicts();
        let resources = holders.iter().filter_map(|holder| self.get(holder, b"Resources"));
        let listed = resources.filter_map(|r| self.get(&r, kind));
        listed.flat_map(|l| self.values(&l)).collect()
    }

    /// The value at `spot`.
    pub(crate) fn at(&self, spot: &Spot) -> Option<&Object> {
        spot.path
            .iter()
            .try_fold(self.doc.object(spot.num)?, |object, step| match step {
                Step::Key(key) => object.dict()?.get(key),
                Step::Index(at) => object.array()?.get(*at),
            })
    }

    pub(crate) fn at_mut(&mut self, spot: &Spot) -> Option<&mut Object> {
        spot.path
            .iter()
            .try_fold(self.doc.object_mut(spot.num)?, |object, step| {
                match (step, &mut object.value) {
                    (Step::Key(key), Value::Dict(dict)) => dict.get_mut(key),
                    (Step::Index(at), Value::Array(items)) => items.get_mut(*at),
                    _ => None,
                }
            })
    }

    /// Where the value at `spot` is, when that is a reference; `None` when there is nothing.
    fn follow(&self, spot: Spot) -> Option<Spot> {
        match self.at(&spot)?.value {
            Value::Null => None,
            Value::Reference(num, _) => self.doc.object(num).map(|_| Spot::object(num)),
            _ => Some(spot),
        }
    }

    /// The value under `key` of the dictionary at `spot`, references followed.
    pub(crate) fn get(&self, spot: &Spot, key: &[u8]) -> Option<Spot> {
        self.follow(spot.key(key))
    }

    /// The items of the array at `spot`, references followed.
    pub(crate) fn items(&self, spot: &Spot) -> Vec<Spot> {
        let count = self.at(spot).and_then(Object::array).map_or(0, <[Object]>::len);
        (0..count).filter_map(|i| self.follow(spot.item(i))).collect()
    }

    /// The numbers in the array at `spot`.
    pub(crate) fn numbers(&self, spot: &Spot) -> Vec<f64> {
        let items = self.items(spot);
        items
            .iter()
            .filter_map(|n| self.at(n).and_then(Object::number))
            .collect()
    }

    /// Keep of the array at `spot` only the items that `keep` holds for; it may change them.
    pub(crate) fn retain(&mut self, spot: &Spot, keep: &mut dyn FnMut(&mut Self, &Spot) -> bool) {
        let count = self.at(spot).and_then(Object::array).map_or(0, <[Object]>::len);
        let kept: Vec<bool> = (0..count)
            .map(|i| match self.follow(spot.item(i)) {
                Some(item) => keep(self, &item),
                None => false,
            })
            .collect();
        if let Some(Value::Array(items)) = self.at_mut(spot).map(|o| &mut o.value) {
            let mut kept = kept.into_iter();
            items.retain(|_| kept.next().unwrap_or(true));
        }
    }

    /// The items of the array at `spot`, or the value there alone.
    pub(crate) fn one_or_more(&self, spot: Option<Spot>) -> Vec<Spot> {
        match spot {
            Some(spot) if self.at(&spot).is_some_and(|o| o.array().is_some()) => self.items(&spot),
            other => other.into_iter().collect(),
        }
    }

    /// The keys of the dictionary at `spot`.
    pub(crate) fn keys(&self, spot: &Spot) -> Vec<Vec<u8>> {
        let entries = self.dict(spot).map_or_default(Dict::entries);
        entries.iter().map(|(key, _)| key.clone()).collect()
    }

    /// The values of the dictionary at `spot`, references followed.
    pub(crate) fn values(&self, spot: &Spot) -> Vec<Spot> {
        self.keys(spot).iter().filter_map(|key| self.get(spot, key)).collect()
    }

    pub(crate) fn dict(&self, spot: &Spot) -> Option<&Dict> {
        self.at(spot).and_then(Object::dict)
    }

    /// The name under `key`.
    pub(crate) fn name(&self, spot: &Spot, key: &[u8]) -> Option<&[u8]> {
        self.at(&self.get(spot, key)?).and_then(Object::name)
    }

    pub(crate) fn integer(&self, spot: &Spot, key: &[u8]) -> Option<i64> {
        self.at(&self.get(spot, key)?).and_then(Object::integer)
    }

    pub(crate) fn is_true(&self, spot: &Spot) -> bool {
        self.at(spot).map(|o| &o.value) == Some(&Value::Bool(true))
    }

    pub(crate) fn has(&self, spot: &Spot, key: &[u8]) -> bool {
        self.dict(spot)
            .and_then(|d| d.get(key))
            .is_some_and(|v| v.value != Value::Null)
    }

    pub(crate) fn is_stream(&self, spot: &Spot) -> bool {
        spot.path.is_empty() && self.doc.stream_dict(spot.num).is_some()
    }

    /// Put `value` under `key` of the dictionary at `spot`.
    pub(crate) fn set(&mut self, spot: &Spot, key: &[u8], value: Value) {
        if let Some(Value::Dict(dict)) = self.at_mut(spot).map(|o| &mut o.value) {
            dict.set(key, value.into());
        }
    }

    /// Where the dictionary under `key` of the one at `spot` is; one is made when there is nothing.
    pub(crate) fn within(&mut self, spot: &Spot, key: &[u8]) -> Spot {
        if self.get(spot, key).is_none() {
            self.set(spot, key, Value::Dict(Dict::default()));
        }
        self.get(spot, key).unwrap_or(spot.key(key))
    }

    /// Put `value` in the place of what is at `spot`.
    pub(crate) fn put(&mut self, spot: &Spot, value: Value) {
        if let Some(object) = self.at_mut(spot) {
            object.value = value;
        }
    }

    /// Add `values` to the array at `spot`.
    pub(crate) fn append(&mut self, spot: &Spot, values: impl IntoIterator<Item = Value>) {
        if let Some(Value::Array(items)) = self.at_mut(spot).map(|o| &mut o.value) {
            items.extend(values.into_iter().map(Object::from));
        }
    }

    /// Take `key` out of the dictionary at `spot`; whether it was there.
    pub(crate) fn remove(&mut self, spot: &Spot, key: &[u8]) -> bool {
        let there = self.has(spot, key);
        if there && let Some(Value::Dict(dict)) = self.at_mut(spot).map(|o| &mut o.value) {
            dict.retain(|(k, _)| k != key);
        }
        there
    }

    /// Add an object, and say how to refer to it.
    pub(crate) fn add(&mut self, value: Value) -> u32 {
        self.doc.insert(value.into())
    }

    /// Add a font program, or find the one just like it that was added before.
    pub(crate) fn add_program(&mut self, dict: Vec<(&[u8], Value)>, data: &[u8]) -> u32 {
        let kind = dict
            .iter()
            .find(|(key, _)| *key == b"Subtype")
            .map(|(_, value)| value.clone());
        let key = (
            md5::compute(data).0,
            kind.and_then(|kind| Object::from(kind).name().map(<[u8]>::to_vec)),
        );
        if let Some(num) = self.programs.get(&key) {
            return *num;
        }
        let num = self.add_stream(dict, data);
        self.programs.insert(key, num);
        num
    }

    /// Add a stream of `data`, compressed.
    pub(crate) fn add_stream(&mut self, dict: Vec<(&[u8], Value)>, data: &[u8]) -> u32 {
        let entries = dict.into_iter().map(|(key, value)| (key.to_vec(), value.into()));
        let num = self.add(Value::Dict(Dict::from_entries(entries.collect())));
        self.set_plain(num, data);
        num
    }

    /// Stream `num` decoded as readers do it, as far as it can be: its data, or its image data with the image filter
    /// still on when `image`. `None` when nothing of it can be had.
    ///
    /// Not `Document::stream_data`: the document is read as veraPDF reads it, and that knows fewer filters and stops
    /// earlier.
    pub(crate) fn data(&self, num: u32, image: bool) -> Option<Vec<u8>> {
        let (decoded, whole) = self.doc.salvaged(num)?;
        let data = match decoded {
            Decoded::Plain(data) if !image => data,
            Decoded::Encoded(data) if image => data,
            _ => return None,
        };
        (whole || !data.is_empty()).then_some(data)
    }

    /// Say so when stream `num`, about to be replaced by what it decodes to, is damaged.
    fn note_damage(&mut self, num: u32) {
        if self.doc.salvaged(num).is_some_and(|(_, whole)| !whole) {
            self.note("6.1.7", "a damaged stream keeps only what readers can read of it");
        }
    }

    /// Make `data` what stream `num` decodes to.
    pub(crate) fn set_plain(&mut self, num: u32, data: &[u8]) {
        self.note_damage(num);
        let spot = Spot::object(num);
        self.remove(&spot, b"DecodeParms");
        self.set(&spot, b"Filter", Value::Name(b"FlateDecode".to_vec()));
        self.doc
            .set_data(num, miniz_oxide::deflate::compress_to_vec_zlib(data, 9));
    }

    /// Take off image stream `num` the filters before its image format's own; whether that could be done.
    pub(crate) fn unwrap_image(&mut self, num: u32) -> bool {
        let spot = Spot::object(num);
        let Some(data) = self.data(num, true) else {
            return false;
        };
        self.note_damage(num);
        let filters = self.one_or_more(self.get(&spot, b"Filter"));
        let own = match filters.last().and_then(|f| self.at(f).and_then(Object::name)) {
            Some(b"DCT") => name(b"DCTDecode"),
            Some(b"CCF") => name(b"CCITTFaxDecode"),
            other => name(other.unwrap_or_default()),
        };
        // One for each filter, null for one that needs none.
        let parameters = self.get(&spot, b"DecodeParms").and_then(|given| {
            let of_last = given.item(filters.len().saturating_sub(1));
            self.follow(of_last).or((filters.len() == 1).then_some(given))
        });
        let parameters = parameters.and_then(|p| self.dict(&p)).cloned();
        self.remove(&spot, b"DecodeParms");
        if let Some(parameters) = parameters {
            self.set(&spot, b"DecodeParms", Value::Dict(parameters));
        }
        self.set(&spot, b"Filter", own);
        self.doc.set_data(num, data);
        true
    }

    /// Where the catalog is.
    pub(crate) fn catalog(&self) -> Spot {
        let root = self.doc.trailer().get(b"Root").and_then(Object::reference);
        Spot::object(root.unwrap_or_default())
    }

    /// The pages that are objects of their own, as all have to be.
    pub(crate) fn pages(&self) -> Vec<Spot> {
        let pages = self.doc.pages().into_iter();
        pages.filter(|p| p.num != 0).map(|p| Spot::object(p.num)).collect()
    }
}

/// A reference to object `num`.
pub(crate) fn reference(num: u32) -> Value {
    Value::Reference(num, 0)
}

pub(crate) fn name(name: &[u8]) -> Value {
    Value::Name(name.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::Limits;
    use crate::repair::testing::{file, made, refused, stream};

    #[test]
    fn what_is_not_there_is_neither_found_nor_changed() {
        let file = file("", "/A [null 9 0 R 1] /B 4 0 R /C null", &[b"5"]);
        let mut draft = Draft::new(Document::open(&file, &Limits::default()).unwrap());
        let (page, gone) = (Spot::object(3), Spot::object(77));
        assert_eq!(draft.at(&gone), None);
        assert_eq!(draft.at_mut(&gone), None);
        let list = page.key(b"A");
        assert_eq!((draft.items(&list), draft.items(&page)), (vec![list.item(2)], vec![]));
        assert_eq!(
            (page.last_key(), list.last_key(), list.item(0).last_key()),
            (None, Some(b"A".as_slice()), None)
        );
        assert_eq!(draft.at(&page.item(0)), None);
        assert_eq!(draft.at_mut(&page.item(0)), None);
        assert_eq!(draft.at(&list.key(b"A")), None);
        assert!(!draft.remove(&page, b"C"), "null is as good as nothing");
        assert!(!draft.unwrap_image(3));
        draft.set(&list, b"Key", Value::Null);
        draft.put(&gone, Value::Null);
        draft.append(&page, [Value::Null]);
        draft.retain(&page, &mut |_, _| false);
        draft.doc.set_data(77, Vec::new());
        assert_eq!(draft.within(&list, b"Key"), list.key(b"Key"));
        draft.retain(&list, &mut |_, _| true);
        assert_eq!(draft.numbers(&list), [1.0]);
        assert_eq!(draft.at(&list).and_then(Object::array).map(<[Object]>::len), Some(1));
        assert_eq!(draft.within(&page, b"New"), page.key(b"New"));
        let program = |kind: &[u8]| vec![(b"Subtype".as_slice(), Value::Name(kind.to_vec()))];
        let first = draft.add_program(program(b"OpenType"), b"data");
        assert_eq!(draft.add_program(program(b"OpenType"), b"data"), first);
        assert_ne!(draft.add_program(program(b"Type1C"), b"data"), first);
    }

    /// An image in filters PDF/A does not allow keeps its own, with its parameters.
    #[test]
    fn an_image_is_taken_out_of_other_filters() {
        let image = |filter: &str, data: &[u8]| {
            let dict = "/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 1 /ColorSpace /DeviceGray";
            let image = stream(&format!("{dict} {filter}"), data);
            file("", "/Resources << /XObject << /X 4 0 R >> >>", &[&image])
        };
        made(&image("/Filter /DCT", b"JPEG")).has(&["/Filter /DCTDecode"]);
        let lzw = [0x80, 0x0B, 0x60, 0x50, 0x22, 0x0C, 0x0C, 0x85, 0x01];
        let fax = "/Filter [/LZWDecode /CCF] /DecodeParms [null << /K -1 >>]";
        made(&image(fax, &lzw))
            .has(&["/Filter /CCITTFaxDecode", "/DecodeParms <</K -1>>"])
            .did(&["a stream is encoded without /LZWDecode"]);
        let short = made(&image(
            "/Filter [/LZWDecode /DCTDecode] /DecodeParms << >>",
            &[0x80, 0x0B, 0x60, 0x50, 0xFF, 0xFF, 0xFF],
        ));
        short
            .lacks(&["/DecodeParms"])
            .did(&["a damaged stream keeps only what readers can read of it"]);
        assert_eq!(
            refused(&image("/Filter [/Other /DCTDecode]", b"JPEG")),
            "stream 4 cannot be decoded, so it cannot be encoded as PDF/A asks"
        );
    }
}
