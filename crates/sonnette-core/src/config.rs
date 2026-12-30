//! The configuration of a resource.

use crate::{Algorithm, Duration, Quantity};
use core::fmt;

/// How the allocator shares one resource, and how long its leases last.
///
/// The fields are private, so every value of this type has passed the
/// validation of [`new`](Self::new).
///
/// Source: Doorman doorman.proto:170-190 (`ResourceTemplate`) and 138-166
/// (`Algorithm`); `docs/design/deviations.md`, D9 (no glob, no named
/// parameters).
#[derive(Debug)]
pub struct ResourceConfig<Q: Quantity, D> {
    capacity: Q,
    algorithm: Box<dyn Algorithm<Q>>,
    lease_length: D,
    refresh_interval: D,
    learning_mode_duration: Option<D>,
    safe_capacity: Option<Q>,
    capacity_from_parent: bool,
}

impl<Q: Quantity, D: Duration> ResourceConfig<Q, D> {
    /// Shares `capacity` with `algorithm`. A lease lasts `lease_length`, and
    /// a client asks again after `refresh_interval`.
    ///
    /// Learning mode lasts one lease length and the safe capacity is
    /// computed, unless [`with_learning_mode_duration`] and
    /// [`with_safe_capacity`] say otherwise.
    ///
    /// Source: Doorman server.go:398-415 (`validateResourceRepository`);
    /// `docs/design/lease-protocol.md`, "Validation";
    /// `docs/design/deviations.md`, D15 (above zero, not at least 1 second).
    ///
    /// # Errors
    ///
    /// When a duration is zero, or the lease is shorter than the refresh
    /// interval.
    ///
    /// [`with_learning_mode_duration`]: Self::with_learning_mode_duration
    /// [`with_safe_capacity`]: Self::with_safe_capacity
    pub fn new(
        capacity: Q,
        algorithm: Box<dyn Algorithm<Q>>,
        lease_length: D,
        refresh_interval: D,
    ) -> Result<Self, ConfigError> {
        if refresh_interval <= D::ZERO {
            return Err(ConfigError::ZeroRefreshInterval);
        }
        if lease_length <= D::ZERO {
            return Err(ConfigError::ZeroLeaseLength);
        }
        if lease_length < refresh_interval {
            return Err(ConfigError::LeaseShorterThanRefresh);
        }
        Ok(Self {
            capacity,
            algorithm,
            lease_length,
            refresh_interval,
            learning_mode_duration: None,
            safe_capacity: None,
            capacity_from_parent: false,
        })
    }

    /// Sets how long learning mode lasts. Zero turns it off. Shorter than the
    /// lease length, it trusts every client to refresh in time.
    ///
    /// Source: Doorman doorman.proto:157-165 (`learning_mode_duration`);
    /// `docs/design/open-questions.md`, OQ-S2.
    #[must_use]
    pub fn with_learning_mode_duration(mut self, duration: D) -> Self {
        self.learning_mode_duration = Some(duration);
        self
    }

    /// Sets the capacity that a client uses in safe mode.
    ///
    /// Source: Doorman doorman.proto:180-186 (`safe_capacity`).
    #[must_use]
    pub fn with_safe_capacity(mut self, capacity: Q) -> Self {
        self.safe_capacity = Some(capacity);
        self
    }

    /// The capacity is not the one of this configuration, but a lease from an
    /// allocator above: one for each tenant, given to
    /// [`Allocator::set_parent_lease`](crate::Allocator::set_parent_lease). A
    /// tenant without a valid one gets no grant.
    ///
    /// The safe capacity comes from the parent too. The lease length is the
    /// longest that a grant can have, and clients ask again after half of a
    /// short one. The algorithm must be the same on every allocator of the tree.
    ///
    /// Source: Doorman resource.go:62-70 and design.md:512, 530;
    /// `docs/design/tree.md`; `docs/design/deviations.md`, D20 to D22.
    #[must_use]
    pub fn with_capacity_from_parent(mut self) -> Self {
        self.capacity_from_parent = true;
        self
    }

    /// The configuration of an allocator `level` steps below the root of a tree,
    /// from that of the root: the same, with the refresh interval halved `level`
    /// times, but never to zero.
    ///
    /// The lower levels are then quicker than the ones above, and a change crosses
    /// the whole tree in less than twice the interval of the root. Clients wait 5 s
    /// at least by default ([`DoormanRefresh`](crate::DoormanRefresh)), so an
    /// interval below that makes nothing faster.
    ///
    /// Source: Doorman design.md:623; `docs/design/tree.md`, "When a node asks".
    #[must_use]
    pub fn at_level(mut self, level: u32) -> Self {
        for _ in 0..level {
            let half = self.refresh_interval.mul_ratio(1, 2);
            if half <= D::ZERO {
                break;
            }
            self.refresh_interval = half;
        }
        self
    }

    /// Whether the capacity is a lease from an allocator above.
    ///
    /// Source: Doorman resource.go:62-70; `docs/design/tree.md`.
    #[must_use]
    pub fn capacity_is_from_parent(&self) -> bool {
        self.capacity_from_parent
    }

