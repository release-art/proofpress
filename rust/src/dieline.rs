//! Cut and crease lines taken out of a PDF: the same file without the inks they are drawn in, for the press, and the
//! lines alone, as PDF and as DXF, for the cutter.
//!
//! The page walk (`graphics`) says what is painted in those inks, and where the operator is that paints it. Anything that
//! is not a line is refused, and so is all the walk does not come to (annotations, soft masks, glyphs, forms no page
//! draws) if it uses them. The content that paints the lines is then edited in place, and everything else is copied as it
//! is.
//
// ponytail: the walk keeps a clip as its bounding box and does not apply a form's `/BBox`, so a line that only such an edge
// hides is taken for one that shows. Exact clips come with the walk's own ("Clipping" in the architecture note).

pub mod dxf;
mod edit;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use crate::common::family;
use crate::common::rect::{Rect, rect};
use crate::document::{Dict, Document, Object, Page, Value};
use crate::findings::Location;
use crate::graphics::{Event, IDENTITY, Kind, Matrix, Problem, Role, mul, stream_numbers, walk};
use crate::pipeline::Limits;
use crate::repair::draft::{Draft, Spot, reference};
use crate::repair::{Failure, copied, written};
use crate::writer::{Writer, real};
use edit::{Gone, Paths};

/// Millimetres in a point.
const MM: f64 = 25.4 / 72.0;
/// A line may lie this far outside what its clip leaves, in points, and still count as shown.
const ROUNDING: f64 = 0.01;
/// What is taken over from a page to the one with its lines.
const PAGE: [&[u8]; 7] = [
    b"MediaBox",
    b"CropBox",
    b"BleedBox",
    b"TrimBox",
    b"ArtBox",
    b"Rotate",
    b"UserUnit",
];

type Point = [f64; 2];

/// A piece of a path, from where the one before it ends.
#[derive(Clone, Debug, PartialEq)]
enum Piece {
    Line(Point),
    /// Its two control points and its end.
    Curve(Point, Point, Point),
}

/// One connected part of a path.
#[derive(Clone, Debug, PartialEq)]
struct Outline {
    start: Point,
    pieces: Vec<Piece>,
    closed: bool,
}

impl Outline {
    /// The same through `m`.
    fn through(&self, m: &Matrix) -> Self {
        let to = |p: &Point| through(m, *p);
        let pieces = self.pieces.iter().map(|piece| match piece {
            Piece::Line(end) => Piece::Line(to(end)),
            Piece::Curve(a, b, end) => Piece::Curve(to(a), to(b), to(end)),
        });
        Self {
            start: to(&self.start),
            pieces: pieces.collect(),
            closed: self.closed,
        }
    }

    fn points(&self) -> impl Iterator<Item = &Point> {
        let pieces = self.pieces.iter().flat_map(|piece| match piece {
            Piece::Line(end) => vec![end],
            Piece::Curve(a, b, end) => vec![a, b, end],
        });
        std::iter::once(&self.start).chain(pieces)
    }

    /// Whether it goes anywhere: an empty path and a single point do not.
    #[expect(clippy::float_cmp, reason = "a point is single only when it is the very same")]
    fn is_drawn(&self) -> bool {
        self.points().any(|p| *p != self.start)
    }
}

fn through(matrix: &Matrix, [x, y]: Point) -> Point {
    let [sx, ry, rx, sy, tx, ty] = *matrix;
    [sx * x + rx * y + tx, ry * x + sy * y + ty]
}

/// Lines painted by one operator, in default user space.
#[derive(Debug)]
struct Lines {
    /// Counted from 1.
    page: u32,
    /// Which of the inks asked for.
    ink: usize,
    tint: f64,
    width: f64,
    dash: (Vec<f64>, f64),
    outlines: Vec<Outline>,
}

/// A page as it is seen: turned by its `/Rotate`, in millimetres from the bottom-left corner of its media box.
#[derive(Clone, Copy, Debug)]
struct Sheet {
    /// From default user space.
    matrix: Matrix,
    size: [f64; 2],
    /// The finished size: left, bottom, right and top.
    trim: Option<[f64; 4]>,
}

