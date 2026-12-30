//! The invariants of `docs/design/invariants.md`, checked on a history.
//!
//! The harness reports what it sees, and [`Checks`] keeps its own record of
//! it: it asks neither the allocator nor a client what it should be. World
//! times and local times are both in nanoseconds; each method names which one
//! it takes.

use sonnette_core::{Expired, FallbackPolicy, Limit, Optimistic, Pessimistic, SafeCapacity};
use std::collections::BTreeMap;

pub const SECOND: u64 = 1_000_000_000;
/// The lease length of the resource, `L`.
pub const LEASE: u64 = 60 * SECOND;
/// The bound on the rate error of a clock, `ρ`, in parts per million.
pub const DRIFT: u64 = 50_000;
const ONE: u64 = 1_000_000;

/// `LEASE × num / den`, rounded down.
fn lease_times(num: u64, den: u64) -> u64 {
    u64::try_from(u128::from(LEASE) * u128::from(num) / u128::from(den)).unwrap()
}

/// A client and one of its tenants.
pub type Key = (u8, char);

/// The three fallback modes as one type, so that clients of one world can
/// differ.
#[derive(Clone, Copy, Debug)]
pub enum Mode {
    Pessimistic,
    Optimistic,
    Safe,
}

impl FallbackPolicy<u64> for Mode {
    fn limit(&self, expired: &Expired<u64>) -> Limit<u64> {
        match self {
            Self::Pessimistic => Pessimistic.limit(expired),
            Self::Optimistic => Optimistic.limit(expired),
            Self::Safe => SafeCapacity.limit(expired),
        }
    }
}

/// One grant, as the allocator made it.
#[derive(Clone, Copy, Debug)]
pub struct Granted {
    pub capacity: u64,
    pub safe_capacity: Option<u64>,
    /// `g`, in world time.
    pub at: u64,
}

pub struct Checks {
    capacity: u64,
    /// When the allocator started, on its own clock.
    started: u64,
    /// The last world time at which the resource was not settled for sure:
    /// a restart, or learning mode.
    unsettled: u64,
    /// The capacity and the expiry on the allocator's clock.
    books: BTreeMap<Key, (u64, u64)>,
    /// By the number that the harness gives to each answer.
    grants: BTreeMap<(u64, Key), Granted>,
    users: BTreeMap<Key, User>,
}

/// What a client uses for one tenant.
struct User {
    mode: Mode,
    drift: u64,
    wants: u64,
    safe_capacity: Option<u64>,
    held: Option<Held>,
    /// The limit that the client must have.
    rate: u64,
    /// The latest local time.
    last: u64,
    /// The largest excess of the admitted amount over the integral of the
    /// limit, over all the intervals that end now. In units × nanoseconds.
    excess: u128,
    /// The largest burst since `excess` was zero.
    burst: u128,
}

#[derive(Clone, Copy)]
struct Held {
    /// The last local time at which the client uses the lease.
    expiry: u64,
    /// The last world time at which it may do so, `g + L / (1 + ρ)`.
    bound: u64,
}

impl Checks {
    /// For a new allocator that starts now.
    pub fn new(capacity: u64, world: u64, local: u64) -> Self {
        Self {
            capacity,
            started: local,
            unsettled: world,
            books: BTreeMap::new(),
            grants: BTreeMap::new(),
            users: BTreeMap::new(),
        }
    }

    /// Another allocator takes over, with an empty state.
    pub fn restarted(&mut self, world: u64, local: u64) {
        self.started = local;
        self.unsettled = world;
        self.books.clear();
    }

    fn is_learning(&self, local: u64) -> bool {
        local <= self.started + LEASE
    }

    /// The allocator made a grant. Checks I1 (1) and I6; I1 (2) follows from
    /// I1 (1).
    pub fn granted(&mut self, answer: u64, key: Key, local: u64, has: Option<u64>, it: Granted) {
        self.books.retain(|_, (_, expiry)| local <= *expiry);
        self.books.remove(&key);
        if self.is_learning(local) {
            let has = has.unwrap_or(0);
            assert_eq!(it.capacity, has, "I6: {key:?} must get back what it has");
        } else {
            let others: u64 = self.books.values().map(|(capacity, _)| capacity).sum();
            let available = self.capacity.saturating_sub(others);
            assert!(
                it.capacity <= available,
                "I1: {key:?} got {}, but the others leave {available}",
                it.capacity
            );
        }
        self.books.insert(key, (it.capacity, local + LEASE));
        self.grants.insert((answer, key), it);
    }

    /// A release arrived at the allocator.
    pub fn released(&mut self, key: Key) {
        self.books.remove(&key);
    }

