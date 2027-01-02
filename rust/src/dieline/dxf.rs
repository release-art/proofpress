//! Lines as DXF of release 12: a layer for each ink and a `POLYLINE` for each outline, curves flattened.
//!
//! Release 12 is the oldest still in use and the one every reader knows; it needs no handles, classes or objects. It has no
//! way to say what its numbers measure, so a comment does: millimetres, x to the right and y up, from the bottom-left corner
//! of the page's media box as the page is seen. `$LIMMAX` is the size of the page.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use super::{Outline, Piece, Point, Split};
use crate::graphics::{Matrix, mul};
use crate::repair::Failure;

/// The decimals of a coordinate, and the step that makes: a millionth of a millimetre.
const PLACES: usize = 6;
const STEP: f64 = 1e-6;
/// The longest name release 12 gives a layer.
const LONGEST_NAME: usize = 31;
/// Farther out than any sheet, in millimetres.
const FARTHEST: f64 = 1e5;

/// An ink to draw.
#[derive(Clone, Copy, Debug)]
pub struct Pen<'a> {
    /// Its place among the inks asked for.
    pub ink: usize,
    /// Its name.
    pub name: &'a str,
    /// The colour number of its layer, 1 to 255.
    pub number: u8,
}

/// A drawing, and what there is to say of it.
#[derive(Debug)]
pub struct Drawing {
    /// The file.
    pub file: Vec<u8>,
    /// The size of the page, in the numbers of the drawing.
    pub size: [f64; 2],
    /// The finished size in them, if the page states one: left, bottom, right and top.
    pub trim: Option<[f64; 4]>,
    /// The layers, in the order they are drawn.
    pub layers: Vec<Layer>,
}

/// A layer of a drawing.
#[derive(Debug, PartialEq, Eq)]
pub struct Layer {
    /// Its name in the file.
    pub name: String,
    /// How many of its outlines are closed.
    pub closed: usize,
    /// How many are not.
    pub open: usize,
}

/// A flattened outline.
#[derive(Debug, PartialEq)]
struct Polyline {
    points: Vec<Point>,
    closed: bool,
}

/// The name of the layer for the ink `name`: release 12 allows letters, digits, `$`, `-` and `_`.
#[must_use]
pub fn layer(name: &str) -> String {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '$' | '-' | '_');
    name.chars()
        .map(|c| if allowed(c) { c } else { '_' })
        .take(LONGEST_NAME)
        .collect()
}

impl Split {
    /// The lines on page `page`, counted from 1, of `pens` in that order, `scale` times their size and with curves within
    /// `tolerance` millimetres of what they are after that.
    ///
    /// # Errors
    /// When two inks make the same layer, or a line is nowhere near a sheet.
    pub fn dxf(&self, page: u32, pens: &[Pen<'_>], scale: f64, tolerance: f64) -> Result<Drawing, Failure> {
        let mut taken = BTreeSet::new();
        for pen in pens {
            // Readers do not tell capitals from small letters.
            if !taken.insert(layer(pen.name).to_lowercase()) {
                let why = format!("{} and another ink would both be layer {}", pen.name, layer(pen.name));
                return Err(Failure::Refused(vec![why]));
            }
        }
        let sheet = usize::try_from(page)
            .ok()
            .and_then(|n| self.sheets.get(n.wrapping_sub(1)));
        let Some(sheet) = sheet else {
            return Err(Failure::Refused(vec![format!("there is no page {page}")]));
        };
        let matrix = mul(&sheet.matrix, &[scale, 0.0, 0.0, scale, 0.0, 0.0]);
        let mut layers = Vec::new();
        for pen in pens {
            let outlines = self.on(page, pen.ink).flat_map(|lines| &lines.outlines);
            let lines: Option<Vec<Polyline>> = outlines.map(|o| flattened(o, &matrix, tolerance)).collect();
            let Some(mut lines) = lines else {
                let why = format!("page {page}: a line in {} is more than 100 m off the page", pen.name);
                return Err(Failure::Refused(vec![why]));
            };
            lines.retain(|line| line.points.len() > 1);
            layers.push((layer(pen.name), pen.number, lines));
        }
        let size = sheet.size.map(|side| side * scale);
        Ok(Drawing {
            file: file(size, &layers).into_bytes(),
            size,
            trim: sheet.trim.map(|trim| trim.map(|side| side * scale)),
            layers: layers
                .into_iter()
                .map(|(name, _, lines)| {
                    let closed = lines.iter().filter(|line| line.closed).count();
                    Layer {
                        name,
                        closed,
                        open: lines.len() - closed,
                    }
                })
                .collect(),
        })
    }
}

/// `outline` through `m` as straight lines, at most `tolerance` off; `None` when it is beyond any sheet.
fn flattened(outline: &Outline, m: &Matrix, tolerance: f64) -> Option<Polyline> {
    let outline = outline.through(m);
    if !outline.points().flatten().all(|side| side.abs() <= FARTHEST) {
        return None;
    }
    let mut points = vec![outline.start];
    let mut from = outline.start;
    for piece in &outline.pieces {
        match piece {
            Piece::Line(end) => {
                points.push(*end);
                from = *end;
            }
            Piece::Curve(a, b, end) => {
                let count = steps(&[from, *a, *b, *end], tolerance - STEP);
                let along = (1..=count).map(|at| on_curve(&[from, *a, *b, *end], f64::from(at) / f64::from(count)));
                points.extend(along);
                from = *end;
            }
        }
    }
    // Adding nothing makes a negative zero one without a sign.
    let round = |side: f64| (side / STEP).round() * STEP + 0.0;
    let mut points: Vec<Point> = points.into_iter().map(|p| p.map(round)).collect();
    points.dedup();
    // One that comes back to where it began is closed, whether it says so or not.
    let returns = points.len() > 3 && points.first() == points.last();
    let closed = outline.closed || returns;
    if closed && points.len() > 1 && points.first() == points.last() {
        points.pop();
    }
    Some(Polyline { points, closed })
}

/// Into how many equal parts of its parameter a cubic curve is cut for the chords to be at most `tolerance` off it: Wang's
/// bound, from how much its control points bend. Only arithmetic every machine rounds alike, for the same bytes everywhere.
fn steps([start, first, second, end]: &[Point; 4], tolerance: f64) -> u32 {
    let bend = |before: &Point, at: &Point, after: &Point| {
        let across = before[0] - 2.0 * at[0] + after[0];
        let up = before[1] - 2.0 * at[1] + after[1];
        (across * across + up * up).sqrt()
    };
    let most = bend(start, first, second).max(bend(first, second, end));
    let count = (0.75 * most / tolerance).sqrt().ceil();
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "positive, and small for points on a sheet"
    )]
    let count = count as u32;
    count.max(1)
}

