//! Helpers beside the tiers: rectangles, dates, name and number trees, functions (ISO 32000-2, 7.9 to 7.12), and the
//! XMP and text-string readers the metadata checks share.

pub(crate) mod date;
pub(crate) mod encoding;
pub(crate) mod family;
pub(crate) mod font;
pub(crate) mod function;
pub(crate) mod glyphs;
pub(crate) mod icc;
pub(crate) mod jbig2;
pub(crate) mod jpeg;
pub(crate) mod jpx;
pub(crate) mod lab;
pub(crate) mod labels;
pub(crate) mod program;
pub(crate) mod raster;
pub(crate) mod rect;
pub(crate) mod sfnt;
pub(crate) mod text;
pub(crate) mod url;
pub(crate) mod xmp;

/// `x` rounded to `places` decimals: the nearest decimal on the exact binary value, ties to even.
pub(crate) fn round(x: f64, places: usize) -> f64 {
    format!("{x:.places$}").parse().unwrap_or(x)
}
