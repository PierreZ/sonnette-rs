//! One test per rule and outcome.

use crate::harness::*;
use sonnette::prelude::*;
use sonnette::{
    Drf, LeaseChange, LeaseStorage, Loaded, MemoryStorage, ParentLease, SavedLease, StoredAllocator,
};
use std::num::NonZeroU64;
use std::rc::Rc;

/// An allocator that was created at the time zero, with these resources of
/// capacity 100, which are not loaded.
fn allocator(storage: &Rc<Scripted>, resources: &[char]) -> Tested {
    let mut allocator = StoredAllocator::new(at(0), EqualWeights, Rc::clone(storage));
    for resource in resources {
        allocator.set_resource(at(0), *resource, config(100));
    }
    allocator
}

/// The same, loaded at `second`.
fn loaded(storage: &Rc<Scripted>, resources: &[char], second: u64) -> Tested {
    let mut allocator = allocator(storage, resources);
    for resource in resources {
        assert_eq!(now(allocator.load(|| at(second), resource)), Ok(true));
    }
    allocator
}

/// A storage whose resources are complete, with no lease.
fn complete(resources: &[char]) -> Rc<Scripted> {
    let storage = Rc::new(Scripted::default());
    let mut allocator = loaded(&storage, resources, 0);
    assert_eq!(now(allocator.on_tick(at(LEASE + 1))), Ok(()));
    storage.take_saves();
    storage
}

/// One request for `'r'`. `None` when there is no response.
fn ask(
    allocator: &mut Tested,
    second: u64,
    client: u8,
    wants: u64,
    has: Option<u64>,
) -> Option<u64> {
    let request = request(client, &[('r', wants, has)]);
    let answer = now(allocator.on_request(at(second), &request)).ok()?;
    Some(answer.grants.first().expect("it is served").capacity)
}

fn learns(allocator: &Tested, second: u64, resource: char) -> bool {
    let status = allocator.allocator().status(at(second), &resource);
    status.expect("it is served").in_learning_mode
}

fn saved(client: u8, has: u64) -> (char, SavedLease<u8, u8>) {
    let lease = SavedLease {
        tenant: client,
        client,
        has,
        wants: 100,
        clients: NonZeroU64::MIN,
        lease_length: NanosDuration::from_secs(LEASE),
    };
    ('r', lease)
}

// Rules 1 and 2: save, then answer.

#[test]
fn a_response_leaves_after_its_changes_are_saved() {
    let storage = complete(&['r']);
    let mut allocator = loaded(&storage, &['r'], 100);
    assert_eq!(ask(&mut allocator, 101, 1, 80, None), Some(80));
    assert_eq!(storage.has('r', 1, 1), Some(80));
    assert_eq!(storage.take_saves()[0].len(), 1);

    // The same again writes nothing, also much later.
    for second in [110, 126, 142, 190] {
        assert_eq!(ask(&mut allocator, second, 1, 80, Some(80)), Some(80));
    }
    assert_eq!(storage.take_saves(), [vec![], vec![], vec![], vec![]]);
}

#[test]
fn a_batch_is_one_save() {
    let storage = complete(&['r', 's']);
    let mut allocator = loaded(&storage, &['r', 's'], 100);
    let requests = [
        request(1, &[('r', 30, None), ('s', 100, None)]),
        request(2, &[('r', 30, None)]),
    ];
    let answers = now(allocator.on_requests(at(101), &requests)).expect("it works");
    let answers: Vec<_> = answers.iter().map(grants).collect();
    assert_eq!(answers, [vec![('r', 30), ('s', 100)], vec![('r', 30)]]);
    let saves = storage.take_saves();
    assert_eq!((saves.len(), saves[0].len()), (1, 3));
}

#[test]
fn an_error_withholds_and_the_next_save_has_everything() {
    let storage = complete(&['r']);
    let mut allocator = loaded(&storage, &['r'], 100);
    storage.next(Fate::Fails { written: false });
    assert_eq!(ask(&mut allocator, 101, 1, 80, None), None);
    // Dropped in the middle: the same.
    storage.next(Fate::Hangs { written: false });
    let second = request(2, &[('r', 10, None)]);
    assert!(once(allocator.on_request(at(102), &second)).is_none());
    assert_eq!(storage.memory.leases(&'r'), []);

    // The books say that nothing changes, and yet it is saved.
    assert_eq!(ask(&mut allocator, 103, 1, 80, None), Some(80));
    assert_eq!(storage.has('r', 1, 1), Some(80));
    assert_eq!(storage.has('r', 2, 2), Some(10));
}

