//! Each judge on histories written by hand: for each of its rules, one that it
//! accepts and one that it refuses.

use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::time::Duration;

use moonpool_sim::ClockModel;
use sonnette::{ClientConfig, NanosDuration, SafeCapacity};
use sonnette_sim::event::{Answer, Event, Key, Mode, What};
use sonnette_sim::judge::{self, Measures, Peak};
use sonnette_sim::oracle::Rule;
use sonnette_sim::workload::{Plan, PlannedResource, TenantWeights};

/// The lease length, and that of learning mode, in milliseconds.
const LEASE: u64 = 20_000;
/// From then on the resource is settled: three leases on the slowest clock.
const SETTLED: u64 = 63_160;

const MODES: [Mode; 3] = [Mode::Pessimistic, Mode::Optimistic, Mode::Safe];

/// Client `client` works for the tenant of the same number.
fn key(client: u64) -> Key {
    Key {
        client,
        tenant: client,
        resource: 0,
    }
}

/// A run written by hand. Its times are in milliseconds, and its clocks are
/// those of the world.
#[derive(Clone)]
struct History {
    rule: Rule,
    capacity: u64,
    refresh: u64,
    events: Vec<Event>,
    wants: BTreeMap<Key, u64>,
    books: BTreeMap<Key, u64>,
    held: BTreeMap<Key, u64>,
    booted: u64,
    seq: u64,
    faults: Duration,
}

impl History {
    /// An allocator with one resource, and three clients, one in each mode.
    fn new() -> Self {
        Self::with(Rule::FairShare, 5_000)
    }

    fn with(rule: Rule, refresh: u64) -> Self {
        let mut history = Self {
            rule,
            capacity: 100,
            refresh,
            events: Vec::new(),
            wants: BTreeMap::new(),
            books: BTreeMap::new(),
            held: BTreeMap::new(),
            booted: 0,
            seq: 0,
            faults: Duration::ZERO,
        };
        history.boot(0);
        for client in 0..3 {
            history.at(0, What::ClientBooted { client });
        }
        history
    }

    fn at(&mut self, ms: u64, what: What) -> &mut Self {
        let at = ms * 1_000_000;
        self.events.push(Event { at, what });
        self
    }

    fn boot(&mut self, ms: u64) {
        self.at(ms, What::AllocatorBooted { allocator: 0 });
        self.books.clear();
        self.booted = ms;
        self.configure(ms, self.capacity, LEASE);
    }

    fn configure(&mut self, ms: u64, capacity: u64, learning: u64) {
        self.capacity = capacity;
        let what = What::ResourceConfigured {
            allocator: 0,
            resource: 0,
            capacity,
            lease_length: LEASE * 1_000_000,
            refresh_interval: self.refresh * 1_000_000,
            learning_mode_duration: learning * 1_000_000,
        };
        self.at(ms, what);
    }

    fn demand(&mut self, ms: u64, client: u64, wants: u64) -> &mut Self {
        let key = key(client);
        self.wants.insert(key, wants);
        let changed = What::DemandChanged {
            key,
            wants: Some(wants),
        };
        self.at(ms, changed);
        self.at(ms, What::DemandSeen { key, wants })
    }

    fn send(&mut self, ms: u64, client: u64) -> &mut Self {
        self.seq += 1;
        let seq = self.seq;
        self.at(
            ms,
            What::RequestSent {
                client,
                seq,
                allocator: 0,
            },
        )
    }

    fn grant(&mut self, ms: u64, client: u64, capacity: u64) -> &mut Self {
        let learning = ms - self.booted <= LEASE;
        self.grant_in(ms, client, capacity, learning)
    }

    fn grant_in(&mut self, ms: u64, client: u64, capacity: u64, learning: bool) -> &mut Self {
        let key = key(client);
        self.books.insert(key, capacity);
        let granted = What::Granted {
            allocator: 0,
            key,
            seq: self.seq,
            wants: self.wants.get(&key).copied().unwrap_or(0),
            has: self.held.get(&key).copied(),
            capacity,
            lease_length: LEASE * 1_000_000,
            refresh_interval: self.refresh * 1_000_000,
            safe_capacity: Some(10),
            learning,
            books: self.books.values().copied().map(u128::from).sum(),
        };
        self.at(ms, granted)
    }

    fn apply(&mut self, ms: u64, client: u64, capacity: u64) -> &mut Self {
        let key = key(client);
        self.held.insert(key, capacity);
        let applied = What::ResponseApplied {
            key,
            seq: self.seq,
            capacity,
            expires_in: 18_000_000_000,
        };
        self.at(ms, applied)
    }

    /// A whole refresh, in two milliseconds.
    fn refresh(&mut self, ms: u64, client: u64, gets: u64) -> &mut Self {
        self.send(ms, client)
            .grant(ms + 1, client, gets)
            .apply(ms + 2, client, gets)
    }

    fn free(&mut self, ms: u64, client: u64, released: bool) -> &mut Self {
        let key = key(client);
        self.books.remove(&key);
        let books = self.books.values().copied().map(u128::from).sum();
        let freed = What::Freed {
            allocator: 0,
            key,
            released,
            books,
        };
        self.at(ms, freed)
    }