impl Sheet {
    fn of(doc: &Document, page: &Page<'_>) -> Self {
        let stated = |key: &[u8]| page.get(key).and_then(|own| rect(doc, own));
        let number = |key: &[u8]| page.get(key).and_then(|own| doc.number(own));
        // A page has to have one; readers take US Letter where it does not.
        let media = stated(b"MediaBox").unwrap_or(Rect {
            x0: 0.0,
            y0: 0.0,
            x1: 612.0,
            y1: 792.0,
        });
        let Rect { x0, y0, x1, y1 } = media;
        let (wide, high) = (x1 - x0, y1 - y0);
        let turned = number(b"Rotate").unwrap_or(0.0).rem_euclid(360.0);
        let is = |angle: f64| (turned - angle).abs() < 1e-6;
        let (matrix, [wide, high]) = if is(90.0) {
            ([0.0, -1.0, 1.0, 0.0, -y0, x1], [high, wide])
        } else if is(180.0) {
            ([-1.0, 0.0, 0.0, -1.0, x1, y1], [wide, high])
        } else if is(270.0) {
            ([0.0, 1.0, -1.0, 0.0, y1, -x0], [high, wide])
        } else {
            ([1.0, 0.0, 0.0, 1.0, -x0, -y0], [wide, high])
        };
        let unit = number(b"UserUnit").unwrap_or(1.0) * MM;
        let matrix = mul(&matrix, &[unit, 0.0, 0.0, unit, 0.0, 0.0]);
        let trim = stated(b"TrimBox").map(|trim| corners(&matrix, &trim));
        Self {
            matrix,
            size: [wide * unit, high * unit],
            trim,
        }
    }
}

/// The sides of `area` through `m`, which turns by right angles only: left, bottom, right and top.
fn corners(m: &Matrix, area: &Rect) -> [f64; 4] {
    let (one, other) = (through(m, [area.x0, area.y0]), through(m, [area.x1, area.y1]));
    [
        one[0].min(other[0]),
        one[1].min(other[1]),
        one[0].max(other[0]),
        one[1].max(other[1]),
    ]
}

/// The lines of a file, and the file without them.
pub struct Split {
    /// The file without the inks.
    pub print: Vec<u8>,
    /// How many empty paths and single points in the inks were passed over.
    pub ignored: usize,
    doc: Document,
    sheets: Vec<Sheet>,
    lines: Vec<Lines>,
    /// The colour space of each ink that has lines.
    spaces: Vec<Option<Object>>,
}

/// Why something in one of the inks cannot be cut, by page: where the first is, and how many there are.
#[derive(Default)]
struct Refused(BTreeMap<(u32, String), (Option<Point>, usize)>);

impl Refused {
    fn add(&mut self, page: u32, why: String, at: Option<Point>) {
        self.0.entry((page, why)).or_insert((at, 0)).1 += 1;
    }

    /// Take note of `event` when it says that the walk stopped before the end.
    fn cut_short(&mut self, event: &Event) {
        if let Event::Problem {
            problem: Problem::TooDeep,
            frames,
        } = event
        {
            let page = frames.first().and_then(Location::page).unwrap_or_default();
            let why = "forms are nested too deep to follow, so lines may be missed";
            self.add(page, why.to_owned(), None);
        }
    }

    fn reasons(self) -> Vec<String> {
        let reasons = self.0.into_iter().map(|((page, mut why), (at, count))| {
            if let Some([x, y]) = at {
                let _ = write!(why, ", at {x:.1}, {y:.1} mm from the bottom left");
            }
            if count > 1 {
                let _ = write!(why, " (the first of {count})");
            }
            format!("page {page}: {why}")
        });
        reasons.collect()
    }
}

/// A line the walk found: what the content that paints it does not say itself.
struct Found {
    lines: Lines,
    matrix: Matrix,
    /// The stream it is in, and where in it.
    stream: u32,
    at: usize,
}

/// A page that can use the inks: its contents as one stream, and those it had.
struct Touched {
    /// Counted from 1.
    number: u32,
    page: Spot,
    stream: u32,
    had: Value,
    data: Vec<u8>,
    resources: Dict,
}

