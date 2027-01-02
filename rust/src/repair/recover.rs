//! Files that do not open: those whose cross-reference table does not lead to the objects, which are found by reading
//! the file from its start, and those enciphered without a password. Either is written anew, each object in its place,
//! as a file that opens.

use std::collections::{BTreeMap, BTreeSet};

use crate::document::Document;
use crate::file::{self, Entry, Framed, ObjectDamage, Xref};
use crate::filters::Decoded;
use crate::pipeline::Limits;
use crate::repair::Draft;
use crate::syntax::{self, Dict, Mode, Object, Parser, Read, Value};
use crate::writer::{name, real, string};

mod cipher;

/// What was made of a file that did not open.
pub(super) struct Recovered {
    pub(super) file: Vec<u8>,
    /// Whether it was enciphered.
    pub(super) encrypted: bool,
    /// Whether its objects had to be looked for.
    pub(super) searched: bool,
}

impl Recovered {
    /// Say in `draft` how it was done.
    pub(super) fn said(&self, draft: &mut Draft) {
        if self.encrypted {
            draft.note(
                "6.1.3",
                "the encryption is removed, which needed no password, and with it what it did not allow",
            );
        }
        if self.searched {
            draft.note(
                "6.1.4",
                "the objects are found by reading the whole file, as its cross-reference table is damaged",
            );
        }
    }
}

/// Why a file cannot be recovered.
pub(super) enum Failure {
    /// There is nothing to go by.
    Nothing,
    /// It needs a password.
    Password,
    /// It is enciphered in a way that is not the standard's.
    Cipher,
}

/// An object as the file has it: its value, and a stream's data, still filtered.
struct Found {
    object: Object,
    stream: Option<Vec<u8>>,
}

/// Objects by their number, with where they are, and the numbers of those that cannot be read.
type Gathered = (BTreeMap<u32, (usize, Found)>, BTreeSet<u32>);

/// A file whose objects are at these `places`.
struct Source<'a> {
    buf: &'a [u8],
    limits: &'a Limits,
    places: BTreeMap<u32, usize>,
}

impl Source<'_> {
    fn read(&self, at: usize) -> Result<Framed, ObjectDamage> {
        file::framed(self.buf, at, self.limits, &mut Vec::new(), &|object| {
            self.length(object)
        })
    }

    /// A stream's length, when it is an object of its own.
    fn length(&self, object: &Object) -> Option<i64> {
        let Value::Reference(num, _) = object.value else {
            return None;
        };
        let at = *self.places.get(&num)?;
        let framed = file::framed(self.buf, at, self.limits, &mut Vec::new(), &|_| None);
        framed.ok().and_then(|framed| framed.object.integer())
    }

    /// Every object, deciphered with `key`, but for the encryption dictionary, `own`, and what the table is made of. `more`
    /// when there may be objects that nothing says are gone: then those referred to and not there are.
    fn gather(&self, key: Option<&Key>, own: Option<u32>, mut more: bool) -> Gathered {
        let mut objects: BTreeMap<u32, (usize, Found)> = BTreeMap::new();
        let mut lost = BTreeSet::new();
        let mut packed: Vec<(usize, Dict, Vec<u8>)> = Vec::new();
        for (num, at) in &self.places {
            let Ok(framed) = self.read(*at) else {
                lost.insert(*num);
                continue;
            };
            let stated = framed
                .object
                .dict()
                .and_then(|d| d.get(b"Length"))
                .and_then(|o| o.integer().or_else(|| self.length(o)));
            let mut found = Found {
                stream: framed
                    .stream
                    .and_then(|(start, end)| elsewhere(self.buf, start, stated).or(self.buf.get(start..end)))
                    .map(<[u8]>::to_vec),
                object: framed.object,
            };
            let kind = kind(&found.object).unwrap_or_default().to_vec();
            if (kind == b"XRef" && found.stream.is_some()) || own == Some(*num) {
                continue;
            }
            if let Some(key) = key {
                key.open(&mut found, framed.number, framed.generation, &kind);
            }
            let dict = found.object.dict().filter(|_| kind == b"ObjStm");
            match (dict, &found.stream) {
                (Some(dict), Some(data)) => packed.push((*at, dict.clone(), data.clone())),
                _ => {
                    objects.insert(*num, (*at, found));
                }
            }
        }
        // An object in a stream counts where a later one of its number does not.
        for (at, dict, data) in packed {
            let known: BTreeMap<u32, Object> = objects
                .iter()
                .filter(|(_, (_, f))| f.stream.is_none())
                .map(|(n, (_, f))| (*n, f.object.clone()))
                .collect();
            let Some(members) = members(&dict, &data, self.limits, &known) else {
                more = true;
                continue;
            };
            for (num, object) in members {
                if objects.get(&num).is_none_or(|(there, _)| *there < at) {
                    objects.insert(num, (at, Found { object, stream: None }));
                }
            }
        }
        if more {
            for (_, found) in objects.values() {
                referred(&found.object.value, &mut lost);
            }
        }
        (objects, lost)
    }
}

