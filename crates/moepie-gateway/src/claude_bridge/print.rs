use super::{
    launch,
    limits::{Limits, Sample},
    native::{Exchange, Fault},
    records::{self, Record},
    reply::{Output, Reply},
    written,
};
use moepie_core::proc::Child;
use serde_json::json;
use std::{io, time::Duration};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    process::{ChildStdin, ChildStdout},
};

pub(super) async fn reply(
    child: &mut Child,
    (stdin, stdout): (ChildStdin, ChildStdout),
    input: Vec<u8>,
    exchange: &mut Exchange<'_>,
    guest: bool,
) -> Result<Vec<u8>, Fault> {
    let tools = exchange.tools.is_some();
    let mut reader = BufReader::new(stdout);
    let waiting = child.wait();
    tokio::pin!(waiting);
    let (result, status, mut ownership) = {
        let exchange_io = turn(&mut reader, stdin, input, exchange, guest);
        tokio::pin!(exchange_io);
        tokio::select! {
            reply = &mut exchange_io => {
                let (result, ownership) = reply?;
                (result, None, ownership)
            }
            status = &mut waiting => {
                let (result, ownership) = exchange_io.await?;
                (result, Some(status?), ownership)
            }
        }
    };
    let finish = async {
        if guest && tools && status.is_none() {
            let input = ownership.as_mut().ok_or(Fault::Interrupted)?;
            if let Err(error) = input
                .write_all(&[moepie_core::proc::wsl_wire::PRINT_FINISHED])
                .await
                && error.kind() != io::ErrorKind::BrokenPipe
            {
                return Err(error.into());
            }
        } else if !guest {
            drop(ownership.take());
        }
        let drain =
            async { Ok::<_, Fault>(tokio::io::copy(&mut reader, &mut tokio::io::sink()).await?) };
        let status = async {
            Ok::<_, Fault>(match status {
                Some(status) => status,
                None => waiting.await?,
            })
        };
        let (_, status) = tokio::try_join!(drain, status)?;
        status.success().then_some(result).ok_or(Fault::Interrupted)
    };
    let result = if guest {
        tokio::time::timeout(Duration::from_secs(10), finish)
            .await
            .map_err(|_| Fault::Interrupted)?
    } else {
        finish.await
    };
    drop(ownership);
    result
}

async fn turn(
    reader: &mut BufReader<ChildStdout>,
    mut stdin: ChildStdin,
    input: Vec<u8>,
    exchange: &mut Exchange<'_>,
    guest: bool,
) -> Result<(Vec<u8>, Option<ChildStdin>), Fault> {
    let tools = exchange.tools.is_some();
    let mut reply = Reply::new(
        exchange.call.model.clone(),
        exchange.call.request.format.is_some(),
    )
    .with_correction(tools);
    let mut records = Records {
        reader,
        buffer: Vec::new(),
        limits: Limits::default(),
        sequence: 0,
    };
    records.limits.begin(0);
    let write = async move {
        stdin.write_all(&input).await?;
        Ok::<_, Fault>((guest || tools).then_some(stdin))
    };
    let (mut output, mut stdin) = tokio::try_join!(records.read(&mut reply, exchange), write)?;
    loop {
        match output {
            Output::Finished(bytes) => {
                records.limits.finish();
                return Ok((bytes, stdin));
            }
            Output::Correct => {
                let line = launch::user_line(json!([{"type":"text", "text":written::ASK}]))?;
                let input = stdin.as_mut().ok_or(Fault::Interrupted)?;
                match input.write_all(&line).await {
                    Ok(()) => {
                        reply.corrected()?;
                        // The guest control pipe accepts one supplemental line per process.
                        if guest {
                            reply.disable_correction();
                        }
                        output = records.read(&mut reply, exchange).await?;
                    }
                    Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
                        output = reply.correction_unavailable()?;
                    }
                    Err(error) => return Err(error.into()),
                }
            }
            _ => return Err(Fault::Interrupted),
        }
    }
}

struct Records<'a> {
    reader: &'a mut BufReader<ChildStdout>,
    buffer: Vec<u8>,
    limits: Limits,
    sequence: u64,
}

impl Records<'_> {
    async fn read(
        &mut self,
        reply: &mut Reply,
        exchange: &mut Exchange<'_>,
    ) -> Result<Output, Fault> {
        loop {
            let record = records::next(self.reader, &mut self.buffer)
                .await?
                .ok_or(Fault::Interrupted)?;
            if let Record::RateLimitEvent { rate_limit_info } = &record {
                // Samples stay on the account lease and process that read them.
                self.sequence += 1;
                self.limits
                    .observe(
                        Sample {
                            turn: 0,
                            sequence: self.sequence,
                        },
                        &rate_limit_info.limits(),
                        exchange.cancel,
                        exchange.run,
                    )
                    .map_err(|_| Fault::Interrupted)?;
            }
            match exchange.record(reply, record).await? {
                Output::Waiting => {}
                Output::Bytes(bytes) => exchange.publish_bytes(bytes).await?,
                Output::Failed(failure) => return Err(Fault::Model(failure)),
                result => return Ok(result),
            }
        }
    }
}
