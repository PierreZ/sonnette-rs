//! What a program saves of an allocator, to have its leases after a restart.
//!
//! The core saves nothing. It says what changes, as values, and takes the saved
//! leases back (`docs/design/failover.md`, "Stored leases").

use core::num::NonZeroU64;

/// What is saved of the lease of one (tenant, client) on a resource.
///
/// It has no point in time, because the clock of the next allocator has another
/// origin. That one counts the whole `lease_length` from its load.
///
/// Source: Doorman store.go:20-36; `docs/design/deviations.md`, D2 and D33;
/// `docs/design/open-questions.md`, OQ-S59.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SavedLease<C, T, Q, D> {
    /// The tenant that the capacity is for.
    pub tenant: T,
    /// Who holds the lease.
    pub client: C,
    /// The capacity granted.
    pub has: Q,
    /// The capacity asked for.
    pub wants: Q,
    /// How many clients the lease stands for: 1 for a client
    /// (`docs/design/tree.md`).
    pub clients: NonZeroU64,
    /// At least how long each grant of this lease lasted. It may be longer than
    /// the last one.
    pub lease_length: D,
}

/// One change of what a program saves of an allocator. A resource starts with
/// no lease, and not complete.
///
/// A resource is **complete** when its saved leases are all those that can be
/// out. An allocator that loads them needs no learning mode.
///
/// Applying a change two times is the same as one time.
///
/// Source: `docs/design/deviations.md`, D33; `docs/design/failover.md`, "What is
/// saved".
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum LeaseChange<C, T, R, Q, D> {
    /// A lease is new, or is not what was saved. It replaces the saved lease of
    /// the same tenant and client.
    Set {
        /// The resource that the capacity is of.
        resource: R,
        /// The lease.
        lease: SavedLease<C, T, Q, D>,
    },
    /// A lease has expired, or was given back.
    Gone {
        /// The resource that the capacity was of.
        resource: R,
        /// The tenant that it was for.
        tenant: T,
        /// Who held it.
        client: C,
    },
    /// Nothing that was saved for the resource counts any more: it has no lease,
    /// and is not complete. It was removed, or it starts without saved leases.
    Cleared {
        /// The resource.
        resource: R,
    },
    /// The resource is not complete: it is in learning mode. Its leases stay.
    Learning {
        /// The resource.
        resource: R,
    },
    /// The resource is complete: its learning mode is over.
    Learned {
        /// The resource.
        resource: R,
    },
}

impl<C, T, R, Q, D> LeaseChange<C, T, R, Q, D> {
    /// The resource that changed.
    ///
    /// Source: `docs/design/deviations.md`, D33.
    pub fn resource(&self) -> &R {
        match self {
            Self::Set { resource, .. }
            | Self::Gone { resource, .. }
            | Self::Cleared { resource }
            | Self::Learning { resource }
            | Self::Learned { resource } => resource,
        }
    }
}

/// What an allocator that takes over a resource knows of it. The default is
/// nothing.
///
/// Source: `docs/design/failover.md`, "Stored leases" and "A resource that moves
/// in a ring"; `docs/design/deviations.md`, D33.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedResource<C, T, Q, D> {
    /// The leases, at most one per tenant and client. If there are more, the
    /// last one counts.
    pub leases: Vec<SavedLease<C, T, Q, D>>,
    /// Whether these are all the leases that can be out. If not, the resource
    /// goes through learning mode.
    pub complete: bool,
}

impl<C, T, Q, D> Default for SavedResource<C, T, Q, D> {
    fn default() -> Self {
        Self {
            leases: Vec::new(),
            complete: false,
        }
    }
}