/// The `/Type` of a dictionary.
fn kind(object: &Object) -> Option<&[u8]> {
    object.dict().and_then(|dict| dict.get(b"Type")).and_then(Object::name)
}

/// Recover the file in `buf`, looking for its objects when its table does not lead to them, or `search`.
pub(super) fn recover(buf: &[u8], limits: &Limits, search: bool) -> Result<Recovered, Failure> {
    let limits = &Limits {
        lenient: true,
        ..*limits
    };
    let listed = if search { None } else { file::read(buf, limits).ok() };
    let searched = listed.is_none();
    let (places, trailer) = listed.map_or_else(|| look(buf, limits), |xref| listing(&xref));
    let source = Source { buf, limits, places };
    let encrypt = trailer.get(b"Encrypt");
    let own = encrypt.and_then(Object::reference);
    let listed = own.and_then(|num| source.places.get(&num));
    let listed = listed.and_then(|at| source.read(*at).ok()).map(|framed| framed.object);
    let dict = match own {
        None => encrypt,
        Some(_) => listed.as_ref(),
    };
    let key = match encrypt {
        None => None,
        Some(_) => Some(Key::of(dict.and_then(Object::dict).ok_or(Failure::Cipher)?, &trailer)?),
    };
    let (objects, lost) = source.gather(key.as_ref(), own, searched);
    let of_kind = |kind: &[u8]| {
        let mut all = objects.iter().rev();
        all.find(|(_, (_, found))| self::kind(&found.object) == Some(kind))
            .map(|(num, _)| *num)
    };
    let root = match trailer.get(b"Root").map(|root| &root.value) {
        Some(Value::Reference(num, _)) if objects.get(num).is_some_and(|(_, f)| f.object.dict().is_some()) => {
            Some(*num)
        }
        _ => of_kind(b"Catalog"),
    };
    let root = root.ok_or(Failure::Nothing)?;
    Ok(Recovered {
        file: written(&objects, &lost, root, &trailer),
        encrypted: key.is_some(),
        searched,
    })
}

/// The data of a stream of `buf` that readers find elsewhere than at `start`, where the file is read as veraPDF does it:
/// after spaces between `stream` and the end of its line, `length` bytes long.
pub(super) fn elsewhere(buf: &[u8], start: usize, length: Option<i64>) -> Option<&[u8]> {
    let data = buf.get(start..).unwrap_or_default();
    let blanks = data.iter().take_while(|b| matches!(b, b' ' | b'\t')).count();
    let data = data.get(blanks..).filter(|_| blanks > 0)?;
    let data = data.strip_prefix(b"\r\n").or_else(|| data.strip_prefix(b"\n"))?;
    let length = length.and_then(|length| usize::try_from(length).ok());
    let (data, after) = length.and_then(|length| data.split_at_checked(length))?;
    after.trim_ascii_start().starts_with(b"endstream").then_some(data)
}

/// Where the objects are, by the table.
fn listing(xref: &Xref) -> (BTreeMap<u32, usize>, Dict) {
    let place = |(num, entry): (&u32, &Entry)| match entry {
        Entry::Direct { offset, .. } if *offset > 0 => Some((*num, xref.header.saturating_add(*offset))),
        _ => None,
    };
    (xref.entries.iter().filter_map(place).collect(), xref.trailer.clone())
}