/// The names asked for.
struct Wanted<'a>(&'a [String]);

impl Wanted<'_> {
    fn index(&self, name: &[u8]) -> Option<usize> {
        let name = String::from_utf8_lossy(name);
        self.0.iter().position(|wanted| *wanted == name)
    }

    /// The inks a colour space paints with, its base's included, when one is asked for.
    fn inks(&self, doc: &Document, space: &Object) -> Option<Vec<Vec<u8>>> {
        let base = family::pattern_base(doc, Some(space), None);
        let mut names = family::spot_names(doc, Some(space), None);
        names.extend(family::spot_names(doc, base, None));
        names.retain(|name| name != b"None");
        names.iter().any(|name| self.index(name).is_some()).then_some(names)
    }

    /// The colour spaces of `resources` with one of the inks, by name.
    fn named(&self, doc: &Document, resources: &Dict) -> BTreeSet<Vec<u8>> {
        let spaces = resources.get(b"ColorSpace").and_then(|s| doc.resolve(s));
        let spaces = spaces.and_then(Object::dict).map_or_default(Dict::entries);
        let with = spaces.iter().filter(|(_, space)| self.inks(doc, space).is_some());
        with.map(|(name, _)| name.clone()).collect()
    }
}

/// The text of an ink name.
fn text(name: &[u8]) -> String {
    String::from_utf8_lossy(name).into_owned()
}

/// Take the lines in `inks` out of the PDF `bytes`. The names are matched exactly.
///
/// # Errors
/// When the file cannot be read, has no such ink, or uses one for something that is not a line.
pub fn split(bytes: &[u8], inks: &[String], limits: &Limits) -> Result<Split, Failure> {
    let doc = Document::open(bytes, limits).map_err(|refusal| Failure::Unreadable(refusal.message))?;
    let damaged = copied(&doc).0.damaged;
    if !damaged.is_empty() {
        let damaged = damaged.iter().map(|num| format!("object {num} cannot be read"));
        return Err(Failure::Refused(damaged.collect()));
    }
    let wanted = Wanted(inks);
    let mut draft = Draft::new(doc);
    missing(&draft, inks)?;
    let sheets: Vec<Sheet> = draft
        .doc
        .pages()
        .iter()
        .map(|page| Sheet::of(&draft.doc, page))
        .collect();
    let touched = touched(&mut draft, &wanted).map_err(Failure::Refused)?;
    let mut spaces = vec![None; inks.len()];
    let walked = walked(&draft.doc, &wanted, &sheets, &touched, &mut spaces).map_err(Failure::Refused)?;
    let (edited, paths) = edits(&draft, &wanted, &touched, &walked).map_err(Failure::Refused)?;

    let lost = lost(&walked.found, &paths, inks);
    let mut ignored = walked.ignored;
    let mut lines = Vec::new();
    for Found {
        lines: mut found,
        matrix,
        stream,
        at,
    } in walked.found
    {
        let all = paths.get(&(stream, at)).map_or_default(Vec::as_slice);
        found.outlines = all.iter().map(|o| o.through(&matrix)).collect();
        found.outlines.retain(Outline::is_drawn);
        ignored += all.len() - found.outlines.len();
        lines.push(found);
    }

    for (stream, data) in &edited {
        draft.set_plain(*stream, data);
    }
    for page in touched.iter().filter(|page| !edited.contains_key(&page.stream)) {
        draft.set(&page.page, b"Contents", page.had.clone());
    }
    forget(&mut draft, &wanted);
    let mut left = left(&draft, &wanted);
    left.extend(lost);
    if !left.is_empty() {
        return Err(Failure::Refused(left));
    }
    let version = draft.doc.version().to_vec();
    Ok(Split {
        print: written(&draft.doc, &version),
        ignored,
        doc: draft.doc,
        sheets,
        lines,
        spaces,
    })
}

