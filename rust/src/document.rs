//! Tier 5: objects on request, filled at open and then frozen, and the page tree (ISO 32000-2, 7.7).
//!
//! [`Document::open`] reads every object reachable from the trailer, once, in a fixed order, into a table that no reader
//! changes; only `repair` does, on a document of its own. A damaged object is a gap the rest of the walk goes around; a
//! reference to an object that does not exist reads as null (7.3.10), and the walk records why.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, PoisonError};

pub(crate) use crate::file::SectionAt;
use crate::file::{self, Entry, ObjectDamage, Refusal, StreamSpacing, Xref};
pub(crate) use crate::filters::Decoded;
use crate::filters::Filter;
use crate::findings::{Finding, Location, OBJECT_DANGLING_REFERENCE, STREAM_FILTER};
use crate::pipeline::Limits;
use crate::syntax::{self, Mode, Note, Parser, Read};
pub(crate) use crate::syntax::{Dict, Form, Object, Value};

/// Hand-built PDFs for the tests of the tiers above.
#[cfg(test)]
pub(crate) use crate::file::test_pdf;

/// The buffer a value's span is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Buffer {
    /// The file itself.
    File,
    /// The decoded data of this object stream.
    ObjectStream(u32),
    /// Data `repair` gave this stream.
    Given(u32),
}

/// One object as the walk read it.
#[derive(Debug, PartialEq)]
pub(crate) enum Slot {
    /// Read: its value, its stream data's range for a stream, and the buffer both are in.
    Loaded {
        object: Object,
        stream: Option<(usize, usize)>,
        buffer: Buffer,
    },
    /// Damaged: a gap.
    Damaged(ObjectDamage),
}

/// Why a reference reads as null.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dangling {
    /// No cross-reference section lists the object.
    NotListed,
    /// The object number is beyond the trailer's `/Size`, which only a strict reading minds.
    BeyondSize,
    /// The object is listed as free.
    Free,
    /// The object exists with another generation.
    Generation(u16),
}

/// The page attributes a page may take from its ancestors (7.7.3.4).
const INHERITABLE: [&[u8]; 4] = [b"Resources", b"MediaBox", b"CropBox", b"Rotate"];

/// Inheritable attributes by key, each resolved.
type Inherited<'a> = Vec<(&'static [u8], &'a Object)>;

/// A page: its object number (0 for a page written directly in `/Kids`), its dictionary, and the inheritable
/// attributes, its own or its nearest ancestor's.
#[derive(Debug)]
pub(crate) struct Page<'a> {
    pub(crate) num: u32,
    pub(crate) dict: &'a Dict,
    /// The same dictionary, as the object it is.
    pub(crate) object: &'a Object,
    inherited: Inherited<'a>,
}

impl<'a> Page<'a> {
    /// The page's value for `key`: for an inheritable key, its own or its nearest ancestor's, resolved; for any other,
    /// its own as written.
    pub(crate) fn get(&self, key: &[u8]) -> Option<&'a Object> {
        match self.inherited.iter().find(|(k, _)| *k == key) {
            Some((_, value)) => Some(value),
            None => self.dict.get(key),
        }
    }
}

/// An object stream's decoded data, and its `/N` and `/First`.
struct ObjectStream {
    data: Vec<u8>,
    first: usize,
    /// Each object's number and its offset from `first`.
    listed: Vec<(i64, i64)>,
}

/// Bytes of decoded stream data one document keeps for reuse; past it, a stream is decoded afresh on each request.
const CACHE_BYTES: usize = 256 << 20;

/// Streams decoded so far, by object number, with whether that met no damage (`None`: its filters cannot be named), and
/// the bytes they hold.
#[derive(Default)]
struct Cache {
    streams: BTreeMap<u32, Option<(Decoded, bool)>>,
    bytes: usize,
}

/// An open document: the file's cross-reference and every object reachable from its trailer.
pub struct Document {
    file: Vec<u8>,
    xref: Xref,
    slots: BTreeMap<u32, Slot>,
    object_streams: BTreeMap<u32, Result<ObjectStream, ObjectDamage>>,
    notes: Vec<(Buffer, Note)>,
    dangling: Vec<(u32, u16, Dangling)>,
    limits: Limits,
    cache: Mutex<Cache>,
    /// The data streams were given since the file was read.
    given: BTreeMap<u32, Vec<u8>>,
}

impl Document {
    /// Open `bytes`, reading everything reachable.
    ///
    /// # Errors
    ///
    /// The finding that says why the file cannot be read at all: file-level damage or encryption.
    pub fn open(bytes: &[u8], limits: &Limits) -> Result<Self, Box<Finding>> {
        let xref = file::open(bytes, limits).map_err(|r: Refusal| Box::new(file::refusal_finding(&r)))?;
        let mut doc = Self {
            file: bytes.to_vec(),
            xref,
            slots: BTreeMap::new(),
            object_streams: BTreeMap::new(),
            notes: Vec::new(),
            dangling: Vec::new(),
            limits: *limits,
            cache: Mutex::default(),
            given: BTreeMap::new(),
        };
        let mut stack: Vec<(u32, u16)> = Vec::new();
        for (_, value) in doc.xref.trailer.entries().iter().rev() {
            references(value, &mut stack);
        }
        let mut seen = BTreeSet::new();
        while let Some((num, generation)) = stack.pop() {
            if !seen.insert(num) {
                continue;
            }
            if let Some(slot) = doc.load(num, generation, limits) {
                if let Slot::Loaded { object, .. } = &slot {
                    let before = stack.len();
                    references(object, &mut stack);
                    stack.get_mut(before..).unwrap_or_default().reverse();
                }
                doc.slots.insert(num, slot);
            }
        }
        Ok(doc)
    }

    /// [`Self::open`], then every object the cross-reference sections list that nothing refers to: PDF/A judges those too.
    ///
    /// # Errors
    ///
    /// As [`Self::open`].
    pub(crate) fn open_all(bytes: &[u8], limits: &Limits) -> Result<Self, Box<Finding>> {
        let mut doc = Self::open(bytes, limits)?;
        let listed: Vec<(u32, u16)> = doc
            .xref
            .entries
            .iter()
            .filter(|(num, _)| !doc.slots.contains_key(num))
            .map(|(num, entry)| match entry {
                Entry::Direct { generation, .. } => (*num, *generation),
                _ => (*num, 0),
            })
            .collect();
        for (num, generation) in listed {
            if let Some(slot) = doc.load(num, generation, limits) {
                doc.slots.insert(num, slot);
            }
        }
        Ok(doc)
    }

    /// The document catalog, when `/Root` names a dictionary that could be read.
    pub(crate) fn catalog(&self) -> Option<&Dict> {
        self.xref
            .trailer
            .get(b"Root")
            .and_then(|root| self.resolve(root))
            .and_then(Object::dict)
    }

