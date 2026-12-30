//! Share one sandbox type across the core crate's private tests.
#[path = "../../../support/home.rs"]
mod shared;

pub(crate) use shared::TestSandbox;
