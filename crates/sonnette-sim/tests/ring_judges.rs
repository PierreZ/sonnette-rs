//! The judges on a ring, on histories written by hand: for each rule, one that
//! is accepted and one that is refused. And the moves of a ring.

use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::time::Duration;

use sonnette::NanosDuration;
use sonnette_sim::event::{Event, Key, Member, Mode, What};
use sonnette_sim::judge::{self, Measures};
use sonnette_sim::moves::{self, reached};
use sonnette_sim::oracle::Rule;
use sonnette_sim::ring::{PlannedList, RingPlan};
use sonnette_sim::workload::{Plan, PlannedResource, TenantWeights};

const SECOND: u64 = 1_000_000_000;
const LEASE: u64 = 20;
const REFRESH: u64 = 5;
/// When the second list is published. Allocator 1 owns the resource by it, and
/// allocator 0 by the first one.
const MOVE: u64 = 90;
const END: u64 = 200;

const OLD: Member = Member::Allocator(0);
const NEW: Member = Member::Allocator(1);

/// Client `client` works for the tenant of the same number.
fn key(client: u64) -> Key {
    Key {
        client,
        tenant: client,
        resource: 0,
    }
}

/// When the second list reaches each process, in seconds after [`MOVE`].
#[derive(Clone, Copy)]
struct Reach {
    old: u64,
    new: u64,
    clients: [u64; 2],
}

/// Well within the safe time, which is 7.5 s here.
const SOON: Reach = Reach {
    old: 3,
    new: 0,
    clients: [1, 4],
};

/// A run written by hand, in seconds. Two clients want 100 of 100 each.
struct History {
    events: Vec<Event>,
    reach: Reach,
    /// What each client holds, as its last grant.
    seq: u64,
}