/// Whether the table of `buf` leads, for an object of `doc`, to one of another number.
pub(super) fn misleads(buf: &[u8], limits: &Limits, doc: &Document) -> bool {
    let places = file::read(buf, limits).map_or_default(|xref| listing(&xref).0);
    let number = |at: usize| {
        let text = buf.get(at..).unwrap_or_default().trim_ascii_start();
        let digits = text.iter().take_while(|b| b.is_ascii_digit()).count();
        let digits = String::from_utf8_lossy(text.get(..digits).unwrap_or_default());
        digits.parse::<u32>().ok()
    };
    let is_other = |(num, at): (&u32, &usize)| number(*at).is_some_and(|there| there != *num);
    places
        .iter()
        .any(|(num, at)| is_other((num, at)) && doc.object(*num).is_some())
}

/// Where the objects are, and what the trailers say, by reading all of `buf`: of two with one number the later counts.
fn look(buf: &[u8], limits: &Limits) -> (BTreeMap<u32, usize>, Dict) {
    let is_number = |b: &u8| b.is_ascii_digit();
    let mut places = BTreeMap::new();
    let mut trailer = Dict::default();
    let mut add = |dict: &Dict| {
        for key in [b"Root".as_slice(), b"Info", b"ID", b"Encrypt"] {
            if let Some(value) = dict.get(key) {
                trailer.set(key, value.clone());
            }
        }
    };
    let mut at = 0;
    while let Some(rest) = buf.get(at..).filter(|rest| !rest.is_empty()) {
        if rest.starts_with(b"trailer") {
            let mut parser = Parser::new(buf, at + 7, Mode::Objects, limits.nesting).lenient(true);
            if let Ok(Read::Value(object)) = syntax::read(&mut parser, &mut Vec::new())
                && let Some(dict) = object.dict()
            {
                add(dict);
            }
            at += 7;
            continue;
        }
        let digits = rest.iter().take_while(|b| is_number(b)).count();
        if digits == 0 {
            at += 1;
            continue;
        }
        // `n g obj`, looked at closely only when it can be one.
        let after = rest.get(digits..).unwrap_or_default();
        let near = after.get(..24).unwrap_or(after);
        let framed = near
            .windows(3)
            .any(|w| w == b"obj")
            .then(|| file::framed(buf, at, limits, &mut Vec::new(), &|_| None));
        match framed {
            Some(Ok(framed)) => {
                places.insert(framed.number, at);
                framed
                    .object
                    .dict()
                    .filter(|_| kind(&framed.object) == Some(b"XRef"))
                    .map(&mut add);
                at = framed.stream.map_or(framed.object.end, |(_, end)| end).max(at + digits);
            }
            Some(Err(damage)) => {
                // One that can be read counts, whichever comes later.
                let num = std::str::from_utf8(rest.get(..digits).unwrap_or_default())
                    .ok()
                    .and_then(|n| n.parse().ok());
                if let (false, Some(num)) = (matches!(damage, ObjectDamage::Header(_)), num) {
                    places.entry(num).or_insert(at);
                }
                at += digits;
            }
            None => at += digits,
        }
    }
    (places, trailer)
}

/// The objects in an object stream.
fn members(dict: &Dict, data: &[u8], limits: &Limits, known: &BTreeMap<u32, Object>) -> Option<Vec<(u32, Object)>> {
    let resolve = |object: &Object| match object.value {
        Value::Reference(num, _) => known.get(&num).cloned(),
        _ => Some(object.clone()),
    };
    let number = |key: &[u8]| {
        let number = dict.get(key).and_then(&resolve).and_then(|value| value.integer());
        number.and_then(|number| usize::try_from(number).ok())
    };
    let (count, first) = number(b"N").zip(number(b"First"))?;
    let decoded = file::salvage(data, dict, (0, data.len()), limits, &resolve)?.0;
    let Decoded::Plain(data) = decoded else { return None };
    let parser = |at: usize| Parser::new(&data, at, Mode::Objects, limits.nesting).lenient(true);
    let mut header = parser(0);
    let value = |parser: &mut Parser<'_>| match syntax::read(parser, &mut Vec::new()) {
        Ok(Read::Value(object)) => Some(object),
        _ => None,
    };
    let integers = std::iter::from_fn(|| value(&mut header)?.integer());
    let integers: Vec<i64> = integers.take(count.saturating_mul(2)).collect();
    let member = |pair: &[i64; 2]| {
        let num = u32::try_from(pair[0]).ok();
        let at = usize::try_from(pair[1]).ok().map(|at| first.saturating_add(at));
        num.zip(at.and_then(|at| value(&mut parser(at))))
    };
    Some(integers.as_chunks().0.iter().filter_map(member).collect())
}

