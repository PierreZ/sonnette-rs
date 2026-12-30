//! The judges on a tree, on histories written by hand: for each rule, one that
//! is accepted and one that is refused. The moves of a tree, and its oracle.

use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::time::Duration;

use sonnette::NanosDuration;
use sonnette_sim::event::{Event, Key, Mode, What};
use sonnette_sim::judge::{self, Measures, Peak};
use sonnette_sim::moves::{self, reached};
use sonnette_sim::oracle::{Rule, tree_group_ideals, tree_ideals};
use sonnette_sim::tree::{TreePlan, as_client};
use sonnette_sim::workload::{Plan, PlannedResource, TenantWeights};

const SECOND: u64 = 1_000_000_000;
const LEASE: u64 = 60;
/// A client counts its lease shorter than its allocator does.
const USED: u64 = 54;
const REFRESH: u64 = 20;
const END: u64 = 400;
/// The node asks at 2, 12, 22 and so on, and machine 0 and 1 at 0 and 1, 5 and
/// 6, and so on.
const CUT: u64 = 252;

/// Machine `client`, or the node, for the only tenant.
fn key(client: u64) -> Key {
    Key {
        client,
        tenant: 0,
        resource: 0,
    }
}

fn node() -> Key {
    key(as_client(1))
}

/// A run written by hand, in seconds. Two machines want 80 each, below one node
/// below the root, which has 100. Every clock is that of the world.
#[derive(Clone)]
struct History {
    events: Vec<Event>,
    rule: Rule,
    seq: u64,
    /// The end of the lease of the node, on its clock.
    own: Option<u64>,
}

impl History {
    /// What makes no mistake.
    fn new() -> Self {
        Self::with(|time| if time <= LEASE { 0 } else { 100 })
    }

    /// The root gives the node `gives`, which depends on the time.
    fn with(gives: fn(u64) -> u64) -> Self {
        let mut history = Self {
            events: Vec::new(),
            rule: Rule::FairShare,
            seq: 0,
            own: None,
        };
        history.at(0, What::AllocatorBooted { allocator: 0 });
        history.configure(0, 100, REFRESH);
        history.at(0, What::AllocatorBooted { allocator: 1 });
        history.at(0, What::ClientBooted { client: 1_001 });
        history.configure(1, 0, REFRESH / 2);
        for client in 0..2 {
            let (key, wants) = (key(client), 80);
            let changed = What::DemandChanged {
                key,
                wants: Some(wants),
            };
            history
                .at(0, What::ClientBooted { client })
                .at(0, changed)
                .at(client, What::DemandSeen { key, wants });
        }
        let mut has = 0;
        for time in 0..END {
            match time % 5 {
                client @ 0..2 => _ = history.machine(time, client, has / 2),
                2 if time % 10 == 2 => {
                    has = gives(time);
                    history.node(time, has);
                }
                _ => {}
            }
        }
        history
    }

    fn at(&mut self, time: u64, what: What) -> &mut Self {
        let at = time * SECOND;
        // After what is there already at that time.
        let place = self.events.partition_point(|event| event.at <= at);
        self.events.insert(place, Event { at, what });
        self
    }

    fn configure(&mut self, allocator: u64, capacity: u64, refresh: u64) {
        let configured = What::ResourceConfigured {
            allocator,
            resource: 0,
            capacity,
            lease_length: LEASE * SECOND,
            refresh_interval: refresh * SECOND,
            learning_mode_duration: LEASE * SECOND,
        };
        self.at(0, configured);
    }

    fn clock(&mut self, time: u64) -> &mut Self {
        let now = time * SECOND;
        let client = 1_001;
        self.at(time, What::Clock { client, now })
    }

    fn ask(&mut self, time: u64, client: u64, allocator: u64) -> &mut Self {
        self.seq += 1;
        let seq = self.seq;
        let sent = What::RequestSent {
            client,
            seq,
            allocator,
        };
        self.at(time, sent)
    }

