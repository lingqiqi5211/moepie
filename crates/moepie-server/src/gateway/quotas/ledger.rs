//! Only the server chooses the local ledger and the optional account timeline.
use moepie_core::{
    accounts::antigravity::timeline,
    clock::Timestamp,
    quotas::windows::Ledger,
    usage::{self, Record, SqliteLedger},
};
use std::path::PathBuf;

pub(in crate::gateway) struct Local(pub(in crate::gateway) PathBuf);

impl Ledger for Local {
    fn scan(
        &self,
        from: Timestamp,
        through: Timestamp,
        visit: &mut dyn FnMut(Timestamp, Record),
    ) -> Result<Option<Timestamp>, usage::Error> {
        let ledger = SqliteLedger::reporting(&self.0.join("v2"), Default::default());
        ledger.window_calls(from, through, visit)
    }

    fn switches(&self, from: Timestamp) -> Vec<timeline::Event> {
        timeline::read(&self.0, Some(from)).unwrap_or_default()
    }
}