impl History {
    /// What two allocators and two clients do that make no mistake, for lists
    /// that are not slower than the leases.
    fn new(reach: Reach) -> Self {
        let mut history = Self {
            events: Vec::new(),
            reach,
            seq: 0,
        };
        history.at(0, What::ListPublished { version: 1 });
        for member in [OLD, NEW, Member::Client(0), Member::Client(1)] {
            history.at(
                0,
                match member {
                    Member::Allocator(allocator) => What::AllocatorBooted { allocator },
                    Member::Client(client) => What::ClientBooted { client },
                },
            );
            history.see(0, member, 1);
        }
        history.gain(0, 0);
        for client in 0..2 {
            let (key, wants) = (key(client), 100);
            let changed = What::DemandChanged {
                key,
                wants: Some(wants),
            };
            history
                .at(0, changed)
                .at(0, What::DemandSeen { key, wants });
        }
        history.at(MOVE, What::ListPublished { version: 2 });
        history
            .see(MOVE + reach.new, NEW, 2)
            .gain(MOVE + reach.new, 1);
        history.see(MOVE + reach.old, OLD, 2);
        let given_up = What::ResourceGivenUp {
            allocator: 0,
            resource: 0,
        };
        history.at(MOVE + reach.old, given_up);
        for client in 0..2 {
            let seen = MOVE + reach.clients[usize::try_from(client).unwrap()];
            history.see(seen, Member::Client(client), 2);
            for time in (0..seen).step_by(5) {
                // The old owner may have the list already.
                if time < MOVE + reach.old {
                    let gets = if time <= LEASE { 0 } else { 50 };
                    history.refresh(time, client, 0, gets);
                } else {
                    history.ask(time, client, 0);
                }
            }
            for time in (seen..END).step_by(5) {
                history.refresh(time, client, 1, 50);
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

    fn see(&mut self, time: u64, member: Member, version: u64) -> &mut Self {
        self.at(time, What::ListSeen { member, version })
    }

    fn gain(&mut self, time: u64, allocator: u64) -> &mut Self {
        let gained = What::ResourceGained {
            allocator,
            resource: 0,
        };
        let configured = What::ResourceConfigured {
            allocator,
            resource: 0,
            capacity: 100,
            lease_length: LEASE * SECOND,
            refresh_interval: REFRESH * SECOND,
            learning_mode_duration: LEASE * SECOND,
        };
        self.at(time, gained).at(time, configured)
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

    /// A request, and what it brings.
    fn refresh(&mut self, time: u64, client: u64, allocator: u64, gets: u64) -> &mut Self {
        self.ask(time, client, allocator);
        let start = if allocator == 0 {
            0
        } else {
            MOVE + self.reach.new
        };
        self.grant(time, client, allocator, gets, time - start <= LEASE);
        self.apply(time, client, gets)
    }

    fn grant(
        &mut self,
        time: u64,
        client: u64,
        allocator: u64,
        gets: u64,
        learning: bool,
    ) -> &mut Self {
        let (key, seq) = (key(client), self.seq);
        let granted = What::Granted {
            allocator,
            key,
            seq,
            wants: 100,
            has: Some(gets),
            capacity: gets,
            lease_length: LEASE * SECOND,
            refresh_interval: REFRESH * SECOND,
            safe_capacity: None,
            learning,
            // Only the judge `books` looks at it.
            books: 0,
        };
        self.at(time, granted)
    }

    fn apply(&mut self, time: u64, client: u64, capacity: u64) -> &mut Self {
        let applied = What::ResponseApplied {
            key: key(client),
            seq: self.seq,
            capacity,
            expires_in: 18 * SECOND,
        };
        self.at(time, applied)
    }

    fn plan() -> Plan {
        let planned = PlannedResource {
            rule: Rule::FairShare,
            capacity: 100,
            lease_length: NanosDuration::from_secs(LEASE),
            refresh_interval: NanosDuration::from_secs(REFRESH),
        };
        let list = |owner| PlannedList {
            allocators: BTreeMap::from([(owner, 1)]),
            owners: BTreeMap::from([(0, owner)]),
            reach: BTreeMap::new(),
        };
        Plan {
            resources: BTreeMap::from([(0, planned)]),
            machines: BTreeMap::new(),
            weights: TenantWeights((0..2).map(|it| (it, NonZeroU64::MIN)).collect()),
            modes: (0..2).map(|it| (it, Mode::Pessimistic)).collect(),
            demand: BTreeMap::new(),
            script: Vec::new(),
            faults: Duration::ZERO,
            ring: Some(RingPlan {
                keys: BTreeMap::from([(0, 0)]),
                lists: vec![list(0), list(1), list(0)],
                off: Vec::new(),
            }),
            storage: None,
            planted: None,
            tree: None,
        }
    }

    fn ask_judge(&self, name: &str) -> Result<(), String> {
        let judge = judge::ALL.iter().find(|judge| judge.name == name);
        (judge.expect("there is such a judge").check)(&self.events, &Self::plan())
    }

    #[track_caller]
    fn refused_by(&self, name: &str, why: &str) {
        let error = self.ask_judge(name).expect_err("the judge accepts it");
        assert!(error.contains(why), "{error}");
    }

    #[track_caller]
    fn reaches(&self, name: &str) -> bool {
        reached(&self.events, &Self::plan()).contains(name)
    }
}

#[test]
fn a_good_move_is_accepted() {
    let history = History::new(SOON);
    for name in ["learning", "fair", "owner", "move", "lease"] {
        assert_eq!(history.ask_judge(name), Ok(()), "{name}");
    }
    let measures = Measures::of(&history.events, &History::plan());
    assert!(measures.judged);
    // From the first client with the list to the old owner.
    assert_eq!(measures.two_owners, Some(2 * SECOND));
    assert!(measures.slowest_safe.is_some());
    assert_eq!(measures.fastest_unsafe, None);
}

/// The planted break of the issue: the new owner runs its algorithm at once.
#[test]
fn a_new_owner_learns_first() {
    let mut history = History::new(SOON);
    let place = history
        .events
        .iter()
        .position(|event| matches!(event.what, What::Granted { allocator: 1, .. }));
    let what = &mut history.events[place.unwrap()].what;
    if let What::Granted { learning, .. } = what {
        *learning = false;
    }
    history.refused_by("learning", "learning mode ended too early");
}

/// It gives a new client what the other one still holds from the old owner.
#[test]
fn a_list_that_is_fast_enough_puts_nothing_out_twice() {
    let mut history = History::new(SOON);
    history
        .ask(92, 0, 1)
        .grant(92, 0, 1, 100, false)
        .apply(92, 0, 100);
    history.refused_by("move", "is out twice");
    assert!(history.reaches(moves::TWICE));

    // The design does not promise it for a slow list.
    let slow = Reach {
        clients: [1, 9],
        ..SOON
    };
    let mut history = History::new(slow);
    history
        .ask(92, 0, 1)
        .grant(92, 0, 1, 100, false)
        .apply(92, 0, 100);
    assert_eq!(history.ask_judge("move"), Ok(()));
    assert!(history.reaches(moves::TWICE));
    assert!(!history.reaches(moves::SAFE));
    let measures = Measures::of(&history.events, &History::plan());
    assert!(measures.fastest_unsafe.is_some_and(|it| it > 1_000));
}

/// The capacity goes down while nobody owns the resource. The new owner is the first
/// one to say so, and what is out is from before.
#[test]
fn a_move_with_a_new_capacity_is_not_judged() {
    let mut history = History::new(SOON);
    for event in &mut history.events {
        if let What::ResourceConfigured {
            allocator: 1,
            capacity,
            ..
        } = &mut event.what
        {
            *capacity = 40;
        }
    }
    assert_eq!(history.ask_judge("move"), Ok(()));
    assert!(!history.reaches(moves::SAFE));
    assert!(!history.reaches(moves::TWICE));
}

/// A client that did not hear that it was lowered gets the old capacity back
/// from the new owner. That is a shrink window, and not a second grant.
#[test]
fn a_shrink_window_can_go_on_through_a_move() {
    let mut history = History::new(SOON);
    // The old owner lowers client 1 and raises client 0, and client 1 leaves
    // before it hears of it.
    history.ask(93, 1, 0).grant(93, 1, 0, 20, false);
    assert_eq!(history.ask_judge("move"), Ok(()));
    history
        .ask(94, 0, 1)
        .grant(94, 0, 1, 80, false)
        .apply(94, 0, 80);
    assert_eq!(history.ask_judge("move"), Ok(()));
    history
        .ask(94, 0, 1)
        .grant(94, 0, 1, 90, false)
        .apply(94, 0, 90);
    history.refused_by("move", "is out twice");
}

#[test]
fn a_list_that_is_fast_enough_costs_no_lease() {
    let mut history = History::new(SOON);
    history.at(96, What::LeaseDropped { key: key(1) });
    history.refused_by("move", "was lost by a client");
}

#[test]
fn only_the_owner_grants() {
    // The old one, after it has the list.
    let mut history = History::new(SOON);
    history.ask(93, 1, 0).grant(93, 1, 0, 50, false);
    history.refused_by("owner", "a grant of what Some(1) owns");
    // And the new one, to a client that has the old list.
    let mut history = History::new(SOON);
    history.ask(93, 1, 1).grant(93, 1, 1, 50, true);
    history.refused_by("owner", "the client had to ask Some(0)");
}

#[test]
fn an_answer_of_the_old_owner_does_not_count_after_a_move() {
    let mut history = History::new(SOON);
    history.ask(90, 0, 0).grant(90, 0, 0, 50, false);
    assert_eq!(history.ask_judge("owner"), Ok(()));
    history.apply(92, 0, 50);
    history.refused_by("owner", "the owner is Some(1)");
}

#[test]
fn a_list_never_goes_back() {
    let mut history = History::new(SOON);
    history.see(100, OLD, 1);
    history.refused_by("owner", "a list after that of version 2");
    let mut history = History::new(SOON);
    history.see(100, OLD, 2);
    history.refused_by("owner", "a list after that of version 2");
    // A process that starts again gets the newest one.
    let mut history = History::new(SOON);
    history.at(100, What::AllocatorBooted { allocator: 0 });
    history.see(100, OLD, 2);
    assert_eq!(history.ask_judge("owner"), Ok(()));
    let mut history = History::new(SOON);
    history.see(100, OLD, 3);
    history.refused_by("owner", "a list after that of version 2");
}

/// Client 1 still uses a lease of the old owner. Everybody has had the list for
/// one lease length on the slowest clock: from 94 s to 115.1 s.
#[test]
fn one_lease_after_the_lists_agree_there_is_one_owner() {
    let with = |end: u64| {
        let mut history = History::new(SOON);
        // No answer of the new owner reaches it.
        history.events.retain(|event| {
            let is_from_new = event.at >= 94 * SECOND;
            !(is_from_new
                && matches!(event.what, What::ResponseApplied { key, .. } if key.client == 1))
        });
        // The last one of the old owner lasts much too long.
        let last = history.events.iter().rposition(
            |event| matches!(event.what, What::ResponseApplied { key, .. } if key.client == 1),
        );
        if let What::ResponseApplied { expires_in, .. } = &mut history.events[last.unwrap()].what {
            *expires_in = (end - 90) * SECOND;
        }
        history
    };
    assert_eq!(with(108).ask_judge("owner"), Ok(()));
    with(140).refused_by("owner", "still has a lease of 0");
}

/// The shares are judged when every client has the newest list and the new owner
/// is settled, and the clients ask the new owner in time.
#[test]
fn the_shares_wait_for_the_lists() {
    let wrong = |from: u64| {
        let mut history = History::new(SOON);
        history.refresh(from, 0, 1, 20);
        history.ask_judge("fair")
    };
    // While the new owner learns, and before it is settled.
    assert_eq!(wrong(100), Ok(()));
    assert_eq!(wrong(140), Ok(()));
    // 90 s, three leases on the slowest clock, and three rounds.
    let error = wrong(180).unwrap_err();
    assert!(error.contains("its share is"), "{error}");

    let mut history = History::new(SOON);
    let is_late = |event: &Event| {
        let time = event.at / SECOND;
        matches!(event.what, What::RequestSent { client: 0, .. }) && (91..95).contains(&time)
    };
    history.events.retain(|event| !is_late(event));
    history.refused_by("fair", "client 0 had to ask again");
}

#[test]
fn a_run_on_a_ring_has_its_moves() {
    let history = History::new(SOON);
    let ring = reached(&history.events, &History::plan());
    let ring: Vec<_> = moves::RING
        .into_iter()
        .filter(|it| ring.contains(it))
        .collect();
    let expected = [
        moves::JOINED,
        moves::LEFT,
        moves::MOVED,
        moves::KEPT,
        moves::TWO_OWNERS,
        moves::SAFE,
    ];
    assert_eq!(ring, expected);

    // Everybody has the list at the same time, or the old owner has it first and
    // the clients still ask it.
    let together = Reach {
        old: 5,
        new: 5,
        clients: [5, 5],
    };
    assert!(!History::new(together).reaches(moves::NOT_OWNER));
    let early = Reach { old: 0, ..together };
    assert!(History::new(early).reaches(moves::NOT_OWNER));

    let mut history = History::new(SOON);
    history.at(199, What::AllocatorStopped { allocator: 1 });
    assert!(!history.reaches(moves::NO_ANSWER));
    history.ask(199, 0, 1);
    assert!(history.reaches(moves::NO_ANSWER));

    let mut history = History::new(SOON);
    history.at(END, What::ListPublished { version: 3 });
    assert!(history.reaches(moves::NEVER_TOLD));
    history.see(END, OLD, 3).see(END, NEW, 3);
    assert!(!history.reaches(moves::NEVER_TOLD));

    // It gave the resource up with the list before, or with this one.
    history.gain(END, 0);
    assert!(!history.reaches(moves::STARTED_AGAIN));
    let given_up = What::ResourceGivenUp {
        allocator: 0,
        resource: 0,
    };
    history.at(END, given_up).gain(END, 0);
    assert!(history.reaches(moves::STARTED_AGAIN));
}

/// The resource was away with the second list, which allocator 0 missed, and comes
/// back with the third one.
#[test]
fn an_allocator_that_missed_a_list_starts_again() {
    let missed = || {
        let mut history = History::new(Reach { new: 1, ..SOON });
        let is_old = |event: &Event| event.at <= (MOVE + 1) * SECOND;
        history.events.retain(is_old);
        // Learning mode gives the second client what it has.
        history.see(92, Member::Client(1), 2).refresh(92, 1, 1, 50);
        history.at(95, What::ListPublished { version: 3 });
        history.see(95, OLD, 3).see(95, Member::Client(0), 3);
        history
    };
    let mut history = missed();
    assert!(history.reaches(moves::AWAY_AND_BACK));
    history.ask(96, 0, 0).grant(96, 0, 0, 50, false);
    history.refused_by("owner", "from the books of before a missed list");

    let mut history = missed();
    let given_up = What::ResourceGivenUp {
        allocator: 0,
        resource: 0,
    };
    history.at(95, given_up).gain(95, 0);
    history.ask(96, 0, 0).grant(96, 0, 0, 50, true);
    assert_eq!(history.ask_judge("owner"), Ok(()));
    assert_eq!(history.ask_judge("learning"), Ok(()));

    // An allocator that was told of every list goes on.
    let mut history = History::new(SOON);
    history.events.retain(|event| event.at < MOVE * SECOND);
    history.refresh(MOVE, 0, 0, 50);
    assert_eq!(history.ask_judge("owner"), Ok(()));
    assert!(!history.reaches(moves::AWAY_AND_BACK));
}
