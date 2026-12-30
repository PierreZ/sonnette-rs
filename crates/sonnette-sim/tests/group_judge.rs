//! The judge `fair` on histories of a resource group written by hand (I9).

use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::time::Duration;

use sonnette::NanosDuration;
use sonnette_sim::event::{ClientId, Event, Key, Mode, ResourceId, What};
use sonnette_sim::judge::{self, Measures};
use sonnette_sim::oracle::Rule;
use sonnette_sim::workload::{Plan, PlannedResource, TenantWeights};

/// In milliseconds.
const LEASE: u64 = 20_000;
const REFRESH: u64 = 5_000;
/// The third round after the resources are settled ends before it.
const JUDGED: u64 = 80_000;

/// The example of the paper (UCB/EECS-2011-18, §4.1), in millionths of a CPU
/// and of a GB, with a third resource that is not in the group.
const CAPACITIES: [u64; 3] = [9_000_000, 18_000_000, 100];
const WANTS: [[u64; 3]; 2] = [[9_000_000, 36_000_000, 80], [27_000_000, 9_000_000, 80]];
const SHARES: [[u64; 3]; 2] = [[3_000_000, 12_000_000, 50], [6_000_000, 2_000_000, 50]];

/// Two clients, each for the tenant of the same number.
#[derive(Clone)]
struct History {
    events: Vec<Event>,
    capacities: [u64; 3],
    wants: [[u64; 3]; 2],
    seq: u64,
}

fn key(client: ClientId, resource: ResourceId) -> Key {
    Key {
        client,
        tenant: client,
        resource,
    }
}

impl History {
    fn new() -> Self {
        let mut history = Self {
            events: Vec::new(),
            capacities: CAPACITIES,
            wants: WANTS,
            seq: 0,
        };
        history.at(0, What::AllocatorBooted { allocator: 0 });
        for (resource, capacity) in (0..).zip(CAPACITIES) {
            history.configure(0, resource, capacity);
        }
        for client in 0..2 {
            history.at(0, What::ClientBooted { client });
        }
        for (client, wants) in (0..).zip(WANTS) {
            for (resource, wants) in (0..).zip(wants) {
                history.demand(0, client, resource, wants);
            }
        }
        history
    }

    /// A run in which the clients have `shares` from the end of learning mode
    /// until all is judged.
    fn with(shares: [[u64; 3]; 2]) -> Self {
        let mut history = Self::new();
        history.refresh(0, JUDGED, shares);
        history
    }

    fn at(&mut self, ms: u64, what: What) {
        let at = ms * 1_000_000;
        self.events.push(Event { at, what });
    }

    fn configure(&mut self, ms: u64, resource: ResourceId, capacity: u64) {
        self.capacities[usize::try_from(resource).unwrap()] = capacity;
        let configured = What::ResourceConfigured {
            allocator: 0,
            resource,
            capacity,
            lease_length: LEASE * 1_000_000,
            refresh_interval: REFRESH * 1_000_000,
            learning_mode_duration: LEASE * 1_000_000,
        };
        self.at(ms, configured);
    }

    fn demand(&mut self, ms: u64, client: ClientId, resource: ResourceId, wants: u64) {
        let of_client = &mut self.wants[usize::try_from(client).unwrap()];
        of_client[usize::try_from(resource).unwrap()] = wants;
        let key = key(client, resource);
        let changed = What::DemandChanged {
            key,
            wants: Some(wants),
        };
        self.at(ms, changed);
        self.at(ms, What::DemandSeen { key, wants });
    }

    /// The clients refresh all that they use, every 5 s.
    fn refresh(&mut self, from: u64, until: u64, shares: [[u64; 3]; 2]) {
        for ms in (from..until).step_by(5_010) {
            for (client, shares) in (0..).zip(shares) {
                self.seq += 1;
                let (ms, seq) = (ms + 100 * client, self.seq);
                self.at(
                    ms,
                    What::RequestSent {
                        client,
                        seq,
                        allocator: 0,
                    },
                );
                let learning = ms <= LEASE;
                let gets = |share| if learning { 0 } else { share };
                let wants = self.wants[usize::try_from(client).unwrap()];
                for (resource, (share, wants)) in (0..).zip(shares.into_iter().zip(wants)) {
                    let granted = What::Granted {
                        allocator: 0,
                        key: key(client, resource),
                        seq,
                        wants,
                        has: None,
                        capacity: gets(share),
                        lease_length: LEASE * 1_000_000,
                        refresh_interval: REFRESH * 1_000_000,
                        safe_capacity: None,
                        learning,
                        books: 0,
                    };
                    self.at(ms + 1, granted);
                }
                for (resource, share) in (0..).zip(shares) {
                    let applied = What::ResponseApplied {
                        key: key(client, resource),
                        seq,
                        capacity: gets(share),
                        expires_in: 18_000_000_000,
                    };
                    self.at(ms + 2, applied);
                }
            }
        }
    }

