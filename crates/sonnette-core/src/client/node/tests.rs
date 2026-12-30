mod ring;

use super::*;
use crate::{
    Client, ClientConfig, Drf, Duration, EqualWeights, FairShare, Grant, Nanos, NanosDuration,
    ResourceRequest,
};
use core::num::NonZeroU64;

type TestNode = Node<&'static str, char, char, u64, Nanos>;
/// Tenant, resource, wants, has, clients.
type Entry = (char, char, u64, Option<u64>, u64);

fn at(secs: u64) -> Nanos {
    Nanos::from_secs(secs)
}

fn config() -> ResourceConfig<u64, NanosDuration> {
    let (lease, refresh) = (NanosDuration::from_secs(60), NanosDuration::from_secs(10));
    ResourceConfig::new(999, Box::new(FairShare), lease, refresh).unwrap()
}

/// A node with the resources `d` and `n`, and nothing to learn.
fn node() -> TestNode {
    let mut node = Node::new(at(0), "node", NodeConfig::default());
    for resource in ['d', 'n'] {
        let config = config().with_learning_mode_duration(NanosDuration(0));
        node.set_resource(at(0), resource, config);
    }
    node
}

fn ask(client: &'static str, entries: &[Entry]) -> Request<&'static str, char, char, u64> {
    let entry = |&(tenant, resource, wants, has, clients): &Entry| ResourceRequest {
        tenant,
        resource,
        wants,
        has,
        clients: NonZeroU64::new(clients).unwrap(),
    };
    Request {
        client,
        seq: 0,
        resources: entries.iter().map(entry).collect(),
    }
}

/// A client asks, and gets these capacities.
fn asks(node: &mut TestNode, now: Nanos, client: &'static str, entries: &[Entry]) -> Vec<u64> {
    let response = node.on_request(now, &ask(client, entries));
    response.grants.iter().map(|grant| grant.capacity).collect()
}

/// The next request to the parent, which is due.
fn polled(node: &mut TestNode, now: Nanos) -> (u64, Vec<Entry>) {
    assert_eq!(node.next_poll(now), Some(now));
    let request = node.poll(now).unwrap();
    assert_eq!(request.client, "node");
    let entry = |it: &ResourceRequest<char, char, u64>| {
        (it.tenant, it.resource, it.wants, it.has, it.clients.get())
    };
    (request.seq, request.resources.iter().map(entry).collect())
}

/// The parent grants these capacities for this many seconds.
fn answer(node: &mut TestNode, now: Nanos, seq: u64, secs: u64, grants: &[(char, char, u64)]) {
    let grant = |&(tenant, resource, capacity): &(char, char, u64)| Grant {
        tenant,
        resource,
        capacity,
        lease_length: NanosDuration::from_secs(secs),
        refresh_interval: NanosDuration::from_secs(20),
        safe_capacity: Some(7),
    };
    let grants = grants.iter().map(grant).collect();
    node.on_response(now, &Response { seq, grants });
}

#[test]
fn a_node_asks_for_the_sum_and_the_number_of_the_clients_that_want_something() {
    let mut node = node();
    assert_eq!((node.next_poll(at(0)), node.poll(at(0))), (None, None));
    asks(&mut node, at(0), "a", &[('x', 'd', 30, None, 1)]);
    asks(
        &mut node,
        at(0),
        "b",
        &[('x', 'd', 0, None, 1), ('y', 'd', 0, None, 1)],
    );
    asks(&mut node, at(0), "below", &[('x', 'd', 50, None, 4)]);
    let (_, entries) = polled(&mut node, at(0));
    assert_eq!(entries, [('x', 'd', 80, None, 5), ('y', 'd', 0, None, 1)]);
}

#[test]
fn a_grant_of_the_parent_is_the_capacity_of_the_tenant() {
    let mut node = node();
    let wants = [('x', 'd', 30, None, 1)];
    assert!(
        asks(&mut node, at(0), "a", &wants).is_empty(),
        "no lease yet"
    );
    let (seq, _) = polled(&mut node, at(0));
    answer(&mut node, at(1), seq, 60, &[('x', 'd', 20)]);

    let response = node.on_request(at(2), &ask("a", &wants));
    let grant = &response.grants[0];
    assert_eq!((grant.capacity, grant.safe_capacity), (20, Some(7)));
    // 60 s from the request on, less 5 % of drift on both sides.
    let left = NanosDuration::from_secs(60).mul_ratio(950, 1050);
    assert_eq!(
        grant.lease_length,
        at(0).saturating_add(left).saturating_duration_since(at(2))
    );

    // After the refresh interval of the parent.
    assert_eq!(node.next_poll(at(2)), Some(at(21)));
    assert_eq!(node.poll(at(20)), None);
    assert_eq!(polled(&mut node, at(21)).1, [('x', 'd', 30, Some(20), 1)]);
}

#[test]
fn a_large_change_below_brings_the_request_forward() {
    let mut node = node();
    asks(&mut node, at(0), "a", &[('x', 'd', 30, None, 1)]);
    let (seq, _) = polled(&mut node, at(0));
    answer(&mut node, at(0), seq, 60, &[('x', 'd', 30)]);
    asks(&mut node, at(1), "b", &[('x', 'd', 20, None, 1)]);
    assert_eq!(node.next_poll(at(1)), Some(at(20)));
    asks(&mut node, at(2), "c", &[('x', 'd', 10, None, 1)]);
    assert_eq!(node.next_poll(at(2)), Some(at(5)), "twice as much");
    // A tenant that is new does not wait at all.
    asks(&mut node, at(3), "c", &[('y', 'd', 10, None, 1)]);
    let (_, entries) = polled(&mut node, at(3));
    assert_eq!(
        entries,
        [('x', 'd', 60, Some(30), 3), ('y', 'd', 10, None, 1)]
    );
}

#[test]
fn what_the_parent_does_not_grant_is_asked_for_again_soon() {
    let mut node = node();
    let wants = [('x', 'd', 30, None, 1), ('y', 'd', 10, None, 1)];
    asks(&mut node, at(0), "a", &wants);
    let (seq, _) = polled(&mut node, at(0));
    answer(&mut node, at(0), seq, 60, &[('x', 'd', 30)]);
    assert_eq!(node.next_poll(at(0)), Some(at(5)));
    let (seq, _) = polled(&mut node, at(5));
    answer(&mut node, at(5), seq, 60, &[('x', 'd', 30), ('y', 'd', 10)]);
    assert_eq!(node.next_poll(at(5)), Some(at(25)));
}

/// The case of #128: a machine that serves one tenant gets a second one.
#[test]
fn a_tenant_that_is_new_on_a_busy_machine_gets_its_grant_soon() {
    let mut node = node();
    let mut client = Client::new("a", ClientConfig::default());
    let mut root = Allocator::new(at(0), EqualWeights);
    let no_learning = NanosDuration::from_secs(0);
    root.set_resource(
        at(0),
        'd',
        config().with_learning_mode_duration(no_learning),
    );
    let mut tenants = Vec::new();
    client.add(at(0), 'x', 'd', 10);
    for second in 0..=106 {
        let now = at(second);
        if second == 100 {
            client.add(now, 'y', 'd', 10);
        }
        if let Some(request) = client.poll(now) {
            let response = node.on_request(now, &request);
            client.on_response(now, &response);
            tenants.push((second, response.grants.len()));
        }
        if let Some(request) = node.poll(now) {
            node.on_response(now, &root.on_request(now, &request));
        }
    }
    let last = tenants.split_off(tenants.len() - 2);
    assert_eq!(last, [(100, 1), (105, 2)]);
}

#[test]
fn what_nobody_uses_is_asked_as_zero_once_and_then_left_out() {
    let mut node = node();
    asks(
        &mut node,
        at(0),
        "a",
        &[('x', 'd', 30, None, 1), ('y', 'd', 5, None, 1)],
    );
    let (seq, _) = polled(&mut node, at(0));
    answer(&mut node, at(0), seq, 60, &[('x', 'd', 30), ('y', 'd', 5)]);
    let release = Release {
        client: "a",
        resources: vec![('x', 'd')],
    };
    node.on_release(at(1), &release);
    assert_eq!(node.next_poll(at(1)), Some(at(5)));
    let (seq, entries) = polled(&mut node, at(5));
    assert_eq!(
        entries,
        [('x', 'd', 0, Some(30), 1), ('y', 'd', 5, Some(5), 1)]
    );

    // Not answered, so it is still there.
    node.on_send_failed(at(5), seq);
    let (seq, entries) = polled(&mut node, at(6));
    assert_eq!(entries.len(), 2);
    answer(&mut node, at(6), seq, 60, &[('x', 'd', 0), ('y', 'd', 5)]);
    let (seq, entries) = polled(&mut node, at(26));
    assert_eq!(entries, [('y', 'd', 5, Some(5), 1)]);

    // A client that wants nothing for now is still there.
    asks(&mut node, at(27), "a", &[('y', 'd', 0, Some(5), 1)]);
    answer(&mut node, at(27), seq, 60, &[('y', 'd', 5)]);
    for now in [32, 52] {
        let (seq, entries) = polled(&mut node, at(now));
        assert_eq!((entries[0].1, entries[0].2, entries.len()), ('d', 0, 1));
        answer(&mut node, at(now), seq, 60, &[('y', 'd', 0)]);
    }

    // Its last lease was for 60 s, or less if that of the node was shorter.
    let mut now = at(72);
    while let Some(next) = node.next_poll(now) {
        assert!(next <= at(140), "it asks for ever");
        now = now.max(next);
        if let Some(request) = node.poll(now) {
            answer(&mut node, now, request.seq, 60, &[]);
        }
    }
}

#[test]
fn a_client_that_comes_back_before_the_answer_is_not_left_out() {
    let mut node = node();
    asks(&mut node, at(0), "a", &[('x', 'd', 30, None, 1)]);
    let (seq, _) = polled(&mut node, at(0));
    answer(&mut node, at(0), seq, 60, &[('x', 'd', 30)]);
    node.on_release(
        at(5),
        &Release {
            client: "a",
            resources: vec![('x', 'd')],
        },
    );
    let (seq, _) = polled(&mut node, at(5));
    asks(&mut node, at(5), "a", &[('x', 'd', 0, None, 1)]);
    answer(&mut node, at(6), seq, 60, &[('x', 'd', 0)]);
    assert_eq!(polled(&mut node, at(26)).1, [('x', 'd', 0, Some(0), 1)]);
}

#[test]
fn a_new_node_listens_before_it_asks() {
    let mut node: TestNode = Node::new(at(0), "node", NodeConfig::default().with_first_seq(9));
    node.set_resource(at(0), 'd', config());
    assert_eq!(node.next_poll(at(0)), None);
    let nothing = Vec::<u64>::new();
    assert_eq!(
        asks(&mut node, at(1), "a", &[('x', 'd', 30, Some(20), 1)]),
        nothing
    );
    assert_eq!(node.next_poll(at(1)), Some(at(10)));
    assert_eq!(
        asks(&mut node, at(9), "b", &[('x', 'd', 40, Some(15), 1)]),
        nothing
    );
    assert_eq!(node.poll(at(9)), None);
    let (seq, entries) = polled(&mut node, at(10));
    assert_eq!((seq, entries), (9, vec![('x', 'd', 70, Some(35), 2)]));

    // Learning mode lasts until 60 s: a new client gets nothing.
    answer(&mut node, at(10), seq, 60, &[('x', 'd', 35)]);
    assert_eq!(
        asks(&mut node, at(11), "a", &[('x', 'd', 30, Some(20), 1)]),
        [20]
    );
    assert_eq!(
        asks(&mut node, at(12), "c", &[('x', 'd', 30, None, 1)]),
        [0]
    );
}

/// The listening of one resource does not delay another one, and an entry that is
/// ready waits for the answer to the request that is out.
#[test]
fn each_resource_has_its_own_listening() {
    let mut node: TestNode = Node::new(at(0), "node", NodeConfig::default());
    node.set_resource(at(0), 'd', config());
    let short = config().with_learning_mode_duration(NanosDuration::from_secs(4));
    node.set_resource(at(0), 'n', short);
    asks(
        &mut node,
        at(1),
        "a",
        &[('x', 'd', 30, None, 1), ('x', 'n', 5, None, 1)],
    );
    assert_eq!(node.next_poll(at(1)), Some(at(4)));
    // Nobody called at 4.
    let (seq, entries) = polled(&mut node, at(8));
    assert_eq!(entries, [('x', 'n', 5, None, 1)]);
    // The request fails at 13.
    assert_eq!(node.next_poll(at(8)), Some(at(13)));
    assert_eq!(node.poll(at(12)), None);
    answer(&mut node, at(12), seq, 60, &[('x', 'n', 5)]);
    let (_, entries) = polled(&mut node, at(12));
    assert_eq!(
        entries,
        [('x', 'd', 30, None, 1), ('x', 'n', 5, Some(5), 1)]
    );
}

/// D24: a node keeps the later end, and takes the new capacity at once.
#[test]
fn a_grant_that_ends_before_the_last_one_still_lowers_the_capacity() {
    let mut node = node();
    asks(&mut node, at(0), "a", &[('x', 'd', 30, None, 1)]);
    let (seq, _) = polled(&mut node, at(0));
    answer(&mut node, at(0), seq, 60, &[('x', 'd', 30)]);
    let before = node.allocator().parent_lease(at(0), &'x', &'d').unwrap();
    let (seq, _) = polled(&mut node, at(20));
    // For one second, and it took three to arrive.
    answer(&mut node, at(23), seq, 1, &[('x', 'd', 10)]);
    let after = node.allocator().parent_lease(at(23), &'x', &'d').unwrap();
    assert_eq!((after.capacity, after.expiry), (10, before.expiry));
    assert_eq!(polled(&mut node, at(43)).1, [('x', 'd', 30, Some(10), 1)]);
}

#[test]
fn an_answer_that_does_not_count_changes_nothing() {
    let mut node = node();
    asks(&mut node, at(0), "a", &[('x', 'd', 30, None, 1)]);
    let (seq, _) = polled(&mut node, at(0));
    answer(&mut node, at(1), seq + 1, 60, &[('x', 'd', 30)]);
    // After the request timeout.
    answer(&mut node, at(6), seq, 60, &[('x', 'd', 30)]);
    assert_eq!(node.allocator().parent_lease(at(6), &'x', &'d'), None);
}

/// OQ-S39.
#[test]
fn a_group_has_one_number_of_clients() {
    let mut node = node();
    node.set_group(['d', 'n'], Box::new(Drf));
    asks(
        &mut node,
        at(0),
        "a",
        &[('x', 'd', 30, None, 1), ('x', 'n', 0, None, 1)],
    );
    asks(
        &mut node,
        at(0),
        "b",
        &[('x', 'd', 0, None, 1), ('x', 'n', 5, None, 1)],
    );
    asks(
        &mut node,
        at(0),
        "c",
        &[('x', 'd', 0, None, 1), ('x', 'n', 0, None, 1)],
    );
    asks(
        &mut node,
        at(0),
        "below",
        &[('x', 'd', 0, None, 3), ('x', 'n', 6, None, 3)],
    );
    let (seq, entries) = polled(&mut node, at(0));
    assert_eq!(entries, [('x', 'd', 30, None, 5), ('x', 'n', 11, None, 5)]);

    answer(&mut node, at(0), seq, 60, &[('x', 'd', 30), ('x', 'n', 11)]);
    node.remove_group(&'d');
    let (_, entries) = polled(&mut node, at(20));
    assert_eq!(
        entries,
        [('x', 'd', 30, Some(30), 1), ('x', 'n', 11, Some(11), 4)]
    );
}

#[test]
fn a_resource_that_is_removed_is_left_out_at_once() {
    let mut node = node();
    asks(
        &mut node,
        at(0),
        "a",
        &[('x', 'd', 30, None, 1), ('x', 'n', 5, None, 1)],
    );
    let (seq, _) = polled(&mut node, at(0));
    node.remove_resource(&'d');
    answer(&mut node, at(0), seq, 60, &[('x', 'd', 30), ('x', 'n', 5)]);
    assert_eq!(polled(&mut node, at(20)).1, [('x', 'n', 5, Some(5), 1)]);
    node.remove_resource(&'n');
    assert_eq!(node.next_poll(at(20)), None);
}

#[test]
fn leases_that_expire_below_are_not_asked_for() {
    let mut node = node();
    asks(&mut node, at(0), "a", &[('x', 'd', 30, None, 1)]);
    asks(&mut node, at(50), "b", &[('x', 'd', 5, None, 1)]);
    // The wants of `a` count for 60 s.
    assert_eq!(polled(&mut node, at(61)).1, [('x', 'd', 5, None, 1)]);
    let mut ticked = self::node();
    asks(&mut ticked, at(0), "a", &[('x', 'd', 30, None, 1)]);
    ticked.on_tick(at(61));
    assert_eq!(polled(&mut ticked, at(61)).1, [('x', 'd', 0, None, 1)]);
}

/// A node can have a node as its parent, and each gives less time than it has.
#[test]
fn a_node_below_a_node() {
    let mut root = Allocator::new(at(0), EqualWeights);
    let mut middle = Node::new(at(0), "middle", NodeConfig::default());
    let mut leaf = Node::new(at(0), "leaf", NodeConfig::default());
    let config = || config().with_learning_mode_duration(NanosDuration(0));
    root.set_resource(at(0), 'd', config());
    middle.set_resource(at(0), 'd', config().at_level(1));
    leaf.set_resource(at(0), 'd', config().at_level(2));
    let request = ask("a", &[('x', 'd', 30, None, 1)]);
    leaf.on_request(at(0), &request);
    let mut lengths = Vec::new();
    for now in [0, 5].map(at) {
        let up = leaf.poll(now).unwrap();
        let answer = middle.on_request(now, &up);
        lengths.extend(answer.grants.iter().map(|it| it.lease_length));
        leaf.on_response(now, &answer);
        if let Some(up) = middle.poll(now) {
            let answer = root.on_request(now, &up);
            lengths.extend(answer.grants.iter().map(|it| it.lease_length));
            middle.on_response(now, &answer);
        }
    }
    let answer = leaf.on_request(at(5), &request);
    assert_eq!(answer.grants[0].capacity, 30);
    lengths.push(answer.grants[0].lease_length);
    assert_eq!(lengths.len(), 3);
    assert!(
        lengths.is_sorted_by(|above, below| above > below),
        "{lengths:?}"
    );
}