    /// The newest trailer, or the newest cross-reference stream's dictionary.
    pub(crate) fn trailer(&self) -> &Dict {
        &self.xref.trailer
    }

    /// Make object `num` the document information dictionary.
    pub(crate) fn set_info(&mut self, num: u32) {
        let reference = Value::Reference(num, 0);
        self.xref.trailer.set(b"Info", reference.into());
    }

    /// The limits it was read with.
    pub(crate) fn limits(&self) -> &Limits {
        &self.limits
    }

    /// Stream `num`'s data with every filter applied, when it is a stream the walk read and its filters decode it; not
    /// for image data, which stays encoded here. Read leniently, a damaged stream gives what came before the damage. The
    /// tiers below report a stream that cannot be decoded.
    pub(crate) fn stream_data(&self, num: u32) -> Option<Vec<u8>> {
        match self.decoded(num)? {
            (Decoded::Plain(data), whole) if whole || self.limits.lenient => Some(data),
            _ => None,
        }
    }

    /// Stream `num`'s data as the file holds it, still encoded, when `num` is a stream the walk read.
    pub(crate) fn raw_stream(&self, num: u32) -> Option<&[u8]> {
        match self.slots.get(&num) {
            Some(Slot::Loaded {
                stream: Some((start, end)),
                buffer,
                ..
            }) => self.bytes(*buffer).get(*start..*end),
            _ => None,
        }
    }

    /// Indirect object `num`, when the walk read it.
    pub(crate) fn object(&self, num: u32) -> Option<&Object> {
        match self.slots.get(&num) {
            Some(Slot::Loaded { object, .. }) => Some(object),
            _ => None,
        }
    }

    /// Whether indirect object `num` is written in the file itself, not in an object stream.
    pub(crate) fn in_file(&self, num: u32) -> bool {
        matches!(
            self.slots.get(&num),
            Some(Slot::Loaded {
                buffer: Buffer::File,
                ..
            })
        )
    }

    /// Whether object `num` is one the walk could not read: a gap, not an object the file lacks.
    pub(crate) fn is_damaged(&self, num: u32) -> bool {
        matches!(self.slots.get(&num), Some(Slot::Damaged(_)))
    }

    /// The version the file's header names, such as `1.7`.
    pub(crate) fn version(&self) -> &[u8] {
        &self.xref.version
    }

    /// Stream `num`'s dictionary, when `num` is a stream the walk read.
    pub(crate) fn stream_dict(&self, num: u32) -> Option<&Dict> {
        match self.slots.get(&num) {
            Some(Slot::Loaded {
                object: Object {
                    value: Value::Dict(dict),
                    ..
                },
                stream: Some(_),
                ..
            }) => Some(dict),
            _ => None,
        }
    }

    /// Image stream `num`'s data as its image filter (`DCTDecode`, `JPXDecode`, `JBIG2Decode`, `CCITTFaxDecode`) reads
    /// it: every filter before that one applied. `None` when the stream has no image filter or cannot be decoded.
    pub(crate) fn image_data(&self, num: u32) -> Option<Vec<u8>> {
        match self.decoded(num)? {
            (Decoded::Encoded(data), whole) if whole || self.limits.lenient => Some(data),
            _ => None,
        }
    }

    /// Image stream `num`'s data as [`Self::image_data`] gives it, when that is a JPEG that reaches its end-of-image
    /// marker: a decoder that runs out of data first fills in the rest, where Pillow refuses the image.
    pub(crate) fn whole_jpeg(&self, num: u32) -> Option<Vec<u8>> {
        self.image_data(num)
            .filter(|data| crate::filters::dct_len(data).is_some())
    }

    /// Stream `num` decoded, from the cache when an earlier request decoded it. The lock is not held while decoding, so
    /// two threads may decode the same stream once each; the result is the same.
    fn decoded(&self, num: u32) -> Option<(Decoded, bool)> {
        let cache = || self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(hit) = cache().streams.get(&num) {
            return hit.clone();
        }
        let decoded = self.decode(num, &self.limits);
        let size = match &decoded {
            Some((Decoded::Plain(data) | Decoded::Encoded(data), _)) => data.len(),
            None => 0,
        };
        let mut cache = cache();
        if cache.bytes + size <= CACHE_BYTES {
            cache.bytes += size;
            cache.streams.insert(num, decoded.clone());
        }
        decoded
    }

    fn decode(&self, num: u32, limits: &Limits) -> Option<(Decoded, bool)> {
        let Some(Slot::Loaded {
            object: Object {
                value: Value::Dict(dict),
                ..
            },
            stream: Some(range),
            buffer,
        }) = self.slots.get(&num)
        else {
            return None;
        };
        let resolve = |o: &Object| self.resolve(o).cloned();
        let (decoded, damage) = file::salvage(self.bytes(*buffer), dict, *range, limits, &resolve)?;
        Some((decoded, damage.is_none()))
    }

    /// Stream `num` as readers decode it, whatever the document was read as, and whether all of it could be: what the
    /// filters gave before the damage, when it is damaged.
    pub(crate) fn salvaged(&self, num: u32) -> Option<(Decoded, bool)> {
        let limits = Limits {
            lenient: false,
            ..self.limits
        };
        self.decode(num, &limits)
    }

    /// Every cross-reference section, the newest first.
    pub(crate) fn sections(&self) -> &[SectionAt] {
        &self.xref.sections
    }

    /// The whole file.
    pub(crate) fn file(&self) -> &[u8] {
        &self.file
    }

    /// Where the file's header starts.
    pub(crate) fn header(&self) -> usize {
        self.xref.header
    }

    /// The indirect object nearest the start of the file; what is listed at 0, where the header is, is none.
    pub(crate) fn first_object(&self) -> Option<u32> {
        let direct = self.xref.entries.iter().filter_map(|(num, entry)| match entry {
            Entry::Direct { offset, .. } if *offset > 0 => Some((*offset, *num)),
            _ => None,
        });
        direct.min().map(|(_, num)| num)
    }

    /// Whether the white space around object `num` is what PDF/A asks; always so for one in an object stream.
    pub(crate) fn object_spacing(&self, num: u32) -> bool {
        let (Some(Slot::Loaded { object, stream, .. }), Some(Entry::Direct { offset, .. })) =
            (self.slots.get(&num), self.xref.entries.get(&num))
        else {
            return true;
        };
        file::object_spacing(
            &self.file,
            self.xref.header + offset,
            object,
            stream.map(|(_, end)| end),
        )
    }