/// Refuse names the file does not have: a slip in one would send its lines to the press.
fn missing(draft: &Draft, inks: &[String]) -> Result<(), Failure> {
    let spaces = [b"Separation".as_slice(), b"DeviceN"].map(|family| draft.arrays(family));
    let names = spaces
        .iter()
        .flatten()
        .flat_map(|space| family::spot_names(&draft.doc, draft.at(space), None));
    let has: BTreeSet<String> = names.map(|name| text(&name)).collect();
    let lacks: Vec<String> = inks
        .iter()
        .filter(|ink| !has.contains(*ink))
        .map(|ink| {
            let has: Vec<&str> = has.iter().map(String::as_str).collect();
            let has = if has.is_empty() {
                "none".to_owned()
            } else {
                has.join(", ")
            };
            format!("there is no ink named {ink}; the file's spot inks: {has}")
        })
        .collect();
    if lacks.is_empty() {
        Ok(())
    } else {
        Err(Failure::Refused(lacks))
    }
}

/// The pages whose resources have one of the inks, each given its contents as a stream of its own: pages may share one.
fn touched(draft: &mut Draft, wanted: &Wanted<'_>) -> Result<Vec<Touched>, Vec<String>> {
    let mut lost = Vec::new();
    let mut found = Vec::new();
    for (page, number) in draft.doc.pages().iter().zip(1..) {
        let doc = &draft.doc;
        let resources = page
            .get(b"Resources")
            .and_then(|r| doc.resolve(r))
            .and_then(Object::dict);
        let Some(resources) = resources.filter(|r| !wanted.named(doc, r).is_empty()) else {
            continue;
        };
        let streams = stream_numbers(doc, page.get(b"Contents"));
        let data: Option<Vec<Vec<u8>>> = streams.iter().map(|num| doc.stream_data(*num)).collect();
        // A page written in its parent, which is not allowed, has no number to change it by.
        match data.filter(|_| page.num != 0) {
            Some(data) => {
                let had = page.dict.get(b"Contents").map_or(Value::Null, |had| had.value.clone());
                found.push((number, page.num, had, data.join(&b'\n'), resources.clone()));
            }
            None => lost.push(unread(&format!("page {number}"))),
        }
    }
    if !lost.is_empty() {
        return Err(lost);
    }
    let pages = found.into_iter().map(|(number, num, had, data, resources)| {
        let (page, stream) = (Spot::object(num), draft.add_stream(Vec::new(), &data));
        draft.set(&page, b"Contents", reference(stream));
        Touched {
            number,
            page,
            stream,
            had,
            data,
            resources,
        }
    });
    Ok(pages.collect())
}

fn unread(what: &str) -> String {
    format!("the content of {what} cannot be read to its end, so lines may be missed")
}

/// What the page walk found.
#[derive(Default)]
struct Walked {
    found: Vec<Found>,
    /// What goes at each operator that paints a path, by stream.
    gone: BTreeMap<u32, BTreeMap<usize, Gone>>,
    /// The forms and patterns that were walked.
    drawn: BTreeSet<u32>,
    ignored: usize,
}

