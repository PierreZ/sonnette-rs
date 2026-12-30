//! Leases that survive a restart, in a storage that the program implements.
//!
//! Optional: an [`Allocator`](crate::Allocator) alone keeps its leases in memory
//! and learns after a restart, as Doorman and `DynamoDB` do.

mod allocator;
mod memory;
mod storage;

pub use allocator::{Load, StoredAllocator};
pub use memory::MemoryStorage;
pub use storage::{LeaseStorage, Loaded, Owned, Saved};
