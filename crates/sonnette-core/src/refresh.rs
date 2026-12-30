//! When a client asks the allocator again.

use crate::{Duration, Quantity, Timestamp};
use core::cmp::Ordering;

/// What a client knows when it decides when to ask again.
///
/// The client fills it in while no request waits for an answer. Every time in
/// it is on the client's clock and at most `now`.
///
/// Source: Doorman client.go:216-278 and 313-396 (the state of `run` and
/// `performRequests`); design.md:384-391.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RefreshState<I: Timestamp> {
    /// The current time.
    pub now: I,
    /// When the client produced its last request, or nothing if it never did.
    pub last_request: Option<I>,
    /// When the last response arrived, or nothing if none ever did.
    pub last_response: Option<I>,
    /// The smallest refresh interval of the client's grants when the last response
    /// arrived. Nothing if it had none, or if something that it had asked for was
    /// left without a grant and without a lease: that counts as an interval of zero.
    ///
    /// Source: Doorman client.go:380-395; doorman.pb.go:127-132.
    pub refresh_interval: Option<I::Duration>,
    /// The requests that failed in a row since the last response.
    pub failures: u32,
    /// When the client learned of the last of these failures.
    pub last_failure: Option<I>,
    /// Whether a (tenant, resource) was added since the last request.
    pub resource_added: bool,
    /// The largest change of `wants` since the last request, over everything
    /// that the client uses.
    pub demand_change: DemandChange,
}

/// By how much `wants` changed, as the ratio of the larger value to the
/// smaller one.
///
/// A change is as large up as down. A change from or to zero is the largest
/// one. The order is that of the ratios, so a client with several resources
/// keeps the [`max`](Ord::max).
///
/// Source: Doorman design.md:388 ("changed significantly");
/// `docs/design/open-questions.md`, OQ-S5.
#[derive(Clone, Copy, Debug)]
pub struct DemandChange {
    /// Never zero.
    larger: u64,
    smaller: u64,
}

impl DemandChange {
    /// The same `wants` as before.
    ///
    /// Source: `docs/design/open-questions.md`, OQ-S5.
    pub const NONE: Self = Self {
        larger: 1,
        smaller: 1,
    };

    /// The change from the `wants` of the last request to the current one.
    ///
    /// Source: `docs/design/open-questions.md`, OQ-S5.
    #[must_use]
    pub fn between<Q: Quantity>(before: Q, now: Q) -> Self {
        let (before, now) = (before.to_units(), now.to_units());
        if before == now {
            return Self::NONE;
        }
        Self {
            larger: before.max(now),
            smaller: before.min(now),
        }
    }

    /// Whether `wants` changed, and by a factor of at least `percent / 100`.
    ///
    /// Source: `docs/design/open-questions.md`, OQ-S5.
    #[must_use]
    pub fn reaches(self, percent: u32) -> bool {
        self.larger > self.smaller
            && u128::from(self.larger) * 100 >= u128::from(self.smaller) * u128::from(percent)
    }
}

impl Ord for DemandChange {
    fn cmp(&self, other: &Self) -> Ordering {
        let left = u128::from(self.larger) * u128::from(other.smaller);
        let right = u128::from(other.larger) * u128::from(self.smaller);
        left.cmp(&right)
    }
}

