//! Bugs that are put in on purpose, which a judge must catch: one that never turns
//! red proves nothing (`docs/design/simulation.md`, "Planted bugs").
//!
//! A bug lives in this crate only. Either it is an implementation of a trait of the
//! library that breaks its contract, or the process around the library does something
//! wrong, such as changing a message. The event stream is honest: it has what each
//! process really said and did, and the judges do not know that there is a bug.
//!
//! No seed draws one. [`campaign_with`](crate::system::campaign_with) puts one in.

use sonnette::core::{self, Claim, GroupClaim};
use sonnette::{
    Algorithm, Drf, FairShare, FallbackPolicy, GroupAlgorithm, Limit, LocalLimiter, Nanos,
    NanosDuration, Percent, RefreshPolicy, RefreshState, ResourceConfig, Response, TokenBucket,
};

use crate::event::{ClientId, Mode, ResourceId, TenantId};
use crate::level::Level;
use crate::oracle::Rule;
use crate::workload::{Plan, PlannedResource, Shape, TenantWeights};

/// A bug that is put in on purpose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Break {
    /// The allocator does not bound a grant by what the others leave: the algorithm
    /// says that its shares need no bound.
    NoBound,
    /// The client uses a lease for its whole length, with no margin for clocks that
    /// drift.
    NoDriftMargin,
    /// The client counts a lease from the arrival of the response, and not from its
    /// request.
    CountsFromArrival,
    /// The client goes on with the limit of its lease when that has expired.
    KeepsItsLimit,
    /// A pessimistic client admits the safe capacity.
    PessimisticIsSafe,
    /// The token bucket never drops the tokens above its size.
    NeverDropsTokens,
    /// Learning mode gives a client that says that it has nothing what it wants.
    GrantsWhileLearning,
    /// An allocator that starts has no learning mode.
    NeverLearns,
    /// The part of a tenant grows with the number of its clients.
    SharePerClient,
    /// A client does not ask early when its demand changes a lot.
    NeverEarly,
    /// A client never asks again after its first answer.
    AsksOnce,
    /// The resources of a group are shared each on its own.
    EachResourceAlone,
    /// A response leaves before its leases are saved.
    AnswersBeforeTheSave,
    /// What a save that failed had to write is not written by the next one.
    ForgetsAFailedSave,
    /// The storage says that its leases are complete, and has lost the largest one.
    LosesALease,
    /// An allocator serves what it loaded at once, while the earlier owner may still
    /// answer without a check.
    NeverPauses,
    /// Work that the machine refuses still costs the tenant its quota.
    ChargesARefusal,
    /// A machine that limits hears of no other usage at its limit, so it halves its
    /// budget once.
    HalvesOnce,
    /// A client uses a new list of allocators only after its next answer.
    UsesAListLate,
    /// An allocator that gains a resource has no learning mode for it.
    NewOwnerNeverLearns,
    /// An allocator that missed a list goes on with the books that it has.
    IgnoresAMissedList,
    /// A node does not tell a root what it holds from another one.
    ForgetsWhatItHolds,
    /// A node grants for the configured length, whatever is left of its own lease.
    OutlivesItsLease,
    /// A node goes on with the capacity that it had when its parent gives it less.
    KeepsItsCapacity,
}

/// What the plan of a run needs for a bug to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Needs {
    /// The allocators save their leases.
    Storage,
    /// They do, and one check is good for as long as it can be in a run.
    LongChecks,
    /// They keep them in memory.
    Memory,
    /// What the seed draws.
    Nothing,
}

impl Break {
    /// Every one.
    pub const ALL: [Self; 24] = [
        Self::NoBound,
        Self::NoDriftMargin,
        Self::CountsFromArrival,
        Self::KeepsItsLimit,
        Self::PessimisticIsSafe,
        Self::NeverDropsTokens,
        Self::GrantsWhileLearning,
        Self::NeverLearns,
        Self::SharePerClient,
        Self::NeverEarly,
        Self::AsksOnce,
        Self::EachResourceAlone,
        Self::AnswersBeforeTheSave,
        Self::ForgetsAFailedSave,
        Self::LosesALease,
        Self::NeverPauses,
        Self::ChargesARefusal,
        Self::HalvesOnce,
        Self::UsesAListLate,
        Self::NewOwnerNeverLearns,
        Self::IgnoresAMissedList,
        Self::ForgetsWhatItHolds,
        Self::OutlivesItsLease,
        Self::KeepsItsCapacity,
    ];

