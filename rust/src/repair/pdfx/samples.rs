//! The samples of images and of shadings: read as bytes, and put in their place.

use hayro_jpeg2000::{DecodeSettings, DecoderContext, Image};
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

use super::super::draft::{Draft, Spot, name};
use crate::common::raster::{jbig2_gray, jpeg_cmyk};
use crate::document::{Dict, Object, Value};
use crate::graphics::components;

/// The samples of an image, 8 bits each, before its `/Decode`.
pub(crate) struct Samples {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) components: usize,
    pub(crate) data: Vec<u8>,
}

/// The name of the filter that is the image's format, or the last one there is.
pub(crate) fn format(draft: &Draft, image: &Spot) -> Vec<u8> {
    let filters = draft.one_or_more(draft.get(image, b"Filter"));
    let last = filters.last().and_then(|f| draft.at(f)).and_then(Object::name);
    last.unwrap_or_default().to_vec()
}

/// The samples of image `num`, of `components` a pixel and `bits` each where its format does not say so itself.
pub(crate) fn read(draft: &Draft, num: u32, components: usize, bits: u32) -> Result<Samples, &'static str> {
    const UNREADABLE: &str = "its data cannot be decoded";
    let image = Spot::object(num);
    match format(draft, &image).as_slice() {
        b"DCTDecode" | b"DCT" => {
            let parameters = draft.one_or_more(draft.get(&image, b"DecodeParms"));
            let kept = parameters
                .iter()
                .any(|p| draft.integer(p, b"ColorTransform") == Some(0));
            jpeg(&draft.data(num, true).unwrap_or_default(), kept).ok_or(UNREADABLE)
        }
        // One component is the index into a table of the PDF, whatever table the image has.
        b"JPXDecode" => jpx(&draft.data(num, true).unwrap_or_default(), components != 1).ok_or(UNREADABLE),
        _ => {
            let size = |key: &[u8]| draft.integer(&image, key).and_then(|n| usize::try_from(n).ok());
            let (width, height) = size(b"Width").zip(size(b"Height")).ok_or("it has no size")?;
            let data = draft.data(num, false).unwrap_or_default();
            let data = unpacked(&data, width, height, components, bits).ok_or("its data is shorter than its size")?;
            Ok(Samples {
                width,
                height,
                components,
                data,
            })
        }
    }
}

/// `kept` is whether the file says that the colours are as they are stored.
fn jpeg(data: &[u8], kept: bool) -> Option<Samples> {
    let unlimited = DecoderOptions::default()
        .set_max_width(usize::MAX)
        .set_max_height(usize::MAX);
    let mut probe = JpegDecoder::new_with_options(ZCursor::new(data), unlimited);
    let is_read = probe.decode_headers().is_ok();
    let head = probe.input_colorspace().zip(probe.dimensions());
    let (stored, (width, height)) = head.filter(|_| is_read)?;
    let components = stored.num_components();
    let data = if components == 4 {
        jpeg_cmyk(data)
    } else {
        let wanted = match stored {
            ColorSpace::YCbCr if !kept => ColorSpace::RGB,
            other => other,
        };
        let options = unlimited.jpeg_set_out_colorspace(wanted);
        JpegDecoder::new_with_options(ZCursor::new(data), options).decode().ok()
    };
    data.map(|data| Samples {
        width,
        height,
        components,
        data,
    })
}

fn jpx(data: &[u8], resolve_palette_indices: bool) -> Option<Samples> {
    let settings = DecodeSettings {
        resolve_palette_indices,
        ..DecodeSettings::default()
    };
    let image = Image::new(data, &settings).ok()?;
    let [width, height] = [image.width(), image.height()].map(|n| usize::try_from(n).unwrap_or(usize::MAX));
    let mut context = DecoderContext::default();
    let decoded = image.decode(&mut context).ok();
    decoded.map(|decoded| decoded.data_u8()).map(|data| Samples {
        width,
        height,
        components: data.len() / width.saturating_mul(height).max(1),
        data,
    })
}

