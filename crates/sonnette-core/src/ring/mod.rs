//! Which allocator owns a resource, when there are several.

mod key;
mod md5;
#[cfg(test)]
mod tests;

pub use key::RingKey;

use crate::Id;
use core::fmt;
use core::num::NonZeroU16;
use md5::md5;
use std::collections::BTreeMap;

/// Virtual nodes of an allocator, for each unit of its weight.
///
/// Source: `docs/design/open-questions.md`, OQ-S51.
const TOKENS_PER_WEIGHT: u32 = 256;

/// A list of allocators with its version, which gives the owner of each
/// resource.
///
/// Every allocator and every client builds it from the same list, and finds
/// the same owners alone, without a message. Only the owner may grant a
/// resource.
///
/// The ring is consistent hashing: when an allocator joins, the only
/// resources that move go to it, and when one leaves, only its own move. It
/// spreads resources, not load: a busy resource stays on one allocator.
///
/// The **version** goes up by exactly one with each new list, and one version is
/// one list. The program decides who is in the list and brings it to every
/// process (`docs/design/deviations.md`, D12).
///
/// ```
/// use sonnette_core::Ring;
/// use std::num::NonZeroU16;
///
/// let one = NonZeroU16::MIN;
/// let ring = Ring::new(1, [("a1", one), ("a2", one), ("a3", one)]);
/// assert_eq!(ring.owner("users"), Some(&"a2"));
///
/// // A fourth allocator joins. This is what a2 has to give up.
/// let next = Ring::new(2, [("a1", one), ("a2", one), ("a3", one), ("a4", one)]);
/// let moves = ring.moves(&next, &"a2", ["orders", "users", "carts"]);
/// assert_eq!(moves.expect("a newer list").given_up, ["users"]);
/// ```
///
/// Source: Dynamo SOSP'07 §4.1 and §4.2 (the mapping); `DynamoDB` ATC'22 §4.2
/// (a ring of allocators); `docs/design/ring.md`;
/// `docs/design/deviations.md`, D30 and D31.
#[derive(Clone, PartialEq, Eq)]
pub struct Ring<A> {
    version: u64,
    /// In order.
    allocators: Vec<A>,
    /// Positions, each with the index of its allocator. In order, and no
    /// position twice.
    tokens: Vec<(u128, usize)>,
}

impl<A: Id + RingKey> Ring<A> {
    /// The ring of a list: each allocator with its weight.
    ///
    /// An allocator of weight 2 owns about twice as much as one of weight 1.
    /// The order of the list does not matter. An allocator that is in it twice
    /// counts once, with its highest weight.
    ///
    /// Each unit of weight takes 256 tokens of 32 bytes. Use small weights,
    /// such as 1 for all.
    ///
    /// Source: Dynamo SOSP'07 §4.2 (virtual nodes, more of them for a larger
    /// machine); `docs/design/ring.md`, "Which allocator owns a resource";
    /// `docs/design/deviations.md`, D30; `docs/design/open-questions.md`,
    /// OQ-S51 and OQ-S67.
    #[must_use]
    pub fn new(version: u64, allocators: impl IntoIterator<Item = (A, NonZeroU16)>) -> Self {
        let mut weights = BTreeMap::new();
        for (allocator, weight) in allocators {
            let highest = weights.entry(allocator).or_insert(weight);
            *highest = weight.max(*highest);
        }
        let mut tokens = Vec::new();
        for (index, (allocator, weight)) in weights.iter().enumerate() {
            let mut bytes = allocator.ring_key().as_ref().to_vec();
            let key_len = bytes.len();
            for token in 0..u32::from(weight.get()) * TOKENS_PER_WEIGHT {
                bytes.truncate(key_len);
                bytes.extend(token.to_be_bytes());
                tokens.push((md5(&bytes), index));
            }
        }
        // At the same position, the lower identifier comes first and stays.
        tokens.sort_unstable();
        tokens.dedup_by_key(|(position, _)| *position);
        Self {
            version,
            allocators: weights.into_keys().collect(),
            tokens,
        }
    }