/// Add the numbers `value` refers to.
fn referred(value: &Value, out: &mut BTreeSet<u32>) {
    match value {
        Value::Reference(num, _) => {
            out.insert(*num);
        }
        Value::Array(items) => items.iter().for_each(|item| referred(&item.value, out)),
        Value::Dict(dict) => dict.entries().iter().for_each(|(_, item)| referred(&item.value, out)),
        _ => {}
    }
}

/// A file of these objects, each under its number. Those that are `lost` are listed and not there, which whoever meets a
/// reference to one will notice.
fn written(objects: &BTreeMap<u32, (usize, Found)>, lost: &BTreeSet<u32>, root: u32, trailer: &Dict) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut table = b"xref\n0 1\n0000000000 65535 f \n".to_vec();
    for (num, (_, found)) in objects {
        table.extend(format!("{num} 1\n{:010} 00000 n \n", out.len()).as_bytes());
        out.extend(format!("{num} 0 obj\n").as_bytes());
        match (&found.object.value, &found.stream) {
            (Value::Dict(dict), Some(data)) => {
                let mut dict = dict.clone();
                dict.set(b"Length", Value::Integer(i64::try_from(data.len()).unwrap_or(0)).into());
                put(&Value::Dict(dict), &mut out);
                out.extend(b"\nstream\n");
                out.extend(data);
                out.extend(b"\nendstream");
            }
            (value, _) => put(value, &mut out),
        }
        out.extend(b"\nendobj\n");
    }
    let start = out.len();
    for num in lost.iter().filter(|num| !objects.contains_key(num)) {
        table.extend(format!("{num} 1\n{start:010} 00000 n \n").as_bytes());
    }
    out.extend(table);
    let mut dict = Dict::default();
    dict.set(
        b"Size",
        Value::Integer(objects.keys().chain(lost).max().map_or(0, |n| i64::from(*n) + 1)).into(),
    );
    dict.set(b"Root", Value::Reference(root, 0).into());
    for key in [b"Info".as_slice(), b"ID"] {
        if let Some(value) = trailer.get(key) {
            dict.set(key, value.clone());
        }
    }
    out.extend(b"trailer\n");
    put(&Value::Dict(dict), &mut out);
    out.extend(format!("\nstartxref\n{start}\n%%EOF\n").as_bytes());
    out
}

/// Write `value`, whose references keep their numbers.
fn put(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Null => out.extend(b"null"),
        Value::Bool(b) => out.extend(b.to_string().as_bytes()),
        Value::Integer(n) => out.extend(n.to_string().as_bytes()),
        Value::Real(r) => out.extend(real(*r).as_bytes()),
        Value::Name(bytes) => out.extend(name(bytes)),
        Value::String(bytes, _) => out.extend(string(bytes)),
        Value::Reference(num, _) => out.extend(format!("{num} 0 R").as_bytes()),
        Value::Array(items) => {
            out.push(b'[');
            for item in items {
                put(&item.value, out);
                out.push(b' ');
            }
            out.push(b']');
        }
        Value::Dict(dict) => {
            out.extend(b"<<");
            for (key, item) in dict.entries() {
                out.extend(name(key));
                out.push(b' ');
                put(&item.value, out);
            }
            out.extend(b">>");
        }
    }
}

/// How something in the file is enciphered.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Method {
    Plain,
    Rc4,
    /// With a key made for each object, or, of 32 bytes, with the file's own.
    Aes,
}

/// What an enciphered file is read with.
struct Key {
    bytes: Vec<u8>,
    strings: Method,
    streams: Method,
    /// Whether the metadata is enciphered too.
    metadata: bool,
}

