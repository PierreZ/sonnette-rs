//! Why work was not admitted.

use core::fmt;

/// Why a [`Client`](crate::Client) refused a piece of work.
///
/// The variants are in the order of the checks, over all the resources that
/// the work needs: the first one that applies is the answer. So
/// [`MachineBusy`](Self::MachineBusy) means that every quota had room. A
/// refusal takes nothing, from the quotas or from the machine.
///
/// Source: `DynamoDB` ATC'22 §4.1.1 (the bucket of the partition, then the one
/// of the node); `docs/design/machine-limit.md`, "The answer to an acquire";
/// `docs/design/open-questions.md`, OQ-S44.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Refusal {
    /// The client does not use one of the resources for this tenant. The
    /// program must [`add`](crate::Client::add) it first.
    NotInUse,
    /// A quota that is not zero never admits this amount at once: it is more
    /// than the limiter holds, or a sum that the quantity cannot express.
    /// Split the work.
    TooLarge,
    /// A quota has not enough left now, or it is zero. The tenant should slow
    /// down; another machine would not help it.
    TenantOverQuota,
    /// The quotas have room and the [`Machine`](crate::Machine) has not. Try
    /// another machine.
    MachineBusy,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotInUse => "the client does not use this resource for this tenant",
            Self::TooLarge => "the work is larger than the quota ever admits at once",
            Self::TenantOverQuota => "the tenant is over its quota",
            Self::MachineBusy => "the machine is busy",
        })
    }
}

impl core::error::Error for Refusal {}
