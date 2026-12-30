//! How the capacities of a group of resources are split together.

mod drf;
mod wide;

pub use drf::Drf;

use crate::Quantity;
use core::fmt::Debug;
use core::num::NonZeroU64;

/// What one participant asks for on each resource of a group, and how much it
/// counts.
///
/// Source: UCB/EECS-2011-18, §4.1 (the demand vector) and §4.3 (the weight);
/// `docs/design/open-questions.md`, OQ-S29 (the wants are the vector);
/// `docs/design/deviations.md`, D19 (one weight for all resources).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupClaim<Q> {
    /// The capacity that the participant desires, one per resource of the
    /// group.
    pub wants: Vec<Q>,
    /// Its weight: twice the weight is a right to twice the capacity.
    pub weight: NonZeroU64,
}

/// How the capacities of a group of resources are split between those who
/// claim them, when the same work uses all of them.
///
/// It is to a group what [`Algorithm`](crate::Algorithm) is to one resource:
/// a pure function that does not see what anybody holds. The trait is
/// object-safe, and an allocator that holds one can move between threads.
///
/// `testing::group_algorithm` (feature `testing`) checks the contract.
///
/// Source: UCB/EECS-2011-18, §4 and §5 (several policies for several
/// resources); `docs/design/api.md`, "`GroupAlgorithm`".
pub trait GroupAlgorithm<Q: Quantity>: Debug + Send + Sync {
    /// The shares of `claims[requester]`, one per resource, when `capacities`
    /// are split between all `claims`: what it should hold once everybody has
    /// refreshed. Never more than it wants.
    ///
    /// On each resource, the shares of all claims add up to at most the
    /// capacity. The wants of a claim have the order of `capacities`. The
    /// claims are in key order, and the position breaks ties.
    ///
    /// Source: `docs/design/dimensions.md`, "In integers";
    /// `docs/design/deviations.md`, D1, D5 and D8.
    ///
    /// # Panics
    ///
    /// May panic when `requester` is not an index of `claims`, or when a claim
    /// does not have one `wants` per capacity.
    fn shares(&self, capacities: &[Q], claims: &[GroupClaim<Q>], requester: usize) -> Vec<Q>;
}