    fn admit(&mut self, ms: u64, client: u64, amount: u64, leased: bool) -> &mut Self {
        let key = key(client);
        let admitted = What::Admitted {
            key,
            amount,
            leased,
        };
        self.at(ms, admitted)
    }

    fn drop_lease(&mut self, ms: u64, client: u64) -> &mut Self {
        let key = key(client);
        self.held.remove(&key);
        self.at(ms, What::LeaseDropped { key })
    }

    /// Client `client` enters the fallback mode of its plan.
    fn fall_back(&mut self, ms: u64, client: u64, limit: u64) -> &mut Self {
        let mode = MODES[usize::try_from(client).unwrap()];
        let entered = What::FallbackEntered {
            key: key(client),
            mode,
            limit: Some(limit),
        };
        self.at(ms, entered)
    }

    fn plan(&self) -> Plan {
        let planned = PlannedResource {
            rule: self.rule,
            capacity: self.capacity,
            lease_length: NanosDuration::from_millis(LEASE),
            refresh_interval: NanosDuration::from_millis(self.refresh),
        };
        Plan {
            resources: BTreeMap::from([(0, planned)]),
            machines: BTreeMap::new(),
            weights: TenantWeights((0..3).map(|it| (it, NonZeroU64::MIN)).collect()),
            modes: (0..).zip(MODES).collect(),
            demand: self.wants.clone(),
            script: Vec::new(),
            faults: self.faults,
            ring: None,
            storage: None,
            planted: None,
            tree: None,
        }
    }

    fn ask(&self, name: &str) -> Result<(), String> {
        let judge = judge::ALL.iter().find(|judge| judge.name == name);
        (judge.expect("there is such a judge").check)(&self.events, &self.plan())
    }

    #[track_caller]
    fn accepted_by(&self, name: &str) {
        assert_eq!(self.ask(name), Ok(()));
    }

    /// Refused, with an error that has `why` in it and names the last event.
    #[track_caller]
    fn refused_by(&self, name: &str, why: &str) {
        let error = self.ask(name).expect_err("the judge accepts the history");
        assert!(error.contains(why), "{error}");
        let last = self.events.last().unwrap();
        assert!(error.contains(&format!("at {} ns", last.at)), "{error}");
        assert!(error.contains(&format!("{:?}", last.what)), "{error}");
    }
}

/// The judges allow the clocks what the clients expect of them.
#[test]
fn the_drift_of_the_simulation_is_the_default_of_a_client() {
    let default = ClientConfig::<SafeCapacity>::default();
    let same = default
        .clone()
        .with_max_clock_drift(ClockModel::MAX_RATE_ERROR_PPM);
    assert_eq!(format!("{default:?}"), format!("{same:?}"));
}

// books

#[test]
fn a_grant_is_at_most_what_the_others_leave() {
    let mut history = History::new();
    history.grant(30_000, 0, 60);
    history.clone().grant(30_001, 1, 40).accepted_by("books");
    history
        .grant(30_001, 1, 41)
        .refused_by("books", "above the 40 available");
}

#[test]
fn nothing_is_granted_while_the_others_hold_too_much() {
    let mut history = History::new();
    // Learning mode gives back more than the capacity.
    history.grant(1_000, 0, 120).accepted_by("books");
    history.clone().grant(21_000, 1, 0).accepted_by("books");
    history
        .grant(21_000, 1, 1)
        .refused_by("books", "above the 0 available");
}

#[test]
fn only_a_lease_that_is_gone_leaves_room() {
    let mut history = History::new();
    history.grant(30_000, 0, 60);
    let mut freed = history.clone();
    freed.free(49_000, 0, false).grant(50_000, 1, 100);
    freed.accepted_by("books");
    history
        .grant(50_000, 1, 100)
        .refused_by("books", "above the 40 available");

    // A new allocator knows no lease.
    let mut history = History::new();
    history.grant(30_000, 0, 60).boot(31_000);
    history.grant(52_000, 1, 100).accepted_by("books");
}

#[test]
fn the_books_are_the_sum_of_the_leases() {
    let mut history = History::new();
    history.grant(30_000, 0, 60).accepted_by("books");
    history.books.clear();
    history
        .grant(30_001, 1, 40)
        .refused_by("books", "the leases add up to 100");
}

#[test]
fn a_settled_resource_is_not_over_its_capacity() {
    let mut history = History::new();
    history.grant(90_000, 0, 50).grant(90_000, 1, 50);
    history.configure(100_000, 30, LEASE);
    // Two leases on the slowest clock after the capacity went down.
    history.clone().grant(142_100, 0, 0).accepted_by("books");
    history
        .grant(142_110, 0, 0)
        .refused_by("books", "settled resource are above 30");
}

#[test]
fn static_does_not_share_the_capacity() {
    let mut history = History::with(Rule::Static, 5_000);
    history.grant(90_000, 0, 100).grant(90_000, 1, 100);
    history.accepted_by("books");
}

// lease