/// What is painted in the inks wanted, or why some of it is not a line that can be cut.
fn walked(
    doc: &Document,
    wanted: &Wanted<'_>,
    sheets: &[Sheet],
    touched: &[Touched],
    spaces: &mut [Option<Object>],
) -> Result<Walked, Vec<String>> {
    let mut out = Walked::default();
    let mut refused = Refused::default();
    let contents: BTreeMap<u32, u32> = touched.iter().map(|t| (t.page.num, t.stream)).collect();
    let pages: BTreeMap<u32, (u32, &Sheet)> = (1..).zip(doc.pages().iter().map(|page| page.num).zip(sheets)).collect();
    for event in walk(doc) {
        refused.cut_short(&event);
        let (Event::Paint { frames, .. } | Event::Spots { frames, .. }) = &event else {
            continue;
        };
        out.drawn.extend(frames.iter().filter_map(Location::object));
        let place = frames.first().and_then(Location::page);
        let place = place.and_then(|number| pages.get(&number).map(|found| (number, found)));
        let (
            Event::Paint {
                kind,
                uses,
                bbox,
                visible,
                ink,
                ..
            },
            Some((number, (page, sheet))),
        ) = (&event, place)
        else {
            continue;
        };
        let stream = match frames.as_slice() {
            [_] => contents.get(page).copied(),
            inner => inner.last().and_then(Location::object),
        };
        let at = bbox.map(|area| corners(&sheet.matrix, &area)).map(|[x, y, ..]| [x, y]);
        let is_path = matches!(kind, Kind::Path { .. });
        let is_dot = !ink.cell && bbox.is_none_or(|b| (b.x0, b.y0) == (b.x1, b.y1));
        let mut gone = Gone::default();
        for used in uses {
            let Some(names) = wanted.inks(doc, &used.space) else {
                continue;
            };
            let [name] = names.as_slice() else {
                let names: Vec<String> = names.iter().map(|name| text(name)).collect();
                let why = format!(
                    "something is painted in a colour mixed of several inks, {}",
                    names.join(" + ")
                );
                refused.add(number, why, at);
                continue;
            };
            let index = wanted.index(name).unwrap_or_default();
            let (ink_name, tint) = (text(name), ink.stroke.value.first().copied().unwrap_or(1.0));
            if let Some(what) = not_a_line(*kind, used.role, ink.cell, is_dot) {
                let why = format!("{what} painted in {ink_name}, which is for lines only");
                refused.add(number, why, at);
                continue;
            }
            if used.role == Role::Fill {
                gone.fill = true;
            } else {
                gone.stroke = true;
            }
            if is_dot {
                out.ignored += 1;
                continue;
            }
            let shows = is_shown(bbox.as_ref(), visible.as_ref());
            if let Some(why) = hidden(&ink_name, tint, shows) {
                refused.add(number, why, at);
            }
            if let Some(slot) = spaces.get_mut(index).filter(|slot| slot.is_none()) {
                *slot = Some(used.space.clone());
            }
            out.found.push(Found {
                lines: Lines {
                    page: number,
                    ink: index,
                    tint,
                    width: ink.stroke_width.unwrap_or_default(),
                    dash: scaled(&ink.dash, ink.scale.unwrap_or(1.0)),
                    outlines: Vec::new(),
                },
                matrix: ink.matrix.unwrap_or(IDENTITY),
                stream: stream.unwrap_or_default(),
                at: ink.at.last().copied().unwrap_or_default(),
            });
        }
        if let (true, Some(stream), Some(offset)) = (is_path, stream, ink.at.last()) {
            let before = out.gone.entry(stream).or_default().insert(*offset, gone);
            if before.is_some_and(|before| before != gone) {
                let why = format!("form {stream} is drawn in one of the inks and, elsewhere, in another colour");
                refused.add(number, why, at);
            }
        }
    }
    if refused.0.is_empty() {
        Ok(out)
    } else {
        Err(refused.reasons())
    }
}

/// What is painted, when it is neither a line nor an empty path or single point (`is_dot`) to pass over.
fn not_a_line(kind: Kind, role: Role, in_cell: bool, is_dot: bool) -> Option<&'static str> {
    match kind {
        Kind::Text(_) => Some("text is"),
        Kind::Image | Kind::InlineImage => Some("an image is"),
        Kind::Shading => Some("a shading is"),
        Kind::Path { .. } if in_cell || role == Role::Shading => Some("a pattern is"),
        Kind::Path { .. } => (role == Role::Fill && !is_dot).then_some("a filled area is"),
    }
}

/// Why not all of a line in `ink` shows, so that cutting it may not be meant.
fn hidden(ink: &str, tint: f64, shows: bool) -> Option<String> {
    if tint <= 0.0 {
        return Some(format!("a line in {ink} has a tint of 0%, so it does not show"));
    }
    (!shows).then(|| format!("a line in {ink} is cut off by a clip, so not all of it shows"))
}

/// Whether a clip leaves all of `area`.
fn is_shown(area: Option<&Rect>, visible: Option<&Rect>) -> bool {
    area.zip(visible).is_some_and(|(area, shows)| {
        let wider = Rect {
            x0: shows.x0 - ROUNDING,
            y0: shows.y0 - ROUNDING,
            x1: shows.x1 + ROUNDING,
            y1: shows.y1 + ROUNDING,
        };
        area.within(&wider)
    })
}