/// Rows of samples that each start on a byte, as bytes from 0 to 255.
fn unpacked(data: &[u8], width: usize, height: usize, components: usize, bits: u32) -> Option<Vec<u8>> {
    // More than there can be is more than there is.
    let wide = usize::try_from(bits).unwrap_or(usize::MAX);
    let across = width.saturating_mul(components);
    let row = across.saturating_mul(wide).div_ceil(8);
    let data = data.get(..row.saturating_mul(height))?;
    if bits == 8 {
        return Some(data.to_vec());
    }
    let mut out = Vec::with_capacity(across.saturating_mul(height));
    for row in data.chunks_exact(row.max(1)) {
        let mut reader = Bits::new(row);
        for _ in 0..across {
            #[expect(clippy::cast_possible_truncation, reason = "a share of 255")]
            out.push(((reader.take(bits).unwrap_or(0) * 255 + most(bits) / 2) / most(bits)) as u8);
        }
    }
    Some(out)
}

/// The most that so many bits can say, up to 32.
pub(crate) fn most(bits: u32) -> u64 {
    (1 << bits.min(32)) - 1
}

/// Store `samples` as image `num`, which has them in its own colours: those of the device.
pub(crate) fn store(draft: &mut Draft, num: u32, samples: &Samples) {
    let image = Spot::object(num);
    kept(draft, num, samples);
    draft.remove(&image, b"Decode");
    let space: &[u8] = match samples.components {
        1 => b"DeviceGray",
        3 => b"DeviceRGB",
        _ => b"DeviceCMYK",
    };
    draft.set(&image, b"ColorSpace", name(space));
}

/// Store the image as it is in a way that PDF 1.3 has.
pub(crate) fn plain(draft: &mut Draft, image: &Spot) -> Result<(), &'static str> {
    const UNKNOWN: &str = "its colour space cannot be told";
    let format = format(draft, image);
    if format == b"JBIG2Decode" {
        let globals = draft.one_or_more(draft.get(image, b"DecodeParms"));
        let globals = globals.iter().find_map(|own| draft.get(own, b"JBIG2Globals"));
        let globals = globals.and_then(|own| draft.data(own.num, false));
        let data = draft.data(image.num, true).unwrap_or_default();
        let size = |key: &[u8]| draft.integer(image, key).and_then(|n| u32::try_from(n).ok());
        let (width, _, grey) = jbig2_gray(&data, globals.as_deref(), size(b"Width"), size(b"Height"))
            .ok_or("its data cannot be decoded")?;
        let width = usize::try_from(width).unwrap_or(1).max(1);
        let mut out = Written::default();
        for row in grey.chunks_exact(width) {
            for dot in row {
                out.put(u64::from(*dot > 0), 1);
            }
            out.align();
        }
        draft.set_plain(image.num, &out.data);
        return Ok(());
    }
    let named = draft.get(image, b"ColorSpace").and_then(|own| draft.at(&own).cloned());
    let count = named.as_ref().and_then(|named| components(&draft.doc, named));
    let (named, count) = named.zip(count).ok_or(UNKNOWN)?;
    let bits = draft
        .integer(image, b"BitsPerComponent")
        .and_then(|bits| u32::try_from(bits).ok());
    let mut samples = read(draft, image.num, count, bits.unwrap_or(8))?;
    if samples.components != count {
        return Err("it has not as many colours as its colour space");
    }
    // The numbers of a table's colours are to be what they were.
    let family = named.array().and_then(<[_]>::first).and_then(Object::name);
    if family == Some(b"Indexed") && bits.is_some_and(|bits| bits < 8) {
        samples
            .data
            .iter_mut()
            .for_each(|own| *own = u8::try_from(u64::from(*own) * most(bits.unwrap_or(8)) / 255).unwrap_or(0));
    }
    kept(draft, image.num, &samples);
    Ok(())
}

