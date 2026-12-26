//! Decode exactly one stream and check both EOF and trailing input. Yield
//! between output blocks so cancellation drops the decoder and its charges.
use super::{Buffer, Error, Lease, Reader};
use flate2::bufread::GzDecoder;
use std::io::Read;

// RFC 8878 section 3.1.1.1. Size the reservation before asking the decoder
// to allocate its history. The decoder must still enforce its own window cap
// and check the complete stream. Skippable and legacy frames are not bodies.
pub(crate) fn zstd_window(input: &[u8], limit: usize) -> Result<usize, Error> {
    let [0x28, 0xb5, 0x2f, 0xfd, descriptor, rest @ ..] = input else {
        return Err(Error::Invalid);
    };
    if descriptor & 0x18 != 0 {
        return Err(Error::Invalid);
    }
    let single = descriptor & 0x20 != 0;
    let dictionary_bytes = [0, 1, 2, 4][usize::from(descriptor & 3)];
    let offset = usize::from(!single) + dictionary_bytes;
    let size_bytes = [usize::from(single), 2, 4, 8][usize::from(descriptor >> 6)];
    let size = rest
        .get(offset..offset + size_bytes)
        .ok_or(Error::Invalid)?;
    let mut le = [0; 8];
    le[..size_bytes].copy_from_slice(size);
    let mut content = u64::from_le_bytes(le);
    if size_bytes == 2 {
        content += 256;
    }
    if content > limit as u64 {
        return Err(Error::TooLarge);
    }
    if single {
        return usize::try_from(content).map_err(|_| Error::TooLarge);
    }
    // A non-single segment frame always has a window descriptor at byte 5.
    let wd = rest[0];
    let base = 1_u64 << (10 + (wd >> 3));
    let window = base + (base / 8) * u64::from(wd & 7);
    if window > super::LIMIT as u64 {
        return Err(Error::TooLarge);
    }
    usize::try_from(window).map_err(|_| Error::TooLarge)
}

pub(super) enum Encoding {
    Identity,
    Gzip,
    Zstd,
}
impl Encoding {
    pub fn parse(raw: Option<&str>) -> Result<Self, Error> {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            None | Some("identity") => Ok(Self::Identity),
            Some("gzip" | "x-gzip") => Ok(Self::Gzip),
            Some("zstd") => Ok(Self::Zstd),
            _ => Err(Error::Unsupported),
        }
    }
    pub async fn decode(
        self,
        reader: &Reader,
        wire: Buffer,
        lease: &mut Lease,
    ) -> Result<Buffer, Error> {
        let mut output = Buffer::new(reader);
        match self {
            Self::Identity => return Ok(wire),
            Self::Zstd => {
                let window = zstd_window(&wire.data, reader.limit)?;
                // Budget the history and headroom for the context, block
                // buffers and output scratch before constructing the decoder.
                let _work = reader.room.reserve(window + (2 << 20))?;
                let mut decoder = zstd::stream::read::Decoder::with_buffer(wire.data.as_slice())
                    .map_err(|_| Error::Invalid)?
                    .single_frame();
                decoder
                    .window_log_max(super::LIMIT.ilog2())
                    .map_err(|_| Error::Invalid)?;
                expand(&mut decoder, &mut output, lease).await?;
                if !decoder.finish().is_empty() {
                    return Err(Error::Invalid);
                }
            }
            Self::Gzip => {
                // Includes optional gzip header fields, inflater and scratch.
                let _work = reader.room.reserve(512 << 10)?;
                let mut gz = GzDecoder::new(wire.data.as_slice());
                expand(&mut gz, &mut output, lease).await?;
                if !gz.into_inner().is_empty() {
                    return Err(Error::Invalid);
                }
            }
        }
        if output.data.starts_with(&[0x1f, 0x8b])
            || output.data.starts_with(&[0x28, 0xb5, 0x2f, 0xfd])
        {
            return Err(Error::Invalid);
        }
        Ok(output)
    }
}
async fn expand(
    decoder: &mut (impl Read + Send),
    output: &mut Buffer,
    lease: &mut Lease,
) -> Result<(), Error> {
    let mut block = vec![0; 64 << 10];
    loop {
        let n = decoder.read(&mut block).map_err(|_| Error::Invalid)?;
        if n == 0 {
            return Ok(());
        }
        if n > output.limit - output.data.len() {
            return Err(Error::TooLarge);
        }
        lease.account(output.data.len() + n).await?;
        output.append(&block[..n])?;
        tokio::task::yield_now().await;
    }
}