/// The point at `t` of a cubic curve; its very end at 1.
fn on_curve(points: &[Point; 4], t: f64) -> Point {
    let left = 1.0 - t;
    let shares = [left * left * left, 3.0 * left * left * t, 3.0 * left * t * t, t * t * t];
    let parts = points.iter().zip(shares);
    parts.fold([0.0; 2], |[x, y], (point, share)| {
        [x + share * point[0], y + share * point[1]]
    })
}

/// The file with `layers` on a page of `size`.
fn file(size: Point, layers: &[(String, u8, Vec<Polyline>)]) -> String {
    let mut out = String::new();
    let mut put = |code: u16, value: &str| {
        let _ = writeln!(out, "{code:>3}\n{value}");
    };
    let number = |side: f64| format!("{side:.PLACES$}");
    let all = || {
        layers
            .iter()
            .flat_map(|(_, _, lines)| lines)
            .flat_map(|line| &line.points)
    };
    let least = all().copied().reduce(|[a, b], [x, y]| [a.min(x), b.min(y)]);
    let most = all().copied().reduce(|[a, b], [x, y]| [a.max(x), b.max(y)]);
    put(
        999,
        "Millimetres. Origin: bottom-left corner of the page's media box as the page is seen, y up.",
    );
    put(0, "SECTION");
    put(2, "HEADER");
    put(9, "$ACADVER");
    put(1, "AC1009");
    for (name, [x, y]) in [
        ("$EXTMIN", least.unwrap_or_default()),
        ("$EXTMAX", most.unwrap_or_default()),
    ] {
        put(9, name);
        put(10, &number(x));
        put(20, &number(y));
        put(30, &number(0.0));
    }
    for (name, [x, y]) in [("$LIMMIN", [0.0; 2]), ("$LIMMAX", size)] {
        put(9, name);
        put(10, &number(x));
        put(20, &number(y));
    }
    put(0, "ENDSEC");
    put(0, "SECTION");
    put(2, "TABLES");
    put(0, "TABLE");
    put(2, "LTYPE");
    put(70, "1");
    put(0, "LTYPE");
    put(2, "CONTINUOUS");
    put(70, "0");
    put(3, "Solid line");
    put(72, "65");
    put(73, "0");
    put(40, "0.0");
    put(0, "ENDTAB");
    put(0, "TABLE");
    put(2, "LAYER");
    put(70, &layers.len().to_string());
    for (name, pen, _) in layers {
        put(0, "LAYER");
        put(2, name);
        put(70, "0");
        put(62, &pen.to_string());
        put(6, "CONTINUOUS");
    }
    put(0, "ENDTAB");
    put(0, "ENDSEC");
    put(0, "SECTION");
    put(2, "ENTITIES");
    for (name, _, lines) in layers {
        for line in lines {
            put(0, "POLYLINE");
            put(8, name);
            put(66, "1");
            for code in [10, 20, 30] {
                put(code, &number(0.0));
            }
            put(70, if line.closed { "1" } else { "0" });
            for [x, y] in &line.points {
                put(0, "VERTEX");
                put(8, name);
                put(10, &number(*x));
                put(20, &number(*y));
                put(30, &number(0.0));
            }
            put(0, "SEQEND");
            put(8, name);
        }
    }
    put(0, "ENDSEC");
    put(0, "EOF");
    out
}