#[test]
fn a_lease_in_use_was_granted() {
    let mut history = History::new();
    history.send(30_000, 0).grant(30_001, 0, 60);
    // The same request again, with another answer: either can arrive.
    history.grant(30_002, 0, 50);
    history.clone().apply(30_003, 0, 60).accepted_by("lease");
    history.clone().apply(30_003, 0, 50).accepted_by("lease");
    let why = "nobody granted this lease";
    history
        .clone()
        .apply(30_003, 0, 61)
        .refused_by("lease", why);
    history
        .clone()
        .apply(30_003, 1, 60)
        .refused_by("lease", why);
    history.seq += 1;
    history.apply(30_003, 0, 60).refused_by("lease", why);
}

#[test]
fn no_work_on_a_lease_that_can_be_free() {
    let mut history = History::new();
    history.refresh(30_000, 0, 60);
    // Granted at 30.001 s. 20 s on a clock that is 5 % fast are 19.047 s.
    history
        .clone()
        .admit(49_048, 0, 1, true)
        .accepted_by("lease");
    history
        .admit(49_049, 0, 1, true)
        .refused_by("lease", "granted at 30001000000 ns, now free");
}

/// A client that has the slowest clock must stop before an allocator that has
/// the fastest one, so 18 s are 18.947 s here, and 20 s are 19.047 s.
#[test]
fn a_lease_ends_before_it_can_be_free() {
    let mut history = History::new();
    history.send(30_000, 0).grant(30_001, 0, 60);
    history.clone().apply(30_101, 0, 60).accepted_by("lease");
    let why = "granted at 30001000000 ns ends too late";
    history
        .clone()
        .apply(30_102, 0, 60)
        .refused_by("lease", why);
    // The same request again: the client counts from the request, so the
    // second grant does not make the lease longer.
    history.grant(35_000, 0, 60).apply(35_001, 0, 60);
    history.refused_by("lease", why);
}

#[test]
fn no_work_on_a_lease_that_the_allocator_freed() {
    let mut history = History::new();
    history.refresh(30_000, 0, 60).free(40_000, 0, false);
    let mut again = history.clone();
    again.refresh(40_000, 0, 60).admit(41_000, 0, 1, true);
    again.accepted_by("lease");
    history
        .admit(41_000, 0, 1, true)
        .refused_by("lease", "the allocator has freed");
}

#[test]
fn no_work_on_a_lease_that_the_client_does_not_hold() {
    let why = "the client does not hold";
    let mut history = History::new();
    history
        .clone()
        .admit(1, 0, 1, true)
        .refused_by("lease", why);
    history.refresh(30_000, 0, 60);
    history
        .clone()
        .admit(31_000, 0, 1, true)
        .accepted_by("lease");
    for end in [
        What::LeaseDropped { key: key(0) },
        What::ReleaseSent { key: key(0) },
        What::LeftSilently { key: key(0) },
        What::ClientBooted { client: 0 },
    ] {
        let mut history = history.clone();
        history.at(30_500, end).admit(31_000, 0, 1, true);
        history.refused_by("lease", why);
    }
    // What another client does changes nothing.
    history.at(30_500, What::ClientBooted { client: 1 });
    history.admit(31_000, 0, 1, true).accepted_by("lease");
}

// expiry

/// Each client wants 80, had a lease, and lost it at 50 s.
fn expired() -> History {
    let mut history = History::new();
    for client in 0..3 {
        history.demand(0, client, 80).refresh(30_000, client, 30);
        history.drop_lease(50_000, client);
    }
    history
}

#[test]
fn each_mode_has_its_limit() {
    // Pessimistic, optimistic and safe: the grants name 10.
    for (client, limit) in [(0, 0), (1, 80), (2, 10)] {
        let history = expired();
        let mut good = history.clone();
        good.fall_back(50_000, client, limit).accepted_by("expiry");
        for wrong in [0, 10, 30, 80].iter().filter(|it| **it != limit) {
            let mut history = history.clone();
            history.fall_back(50_000, client, *wrong);
            history.refused_by("expiry", "not the limit of this fallback mode");
        }
    }
    let mut history = expired();
    let entered = What::FallbackEntered {
        key: key(0),
        mode: Mode::Pessimistic,
        limit: None,
    };
    history.at(50_000, entered);
    history.refused_by("expiry", "not the limit of this fallback mode");
}

#[test]
fn the_mode_is_the_configured_one() {
    let mut history = expired();
    let entered = What::FallbackEntered {
        key: key(0),
        mode: Mode::Safe,
        limit: Some(10),
    };
    history.at(50_000, entered);
    history.refused_by("expiry", "not the configured fallback mode");
}

#[test]
fn before_the_first_response_there_is_no_safe_capacity() {
    let mut history = History::new();
    history.demand(0, 2, 80);
    history.clone().fall_back(0, 2, 0).accepted_by("expiry");
    history
        .fall_back(0, 2, 10)
        .refused_by("expiry", "not the limit of this fallback mode");
}