impl PartialOrd for DemandChange {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for DemandChange {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for DemandChange {}

/// When a client sends its next request.
///
/// The answer depends on the state only. It is never before the last request.
/// After a failure it leaves the allocator the time of the policy's backoff,
/// unless a resource was added.
///
/// Source: Doorman client.go:216-278 and 313-396; design.md:384-391.
pub trait RefreshPolicy<I: Timestamp> {
    /// The time of the next request. A time at or before `state.now` means
    /// that the request is due.
    ///
    /// Source: Doorman client.go:380-395; design.md:384-391.
    fn next_request(&self, state: &RefreshState<I>) -> I;
}

/// Doorman's timing, with the early refresh of its design document.
///
/// - Never asked, or a resource was added: now.
/// - After a response: after the smallest refresh interval granted, but at
///   least the minimum interval (5 s by default). Something without a grant
///   counts as zero, so then it is the minimum interval.
/// - After failures in a row: after 1 s, then 1.3 times longer each time, up
///   to 60 s by default.
/// - `wants` changed by a factor of 2 (by default) since the last request: as
///   soon as the minimum interval has passed since that request. This never
///   shortens the wait after a failure.
///
/// Source: Doorman client.go:50-54, 216-278 and 313-396; connection.go:78;
/// timeutil.go:19-36; design.md:384-391; `docs/design/lease-protocol.md`,
/// "When the client asks"; `docs/design/open-questions.md`, OQ-S1, OQ-S5,
/// OQ-S6 and OQ-S25.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DoormanRefresh<D> {
    minimum_interval: D,
    backoff_base: D,
    backoff_percent: u32,
    backoff_maximum: D,
    demand_percent: u32,
}

impl<D: Duration> Default for DoormanRefresh<D> {
    fn default() -> Self {
        const SECOND: u128 = 1_000_000_000;
        Self {
            minimum_interval: D::from_nanos(5 * SECOND),
            backoff_base: D::from_nanos(SECOND),
            backoff_percent: 130,
            backoff_maximum: D::from_nanos(60 * SECOND),
            demand_percent: 200,
        }
    }
}

impl<D: Duration> DoormanRefresh<D> {
    /// The shortest time between two requests, except after a failure or when
    /// a resource is added. A shorter interval in a grant is raised to it.
    ///
    /// Source: Doorman client.go:117-121 and 389-393; connection.go:78.
    #[must_use]
    pub fn with_minimum_interval(self, minimum_interval: D) -> Self {
        Self {
            minimum_interval,
            ..self
        }
    }

    /// The wait after a first failure, its growth at each further failure in
    /// percent (130 is a factor of 1.3; 100 or less is no growth), and the
    /// longest wait.
    ///
    /// Source: Doorman client.go:50-54; timeutil.go:19-36.
    #[must_use]
    pub fn with_backoff(self, base: D, growth_percent: u32, maximum: D) -> Self {
        Self {
            backoff_base: base,
            backoff_percent: growth_percent,
            backoff_maximum: maximum,
            ..self
        }
    }

    /// The change of `wants` that brings the next request forward, in percent:
    /// 200 is at least doubled or at most halved; 100 or less is any change.
    ///
    /// Source: Doorman design.md:388; `docs/design/open-questions.md`, OQ-S5.
    #[must_use]
    pub fn with_demand_change(self, percent: u32) -> Self {
        Self {
            demand_percent: percent,
            ..self
        }
    }

    /// `min(base × growthⁿ, maximum)`, where `n` counts from zero.
    ///
    /// Source: Doorman timeutil.go:19-36, in integers
    /// (`docs/design/deviations.md`, D5).
    fn backoff(&self, n: u32) -> D {
        // Counts in 2^-16 ns, so that rounding down at each step does not add
        // up to a nanosecond.
        const SCALE: u128 = 1 << 16;
        let maximum = self.backoff_maximum.as_nanos().saturating_mul(SCALE);
        let mut wait = self.backoff_base.as_nanos().saturating_mul(SCALE);
        for _ in 0..n {
            let next = wait.saturating_mul(u128::from(self.backoff_percent)) / 100;
            // At the maximum, or it does not grow: `n` can be very large.
            if wait >= maximum || next <= wait {
                break;
            }
            wait = next;
        }
        if wait >= maximum {
            self.backoff_maximum
        } else {
            D::from_nanos(wait / SCALE)
        }
    }
}

impl<I: Timestamp> RefreshPolicy<I> for DoormanRefresh<I::Duration> {
    fn next_request(&self, state: &RefreshState<I>) -> I {
        let Some(last_request) = state.last_request else {
            return state.now;
        };
        if state.resource_added {
            return state.now.max(last_request);
        }
        if let Some(retries) = state.failures.checked_sub(1) {
            let failed = state
                .last_failure
                .map_or(last_request, |at| at.max(last_request));
            return failed.saturating_add(self.backoff(retries));
        }
        if state.demand_change.reaches(self.demand_percent) {
            return last_request.saturating_add(self.minimum_interval);
        }
        // Without a grant the interval is zero in Doorman (client.go:384), so
        // the minimum applies.
        let interval = state
            .refresh_interval
            .map_or(self.minimum_interval, |granted| {
                granted.max(self.minimum_interval)
            });
        let answered = state
            .last_response
            .map_or(last_request, |at| at.max(last_request));
        answered.saturating_add(interval)
    }
}

#[cfg(test)]
mod tests;