/// What passwords are filled up with (7.6.4.3.2): all there is of the empty one.
const PADDING: [u8; 32] = *b"\x28\xBF\x4E\x5E\x4E\x75\x8A\x41\x64\x00\x4E\x56\xFF\xFA\x01\x08\
\x2E\x2E\x00\xB6\xD0\x68\x3E\x80\x2F\x0C\xA9\xFE\x64\x53\x69\x7A";

impl Key {
    /// The key to a file that opens without a password, from its `/Encrypt` dictionary.
    fn of(dict: &Dict, trailer: &Dict) -> Result<Self, Failure> {
        let int = |key: &[u8]| dict.get(key).and_then(Object::integer);
        let text = |key: &[u8]| dict.get(key).map_or_default(bytes);
        if dict.get(b"Filter").and_then(Object::name) != Some(b"Standard") {
            return Err(Failure::Cipher);
        }
        let (version, revision) = (int(b"V").unwrap_or(0), int(b"R").unwrap_or(0));
        let method = |key: &[u8]| {
            let named = dict.get(key).and_then(Object::name).filter(|name| *name != b"Identity");
            let Some(named) = named else { return Some(Method::Plain) };
            let within =
                |dict: Option<&Object>, key: &[u8]| dict.and_then(Object::dict).and_then(|dict| dict.get(key).cloned());
            let filter = within(dict.get(b"CF"), named);
            match within(filter.as_ref(), b"CFM").as_ref().and_then(Object::name) {
                Some(b"V2") => Some(Method::Rc4),
                Some(b"AESV2" | b"AESV3") => Some(Method::Aes),
                Some(b"None") => Some(Method::Plain),
                _ => None,
            }
        };
        let (strings, streams) = match version {
            1 | 2 => (Method::Rc4, Method::Rc4),
            4 | 5 => method(b"StrF").zip(method(b"StmF")).ok_or(Failure::Cipher)?,
            _ => return Err(Failure::Cipher),
        };
        let metadata = dict
            .get(b"EncryptMetadata")
            .is_none_or(|v| v.value != Value::Bool(false));
        let key = if version == 5 {
            let user = text(b"U");
            let part = |from: usize| user.get(from..from + 8).unwrap_or_default();
            let digest = |salt: &[u8]| {
                if revision == 5 {
                    cipher::sha2(256, salt)
                } else {
                    hardened(salt)
                }
            };
            if user.get(..32) != Some(&digest(part(32))) {
                return Err(Failure::Password);
            }
            cipher::Aes::new(&digest(part(40))).decrypt_chain([0; 16], text(b"UE"))
        } else {
            let size = match version {
                1 => 5,
                2 => usize::try_from(int(b"Length").unwrap_or(40) / 8)
                    .unwrap_or(5)
                    .clamp(5, 16),
                _ => 16,
            };
            let first = trailer.get(b"ID").and_then(Object::array).and_then(<[Object]>::first);
            let first = first.map_or_default(bytes);
            let rights = int(b"P").unwrap_or(0).to_le_bytes();
            let mut seed = PADDING.to_vec();
            seed.extend(text(b"O").iter().take(32));
            seed.extend(rights.iter().take(4));
            seed.extend(first);
            if revision >= 4 && !metadata {
                seed.extend([0xFF; 4]);
            }
            let mut key = md5::compute(&seed).0.to_vec();
            key.truncate(size);
            for _ in 0..if revision >= 3 { 50 } else { 0 } {
                key = md5::compute(&key).0.to_vec();
                key.truncate(size);
            }
            let proof = if revision >= 3 {
                let start = md5::compute([&PADDING[..], first].concat()).0.to_vec();
                (0..20).fold(start, |proof, i| {
                    cipher::rc4(&key.iter().map(|b| b ^ i).collect::<Vec<_>>(), &proof)
                })
            } else {
                cipher::rc4(&key, &PADDING)
            };
            if !text(b"U").starts_with(&proof) {
                return Err(Failure::Password);
            }
            key
        };
        Ok(Self {
            bytes: key,
            strings,
            streams,
            metadata,
        })
    }