#[test]
fn the_fallback_admits_its_limit_and_one_burst() {
    // A burst of one second, then what arrives in each half of a second on a
    // clock that is 5 % fast.
    for (client, limit, part) in [(0, 0, 0), (1, 80, 42), (2, 10, 5)] {
        let mut history = expired();
        history.fall_back(50_000, client, limit);
        history.admit(50_000, client, limit, false);
        let mut good = history.clone();
        good.admit(50_500, client, part, false);
        good.admit(51_000, client, part, false);
        good.accepted_by("expiry");
        history
            .admit(50_500, client, part + 1, false)
            .refused_by("expiry", &format!("fallback limit of {limit}"));
    }
}

#[test]
fn the_optimistic_limit_follows_the_demand() {
    let mut history = expired();
    history.fall_back(50_000, 1, 80).admit(50_000, 1, 80, false);
    let mut more = history.clone();
    more.demand(50_000, 1, 200).admit(51_000, 1, 200, false);
    more.accepted_by("expiry");
    history
        .admit(51_000, 1, 200, false)
        .refused_by("expiry", "fallback limit of 80");
}

#[test]
fn a_lease_ends_on_the_clock_of_the_client() {
    let mut history = History::new();
    history.refresh(30_000, 0, 60);
    // Applied at 30.002 s: 18 s on a clock that is 5 % slow are 18.947 s.
    history
        .clone()
        .admit(48_949, 0, 1, true)
        .accepted_by("expiry");
    history
        .admit(48_950, 0, 1, true)
        .refused_by("expiry", "a lease that has expired");
}

#[test]
fn a_new_lease_ends_the_fallback() {
    let mut history = expired();
    history.fall_back(50_000, 0, 0);
    let mut leased = history.clone();
    leased.refresh(51_000, 0, 60).admit(52_000, 0, 60, true);
    leased.accepted_by("expiry");
    history
        .admit(52_000, 0, 1, false)
        .refused_by("expiry", "fallback limit of 0");
}

#[test]
fn work_needs_a_lease_or_a_fallback() {
    let mut history = expired();
    history
        .admit(50_000, 1, 1, false)
        .refused_by("expiry", "neither a lease nor a fallback");
}

// limit

#[test]
fn a_new_client_has_no_burst() {
    let mut history = History::new();
    history.refresh(30_000, 0, 100);
    // 1 s at 100 per second, on a clock that is 5 % fast.
    history
        .clone()
        .admit(30_102, 0, 10, true)
        .accepted_by("limit");
    history
        .admit(30_102, 0, 11, true)
        .refused_by("limit", "above the limit of 100");
}

#[test]
fn a_client_saves_one_burst_and_no_more() {
    let mut history = History::new();
    history.refresh(30_000, 0, 100).admit(40_000, 0, 100, true);
    let mut good = history.clone();
    good.admit(41_000, 0, 100, true).admit(41_000, 0, 0, true);
    good.accepted_by("limit");
    history
        .clone()
        .admit(40_000, 0, 1, true)
        .refused_by("limit", "above the limit of 100");
    history
        .admit(50_000, 0, 101, true)
        .refused_by("limit", "above the limit of 100");
}

#[test]
fn a_lower_limit_has_a_smaller_burst() {
    let mut history = History::new();
    history.refresh(30_000, 0, 100).refresh(35_000, 0, 10);
    history
        .clone()
        .admit(35_002, 0, 10, true)
        .accepted_by("limit");
    history
        .admit(35_002, 0, 11, true)
        .refused_by("limit", "above the limit of 10");
}

#[test]
fn a_higher_limit_gives_no_burst_at_once() {
    let mut history = History::new();
    history.refresh(30_000, 0, 10).refresh(35_000, 0, 100);
    history
        .clone()
        .admit(35_002, 0, 10, true)
        .accepted_by("limit");
    history
        .admit(35_002, 0, 11, true)
        .refused_by("limit", "above the limit of 100");
}

#[test]
fn the_fallback_counts_from_the_expiry() {
    // The client can have worked under the fallback for some time when it says
    // so: the lease ended at 48.002 s on its clock, or 47.145 s at the soonest.
    let mut history = History::new();
    history.demand(0, 1, 80).refresh(30_000, 1, 10);
    history.admit(47_000, 1, 10, true);
    let mut late = history.clone();
    late.drop_lease(50_000, 1).fall_back(50_000, 1, 80);
    late.clone()
        .admit(50_000, 1, 80, false)
        .accepted_by("limit");
    late.admit(50_000, 1, 81, false)
        .refused_by("limit", "above the limit of 80");
    // At once, there is only what arrived under the lease.
    history.drop_lease(47_100, 1).fall_back(47_100, 1, 80);
    history
        .clone()
        .admit(47_100, 1, 1, false)
        .accepted_by("limit");
    history
        .admit(47_100, 1, 2, false)
        .refused_by("limit", "above the limit of 80");
}

#[test]
fn the_limit_follows_the_demand_in_the_optimistic_mode_only() {
    let mut history = History::new();
    history.demand(0, 1, 10).fall_back(0, 1, 10);
    history.demand(5_000, 1, 80).admit(6_000, 1, 80, false);
    history.accepted_by("limit");

    let mut history = History::new();
    history.demand(0, 2, 10).fall_back(0, 2, 10);
    history
        .demand(5_000, 2, 80)
        .admit(6_000, 2, 11, false)
        .refused_by("limit", "above the limit of 10");
}