    /// A machine asks the node, which has a lease or not.
    fn machine(&mut self, time: u64, client: u64, gets: u64) -> &mut Self {
        self.clock(time).ask(time, client, 1);
        let Some(end) = self.own else {
            let waited = What::Waited {
                allocator: 1,
                key: key(client),
                wants: 80,
                booked: 0,
            };
            return self.at(time, waited);
        };
        let length = (end - time).min(LEASE);
        self.grant(time, 1, key(client), gets, length);
        self.apply(time, key(client), gets, length * 9 / 10)
    }

    /// The node asks the root.
    fn node(&mut self, time: u64, gets: u64) -> &mut Self {
        self.clock(time).ask(time, 1_001, 0);
        self.own = Some(time + USED);
        self.grant(time, 0, node(), gets, LEASE);
        self.apply(time, node(), gets, USED)
    }

    fn grant(&mut self, time: u64, allocator: u64, key: Key, gets: u64, length: u64) -> &mut Self {
        let granted = What::Granted {
            allocator,
            key,
            seq: self.seq,
            wants: if allocator == 0 { 160 } else { 80 },
            has: Some(gets),
            capacity: gets,
            lease_length: length * SECOND,
            refresh_interval: if allocator == 0 { 20 } else { 10 } * SECOND,
            safe_capacity: None,
            learning: time <= LEASE,
            // Only the judge `books` looks at it.
            books: 0,
        };
        self.at(time, granted)
    }

    fn apply(&mut self, time: u64, key: Key, capacity: u64, expires_in: u64) -> &mut Self {
        let applied = What::ResponseApplied {
            key,
            seq: self.seq,
            capacity,
            expires_in: expires_in * SECOND,
        };
        self.at(time, applied)
    }

    fn freed(&mut self, time: u64, allocator: u64, key: Key) -> &mut Self {
        let freed = What::Freed {
            allocator,
            key,
            released: false,
            books: 0,
        };
        self.at(time, freed)
    }

    fn admit(&mut self, time: u64) -> &mut Self {
        let admitted = What::Admitted {
            key: key(0),
            amount: 1,
            leased: true,
        };
        self.at(time, admitted)
    }

    /// Changes what is there from `time` on. What `change` refuses is gone.
    fn change(&mut self, time: u64, mut change: impl FnMut(&mut What) -> bool) -> &mut Self {
        let from = time * SECOND;
        self.events
            .retain_mut(|event| event.at < from || change(&mut event.what));
        self
    }

    fn plan(&self) -> Plan {
        let planned = PlannedResource {
            rule: self.rule,
            capacity: 100,
            lease_length: NanosDuration::from_secs(LEASE),
            refresh_interval: NanosDuration::from_secs(REFRESH),
        };
        Plan {
            resources: BTreeMap::from([(0, planned)]),
            machines: BTreeMap::new(),
            weights: TenantWeights(BTreeMap::from([(0, NonZeroU64::MIN)])),
            modes: (0..2).map(|it| (it, Mode::Safe)).collect(),
            demand: BTreeMap::new(),
            script: Vec::new(),
            faults: Duration::ZERO,
            ring: None,
            storage: None,
            planted: None,
            tree: Some(TreePlan {
                parents: BTreeMap::from([(1, 0)]),
                servers: BTreeMap::from([(0, 1), (1, 1)]),
                outages: Vec::new(),
            }),
        }
    }

    fn ask_judge(&self, name: &str) -> Result<(), String> {
        let judge = judge::ALL.iter().find(|judge| judge.name == name);
        (judge.expect("there is such a judge").check)(&self.events, &self.plan())
    }

    #[track_caller]
    fn accepted_by(&self, name: &str) {
        assert_eq!(self.ask_judge(name), Ok(()));
    }

    #[track_caller]
    fn refused_by(&self, name: &str, why: &str) {
        let error = self.ask_judge(name).expect_err("the judge accepts it");
        assert!(error.contains(why), "{error}");
    }

    fn measures(&self) -> Measures {
        Measures::of(&self.events, &self.plan())
    }
}

/// Of the grant of a node to a machine.
fn length_below(what: &mut What) -> Option<&mut u64> {
    match what {
        What::Granted {
            allocator: 1,
            lease_length,
            ..
        } => Some(lease_length),
        _ => None,
    }
}