    /// The capacity to share. Not used
    /// [`with_capacity_from_parent`](Self::with_capacity_from_parent).
    ///
    /// Source: Doorman doorman.proto:174-175 (`capacity`).
    #[must_use]
    pub fn capacity(&self) -> Q {
        self.capacity
    }

    /// How the capacity is shared.
    ///
    /// Source: Doorman doorman.proto:177-178 (`algorithm`).
    #[must_use]
    pub fn algorithm(&self) -> &dyn Algorithm<Q> {
        &*self.algorithm
    }

    /// How long a lease lasts.
    ///
    /// Source: Doorman doorman.proto:148-149 (`lease_length`).
    #[must_use]
    pub fn lease_length(&self) -> D {
        self.lease_length
    }

    /// How long a client waits before it asks again.
    ///
    /// Source: Doorman doorman.proto:151-153 (`refresh_interval`).
    #[must_use]
    pub fn refresh_interval(&self) -> D {
        self.refresh_interval
    }

    /// How long learning mode lasts: the lease length unless it was set.
    ///
    /// Source: Doorman doorman.proto:157-165 (`learning_mode_duration`);
    /// server.go:172-180.
    #[must_use]
    pub fn learning_mode_duration(&self) -> D {
        self.learning_mode_duration.unwrap_or(self.lease_length)
    }

    /// The configured safe capacity. When `None`, the allocator divides the
    /// capacity by the number of clients in its books.
    ///
    /// Source: Doorman doorman.proto:180-186 (`safe_capacity`);
    /// `docs/design/open-questions.md`, OQ-S15.
    #[must_use]
    pub fn safe_capacity(&self) -> Option<Q> {
        self.safe_capacity
    }
}

/// Why a [`ResourceConfig`] was refused.
///
/// Source: Doorman server.go:398-415 (`validateResourceRepository`), for the
/// fields of doorman.proto:148-153; `docs/design/deviations.md`, D15 (above
/// zero, not at least 1 second).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConfigError {
    /// The refresh interval is zero (server.go:404-406).
    ZeroRefreshInterval,
    /// The lease length is zero (server.go:408-410).
    ZeroLeaseLength,
    /// The lease would expire before the client asks again
    /// (server.go:412-414).
    LeaseShorterThanRefresh,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ZeroRefreshInterval => "the refresh interval must be above zero",
            Self::ZeroLeaseLength => "the lease length must be above zero",
            Self::LeaseShorterThanRefresh => {
                "the lease length must be at least the refresh interval"
            }
        })
    }
}

impl core::error::Error for ConfigError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Claim, NanosDuration, Static};
    use core::num::NonZeroU64;

    fn config(lease: u64, refresh: u64) -> Result<ResourceConfig<u64, NanosDuration>, ConfigError> {
        ResourceConfig::new(
            100,
            Box::new(Static),
            NanosDuration(lease),
            NanosDuration(refresh),
        )
    }

    #[test]
    fn each_rule_has_its_own_error() {
        assert_eq!(config(60, 0).unwrap_err(), ConfigError::ZeroRefreshInterval);
        assert_eq!(config(0, 16).unwrap_err(), ConfigError::ZeroLeaseLength);
        assert_eq!(
            config(15, 16).unwrap_err(),
            ConfigError::LeaseShorterThanRefresh
        );
    }

    #[test]
    fn a_lease_as_long_as_the_refresh_interval_is_accepted() {
        let config = config(16, 16).unwrap();
        assert_eq!(config.lease_length(), config.refresh_interval());
    }

    #[test]
    fn the_defaults_are_those_of_doorman() {
        let config = config(60, 16).unwrap();
        assert_eq!(config.capacity(), 100);
        assert_eq!(config.lease_length(), NanosDuration(60));
        assert_eq!(config.refresh_interval(), NanosDuration(16));
        assert_eq!(config.learning_mode_duration(), NanosDuration(60));
        assert_eq!(config.safe_capacity(), None);
        let claim = Claim {
            wants: 120,
            weight: NonZeroU64::MIN,
        };
        assert_eq!(config.algorithm().share(100, &[claim], 0), 100);
    }

    #[test]
    fn the_refresh_interval_halves_at_each_level_and_never_ends() {
        let at = |level| config(60, 20).unwrap().at_level(level);
        assert_eq!(at(0).refresh_interval(), NanosDuration(20));
        assert_eq!(at(2).refresh_interval(), NanosDuration(5));
        assert_eq!(at(2).lease_length(), NanosDuration(60));
        assert_eq!(at(u32::MAX).refresh_interval(), NanosDuration(1));
    }

    #[test]
    fn the_optional_settings_replace_the_defaults() {
        let config = config(60, 16)
            .unwrap()
            .with_learning_mode_duration(NanosDuration::ZERO)
            .with_safe_capacity(0);
        assert_eq!(config.learning_mode_duration(), NanosDuration::ZERO);
        assert_eq!(config.safe_capacity(), Some(0));
    }
}