    /// The version of the list.
    ///
    /// Source: `docs/design/ring.md`, "The list";
    /// `docs/design/open-questions.md`, OQ-S53.
    #[must_use]
    pub fn version(&self) -> u64 {
        self.version
    }

    /// The allocator that owns `resource`: the one of the first token at or
    /// after the position of the resource. `None` when the list is empty.
    ///
    /// Source: Dynamo SOSP'07 §4.1 and §4.2; `docs/design/ring.md`, "Which
    /// allocator owns a resource".
    #[must_use]
    pub fn owner<R: RingKey + ?Sized>(&self, resource: &R) -> Option<&A> {
        let position = md5(resource.ring_key().as_ref());
        let next = self.tokens.partition_point(|(token, _)| *token < position);
        let (_, index) = self.tokens.get(next).or_else(|| self.tokens.first())?;
        self.allocators.get(*index)
    }

    /// Of `resources`, those that the allocator `me` gains and gives up when
    /// `next` replaces this list.
    ///
    /// `None` when the version of `next` is not above this one: an old list
    /// must change nothing, so keep this one.
    ///
    /// When the version of `next` is more than one above this one, the allocator
    /// **missed a list**. That list can have given a resource to another
    /// allocator for a while, so each resource that `me` owns by both lists is
    /// then in `given_up` and in `gained`. Give up first, then take over: the
    /// resource starts again, in learning mode or with a load from the storage.
    ///
    /// The cost: a program whose versions have gaps, such as a revision that it
    /// shares with other data, gets a learning mode on every new list. That is
    /// safe, but new clients wait for one lease length each time.
    ///
    /// An allocator gives it every resource that it could own. When it starts,
    /// it gains the resources that [`owner`](Self::owner) gives it.
    ///
    /// Source: Dynamo SOSP'07 §4.2 (what moves when a node joins or leaves);
    /// `docs/design/ring.md`, "The list" and "A resource moves";
    /// `docs/design/open-questions.md`, OQ-S71.
    #[must_use]
    pub fn moves<R: RingKey + Clone>(
        &self,
        next: &Self,
        me: &A,
        resources: impl IntoIterator<Item = R>,
    ) -> Option<Moves<R>> {
        if next.version <= self.version {
            return None;
        }
        let missed_a_list = next.version - self.version > 1;
        let mut moves = Moves {
            gained: Vec::new(),
            given_up: Vec::new(),
        };
        for resource in resources {
            let before = self.owner(&resource) == Some(me);
            let after = next.owner(&resource) == Some(me);
            match (before, after) {
                (true, true) if missed_a_list => {
                    moves.given_up.push(resource.clone());
                    moves.gained.push(resource);
                }
                (false, true) => moves.gained.push(resource),
                (true, false) => moves.given_up.push(resource),
                _ => {}
            }
        }
        Some(moves)
    }
}

/// Without the tokens: there are hundreds for each allocator.
impl<A: fmt::Debug> fmt::Debug for Ring<A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ring")
            .field("version", &self.version)
            .field("allocators", &self.allocators)
            .finish_non_exhaustive()
    }
}

/// What a new list changes for one allocator, from [`Ring::moves`].
///
/// Both lists are in the order in which the resources were given. A resource is in
/// both when the allocator missed a list: give up first, then take over.
///
/// Source: `docs/design/ring.md`, "A resource moves".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Moves<R> {
    /// The allocator is now the owner. It starts with empty books, in learning
    /// mode: [`Allocator::take_over`](crate::Allocator::take_over).
    ///
    /// Source: `docs/design/ring.md`, "The new owner".
    pub gained: Vec<R>,
    /// The allocator is not the owner any more. It forgets the resource with
    /// its leases, and grants nothing for it:
    /// [`Allocator::give_up`](crate::Allocator::give_up).
    ///
    /// Source: `docs/design/ring.md`, "The old owner".
    pub given_up: Vec<R>,
}