/// Of a machine that gets something.
fn capacity_of(what: &mut What, machine: u64) -> Option<&mut u64> {
    match what {
        What::Granted { key, capacity, .. } | What::ResponseApplied { key, capacity, .. }
            if key.client == machine =>
        {
            Some(capacity)
        }
        _ => None,
    }
}

#[test]
fn a_tree_without_a_mistake_is_accepted() {
    let mut history = History::new();
    history.admit(100).admit(300);
    for name in ["lease", "fair", "above", "shortfall", "learning"] {
        history.accepted_by(name);
    }
    let measures = history.measures();
    assert!(measures.judged);
    assert_eq!(measures.tree.held[0].map(Peak::permille), Some(1_000));
    assert_eq!(measures.tree.held[1], None);
    assert_eq!(measures.tree.shortfall, [None, None]);
    let reached = reached(&history.events, &history.plan());
    for name in [moves::TREE_DEPTHS[0], moves::NO_GRANT, moves::SHORTENED] {
        assert!(reached.contains(name), "{name}");
    }
    for name in [moves::TREE_DEPTHS[1], moves::SHORT, moves::BOTH_KINDS] {
        assert!(!reached.contains(name), "{name}");
    }
}

/// T1, the planted break of the issue: the node grants for its configured length
/// and not for what is left of its own lease.
#[test]
fn a_node_does_not_grant_for_longer_than_its_own_lease() {
    let mut history = History::new();
    history.change(100, |what| {
        if let Some(length) = length_below(what) {
            *length = LEASE * SECOND;
        }
        true
    });
    history.refused_by("above", "the lease of the node ends after");
}

/// Nor for longer than it is configured to.
#[test]
fn no_grant_is_longer_than_configured() {
    let mut history = History::new();
    history.change(100, |what| {
        if let Some(length) = length_below(what) {
            *length = LEASE * SECOND + 1;
        }
        true
    });
    history.refused_by("lease", "longer than the configured one");
}

#[test]
fn a_node_without_a_lease_grants_nothing() {
    let mut history = History::new();
    // The first answer of the root comes at 2.
    history.clock(1).grant(1, 1, key(0), 0, 10);
    history.refused_by("above", "a grant of a node without a lease");
    // Nor when it is over.
    let mut history = History::new();
    history.at(103, What::LeaseDropped { key: node() });
    history.refused_by("above", "a grant of a node without a lease");
}

#[test]
fn a_node_with_a_lease_answers() {
    let mut history = History::new();
    let waited = What::Waited {
        allocator: 1,
        key: key(0),
        wants: 80,
        booked: 50,
    };
    history.clock(104).at(104, waited);
    history.refused_by("above", "has a lease, and gives no grant");
}

/// D24. The root gives a shorter lease, which must not replace the longer one.
#[test]
fn the_lease_of_a_node_does_not_end_earlier_than_before() {
    let mut history = History::new();
    history.clock(104).ask(104, 1_001, 0);
    let mut kept = history.clone();
    // The last one is of 102.
    history
        .grant(104, 0, node(), 100, 30)
        .apply(104, node(), 100, 27);
    history.refused_by("above", "ends before the one it replaces");
    kept.grant(104, 0, node(), 100, 30)
        .apply(104, node(), 100, USED - 2);
    kept.accepted_by("above");
    // For the same reason it is not too long for its grant.
    kept.accepted_by("lease");
}

/// T3.
#[test]
fn each_allocator_above_counts_a_lease_that_is_in_use() {
    // The node forgets its machine, or the root its node.
    for (allocator, forgotten) in [(1, key(0)), (0, node())] {
        let mut history = History::new();
        history.freed(103, allocator, forgotten).admit(104);
        let why = format!("allocator {allocator} does not count the lease");
        history.refused_by("above", &why);
        // After a restart it cannot know.
        let mut history = History::new();
        history.at(103, What::AllocatorBooted { allocator });
        history.change(104, |_| false);
        history.admit(104).accepted_by("above");
    }
}