#[test]
fn a_client_that_restarts_starts_again() {
    let mut history = History::new();
    history.refresh(30_000, 0, 100);
    history.at(35_000, What::ClientBooted { client: 0 });
    history
        .clone()
        .admit(35_000, 0, 1, false)
        .refused_by("limit", "before there is a limit");
    history.refresh(35_000, 0, 100);
    history
        .admit(35_002, 0, 1, true)
        .refused_by("limit", "above the limit of 100");
}

// learning

#[test]
fn learning_mode_gives_back_what_a_client_has() {
    let mut history = History::new();
    history.held.insert(key(0), 120);
    history.clone().grant(1_000, 0, 120).accepted_by("learning");
    for wrong in [0, 119, 121] {
        let mut history = history.clone();
        history.grant(1_000, 0, wrong);
        history.refused_by("learning", "learning mode gives 120");
    }
}

#[test]
fn learning_mode_gives_nothing_to_a_new_client() {
    let history = History::new();
    history.clone().grant(1_000, 0, 0).accepted_by("learning");
    history
        .clone()
        .grant(1_000, 0, 1)
        .refused_by("learning", "learning mode gives 0");
}

#[test]
fn learning_mode_lasts_as_long_as_configured() {
    // 20 s are 19.047 s on the fastest clock, and 21.052 s on the slowest.
    let boot = 100_000;
    let mut history = History::new();
    history.boot(boot);
    let grant = |after, learning| {
        let mut history = history.clone();
        history.grant_in(boot + after, 0, 0, learning);
        history
    };
    grant(21_052, true).accepted_by("learning");
    grant(21_053, true).refused_by("learning", "lasts too long");
    grant(19_048, false).accepted_by("learning");
    grant(19_047, false).refused_by("learning", "ended too early");
}

#[test]
fn a_new_configuration_does_not_move_the_end_of_learning_mode() {
    let mut history = History::new();
    history.configure(10_000, 100, 0);
    history
        .clone()
        .grant_in(19_000, 0, 0, true)
        .accepted_by("learning");
    history
        .grant_in(19_000, 0, 0, false)
        .refused_by("learning", "ended too early");
}

#[test]
fn learning_mode_can_be_off() {
    let mut history = History::new();
    history.at(0, What::AllocatorBooted { allocator: 0 });
    history.configure(0, 100, 0);
    history
        .clone()
        .grant_in(0, 0, 50, false)
        .accepted_by("learning");
    history
        .grant_in(0, 0, 0, true)
        .refused_by("learning", "lasts too long");
}

// fair

/// Two clients want 60 each and ask every 5 s from 0 to `until`. After
/// learning mode they get `gets`.
fn shared(until: u64, gets: [u64; 2]) -> History {
    let mut history = History::new();
    history.demand(0, 0, 60).demand(0, 1, 60);
    refreshes(&mut history, 0, until, gets);
    history
}

fn refreshes(history: &mut History, from: u64, until: u64, gets: [u64; 2]) {
    for ms in (from..until).step_by(5_002) {
        for (client, gets) in (0..).zip(gets) {
            let gets = if ms - history.booted > LEASE { gets } else { 0 };
            let at = ms + 100 * client;
            history.refresh(at, client, gets);
        }
    }
}

/// The third round after `SETTLED` ends before it, and no fourth one.
const JUDGED: u64 = SETTLED + 17_000;

#[test]
fn a_whole_run_is_accepted_by_every_judge() {
    let history = shared(JUDGED + 10_000, [50, 50]);
    for judge in judge::ALL {
        history.accepted_by(judge.name);
    }
    let measures = Measures::of(&history.events, &history.plan());
    let peak = Peak {
        held: 100,
        capacity: 100,
    };
    assert_eq!(measures.peak, Some(peak));
    // The fifth refresh of the second client is applied.
    assert_eq!(measures.to_fair, Some((4 * 5_002 + 102) * 1_000_000));
    assert!(measures.judged);
}

#[test]
fn after_three_rounds_each_client_holds_its_share() {
    // Less than two units below 50 is the rounding of two levels.
    shared(JUDGED, [49, 50]).accepted_by("fair");
    // Too early to judge.
    let early = shared(SETTLED + 9_000, [48, 52]);
    early.accepted_by("fair");
    assert!(!Measures::of(&early.events, &early.plan()).judged);
    for gets in [[48, 52], [54, 46], [0, 100], [60, 40]] {
        let error = shared(JUDGED, gets).ask("fair").unwrap_err();
        assert!(error.contains("after 3 rounds"), "{error}");
    }
}

#[test]
fn after_three_rounds_the_capacity_is_used() {
    let error = shared(JUDGED, [49, 49]).ask("fair").unwrap_err();
    assert!(
        error.contains("98 is held of resource 0, not 99 to 100"),
        "{error}"
    );
}

#[test]
fn the_shares_stay() {
    let mut history = shared(JUDGED, [50, 50]);
    let last = history.events.last().unwrap().at / 1_000_000;
    history
        .drop_lease(last, 1)
        .refused_by("fair", "holds 0, and its share");
}