fn scaled((lengths, phase): &(Vec<f64>, f64), scale: f64) -> (Vec<f64>, f64) {
    (lengths.iter().map(|length| length * scale).collect(), phase * scale)
}

/// Every content that changes, by stream, and the paths that are taken out of them.
type Edits = (BTreeMap<u32, Vec<u8>>, Paths);

/// Edit every content with the inks in it, or say which of them no page draws.
fn edits(draft: &Draft, wanted: &Wanted<'_>, touched: &[Touched], walked: &Walked) -> Result<Edits, Vec<String>> {
    let doc = &draft.doc;
    let (mut out, mut paths, mut refused) = (BTreeMap::new(), Paths::new(), Vec::new());
    let none = BTreeMap::new();
    let mut edit = |stream: u32, data: &[u8], resources: &Dict, names: &BTreeSet<Vec<u8>>| {
        let gone = walked.gone.get(&stream).unwrap_or(&none);
        let Some(items) = edit::read(doc, data, resources) else {
            return false;
        };
        let (edited, taken) = edit::edit(data, &items, names, gone);
        paths.extend(taken.into_iter().map(|(at, path)| ((stream, at), path)));
        if edited != data {
            out.insert(stream, edited);
        }
        true
    };
    let mut all = BTreeSet::new();
    for page in touched {
        let names = wanted.named(doc, &page.resources);
        if !edit(page.stream, &page.data, &page.resources, &names) {
            refused.push(unread(&format!("page {}", page.number)));
        }
        all.extend(names);
    }
    let contents = nested(draft);
    for resources in contents.values().flatten() {
        all.extend(wanted.named(doc, resources));
    }
    refused.extend(undefined(draft, &contents, &all));
    for (stream, resources) in contents {
        let names = resources.as_ref().map(|own| wanted.named(doc, own));
        // Without resources of its own, which is out of use, a name in it may mean any page's.
        let (names, is_drawn) = match names {
            Some(names) => (names, walked.drawn.contains(&stream)),
            None => (all.clone(), false),
        };
        let takes = walked
            .gone
            .get(&stream)
            .is_some_and(|gone| gone.values().any(|gone| gone.any()));
        if names.is_empty() && !takes {
            continue;
        }
        let (data, resources) = (
            doc.stream_data(stream).unwrap_or_default(),
            resources.unwrap_or_default(),
        );
        let names = if is_drawn {
            names
        } else if edit::read(doc, &data, &resources).is_none_or(|items| edit::chooses(&items, &names)) {
            refused.push(format!(
                "object {stream} uses one of the inks where no page's own content draws it: in an annotation, a soft \
                 mask, a font or a form that is not used"
            ));
            continue;
        } else {
            BTreeSet::new()
        };
        if !edit(stream, &data, &resources, &names) {
            refused.push(unread(&format!("object {stream}")));
        }
    }
    if refused.is_empty() {
        Ok((out, paths))
    } else {
        Err(refused)
    }
}

/// Contents that choose one of `names`, which mean the inks elsewhere, where their own resources have no such colour space.
/// Some readers look further and others do not, so nobody can tell whether its lines are in the ink.
fn undefined(draft: &Draft, nested: &BTreeMap<u32, Option<Dict>>, names: &BTreeSet<Vec<u8>>) -> Vec<String> {
    let doc = &draft.doc;
    let lacks = |data: &[u8], resources: &Dict| {
        let spaces = resources
            .get(b"ColorSpace")
            .and_then(|s| doc.resolve(s))
            .and_then(Object::dict);
        let has = |name: &[u8]| spaces.is_some_and(|spaces| spaces.get(name).is_some());
        let absent: BTreeSet<Vec<u8>> = names.iter().filter(|name| !has(name)).cloned().collect();
        !absent.is_empty() && edit::read(doc, data, resources).is_some_and(|items| edit::chooses(&items, &absent))
    };
    let mut out = Vec::new();
    for (page, number) in doc.pages().iter().zip(1..) {
        let resources = page
            .get(b"Resources")
            .and_then(|r| doc.resolve(r))
            .and_then(Object::dict);
        let streams = stream_numbers(doc, page.get(b"Contents"));
        let data: Vec<Vec<u8>> = streams.iter().filter_map(|num| doc.stream_data(*num)).collect();
        if lacks(&data.join(&b'\n'), &resources.cloned().unwrap_or_default()) {
            out.push(format!("page {number}"));
        }
    }
    for (stream, resources) in nested {
        let data = doc.stream_data(*stream).unwrap_or_default();
        if resources.as_ref().is_some_and(|own| lacks(&data, own)) {
            out.push(format!("object {stream}"));
        }
    }
    let why = "names the colour space of one of the inks, and its resources do not have it";
    out.into_iter().map(|what| format!("{what} {why}")).collect()
}