#[test]
fn only_the_latest_change_of_a_lease_is_saved() {
    let storage = complete(&['r']);
    let mut allocator = loaded(&storage, &['r'], 100);
    for wants in [80, 70, 60] {
        storage.next(Fate::Fails { written: false });
        assert_eq!(ask(&mut allocator, 101, 1, wants, None), None);
    }
    let (client, resources) = (1, vec![(1, 'r')]);
    allocator.on_release(at(102), &Release { client, resources });
    storage.take_saves();
    assert_eq!(now(allocator.on_tick(at(103))), Ok(()));
    let gone = LeaseChange::Gone {
        resource: 'r',
        tenant: 1,
        client: 1,
    };
    assert_eq!(storage.take_saves(), [vec![gone]]);
    // Nothing is left to save, so nothing asks the storage.
    assert_eq!(now(allocator.on_tick(at(104))), Ok(()));
    assert_eq!(storage.take_saves(), Vec::<Vec<_>>::new());
}

#[test]
fn a_release_is_saved_before_the_next_response() {
    let storage = complete(&['r']);
    let mut allocator = loaded(&storage, &['r'], 100);
    ask(&mut allocator, 101, 1, 100, None);
    let (client, resources) = (1, vec![(1, 'r')]);
    allocator.on_release(at(102), &Release { client, resources });
    assert_eq!(storage.has('r', 1, 1), Some(100));
    assert_eq!(ask(&mut allocator, 103, 2, 100, None), Some(100));
    assert_eq!(storage.has('r', 1, 1), None);
}

// Rule 4: when learning mode is skipped.

#[test]
fn the_first_start_learns_whatever_the_configuration() {
    let storage = Rc::new(Scripted::default());
    let mut allocator = loaded(&storage, &['r'], 1000);
    assert_eq!(ask(&mut allocator, 1000, 1, 80, None), Some(0));
    assert_eq!(ask(&mut allocator, 1000 + LEASE, 1, 80, None), Some(0));
    assert_eq!(ask(&mut allocator, 1001 + LEASE, 1, 80, None), Some(80));
}

#[test]
fn a_restart_with_complete_leases_does_not_learn() {
    let storage = complete(&['r']);
    let mut first = loaded(&storage, &['r'], 100);
    ask(&mut first, 101, 1, 70, None);
    drop(first);
    let mut second = loaded(&storage, &['r'], 110);
    assert!(!learns(&second, 110, 'r'));
    // At once, and only what the first one has not granted.
    assert_eq!(ask(&mut second, 110, 2, 100, None), Some(30));
}

#[test]
fn a_restart_in_learning_mode_learns_again() {
    let storage = Rc::new(Scripted::default());
    let mut first = loaded(&storage, &['r'], 0);
    assert_eq!(ask(&mut first, 10, 1, 70, Some(70)), Some(70));
    drop(first);
    let mut second = loaded(&storage, &['r'], 50);
    assert_eq!(ask(&mut second, 50 + LEASE, 2, 100, None), Some(0));
    // It has not heard client 1, whose saved lease counts from the load.
    assert_eq!(ask(&mut second, 51 + LEASE, 2, 100, None), Some(100));
}

#[test]
fn the_marks_can_be_ignored() {
    let storage = complete(&['r']);
    let mut allocator = StoredAllocator::new(at(0), EqualWeights, Rc::clone(&storage));
    allocator = allocator.ignoring_marks();
    allocator.set_resource(at(0), 'r', config(100));
    assert_eq!(now(allocator.load(|| at(100), &'r')), Ok(true));
    assert!(learns(&allocator, 100, 'r'));
    // A crash after its first answer learns again, without the option.
    assert_eq!(ask(&mut allocator, 101, 1, 80, None), Some(0));
    assert!(learns(&loaded(&storage, &['r'], 102), 102, 'r'));
}

#[test]
fn a_resource_that_is_removed_starts_from_nothing() {
    let storage = complete(&['r', 's']);
    let mut allocator = loaded(&storage, &['r', 's'], 100);
    ask(&mut allocator, 101, 1, 70, None);
    allocator.remove_resource(&'r');
    assert!(!allocator.is_served(&'r'));
    assert_eq!(allocator.loads(), []);
    storage.next(Fate::Fails { written: false });
    assert_eq!(now(allocator.on_tick(at(102))), Err(Broken));
    assert_eq!(now(allocator.on_tick(at(103))), Ok(()));
    assert_eq!(storage.memory.leases(&'r'), []);
    storage.take_saves();
    assert_eq!(now(allocator.on_tick(at(104))), Ok(()));
    assert_eq!(storage.take_saves(), Vec::<Vec<_>>::new());

    allocator.set_resource(at(105), 'r', config(100));
    assert_eq!(now(allocator.load(|| at(105), &'r')), Ok(true));
    assert!(learns(&allocator, 105, 'r'));
    assert!(!learns(&allocator, 105, 's'));
}

// Rule 5: one owner per resource.

