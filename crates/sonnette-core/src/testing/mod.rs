//! Conformance suites: one per trait, for any implementation of it.
//!
//! Each suite is a function that panics with a clear message when the
//! implementation breaks the contract of its trait. The default
//! implementations run them in their own tests; call the same function from
//! the tests of yours.
//!
//! Source: `docs/design/api.md`, "Conformance suites".

mod algorithm;
mod fallback_policy;
mod group_algorithm;
mod lease_store;
mod local_limiter;
mod quantity;
mod refresh_policy;
mod ring_key;
mod timestamp;

pub use algorithm::algorithm;
pub use fallback_policy::fallback_policy;
pub use group_algorithm::group_algorithm;
pub use lease_store::lease_store;
#[cfg(test)]
pub(crate) use local_limiter::Admissions;
pub use local_limiter::local_limiter;
pub use quantity::quantity;
pub use refresh_policy::refresh_policy;
pub use ring_key::ring_key;
pub use timestamp::timestamp;