    /// Decipher all there is of an object whose `/Type` is `kind`.
    fn open(&self, found: &mut Found, num: u32, generation: u16, kind: &[u8]) {
        // The key of an object (7.6.3.2).
        let of = |method: Method| {
            if self.bytes.len() == 32 {
                return self.bytes.clone();
            }
            let mut seed = self.bytes.clone();
            seed.extend(num.to_le_bytes().iter().take(3));
            seed.extend(generation.to_le_bytes());
            if method == Method::Aes {
                seed.extend(b"sAlT");
            }
            let mut key = md5::compute(&seed).0.to_vec();
            key.truncate((self.bytes.len() + 5).min(16));
            key
        };
        let open = |method: Method, data: &[u8]| match method {
            Method::Plain => data.to_vec(),
            Method::Rc4 => cipher::rc4(&of(method), data),
            Method::Aes => cipher::Aes::new(&of(method)).open(data),
        };
        strings(&mut found.object.value, &|data| open(self.strings, data));
        let Some(data) = &mut found.stream else { return };
        // A stream may name another filter for itself; the only one with a meaning of its own is the one that does nothing.
        let filter = found.object.dict().and_then(|dict| dict.get(b"Filter"));
        let filter = filter.map_or_default(|filter| filter.array().unwrap_or(std::slice::from_ref(filter)));
        if filter.first().and_then(Object::name) != Some(b"Crypt") && (self.metadata || kind != b"Metadata") {
            *data = open(self.streams, data);
        }
    }
}

/// The bytes of a string.
fn bytes(object: &Object) -> &[u8] {
    match &object.value {
        Value::String(bytes, _) => bytes,
        _ => &[],
    }
}

/// Change every string in `value`.
fn strings(value: &mut Value, change: &dyn Fn(&[u8]) -> Vec<u8>) {
    match value {
        Value::String(bytes, _) => *bytes = change(bytes),
        Value::Array(items) => items.iter_mut().for_each(|item| strings(&mut item.value, change)),
        Value::Dict(dict) => dict.values_mut().for_each(|item| strings(&mut item.value, change)),
        _ => {}
    }
}

/// The digest of revision 6 for the empty password (7.6.4.3.4, algorithm 2.B).
fn hardened(salt: &[u8]) -> Vec<u8> {
    let mut key = cipher::sha2(256, salt);
    for round in 0_u32.. {
        let (first, start) = key.split_first_chunk::<16>().unwrap_or((&[0; 16], &[]));
        let start = start.first_chunk().copied().unwrap_or_default();
        let sealed = cipher::Aes::new(first).encrypt_chain(start, &key.repeat(64));
        let rest = sealed.iter().take(16).fold(0_u32, |sum, b| sum + u32::from(*b)) % 3;
        key = cipher::sha2([256, 384, 512].into_iter().nth(rest as usize).unwrap_or(256), &sealed);
        if round >= 63 && u32::from(sealed.last().copied().unwrap_or(0)) <= round - 31 {
            break;
        }
    }
    key.truncate(32);
    key
}

/// `tests/fixtures/repair` holds one file enciphered in each way by qpdf: `qpdf --allow-weak-crypto --encrypt "" owner 256
/// --`, and with `40`, `128 --use-aes=n`, `128 --use-aes=y --cleartext-metadata`, `256 --force-R5` and a password.
#[cfg(test)]
mod tests {
    use crate::document::Document;
    use crate::pipeline::Limits;
    use crate::repair::testing::{Made, file, made, options, refused, stream};
    use crate::repair::{Failure, repair};

    const AES_128: &[u8] = include_bytes!("../../../tests/fixtures/repair/aes-128.pdf");
    const RC4_128: &[u8] = include_bytes!("../../../tests/fixtures/repair/rc4-128.pdf");

    const ENCRYPTED: &str = "6.1.3 the encryption is removed";
    const SEARCHED: &str = "6.1.4 the objects are found by reading the whole file";

    /// Whether a stream of the file holds `data`.
    fn holds(made: &Made, data: &[u8]) -> bool {
        let doc = Document::open(&made.file, &Limits::default()).unwrap();
        doc.objects()
            .any(|(num, ..)| doc.stream_data(num).as_deref() == Some(data))
    }

    /// `file` with `from`, which it has, replaced by `to` of the same length.
    fn with(file: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
        assert_eq!(from.len(), to.len());
        let at = file.windows(from.len()).position(|w| w == from).unwrap();
        let mut out = file.to_vec();
        out[at..at + to.len()].copy_from_slice(to);
        out
    }