#[test]
fn an_owner_that_loses_one_resource_answers_for_the_others() {
    let storage = complete(&['r', 's']);
    let mut old = loaded(&storage, &['r', 's'], 100);
    let both = request(1, &[('r', 40, None), ('s', 40, None)]);
    let answer = now(old.on_request(at(101), &both)).expect("it works");
    assert_eq!(grants(&answer), [('r', 40), ('s', 40)]);

    let mut new = loaded(&storage, &['r'], 102);
    // Nothing changes, so only the check can tell.
    let answer = now(old.on_request(at(103), &both)).expect("it works");
    assert_eq!(grants(&answer), [('s', 40)]);
    assert!(!old.is_served(&'r') && old.is_served(&'s'));
    assert_eq!(ask(&mut new, 104, 2, 100, None), Some(60));

    // It does not take it back with the same list.
    assert_eq!(old.loads(), []);
    assert_eq!(now(old.load(|| at(105), &'r')), Ok(false));
    assert_eq!(ask(&mut new, 106, 2, 60, None), Some(60));
    old.set_list_version(1);
    assert_eq!(old.loads().len(), 1);
    assert_eq!(now(old.load(|| at(107), &'r')), Ok(true));
    assert_eq!(ask(&mut old, 108, 3, 100, None), Some(0));
}

#[test]
fn a_takeover_between_the_decision_and_its_save_wins() {
    let storage = complete(&['r', 's']);
    let mut old = loaded(&storage, &['r', 's'], 100);
    let mut new = allocator(&storage, &['r']);
    let load = new.begin_load(&'r').expect("it is not loaded");
    *storage.intruder.borrow_mut() = Some(load.clone());
    let both = request(1, &[('r', 40, None), ('s', 40, None)]);
    let answer = now(old.on_request(at(101), &both)).expect("it works");
    assert_eq!(grants(&answer), [('s', 40)]);
    assert_eq!(storage.has('r', 1, 1), None);
    assert_eq!(storage.has('s', 1, 1), Some(40));
    let loaded = storage.intruded.take().expect("it loaded");
    assert!(new.finish_load(at(101), &load, loaded));
    assert_eq!(ask(&mut new, 102, 2, 100, None), Some(100));
}

#[test]
fn an_older_list_does_not_start() {
    let storage = complete(&['r']);
    let mut new = allocator(&storage, &['r']);
    new.set_list_version(3);
    assert_eq!(now(new.load(|| at(100), &'r')), Ok(true));
    let mut old = allocator(&storage, &['r']);
    old.set_list_version(2);
    // The version never goes down.
    old.set_list_version(1);
    assert_eq!(old.loads()[0].version, 2);
    assert_eq!(now(old.load(|| at(101), &'r')), Ok(false));
    assert_eq!(ask(&mut new, 102, 1, 80, None), Some(80));
}

/// It did not see the list in which another one was the owner.
#[test]
fn an_owner_that_skipped_a_list_loads_again() {
    let storage = complete(&['r']);
    let mut old = loaded(&storage, &['r'], 100);
    let mut new = allocator(&storage, &['r']);
    new.set_list_version(1);
    assert_eq!(now(new.load(|| at(101), &'r')), Ok(true));
    assert_eq!(ask(&mut new, 102, 1, 80, None), Some(80));

    old.set_list_version(2);
    assert_eq!(old.loads(), []);
    let answer = now(old.on_request(at(103), &request(2, &[('r', 100, None)])));
    assert_eq!(answer.expect("it works").grants, []);
    assert_eq!(old.loads().len(), 1);
    assert_eq!(now(old.load(|| at(103), &'r')), Ok(true));
    assert_eq!(ask(&mut old, 104, 2, 100, None), Some(20));
}

#[test]
fn a_resource_that_is_given_up_waits_for_a_newer_list() {
    let storage = complete(&['r']);
    let mut allocator = loaded(&storage, &['r'], 100);
    ask(&mut allocator, 101, 1, 80, None);
    allocator.set_list_version(1);
    let given_up = allocator.give_up(&'r');
    assert_eq!(given_up.len(), 1);
    let nothing = request(1, &[('r', 80, None)]);
    let answer = now(allocator.on_request(at(102), &nothing)).expect("it works");
    assert_eq!(answer.grants, []);
    assert_eq!(allocator.loads(), []);
    // The leases stay in the storage.
    assert_eq!(storage.has('r', 1, 1), Some(80));
    // Added again under the same list, it is still not to be loaded.
    for (resource, config) in given_up {
        allocator.set_resource(at(102), resource, config);
    }
    assert_eq!(allocator.loads(), []);
    allocator.set_list_version(2);
    assert_eq!(now(allocator.load(|| at(103), &'r')), Ok(true));
    assert_eq!(ask(&mut allocator, 104, 2, 100, None), Some(20));
}