    /// What PDF/A asks of stream `num`'s keywords and length, when it is a stream.
    pub(crate) fn stream_spacing(&self, num: u32) -> Option<StreamSpacing> {
        let Some(Slot::Loaded { object, stream, .. }) = self.slots.get(&num) else {
            return None;
        };
        let length = object.dict().and_then(|d| d.get(b"Length"));
        let stated = length.and_then(|l| self.resolve(l)).and_then(Object::integer);
        stream.map(|range| file::stream_spacing(&self.file, object.end, range, stated.unwrap_or(0)))
    }

    /// Every page in order, from the catalog's `/Pages` (7.7.3), with its inheritable attributes resolved (7.7.3.4).
    /// A node already visited is not entered again, so a `/Kids` loop ends the walk there.
    pub(crate) fn pages(&self) -> Vec<Page<'_>> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let root = self.catalog().and_then(|c| c.get(b"Pages"));
        let mut stack: Vec<(&Object, Inherited<'_>)> = root.map(|r| (r, Vec::new())).into_iter().collect();
        while let Some((node, inherited)) = stack.pop() {
            if let Value::Reference(num, _) = node.value
                && !seen.insert(num)
            {
                continue;
            }
            let Some((object, dict)) = self.resolve(node).and_then(|o| o.dict().map(|d| (o, d))) else {
                continue;
            };
            let mut attributes = inherited;
            for key in INHERITABLE {
                if let Some(value) = dict.get(key).and_then(|v| self.resolve(v)) {
                    attributes.retain(|(k, _)| *k != key);
                    attributes.push((key, value));
                }
            }
            let kids = dict.get(b"Kids").and_then(|k| self.resolve(k)).and_then(Object::array);
            if let (Some(b"Pages") | None, Some(kids)) = (dict.get(b"Type").and_then(Object::name), kids) {
                stack.extend(kids.iter().rev().map(|kid| (kid, attributes.clone())));
            } else {
                let num = match node.value {
                    Value::Reference(num, _) => num,
                    _ => 0,
                };
                out.push(Page {
                    num,
                    dict,
                    object,
                    inherited: attributes,
                });
            }
        }
        out
    }

    /// `object`, or the object it refers to, as a number.
    pub(crate) fn number(&self, object: &Object) -> Option<f64> {
        self.resolve(object)?.number()
    }

    /// `object`, or what it refers to when it is a reference to an object the walk read.
    pub(crate) fn resolve<'a>(&'a self, object: &'a Object) -> Option<&'a Object> {
        match object.value {
            Value::Reference(num, _) => match self.slots.get(&num) {
                Some(Slot::Loaded { object, .. }) => Some(object),
                _ => None,
            },
            _ => Some(object),
        }
    }

    /// Every object the walk read: its number, value, stream data's range and buffer.
    pub(crate) fn objects(&self) -> impl Iterator<Item = (u32, &Object, Option<(usize, usize)>, Buffer)> {
        self.slots.iter().filter_map(|(num, slot)| match slot {
            Slot::Loaded { object, stream, buffer } => Some((*num, object, *stream, *buffer)),
            Slot::Damaged(_) => None,
        })
    }

    /// The bytes `start..end` of `buffer`, as written: a name's raw spelling, a real's text.
    pub(crate) fn raw(&self, buffer: Buffer, start: usize, end: usize) -> &[u8] {
        self.bytes(buffer).get(start..end).unwrap_or_default()
    }

    /// The whole of `buffer`.
    fn bytes(&self, buffer: Buffer) -> &[u8] {
        match buffer {
            Buffer::File => self.file.as_slice(),
            Buffer::ObjectStream(num) => {
                let stream = self.object_streams.get(&num).and_then(|s| s.as_ref().ok());
                stream.map_or(&[][..], |s| s.data.as_slice())
            }
            Buffer::Given(num) => self.given.get(&num).map_or(&[][..], Vec::as_slice),
        }
    }

    /// Indirect object `num`, to be changed.
    pub(crate) fn object_mut(&mut self, num: u32) -> Option<&mut Object> {
        self.forget(num);
        match self.slots.get_mut(&num) {
            Some(Slot::Loaded { object, .. }) => Some(object),
            _ => None,
        }
    }

    /// Add an indirect object; its number is one the file does not have.
    pub(crate) fn insert(&mut self, object: Object) -> u32 {
        // Nor may a reference that leads nowhere lead to it.
        let dangling = self.dangling.iter().map(|(num, ..)| num);
        let last = self
            .slots
            .keys()
            .last()
            .max(self.xref.entries.keys().last())
            .max(dangling.max());
        let num = last.map_or(1, |n| n.saturating_add(1));
        self.slots.insert(
            num,
            Slot::Loaded {
                object,
                stream: None,
                buffer: Buffer::Given(num),
            },
        );
        num
    }

    /// Give object `num`, a dictionary, `data` as its stream data, encoded as its filters say.
    pub(crate) fn set_data(&mut self, num: u32, data: Vec<u8>) {
        self.forget(num);
        if let Some(Slot::Loaded { stream, buffer, .. }) = self.slots.get_mut(&num) {
            (*stream, *buffer) = (Some((0, data.len())), Buffer::Given(num));
            self.given.insert(num, data);
        }
    }

    /// Drop what is kept of stream `num` decoded.
    fn forget(&mut self, num: u32) {
        let cache = self.cache.get_mut().unwrap_or_else(PoisonError::into_inner);
        cache.streams.remove(&num);
    }

    /// How many objects the cross-reference sections list as in use, reachable or not.
    pub(crate) fn listed_objects(&self) -> usize {
        self.xref.entries.values().filter(|e| !matches!(e, Entry::Free)).count()
    }

    /// Whether any object reachable from the trailer is a gap.
    #[must_use]
    pub fn damaged(&self) -> bool {
        self.slots.values().any(|s| matches!(s, Slot::Damaged(_)))
    }

    /// What the file's structure and objects reported: refusals are not here, since an open document has none.
    #[must_use]
    pub fn findings(&self) -> Vec<Finding> {
        let mut out: Vec<Finding> = self.xref.notes.iter().map(file::note_finding).collect();
        for (buffer, note) in &self.notes {
            out.push(syntax::note_finding(note, location(*buffer)));
        }
        for (num, slot) in &self.slots {
            if let Slot::Damaged(damage) = slot {
                out.push(file::damage_finding(*num, damage));
            }
        }
        for (num, name) in self.unknown_filters() {
            let name = String::from_utf8_lossy(&name);
            out.push(
                Finding::new(
                    STREAM_FILTER,
                    format!("object {num} names the filter /{name}, which no standard defines"),
                )
                .citing("7.4.1")
                .at(vec![Location::Object(num, 0)]),
            );
        }
        for (num, generation, why) in &self.dangling {
            let reason = match why {
                Dangling::NotListed => "no cross-reference section lists it".to_owned(),
                Dangling::BeyondSize => "it is beyond the trailer's /Size".to_owned(),
                Dangling::Free => "it is listed as free".to_owned(),
                Dangling::Generation(g) => format!("the object has generation {g}"),
            };
            out.push(
                Finding::new(
                    OBJECT_DANGLING_REFERENCE,
                    format!("a reference to {num} {generation} R reads as null: {reason}"),
                )
                .citing("7.3.10")
                .at(vec![Location::Object(*num, *generation)]),
            );
        }
        out
    }