/// T2: the machines of a tenant get what the node has for it.
#[test]
fn a_node_grants_what_is_left_of_its_own_lease() {
    let grant = |capacity: u64, others: u64| {
        let mut history = History::new();
        // With the books of the node, and no one else's.
        let books = u128::from(capacity + others);
        history.change(65, |_| false);
        history.change(0, |what| !matches!(what, What::Granted { .. }));
        history.node(70, 100);
        history.change(0, |what| !matches!(what, What::Granted { .. }));
        history.grant(75, 1, key(1), 50, 40);
        history.change(75, |what| set_books(what, 50));
        history.grant(76, 1, key(0), capacity, 40);
        history.change(76, |what| set_books(what, books));
        history
    };
    grant(50, 50).accepted_by("books");
    grant(51, 50).refused_by("books", "a grant above the 50 left to the tenant");
    grant(50, 40).refused_by("books", "the leases add up to 100");
}

fn set_books(what: &mut What, sum: u128) -> bool {
    if let What::Granted { books, .. } = what {
        *books = sum;
    }
    true
}

/// The root gives the node 40 from [`CUT`] on.
fn cut() -> History {
    History::with(|time| match time {
        0..=LEASE => 0,
        CUT.. => 40,
        _ => 100,
    })
}

/// T4.
#[test]
fn a_shortfall_ends_when_every_child_has_asked() {
    let mut history = cut();
    // At 255 the 50 of the other one are still out, so nothing is left.
    history.change(255, |what| {
        if let Some(capacity) = capacity_of(what, 0).filter(|it| **it == 20) {
            *capacity = 0;
        }
        true
    });
    history.accepted_by("shortfall");
    let tree = history.measures().tree;
    // 50 and 50, less 40, of 100.
    assert_eq!(tree.shortfall[0].map(Peak::permille), Some(600));
    // From 252 to 256.
    assert_eq!(tree.longest[0], Some(4 * SECOND));
    assert!(reached(&history.events, &history.plan()).contains(moves::SHORT));

    // Both keep what they had.
    history.change(255, |what| {
        for machine in 0..2 {
            if let Some(capacity) = capacity_of(what, machine) {
                *capacity = 50;
            }
        }
        true
    });
    history.refused_by("shortfall", "every child has asked since the cut");
}

/// T4, for a machine that asks for nothing more.
#[test]
fn a_shortfall_ends_with_the_leases() {
    let mut history = cut();
    history.change(CUT, |what| match what {
        What::RequestSent { client, .. } => *client != 1,
        What::Granted { key, .. } | What::ResponseApplied { key, .. } => key.client != 1,
        _ => true,
    });
    let mut freed = history.clone();
    freed.freed(300, 1, key(1)).accepted_by("shortfall");
    history.refused_by("shortfall", "one lease after the cut");
}

/// I7 in a tree.
/// A node that was frozen frees all that has expired at one instant, in one event each.
#[test]
fn a_node_frees_several_leases_at_once() {
    let mut history = cut();
    // None of the machines asks again, and the node wakes up late.
    history.change(CUT + 1, |_| false);
    let freed = |client, books| What::Freed {
        allocator: 1,
        key: key(client),
        released: false,
        books,
    };
    let now = (CUT + LEASE + 10) * SECOND;
    let clock = What::Clock { client: 1_001, now };
    history.at(CUT + LEASE + 10, clock);
    let mut wrong = history.clone();
    history
        .at(CUT + LEASE + 10, freed(0, 0))
        .at(CUT + LEASE + 10, freed(1, 0));
    history.accepted_by("shortfall");
    // It keeps the other one.
    wrong.at(CUT + LEASE + 10, freed(0, 50));
    wrong.refused_by("shortfall", "one lease after the cut");
}

