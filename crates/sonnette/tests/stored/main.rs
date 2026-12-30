//! An allocator whose leases are in a storage: `docs/design/failover.md`, "Stored
//! leases".

#[cfg(feature = "testing")]
mod conformance;
mod harness;
mod properties;
mod rules;
