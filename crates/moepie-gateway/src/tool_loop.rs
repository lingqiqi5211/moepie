//! Detect repeated tool exchanges before planning. Generate the local answer at delivery.
use moepie_protocol::{Protocol, reply};

pub struct Loop {
    pub turns: usize,
    pub called: String,
}
pub fn detect(_source: Protocol, _body: &[u8], _enabled: bool) -> Option<Loop> {
    unimplemented!()
}
impl Loop {
    pub fn answer(
        &self,
        _protocol: Protocol,
        _model: &str,
        _stream: bool,
        _created: u64,
    ) -> Result<Vec<u8>, reply::Error> {
        unimplemented!()
    }
}
