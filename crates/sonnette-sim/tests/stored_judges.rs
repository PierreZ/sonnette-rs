//! The judges and the moves with stored leases, on histories written by hand: for
//! each rule, one that is accepted and one that is refused.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;
use std::time::Duration;

use sonnette::NanosDuration;
use sonnette_sim::event::{Event, Key, Member, Mode, SaveOutcome, What};
use sonnette_sim::judge;
use sonnette_sim::moves::{self, reached};
use sonnette_sim::oracle::Rule;
use sonnette_sim::ring::{PlannedList, RingPlan};
use sonnette_sim::storage::StoragePlan;
use sonnette_sim::workload::{Plan, PlannedResource, TenantWeights};

const SECOND: u64 = 1_000_000_000;
/// In seconds. Learning mode is as long as a lease.
const LEASE: u64 = 20;
const REFRESH: u64 = 5;
/// From then on the resource is settled: three leases on the slowest clock.
const SETTLED: u64 = 64;
const BOOTED: What = What::AllocatorBooted { allocator: 0 };
const STOPPED: What = What::AllocatorStopped { allocator: 0 };

/// Client `client` works for the tenant of the same number.
fn key(client: u64) -> Key {
    Key {
        client,
        tenant: client,
        resource: 0,
    }
}

/// A run written by hand, in seconds, with one resource of 100. The allocator that
/// acts is the one that loaded last.
#[derive(Clone)]
struct History {
    events: Vec<Event>,
    capacity: u64,
    allocator: u64,
    /// In the books of the allocator, and in the storage.
    books: BTreeMap<u64, u64>,
    seq: u64,
    term: u64,
    has_ring: bool,
}

impl History {
    /// An allocator that has just loaded from an empty storage, so it learns.
    fn new() -> Self {
        let mut history = Self {
            events: Vec::new(),
            capacity: 100,
            allocator: 0,
            books: BTreeMap::new(),
            seq: 0,
            term: 0,
            has_ring: false,
        };
        history.at(0, BOOTED);
        for client in 0..2 {
            history.at(0, What::ClientBooted { client });
        }
        history.load(0, 0, 0, false);
        history
    }

    /// The first allocator has learned and is settled. Each client has 50.
    fn settled() -> Self {
        let mut history = Self::new();
        for time in (0..=LEASE + 10).step_by(5) {
            for client in 0..2 {
                history.refresh(time, client, if time > LEASE { 50 } else { 0 });
            }
        }
        for client in 0..2 {
            history.refresh(SETTLED, client, 50);
        }
        history
    }

    fn at(&mut self, time: u64, what: What) -> &mut Self {
        let at = time * SECOND;
        self.events.push(Event { at, what });
        self
    }

    /// `allocator` loads what is in `books`, with a list of `version`.
    fn load(&mut self, time: u64, allocator: u64, version: u64, complete: bool) -> &mut Self {
        self.allocator = allocator;
        self.term += 1;
        for (client, capacity) in self.books.clone() {
            let key = key(client);
            let loaded = What::LeaseLoaded {
                allocator,
                key,
                capacity,
            };
            self.at(time, loaded);
        }
        let loaded = What::ResourceLoaded {
            allocator,
            resource: 0,
            term: self.term,
            version,
            complete,
        };
        let configured = What::ResourceConfigured {
            allocator,
            resource: 0,
            capacity: self.capacity,
            lease_length: LEASE * SECOND,
            refresh_interval: REFRESH * SECOND,
            learning_mode_duration: LEASE * SECOND,
        };
        self.at(time, loaded).at(time, configured)
    }

    /// The process starts again, and loads.
    fn restart(&mut self, time: u64, complete: bool) -> &mut Self {
        self.at(time, STOPPED).at(time, BOOTED);
        self.load(time, 0, 0, complete)
    }

    /// The decision, which is not saved yet.
    fn decide(&mut self, time: u64, client: u64, capacity: u64, learning: bool) -> &mut Self {
        self.seq += 1;
        let (allocator, seq) = (self.allocator, self.seq);
        let sent = What::RequestSent {
            client,
            seq,
            allocator,
        };
        let has = self.books.insert(client, capacity);
        let granted = What::Granted {
            allocator,
            key: key(client),
            seq,
            wants: 100,
            has: has.or(Some(capacity)).filter(|_| learning).or(has),
            capacity,
            lease_length: LEASE * SECOND,
            refresh_interval: REFRESH * SECOND,
            safe_capacity: None,
            learning,
            books: self.books.values().copied().map(u128::from).sum(),
        };
        self.at(time, sent)
            .at(time, granted)
            .at(time, What::SaveStarted { allocator })
    }

