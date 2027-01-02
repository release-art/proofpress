//! One content without the inks: the operators that choose them and the lines painted in them go, and all else stays byte
//! for byte.

use std::collections::{BTreeMap, BTreeSet};

use super::{Outline, Piece, Point};
use crate::content::{self, Item, Op, Problem};
use crate::document::{Dict, Document, Object};
use crate::graphics::components;

/// The path each operator paints that is taken out, by its stream and where in it.
pub(super) type Paths = BTreeMap<(u32, usize), Vec<Outline>>;

/// What goes of what an operator paints.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Gone {
    pub(super) fill: bool,
    pub(super) stroke: bool,
}

impl Gone {
    pub(super) fn any(self) -> bool {
        self.fill || self.stroke
    }
}

/// What the content `data` holds; `None` when it cannot be read to its end.
pub(super) fn read(doc: &Document, data: &[u8], resources: &Dict) -> Option<Vec<Item>> {
    let spaces = resources.get(b"ColorSpace").and_then(|s| doc.resolve(s));
    let spaces = spaces.and_then(Object::dict);
    let read = content::read(&[data], doc.limits(), &|name| {
        spaces
            .and_then(|spaces| spaces.get(name))
            .and_then(|space| components(doc, space))
    });
    let passed = |problem: &Problem| matches!(problem, Problem::UnknownOperator(_) | Problem::Compatibility);
    let is_whole = read.problems.iter().all(|(_, problem)| passed(problem));
    is_whole.then_some(read.items)
}

/// Whether the content chooses one of the colour spaces `names`.
pub(super) fn chooses(items: &[Item], names: &BTreeSet<Vec<u8>>) -> bool {
    let has = |object: &Object| object.name().is_some_and(|name| names.contains(name));
    items.iter().any(|item| match item {
        Item::Op(op) => matches!(op.name.as_slice(), b"CS" | b"cs") && op.operands.iter().any(has),
        Item::Image(image) => {
            let space = image.dict.get(b"ColorSpace");
            space.is_some_and(|space| has(space) || space.array().is_some_and(|parts| parts.iter().any(has)))
        }
    })
}

/// The path being built.
#[derive(Default)]
struct Building {
    outlines: Vec<Outline>,
    /// Where its first operator begins.
    begins: Option<usize>,
    /// Whether it is to be a clip.
    clips: bool,
    /// Whether anything else stands among its operators.
    mixed: bool,
}

impl Building {
    /// Take in a path construction operator (ISO 32000-2, 8.5.2.1); `false` when `op` is not one.
    fn takes(&mut self, op: &Op) -> bool {
        let n = |at: usize| op.operands.get(at).and_then(Object::number).unwrap_or(0.0);
        let point = |at: usize| [n(2 * at), n(2 * at + 1)];
        match op.name.as_slice() {
            b"m" => self.outlines.push(Outline {
                start: point(0),
                pieces: Vec::new(),
                closed: false,
            }),
            b"l" => self.goes(Piece::Line(point(0))),
            b"c" => self.goes(Piece::Curve(point(0), point(1), point(2))),
            b"v" => self.goes(Piece::Curve(self.current(), point(0), point(1))),
            b"y" => self.goes(Piece::Curve(point(0), point(1), point(1))),
            b"h" => self.closes(),
            b"re" => {
                let ([x, y], [wide, high]) = (point(0), point(1));
                let corners = [[x + wide, y], [x + wide, y + high], [x, y + high]];
                self.outlines.push(Outline {
                    start: [x, y],
                    pieces: corners.map(Piece::Line).into(),
                    closed: true,
                });
            }
            _ => return false,
        }
        self.begins.get_or_insert(op.start());
        true
    }

    /// Where the path is: after it was closed, back at its start.
    fn current(&self) -> Point {
        self.outlines.last().map_or_default(|last| match last.pieces.last() {
            Some(Piece::Line(end) | Piece::Curve(_, _, end)) if !last.closed => *end,
            _ => last.start,
        })
    }

    /// Draw on; readers pass over a piece with nowhere to begin.
    fn goes(&mut self, piece: Piece) {
        let Some(last) = self.outlines.last_mut() else { return };
        if last.closed {
            let next = Outline {
                start: last.start,
                pieces: vec![piece],
                closed: false,
            };
            self.outlines.push(next);
        } else {
            last.pieces.push(piece);
        }
    }

    fn closes(&mut self) {
        if let Some(last) = self.outlines.last_mut() {
            last.closed = true;
        }
    }
}

/// `data`, which holds `items`, without the colour spaces `names` and without what `gone` says of the operators it has by
/// where they are; and the paths of those.
pub(super) fn edit(
    data: &[u8],
    items: &[Item],
    names: &BTreeSet<Vec<u8>>,
    gone: &BTreeMap<usize, Gone>,
) -> (Vec<u8>, BTreeMap<usize, Vec<Outline>>) {
    let (mut out, mut done, mut paths) = (Vec::new(), 0, BTreeMap::new());
    let mut building = Building::default();
    // Whether the colour in force is one of the inks.
    let (mut chosen, mut saved) = (Gone::default(), Vec::new());
    for item in items {
        let Item::Op(op) = item else { continue };
        if building.takes(op) {
            continue;
        }
        let word = op.name.as_slice();
        let is_named = || {
            op.operands
                .first()
                .and_then(Object::name)
                .is_some_and(|n| names.contains(n))
        };
        // What is written instead, and from where.
        let mut instead: Option<(usize, &[u8])> = None;
        let mut drop_if = |is_gone: bool| instead = is_gone.then_some((op.start(), b"".as_slice()));
        match word {
            b"q" => saved.push(chosen),
            b"Q" => chosen = saved.pop().unwrap_or(chosen),
            b"CS" => {
                chosen.stroke = is_named();
                drop_if(chosen.stroke);
            }
            b"cs" => {
                chosen.fill = is_named();
                drop_if(chosen.fill);
            }
            b"SC" | b"SCN" => drop_if(chosen.stroke),
            b"sc" | b"scn" => drop_if(chosen.fill),
            b"G" | b"RG" | b"K" => chosen.stroke = false,
            b"g" | b"rg" | b"k" => chosen.fill = false,
            b"W" | b"W*" => building.clips = true,
            _ => {}
        }
        if let Some((fills, strokes)) = op.paints() {
            let mut path = std::mem::take(&mut building);
            if let Some(gone) = gone.get(&op.at.offset).filter(|gone| gone.any()) {
                if matches!(word, b"s" | b"b" | b"b*") {
                    path.closes();
                }
                instead = Some(if fills && !gone.fill {
                    (op.start(), if word.ends_with(b"*") { b"f*" } else { b"f" })
                } else if strokes && !gone.stroke {
                    (op.start(), if word.starts_with(b"b") { b"s" } else { b"S" })
                } else if path.clips || path.mixed {
                    (op.start(), b"n")
                } else {
                    (path.begins.unwrap_or(op.start()), b"")
                });
                paths.insert(op.at.offset, path.outlines);
            }
        } else {
            building.mixed |= building.begins.is_some();
        }
        if let Some((from, word)) = instead {
            out.extend(data.get(done..from).unwrap_or_default());
            out.extend(word);
            done = op.at.offset + op.name.len();
        }
    }
    out.extend(data.get(done..).unwrap_or_default());
    (out, paths)
}