#[test]
fn the_machines_of_a_tenant_share_what_a_flat_allocator_gives_it() {
    let shares = |first: u64, second: u64| {
        let mut history = History::new();
        history.change(61, |what| {
            for (machine, units) in [(0, first), (1, second)] {
                if let Some(capacity) = capacity_of(what, machine) {
                    *capacity = units;
                }
            }
            true
        });
        history
    };
    shares(50, 50).accepted_by("fair");
    shares(49, 49).refused_by("fair", "tenant 0 holds 98 of resource 0, not 99 to 100");
    // Together it is all, but one has less than an equal part.
    shares(40, 60).refused_by("fair", "and its share is");

    let mut proportional = shares(40, 60);
    proportional.rule = Rule::ProportionalShare;
    proportional.refused_by("fair", "and its share is");
    let mut proportional = shares(50, 50);
    proportional.rule = Rule::ProportionalShare;
    proportional.accepted_by("fair");
}

/// A node that stops asking would leave the judge with no rounds.
#[test]
fn a_node_asks_again_in_time() {
    let mut history = History::new();
    history.change(CUT, |what| {
        !matches!(what, What::RequestSent { client: 1_001, .. })
            && !matches!(what, What::Granted { key, .. } | What::ResponseApplied { key, .. }
                if *key == node())
    });
    history.refused_by("fair", "client 1001 had to ask again");
}

/// A request that arrives twice can get two lengths from a node. The lease is of
/// the one that is long enough.
#[test]
fn a_lease_can_come_from_either_answer_to_one_request() {
    let twice = |second: u64| {
        let mut history = History::new();
        history.clock(103).ask(103, 0, 1);
        history
            .grant(103, 1, key(0), 50, 20)
            .grant(104, 1, key(0), 50, second)
            .apply(104, key(0), 50, 35);
        history
    };
    twice(40).accepted_by("lease");
    twice(21).refused_by("lease", "ends too late");
}

/// A node can grant for less time than the answer takes. The machine has no
/// lease then, and the safe capacity of that answer.
#[test]
fn an_answer_can_expire_on_its_way() {
    let mut history = History::new();
    history.change(100, |_| false);
    history.ask(100, 0, 1).grant(100, 1, key(0), 50, 1);
    history.change(100, |what| {
        if let What::Granted { safe_capacity, .. } = what {
            *safe_capacity = Some(7);
        }
        true
    });
    let seq = history.seq;
    let enter = |history: &mut History| {
        let fallback = What::FallbackEntered {
            key: key(0),
            mode: Mode::Safe,
            limit: Some(7),
        };
        history
            .at(102, What::LeaseDropped { key: key(0) })
            .at(102, fallback);
    };
    let mut late = history.clone();
    late.at(102, What::ResponseExpired { key: key(0), seq });
    enter(&mut late);
    late.accepted_by("expiry");
    enter(&mut history);
    history.refused_by("expiry", "not the limit of this fallback mode");
    let unknown = What::ResponseExpired {
        key: key(0),
        seq: 9_999,
    };
    late.at(103, unknown)
        .refused_by("expiry", "nobody granted this lease");
}

/// The tree of the picture in `docs/design/tree.md`: leaf 1 and 2 below east, and
/// leaf 3 below west.
fn picture() -> TreePlan {
    TreePlan {
        parents: BTreeMap::from([(1, 0), (2, 0), (3, 1), (4, 1), (5, 2)]),
        servers: BTreeMap::from([(0, 3), (1, 3), (2, 4), (3, 5), (4, 5)]),
        outages: Vec::new(),
    }
}