/// A list that comes later and still names another owner gives nothing back.
#[test]
fn a_resource_that_is_given_up_is_not_loaded_under_the_lists_that_follow() {
    let storage = complete(&['r', 's']);
    let mut old = loaded(&storage, &['r', 's'], 100);
    let mut new = allocator(&storage, &['r', 's']);
    new.set_list_version(1);
    for resource in ['r', 's'] {
        assert_eq!(now(new.load(|| at(101), &resource)), Ok(true));
    }
    // It learns from the storage that it lost `r`, and from the list the rest.
    let refresh = request(1, &[('r', 80, None)]);
    let answer = now(old.on_request(at(102), &refresh)).expect("it works");
    assert_eq!(answer.grants, []);
    assert!(!old.is_served(&'r') && old.is_served(&'s'));
    old.set_list_version(1);
    for resource in ['r', 's'] {
        assert_eq!(old.give_up(&resource).len(), 1);
        assert_eq!(old.give_up(&resource).len(), 0);
    }
    for version in 1..4 {
        old.set_list_version(version);
        assert_eq!(old.loads(), []);
    }
    assert_eq!(ask(&mut new, 103, 1, 80, None), Some(80));
}

/// `Ring::moves` then has the resource in both, and another allocator may have had it.
#[test]
fn after_a_missed_list_a_resource_is_loaded_again() {
    let storage = complete(&['r']);
    let mut allocator = loaded(&storage, &['r'], 100);
    ask(&mut allocator, 101, 1, 80, None);
    let load = |allocator: &mut Tested| {
        allocator.set_resource(at(102), 'r', config(100));
        assert_eq!(now(allocator.load(|| at(102), &'r')), Ok(true));
    };
    let mut other = self::allocator(&storage, &[]);
    other.set_list_version(1);
    load(&mut other);
    assert_eq!(ask(&mut other, 103, 2, 20, None), Some(20));

    allocator.give_up(&'r');
    allocator.set_list_version(2);
    assert!(!allocator.is_served(&'r'));
    load(&mut allocator);
    // It knows the lease that the other one granted.
    assert_eq!(ask(&mut allocator, 104, 3, 100, None), Some(0));
    let refresh = request(2, &[('r', 20, None)]);
    let answer = now(other.on_request(at(104), &refresh)).expect("it works");
    assert_eq!(answer.grants, []);
}

#[test]
fn a_load_that_is_out_of_date_does_nothing() {
    let storage = complete(&['r', 's']);
    let mut allocator = allocator(&storage, &['r', 's']);
    let load = allocator.begin_load(&'r').expect("it is not loaded");
    let leases = |term| Loaded::Leases {
        term,
        leases: vec![saved(1, 70)],
        complete: true,
        check_validity: NanosDuration(0),
    };
    // Its group changed.
    allocator.set_group(['r', 's'], Box::new(Drf));
    assert!(!allocator.finish_load(at(100), &load, leases(5)));
    allocator.remove_group(&'r');
    // It was given up.
    allocator.give_up(&'r');
    assert!(!allocator.finish_load(at(100), &load, leases(5)));
    allocator.set_resource(at(100), 'r', config(100));
    allocator.set_list_version(1);
    assert!(!allocator.finish_load(at(100), &load, leases(5)));
    // Another one was faster: this one changes nothing.
    assert_eq!(now(allocator.load(|| at(100), &'r')), Ok(true));
    assert!(allocator.finish_load(at(100), &load, leases(5)));
    assert_eq!(ask(&mut allocator, 101, 2, 100, None), Some(100));
}

// Rule 6: what a failed save means. An error is tested above.

/// An answer that is not saved, and then a restart.
fn restart_after_answer_anyway(complete: bool) -> (Option<u64>, Option<u64>) {
    let storage = self::complete(&['r']);
    let mut first = loaded(&storage, &['r'], 100);
    storage.next(Fate::Anyway { written: false });
    // Client 1 may use it until 101 + LEASE.
    assert_eq!(ask(&mut first, 101, 1, 100, None), Some(100));
    drop(first);
    storage.next_load(Ok(Loaded::Leases {
        term: 7,
        leases: Vec::new(),
        complete,
        check_validity: NanosDuration(0),
    }));
    let mut second = loaded(&storage, &['r'], 102);
    storage.next(Fate::Anyway { written: false });
    let at_once = ask(&mut second, 102, 2, 100, None);
    storage.next(Fate::Anyway { written: false });
    (at_once, ask(&mut second, 103 + LEASE, 2, 100, None))
}

#[test]
fn an_answer_that_was_not_saved_can_be_granted_twice_after_a_restart() {
    // Twice the capacity, until the lease of client 1 ends: less than one lease
    // length after the restart.
    assert_eq!(restart_after_answer_anyway(true), (Some(100), Some(100)));
    // Not if the storage says that the leases are not complete.
    assert_eq!(restart_after_answer_anyway(false), (Some(0), Some(100)));
}

