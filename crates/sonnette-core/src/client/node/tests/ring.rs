//! The roots of `docs/design/ring.md`, "What moves": a1 has `carts`, a2 has `users`
//! and `orders`, and a4 gets `users` and `carts` when it joins.

use super::{at, config};
use crate::{Grant, NanosDuration, NodeConfig, Request, ResourceRequest, Response};
use crate::{Nanos, Ring, RingNode};
use core::num::{NonZeroU16, NonZeroU64};

type Name = &'static str;
type Leaf = RingNode<Name, Name, char, Name, u64, Nanos>;
/// Resource, wants, has.
type Entry = (Name, u64, Option<u64>);

const THREE: [Name; 3] = ["a1", "a2", "a3"];
const FOUR: [Name; 4] = ["a1", "a2", "a3", "a4"];

fn ring(version: u64, names: &[Name]) -> Ring<Name> {
    Ring::new(version, names.iter().map(|name| (*name, NonZeroU16::MIN)))
}

/// A leaf that learns for this many seconds.
fn leaf(learning: u64) -> Leaf {
    let mut leaf = RingNode::new(at(0), "leaf", NodeConfig::default(), ring(1, &THREE));
    for resource in ["carts", "orders", "users"] {
        let learning = NanosDuration::from_secs(learning);
        let config = config().with_learning_mode_duration(learning);
        leaf.set_resource(at(0), resource, config);
    }
    leaf
}

/// A machine asks, and gets these capacities.
fn asks(leaf: &mut Leaf, now: u64, entries: &[Entry]) -> Vec<u64> {
    let entry = |&(resource, wants, has): &Entry| ResourceRequest {
        tenant: 'x',
        resource,
        wants,
        has,
        clients: NonZeroU64::MIN,
    };
    let request = Request {
        client: "machine",
        seq: 0,
        resources: entries.iter().map(entry).collect(),
    };
    let grants = leaf.on_request(at(now), &request).grants;
    grants.iter().map(|grant| grant.capacity).collect()
}

/// All the requests that are due: the root, the number, the entries.
fn polled(leaf: &mut Leaf, now: u64) -> Vec<(Name, u64, Vec<Entry>)> {
    let mut requests = Vec::new();
    while let Some((root, request)) = leaf.poll(at(now)) {
        let entries = request.resources.iter();
        let entries = entries.map(|it| (it.resource, it.wants, it.has)).collect();
        requests.push((root, request.seq, entries));
    }
    requests
}

fn answer(leaf: &mut Leaf, now: u64, seq: u64, grants: &[(Name, u64)]) {
    let grant = |&(resource, capacity): &(Name, u64)| Grant {
        tenant: 'x',
        resource,
        capacity,
        lease_length: NanosDuration::from_secs(60),
        refresh_interval: NanosDuration::from_secs(20),
        safe_capacity: None,
    };
    let grants = grants.iter().map(grant).collect();
    leaf.on_response(at(now), &Response { seq, grants });
}

fn capacity(leaf: &Leaf, now: u64, resource: Name) -> Option<u64> {
    let lease = leaf.allocator().parent_lease(at(now), &'x', &resource);
    lease.map(|lease| lease.capacity)
}

#[test]
fn a_leaf_keeps_its_lease_when_a_resource_moves() {
    let mut leaf = leaf(0);
    asks(&mut leaf, 0, &[("orders", 30, None), ("users", 40, None)]);
    let first = polled(&mut leaf, 0);
    assert_eq!(
        first,
        [("a2", 0, vec![("orders", 30, None), ("users", 40, None)])]
    );
    answer(&mut leaf, 0, 0, &[("orders", 30), ("users", 25)]);
    assert_eq!(
        asks(&mut leaf, 1, &[("orders", 30, None), ("users", 40, None)]),
        [30, 25]
    );
    assert_eq!(polled(&mut leaf, 20).len(), 1);

    // The answer of a2 is on its way when `users` moves.
    assert!(!leaf.set_ring(at(20), ring(1, &FOUR)), "not a newer list");
    assert!(leaf.set_ring(at(20), ring(2, &FOUR)));
    assert_eq!(leaf.ring().version(), 2);
    assert_eq!(leaf.next_poll(at(20)), Some(at(20)));
    assert_eq!(
        polled(&mut leaf, 20),
        [("a4", 2, vec![("users", 40, Some(25))])]
    );
    answer(&mut leaf, 21, 1, &[("orders", 20), ("users", 0)]);
    assert_eq!(capacity(&leaf, 21, "orders"), Some(20));
    assert_eq!(capacity(&leaf, 21, "users"), Some(25), "a2 lost it");
    // a4 has no list yet. The machine goes on.
    answer(&mut leaf, 21, 2, &[]);
    assert_eq!(asks(&mut leaf, 22, &[("users", 40, Some(25))]), [25]);
}

/// The root that did not answer has to hear that nothing is wanted any more.
#[test]
fn the_answer_of_one_root_says_nothing_for_another_one() {
    let mut leaf = leaf(0);
    asks(&mut leaf, 0, &[("carts", 0, None), ("users", 0, None)]);
    assert_eq!(polled(&mut leaf, 0).len(), 2);
    // The leases below end, and a1 answers, but not a2.
    let later = 100;
    leaf.on_tick(at(later));
    let requests = polled(&mut leaf, later);
    let roots: Vec<Name> = requests.iter().map(|it| it.0).collect();
    assert_eq!(roots, ["a1", "a2"]);
    answer(&mut leaf, later, requests[0].1, &[]);
    leaf.on_send_failed(at(later), requests[1].1);
    let requests = polled(&mut leaf, later + 2);
    assert_eq!(requests, [("a2", 3 + 1, vec![("users", 0, None)])]);
    answer(&mut leaf, later + 2, requests[0].1, &[]);
    assert_eq!(leaf.next_poll(at(later + 2)), None);
}

/// It starts, and the list changes while it listens.
#[test]
fn a_leaf_that_listens_asks_the_new_root_after_that() {
    let mut leaf = leaf(60);
    let claims = [("carts", 30, Some(20)), ("users", 40, Some(25))];
    assert_eq!(asks(&mut leaf, 1, &claims), Vec::<u64>::new());
    assert!(leaf.set_ring(at(5), ring(2, &FOUR)));
    assert_eq!(leaf.next_poll(at(5)), Some(at(10)));
    assert_eq!(polled(&mut leaf, 9), []);
    assert_eq!(polled(&mut leaf, 10), [("a4", 0, claims.to_vec())]);
}

#[test]
fn without_a_root_a_leaf_asks_nobody() {
    for learning in [0, 60] {
        let mut leaf = leaf(learning);
        asks(&mut leaf, 0, &[("users", 40, None)]);
        assert!(leaf.set_ring(at(0), ring(2, &[])));
        assert_eq!(leaf.next_poll(at(0)), None);
        assert_eq!(polled(&mut leaf, 30), []);
        assert!(leaf.set_ring(at(30), ring(3, &THREE)));
        asks(&mut leaf, 30, &[("users", 40, None)]);
        assert_eq!(polled(&mut leaf, 30).len(), 1);
    }
}