    fn save(&mut self, time: u64, outcome: SaveOutcome) -> &mut Self {
        let allocator = self.allocator;
        self.at(time, What::SaveEnded { allocator, outcome })
    }

    fn sent(&mut self, time: u64, client: u64) -> &mut Self {
        let (allocator, seq) = (self.allocator, self.seq);
        let sent = What::ResponseSent {
            allocator,
            client,
            seq,
        };
        self.at(time, sent)
    }

    fn withheld(&mut self, time: u64, client: u64) -> &mut Self {
        let (allocator, seq) = (self.allocator, self.seq);
        let withheld = What::ResponseWithheld {
            allocator,
            client,
            seq,
        };
        self.at(time, withheld)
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

    /// A whole refresh.
    fn refresh(&mut self, time: u64, client: u64, gets: u64) -> &mut Self {
        self.decide(time, client, gets, time <= LEASE)
            .save(time, SaveOutcome::Saved)
            .sent(time, client)
            .apply(time, client, gets)
    }

    fn free(&mut self, time: u64, client: u64, released: bool) -> &mut Self {
        self.books.remove(&client);
        let freed = What::Freed {
            allocator: self.allocator,
            key: key(client),
            released,
            books: self.books.values().copied().map(u128::from).sum(),
        };
        self.at(time, freed)
    }

    fn works(&mut self, time: u64, client: u64) -> &mut Self {
        let admitted = What::Admitted {
            key: key(client),
            amount: 1,
            leased: true,
        };
        self.at(time, admitted)
    }

    fn plan(&self) -> Plan {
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
        let ring = RingPlan {
            keys: BTreeMap::from([(0, 0)]),
            lists: vec![list(0), list(1)],
            off: Vec::new(),
        };
        Plan {
            resources: BTreeMap::from([(0, planned)]),
            machines: BTreeMap::new(),
            weights: TenantWeights((0..2).map(|it| (it, NonZeroU64::MIN)).collect()),
            modes: (0..2).map(|it| (it, Mode::Pessimistic)).collect(),
            demand: BTreeMap::new(),
            script: Vec::new(),
            faults: Duration::ZERO,
            ring: self.has_ring.then_some(ring),
            storage: Some(StoragePlan::sound()),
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

    #[track_caller]
    fn refused_by(&self, name: &str, why: &str) {
        let error = self.ask(name).expect_err("the judge accepts it");
        assert!(error.contains(why), "{error}");
    }

    fn reached(&self) -> BTreeSet<&'static str> {
        reached(&self.events, &self.plan())
    }
}

#[test]
fn a_restart_with_complete_leases_is_accepted() {
    let mut history = History::settled();
    history.restart(65, true);
    for time in [66, 71, 76] {
        history.refresh(time, 0, 50).refresh(time, 1, 50);
        history.works(time, 0);
    }
    for judge in ["books", "lease", "learning", "owner"] {
        history.accepted_by(judge);
    }
}

// books

const UNKNOWN: &str = "in the storage, which no owner decided";

#[test]
fn a_load_has_what_was_answered() {
    let with = |books: &[(u64, u64)]| {
        let mut history = History::settled();
        history.books = books.iter().copied().collect();
        history.restart(65, true);
        history
    };
    with(&[(0, 50), (1, 50)]).accepted_by("books");
    with(&[(0, 50)]).refused_by("books", UNKNOWN);
    with(&[(0, 50), (1, 49)]).refused_by("books", UNKNOWN);
    with(&[(0, 50), (1, 50), (2, 0)]).refused_by("books", UNKNOWN);
}

/// Nobody knows if a save that failed was written. Once a later one is answered, it
/// was.
#[test]
fn a_load_can_have_what_was_decided_later() {
    let failed = SaveOutcome::Failed { is_written: false };
    let mut history = History::settled();
    history.decide(65, 0, 40, false).save(65, failed);
    history.withheld(65, 0);
    for (has, is_answered, is_known) in [
        (50, false, true),
        (40, false, true),
        (45, false, false),
        (50, true, false),
        (40, true, true),
    ] {
        let mut history = history.clone();
        if is_answered {
            history.refresh(66, 0, 40);
        }
        history.books.insert(0, has);
        history.restart(67, true);
        if is_known {
            history.accepted_by("books");
        } else {
            history.refused_by("books", UNKNOWN);
        }
    }
}

#[test]
fn a_load_has_no_lease_that_was_freed() {
    let mut history = History::settled();
    history.free(65, 0, false).refresh(66, 1, 50);
    // The answer was about the same resource, so the end of the lease is saved.
    history.clone().restart(67, true).accepted_by("books");
    history.books.insert(0, 50);
    history.restart(67, true).refused_by("books", UNKNOWN);
}

#[test]
fn what_was_settled_stays_settled() {
    let mut history = History::settled();
    let last = history.events.len() - 2 * 6;
    history.events.truncate(last);
    // Just before that, the books are above the capacity, for whatever reason.
    history.decide(SETTLED - 1, 0, 60, true);
    history.save(SETTLED - 1, SaveOutcome::Saved);
    history.accepted_by("books");
    let mut early = history.clone();
    early.restart(65, true).accepted_by("books");
    // After a restart, a save is about other resources until this one is loaded.
    let mut other = history.clone();
    other.at(SETTLED - 1, STOPPED).at(SETTLED - 1, BOOTED);
    other.at(SETTLED, What::SaveStarted { allocator: 0 });
    other.save(SETTLED, SaveOutcome::Saved);
    other.load(65, 0, 0, true).accepted_by("books");
    // They are saved once more when it is settled.
    history.at(SETTLED, What::SaveStarted { allocator: 0 });
    history.save(SETTLED, SaveOutcome::Saved);
    let mut unsettled = history.clone();
    history.restart(65, true);
    history.refused_by("books", "a settled resource with books of 110");
    // An incomplete load starts all over.
    unsettled.restart(65, false).accepted_by("books");
}

/// The books of the storage are from before the resource was settled.
#[test]
fn what_was_saved_too_early_is_not_settled() {
    let mut history = History::new();
    history.refresh(1, 0, 60).refresh(1, 1, 50);
    history.restart(70, true).accepted_by("books");
    // And two leases later it is.
    history.decide(112, 0, 60, true).accepted_by("books");
    history.decide(113, 0, 60, true);
    history.refused_by("books", "a settled resource are above 100");
}

/// The allocator did not run when the capacity went down.
#[test]
fn a_load_with_less_capacity_is_not_settled() {
    let mut history = History::settled();
    history.capacity = 30;
    history.restart(65, true).accepted_by("books");
}

// lease

#[test]
fn a_client_gets_only_what_left_the_allocator() {
    let why = "nobody granted this lease";
    let mut history = History::settled();
    history.decide(65, 0, 40, false);
    history.clone().apply(66, 0, 40).refused_by("lease", why);
    let mut sent = history.clone();
    sent.save(65, SaveOutcome::Saved).sent(65, 0);
    sent.apply(65, 0, 40).accepted_by("lease");
    let mut withheld = history.clone();
    withheld.withheld(65, 0).sent(65, 0).apply(66, 0, 40);
    withheld.refused_by("lease", why);
    // Its response is about another resource by now.
    let given_up = What::ResourceGivenUp {
        allocator: 0,
        resource: 0,
    };
    history.at(65, given_up).sent(65, 0).apply(66, 0, 40);
    history.refused_by("lease", why);
}

/// A storage that says that its leases are complete, and has lost one.
#[test]
fn no_work_on_a_lease_that_a_new_owner_does_not_know() {
    let mut history = History::settled();
    history
        .clone()
        .restart(65, true)
        .works(66, 0)
        .accepted_by("lease");
    history.books.remove(&0);
    history.restart(65, true).works(66, 1).accepted_by("lease");
    history
        .works(66, 0)
        .refused_by("lease", "the new owner does not count");
}

#[test]
fn no_work_on_a_lease_that_a_new_owner_freed() {
    let mut history = History::settled();
    history.has_ring = true;
    history.load(65, 1, 2, true).works(66, 0);
    history.accepted_by("lease");
    history.clone().free(67, 1, false).works(68, 0);
    history
        .free(67, 0, false)
        .works(68, 0)
        .refused_by("lease", "the new owner does not count");
}

/// The client left and came back, and its release arrived last (OQ-S27).
#[test]
fn a_late_release_is_no_lost_lease() {
    let mut history = History::settled();
    history.free(65, 0, true).refresh(65, 1, 50);
    history.restart(66, true).works(67, 0);
    history.accepted_by("lease");
}

// learning

#[test]
fn a_load_is_complete_only_after_learning_mode() {
    let why = "complete before a learning mode was over";
    let mut history = History::new();
    history.refresh(1, 0, 50);
    history
        .clone()
        .restart(19, true)
        .refused_by("learning", why);
    history.clone().restart(22, true).accepted_by("learning");
    // The learning mode of the last load counts.
    history.restart(10, false);
    history
        .clone()
        .restart(22, true)
        .refused_by("learning", why);
    history.restart(32, true).accepted_by("learning");
}

#[test]
fn nobody_learned_before_the_first_load() {
    let mut history = History::new();
    history.events.retain(|event| {
        let what = event.what;
        !matches!(
            what,
            What::ResourceLoaded { .. } | What::ResourceConfigured { .. }
        )
    });
    history.load(30, 0, 0, true);
    history.refused_by("learning", "complete before a learning mode was over");
}

#[test]
fn only_a_complete_load_has_no_learning_mode() {
    let mut history = History::settled();
    history.clone().restart(65, true).refresh(66, 0, 50);
    let mut learns = history.clone();
    learns.restart(65, true).decide(66, 0, 50, true);
    learns.refused_by("learning", "learning mode lasts too long");
    let mut learns = history.clone();
    learns.restart(65, false).decide(66, 0, 50, true);
    learns.accepted_by("learning");
    history.restart(65, false).refresh(66, 0, 50);
    history.refused_by("learning", "learning mode ended too early");
}

// fair

/// The shares are judged after three rounds with an owner that has loaded.
#[test]
fn the_shares_wait_for_the_load() {
    let mut history = History::settled();
    for client in 0..2 {
        let (key, wants) = (key(client), Some(100));
        history.events.insert(
            0,
            Event {
                at: 0,
                what: What::DemandChanged { key, wants },
            },
        );
    }
    // Nobody asks in time here, and the judge says so before anything else.
    history
        .events
        .retain(|event| !matches!(event.what, What::RequestSent { .. }));
    let rounds = |history: &mut History, from: u64, last: u64| {
        for time in [from, from + 5, from + 10] {
            history.refresh(time, 0, 50).refresh(time, 1, 50);
        }
        history.refresh(from + 15, 0, last);
    };
    let mut good = history.clone();
    rounds(&mut good, 65, 50);
    good.accepted_by("fair");
    let mut wrong = history.clone();
    rounds(&mut wrong, 65, 20);
    wrong.refused_by("fair", "its share is 49");
    // The rounds before a load do not count, and the ones after a complete one do
    // at once.
    let mut early = history.clone();
    rounds(&mut early, 65, 50);
    early.restart(81, true).refresh(82, 0, 20);
    early.accepted_by("fair");
    let mut late = history.clone();
    late.restart(65, true);
    rounds(&mut late, 66, 20);
    late.refused_by("fair", "its share is 49");
    let mut learns = history;
    learns.restart(65, false);
    rounds(&mut learns, 66, 20);
    learns.accepted_by("fair");
}

// owner and move

/// Allocator 1 has a newer list from 70 s on, and allocator 0 not yet.
fn on_a_ring() -> History {
    let mut history = History::settled();
    history.has_ring = true;
    let mut start = vec![What::ListPublished { version: 1 }];
    let members = [
        Member::Allocator(0),
        Member::Allocator(1),
        Member::Client(0),
        Member::Client(1),
    ];
    start.extend(members.map(|member| What::ListSeen { member, version: 1 }));
    let start = start.into_iter().map(|what| Event { at: 0, what });
    // After the boots.
    history.events.splice(3..3, start);
    history.events.insert(
        1,
        Event {
            at: 0,
            what: What::AllocatorBooted { allocator: 1 },
        },
    );
    for event in &mut history.events {
        if let What::ResourceLoaded { version, .. } = &mut event.what {
            *version = 1;
        }
    }
    history.at(70, What::ListPublished { version: 2 });
    let member = Member::Allocator(1);
    history.at(70, What::ListSeen { member, version: 2 });
    history
}

#[test]
fn a_replaced_owner_answers_nothing() {
    let mut history = on_a_ring();
    history.decide(70, 0, 50, false);
    let mut before = history.clone();
    // It was saved before the load, and is on its way.
    before.load(71, 1, 2, true);
    before.allocator = 0;
    before.sent(72, 0).accepted_by("owner");
    history.load(71, 1, 2, true);
    history.allocator = 0;
    history.decide(72, 0, 50, false).accepted_by("owner");
    let given_up = What::ResourceGivenUp {
        allocator: 0,
        resource: 0,
    };
    let mut lost = history.clone();
    lost.at(72, given_up).sent(72, 0).accepted_by("owner");
    history
        .sent(72, 0)
        .refused_by("owner", "which another one has loaded");
}

/// It took over first, and its load is over last.
#[test]
fn a_load_that_is_overtaken_is_not_the_owner() {
    let mut history = on_a_ring();
    history.at(70, STOPPED).at(70, BOOTED);
    let member = Member::Allocator(0);
    history.at(70, What::ListSeen { member, version: 1 });
    let term = history.term;
    history.term += 1;
    history.load(71, 1, 2, true);
    history.term = term;
    history.load(72, 0, 1, true).decide(72, 0, 50, false);
    for judge in ["owner", "books", "learning"] {
        history.accepted_by(judge);
    }
    history
        .sent(72, 0)
        .refused_by("owner", "which another one has loaded");
}

#[test]
fn a_load_with_an_older_list_is_refused() {
    let mut history = on_a_ring();
    history.load(71, 1, 2, true);
    let mut same = history.clone();
    same.load(72, 1, 2, true).accepted_by("owner");
    history
        .load(72, 0, 1, true)
        .refused_by("owner", "an older list than that of version 2");
}

/// The list takes 40 s, far more than the safe time. Client 0 is with the new owner,
/// and client 1 still with the old one.
#[test]
fn a_slow_list_puts_nothing_out_twice() {
    let run = |gets: u64, is_stored: bool| {
        let mut history = on_a_ring();
        // Learning mode, two more leases, and the wait of a client after failures.
        let late = 90 * SECOND;
        for event in &mut history.events {
            if event.at >= 70 * SECOND {
                event.at += late;
            }
        }
        history.load(160, 1, 2, true);
        let see = |client| What::ListSeen {
            member: Member::Client(client),
            version: 2,
        };
        history.at(160, see(0)).refresh(161, 0, gets);
        history.at(200, see(1));
        let mut plan = history.plan();
        if !is_stored {
            plan.storage = None;
        }
        let judge = judge::ALL.iter().find(|judge| judge.name == "move");
        (judge.expect("there is such a judge").check)(&history.events, &plan)
    };
    assert_eq!(run(50, true), Ok(()));
    let error = run(100, true).unwrap_err();
    assert!(error.contains("is out twice"), "{error}");
    // Without a storage the design promises nothing here.
    assert_eq!(run(100, false), Ok(()));
}

// moves

#[test]
fn a_run_with_a_storage_has_its_moves() {
    let mut history = History::settled();
    let has = |history: &History, name: &str| history.reached().contains(name);
    assert!(has(&history, moves::STORED));
    for name in [
        moves::RESTARTED_COMPLETE,
        moves::RESTARTED_SAVING,
        moves::SAVE_WRITTEN,
        moves::SAVE_NOT_WRITTEN,
        moves::TAKEN_OVER,
    ] {
        assert!(!has(&history, name), "{name}");
    }

    let mut learns = history.clone();
    learns.restart(65, false);
    assert!(!has(&learns, moves::RESTARTED_COMPLETE));
    let mut complete = history.clone();
    complete.restart(65, true);
    assert!(has(&complete, moves::RESTARTED_COMPLETE));
    assert!(!has(&complete, moves::RESTARTED_SAVING));
    // It has no learning mode to restart in.
    complete.restart(66, true);
    assert!(!has(&complete, moves::RESTARTED_LEARNING));

    let mut cut_off = history.clone();
    cut_off.decide(65, 0, 50, false).at(66, STOPPED);
    // The end of the run stops it too.
    assert!(!has(&cut_off, moves::RESTARTED_SAVING));
    cut_off.at(67, BOOTED);
    assert!(has(&cut_off, moves::RESTARTED_SAVING));

    for (is_written, name) in [
        (true, moves::SAVE_WRITTEN),
        (false, moves::SAVE_NOT_WRITTEN),
    ] {
        let mut failed = history.clone();
        failed.decide(65, 0, 50, false);
        failed.save(65, SaveOutcome::Failed { is_written });
        assert!(has(&failed, name));
    }

    // The network did not lose what never left.
    history.decide(65, 0, 50, false).withheld(65, 0);
    assert!(has(&history, "response withheld"));
    history.refresh(70, 0, 50);
    assert!(!has(&history, moves::RESPONSE_LOST));

    let mut moved = on_a_ring();
    moved.load(71, 1, 2, true);
    assert!(has(&moved, moves::TAKEN_OVER));
    let (allocator, resource) = (0, 0);
    moved.at(
        72,
        What::ResourceLost {
            allocator,
            resource,
        },
    );
    assert!(has(&moved, moves::LOST));
}
