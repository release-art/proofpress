//! The pipeline around each tier: event identity, and the order in which listeners hear an event.

use std::hash::{Hash, Hasher};

use serde::{Serialize, Serializer};

/// The identity of one event.
///
/// Identity is the document and the sequence number. `tier` and `synthetic` only describe the event, so two ids that
/// name the same event are equal whatever they say.
#[derive(Clone, Copy, Debug)]
pub struct EventId {
    /// Index into the pipeline's table of documents, which holds the name.
    pub doc: u32,
    /// Global for the document, in parse order.
    pub seq: u64,
    /// The tier that emitted the event, for reading logs.
    pub tier: u8,
    /// Inserted by a proxy, never found in the file.
    pub synthetic: bool,
}

impl PartialEq for EventId {
    fn eq(&self, other: &Self) -> bool {
        (self.doc, self.seq) == (other.doc, other.seq)
    }
}

impl Eq for EventId {}

impl Hash for EventId {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (self.doc, self.seq).hash(state);
    }
}

impl Serialize for EventId {
    /// As its identity, `{"doc": .., "seq": ..}`: a saved report names the event, not how it was logged.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Identity {
            doc: u32,
            seq: u64,
        }
        Identity {
            doc: self.doc,
            seq: self.seq,
        }
        .serialize(serializer)
    }
}

/// Something that hears a tier's events. Listeners are called synchronously and may keep state.
pub trait Listener<E> {
    /// Hear one event.
    fn on_event(&mut self, event: &E);
}

/// Publish one event: every first-order observer hears it before any second-order reader, so an observer's report
/// of an event always comes before anything built from it.
pub fn publish<E>(event: &E, observers: &mut [&mut dyn Listener<E>], readers: &mut [&mut dyn Listener<E>]) {
    for listener in observers.iter_mut() {
        listener.on_event(event);
    }
    for listener in readers.iter_mut() {
        listener.on_event(event);
    }
}

/// Every safety limit, one field per kind of structure (architecture note, "Limits"). Reaching one is damage, not a
/// verdict: the scope becomes a gap, or the file is refused when the limit is file-wide.
///
/// ponytail: the defaults are chosen to pass every file in the corpus, not measured; strings, names, images, graphs and
/// operators per content have no limit yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Arrays and dictionaries nested inside one direct object.
    pub nesting: usize,
    /// Bytes one stream may decode to.
    pub decoded_bytes: usize,
    /// Cross-reference sections followed through `/Prev` and `/XRefStm`.
    pub xref_sections: usize,
    /// Indirect objects in the file.
    pub objects: usize,
    /// Files a PDF/X-5 file set follows references through, the file itself not counted (X5-Q13); PDF/A files embedded
    /// one in the other are followed as deep.
    pub target_depth: usize,
    /// Graphics states one content (a page's streams read as one, or one form, pattern or glyph) has saved with `q`
    /// and not restored. Real files nest tens at most; each saved state is a copy of the whole graphics state.
    pub saved_states: usize,
    /// Operands waiting for an operator in a content; no operator takes more than 33 (`scn` in a 32-component space).
    pub operands: usize,
    /// Read past what veraPDF reads past, for the checks that follow it: damaged stream data, a character in a
    /// hexadecimal string that is not a digit, an inline image whose length cannot be told, an object number beyond
    /// `/Size` or that is not the one its cross-reference entry gives.
    pub lenient: bool,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            nesting: 100,
            decoded_bytes: 1 << 30,
            xref_sections: 1000,
            objects: 10_000_000,
            target_depth: 16,
            saved_states: 4096,
            operands: 4096,
            lenient: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::{assert_eq, assert_ne};
    use proptest::prelude::*;
    use std::collections::HashSet;

    fn id(doc: u32, seq: u64, tier: u8, synthetic: bool) -> EventId {
        EventId {
            doc,
            seq,
            tier,
            synthetic,
        }
    }

    #[test]
    fn identity_ignores_tier_and_synthetic() {
        assert_eq!(id(1, 7, 2, false), id(1, 7, 5, true));
        assert_ne!(id(1, 7, 2, false), id(1, 8, 2, false));
        assert_ne!(id(1, 7, 2, false), id(2, 7, 2, false));
    }

    #[test]
    fn equal_ids_hash_alike() {
        let set: HashSet<EventId> = [id(1, 7, 2, false), id(1, 7, 6, true)].into_iter().collect();
        assert_eq!(set.len(), 1);
    }

    proptest! {
        #[test]
        fn equal_exactly_when_doc_and_seq_are(a in any::<(u32, u64, u8, bool)>(), b in any::<(u32, u64, u8, bool)>()) {
            let (x, y) = (id(a.0, a.1, a.2, a.3), id(b.0, b.1, b.2, b.3));
            prop_assert_eq!(x == y, (a.0, a.1) == (b.0, b.1));
        }
    }
}
