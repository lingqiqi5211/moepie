//! Business rules: providers and accounts, routing and fallback, limits, quotas,
//! the usage ledger, settings, and the only file and process access layer.

#[doc(hidden)]
pub mod access;
pub mod accounts;
pub mod allowance;
pub mod budget;
pub mod catalog;
pub mod clock;
pub mod fs_store;
#[doc(hidden)]
pub mod gateway_settings;
#[doc(hidden)]
pub mod logins;
pub mod migrate;
pub mod outage;
pub mod plugins;
pub mod pricing;
pub mod proc;
pub mod providers;
pub mod quotas;
pub mod routes;
#[doc(hidden)]
pub mod secrets;
pub mod termsafe;
pub mod usage;

#[cfg(test)]
#[path = "../../../tests/unit-rust/src/private/home.rs"]
mod test_home;