/// The content of every form, pattern and glyph there is, and its resources. Whatever else has resources may be a form
/// that does not say so.
fn nested(draft: &Draft) -> BTreeMap<u32, Option<Dict>> {
    let mut out = BTreeMap::new();
    for holder in draft.dicts() {
        let resources = draft.get(&holder, b"Resources").and_then(|r| draft.dict(&r)).cloned();
        let is_content = draft.name(&holder, b"Subtype") == Some(b"Form")
            || draft.has(&holder, b"PatternType")
            || resources.is_some();
        if is_content && draft.is_stream(&holder) {
            out.insert(holder.num, resources);
        } else if let Some(glyphs) = draft.get(&holder, b"CharProcs") {
            let glyphs = draft.values(&glyphs).into_iter().filter(|glyph| draft.is_stream(glyph));
            out.extend(glyphs.map(|glyph| (glyph.num, resources.clone())));
        }
    }
    out
}

/// Take the inks out of every resource dictionary.
fn forget(draft: &mut Draft, wanted: &Wanted<'_>) {
    for holder in draft.dicts() {
        let resources = draft.get(&holder, b"Resources");
        let Some(resources) = resources.and_then(|r| draft.dict(&r).cloned().map(|d| (r, d))) else {
            continue;
        };
        let names = wanted.named(&draft.doc, &resources.1);
        if let Some(spaces) = draft.get(&resources.0, b"ColorSpace") {
            for name in names {
                draft.remove(&spaces, &name);
            }
        }
    }
}

/// The lines the walk found whose path did not come out of the content: nothing in an ink may go without a word.
fn lost(found: &[Found], paths: &Paths, inks: &[String]) -> Vec<String> {
    let lost = found
        .iter()
        .filter(|found| paths.get(&(found.stream, found.at)).is_none_or(Vec::is_empty));
    let mut out = Refused::default();
    for Found { lines, .. } in lost {
        let ink = inks.get(lines.ink).map_or_default(String::as_str);
        out.add(lines.page, format!("a line in {ink} could not be taken out"), None);
    }
    out.reasons()
}

/// What the file would still lead to that can paint with the inks. Prepress software lists a job's inks in private data
/// too (`inPDF`), as colour spaces that nothing paints with.
fn left(draft: &Draft, wanted: &Wanted<'_>) -> Vec<String> {
    let leads: BTreeSet<u32> = copied(&draft.doc).0.copied().collect();
    let paints = |holder: &Spot| {
        let spaces = [b"ColorSpace".as_slice(), b"CS"]
            .into_iter()
            .filter_map(|key| draft.get(holder, key));
        let mut each = spaces.flat_map(|space| [vec![space.clone()], draft.values(&space)].concat());
        each.any(|space| {
            draft
                .at(&space)
                .is_some_and(|space| wanted.inks(&draft.doc, space).is_some())
        })
    };
    let left: BTreeSet<u32> = draft
        .dicts()
        .iter()
        .filter(|holder| paints(holder))
        .map(|holder| holder.num)
        .collect();
    let left = left.intersection(&leads);
    left.map(|num| format!("object {num} still uses one of the inks, and is not a line on a page"))
        .collect()
}