    fn unreadable(file: &[u8]) -> bool {
        matches!(
            repair(file, &options("2b"), &Limits::default()),
            Err(Failure::Unreadable(_))
        )
    }

    #[test]
    fn a_file_that_needs_no_password_is_deciphered() {
        for file in [
            include_bytes!("../../../tests/fixtures/repair/rc4-40.pdf").as_slice(),
            RC4_128,
            AES_128,
            include_bytes!("../../../tests/fixtures/repair/aes-256.pdf"),
            include_bytes!("../../../tests/fixtures/repair/aes-256-r5.pdf"),
        ] {
            let made = made(file);
            made.did(&[ENCRYPTED])
                .has(&["/Author <416E20617574686F72>", ">A title<"]);
            made.lacks(&["/Encrypt"]);
            assert!(holds(&made, b"0 g 9 9 50 50 re f"));
        }
    }

    #[test]
    fn a_file_that_needs_one_or_is_not_enciphered_as_the_standard_says_is_refused() {
        for file in [
            include_bytes!("../../../tests/fixtures/repair/password.pdf").as_slice(),
            include_bytes!("../../../tests/fixtures/repair/password-256.pdf"),
        ] {
            assert_eq!(refused(file), "the file is encrypted and needs a password to open");
        }
        for (from, to) in [
            ("/Filter /Standard", "/Filter /Strange "),
            ("/V 4", "/V 7"),
            ("/CFM /AESV2", "/CFM /OTHER"),
        ] {
            assert_eq!(
                refused(&with(AES_128, from.as_bytes(), to.as_bytes())),
                "the file is encrypted in a way that is not the standard one"
            );
        }
        let lost = file("", "", &[]);
        let lost = String::from_utf8_lossy(&lost).replace("/Root 1 0 R", "/Root 1 0 R /Encrypt 9 0 R");
        assert_eq!(
            refused(lost.as_bytes()),
            "the file is encrypted in a way that is not the standard one"
        );
    }

    /// Crypt filters that do nothing, and a stream that names one for itself.
    #[test]
    fn what_a_crypt_filter_leaves_alone_is_left_alone() {
        let plain = with(AES_128, b"/CFM /AESV2", b"/CFM /None ");
        assert!(
            repair(&plain, &options("2b"), &Limits::default()).is_err(),
            "read as it is, enciphered"
        );
        // One that deciphers with another cipher than the file was enciphered with.
        assert!(
            repair(
                &with(AES_128, b"/CFM /AESV2", b"/CFM /V2   "),
                &options("2b"),
                &Limits::default()
            )
            .is_err()
        );
        let plain = with(AES_128, b"/StrF /StdCF", b"/StrF /Other");
        assert_eq!(
            refused(&plain),
            "the file is encrypted in a way that is not the standard one"
        );
        let identity = file(
            "",
            "/Contents 4 0 R",
            &[
                &stream("", b"0 0 9 9 re f"),
                b"<< /Filter /Standard /V 4 /R 4 /P -4 /O 5 /U <> /CF << >> >>",
            ],
        );
        let identity = String::from_utf8_lossy(&identity).replace("/Root 1 0 R", "/Root 1 0 R /Encrypt 5 0 R");
        assert_eq!(
            refused(identity.as_bytes()),
            "the file is encrypted and needs a password to open"
        );
    }

    #[test]
    fn objects_are_found_without_a_table() {
        let paint = stream("", b"0 0 9 9 re f");
        let whole = file("", "/Contents 4 0 R", &[&paint, b"12"]);
        let table = whole.windows(4).rposition(|w| w == b"xref").unwrap();
        let start = whole.windows(6).position(|w| w == b"xref\n0").unwrap();
        assert!(table > start);
        // Cut before the table, and with a table that leads nowhere.
        for damaged in [whole[..start].to_vec(), with(&whole, b"xref\n0", b"xxxx\n0")] {
            let made = made(&damaged);
            made.did(&[SEARCHED]);
            assert!(holds(&made, b"0 0 9 9 re f"));
        }
        // A table that leads to the wrong places.
        let moved = [b"%PDF-1.7\n% more here than the table knows\n", &whole[9..]].concat();
        assert!(holds(&made(&moved), b"0 0 9 9 re f"));
        assert!(unreadable(&whole[start..]));
    }