/// `docs/design/tree.md`, "How the capacity is split".
#[test]
fn the_oracle_gives_the_documented_shares() {
    let of = |client, tenant| Key {
        client,
        tenant,
        resource: 0,
    };
    let mut demand: BTreeMap<_, _> = (0..4).map(|it| (of(it, 0), 40)).collect();
    demand.insert(of(4, 1), 30);
    let ideals = tree_ideals(&picture(), Rule::FairShare, 100, &demand, |_| 1);
    // X has 70 and Y 30.
    assert_eq!(ideals.tenants[&(0, 0)], (67, 71));
    assert_eq!(ideals.tenants[&(1, 0)], (30, 30));
    for (client, units) in [(0, 17), (1, 17), (2, 18), (3, 18)] {
        let (least, most) = ideals.clients[&of(client, 0)];
        assert!((least..=most).contains(&units), "{least} to {most}");
        assert!(most - least <= 12, "{least} to {most}");
    }

    // OQ-S35: 1 and 65 in one leaf, 34 in the other one.
    let tree = TreePlan {
        parents: BTreeMap::from([(1, 0), (2, 0)]),
        servers: BTreeMap::from([(0, 1), (1, 1), (2, 2)]),
        outages: Vec::new(),
    };
    let wants = [(0, 1_000), (1, 100_000), (2, 100_000)];
    let demand: BTreeMap<_, _> = wants.map(|(it, wants)| (of(it, 0), wants)).into();
    let ideals = tree_ideals(&tree, Rule::FairShare, 100_000, &demand, |_| 1);
    for (client, units) in [(0, 1_000), (1, 65_667), (2, 33_333)] {
        let (least, most) = ideals.clients[&of(client, 0)];
        assert!(least + 5 >= units && units <= most && most <= units + 5);
    }
    // The equal part, less two units at each of the two levels.
    let ideals = tree_ideals(&tree, Rule::ProportionalShare, 90_000, &demand, |_| 1);
    assert!((999 - 6..=1_000).contains(&ideals.clients[&of(0, 0)].0));
    assert!((30_000 - 6..=30_000).contains(&ideals.clients[&of(1, 0)].0));
}

/// A claim that wants nothing has its weight with `ProportionalShare`, at the
/// node and at the root.
#[test]
fn the_oracle_counts_an_idle_claim_of_proportional_share() {
    let tree = TreePlan {
        parents: BTreeMap::from([(1, 0), (2, 0)]),
        servers: BTreeMap::from([(0, 1), (1, 1), (2, 2)]),
        outages: Vec::new(),
    };
    let demand = [(0, 100_000), (1, 0), (2, 0)].map(|(it, wants)| (key(it), wants));
    let least = |rule| {
        let ideals = tree_ideals(&tree, rule, 80_000, &demand.into(), |_| 1);
        ideals.clients[&key(0)].0
    };
    // Half of the half. All of it goes to the tenant, which the total says.
    assert!((20_000 - 6..=20_000).contains(&least(Rule::ProportionalShare)));
    assert!((80_000 - 6..=80_000).contains(&least(Rule::FairShare)));
}

/// A group: the example of DRF (NSDI'11 §4.1) with the machines of each tenant in
/// two leaves.
#[test]
fn the_oracle_splits_a_group_at_every_level() {
    let tree = TreePlan {
        parents: BTreeMap::from([(1, 0), (2, 0)]),
        servers: BTreeMap::from([(0, 1), (1, 2), (2, 1)]),
        outages: Vec::new(),
    };
    let unit = 1_000_000;
    let capacities = BTreeMap::from([(0, 9 * unit), (1, 18 * unit)]);
    let mut demand = BTreeMap::new();
    let mut want = |client, tenant, units: [u64; 2]| {
        for (resource, units) in (0..).zip(units) {
            let key = Key {
                client,
                tenant,
                resource,
            };
            demand.insert(key, units * unit);
        }
    };
    // A wants 1 and 4 for a task, B 3 and 1. A gets 3 tasks and B 2.
    want(0, 0, [30, 120]);
    want(1, 0, [30, 120]);
    want(2, 1, [90, 30]);
    let ideals = tree_group_ideals(&tree, &capacities, &demand, |_| 1);
    let expected = [(0, 0, [1.5, 6.0]), (1, 0, [1.5, 6.0]), (2, 1, [6.0, 2.0])];
    for (client, tenant, units) in expected {
        for (resource, units) in (0..).zip(units) {
            let key = Key {
                client,
                tenant,
                resource,
            };
            let (least, most) = ideals.clients[&key];
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "whole and small"
            )]
            let units = (units * 1e6) as u64;
            assert!((least..=most).contains(&units), "{key:?} {least} to {most}");
            assert!(most - least < unit / 100, "{key:?} {least} to {most}");
        }
    }
}