#[test]
fn what_was_answered_anyway_is_saved_later() {
    let storage = complete(&['r']);
    let mut allocator = loaded(&storage, &['r'], 100);
    storage.next(Fate::Anyway { written: false });
    assert_eq!(ask(&mut allocator, 101, 1, 80, None), Some(80));
    assert_eq!(storage.has('r', 1, 1), None);
    assert_eq!(ask(&mut allocator, 102, 2, 10, None), Some(10));
    assert_eq!(storage.has('r', 1, 1), Some(80));
    // The storage is asked again each time.
    storage.next(Fate::Fails { written: false });
    assert_eq!(ask(&mut allocator, 103, 1, 80, None), None);
}

// Rule 7: how a resource starts. Leases, complete and not, are tested above.

#[test]
fn a_resource_that_is_not_loaded_gets_no_grant() {
    let storage = complete(&['r', 's']);
    storage.next_load(Err(Broken));
    storage.next_load(Ok(Loaded::NotYet));
    let mut allocator = allocator(&storage, &['r', 's']);
    assert_eq!(now(allocator.load(|| at(100), &'r')), Err(Broken));
    assert_eq!(now(allocator.load(|| at(100), &'r')), Ok(false));
    assert_eq!(now(allocator.load(|| at(100), &'s')), Ok(true));

    let mut client = Client::new(1, ClientConfig::default());
    client.add(at(100), 1, 'r', 30);
    client.add(at(100), 1, 's', 30);
    let request = client.poll(at(100)).expect("it is due");
    let answer = now(allocator.on_request(at(100), &request)).expect("it works");
    assert_eq!(grants(&answer), [('s', 30)]);
    client.on_response(at(100), &answer);
    assert_eq!(client.lease(at(100), &1, &'r'), None);

    let loads = allocator.loads();
    assert_eq!(loads.len(), 1);
    assert_eq!(loads[0].resources, ['r']);
    assert_eq!(now(allocator.load(|| at(101), &'r')), Ok(true));
    let request = client.poll(at(116)).expect("it is due");
    let answer = now(allocator.on_request(at(116), &request)).expect("it works");
    client.on_response(at(116), &answer);
    let lease = client.lease(at(116), &1, &'r').expect("it has one");

    // The allocator restarts, and `r` is not loaded: the client keeps its lease.
    let mut next = self::allocator(&storage, &['r', 's']);
    assert_eq!(now(next.load(|| at(120), &'s')), Ok(true));
    let request = client.poll(at(132)).expect("it is due");
    let answer = now(next.on_request(at(132), &request)).expect("it works");
    assert_eq!(grants(&answer), [('s', 30)]);
    client.on_response(at(132), &answer);
    assert_eq!(client.lease(at(132), &1, &'r'), Some(lease));
}

#[test]
fn a_load_runs_while_the_others_are_answered() {
    let storage = complete(&['r', 's']);
    let mut allocator = allocator(&storage, &['r', 's']);
    assert_eq!(now(allocator.load(|| at(100), &'r')), Ok(true));
    let load = allocator.begin_load(&'s').expect("it is not loaded");
    let loaded = now(storage.load_now(&load));
    assert_eq!(ask(&mut allocator, 105, 1, 80, None), Some(80));
    assert!(allocator.finish_load(at(110), &load, loaded.expect("it cannot fail")));
    assert_eq!(allocator.loads(), []);
}

#[test]
fn a_start_without_data_learns_and_locks_the_others_out() {
    let storage = complete(&['r']);
    let mut old = loaded(&storage, &['r'], 100);
    ask(&mut old, 101, 1, 100, None);
    // The leases are lost, and the storage gave a term.
    let Ok(Loaded::Leases { term, .. }) = now(storage.memory.load(&['r'], 0, NanosDuration(0)))
    else {
        panic!("it did not load");
    };
    storage.next_load(Ok(Loaded::StartEmpty { term: Some(term) }));
    let mut new = loaded(&storage, &['r'], 110);
    let answer = now(old.on_request(at(111), &request(1, &[('r', 100, None)])));
    assert_eq!(answer.expect("it works").grants, []);

    assert_eq!(ask(&mut new, 111, 2, 100, None), Some(0));
    // What was there is cleared with the first save.
    assert_eq!(storage.has('r', 1, 1), None);
    assert_eq!(ask(&mut new, 112, 1, 100, Some(100)), Some(100));
    assert_eq!(ask(&mut new, 110 + LEASE, 2, 100, None), Some(0));
    assert_eq!(ask(&mut new, 111 + LEASE, 1, 100, Some(100)), Some(50));
    assert_eq!(ask(&mut new, 111 + LEASE, 2, 100, None), Some(50));
    // It is complete from here on.
    assert!(!learns(&loaded(&storage, &['r'], 180), 180, 'r'));
}

