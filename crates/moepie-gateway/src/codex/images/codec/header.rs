//! Read just the geometry needed to reserve space before invoking a codec.
use base64::{engine::general_purpose::STANDARD, read::DecoderReader};
use image::ImageFormat;
use std::io::{self, Read};

pub(super) struct Header {
    pub(super) format: ImageFormat,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) pixel_bytes: u64,
    jpeg: Option<Jpeg>,
}

struct Jpeg {
    progressive: bool,
    sampling: [u8; 4],
}

impl Header {
    pub(super) fn read(payload: &str) -> Option<Self> {
        let mut source = DecoderReader::new(payload.as_bytes(), &STANDARD);
        let prefix = read::<2>(&mut source)?;
        let mut source = prefix.as_slice().chain(source);
        let header = match &prefix {
            b"\x89P" => Self::png(&mut source)?,
            b"GI" => Self::gif(&mut source)?,
            b"\xff\xd8" => Self::jpeg(&mut source)?,
            _ => return None,
        };
        (header.width != 0 && header.height != 0).then_some(header)
    }

    fn png(source: &mut impl Read) -> Option<Self> {
        let bytes = read::<26>(source)?;
        if bytes[..16] != *b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR" {
            return None;
        }
        let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
        let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
        // PNG can expand palette and transparency during decode. Reserve for
        // the larger native sample size plus conversion to RGBA8 if needed.
        let samples = if bytes[25] == 0 || bytes[25] == 4 {
            2
        } else {
            4
        };
        let native = samples * if bytes[24] == 16 { 2 } else { 1 };
        let pixel_bytes = native
            + if bytes[25] == 6 && bytes[24] == 8 {
                0
            } else {
                4
            };
        Some(Self {
            format: ImageFormat::Png,
            width,
            height,
            pixel_bytes,
            jpeg: None,
        })
    }

    fn gif(source: &mut impl Read) -> Option<Self> {
        let bytes = read::<10>(source)?;
        if bytes[..6] != *b"GIF87a" && bytes[..6] != *b"GIF89a" {
            return None;
        }
        Some(Self {
            format: ImageFormat::Gif,
            width: u32::from(u16::from_le_bytes([bytes[6], bytes[7]])),
            height: u32::from(u16::from_le_bytes([bytes[8], bytes[9]])),
            pixel_bytes: 4,
            jpeg: None,
        })
    }

    fn jpeg(source: &mut impl Read) -> Option<Self> {
        let _start = read::<2>(source)?;
        loop {
            let [0xff] = read::<1>(source)? else {
                return None;
            };
            let mut marker = read::<1>(source)?[0];
            while marker == 0xff {
                marker = read::<1>(source)?[0];
            }
            if matches!(marker, 0 | 0xd0..=0xda) {
                return None;
            }
            let len = u16::from_be_bytes(read(source)?).checked_sub(2)?;
            if matches!(marker, 0xc0..=0xc2) {
                return Self::jpeg_frame(source, marker, len);
            }
            let len = u64::from(len);
            if io::copy(&mut (&mut *source).take(len), &mut io::sink()).ok()? != len {
                return None;
            }
        }
    }

    fn jpeg_frame(source: &mut impl Read, marker: u8, len: u16) -> Option<Self> {
        let [8, h1, h2, w1, w2, components] = read::<6>(source)? else {
            return None;
        };
        if !(1..=4).contains(&components) || len != 6 + u16::from(components) * 3 {
            return None;
        }
        let mut sampling = [0; 4];
        for factor in &mut sampling[..usize::from(components)] {
            let [_, hv, _] = read::<3>(source)?;
            if !matches!(hv >> 4, 1 | 2 | 4) || !matches!(hv & 15, 1 | 2 | 4) {
                return None;
            }
            *factor = hv;
        }
        Some(Self {
            format: ImageFormat::Jpeg,
            width: u32::from(u16::from_be_bytes([w1, w2])),
            height: u32::from(u16::from_be_bytes([h1, h2])),
            pixel_bytes: u64::from(components) + 4,
            jpeg: Some(Jpeg {
                progressive: marker == 0xc2,
                sampling,
            }),
        })
    }

    pub(super) fn jpeg_scratch(&self) -> Option<u64> {
        let jpeg = self.jpeg.as_ref()?;
        let h = jpeg.sampling.iter().map(|v| v >> 4).max()?;
        let v = jpeg.sampling.iter().map(|v| v & 15).max()?;
        let cols = u64::from(self.width).div_ceil(8 * u64::from(h));
        let rows = u64::from(self.height).div_ceil(8 * u64::from(v));
        let blocks = jpeg
            .sampling
            .iter()
            .map(|n| u64::from(n >> 4) * u64::from(n & 15))
            .sum::<u64>();
        let row_bytes = cols * blocks * 8 * 8 * 2;
        // Progressive scans keep all coefficient rows in memory. A baseline
        // decode normally keeps only rows but CMYK can require four planes.
        Some(if jpeg.progressive || jpeg.sampling[3] != 0 {
            row_bytes * (rows + 6)
        } else {
            row_bytes * 6
        })
    }
}

fn read<const N: usize>(source: &mut impl Read) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    source.read_exact(&mut bytes).ok()?;
    Some(bytes)
}