impl Split {
    /// How many pages the file has.
    #[must_use]
    pub fn pages(&self) -> usize {
        self.sheets.len()
    }

    /// The pages with lines in `inks`, given by their place among those asked for.
    #[must_use]
    pub fn pages_of(&self, inks: &[usize]) -> BTreeSet<u32> {
        let lines = self.lines.iter().filter(|lines| inks.contains(&lines.ink));
        lines.map(|lines| lines.page).collect()
    }

    /// How many outlines there are in ink `ink`, on all pages, and how many of them are dashed.
    #[must_use]
    pub fn count(&self, ink: usize) -> (usize, usize) {
        let lines = self.lines.iter().filter(|lines| lines.ink == ink);
        lines.fold((0, 0), |(all, dashed), lines| {
            let count = lines.outlines.len();
            (all + count, dashed + if lines.dash.0.is_empty() { 0 } else { count })
        })
    }

    /// The lines in `inks`, in that order, as a PDF with the pages of the file, curves and all.
    #[must_use]
    pub fn pdf(&self, inks: &[usize]) -> Vec<u8> {
        let mut writer = Writer::new(&self.doc);
        let (root, tree) = (writer.reserve(), writer.reserve());
        writer.set(root, format!("<</Type /Catalog /Pages {tree} 0 R>>").into_bytes());
        let mut named = String::new();
        for ink in inks {
            if let Some(space) = self.spaces.get(*ink).and_then(Option::as_ref) {
                let num = writer.reserve();
                let space = writer.value(space);
                writer.set(num, space);
                let _ = write!(named, " /Ink{ink} {num} 0 R");
            }
        }
        let mut kids = String::new();
        for (page, number) in self.doc.pages().iter().zip(1..) {
            let (own, content) = (writer.reserve(), writer.reserve());
            let _ = write!(kids, "{own} 0 R ");
            let mut dict = format!("<</Type /Page /Parent {tree} 0 R /Contents {content} 0 R").into_bytes();
            dict.extend(format!(" /Resources <</ColorSpace <<{named}>>>>").bytes());
            for key in PAGE {
                if let Some(value) = page.get(key) {
                    dict.extend([b" /", key, b" "].concat());
                    dict.extend(writer.value(value));
                }
            }
            dict.extend(b">>");
            writer.set(own, dict);
            let lines = inks.iter().flat_map(|ink| self.on(number, *ink));
            let drawn: String = lines.map(drawn).collect();
            let stream = format!("<</Length {}>>\nstream\n{drawn}\nendstream", drawn.len());
            writer.set(content, stream.into_bytes());
        }
        let count = self.sheets.len();
        let pages = format!("<</Type /Pages /Kids [{kids}] /Count {count}>>");
        writer.set(tree, pages.into_bytes());
        writer.finish(root)
    }

    /// The lines on page `page`, counted from 1, in the ink `ink`.
    fn on(&self, page: u32, ink: usize) -> impl Iterator<Item = &Lines> {
        let lines = self.lines.iter();
        lines.filter(move |lines| lines.page == page && lines.ink == ink)
    }
}

/// The operators that paint `lines`.
fn drawn(lines: &Lines) -> String {
    let point = |[x, y]: Point| format!("{} {}", real(x), real(y));
    let (lengths, phase) = &lines.dash;
    let lengths: Vec<String> = lengths.iter().map(|length| real(*length)).collect();
    let mut out = format!(
        "/Ink{} CS {} SCN {} w [{}] {} d\n",
        lines.ink,
        real(lines.tint),
        real(lines.width),
        lengths.join(" "),
        real(*phase)
    );
    for outline in &lines.outlines {
        let _ = writeln!(out, "{} m", point(outline.start));
        for piece in &outline.pieces {
            let _ = match piece {
                Piece::Line(end) => writeln!(out, "{} l", point(*end)),
                Piece::Curve(a, b, end) => writeln!(out, "{} {} {} c", point(*a), point(*b), point(*end)),
            };
        }
        if outline.closed {
            out.push_str("h\n");
        }
    }
    out + "S\n"
}

#[cfg(test)]
mod tests;