    /// What the allocator says is out. Checks I1 (3).
    pub fn books(&mut self, world: u64, local: u64, sum_has: u128, learning: bool) {
        let valid = self.books.values().filter(|(_, expiry)| local <= *expiry);
        let out: u128 = valid.map(|(capacity, _)| u128::from(*capacity)).sum();
        assert_eq!(sum_has, out, "I1: the books must hold the grants made");
        assert_eq!(learning, self.is_learning(local), "I6: learning mode");
        if learning {
            self.unsettled = world;
        }
        let settled = world - self.unsettled >= lease_times(2 * ONE, ONE - DRIFT);
        assert!(
            !settled || out <= u128::from(self.capacity),
            "I1: {out} is out of {}",
            self.capacity
        );
    }

    /// A client starts to use a tenant's share. `drift` is what it assumes of
    /// any clock: [`DRIFT`], unless a test configures it wrong.
    pub fn added(&mut self, key: Key, local: u64, mode: Mode, wants: u64, drift: u64) {
        let mut user = User {
            mode,
            drift,
            wants,
            safe_capacity: None,
            held: None,
            rate: 0,
            last: local,
            excess: 0,
            burst: 0,
        };
        user.fall_back();
        self.users.insert(key, user);
    }

    pub fn wants(&mut self, key: Key, local: u64, wants: u64) {
        let user = self.user(key, local);
        user.wants = wants;
        if user.held.is_none() {
            user.fall_back();
        }
    }

    pub fn removed(&mut self, key: Key) {
        self.users.remove(&key);
    }

    /// The client took a lease of `capacity` from an answer to the request
    /// that it produced at the local time `sent`. Checks the first part of
    /// I2.
    pub fn applied(&mut self, answer: u64, key: Key, sent: u64, local: u64, capacity: u64) {
        let Some(&granted) = self.grants.get(&(answer, key)) else {
            panic!("I2: {key:?} holds a lease that was never granted");
        };
        assert_eq!(
            capacity, granted.capacity,
            "I2: {key:?} holds another capacity than the one granted"
        );
        let user = self.user(key, local);
        user.safe_capacity = granted.safe_capacity;
        user.held = Some(Held {
            expiry: sent + lease_times(ONE - user.drift, ONE + user.drift),
            bound: granted.at + lease_times(ONE, ONE + DRIFT),
        });
        user.set_rate(capacity);
    }

    /// What the client says about itself. Checks I4.
    pub fn observed(&mut self, key: Key, local: u64, leased: bool, limit: Limit<u64>) {
        let user = self.user(key, local);
        assert_eq!(
            leased,
            user.held.is_some(),
            "I4: {key:?} must hold its lease until it expires, and no longer"
        );
        assert_eq!(limit, Limit::Rate(user.rate), "I4: the limit of {key:?}");
    }

    /// The client admitted `n` units; `leased` is whether it says that it
    /// holds a lease. Checks I2, I4 and I5.
    pub fn admitted(&mut self, key: Key, world: u64, local: u64, leased: bool, n: u64) {
        let user = self.user(key, local);
        if let Some(held) = user.held.filter(|_| leased) {
            assert!(
                world <= held.bound,
                "I2: {key:?} used a lease {} ns after its bound",
                world - held.bound
            );
        } else {
            assert!(!leased, "I4: {key:?} used a lease that has expired");
            assert!(user.rate > 0, "I4: {key:?} has no lease and no fallback");
        }
        user.excess += u128::from(n) * u128::from(SECOND);
        assert!(
            user.excess <= user.burst,
            "I5: {key:?} admitted more than its limit"
        );
    }

    /// The first world time after `now` at which a lease is past its bound.
    pub fn next_bound(&self, now: u64) -> Option<u64> {
        let held = self.users.values().filter_map(|user| user.held);
        held.map(|held| held.bound + 1).filter(|&at| at > now).min()
    }

    fn user(&mut self, key: Key, local: u64) -> &mut User {
        let user = self.users.get_mut(&key).expect("a user that was added");
        user.advance(local);
        user
    }
}

impl User {
    fn advance(&mut self, local: u64) {
        if let Some(held) = self.held.take_if(|held| held.expiry < local) {
            self.flow(held.expiry);
            self.fall_back();
        }
        self.flow(local);
    }

    /// Lets the limit run until `local`.
    fn flow(&mut self, local: u64) {
        let elapsed = u128::from(local.saturating_sub(self.last));
        self.last = self.last.max(local);
        self.excess = self.excess.saturating_sub(u128::from(self.rate) * elapsed);
        self.set_rate(self.rate);
    }

    fn set_rate(&mut self, rate: u64) {
        self.rate = rate;
        let burst = u128::from(rate) * u128::from(SECOND);
        // An interval that starts now has seen no other burst.
        self.burst = if self.excess == 0 {
            burst
        } else {
            self.burst.max(burst)
        };
    }

    /// The table of `docs/design/invariants.md`, I4.
    fn fall_back(&mut self) {
        self.set_rate(match self.mode {
            Mode::Pessimistic => 0,
            Mode::Optimistic => self.wants,
            Mode::Safe => self.safe_capacity.unwrap_or(0),
        });
    }
}
