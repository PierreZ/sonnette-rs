//! How much each tenant counts.

use core::num::NonZeroU64;

/// The weight of each tenant: twice the weight is a right to twice the
/// capacity, for the algorithms that share one.
///
/// The answer for a tenant must stay the same until the caller changes the
/// weights on purpose, with [`Allocator::set_weights`](crate::Allocator::set_weights):
/// the shares are computed again with each request.
///
/// Source: `docs/design/algorithms.md`, "Weights";
/// `docs/design/deviations.md`, D13. Doorman has a number of subclients per
/// client (algorithm.go:38-39).
pub trait Weights<T> {
    /// The weight of `tenant`. A tenant that must get nothing is not a
    /// weight of zero: do not send its requests.
    ///
    /// Source: `docs/design/deviations.md`, D13.
    fn weight(&self, tenant: &T) -> NonZeroU64;
}

/// Every tenant has the weight 1.
///
/// Source: `docs/design/algorithms.md`, "Weights".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EqualWeights;

impl<T> Weights<T> for EqualWeights {
    fn weight(&self, _tenant: &T) -> NonZeroU64 {
        NonZeroU64::MIN
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_weights_give_one_to_every_tenant() {
        assert_eq!(EqualWeights.weight(&"a").get(), 1);
        assert_eq!(EqualWeights.weight(&()).get(), 1);
    }
}
