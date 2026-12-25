//! Decode exactly one stream and check both EOF and trailing input. Yield
//! between output blocks so cancellation drops the decoder and its charges.
use super::{Buffer, Error, Lease, Reader};
use flate2::bufread::GzDecoder;
use std::io::Read;

pub(super) enum Encoding {
    Identity,
    Gzip,
}
impl Encoding {
    pub fn parse(raw: Option<&str>) -> Result<Self, Error> {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            None | Some("identity") => Ok(Self::Identity),
            Some("gzip" | "x-gzip") => Ok(Self::Gzip),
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