#[test]
fn a_start_without_a_term_learns_again_after_the_load() {
    let storage = complete(&['r']);
    storage.next_load(Ok(Loaded::StartEmpty { term: None }));
    let mut allocator = loaded(&storage, &['r'], 100);
    assert_eq!(ask(&mut allocator, 101, 1, 100, None), Some(0));
    assert_eq!(ask(&mut allocator, 101 + LEASE, 1, 100, None), Some(100));
    // Nothing is saved, and nothing is asked.
    assert_eq!(now(allocator.on_tick(at(170))), Ok(()));
    assert_eq!(storage.take_saves(), Vec::<Vec<_>>::new());

    // Still out of reach: it goes on, and does not start again.
    let load = allocator.loads();
    assert_eq!(load.len(), 1);
    storage.next_load(Err(Broken));
    assert_eq!(now(allocator.load(|| at(171), &'r')), Err(Broken));
    storage.next_load(Ok(Loaded::NotYet));
    assert_eq!(now(allocator.load(|| at(171), &'r')), Ok(true));
    storage.next_load(Ok(Loaded::StartEmpty { term: None }));
    assert_eq!(now(allocator.load(|| at(171), &'r')), Ok(true));
    assert!(!learns(&allocator, 171, 'r'));

    // Meanwhile another allocator has granted 60 to client 3, and says that the
    // resource is complete.
    let mut other = loaded(&storage, &['r'], 172);
    assert_eq!(ask(&mut other, 173, 3, 60, None), Some(60));
    storage.take_saves();
    assert_eq!(now(allocator.load(|| at(180), &'r')), Ok(true));
    assert_eq!(allocator.loads(), []);
    // The lease of client 1 is not in the storage, so nothing new is granted.
    assert_eq!(ask(&mut allocator, 181, 2, 100, None), Some(0));
    let learning = LeaseChange::Learning { resource: 'r' };
    assert!(storage.take_saves()[0].contains(&learning));
    assert_eq!(ask(&mut allocator, 182, 1, 100, Some(100)), Some(100));
    assert_eq!(ask(&mut allocator, 180 + LEASE, 2, 100, None), Some(0));
    // The lease of client 3 counted from the load. It is over now, and that of
    // client 1 too.
    assert_eq!(ask(&mut allocator, 183 + LEASE, 2, 100, None), Some(100));
}

/// A configuration that asks for no learning mode at all, much later.
#[test]
fn a_late_load_has_its_whole_learning_mode() {
    let storage = Rc::new(Scripted::default());
    let mut allocator = allocator(&storage, &['r']);
    let long = 1_000_000;
    assert_eq!(now(allocator.load(|| at(long), &'r')), Ok(true));
    assert!(learns(&allocator, long + LEASE, 'r'));
    assert!(!learns(&allocator, long + LEASE + 1, 'r'));
}

// Groups.

#[test]
fn a_group_is_loaded_and_lost_together() {
    let storage = complete(&['r', 's', 't']);
    let mut old = allocator(&storage, &['r', 's', 't']);
    old.set_group(['r', 's'], Box::new(Drf));
    let loads = old.loads();
    let names: Vec<_> = loads.iter().map(|load| load.resources.clone()).collect();
    assert_eq!(names, [vec!['r', 's'], vec!['t']]);
    for load in &loads {
        assert_eq!(now(old.load(|| at(100), &load.resources[0])), Ok(true));
    }
    let all = request(1, &[('r', 50, None), ('s', 100, None), ('t', 30, None)]);
    let answer = now(old.on_request(at(101), &all)).expect("it works");
    assert_eq!(grants(&answer), [('r', 50), ('s', 100), ('t', 30)]);

    let mut new = allocator(&storage, &['r', 's']);
    new.set_group(['r', 's'], Box::new(Drf));
    assert_eq!(now(new.load(|| at(102), &'s')), Ok(true));
    assert!(new.is_served(&'r'));
    let answer = now(new.on_request(at(103), &request(2, &[('r', 50, None)])));
    assert_eq!(grants(&answer.expect("it works")), [('r', 50)]);

    // A request for one of them is enough to find out.
    let answer = now(old.on_request(at(104), &request(1, &[('s', 100, None), ('t', 30, None)])));
    assert_eq!(grants(&answer.expect("it works")), [('t', 30)]);
    assert!(!old.is_served(&'r') && !old.is_served(&'s'));
}

