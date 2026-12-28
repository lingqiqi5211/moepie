mod header;
mod triangle;

use super::{MAX_IMAGE, MIB};
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{
    DynamicImage, GenericImageView, ImageDecoder, ImageFormat, ImageReader, Limits,
    codecs::jpeg::JpegEncoder, imageops::FilterType,
};
use std::io::{self, Cursor, Write};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Detail {
    Standard,
    Original,
}

impl Detail {
    pub(super) fn new(detail: &str) -> Option<Self> {
        match detail {
            "" | "auto" | "high" => Some(Self::Standard),
            "original" => Some(Self::Original),
            _ => None,
        }
    }

    pub(super) fn size(self, w: u32, h: u32) -> (u32, u32) {
        let (side, patches) = match self {
            Self::Standard => (2048, 2500),
            Self::Original => (6000, 10000),
        };
        let scale = (f64::from(side) / f64::from(w.max(h))).min(1.0);
        let w = (f64::from(w) * scale).round().max(1.0) as u32;
        let h = (f64::from(h) * scale).round().max(1.0) as u32;
        if w.div_ceil(32) * h.div_ceil(32) <= patches {
            return (w, h);
        }
        let (w, h) = (f64::from(w), f64::from(h));
        let scale = (1024.0 * f64::from(patches) / w / h).sqrt();
        let (pw, ph) = (w * scale / 32.0, h * scale / 32.0);
        let scale = scale * (pw.floor() / pw).min(ph.floor() / ph);
        (
            (w * scale).floor().max(1.0) as u32,
            (h * scale).floor().max(1.0) as u32,
        )
    }
}

pub(super) struct Work<'a> {
    payload: &'a str,
    header: header::Header,
    target: (u32, u32),
    bytes: usize,
    scratch: u64,
    encoded_cap: usize,
    use_rows: bool,
}

impl<'a> Work<'a> {
    pub(super) fn read(url: &'a str, detail: Detail) -> Option<Self> {
        let (mime, payload) = url.strip_prefix("data:")?.split_once(',')?;
        if !mime.ends_with(";base64") || payload.len() > MAX_IMAGE {
            return None;
        }
        let head = header::Header::read(payload)?;
        let target = detail.size(head.width, head.height);
        if target == (head.width, head.height) && head.format != ImageFormat::Gif {
            return None;
        }
        Self::budget(payload, head, target)
    }

    fn budget(payload: &'a str, head: header::Header, target: (u32, u32)) -> Option<Self> {
        let raw = u64::try_from(base64::decoded_len_estimate(payload.len())).ok()?;
        let (w, h) = (u64::from(head.width), u64::from(head.height));
        let (tw, th) = (u64::from(target.0), u64::from(target.1));
        let pixels = w.checked_mul(h)?.checked_mul(head.pixel_bytes)?;
        let buffer = 2 * MIB as u64;
        let scratch = match head.format {
            ImageFormat::Png => 2 * raw + 32 * w + buffer,
            ImageFormat::Jpeg => head.jpeg_scratch()? + 5 * raw + buffer,
            ImageFormat::Gif => pixels + buffer,
            _ => return None,
        };
        let resized = 4 * tw * th;
        let native_rgba = 4_u64.checked_mul(w)?.checked_mul(h)?;
        let row_filter = 48 * w + 8 * h + 64 * tw;
        let full_filter = 16 * w * th + 8 * w.max(h);
        let filtering = native_rgba.checked_add(resized + full_filter.min(row_filter) + buffer)?;
        // These phases release their input before the following phase. Each
        // reserves for its own live scratch, including base64 output copies.
        let encoded_cap = resized + resized / 8 + buffer;
        let encoding = 4 * encoded_cap + resized + buffer;
        let decoding = raw.checked_add(pixels)?.checked_add(scratch)?;
        let bytes = decoding.max(filtering).max(encoding);
        (bytes <= MAX_IMAGE as u64).then_some(Self {
            payload,
            header: head,
            target,
            bytes: usize::try_from(bytes).ok()?,
            scratch,
            encoded_cap: usize::try_from(encoded_cap).ok()?,
            use_rows: full_filter > row_filter,
        })
    }

    pub(super) fn bytes(&self) -> usize {
        self.bytes
    }

    pub(super) fn fit(self) -> Option<String> {
        let raw = STANDARD.decode(self.payload).ok()?;
        let original = (self.header.width, self.header.height);
        let mut limits = Limits::default();
        limits.max_image_width = Some(original.0);
        limits.max_image_height = Some(original.1);
        limits.max_alloc = Some(self.scratch);
        let mut reader = ImageReader::with_format(Cursor::new(&raw), self.header.format);
        reader.limits(limits);
        let decoder = reader.into_decoder().ok()?;
        let pixels = u64::from(original.0) * u64::from(original.1) * self.header.pixel_bytes;
        if decoder.dimensions() != original || decoder.total_bytes() > pixels {
            return None;
        }
        let decoded = DynamicImage::from_decoder(decoder).ok()?;
        drop(raw);
        let (w, h) = self.target;
        let fitted = if decoded.dimensions() == (w, h) {
            decoded.into_rgba8()
        } else {
            let src = decoded.into_rgba8();
            if self.use_rows {
                triangle::resize(&src, w, h)
            } else {
                image::imageops::resize(&src, w, h, FilterType::Triangle)
            }
        };
        let mut output = Output {
            bytes: Vec::new(),
            cap: self.encoded_cap,
        };
        let mime = if self.header.format == ImageFormat::Jpeg {
            JpegEncoder::new_with_quality(&mut output, 85)
                .encode_image(&fitted)
                .ok()?;
            "data:image/jpeg;base64,"
        } else {
            fitted
                .write_with_encoder(image::codecs::png::PngEncoder::new(&mut output))
                .ok()?;
            "data:image/png;base64,"
        };
        let mut url = String::with_capacity(mime.len() + output.bytes.len().div_ceil(3) * 4);
        url.push_str(mime);
        STANDARD.encode_string(output.bytes, &mut url);
        Some(url)
    }
}

struct Output {
    bytes: Vec<u8>,
    cap: usize,
}

impl Write for Output {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > self.cap - self.bytes.len() {
            return Err(io::ErrorKind::OutOfMemory.into());
        }
        if buf.len() > self.bytes.capacity() - self.bytes.len() {
            let needed = self.bytes.len() + buf.len();
            let grown = (self.bytes.capacity() * 2).max(needed).min(self.cap);
            self.bytes
                .try_reserve_exact(grown - self.bytes.len())
                .map_err(|_| io::ErrorKind::OutOfMemory)?;
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