/// The data `samples` are stored as.
pub(super) fn packed(samples: &Samples) -> Vec<u8> {
    miniz_oxide::deflate::compress_to_vec_zlib(&predicted(samples), 6)
}

/// Each sample as what it is more than the one before it, which packs well (TIFF's predictor).
fn predicted(samples: &Samples) -> Vec<u8> {
    let row = samples.width.saturating_mul(samples.components).max(1);
    let mut data = samples.data.clone();
    for row in data.chunks_mut(row) {
        for at in (samples.components..row.len()).rev() {
            let before = row.get(at - samples.components).copied().unwrap_or(0);
            row.get_mut(at)
                .into_iter()
                .for_each(|own| *own = own.wrapping_sub(before));
        }
    }
    data
}

/// Store `samples`, 8 bits each, as image `num`.
pub(super) fn kept(draft: &mut Draft, num: u32, samples: &Samples) {
    let image = Spot::object(num);
    draft.set_plain(num, &predicted(samples));
    let whole = |n: usize| Value::Integer(i64::try_from(n).unwrap_or_default());
    let entries: [(&[u8], Value); 4] = [
        (b"Predictor", Value::Integer(2)),
        (b"Colors", whole(samples.components)),
        (b"BitsPerComponent", Value::Integer(8)),
        (b"Columns", whole(samples.width)),
    ];
    let entries = entries.into_iter().map(|(key, value)| (key.to_vec(), value.into()));
    draft.set(
        &image,
        b"DecodeParms",
        Value::Dict(Dict::from_entries(entries.collect())),
    );
    draft.set(&image, b"Width", whole(samples.width));
    draft.set(&image, b"Height", whole(samples.height));
    draft.set(&image, b"BitsPerComponent", Value::Integer(8));
}

/// Numbers of any number of bits, one after another.
pub(crate) struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Bits<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }

    /// The next number, of at most 32 bits.
    pub(crate) fn take(&mut self, bits: u32) -> Option<u64> {
        let mut out = 0;
        for _ in 0..bits {
            let byte = self.data.get(self.at / 8)?;
            out = out << 1 | u64::from(byte >> (7 - self.at % 8) & 1);
            self.at += 1;
        }
        Some(out)
    }

    pub(crate) fn align(&mut self) {
        self.at = self.at.next_multiple_of(8);
    }
}

/// Numbers written as [`Bits`] reads them.
#[derive(Default)]
pub(crate) struct Written {
    pub(crate) data: Vec<u8>,
    /// How many bits of the last byte are free.
    free: u32,
}

impl Written {
    pub(crate) fn put(&mut self, number: u64, bits: u32) {
        for bit in (0..bits).rev() {
            let last = if self.free == 0 {
                self.free = 8;
                0
            } else {
                self.data.pop().unwrap_or_default()
            };
            self.free -= 1;
            self.data.push(last | u8::from(number >> bit & 1 == 1) << self.free);
        }
    }