#[test]
fn a_group_starts_when_all_of_it_can() {
    let storage = complete(&['r']);
    let mut allocator = loaded(&storage, &['r'], 100);
    // `s` is not configured, so the group stops.
    allocator.set_group(['r', 's'], Box::new(Drf));
    assert!(!allocator.is_served(&'r'));
    assert_eq!(allocator.loads(), []);
    allocator.set_resource(at(101), 's', config(100));
    assert_eq!(now(allocator.load(|| at(101), &'r')), Ok(true));
    // `s` was never complete, so both learn.
    assert!(learns(&allocator, 102, 'r') && learns(&allocator, 102, 's'));
    // A new group of resources that are served changes nothing.
    allocator.set_group(['r', 's'], Box::new(Drf));
    assert!(allocator.is_served(&'r') && allocator.is_served(&'s'));
}

/// A program on several threads can wait for them, if its storage allows it.
#[test]
fn the_futures_are_send() {
    fn check<F: Send>(future: F) -> F {
        future
    }
    let storage = MemoryStorage::<String, String, String>::new();
    let mut allocator = StoredAllocator::new(at(0), EqualWeights, storage);
    let writes = "writes".to_owned();
    allocator.set_resource(at(0), writes.clone(), config(100));
    assert_eq!(now(check(allocator.load(|| at(0), &writes))), Ok(true));
    let request = Request {
        client: "machine".to_owned(),
        seq: 0,
        resources: Vec::new(),
    };
    assert!(now(check(allocator.on_request(at(1), &request))).is_ok());
    let batch = std::slice::from_ref(&request);
    assert!(now(check(allocator.on_requests(at(1), batch))).is_ok());
    assert!(now(check(allocator.on_tick(at(1)))).is_ok());
}

// Claims that stand for several clients.

/// `docs/design/tree.md`, "With stored leases".
#[test]
fn a_new_number_of_clients_is_saved_and_loaded() {
    let storage = complete(&['r']);
    let mut allocator = loaded(&storage, &['r'], 100);
    for (second, count) in [(101, 2), (102, 3)] {
        let mut request = request(1, &[('r', 80, None)]);
        request.resources[0].clients = NonZeroU64::new(count).expect("some clients");
        let answer = now(allocator.on_request(at(second), &request)).expect("it works");
        assert_eq!(grants(&answer), [('r', 80)]);
    }
    let saves = storage.take_saves();
    assert_eq!((saves.len(), saves[1].len()), (2, 1));

    let next = loaded(&storage, &['r'], 110);
    let mut clients = Vec::new();
    next.allocator()
        .for_each_lease(at(110), &'r', |_, _, lease| {
            clients.push(lease.clients.get());
        });
    assert_eq!(clients, [3]);
}

/// `docs/design/tree.md`, "Restarts": the lease of the parent is not saved.
#[test]
fn a_loaded_node_grants_once_its_parent_has_answered() {
    let storage = complete(&['r']);
    let mut allocator = StoredAllocator::new(at(0), EqualWeights, Rc::clone(&storage));
    let lease = |capacity| ParentLease {
        capacity,
        expiry: at(150),
        safe_capacity: None,
    };
    allocator.set_resource(at(0), 'r', config(0).with_capacity_from_parent());
    assert!(!allocator.set_parent_lease(at(0), 1, &'r', lease(50)));
    assert_eq!(now(allocator.load(|| at(100), &'r')), Ok(true));
    let request = request(1, &[('r', 80, None)]);
    let answer = now(allocator.on_request(at(101), &request)).expect("it works");
    assert_eq!(grants(&answer), []);
    assert!(allocator.set_parent_lease(at(102), 1, &'r', lease(50)));
    assert_eq!(ask(&mut allocator, 103, 1, 80, None), Some(50));
}

// A check that is good for a while.

const VALIDITY: u64 = 2;

/// As `allocator`, with a check that is good for `validity` seconds.
fn trusting(storage: &Rc<Scripted>, resources: &[char], validity: u64) -> Tested {
    allocator(storage, resources).with_check_validity(NanosDuration::from_secs(validity))
}

/// The same, loaded at `second` and served at the end of its pause.
fn trusting_since(storage: &Rc<Scripted>, resources: &[char], second: u64) -> Tested {
    let mut allocator = trusting(storage, resources, VALIDITY);
    let served = second + 2 * VALIDITY;
    for resource in resources {
        assert_eq!(now(allocator.load(|| at(second), resource)), Ok(false));
        assert_eq!(allocator.starts_at(resource), Some(at(served)));
    }
    assert_eq!(now(allocator.on_tick(at(served))), Ok(()));
    storage.take_saves();
    allocator
}