    /// Values of every kind, a stream's length in an object of its own, and what looks like a trailer.
    #[test]
    fn what_is_found_is_as_it_was() {
        let paint = |length: &str| format!("<< /Length {length} >>\nstream\n0 0 9 9 re f\nendstream");
        let whole = |length: &str| {
            let page = "/Contents 4 0 R /Own [null true 1.5 (s) /N 2]";
            let whole = file("", page, &[paint(length).as_bytes(), b"12", b"(none)"]);
            [&with(&whole, b"xref\n0", b"xxxx\n0")[..], b"\ntrailer 12\ntrailer"].concat()
        };
        for length in ["5 0 R", "6 0 R", "9 0 R", "/None"] {
            let made = made(&whole(length));
            made.did(&[SEARCHED]).has(&["/Own [null true 1.5 <73> /N 2]"]);
            assert!(holds(&made, b"0 0 9 9 re f"), "{length}");
        }
    }

    /// An enciphered file with an object its table leads to and that is not there.
    #[test]
    fn what_an_enciphered_file_lacks_is_said() {
        let contents = with(AES_128, b"\n6 0 obj", b"\n6 0 xxx");
        assert_eq!(refused(&contents), "object 6 cannot be read");
        // What the metadata said is lost, and that is said.
        let metadata = with(AES_128, b"\n3 0 obj", b"\n3 0 xxx");
        made(&metadata).did(&["6.6 metadata that cannot be read as XMP is replaced x1"]);
    }

    #[test]
    fn what_a_cut_file_lacks_is_said() {
        let whole = file("", "/Contents 4 0 R", &[&stream("", b"0 0 9 9 re f")]);
        let start = whole.windows(7).position(|w| w == b"4 0 obj").unwrap();
        assert_eq!(refused(&whole[..start]), "object 4 cannot be read");
        // Of two objects with one number the one that can be read counts.
        let twice = [&whole[..], b"\n4 0 obj << /Length 9 >> stream\nnever"].concat();
        let cut = with(&twice, b"xref\n0", b"xxxx\n0");
        assert!(holds(&made(&cut), b"0 0 9 9 re f"));
    }

    /// The objects of an object stream, one of which a later object replaces.
    #[test]
    fn objects_in_streams_are_found() {
        let members = |first: &str| {
            let objects = "1 0 2 34 << /Type /Catalog /Pages 2 0 R >> << /Type /Pages /Kids [3 0 R] /Count 1 >>";
            stream(&format!("/Type /ObjStm /N 2 /First {first}"), objects.as_bytes())
        };
        let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] /Contents 4 0 R >>";
        let body = |first: &str| {
            let mut out = b"%PDF-1.7\n".to_vec();
            for (num, object) in [
                (2, b"(older)".to_vec()),
                (3, page.into()),
                (4, stream("", b"0 0 9 9 re f")),
                (5, b"9".to_vec()),
                (6, members(first)),
                (7, stream("/Type /XRef", b"")),
            ] {
                out.extend(format!("{num} 0 obj\n").as_bytes());
                out.extend(object);
                out.extend(b"\nendobj\n");
            }
            out
        };
        for first in ["9", "5 0 R"] {
            assert!(holds(&made(&body(first)), b"0 0 9 9 re f"));
        }
        // One that is there again later counts instead, and a stream that says it has more than it does.
        let later = b"2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 /Later true >> endobj";
        made(&[&body("9")[..], later].concat()).has(&["/Later true"]);
        let short = [
            &body("9")[..],
            b"8 0 obj ",
            &stream("/Type /ObjStm /N 2 /First 3", b"1 0"),
            b" endobj",
        ]
        .concat();
        assert!(holds(&made(&short), b"0 0 9 9 re f"));
        for first in [
            "(none)",
            "8 0 R",
            "9 /Filter /DCTDecode",
            "9 /Filter /FlateDecode /DecodeParms [null null]",
        ] {
            assert!(unreadable(&body(first)));
        }
    }
}
