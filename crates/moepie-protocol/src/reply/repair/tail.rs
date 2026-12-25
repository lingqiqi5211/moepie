use crate::{array, reply::Error, string};
use serde_json::Value;

#[derive(Default)]
pub(super) struct Tail {
    stopped: bool,
    calls: bool,
    usage: bool,
}
impl Tail {
    pub fn observe(&mut self, v: &Value) {
        for c in array(&v["choices"]) {
            self.calls |= !array(&c["delta"]["tool_calls"]).is_empty();
            self.stopped |= !string(&c["finish_reason"]).is_empty();
        }
        self.usage = ["prompt_tokens", "completion_tokens"]
            .iter()
            .any(|&k| v["usage"][k].as_u64().is_some_and(|n| n > 0));
    }
    pub fn end(&mut self) -> Result<Option<&'static str>, Error> {
        if self.stopped {
            return Ok(None);
        }
        if !self.usage {
            return Err(Error::Interrupted);
        }
        self.stopped = true;
        Ok(Some(if self.calls { "tool_calls" } else { "stop" }))
    }
}
