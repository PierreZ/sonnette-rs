//! Which allocator owns a resource, from the list alone.
//!
//! A second copy of `docs/design/ring.md`, "Which allocator owns a resource",
//! with the MD5 of another crate, and with no sorted ring: it looks at every
//! token.

use std::collections::BTreeMap;

use crate::event::AllocatorId;

/// For each unit of the weight of an allocator.
const TOKENS: u32 = 256;

fn position(bytes: &[u8]) -> u128 {
    u128::from_be_bytes(md5::compute(bytes).0)
}

/// The allocator of the first token at or after the position of `key`, around
/// the circle, or `None` for an empty list. `allocators` has the weight of each
/// one.
#[must_use]
pub fn owner(allocators: &BTreeMap<AllocatorId, u16>, key: u64) -> Option<AllocatorId> {
    let place = position(&key.to_be_bytes());
    let tokens = allocators.iter().flat_map(|(allocator, weight)| {
        (0..u32::from(*weight) * TOKENS).map(|token| {
            let mut bytes = allocator.to_be_bytes().to_vec();
            bytes.extend(token.to_be_bytes());
            // How far it is, going up.
            (position(&bytes).wrapping_sub(place), *allocator)
        })
    });
    tokens.min().map(|(_, allocator)| allocator)
}