    /// The judges that must turn red. Others may too.
    #[must_use]
    pub fn judges(self) -> &'static [&'static str] {
        match self {
            Self::NoBound | Self::AnswersBeforeTheSave | Self::ForgetsAFailedSave => &["books"],
            Self::NoDriftMargin | Self::CountsFromArrival => &["lease"],
            Self::LosesALease => &["books", "lease"],
            Self::KeepsItsLimit | Self::PessimisticIsSafe => &["expiry"],
            Self::NeverDropsTokens => &["limit"],
            Self::GrantsWhileLearning | Self::NeverLearns => &["learning"],
            Self::SharePerClient | Self::NeverEarly | Self::AsksOnce | Self::EachResourceAlone => {
                &["fair"]
            }
            Self::ChargesARefusal => &["answer"],
            Self::HalvesOnce => &["relief"],
            Self::UsesAListLate | Self::IgnoresAMissedList | Self::NeverPauses => &["owner"],
            Self::NewOwnerNeverLearns => &["move"],
            Self::ForgetsWhatItHolds => &["claim"],
            Self::OutlivesItsLease => &["above"],
            Self::KeepsItsCapacity => &["shortfall"],
        }
    }

    /// The runs in which it shows, with as few faults as it takes. Its judges must turn
    /// red in each of them.
    #[must_use]
    pub fn campaigns(self) -> &'static [(Shape, Level)] {
        match self {
            // A lease has to expire on a client that runs.
            Self::KeepsItsLimit | Self::PessimisticIsSafe => &[(Shape::Mixed, Level::Network)],
            // An allocator has to load what an earlier one saved.
            Self::AnswersBeforeTheSave | Self::ForgetsAFailedSave | Self::LosesALease => {
                &[(Shape::Mixed, Level::Restarts)]
            }
            Self::UsesAListLate | Self::NewOwnerNeverLearns | Self::IgnoresAMissedList => {
                &[(Shape::Ring, Level::Calm), (Shape::RingTree, Level::Calm)]
            }
            // Without a tree: that shape has no storage.
            Self::NeverPauses => &[(Shape::Ring, Level::Calm)],
            Self::ForgetsWhatItHolds => &[(Shape::RingTree, Level::Calm)],
            Self::OutlivesItsLease | Self::KeepsItsCapacity => {
                &[(Shape::Tree, Level::Calm), (Shape::RingTree, Level::Calm)]
            }
            _ => &[(Shape::Mixed, Level::Calm)],
        }
    }

    pub(crate) fn needs(self) -> Needs {
        match self {
            Self::AnswersBeforeTheSave | Self::ForgetsAFailedSave | Self::LosesALease => {
                Needs::Storage
            }
            Self::NeverPauses => Needs::LongChecks,
            // A load says itself if there is a learning mode, and a storage has one
            // owner at a time.
            Self::NeverLearns | Self::NewOwnerNeverLearns | Self::IgnoresAMissedList => {
                Needs::Memory
            }
            _ => Needs::Nothing,
        }
    }
}

type Planted = Option<Break>;

/// The configuration that the allocator uses for `resource`.
pub(crate) fn config(planted: Planted, mut resource: PlannedResource) -> ResourceConfig {
    if planted == Some(Break::NoBound)
        && matches!(resource.rule, Rule::FairShare | Rule::ProportionalShare)
    {
        resource.rule = Rule::Static;
    }
    let config = resource.config();
    if planted == Some(Break::NeverLearns) {
        return config.with_learning_mode_duration(NanosDuration(0));
    }
    config
}

/// The weights that the allocator uses.
pub(crate) fn weights(plan: &Plan, mut weights: TenantWeights) -> TenantWeights {
    if plan.planted == Some(Break::SharePerClient) {
        for (tenant, weight) in &mut weights.0 {
            let clients = |client: &ClientId| {
                let mut keys = plan.demand.keys();
                keys.any(|key| (key.client, key.tenant) == (*client, *tenant))
            };
            let clients = plan.modes.keys().filter(|it| clients(it)).count() as u64;
            let clients = clients.try_into().unwrap_or(std::num::NonZeroU64::MIN);
            *weight = weight.saturating_mul(clients);
        }
    }
    weights
}

/// How the allocator shares a group.
pub(crate) fn group_algorithm(planted: Planted) -> Box<dyn GroupAlgorithm<u64>> {
    if planted == Some(Break::EachResourceAlone) {
        Box::new(Alone)
    } else {
        Box::new(Drf)
    }
}

/// Max-min fairness on each resource, as if there was no group.
#[derive(Debug)]
struct Alone;

impl GroupAlgorithm<u64> for Alone {
    fn shares(&self, capacities: &[u64], claims: &[GroupClaim<u64>], requester: usize) -> Vec<u64> {
        let share = |(place, capacity): (usize, &u64)| {
            let claims: Vec<_> = claims
                .iter()
                .map(|claim| Claim {
                    wants: claim.wants[place],
                    weight: claim.weight,
                })
                .collect();
            FairShare.share(*capacity, &claims, requester)
        };
        capacities.iter().enumerate().map(share).collect()
    }
}