    /// Every filter name a stream gives that no standard defines, wherever the stream is; decoding it waits until
    /// something reads it.
    fn unknown_filters(&self) -> Vec<(u32, Vec<u8>)> {
        let mut out = Vec::new();
        for (num, object, stream, _) in self.objects() {
            let (Some(dict), Some(_)) = (object.dict(), stream) else {
                continue;
            };
            let names: Vec<&Object> = match dict.get(b"Filter").and_then(|f| self.resolve(f)) {
                Some(Object {
                    value: Value::Array(items),
                    ..
                }) => items.iter().filter_map(|i| self.resolve(i)).collect(),
                other => other.into_iter().collect(),
            };
            let unknown = names
                .into_iter()
                .filter_map(Object::name)
                .filter(|n| Filter::from_name(n).is_none());
            out.extend(unknown.map(|n| (num, n.to_vec())));
        }
        out
    }

    fn load(&mut self, num: u32, generation: u16, limits: &Limits) -> Option<Slot> {
        let beyond = !limits.lenient && offset_size(&self.xref).is_some_and(|size| num >= size);
        let why = match (beyond, self.xref.entries.get(&num).copied()) {
            (true, _) => Dangling::BeyondSize,
            (false, None) => Dangling::NotListed,
            (false, Some(Entry::Free)) => Dangling::Free,
            // Not an object: veraPDF reads it as null.
            (false, Some(Entry::Direct { offset: 0, .. })) if limits.lenient => Dangling::Free,
            (false, Some(Entry::Direct { offset, generation: g })) if g == generation => {
                return Some(self.direct(num, generation, offset, limits));
            }
            (false, Some(Entry::Direct { generation: g, .. })) => Dangling::Generation(g),
            (false, Some(Entry::Compressed { stream, index })) if generation == 0 => {
                return Some(self.compressed(num, stream, index, limits));
            }
            (false, Some(Entry::Compressed { .. })) => Dangling::Generation(0),
            (false, Some(Entry::Invalid)) => return Some(Slot::Damaged(ObjectDamage::Entry)),
        };
        self.dangling.push((num, generation, why));
        None
    }

    fn direct(&mut self, num: u32, generation: u16, offset: usize, limits: &Limits) -> Slot {
        let at = self.xref.header.saturating_add(offset);
        let mut notes = Vec::new();
        let read = {
            let (buf, xref) = (&self.file, &self.xref);
            file::framed(buf, at, limits, &mut notes, &|o| integer_at(buf, xref, o, limits))
        };
        self.notes.extend(notes.into_iter().map(|n| (Buffer::File, n)));
        match read {
            Ok(framed) if limits.lenient || (framed.number == num && framed.generation == generation) => Slot::Loaded {
                object: framed.object,
                stream: framed.stream,
                buffer: Buffer::File,
            },
            Ok(_) => Slot::Damaged(ObjectDamage::Header(at)),
            Err(damage) => Slot::Damaged(damage),
        }
    }

    fn compressed(&mut self, num: u32, stream: u32, index: usize, limits: &Limits) -> Slot {
        let damaged = Slot::Damaged(ObjectDamage::ObjectStream(stream));
        if !self.object_streams.contains_key(&stream) {
            let decoded = self.decode_object_stream(stream, limits);
            self.object_streams.insert(stream, decoded);
        }
        let Some(Ok(decoded)) = self.object_streams.get(&stream) else {
            return damaged;
        };
        let mut notes = Vec::new();
        let read = member(decoded, num, index, limits, &mut notes);
        self.notes
            .extend(notes.into_iter().map(|n| (Buffer::ObjectStream(stream), n)));
        read.map_or(damaged, |object| Slot::Loaded {
            object,
            stream: None,
            buffer: Buffer::ObjectStream(stream),
        })
    }

    /// Object stream `stream`, decoded, reading the stream object first if the walk has not.
    fn decode_object_stream(&mut self, stream: u32, limits: &Limits) -> Result<ObjectStream, ObjectDamage> {
        if let (None, Some(Entry::Direct { offset, generation: 0 })) =
            (self.slots.get(&stream), self.xref.entries.get(&stream).copied())
        {
            let slot = self.direct(stream, 0, offset, limits);
            self.slots.insert(stream, slot);
        }
        let Some(Slot::Loaded {
            object,
            stream: Some(range),
            ..
        }) = self.slots.get(&stream)
        else {
            return Err(ObjectDamage::ObjectStream(stream));
        };
        let (buf, xref) = (&self.file, &self.xref);
        object_stream(buf, object, *range, limits, &|o| resolve_stored(buf, xref, o, limits))
            .ok_or(ObjectDamage::ObjectStream(stream))
    }
}

/// An object stream's data and layout, from its stream object: `/Type /ObjStm`, `/N` and `/First`, decoded.
fn object_stream(
    buf: &[u8],
    object: &Object,
    range: (usize, usize),
    limits: &Limits,
    resolve: &dyn Fn(&Object) -> Option<Object>,
) -> Option<ObjectStream> {
    let typed = |d: &&Dict| limits.lenient || d.get(b"Type").and_then(Object::name) == Some(b"ObjStm");
    let dict = object.dict().filter(typed)?;
    let (count, first) = (dict_int(dict, b"N")?, dict_int(dict, b"First")?);
    match file::decode(buf, dict, range, limits, resolve) {
        Ok(Decoded::Plain(data)) => {
            let listed = listed(data.get(..first).unwrap_or_default(), limits.lenient);
            Some(ObjectStream {
                first,
                listed: listed.into_iter().take(count).collect(),
                data,
            })
        }
        _ => None,
    }
}

/// An object stream's header: pairs of integers.
fn listed(header: &[u8], lenient: bool) -> Vec<(i64, i64)> {
    let mut parser = Parser::new(header, 0, Mode::Objects, 1).lenient(lenient);
    let mut integer = || match parser.next() {
        Ok(Some(syntax::Located {
            event: syntax::Event::Integer(i),
            ..
        })) => Some(i),
        _ => None,
    };
    std::iter::from_fn(|| Some((integer()?, integer()?))).collect()
}

