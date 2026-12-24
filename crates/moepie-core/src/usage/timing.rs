use std::time::Duration;

use jiff::{Timestamp, fmt::temporal::DateTimePrinter, tz::TimeZone};

use super::{CompletedCall, Decode, Error, Record, Totals};

impl Record {
    /// The request clock supplies wall time once. Relative markers and the end
    /// time use a monotonic clock so wall clock adjustments cannot change speed.
    pub fn start(at: Timestamp, zone: &TimeZone) -> Self {
        let offset = zone.to_offset(at);
        let time = if offset.seconds() == 0 {
            at.to_string()
        } else {
            DateTimePrinter::new().timestamp_with_offset_to_string(&at, offset)
        };
        Self {
            time,
            ..Self::default()
        }
    }

    /// Call at the last byte, after recording the first content/text/reasoning
    /// markers. The writer never consults a clock.
    pub fn finish(mut self, elapsed: Duration) -> Result<CompletedCall, Error> {
        self.ms = elapsed
            .as_millis()
            .try_into()
            .map_err(|_| Error::Invalid("elapsed time"))?;
        self.recorded()
    }

    /// For a record that already has its final elapsed time.
    pub fn recorded(self) -> Result<CompletedCall, Error> {
        let started = self
            .time
            .parse()
            .map_err(|_| Error::Invalid("start time"))?;
        if self
            .cost
            .into_iter()
            .chain(self.credits)
            .any(|v| !v.is_finite())
        {
            return Err(Error::Invalid("non-finite cost or credits"));
        }
        Ok(CompletedCall {
            started,
            decode: self.decode_window(),
            record: self,
        })
    }

    fn decode_window(&self) -> Option<Decode> {
        if self.ttft_ms <= 0 || self.reasoning_hidden && self.first_text_ms <= 0 {
            return None;
        }
        let (tokens, start) = if self.reasoning <= 0 {
            (self.output, self.ttft_ms)
        } else if self.first_text_ms > 0 {
            (self.output.checked_sub(self.reasoning)?, self.first_text_ms)
        } else if self.first_reasoning_ms >= self.ttft_ms
            && self.flow_ms > 0
            && self.reasoning <= self.output
        {
            (self.output, self.first_reasoning_ms)
        } else {
            return None;
        };
        let ms = self.ms.checked_sub(start)?;
        // 0.1.17 DecodeOf excludes whole bursts, including a long pause
        // followed by an implausibly fast answer after visible reasoning.
        let window = i128::from(ms);
        let output = i128::from(tokens);
        if ms < 100 || tokens <= 0 || output * 1000 > 10_000 * window {
            return None;
        }
        if self.flow_ms > 0 && i128::from(self.flow_ms) * 4 < window {
            return None;
        }
        if self.reasoning > 0 && self.first_text_ms > self.ttft_ms {
            let wait = i128::from(self.first_text_ms - self.ttft_ms);
            if output * wait > (i128::from(self.reasoning) * window).saturating_mul(20) {
                return None;
            }
        }
        Some(Decode { tokens, ms })
    }
}

impl Totals {
    pub fn mean_ttft_ms(&self) -> i64 {
        self.ttft_ms.checked_div(self.timed).unwrap_or(0)
    }

    /// Tokens per second over all measured windows, including parallel calls.
    pub fn speed(&self) -> f64 {
        if self.decode_ms <= 0 {
            return 0.0;
        }
        self.decode_out as f64 / (self.decode_ms as f64 / 1000.0)
    }

    pub fn hit_rate(&self) -> Option<f64> {
        let known =
            i128::from(self.input) + i128::from(self.cache_read) + i128::from(self.cache_write)
                - i128::from(self.cache_unknown);
        (known > 0).then(|| self.cache_read as f64 / known as f64)
    }
}
