#![doc = include_str!("../README.md")]
//!
//! ## The modules
//!
//! - [`allocator`]: the process of the allocator.
//! - [`client`]: the process of a client.
//! - [`event`]: the event stream of a run, in memory outside the processes.
//! - [`oracle`]: the ideal shares, by rules written a second time.
//! - [`judge`]: the rules that a run must keep, one judge per invariant.
//! - [`workload`]: the plan of a run, and its driver.
//! - [`system`]: the processes together, and the run of many seeds.

pub mod allocator;
pub mod client;
pub mod event;
pub mod judge;
pub mod oracle;
pub mod system;
mod wire;
pub mod workload;