/// Client 0 asks for a second resource every 5 s, and so for all it uses.
/// Client 1 asks every 16 s. The demand of client 1 grows from 20 to 39 while
/// client 0 wants all.
#[test]
fn a_round_needs_every_client() {
    let mut history = History::with(Rule::FairShare, 16_000);
    history.demand(0, 0, 100).demand(0, 1, 20);
    let quick = Key {
        resource: 1,
        ..key(0)
    };
    let configured = What::ResourceConfigured {
        allocator: 0,
        resource: 1,
        capacity: 100,
        lease_length: LEASE * 1_000_000,
        refresh_interval: 5_000_000_000,
        learning_mode_duration: LEASE * 1_000_000,
    };
    history.at(0, configured);
    for ms in (0..180_000).step_by(1_000) {
        if ms == 113_000 {
            history.demand(ms, 1, 39);
        }
        if ms % 5_000 == 0 {
            // It learns of the new demand when client 1 has asked again.
            let gets = match ms {
                ..=20_000 => 0,
                20_001..=128_500 => 80,
                _ => 61,
            };
            history.refresh(ms, 0, gets);
            let seq = history.seq;
            let granted = What::Granted {
                allocator: 0,
                key: quick,
                seq,
                wants: 0,
                has: None,
                capacity: 0,
                lease_length: LEASE * 1_000_000,
                refresh_interval: 5_000_000_000,
                safe_capacity: None,
                learning: ms <= 20_000,
                books: 0,
            };
            let applied = What::ResponseApplied {
                key: quick,
                seq,
                capacity: 0,
                expires_in: 18_000_000_000,
            };
            history.at(ms + 2, granted).at(ms + 2, applied);
        }
        if ms % 16_000 == 0 {
            let gets = match ms {
                ..=20_000 => 0,
                20_001..=128_500 => 20,
                _ => 39,
            };
            history.refresh(ms + 3, 1, gets);
        }
    }
    let mut plan = history.plan();
    plan.resources.insert(1, plan.resources[&0]);
    let check = judge::ALL.iter().find(|judge| judge.name == "fair");
    let check = check.unwrap();
    assert_eq!(
        (check.name, (check.check)(&history.events, &plan)),
        ("fair", Ok(()))
    );
    let measures = Measures::of(&history.events, &plan);
    assert!(measures.judged);
}

#[test]
fn the_rounds_count_from_the_last_change() {
    let mut history = shared(JUDGED, [50, 50]);
    let from = history.events.last().unwrap().at / 1_000_000 + 4_900;
    history.demand(from, 0, 40);
    // Not known to be wrong for two rounds.
    let mut early = history.clone();
    refreshes(&mut early, from, from + 9_000, [50, 50]);
    early.accepted_by("fair");
    let mut late = history.clone();
    refreshes(&mut late, from, from + 14_000, [50, 50]);
    let error = late.ask("fair").unwrap_err();
    assert!(error.contains("after 3 rounds"), "{error}");
    refreshes(&mut history, from, from + 14_000, [40, 60]);
    history.accepted_by("fair");
}

/// The release of client 1 is late: it frees the lease that the client has got
/// since it came back.
#[test]
fn the_rounds_wait_for_a_late_release() {
    let run = |is_late, rounds: u64| {
        let mut history = shared(JUDGED, [50, 50]);
        let from = history.events.last().unwrap().at / 1_000_000 + 4_800;
        let key = key(1);
        history.at(from, What::DemandChanged { key, wants: None });
        history.at(from, What::ReleaseSent { key });
        history.demand(from, 1, 60);
        refreshes(&mut history, from, from + 1, [50, 50]);
        if is_late {
            history.free(from + 110, 1, true);
        }
        let from = from + 5_002;
        refreshes(&mut history, from, from + (rounds - 1) * 5_002, [60, 40]);
        history
    };
    run(true, 3).accepted_by("fair");
    for (is_late, rounds) in [(false, 3), (true, 4)] {
        let error = run(is_late, rounds).ask("fair").unwrap_err();
        assert!(error.contains("after 3 rounds"), "{error}");
    }
}

/// A machine takes no lease away, so a client that it refuses holds its share.
#[test]
fn a_client_that_its_machine_refuses_holds_its_share() {
    let mut history = shared(JUDGED, [50, 50]);
    let from = history.events.last().unwrap().at / 1_000_000 + 4_800;
    let refused = What::Answered {
        client: 0,
        tenant: 0,
        cost: 1,
        answer: Answer::MachineBusy,
    };
    history.at(from, refused);
    let mut less = history.clone();
    refreshes(&mut history, from, from + 14_000, [50, 50]);
    history.accepted_by("fair");
    refreshes(&mut less, from, from + 14_000, [0, 100]);
    less.ask("fair").unwrap_err();
}

#[test]
fn the_shares_follow_the_weights() {
    let mut history = shared(JUDGED, [50, 50]);
    let from = history.events.last().unwrap().at / 1_000_000 + 4_800;
    let (tenant, weight) = (0, 9);
    history.at(from, What::WeightChanged { tenant, weight });
    let mut same = history.clone();
    refreshes(&mut same, from, from + 14_000, [50, 50]);
    let error = same.ask("fair").unwrap_err();
    assert!(error.contains("after 3 rounds"), "{error}");
    refreshes(&mut history, from, from + 14_000, [60, 40]);
    history.accepted_by("fair");
}

