//! The judges on a ring of roots with a tree below, on histories written by hand: the
//! rules that need both. Those of each are in `ring_judges.rs` and `tree_judges.rs`.

use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::time::Duration;

use sonnette::NanosDuration;
use sonnette_sim::event::{Event, Key, Member, Mode, What};
use sonnette_sim::judge::{self, Measures};
use sonnette_sim::moves::{self, reached};
use sonnette_sim::oracle::Rule;
use sonnette_sim::ring::{PlannedList, RingPlan};
use sonnette_sim::tree::{TreePlan, as_client};
use sonnette_sim::workload::{Plan, PlannedResource, TenantWeights};

const SECOND: u64 = 1_000_000_000;
const LEASE: u64 = 60;
/// A client counts its lease shorter than its allocator does.
const USED: u64 = 54;
const REFRESH: u64 = 10;
/// When the second list is published. Root 1 owns the resource by it, and root 0 by
/// the first one.
const MOVE: u64 = 300;
const END: u64 = 700;

/// The allocator below the roots, and its identifier there.
const NODE: u64 = 2;
/// Below the node.
const LOW: u64 = 0;
/// Asks the roots itself.
const HIGH: u64 = 1;

/// Each client works for the only tenant.
fn key(client: u64) -> Key {
    Key {
        client,
        tenant: 0,
        resource: 0,
    }
}

/// A run written by hand, in seconds. The two machines want 50 of 100 each. Every
/// clock is that of the world.
struct History {
    events: Vec<Event>,
    /// When the list reaches the new root, after [`MOVE`].
    new: u64,
    seq: u64,
    /// The end of the lease of the node, on its clock.
    own: Option<u64>,
    /// What each client got last.
    holds: BTreeMap<u64, u64>,
}