/// Object `num`, the `index`-th member of a decoded object stream, when its header lists it there.
fn member(stream: &ObjectStream, num: u32, index: usize, limits: &Limits, notes: &mut Vec<Note>) -> Option<Object> {
    let ObjectStream { data, first, listed } = stream;
    let own = |(listed, _): &&(i64, i64)| *listed == i64::from(num);
    let (_, offset) = if limits.lenient {
        listed.iter().rfind(own)?
    } else {
        listed.get(index).filter(own)?
    };
    let offset = first.saturating_add(usize::try_from(*offset).ok()?);
    let mut parser = Parser::new(data, offset, Mode::Objects, limits.nesting).lenient(limits.lenient);
    match syntax::read(&mut parser, notes) {
        Ok(Read::Value(object)) => Some(object),
        _ => None,
    }
}

/// The trailer's `/Size`, when it is a non-negative integer that fits.
fn offset_size(xref: &Xref) -> Option<u32> {
    xref.trailer
        .get(b"Size")
        .and_then(Object::integer)
        .and_then(|i| u32::try_from(i).ok())
}

fn dict_int(dict: &Dict, key: &[u8]) -> Option<usize> {
    dict.get(key)?.integer().and_then(|i| usize::try_from(i).ok())
}

/// Push every reference in `object`, depth first, onto `stack`.
fn references(object: &Object, stack: &mut Vec<(u32, u16)>) {
    match &object.value {
        Value::Reference(num, generation) => stack.push((*num, *generation)),
        Value::Array(items) => items.iter().for_each(|o| references(o, stack)),
        Value::Dict(dict) => dict.entries().iter().for_each(|(_, o)| references(o, stack)),
        _ => {}
    }
}

/// A referenced object read straight from the file, for an indirect `/Length` or a filter named by reference: an
/// object stored directly without a stream, or a member of an object stream whose own `/Length` and filters are direct.
/// These reads never follow a further reference, so they cannot recurse.
fn resolve_stored(buf: &[u8], xref: &Xref, reference: &Object, limits: &Limits) -> Option<Object> {
    let Value::Reference(num, generation) = reference.value else {
        return None;
    };
    let at = |offset: usize| {
        file::framed(
            buf,
            xref.header.saturating_add(offset),
            limits,
            &mut Vec::new(),
            &|_| None,
        )
        .ok()
    };
    match xref.entries.get(&num).copied()? {
        Entry::Direct { offset, generation: g } => {
            let framed = at(offset)?;
            let own = framed.number == num && framed.generation == generation;
            let ok = (own || limits.lenient) && g == generation && framed.stream.is_none();
            ok.then_some(framed.object)
        }
        Entry::Compressed { stream, index } if generation == 0 => {
            let Some(Entry::Direct { offset, .. }) = xref.entries.get(&stream).copied() else {
                return None;
            };
            let container = at(offset)?;
            let decoded = object_stream(buf, &container.object, container.stream?, limits, &|_| None)?;
            member(&decoded, num, index, limits, &mut Vec::new())
        }
        _ => None,
    }
}

fn integer_at(buf: &[u8], xref: &Xref, reference: &Object, limits: &Limits) -> Option<i64> {
    resolve_stored(buf, xref, reference, limits)?.integer()
}

