//! The sans-IO core of sonnette: global admission control with capacity leases.
//!
//! No async, no clock, no network, no storage and no randomness: the caller
//! passes the time in, and every output is a returned value.

#[test]
fn  broken() { panic!("throwaway") }
