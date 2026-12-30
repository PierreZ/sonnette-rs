//! The sans-IO core of sonnette: global admission control with capacity leases.
//!
//! No async, no clock, no network, no storage and no randomness: the caller
//! passes the time in, and every output is a returned value.
//!
//! Each public item names the source that it implements: Doorman (by file and
//! line at commit `e2b69e1`), the `DynamoDB` paper (ATC'22), or an entry of
//! `docs/design/deviations.md` or `docs/design/open-questions.md`.

mod algorithm;
mod allocator;
mod books;
mod client;
mod config;
mod fallback;
mod group_algorithm;
mod id;
mod limit;
mod limiter;
mod machine;
mod message;
mod quantity;
mod refresh;
mod refusal;
mod ring;
mod saved;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
mod time;
mod weights;

pub use algorithm::{Algorithm, Claim, FairShare, NoAlgorithm, ProportionalShare, Static};
pub use allocator::{Allocator, ParentLease, ResourceStatus};
pub use books::StoredLease;
pub use client::{Client, ClientConfig, Lease, Node, NodeConfig, RingClient, RingNode};
pub use config::{ConfigError, ResourceConfig};
pub use fallback::{Expired, FallbackPolicy, Optimistic, Pessimistic, SafeCapacity};
pub use group_algorithm::{Drf, GroupAlgorithm, GroupClaim};
pub use id::Id;
pub use limit::Limit;
pub use limiter::{LocalLimiter, TokenBucket};
pub use machine::{Machine, MachineConfig, MachineConfigError, MachineReport, Percent, TenantLoad};
pub use message::{Grant, Release, Request, ResourceRequest, Response};
pub use quantity::Quantity;
pub use refresh::{DemandChange, DoormanRefresh, RefreshPolicy, RefreshState};
pub use refusal::Refusal;
pub use ring::{Moves, Ring, RingKey};
pub use saved::{LeaseChange, SavedLease, SavedResource};
pub use time::{Duration, Nanos, NanosDuration, Timestamp};
pub use weights::{EqualWeights, Weights};