/// Client 2 held 20, and leaves, with a release or without one.
#[test]
fn the_rounds_wait_for_the_lease_of_a_client_that_left() {
    let left = 90_000;
    let run = |freed: Option<u64>, silently: bool| {
        let mut history = History::new();
        for (client, wants) in [(0, 60), (1, 60), (2, 20)] {
            history.demand(0, client, wants);
        }
        history.seq = 1_000;
        let gets = |ms| if ms > LEASE { [40, 40, 20] } else { [0; 3] };
        for ms in (0..left).step_by(5_002) {
            for (client, gets) in (0..).zip(gets(ms)) {
                history.refresh(ms + 40 * client, client, gets);
            }
        }
        let key = key(2);
        history.at(left, What::DemandChanged { key, wants: None });
        history.at(
            left,
            if silently {
                What::LeftSilently { key }
            } else {
                What::ReleaseSent { key }
            },
        );
        for ms in (left..left + 25_000).step_by(5_002) {
            if freed.is_some_and(|freed| ms > freed && history.books.contains_key(&key)) {
                history.free(ms, 2, !silently);
            }
            history.refresh(ms + 36, 0, 40).refresh(ms + 136, 1, 40);
        }
        history
    };
    for silently in [false, true] {
        run(None, silently).accepted_by("fair");
        let error = run(Some(left), silently).ask("fair").unwrap_err();
        assert!(error.contains("after 3 rounds"), "{error}");
    }
}

/// A client with a refresh interval of 16 s that wants `before`, and that asked
/// at 30 s.
fn asked(before: u64) -> History {
    let mut history = History::with(Rule::FairShare, 16_000);
    history.demand(30_000, 0, before).refresh(30_000, 0, before);
    history
}

#[test]
fn a_client_asks_after_the_refresh_interval() {
    // 16 s on a clock that is 5 % slow are 16.843 s.
    asked(10).refresh(46_900, 0, 10).accepted_by("fair");
    asked(10)
        .send(47_000, 0)
        .refused_by("fair", "client 0 had to ask again");
}

#[test]
fn a_client_asks_early_when_its_demand_changes_a_lot() {
    for (after, is_large) in [(5, true), (6, false), (19, false), (20, true), (0, true)] {
        let mut history = asked(10);
        history.demand(37_000, 0, after);
        history.clone().send(37_050, 0).accepted_by("fair");
        history.send(37_200, 0);
        if is_large {
            history.refused_by("fair", "client 0 had to ask again");
        } else {
            history.accepted_by("fair");
        }
    }
}

#[test]
fn an_early_request_leaves_five_seconds_after_the_last_one() {
    let mut history = asked(10);
    history.demand(31_000, 0, 50);
    history.clone().send(35_300, 0).accepted_by("fair");
    history
        .send(35_500, 0)
        .refused_by("fair", "client 0 had to ask again");
}

#[test]
fn a_client_asks_at_once_for_something_new() {
    let mut history = asked(10);
    let new = What::DemandSeen {
        key: Key {
            tenant: 1,
            ..key(0)
        },
        wants: 5,
    };
    history.at(31_000, new);
    history.clone().send(31_000, 0).accepted_by("fair");
    history
        .send(31_200, 0)
        .refused_by("fair", "client 0 had to ask again");
}

#[test]
fn a_client_that_uses_nothing_does_not_ask() {
    let mut history = asked(10);
    history.at(31_000, What::ReleaseSent { key: key(0) });
    history.demand(90_000, 0, 10).demand(90_000, 0, 10);
    history.clone().send(90_000, 0).accepted_by("fair");
    history
        .send(90_200, 0)
        .refused_by("fair", "client 0 had to ask again");
}

/// The allocator does not know the second resource, so the client has no lease of it.
#[test]
fn a_client_asks_soon_for_what_has_no_lease() {
    let mut history = asked(10);
    let unknown = What::DemandSeen {
        key: Key {
            resource: 99,
            ..key(0)
        },
        wants: 5,
    };
    history.at(31_000, unknown).refresh(31_000, 0, 10);
    // 5 s after the answer, and not the 16 s of the lease that it has.
    history.clone().send(36_300, 0).accepted_by("fair");
    history
        .send(36_500, 0)
        .refused_by("fair", "client 0 had to ask again");
}

#[test]
fn a_lease_that_ends_does_not_bring_the_next_request_forward() {
    let mut history = asked(10);
    history.drop_lease(35_000, 0);
    history.clone().send(46_900, 0).accepted_by("fair");
    history
        .send(47_000, 0)
        .refused_by("fair", "client 0 had to ask again");
}

#[test]
fn a_client_with_no_answer_asks_again() {
    let mut history = asked(10);
    history.send(46_002, 0);
    // The request timeout, and the longest wait after a failure.
    history.clone().send(111_000, 0).accepted_by("fair");
    history
        .send(115_000, 0)
        .refused_by("fair", "client 0 had to ask again");
}

