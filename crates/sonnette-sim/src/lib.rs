#![doc = include_str!("../README.md")]
//!
//! ## The modules
//!
//! - [`allocator`]: the process of the allocator.
//! - [`client`]: the process of a client.
//! - [`event`]: the event stream of a run, in memory outside the processes.
//! - [`workload`]: the plan of a run, and its driver.
//! - [`system`]: the processes together, and the run of many seeds.

pub mod allocator;
pub mod client;
pub mod event;
pub mod system;
mod wire;
pub mod workload;