    pub(crate) fn align(&mut self) {
        self.free = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::raster::tests::{JP2, JPEG};
    use crate::document::Document;
    use crate::pipeline::Limits;
    use crate::repair::testing::{file, stream};

    const RED: &[u8] = include_bytes!("red.jpg");
    const RED_2000: &[u8] = include_bytes!("red.jp2");

    /// A file with an image as object 4, and `more` after it.
    fn with(dict: &str, data: &[u8], more: &[&[u8]]) -> Draft {
        let own = stream(&format!("/Subtype /Image {dict}"), data);
        let mut all: Vec<&[u8]> = vec![&own];
        all.extend(more);
        let file = file("", "/Own 4 0 R", &all);
        Draft::new(Document::open(&file, &Limits::default()).unwrap())
    }

    #[test]
    fn formats_are_read() {
        let of = |dict: &str, data: &[u8], components| {
            let read = read(&with(dict, data, &[]), 4, components, 8);
            read.map(|own| {
                (
                    own.width,
                    own.height,
                    own.components,
                    own.data[..own.components].to_vec(),
                )
            })
        };
        let (.., red) = of("/Filter /DCTDecode", RED, 3).unwrap();
        assert!(red[0] > 250 && red[1] < 5 && red[2] < 5, "{red:?}");
        // As it is stored, which is light and what is off from grey.
        let kept = "/Filter /DCTDecode /DecodeParms << /ColorTransform 0 >>";
        let (.., stored) = of(kept, RED, 3).unwrap();
        assert!(stored[0].abs_diff(76) < 4 && stored[2] > 250, "{stored:?}");
        assert_eq!(
            of("/Filter /DCTDecode", &JPEG, 4).map(|own| (own.0, own.1, own.2)),
            Ok((8, 8, 4))
        );
        assert_eq!(of("/Filter /JPXDecode", RED_2000, 3), Ok((2, 2, 3, vec![255, 0, 0])));
        assert_eq!(of("/Filter /JPXDecode", &JP2, 4).map(|own| own.2), Ok(4));
        let cut = |data: &[u8], filter: &str| of(&format!("/Filter /{filter}"), &data[..data.len() / 2], 3).is_err();
        assert!(cut(&JPEG, "DCTDecode") && of("/Filter /JPXDecode", b"odd", 1).is_err());
        assert_eq!(of("/Width 1", b"abc", 3), Err("it has no size"));
        assert_eq!(
            of("/Width 1 /Height 2", b"abc", 3),
            Err("its data is shorter than its size")
        );
        assert_eq!(of("/Width 1 /Height 1", b"abc", 3), Ok((1, 1, 3, b"abc".to_vec())));
    }

    #[test]
    fn images_are_made_plain() {
        let of = |dict: &str, data: &[u8], more: &[&[u8]]| {
            let mut draft = with(dict, data, more);
            plain(&mut draft, &Spot::object(4)).map(|()| draft.data(4, false).unwrap())
        };
        // A page of JBIG2 without anything on it but what it is of itself: 9 by 2 of black.
        let mut page = vec![0, 0, 0, 1, 48, 0, 1, 0, 0, 0, 19];
        page.extend([0, 0, 0, 9, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0]);
        let sides = "/Width 9 /Height 2 /BitsPerComponent 1 /ColorSpace /DeviceGray /Filter /JBIG2Decode";
        assert_eq!(of(sides, &page, &[]), Ok(vec![0; 4]));
        let globals = stream("", b"none");
        let named = format!("{sides} /DecodeParms << /JBIG2Globals 5 0 R >>");
        assert_eq!(of(&named, &page, &[&globals]), Ok(vec![0; 4]));
        assert!(of(sides, b"odd", &[]).is_err());
        page[27] = 0;
        assert_eq!(of(sides, &page, &[]), Ok(vec![255, 128, 255, 128]));
        // The places in a table stay what they are.
        let table = "/Width 3 /Height 1 /BitsPerComponent 2 /ColorSpace [/Indexed /DeviceGray 3 <00112233>]";
        assert_eq!(of(table, &[0b0001_1000], &[]), Ok(vec![0, 1, 2]));
        assert_eq!(
            of("/Filter /JPXDecode /ColorSpace /DeviceRGB", RED_2000, &[]).map(|data| data.len()),
            Ok(12)
        );
        for (dict, wanted) in [
            (
                "/ColorSpace /DeviceGray",
                "it has not as many colours as its colour space",
            ),
            ("/ColorSpace /Odd", "its colour space cannot be told"),
            ("", "its colour space cannot be told"),
        ] {
            assert_eq!(of(&format!("/Filter /JPXDecode {dict}"), RED_2000, &[]), Err(wanted));
        }
    }
}