    fn end(&self) -> u64 {
        self.events.last().unwrap().at / 1_000_000
    }

    fn plan(&self) -> Plan {
        let rules = [Rule::Drf, Rule::Drf, Rule::FairShare];
        let planned = rules.into_iter().zip(self.capacities);
        let planned = planned.map(|(rule, capacity)| PlannedResource {
            rule,
            capacity,
            lease_length: NanosDuration::from_millis(LEASE),
            refresh_interval: NanosDuration::from_millis(REFRESH),
        });
        Plan {
            resources: (0..).zip(planned).collect(),
            machines: BTreeMap::new(),
            weights: TenantWeights((0..2).map(|it| (it, NonZeroU64::MIN)).collect()),
            modes: (0..2).map(|client| (client, Mode::Safe)).collect(),
            demand: BTreeMap::new(),
            script: Vec::new(),
            faults: Duration::ZERO,
            ring: None,
            storage: None,
            planted: None,
            tree: None,
        }
    }

    fn judge(&self) -> Result<(), String> {
        let fair = judge::ALL.iter().find(|judge| judge.name == "fair");
        (fair.unwrap().check)(&self.events, &self.plan())
    }

    #[track_caller]
    fn is_accepted(&self) {
        assert_eq!(self.judge(), Ok(()));
        // The judge had its rounds.
        assert!(Measures::of(&self.events, &self.plan()).judged);
    }

    #[track_caller]
    fn is_refused(&self) {
        let error = self.judge().expect_err("the judge accepts the history");
        assert!(error.contains("after 3 rounds"), "{error}");
    }
}

#[test]
fn after_three_rounds_the_dominant_shares_are_fair() {
    let history = History::with(SHARES);
    history.is_accepted();
    let measures = Measures::of(&history.events, &history.plan());
    assert_eq!(measures.rounding, Some(1));
}

#[test]
fn a_wrong_share_of_one_resource_is_refused() {
    for client in 0..2 {
        for resource in 0..3 {
            for (num, den) in [(9, 10), (11, 10)] {
                let mut shares = SHARES;
                shares[client][resource] = shares[client][resource] * num / den;
                History::with(shares).is_refused();
            }
        }
    }
}

/// What `FairShare` gives on each resource alone.
#[test]
fn the_shares_of_independent_resources_are_refused() {
    let shares = [[4_500_000, 9_000_000, 50], [4_500_000, 9_000_000, 50]];
    History::with(shares).is_refused();
}

/// The part that both clients hold is the same on every resource, but it is
/// not DRF: the second one has a smaller dominant share.
#[test]
fn unequal_dominant_shares_are_refused() {
    let shares = [[4_500_000, 18_000_000, 50], [4_500_000, 1_500_000, 50]];
    History::with(shares).is_refused();
}

/// There are twice as many CPUs, so the shares change on both resources.
#[test]
fn a_change_on_one_resource_starts_the_rounds_of_the_group_again() {
    let mut history = History::with(SHARES);
    let from = history.end() + 4_800;
    history.configure(from, 0, 18_000_000);
    let mut early = history.clone();
    early.refresh(from, from + 9_000, SHARES);
    assert_eq!(early.judge(), Ok(()));
    let mut late = history.clone();
    late.refresh(from, from + 14_000, SHARES);
    late.is_refused();
    // Both have the same dominant share x: 18x / 4 + 18x is at most 18 CPUs,
    // and 18x + 18x / 3 at most 18 GB. So x is 3/4.
    let shares = [[3_375_000, 13_500_000, 50], [13_500_000, 4_500_000, 50]];
    history.refresh(from, from + 14_000, shares);
    history.is_accepted();
}

/// OQ-S30. The resource beside the group keeps its shares, and its rounds.
#[test]
fn a_member_without_capacity_leaves_nothing_of_the_others() {
    let mut history = History::with(SHARES);
    let from = history.end() + 4_800;
    history.configure(from, 1, 0);
    let mut unjudged = history.clone();
    // Not settled for two leases, and the other resource is still judged.
    unjudged.refresh(from, from + 20_000, SHARES);
    assert_eq!(unjudged.judge(), Ok(()));
    let mut wrong = SHARES;
    wrong[0][2] = 60;
    let mut beside = history.clone();
    beside.refresh(from, from + 1, wrong);
    assert!(beside.judge().is_err());

    let mut late = history.clone();
    late.refresh(from, from + 60_000, SHARES);
    late.is_refused();
    history.refresh(from, from + 60_000, [[0, 0, 50], [0, 0, 50]]);
    history.is_accepted();
}