#[test]
fn a_check_is_good_for_its_validity() {
    let storage = complete(&['r', 's']);
    let mut allocator = trusting_since(&storage, &['r', 's'], 100);
    let saves = || storage.take_saves().len();
    // The load is no check: nobody knows when it was.
    assert_eq!(ask(&mut allocator, 110, 1, 40, None), Some(40));
    assert_eq!(saves(), 1);
    assert_eq!(ask(&mut allocator, 111, 1, 40, Some(40)), Some(40));
    assert_eq!(saves(), 0);
    // Not longer after an answer without a check.
    assert_eq!(ask(&mut allocator, 112, 1, 40, Some(40)), Some(40));
    assert_eq!(saves(), 1);
    // A change is always saved, and so is one that failed.
    storage.next(Fate::Fails { written: false });
    assert_eq!(ask(&mut allocator, 113, 1, 50, Some(40)), None);
    assert_eq!(ask(&mut allocator, 113, 1, 50, Some(40)), Some(50));
    assert_eq!(saves(), 2);
    assert_eq!(storage.has('r', 1, 1), Some(50));
    // The check of one resource says nothing of another one.
    let other = request(1, &[('s', 0, None)]);
    now(allocator.on_request(at(114), &other)).expect("it works");
    assert_eq!(saves(), 1);
    // Nor does an answer that the storage did not check.
    storage.next(Fate::Anyway { written: true });
    assert_eq!(ask(&mut allocator, 130, 1, 60, Some(50)), Some(60));
    assert_eq!(ask(&mut allocator, 130, 1, 60, Some(60)), Some(60));
    assert_eq!(saves(), 2);
    // A clock that went back says nothing.
    assert_eq!(ask(&mut allocator, 129, 1, 60, Some(60)), Some(60));
    assert_eq!(saves(), 1);
}

/// The client goes back and forth between the two owners.
#[test]
fn a_new_owner_waits_until_the_earlier_one_has_stopped() {
    let storage = complete(&['r']);
    let mut old = trusting_since(&storage, &['r'], 96);
    assert_eq!(ask(&mut old, 100, 1, 100, None), Some(100));

    // It would ask before every answer, and waits all the same.
    let mut new = allocator(&storage, &['r']);
    assert_eq!(now(new.load(|| at(100), &'r')), Ok(false));
    assert_eq!(new.starts_at(&'r'), Some(at(104)));
    assert_eq!(new.loads(), []);
    let asks = request(2, &[('r', 100, None)]);
    let answer = now(new.on_request(at(101), &asks)).expect("it works");
    assert_eq!(answer.grants, []);
    assert_eq!(ask(&mut old, 101, 1, 100, Some(100)), Some(100));
    // It finds out before the new one grants anything.
    let answer = now(old.on_request(at(102), &request(1, &[('r', 100, Some(100))])));
    assert_eq!(answer.expect("it works").grants, []);

    // The renewal of 101 is counted.
    assert_eq!(ask(&mut new, 104, 2, 100, None), Some(0));
    assert_eq!(new.starts_at(&'r'), None);
    assert_eq!(ask(&mut new, 103 + LEASE, 2, 100, None), Some(0));
    assert_eq!(ask(&mut new, 105 + LEASE, 2, 100, None), Some(100));
}

#[test]
fn what_happens_during_the_pause_counts() {
    let storage = complete(&['r']);
    let mut first = trusting_since(&storage, &['r'], 96);
    assert_eq!(ask(&mut first, 100, 1, 100, None), Some(100));

    // Given up: another one may have it now.
    let mut allocator = trusting(&storage, &['r'], VALIDITY);
    assert_eq!(now(allocator.load(|| at(110), &'r')), Ok(false));
    assert_eq!(allocator.give_up(&'r').len(), 1);
    now(allocator.on_tick(at(120))).expect("it works");
    assert!(!allocator.is_served(&'r'));

    // A new configuration.
    let mut allocator = trusting(&storage, &['r'], VALIDITY);
    assert_eq!(now(allocator.load(|| at(110), &'r')), Ok(false));
    allocator.set_resource(at(111), 'r', config(130));
    assert_eq!(ask(&mut allocator, 114, 2, 100, None), Some(30));

    // Removed: the storage forgets the leases, with the term of the load.
    let mut allocator = trusting(&storage, &['r'], VALIDITY);
    assert_eq!(now(allocator.load(|| at(120), &'r')), Ok(false));
    allocator.remove_resource(&'r');
    now(allocator.on_tick(at(121))).expect("it works");
    assert_eq!(storage.has('r', 1, 1), None);
    now(allocator.on_tick(at(130))).expect("it works");
    assert!(!allocator.is_served(&'r'));
}

/// The storage cannot tell how long an earlier owner answers.
#[test]
fn a_start_without_data_waits_for_its_own_validity() {
    let storage = complete(&['r']);
    storage.next_load(Ok(Loaded::StartEmpty { term: Some(5) }));
    let mut allocator = trusting(&storage, &['r'], VALIDITY);
    assert_eq!(now(allocator.load(|| at(100), &'r')), Ok(false));
    // The term is not one of this storage, so ask for nothing.
    storage.next(Fate::Anyway { written: false });
    assert_eq!(now(allocator.on_tick(at(104))), Ok(()));
    assert!(learns(&allocator, 104 + LEASE - 1, 'r'));
}