fn location(buffer: Buffer) -> Vec<Location> {
    match buffer {
        Buffer::File | Buffer::Given(_) => Vec::new(),
        Buffer::ObjectStream(num) => vec![Location::Object(num, 0)],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file::test_pdf::{classic, object_stream, with_xref_stream};

    fn open(buf: &[u8]) -> Document {
        Document::open(buf, &Limits::default()).unwrap()
    }

    fn ids(doc: &Document) -> Vec<&'static str> {
        doc.findings().iter().map(|f| f.check.id).collect()
    }

    #[test]
    fn stream_data_is_decoded_on_request() {
        let doc = open(&classic(
            &[
                (1, b"<< /A 2 0 R /B 3 0 R /C 4 0 R /D 6 0 R >>"),
                (2, b"<< /Length 5 0 R /Filter 7 0 R >>\nstream\n6869>\nendstream"),
                (3, b"<< /Length 4 /Filter /DCTDecode >>\nstream\nJPEG\nendstream"),
                (4, b"<< /Length 2 /Filter /ASCIIHexDecode >>\nstream\nzz\nendstream"),
                (5, b"5"),
                (6, b"<< /Length 2 >>"),
                (7, b"/ASCIIHexDecode"),
            ],
            "<< /Size SIZE /Root 1 0 R >>",
        ));
        assert_eq!(doc.stream_data(2).as_deref(), Some(b"hi".as_slice()));
        assert_eq!(doc.stream_data(3), None, "an image filter stays encoded");
        assert_eq!(doc.image_data(3).as_deref(), Some(b"JPEG".as_slice()));
        assert_eq!(doc.image_data(2), None, "no image filter");
        assert_eq!(doc.image_data(9), None);
        assert_eq!(doc.stream_data(4), None, "data the filter cannot decode");
        assert_eq!(doc.stream_data(6), None, "not a stream");
        assert_eq!(doc.stream_data(9), None, "not read");
        assert_eq!(doc.trailer().get(b"Size").and_then(Object::integer), Some(8));
        let cache = doc.cache.lock().unwrap();
        assert_eq!(
            cache.streams.get(&4),
            Some(&Some((Decoded::Plain(Vec::new()), false))),
            "a failure is kept too"
        );
        assert_eq!(cache.bytes, 6, "hi and JPEG");
    }

    #[test]
    fn a_lenient_document_reads_past_damage() {
        let bytes = classic(
            &[
                (1, b"<< /A 2 0 R /B 3 0 R /C <41x4> >>"),
                (2, b"<< /Length 6 /Filter /ASCIIHexDecode >>\nstream\n6869zz\nendstream"),
                (
                    3,
                    b"<< /Length 4 /Filter [/ASCIIHexDecode /DCTDecode] >>\nstream\n6869\nendstream",
                ),
            ],
            "<< /Size SIZE /Root 1 0 R >>",
        );
        let strict = open(&bytes);
        assert_eq!((strict.stream_data(2), strict.image_data(3)), (None, None));
        assert_eq!(strict.object(1), None);
        let lenient = Limits {
            lenient: true,
            ..Limits::default()
        };
        let doc = Document::open(&bytes, &lenient).unwrap();
        assert!(doc.limits().lenient);
        assert_eq!(doc.stream_data(2).as_deref(), Some(b"hi".as_slice()));
        assert_eq!(doc.image_data(3).as_deref(), Some(b"hi".as_slice()));
        let hex = doc.catalog().and_then(|c| c.get(b"C")).map(|c| c.value.clone());
        let form = Form::Hex { odd: false, bad: true };
        assert_eq!(hex, Some(Value::String(b"A@".to_vec(), form)));
    }

    #[test]
    fn a_lenient_document_frames_objects_as_verapdf_does() {
        let data = |body: &'static [u8]| {
            let bytes = classic(&[(1, b"<< >>"), (2, body)], "<< /Size SIZE /Root 1 0 R >>");
            assert!(Document::open_all(&bytes, &Limits::default()).unwrap().damaged());
            let lenient = Limits {
                lenient: true,
                ..Limits::default()
            };
            let doc = Document::open_all(&bytes, &lenient).unwrap();
            let value = doc.object(2).map(|o| o.value == Value::Null);
            (value, doc.stream_data(2).as_deref().map(<[u8]>::to_vec))
        };
        let stream = |data: &[u8]| (Some(false), Some(data.to_vec()));
        // A length that does not reach `endstream`, or none: the first `endstream` ends the data, less its end of line.
        assert_eq!(data(b"<< /Length 1 >>\nstream\r\nabc\r\nendstream"), stream(b"abc"));
        assert_eq!(data(b"<< >>\nstream\nabc\nendstream"), stream(b"abc"));
        assert_eq!(data(b"<< /Length 1 0 R >>\nstream\nabc\nendstream"), stream(b"abc"));
        assert_eq!(
            data(b"<< /Length 99999 >>\nstream abcendstreamx endstream"),
            stream(b" abcendstreamx ")
        );
        assert_eq!(data(b"<< /Length 3 >>\nstream\nabc"), (None, None));
        // Nothing between `obj` and `endobj` is null, and `endobj` is not missed.
        assert_eq!(data(b""), (Some(true), None));
        assert_eq!(data(b"5 6"), (Some(false), None));
        assert_eq!(data(b"<< >> foo"), (Some(false), None));
        assert_eq!(data(b"(never closed"), (None, None));
    }

    #[test]
    fn a_lenient_document_finds_objects_as_verapdf_does() {
        let lenient = Limits {
            lenient: true,
            ..Limits::default()
        };
        // An entry at the start of the file is no object, and one at its end has nothing to read.
        let bytes = classic(&[(1, b"<< >>"), (2, b"5"), (3, b"6")], "<< /Size SIZE /Root 1 0 R >>");
        let text = String::from_utf8(bytes).unwrap();
        let at = |n: usize| format!("{:010} 00000 n", text.find(&format!("\n{n} 0 obj")).unwrap() + 1);
        let end = format!("{:010} 00000 n", text.len());
        let moved = text.replace(&at(2), "0000000000 00000 n").replace(&at(3), &end) + "3 0 obj";
        let doc = Document::open_all(moved.as_bytes(), &lenient).unwrap();
        assert_eq!(
            (doc.object(1).is_some(), doc.object(2), doc.object(3)),
            (true, None, None)
        );
        assert_eq!((doc.stream_spacing(1), doc.stream_spacing(2)), (None, None));
        // A member is looked for by its number, wherever its stream lists it.
        let members = object_stream(&[(3, "5"), (2, "6")]);
        let file = with_xref_stream(
            &[(1, b"<< >>"), (4, &members)],
            &[(2, 4, 0), (3, 4, 1), (6, 4, 2)],
            5,
            "/Root 1 0 R",
        );
        let doc = Document::open_all(&file, &lenient).unwrap();
        let value = |n| doc.object(n).and_then(Object::integer);
        assert_eq!((value(2), value(3), value(6)), (Some(6), Some(5), None));
    }

    #[test]
    fn a_full_cache_decodes_afresh() {
        let doc = open(&classic(
            &[
                (1, b"<< /A 2 0 R >>"),
                (2, b"<< /Length 5 /Filter /ASCIIHexDecode >>\nstream\n6869>\nendstream"),
            ],
            "<< /Size SIZE /Root 1 0 R >>",
        ));
        doc.cache.lock().unwrap().bytes = CACHE_BYTES - 1;
        assert_eq!(doc.stream_data(2).as_deref(), Some(b"hi".as_slice()));
        assert_eq!(doc.stream_data(2).as_deref(), Some(b"hi".as_slice()));
        assert!(
            doc.cache.lock().unwrap().streams.is_empty(),
            "over the budget, nothing is kept"
        );
    }

    #[test]
    fn the_walk_reads_everything_reachable_once() {
        let buf = classic(
            &[
                (1, b"<< /Type /Catalog /Pages 2 0 R /Again 2 0 R >>"),
                (2, b"<< /Kids [3 0 R] >>"),
                (3, b"<< /Parent 2 0 R >>"),
                (4, b"(unreachable)"),
            ],
            "<< /Size SIZE /Root 1 0 R >>",
        );
        let doc = open(&buf);
        assert_eq!(doc.slots.keys().copied().collect::<Vec<_>>(), [1, 2, 3]);
        assert!(!doc.damaged());
        assert_eq!(doc.findings(), []);
        assert!(matches!(
            doc.slots.get(&1),
            Some(Slot::Loaded {
                buffer: Buffer::File,
                stream: None,
                ..
            })
        ));
    }

    #[test]
    fn a_refused_file_says_why() {
        let refusal = Document::open(b"%PDF-1.7", &Limits::default()).err().unwrap();
        assert_eq!(refusal.check.id, "file.startxref");
    }

    #[test]
    fn dangling_references_read_as_null_with_a_reason() {
        let buf = classic(
            &[(1, b"<< /A 9 0 R /B 2 0 R /C 3 5 R /D 50 0 R >>"), (3, b"1")],
            "<< /Size SIZE /Root 1 0 R >>",
        );
        let doc = open(&buf);
        let mut found = doc.dangling.clone();
        found.sort_unstable_by_key(|(num, generation, _)| (*num, *generation));
        assert_eq!(
            found,
            [
                (2, 0, Dangling::Free),
                (3, 5, Dangling::Generation(0)),
                (9, 0, Dangling::BeyondSize),
                (50, 0, Dangling::BeyondSize)
            ]
        );
        assert_eq!(ids(&doc), ["object.dangling-reference"; 4]);
        // Without a usable /Size, a number the sections do not list is "not listed".
        let doc = open(&classic(&[(1, b"<< /A 9 0 R >>")], "<< /Root 1 0 R >>"));
        assert_eq!(doc.dangling, [(9, 0, Dangling::NotListed)]);
        let messages: Vec<String> = doc.findings().into_iter().map(|f| f.message).collect();
        assert!(
            messages[0].contains("no cross-reference section lists it"),
            "{messages:?}"
        );
    }

    #[test]
    fn every_dangling_reason_has_words() {
        let mut doc = open(&classic(&[(1, b"<< >>")], "<< /Size SIZE /Root 1 0 R >>"));
        doc.dangling = vec![
            (1, 0, Dangling::NotListed),
            (1, 0, Dangling::BeyondSize),
            (1, 0, Dangling::Free),
            (1, 0, Dangling::Generation(2)),
        ];
        let messages: Vec<String> = doc.findings().into_iter().map(|f| f.message).collect();
        assert!(messages[3].ends_with("the object has generation 2"), "{messages:?}");
    }

    #[test]
    fn a_damaged_object_is_a_gap_the_walk_goes_around() {
        let buf = classic(
            &[(1, b"<< /A 2 0 R /B 3 0 R >>"), (2, b"[1"), (3, b"(fine)")],
            "<< /Size SIZE /Root 1 0 R >>",
        );
        let doc = open(&buf);
        assert!(doc.damaged());
        assert!(matches!(
            doc.slots.get(&2),
            Some(Slot::Damaged(ObjectDamage::Syntax(_)))
        ));
        assert!(matches!(doc.slots.get(&3), Some(Slot::Loaded { .. })));
        assert_eq!(ids(&doc), ["object.damaged"]);
        // An entry pointing at another object's number is damage too.
        let swapped = String::from_utf8(buf).unwrap().replacen("3 0 obj", "7 0 obj", 1);
        assert!(matches!(
            open(swapped.as_bytes()).slots.get(&3),
            Some(Slot::Damaged(ObjectDamage::Header(_)))
        ));
    }

    #[test]
    fn syntax_notes_are_findings_with_their_buffer() {
        let buf = classic(&[(1, b"<< /A <414> /A 1 >>")], "<< /Size SIZE /Root 1 0 R >>");
        assert_eq!(ids(&open(&buf)), ["syntax.hex-digits", "syntax.duplicate-key"]);
        assert_eq!(location(Buffer::ObjectStream(4)), [Location::Object(4, 0)]);
    }

    #[test]
    fn an_indirect_length_is_followed() {
        let buf = classic(
            &[
                (1, b"<< /S 2 0 R >>"),
                (2, b"<< /Length 3 0 R >>\nstream\nabc\nendstream"),
                (3, b"3"),
            ],
            "<< /Size SIZE /Root 1 0 R >>",
        );
        let doc = open(&buf);
        assert!(
            matches!(doc.slots.get(&2), Some(Slot::Loaded { stream: Some(_), .. })),
            "{:?}",
            doc.slots.get(&2)
        );
        // A /Length that names a stream, a missing object or a compressed one cannot be followed.
        for target in [&b"<< /Length 1 >>\nstream\nx\nendstream"[..], b"(not a number)"] {
            let buf = classic(
                &[
                    (1, b"<< /S 2 0 R >>"),
                    (2, b"<< /Length 3 0 R >>\nstream\nabc\nendstream"),
                    (3, target),
                ],
                "<< /Size SIZE /Root 1 0 R >>",
            );
            assert!(matches!(
                open(&buf).slots.get(&2),
                Some(Slot::Damaged(ObjectDamage::Length(_)))
            ));
        }
        let buf = classic(
            &[
                (1, b"<< /S 2 0 R >>"),
                (2, b"<< /Length 9 0 R >>\nstream\nabc\nendstream"),
            ],
            "<< /Size SIZE /Root 1 0 R >>",
        );
        assert!(matches!(
            open(&buf).slots.get(&2),
            Some(Slot::Damaged(ObjectDamage::Length(_)))
        ));
        let buf = classic(
            &[
                (1, b"<< /S 2 0 R >>"),
                (2, b"<< /Length 3 1 R >>\nstream\nabc\nendstream"),
                (3, b"3"),
            ],
            "<< /Size SIZE /Root 1 0 R >>",
        );
        assert!(matches!(
            open(&buf).slots.get(&2),
            Some(Slot::Damaged(ObjectDamage::Length(_)))
        ));
    }

    #[test]
    fn compressed_objects() {
        let stm = object_stream(&[(2, "<< /In 3 0 R >>"), (3, "(three)")]);
        let buf = with_xref_stream(
            &[(1, b"<< /Type /Catalog /P 2 0 R >>"), (5, &stm)],
            &[(2, 5, 0), (3, 5, 1)],
            6,
            "/Root 1 0 R",
        );
        let doc = open(&buf);
        assert!(!doc.damaged(), "{:?}", doc.slots);
        assert!(matches!(
            doc.slots.get(&3),
            Some(Slot::Loaded {
                buffer: Buffer::ObjectStream(5),
                ..
            })
        ));
        assert_eq!(doc.findings(), []);
        let wrong_generation = with_xref_stream(&[(1, b"<< /P 2 1 R >>"), (5, &stm)], &[(2, 5, 0)], 6, "/Root 1 0 R");
        assert_eq!(open(&wrong_generation).dangling, [(2, 1, Dangling::Generation(0))]);
    }

    fn object_stream_damage(stream: &[u8], compressed: &[(u32, u32, u16)]) -> Option<ObjectDamage> {
        let buf = with_xref_stream(&[(1, b"<< /P 2 0 R >>"), (5, stream)], compressed, 6, "/Root 1 0 R");
        match open(&buf).slots.get(&2) {
            Some(Slot::Damaged(d)) => Some(*d),
            _ => None,
        }
    }

    #[test]
    fn a_broken_object_stream_leaves_its_objects_as_gaps() {
        let good = object_stream(&[(2, "1")]);
        let damaged = Some(ObjectDamage::ObjectStream(5));
        assert_eq!(object_stream_damage(&good, &[(2, 5, 0)]), None);
        assert_eq!(object_stream_damage(&good, &[(2, 5, 1)]), damaged);
        assert_eq!(
            object_stream_damage(&good, &[(2, 7, 0)]),
            Some(ObjectDamage::ObjectStream(7))
        );
        let text = String::from_utf8(good.clone()).unwrap();
        for broken in [
            text.replace("/Type /ObjStm", "/Type /Other"),
            text.replace("/N 1", "/N x"),
            text.replace("/N 1", "/N 0"),
            text.replace("/N 1", "/N -1"),
            text.replace("2 0 1", "4 0 1"),
            text.replace("2 0 1", "2 -1 1"),
            text.replace("/First 4", "/First 2"),
            text.replace("/Length", "/Filter /FlateDecode /Length"),
            text.replace("2 0 1", "2 0 ]"),
        ] {
            assert_eq!(
                object_stream_damage(broken.as_bytes(), &[(2, 5, 0)]),
                damaged,
                "{broken}"
            );
        }
        assert_eq!(object_stream_damage(b"(not a stream)", &[(2, 5, 0)]), damaged);
        // The object stream itself stored with another generation, or compressed, cannot hold objects.
        let buf = with_xref_stream(&[(1, b"<< /P 2 0 R >>")], &[(2, 5, 0), (5, 7, 0)], 6, "/Root 1 0 R");
        assert!(matches!(
            open(&buf).slots.get(&2),
            Some(Slot::Damaged(ObjectDamage::ObjectStream(5)))
        ));
        let second = with_xref_stream(
            &[
                (1, b"<< /P 2 0 R /Q 3 0 R >>"),
                (5, &object_stream(&[(2, "1"), (3, "2")])),
            ],
            &[(2, 5, 0), (3, 5, 1)],
            6,
            "/Root 1 0 R",
        );
        assert!(!open(&second).damaged());
    }

    #[test]
    fn an_object_stream_may_name_its_filter_by_reference_and_carry_notes() {
        let data = b"2 0 <414>";
        let zipped = miniz_oxide::deflate::compress_to_vec_zlib(data, 6);
        let mut stm = format!(
            "<< /Type /ObjStm /N 1 /First 4 /Filter 8 0 R /Length {} >>\nstream\n",
            zipped.len()
        )
        .into_bytes();
        stm.extend(&zipped);
        stm.extend(b"\nendstream");
        let buf = with_xref_stream(
            &[(1, b"<< /P 2 0 R >>"), (5, &stm), (8, b"/FlateDecode")],
            &[(2, 5, 0)],
            6,
            "/Root 1 0 R",
        );
        let doc = open(&buf);
        assert!(matches!(
            doc.slots.get(&2),
            Some(Slot::Loaded {
                buffer: Buffer::ObjectStream(5),
                ..
            })
        ));
        let findings = doc.findings();
        assert_eq!(
            findings.iter().map(|f| f.check.id).collect::<Vec<_>>(),
            ["syntax.hex-digits"]
        );
        assert_eq!(findings[0].chain, [Location::Object(5, 0), Location::Offset(4)]);
    }

    #[test]
    fn a_damaged_object_stream_is_reported_once_per_object() {
        let buf = with_xref_stream(
            &[
                (1, b"<< /P 2 0 R >>"),
                (5, b"<< /Type /ObjStm /N 1 /First 4 /Length 99 >>\nstream\nx\nendstream"),
            ],
            &[(2, 5, 0)],
            6,
            "/Root 1 0 R",
        );
        let doc = open(&buf);
        assert!(doc.damaged());
        assert_eq!(ids(&doc), ["object.damaged", "object.damaged"]);
    }

    #[test]
    fn more_ways_a_length_or_an_object_stream_fails() {
        let length = |target: &[u8], length: &[u8]| {
            let body = [&b"<< /Length "[..], length, b" >>\nstream\nabc\nendstream"].concat();
            let buf = classic(
                &[(1, b"<< /S 2 0 R >>"), (2, &body), (3, target)],
                "<< /Size SIZE /Root 1 0 R >>",
            );
            matches!(open(&buf).slots.get(&2), Some(Slot::Damaged(ObjectDamage::Length(_))))
        };
        assert!(length(b"3", b"(3)"));
        assert!(length(b"[3", b"3 0 R"));
        assert!(!length(b"3", b"3 0 R"));
        let text = String::from_utf8(object_stream(&[(2, "1")])).unwrap();
        assert_eq!(
            object_stream_damage(text.replace("/First 4", "").as_bytes(), &[(2, 5, 0)]),
            Some(ObjectDamage::ObjectStream(5))
        );
    }

    #[test]
    fn an_unknown_filter_is_a_finding_wherever_it_is() {
        let doc = open(&classic(
            &[
                (1, b"<< /A 2 0 R /B 3 0 R >>"),
                (2, b"<< /Filter /Rot13 /Length 1 >>\nstream\nx\nendstream"),
                (3, b"<< /Filter [/FlateDecode 4 0 R] /Length 1 >>\nstream\nx\nendstream"),
                (4, b"/Nope"),
            ],
            "<< /Size SIZE /Root 1 0 R >>",
        ));
        assert_eq!(ids(&doc), ["stream.filter", "stream.filter"]);
    }

    #[test]
    fn an_invalid_entry_is_a_gap_when_referred_to() {
        let text = String::from_utf8(classic(
            &[(1, b"<< /A 2 0 R >>"), (2, b"1")],
            "<< /Size SIZE /Root 1 0 R >>",
        ))
        .unwrap();
        let at = text.find("2 0 obj").unwrap();
        let broken = text.replacen(&format!("{at:010} 00000 n"), &format!("{at:010} 65536 n"), 1);
        let doc = open(broken.as_bytes());
        assert!(matches!(doc.slots.get(&2), Some(Slot::Damaged(ObjectDamage::Entry))));
    }

    #[test]
    fn a_length_may_be_stored_in_an_object_stream() {
        let stm = object_stream(&[(3, "3")]);
        let body: &[u8] = b"<< /Length 3 0 R >>\nstream\nabc\nendstream";
        let buf = with_xref_stream(
            &[(1, b"<< /S 2 0 R >>"), (2, body), (5, &stm)],
            &[(3, 5, 0)],
            6,
            "/Root 1 0 R",
        );
        let doc = open(&buf);
        assert!(
            matches!(doc.slots.get(&2), Some(Slot::Loaded { stream: Some(_), .. })),
            "{:?}",
            doc.slots.get(&2)
        );
        // A compressed /Length that names a generation other than 0, or whose container is itself compressed, is not
        // followed.
        let wrong = with_xref_stream(
            &[
                (1, b"<< /S 2 0 R >>"),
                (2, b"<< /Length 3 1 R >>\nstream\nabc\nendstream"),
                (5, &stm),
            ],
            &[(3, 5, 0)],
            6,
            "/Root 1 0 R",
        );
        assert!(matches!(
            open(&wrong).slots.get(&2),
            Some(Slot::Damaged(ObjectDamage::Length(_)))
        ));
        let nested = with_xref_stream(
            &[(1, b"<< /S 2 0 R >>"), (2, body)],
            &[(3, 5, 0), (5, 7, 0)],
            6,
            "/Root 1 0 R",
        );
        assert!(matches!(
            open(&nested).slots.get(&2),
            Some(Slot::Damaged(ObjectDamage::Length(_)))
        ));
        let gone = with_xref_stream(
            &[(1, b"<< /S 2 0 R >>"), (2, body), (5, b"(not a stream)")],
            &[(3, 5, 0)],
            6,
            "/Root 1 0 R",
        );
        assert!(matches!(
            open(&gone).slots.get(&2),
            Some(Slot::Damaged(ObjectDamage::Length(_)))
        ));
    }

    #[test]
    fn a_length_whose_object_stream_is_unreadable_or_not_one() {
        let body: &[u8] = b"<< /Length 3 0 R >>\nstream\nabc\nendstream";
        for container in [&b"[1"[..], b"<< /Type /Other /Length 1 >>\nstream\n3\nendstream"] {
            let buf = with_xref_stream(
                &[(1, b"<< /S 2 0 R >>"), (2, body), (5, container)],
                &[(3, 5, 0)],
                6,
                "/Root 1 0 R",
            );
            assert!(matches!(
                open(&buf).slots.get(&2),
                Some(Slot::Damaged(ObjectDamage::Length(_)))
            ));
        }
    }
}