impl History {
    /// What makes no mistake. The list reaches the new root after `new` seconds, the
    /// old one after 3, the node after 1, and machine [`HIGH`] at once.
    fn new(new: u64) -> Self {
        let mut history = Self {
            events: Vec::new(),
            new,
            seq: 0,
            own: None,
            holds: BTreeMap::new(),
        };
        let node = as_client(NODE);
        history.at(0, What::ListPublished { version: 1 });
        for allocator in 0..3 {
            history.at(0, What::AllocatorBooted { allocator });
        }
        for client in [LOW, HIGH, node] {
            history.at(0, What::ClientBooted { client });
        }
        let all = [
            (Member::Allocator(0), 3),
            (Member::Allocator(1), new),
            (Member::Client(node), 1),
            (Member::Client(HIGH), 0),
        ];
        for (member, _) in all {
            history.at(0, What::ListSeen { member, version: 1 });
        }
        history.gain(0, 0);
        history.configure(0, NODE, 0);
        for client in [LOW, HIGH] {
            let (key, wants) = (key(client), 50);
            let changed = What::DemandChanged {
                key,
                wants: Some(wants),
            };
            let seen = What::DemandSeen { key, wants };
            history.at(0, changed).at(0, seen);
        }
        for time in 0..END {
            if time == MOVE {
                history.at(time, What::ListPublished { version: 2 });
            }
            for (member, delay) in all {
                if time == MOVE + delay {
                    history.at(time, What::ListSeen { member, version: 2 });
                }
            }
            if time == MOVE + 3 {
                let given_up = What::ResourceGivenUp {
                    allocator: 0,
                    resource: 0,
                };
                history.at(time, given_up);
            }
            if time == MOVE + new {
                history.gain(time, 1);
            }
            // They ask at once at the start and with a new list, and at 2, 12, 22 and so on.
            if time % 10 == 2 || time == 0 || time == MOVE {
                history.ask_root(time, HIGH, time >= MOVE);
            }
            if time % 10 == 2 || time == 0 || time == MOVE + 1 {
                history.ask_root(time, node, time > MOVE);
            }
            if time % 5 == 4 || time == 0 {
                history.ask_node(time);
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

    fn configure(&mut self, time: u64, allocator: u64, capacity: u64) {
        let configured = What::ResourceConfigured {
            allocator,
            resource: 0,
            capacity,
            lease_length: LEASE * SECOND,
            refresh_interval: if capacity > 0 { REFRESH } else { 5 } * SECOND,
            learning_mode_duration: LEASE * SECOND,
        };
        self.at(time, configured);
    }

    fn gain(&mut self, time: u64, allocator: u64) {
        let gained = What::ResourceGained {
            allocator,
            resource: 0,
        };
        self.at(time, gained).configure(time, allocator, 100);
    }

    fn clock(&mut self, time: u64) -> &mut Self {
        let (client, now) = (as_client(NODE), time * SECOND);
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

    /// The old root or the new one, which grants if it is the owner by its own list.
    fn ask_root(&mut self, time: u64, client: u64, is_new: bool) {
        let root = u64::from(is_new);
        self.clock(time).ask(time, client, root);
        let start = if is_new { MOVE + self.new } else { 0 };
        if time < start {
            return;
        }
        let gets = if time <= LEASE { 0 } else { 50 };
        let is_learning = time - start <= LEASE;
        self.grant(time, root, key(client), gets, LEASE, is_learning);
        self.apply(time, key(client), gets, USED);
        if client == as_client(NODE) {
            self.own = Some(time + USED);
        }
    }

    fn ask_node(&mut self, time: u64) {
        let end = self.own.expect("it has asked");
        let length = (end - time).min(LEASE);
        let gets = if time <= LEASE + 2 { 0 } else { 50 };
        self.clock(time).ask(time, LOW, NODE);
        self.grant(time, NODE, key(LOW), gets, length, time <= LEASE);
        self.apply(time, key(LOW), gets, length * 9 / 10);
    }

    fn grant(
        &mut self,
        time: u64,
        allocator: u64,
        key: Key,
        gets: u64,
        length: u64,
        learning: bool,
    ) -> &mut Self {
        let interval = if allocator == NODE { 5 } else { REFRESH };
        let granted = What::Granted {
            allocator,
            key,
            seq: self.seq,
            wants: 50,
            has: self.holds.get(&key.client).copied(),
            capacity: gets,
            lease_length: length * SECOND,
            refresh_interval: interval * SECOND,
            safe_capacity: None,
            learning,
            // Only the judge `books` looks at it.
            books: 0,
        };
        self.at(time, granted)
    }

    fn apply(&mut self, time: u64, key: Key, capacity: u64, expires_in: u64) -> &mut Self {
        self.holds.insert(key.client, capacity);
        let applied = What::ResponseApplied {
            key,
            seq: self.seq,
            capacity,
            expires_in: expires_in * SECOND,
        };
        self.at(time, applied)
    }

    fn drop_lease(&mut self, time: u64, client: u64) -> &mut Self {
        self.at(time, What::LeaseDropped { key: key(client) })
    }

    fn admit(&mut self, time: u64) -> &mut Self {
        let admitted = What::Admitted {
            key: key(LOW),
            amount: 1,
            leased: true,
        };
        self.at(time, admitted)
    }

    fn plan() -> Plan {
        let planned = PlannedResource {
            rule: Rule::FairShare,
            capacity: 100,
            lease_length: NanosDuration::from_secs(LEASE),
            refresh_interval: NanosDuration::from_secs(REFRESH),
        };
        let list = |owner| PlannedList {
            allocators: BTreeMap::from([(0, 1), (1, 1)]),
            owners: BTreeMap::from([(0, owner)]),
            reach: BTreeMap::new(),
        };
        Plan {
            resources: BTreeMap::from([(0, planned)]),
            machines: BTreeMap::new(),
            weights: TenantWeights(BTreeMap::from([(0, NonZeroU64::MIN)])),
            modes: (0..2).map(|it| (it, Mode::Pessimistic)).collect(),
            demand: BTreeMap::new(),
            script: Vec::new(),
            faults: Duration::ZERO,
            ring: Some(RingPlan {
                keys: BTreeMap::from([(0, 0)]),
                lists: vec![list(0), list(1)],
                off: Vec::new(),
            }),
            storage: None,
            planted: None,
            tree: Some(TreePlan {
                parents: BTreeMap::from([(NODE, 0)]),
                servers: BTreeMap::from([(LOW, NODE), (HIGH, 0)]),
                outages: Vec::new(),
            }),
        }
    }

    #[track_caller]
    fn accepted_by(&self, name: &str) {
        assert_eq!(self.ask_judge(name), Ok(()), "{name}");
    }

    #[track_caller]
    fn refused_by(&self, name: &str, why: &str) {
        let error = self.ask_judge(name).expect_err("the judge accepts it");
        assert!(error.contains(why), "{error}");
    }

    fn ask_judge(&self, name: &str) -> Result<(), String> {
        let judge = judge::ALL.iter().find(|judge| judge.name == name);
        (judge.expect("there is such a judge").check)(&self.events, &Self::plan())
    }

    fn reaches(&self, name: &str) -> bool {
        reached(&self.events, &Self::plan()).contains(name)
    }
}

#[test]
fn a_good_move_is_accepted() {
    let mut history = History::new(0);
    history.admit(290).admit(303).admit(400);
    for name in [
        "lease",
        "learning",
        "fair",
        "owner",
        "move",
        "above",
        "shortfall",
    ] {
        history.accepted_by(name);
    }
    let measures = Measures::of(&history.events, &History::plan());
    assert!(measures.judged);
    assert!(measures.slowest_safe < measures.slowest_below[0]);
    assert_eq!(measures.slowest_below[1], None);
    for name in [moves::KEPT, moves::SAFE, moves::SAFE_BELOW] {
        assert!(history.reaches(name), "{name}");
    }
    for name in [moves::TWO_ROOTS, moves::MOVED_LISTENING, moves::NOT_OWNER] {
        assert!(!history.reaches(name), "{name}");
    }
}

/// The machine below the node has 27 s, and what asks the roots 32 s.
#[test]
fn a_machine_below_a_node_has_less_time() {
    let mut history = History::new(25);
    history.accepted_by("move");
    history.drop_lease(340, LOW);
    history.refused_by("move", "was lost by a client of a node");

    let mut history = History::new(30);
    assert!(history.reaches(moves::SAFE) && !history.reaches(moves::SAFE_BELOW));
    history.drop_lease(340, LOW).accepted_by("move");
    history.drop_lease(340, HIGH);
    history.refused_by("move", "was lost by a client,");

    let mut history = History::new(35);
    let node = as_client(NODE);
    history.drop_lease(340, HIGH).drop_lease(340, node);
    history.accepted_by("move");
    let measures = Measures::of(&history.events, &History::plan());
    assert!(measures.fastest_unsafe.is_some_and(|it| it > 1_000));
}

/// The lease of a node counts while a machine below it uses it.
#[test]
fn a_node_can_let_go_of_what_nobody_uses() {
    let mut history = History::new(0);
    history.drop_lease(340, as_client(NODE));
    history.refused_by("move", "was lost by a client,");
    history.at(310, What::LeftSilently { key: key(LOW) });
    history.accepted_by("move");
}

/// What a node hands on is not out twice, and what a root grants is.
#[test]
fn the_roots_put_nothing_out_twice() {
    let mut history = History::new(0);
    history.ask(304, HIGH, 1);
    history.grant(304, 1, key(HIGH), 60, LEASE, false);
    history.apply(304, key(HIGH), 60, USED);
    history.refused_by("move", "is out twice");
}

#[test]
fn only_the_owner_grants_to_a_node() {
    let node = as_client(NODE);
    let mut history = History::new(0);
    history.ask(303, node, 0);
    history.grant(303, 0, key(node), 50, LEASE, false);
    history.refused_by("owner", "a grant of what Some(1) owns");

    // An answer that was on its way when the list came.
    let mut history = History::new(0);
    history.ask(300, node, 0);
    history.grant(300, 0, key(node), 50, LEASE, false);
    history.accepted_by("owner");
    history.apply(301, key(node), 50, USED - 1);
    history.refused_by("owner", "the owner is Some(1)");
}

/// While the machine uses its lease, the root that granted the one of the node counts
/// it: also the old one, until it gives the resource up.
#[test]
fn the_root_that_granted_counts_the_lease() {
    let freed = |time: u64, allocator: u64| {
        let mut history = History::new(0);
        let freed = What::Freed {
            allocator,
            key: key(as_client(NODE)),
            released: false,
            books: 50,
        };
        history.at(time, freed).admit(time);
        history
    };
    freed(300, 0).refused_by("above", "allocator 0 does not count the lease");
    freed(300, 1).accepted_by("above");
    freed(350, 1).refused_by("above", "allocator 1 does not count the lease");
    freed(350, 0).accepted_by("above");
}

/// The node has to ask the new root at once.
#[test]
fn a_node_asks_the_new_root() {
    let mut history = History::new(0);
    let node = as_client(NODE);
    history.events.retain(|event| {
        let time = event.at / SECOND;
        let is_late = (301..310).contains(&time);
        !(is_late && matches!(event.what, What::RequestSent { client, .. } if client == node))
    });
    history.refused_by("fair", "client 1002 had to ask again");
}

/// After the move the shares are those of the tree with the new root.
#[test]
fn the_shares_are_judged_after_a_move() {
    let wrong = |time: u64| {
        let mut history = History::new(0);
        history.clock(time).ask(time, LOW, NODE);
        history.grant(time, NODE, key(LOW), 20, 40, false);
        history.apply(time, key(LOW), 20, 36);
        history.ask_judge("fair")
    };
    // While the new root learns, and once everything is settled and six rounds are over.
    assert_eq!(wrong(340), Ok(()));
    let error = wrong(650).unwrap_err();
    assert!(error.contains("its share is"), "{error}");
}

/// Else the machines below lose their shares with the move, and nothing else is wrong.
#[test]
fn a_node_tells_the_new_root_what_it_holds() {
    let says = |client: u64, said: Option<u64>| {
        let mut history = History::new(0);
        for event in &mut history.events {
            if let What::Granted { key, has, .. } = &mut event.what
                && event.at >= MOVE * SECOND
                && key.client == client
            {
                *has = said;
            }
        }
        history
    };
    let why = "the client held Some(50), and says";
    for client in [HIGH, as_client(NODE)] {
        says(client, Some(50)).accepted_by("claim");
        says(client, None).refused_by("claim", why);
        says(client, Some(40)).refused_by("claim", why);
    }
    // One that the workload makes lie.
    let mut history = says(HIGH, Some(50));
    let (key, has) = (key(HIGH), Some(70));
    let place = history.events.iter().position(|event| {
        matches!(event.what, What::RequestSent { client: HIGH, .. }) && event.at > MOVE * SECOND
    });
    let place = place.unwrap();
    let What::Granted { has: said, .. } = &mut history.events[place + 1].what else {
        panic!("the answer comes next");
    };
    *said = has;
    history.refused_by("claim", why);
    let at = history.events[place].at;
    let what = What::ClaimForged { key, has };
    history.events.insert(place, Event { at, what });
    history.accepted_by("claim");
}

#[test]
fn a_node_that_listens_can_get_a_list() {
    let mut history = History::new(0);
    let client = as_client(NODE);
    // It is new, and gets the older list first.
    history.events.retain(|event| {
        let is_early = event.at < (MOVE + 1) * SECOND;
        !(is_early && matches!(event.what, What::RequestSent { client: it, .. } if it == client))
    });
    assert!(history.reaches(moves::MOVED_LISTENING));
}