/// What the allocator hears that a client holds. Only learning mode looks at it.
pub(crate) fn has(planted: Planted, has: Option<u64>, wants: u64) -> Option<u64> {
    if planted == Some(Break::GrantsWhileLearning) {
        has.or(Some(wants))
    } else {
        has
    }
}

/// The configuration of a client.
pub(crate) type Config = core::ClientConfig<NanosDuration, Fallback, Refresh, Limiter>;

pub(crate) fn client_config(planted: Planted, mode: Mode, first_seq: u64) -> Config {
    let config = sonnette::ClientConfig::default()
        .with_fallback(Fallback { planted, mode })
        .with_refresh(Refresh { planted })
        .with_limiter(Limiter::new(planted))
        .with_first_seq(first_seq);
    if planted == Some(Break::NoDriftMargin) {
        return config.with_max_clock_drift(0);
    }
    config
}

/// What a client does without a lease: its mode, unless there is a bug in it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fallback {
    planted: Planted,
    mode: Mode,
}

impl FallbackPolicy<u64> for Fallback {
    fn limit(&self, expired: &sonnette::Expired<u64>) -> Limit<u64> {
        match (self.planted, expired.last_capacity) {
            (Some(Break::KeepsItsLimit), Some(last)) => Limit::Rate(last),
            (Some(Break::PessimisticIsSafe), _) if self.mode == Mode::Pessimistic => {
                Mode::Safe.limit(expired)
            }
            _ => self.mode.limit(expired),
        }
    }
}

/// When a client asks: Doorman's timing, unless there is a bug in it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Refresh {
    planted: Planted,
}

impl RefreshPolicy<Nanos> for Refresh {
    fn next_request(&self, state: &RefreshState<Nanos>) -> Nanos {
        let doorman = sonnette::DoormanRefresh::<NanosDuration>::default();
        match self.planted {
            Some(Break::NeverEarly) => doorman.next_request(&RefreshState {
                demand_change: sonnette::DemandChange::NONE,
                ..*state
            }),
            Some(Break::AsksOnce) if state.last_response.is_some() => Nanos(u64::MAX),
            _ => doorman.next_request(state),
        }
    }
}

/// How a client enforces its limit: a token bucket, unless there is a bug in it.
#[derive(Clone, Debug)]
pub(crate) enum Limiter {
    Sound(TokenBucket<u64, Nanos>),
    /// It has no size.
    Endless {
        rate: u64,
        /// In units × nanoseconds.
        tokens: u128,
        at: Option<Nanos>,
    },
}

const SECOND: u128 = 1_000_000_000;

impl Limiter {
    fn new(planted: Planted) -> Self {
        if planted == Some(Break::NeverDropsTokens) {
            Self::Endless {
                rate: 0,
                tokens: 0,
                at: None,
            }
        } else {
            Self::Sound(TokenBucket::default())
        }
    }
}

impl LocalLimiter<u64, Nanos> for Limiter {
    fn set_limit(&mut self, now: Nanos, limit: Limit<u64>) {
        if let Self::Endless { .. } = self {
            // The tokens of the old rate arrive.
            self.try_acquire(now, 0);
        }
        match self {
            Self::Sound(bucket) => bucket.set_limit(now, limit),
            Self::Endless { rate, .. } => {
                *rate = match limit {
                    Limit::Rate(rate) => rate,
                    Limit::Unlimited => u64::MAX,
                };
            }
        }
    }

    fn try_acquire(&mut self, now: Nanos, n: u64) -> bool {
        match self {
            Self::Sound(bucket) => bucket.try_acquire(now, n),
            Self::Endless { rate, tokens, at } => {
                let since = now.0.saturating_sub(at.unwrap_or(now).0);
                *at = (*at).max(Some(now));
                *tokens += u128::from(*rate) * u128::from(since);
                let left = tokens.checked_sub(u128::from(n) * SECOND);
                *tokens = left.unwrap_or(*tokens);
                left.is_some()
            }
        }
    }

    fn next_available(&self, now: Nanos, n: u64) -> Option<Nanos> {
        match self {
            Self::Sound(bucket) => bucket.next_available(now, n),
            Self::Endless { .. } => self.clone().try_acquire(now, n).then_some(now),
        }
    }
}

/// The response as the client takes it, `since` after its request.
pub(crate) fn response(
    planted: Planted,
    response: &Response<TenantId, ResourceId>,
    since: NanosDuration,
) -> Response<TenantId, ResourceId> {
    let mut response = response.clone();
    if planted == Some(Break::CountsFromArrival) {
        for grant in &mut response.grants {
            // The client takes its margin off this too.
            grant.lease_length.0 += (since.0 * 105).div_ceil(95);
        }
    }
    response
}

/// Whether the machine hears of this usage.
pub(crate) fn hears(planted: Planted, usage: Percent, limit: u32, is_limiting: bool) -> bool {
    planted != Some(Break::HalvesOnce) || !is_limiting || usage.0 < limit
}
