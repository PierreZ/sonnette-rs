//! A client of several allocators: `docs/design/ring.md`, "The client".

use super::*;
use crate::{EqualWeights, MachineConfig, Percent, Ring};
use core::num::NonZeroU16;

mod properties;

type Tested = RingClient<&'static str, u8, char, &'static str, u64, Nanos, Pessimistic>;
type Answer = Response<char, &'static str, u64, NanosDuration>;
type Asked = Request<u8, char, &'static str, u64>;

/// The names of `docs/design/ring.md`, "What moves": with three allocators,
/// `events` and `carts` are on a1, `orders` and `users` on a2, nothing on a3. a4
/// takes `users` and `carts`. Without a2, `orders` goes to a3 and `users` to a1.
const THREE: [&str; 3] = ["a1", "a2", "a3"];
const FOUR: [&str; 4] = ["a1", "a2", "a3", "a4"];

fn ring(version: u64, names: &[&'static str]) -> Ring<&'static str> {
    Ring::new(version, names.iter().map(|name| (*name, NonZeroU16::MIN)))
}

/// Uses these resources from 100 s on, with wants of 100 each.
fn client(names: &[&'static str], resources: &[&'static str]) -> Tested {
    let config = ClientConfig::default().with_fallback(Pessimistic);
    let mut client = RingClient::new(7, config, ring(1, names));
    for resource in resources {
        assert!(client.add(at(100), 't', *resource, 100));
    }
    client
}

/// Grants `capacity` of all that the request lists.
fn granting(request: &Asked, capacity: u64) -> Answer {
    let grants = request.resources.iter().map(|entry| Grant {
        tenant: entry.tenant,
        resource: entry.resource,
        capacity,
        lease_length: secs(60),
        refresh_interval: secs(16),
        safe_capacity: None,
    });
    Response {
        seq: request.seq,
        grants: grants.collect(),
    }
}

/// The resources and the `has` of a request.
fn listed(request: &Asked) -> Vec<(&'static str, Option<u64>)> {
    let entries = request.resources.iter();
    entries.map(|entry| (entry.resource, entry.has)).collect()
}

impl Tested {
    fn all_due(&mut self, now: Nanos) -> Vec<(&'static str, Asked)> {
        std::iter::from_fn(|| self.poll(now)).collect()
    }

    fn capacity(&self, now: Nanos, resource: &'static str) -> Option<u64> {
        self.lease(now, &'t', &resource).map(|it| it.capacity)
    }
}

/// `orders` and `users` on a2 and `events` on a1, 50 of each from 100 s on.
fn granted() -> Tested {
    let mut client = client(&THREE, &["orders", "users", "events"]);
    for (_, request) in client.all_due(at(100)) {
        client.on_response(at(100), &granting(&request, 50));
    }
    client
}

#[test]
fn each_owner_gets_a_request_with_its_own_resources() {
    let mut client = client(&THREE, &["orders", "users", "events", "carts"]);
    assert_eq!(client.next_poll(at(100)), Some(at(100)));
    let due = client.all_due(at(100));
    let due: Vec<_> = due.iter().map(|(a, it)| (*a, it.seq, listed(it))).collect();
    assert_eq!(
        due,
        [
            ("a1", 0, vec![("carts", None), ("events", None)]),
            ("a2", 1, vec![("orders", None), ("users", None)]),
        ]
    );
    assert_eq!(client.next_poll(at(100)), Some(at(106)));
}

/// Acceptance criterion of #73.
#[test]
fn a_dead_allocator_does_not_delay_the_others() {
    let mut client = client(&THREE, &["orders", "events"]);
    let mut asked = Vec::new();
    // a2 never answers. a1 does, at once.
    while let Some(now) = client.next_poll(at(100)).filter(|now| *now <= at(135)) {
        while let Some((allocator, request)) = client.poll(now) {
            asked.push((allocator, now.0 / 1_000_000_000));
            if allocator == "a1" {
                client.on_response(now, &granting(&request, 50));
            }
        }
    }
    let of = |name| {
        let asked = asked.iter().filter(move |(a, _)| *a == name);
        asked.map(|(_, at)| *at).collect::<Vec<_>>()
    };
    assert_eq!(of("a1"), [100, 116, 132]);
    // The timeout of 5 s each time, and 1 s, 1.3 s, 1.69 s, 2.2 s.
    assert_eq!(of("a2"), [100, 106, 112, 118, 126, 134]);
}

#[test]
fn a_failure_is_that_of_one_allocator() {
    let mut client = client(&THREE, &["orders", "events"]);
    let due = client.all_due(at(100));
    client.on_send_failed(at(100), due[1].1.seq);
    client.on_response(at(100), &granting(&due[0].1, 50));
    let (allocator, _) = client.poll(at(101)).expect("the retry");
    assert_eq!((allocator, client.poll(at(101))), ("a2", None));
}

#[test]
fn work_takes_from_resources_of_different_owners() {
    let mut client = granted();
    let now = at(110);
    let needs = |events| [("orders", 10), ("events", events)];
    assert_eq!(
        client.try_acquire_all(now, &'t', &needs(51)),
        Err(Refusal::TooLarge)
    );
    let config = MachineConfig::new(Percent(80), Percent(90)).expect("it is valid");
    let mut machine = Machine::new(now, config, EqualWeights);
    let mut on_machine = |needs: &[_]| client.try_acquire_on(now, &mut machine, 1, &'t', needs);
    assert_eq!(on_machine(&needs(50)), Ok(()));
    assert_eq!(on_machine(&needs(1)), Err(Refusal::TenantOverQuota));
    assert_eq!(client.try_acquire(now, &'t', &"orders", 40), Ok(()));
    assert!(client.try_acquire(now, &'t', &"orders", 1).is_err());
    let next = client.next_available_all(now, &'t', &needs(50));
    assert_eq!(next, Some(at(111)));
    assert_eq!(
        client.next_available_on(now, &machine, 1, &'t', &needs(50)),
        next
    );
}

/// Rule 6 of `docs/design/ring.md`: the lease stays, and the new owner is asked at
/// once.
#[test]
fn a_resource_that_moves_keeps_its_lease() {
    let mut client = granted();
    assert_eq!(client.try_acquire(at(101), &'t', &"users", 40), Ok(()));
    assert!(client.set_ring(at(101), ring(2, &FOUR)));
    assert_eq!(client.capacity(at(101), "users"), Some(50));
    // The bucket is the same: 10 are left of 50.
    assert_eq!(client.try_acquire(at(101), &'t', &"users", 10), Ok(()));
    assert!(client.try_acquire(at(101), &'t', &"users", 1).is_err());

    let due = client.all_due(at(101));
    assert_eq!(due.len(), 1, "the others did not move");
    assert_eq!(due[0].0, "a4");
    assert_eq!(listed(&due[0].1), [("users", Some(50))]);
    client.on_response(at(101), &granting(&due[0].1, 40));
    assert_eq!(client.capacity(at(101), "users"), Some(40));

    // The old owner is asked for the rest only.
    let due = client.all_due(at(116));
    let due: Vec<_> = due.iter().map(|(a, it)| (*a, listed(it))).collect();
    assert_eq!(
        due,
        [
            ("a1", vec![("events", Some(50))]),
            ("a2", vec![("orders", Some(50))]),
        ]
    );
}

#[test]
fn a_new_owner_that_grants_nothing_leaves_the_lease() {
    let mut client = granted();
    client.set_ring(at(101), ring(2, &FOUR));
    let (_, request) = client.poll(at(101)).expect("a4 is new");
    let nothing = Response {
        seq: request.seq,
        grants: Vec::new(),
    };
    client.on_response(at(101), &nothing);
    assert_eq!(client.capacity(at(154), "users"), Some(50));
    assert_eq!(client.capacity(at(155), "users"), None);
    // It asks again after the refresh interval, and does not look elsewhere.
    let due = client.all_due(at(117));
    let to_a4 = due.iter().find(|(a, _)| *a == "a4").expect("it is due");
    assert_eq!(listed(&to_a4.1), [("users", Some(50))]);
}

#[test]
fn an_entry_without_a_grant_is_that_of_one_allocator() {
    let mut client = granted();
    client.add(at(101), 't', "carts", 100);
    let (allocator, request) = client.poll(at(101)).expect("carts is new");
    assert_eq!(allocator, "a1");
    let mut answer = granting(&request, 50);
    answer.grants.retain(|grant| grant.resource == "events");
    client.on_response(at(101), &answer);
    let due = client.all_due(at(106));
    let due: Vec<_> = due.iter().map(|(a, it)| (*a, listed(it))).collect();
    assert_eq!(due, [("a1", vec![("carts", None), ("events", Some(50))])]);
}

#[test]
fn an_answer_of_the_old_owner_does_not_count_for_what_moved() {
    let mut client = client(&THREE, &["orders", "users"]);
    let (allocator, request) = client.poll(at(100)).expect("it is due");
    assert_eq!(allocator, "a2");
    client.set_ring(at(101), ring(2, &FOUR));
    client.on_response(at(102), &granting(&request, 50));
    assert_eq!(client.capacity(at(102), "orders"), Some(50));
    assert_eq!(client.capacity(at(102), "users"), None);
}

/// The new owner is busy with a request that does not list it.
#[test]
fn a_new_owner_that_is_asked_already_is_asked_again_after_its_answer() {
    let mut client = granted();
    let due = client.all_due(at(116));
    let (allocator, to_a1) = &due[0];
    assert_eq!(*allocator, "a1");
    // `users` goes from a2 to a1.
    client.set_ring(at(117), ring(2, &["a1", "a3"]));
    let (allocator, to_a3) = client.poll(at(117)).expect("a3 has `orders`");
    assert_eq!((allocator, client.poll(at(117))), ("a3", None));
    client.on_response(at(117), &granting(&to_a3, 50));
    client.on_response(at(118), &granting(to_a1, 50));
    let (allocator, again) = client.poll(at(118)).expect("`users` is new for a1");
    assert_eq!(allocator, "a1");
    assert_eq!(listed(&again), [("events", Some(50)), ("users", Some(50))]);
}

/// Acceptance criterion of #73; `docs/design/open-questions.md`, OQ-S57.
#[test]
fn an_allocator_that_comes_back_does_not_answer_for_its_past() {
    let mut client = client(&THREE, &["orders"]);
    let (_, before) = client.poll(at(100)).expect("it is due");
    client.set_ring(at(101), ring(2, &["a1", "a3"]));
    client.set_ring(at(102), ring(3, &THREE));
    // It has forgotten the request that waited, and asks at once.
    let (allocator, after) = client.poll(at(102)).expect("a2 is new");
    assert_eq!(allocator, "a2");
    assert_ne!(before.seq, after.seq);
    client.on_response(at(103), &granting(&before, 90));
    assert_eq!(client.capacity(at(103), "orders"), None);
    client.on_response(at(103), &granting(&after, 50));
    assert_eq!(client.capacity(at(103), "orders"), Some(50));
}

/// The same for one resource, where the allocator never left the list.
#[test]
fn a_resource_that_comes_back_is_not_granted_by_an_older_answer() {
    let mut client = client(&FOUR[1..], &["orders", "users"]);
    let owner = |client: &Tested, resource| client.ring().owner(&resource).copied();
    assert_eq!(owner(&client, "users"), Some("a4"));
    client.set_ring(at(100), ring(2, &["a2", "a3"]));
    let home = owner(&client, "users").expect("somebody owns it");
    let due = client.all_due(at(100));
    let (_, before) = due.iter().find(|(a, _)| *a == home).expect("it is due");
    client.set_ring(at(101), ring(3, &["a2", "a3", "a4"]));
    client.set_ring(at(102), ring(4, &["a2", "a3"]));
    client.on_response(at(103), &granting(before, 50));
    assert_eq!(client.capacity(at(103), "users"), None);
}

#[test]
fn an_old_list_changes_nothing() {
    let mut client = granted();
    for version in [0, 1] {
        assert!(!client.set_ring(at(101), ring(version, &FOUR)));
        assert_eq!(client.ring().version(), 1);
        assert_eq!(client.poll(at(101)), None);
    }
    // One may be skipped, and one may change nothing for this client.
    assert!(client.set_ring(at(101), ring(9, &THREE)));
    assert_eq!(client.poll(at(101)), None);
    assert_eq!(client.next_poll(at(101)), Some(at(116)));
}

#[test]
fn an_empty_list_leaves_the_leases_only() {
    let mut client = granted();
    client.set_ring(at(101), ring(2, &[]));
    assert_eq!(client.next_poll(at(101)), None);
    assert_eq!(client.poll(at(200)), None);
    let mut client = granted();
    client.set_ring(at(101), ring(2, &[]));
    assert_eq!(client.try_acquire(at(102), &'t', &"users", 50), Ok(()));
    assert_eq!(client.remove(at(102), &'t', &"users"), None);
    assert_eq!(client.limit(at(102), &'t', &"users"), None, "it is removed");
    // The first list with an allocator starts it again.
    client.set_ring(at(103), ring(3, &["a1"]));
    let (allocator, request) = client.poll(at(103)).expect("a1 is new");
    assert_eq!(allocator, "a1");
    assert_eq!(
        listed(&request),
        [("events", Some(50)), ("orders", Some(50))]
    );
}

#[test]
fn a_release_goes_to_the_owner_by_the_list() {
    let mut client = granted();
    client.set_ring(at(101), ring(2, &FOUR));
    let release = |resource| Release {
        client: 7,
        resources: vec![('t', resource)],
    };
    let mut remove = |resource| client.remove(at(101), &'t', &resource);
    assert_eq!(remove("users"), Some(("a4", release("users"))));
    assert_eq!(remove("orders"), Some(("a2", release("orders"))));
    assert_eq!(remove("orders"), None);
}