/// Wrong shares and clients that ask late are no error before the end of the
/// faults, and three whole rounds come after it.
#[test]
fn the_shares_count_from_the_end_of_the_faults() {
    let run = |rounds: u64| {
        let mut history = shared(JUDGED + 10_000, [60, 40]);
        history.faults = Duration::from_secs(1);
        let ended = history.events.last().unwrap().at / 1_000_000 + 70_000;
        history.at(ended, What::FaultsEnded);
        refreshes(&mut history, ended, ended + rounds * 5_002, [60, 40]);
        history
    };
    let early = run(2);
    early.accepted_by("fair");
    let measures = Measures::of(&early.events, &early.plan());
    assert_eq!((measures.judged, measures.to_fair), (false, None));
    let error = run(3).ask("fair").unwrap_err();
    assert!(error.contains("after 3 rounds"), "{error}");
}

/// A client that was frozen until the end of the faults has one second.
#[test]
fn a_frozen_client_asks_soon_after_the_faults() {
    let mut history = asked(10);
    history.faults = Duration::from_secs(1);
    history.at(80_000, What::FaultsEnded);
    history.clone().send(80_900, 0).accepted_by("fair");
    history
        .send(81_100, 0)
        .refused_by("fair", "client 0 had to ask again");
}

#[test]
fn a_client_that_is_down_does_not_ask() {
    let mut history = asked(10);
    history.at(31_000, What::ClientStopped { client: 0 });
    history.at(90_000, What::ClientBooted { client: 0 });
    history.demand(90_000, 0, 10);
    history.clone().send(90_050, 0).accepted_by("fair");
    history
        .send(90_200, 0)
        .refused_by("fair", "client 0 had to ask again");
}

/// The part held by what client 0 has, once client 1 holds 60 too.
#[test]
fn only_a_lease_that_can_be_used_is_held() {
    let peak = |after: u64, is_down: bool| {
        let mut history = History::new();
        history.faults = Duration::from_secs(60);
        history.refresh(30_000, 0, 60);
        if is_down {
            history.at(30_500, What::ClientStopped { client: 0 });
        }
        history.refresh(30_002 + after, 1, 60);
        let measures = Measures::of(&history.events, &history.plan());
        measures.peak.unwrap().held
    };
    assert_eq!(peak(1_000, false), 120);
    assert_eq!(peak(1_000, true), 60);
    // It is frozen, and drops the lease of 18 s when it wakes up.
    assert_eq!(peak(18_900, false), 120);
    assert_eq!(peak(19_000, false), 60);
}

#[test]
fn a_lower_capacity_counts_once_the_old_leases_are_gone() {
    let mut history = shared(JUDGED, [50, 50]);
    let peak = |history: &History| {
        let peak = Measures::of(&history.events, &history.plan()).peak.unwrap();
        (peak.held, peak.capacity)
    };
    let from = history.events.last().unwrap().at / 1_000_000 + 4_800;
    history.configure(from, 50, LEASE);
    refreshes(&mut history, from, from + 40_000, [50, 50]);
    assert_eq!(peak(&history), (100, 100));
    // Two leases on the slowest clock later.
    refreshes(&mut history, from + 40_016, from + 46_000, [50, 50]);
    assert_eq!(peak(&history), (100, 50));
}

#[test]
fn what_a_client_invents_is_not_in_the_largest_part_held() {
    let run = |is_forged| {
        let mut history = History::new();
        history.demand(0, 0, 60);
        if is_forged {
            let has = Some(500);
            history.at(0, What::ClaimForged { key: key(0), has });
        }
        history.refresh(0, 0, 500);
        Measures::of(&history.events, &history.plan()).peak
    };
    let peak = Peak {
        held: 500,
        capacity: 100,
    };
    assert_eq!((run(false), run(true)), (Some(peak), None));
}

/// The lie is told to an allocator that knows better, and arrives again at the
/// next one, which believes it.
#[test]
fn a_lie_counts_where_it_is_believed() {
    let mut history = shared(JUDGED, [50, 50]);
    let from = history.events.last().unwrap().at / 1_000_000 + 4_800;
    let has = Some(500);
    history.at(from, What::ClaimForged { key: key(0), has });
    history.refresh(from, 0, 50);
    history.boot(from + 100);
    history.grant(from + 101, 0, 500).apply(from + 102, 0, 500);
    let peak = Measures::of(&history.events, &history.plan()).peak;
    let honest = Peak {
        held: 100,
        capacity: 100,
    };
    assert_eq!(peak, Some(honest));
}

#[test]
fn the_measures_of_two_runs_give_the_worst() {
    let measures = |held, to_fair, judged| Measures {
        peak: Some(Peak { held, capacity: 80 }),
        to_fair,
        in_rounds: to_fair,
        rounding: to_fair,
        judged,
        ..Measures::default()
    };
    let (one, two) = (measures(90, None, true), measures(80, Some(7), false));
    let worst = measures(90, Some(7), false);
    assert_eq!(one.or_worse(two), worst);
    assert_eq!(two.or_worse(one), worst);
    assert_eq!(worst.peak.unwrap().permille(), 1_125);
}
