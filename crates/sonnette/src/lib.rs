#![doc = include_str!("../README.md")]
//!
//! ## The names in this crate
//!
//! This crate is a facade: it re-exports all of `sonnette-core`, with its
//! documentation, where each item names its source.
//!
//! The types that a program holds and sends are aliases with the default types
//! filled in: `u64` for a quantity, [`Nanos`] and [`NanosDuration`] for the
//! time. What is left are your identifiers, the weights of the
//! [`Allocator`] and the fallback policy of the [`Client`]:
//!
//! ```
//! use sonnette::{Allocator, Client, Pessimistic};
//!
//! struct Machine {
//!     allocator: Allocator<u64, u64, u64>,
//!     client: Client<u64, u64, u64>,
//!     batch: Client<u64, u64, u64, Pessimistic>,
//! }
//! ```
//!
//! For another quantity, another time, or your own limiter or refresh
//! policy, take the generic type of the same name in [`core`].
//!
//! [`prelude`] has the names that almost every program needs.

mod aliases;
pub mod prelude;
mod stored;
#[cfg(feature = "testing")]
pub mod testing;

pub use aliases::{
    Allocator, Client, ClientConfig, Grant, Lease, LeaseChange, Machine, MachineReport, Node,
    NodeConfig, ParentLease, Request, ResourceConfig, ResourceRequest, ResourceStatus, Response,
    RingClient, RingNode, SavedLease, SavedResource,
};
/// All of `sonnette-core`, where every type has all its parameters.
///
/// Source: `docs/design/open-questions.md`, OQ-P1.
pub use sonnette_core as core;
pub use stored::{LeaseStorage, Load, Loaded, MemoryStorage, Owned, Saved, StoredAllocator};
// The aliases above win over the generic types of the same names.
#[doc(inline)]
pub use sonnette_core::*;
