//! A capacity that is a lease, and claims that stand for several clients:
//! `docs/design/tree.md`.

use super::*;
use crate::Drf;

type Node = Tested<u8, EqualWeights>;

fn clients(count: u64) -> NonZeroU64 {
    NonZeroU64::new(count).expect("at least one client")
}

fn from_parent(algorithm: impl Algorithm<u64> + 'static) -> ResourceConfig<u64, NanosDuration> {
    // The capacity is not used.
    config(7, algorithm).with_capacity_from_parent()
}

/// An allocator whose resource `'r'` has its capacity from a parent.
fn node(algorithm: impl Algorithm<u64> + 'static) -> Node {
    let mut node = Allocator::new(Nanos(0), EqualWeights);
    node.set_resource(Nanos(0), 'r', from_parent(algorithm));
    node
}

fn lease(capacity: u64, expiry: u64) -> ParentLease<u64, Nanos> {
    ParentLease {
        capacity,
        expiry: Nanos(expiry),
        safe_capacity: Some(3),
    }
}

impl<W: Weights<u8>> Tested<u8, W> {
    fn asks_for(
        &mut self,
        now: u64,
        (tenant, client): (u8, u8),
        wants: u64,
        count: u64,
    ) -> Option<Grant<u8, char, u64, NanosDuration>> {
        let mut request = request(client, vec![(tenant, 'r', wants)]);
        request.resources[0].clients = clients(count);
        self.on_request(Nanos(now), &request).grants.pop()
    }

    fn gets(&mut self, now: u64, key: (u8, u8), wants: u64, count: u64) -> Option<u64> {
        let grant = self.asks_for(now, key, wants, count);
        grant.map(|grant| grant.capacity)
    }

    /// Two rounds of (tenant, client, wants, clients). Returns the grants of the
    /// second one.
    fn settle<const N: usize>(&mut self, asks: [(u8, u8, u64, u64); N]) -> [u64; N] {
        let mut round = |now| {
            asks.map(|(tenant, client, wants, count)| {
                let capacity = self.gets(now, (tenant, client), wants, count);
                capacity.expect("a grant")
            })
        };
        round(1);
        round(2)
    }

    fn known(&self, tenant: u8, client: u8) -> Option<StoredLease<u64, Nanos>> {
        self.resources[&'r'].books.get(&(tenant, client)).copied()
    }
}

/// Doorman's `testAlgorithm` (`algorithm_test.go:34-62`) with its subclients: each
/// case is the wants, the subclients and what it should get. With `preload` the
/// books have the wants before that.
#[track_caller]
fn subclients_test(
    config: impl Fn() -> ResourceConfig<u64, NanosDuration>,
    preload: bool,
    cases: [(u64, u64, u64); 3],
) {
    // The capacity is that of the allocator, or a lease.
    for leased in [false, true] {
        let mut allocator: Node = Allocator::new(Nanos(0), EqualWeights);
        if leased {
            let capacity = config().capacity();
            allocator.set_resource(Nanos(0), 'r', config().with_capacity_from_parent());
            allocator.set_parent_lease(Nanos(0), 0, &'r', lease(capacity, LEASE));
        } else {
            allocator.set_resource(Nanos(0), 'r', config());
        }
        let resource = allocator.resources.get_mut(&'r').expect("it was added");
        for (client, (wants, count, _)) in (0..).zip(cases).filter(|_| preload) {
            let known = StoredLease {
                has: 0,
                wants,
                clients: clients(count),
                expiry: Nanos(LEASE),
                refresh_interval: NanosDuration(REFRESH),
            };
            let length = NanosDuration(LEASE);
            resource.books.assign((0, client), known, length);
        }
        for (client, (wants, count, should_get)) in (0..).zip(cases) {
            let got = allocator.gets(0, (0, client), wants, count);
            assert_eq!(got, Some(should_get), "client {client}, leased: {leased}");
        }
    }
}

/// Doorman `algorithm_test.go:156-197`.
#[test]
fn fair_share_passes_the_tests_of_doorman_with_several_clients() {
    let cases = [(1000, 6, 60), (500, 4, 40), (200, 2, 20)];
    subclients_test(|| config(120, FairShare), true, cases);
    let cases = [(2000, 10, 200), (500, 10, 200), (700, 30, 600)];
    subclients_test(|| config(1000, FairShare), true, cases);
}

/// Doorman `algorithm_test.go:242-283`.
#[test]
fn proportional_share_passes_the_tests_of_doorman_with_several_clients() {
    let cases = [(65, 3, 60), (45, 2, 40), (20, 1, 20)];
    subclients_test(|| config(120, ProportionalShare), true, cases);
    let cases = [(65, 3, 65), (45, 2, 45), (20, 1, 10)];
    subclients_test(|| config(120, ProportionalShare), false, cases);
}

/// `docs/design/tree.md`, "The other algorithms".
#[test]
fn static_and_none_grant_without_the_others() {
    let mut below = node(Static);
    below.set_parent_lease(Nanos(0), 0, &'r', lease(100, LEASE));
    assert_eq!(below.gets(1, (0, 0), 150, 2), Some(100));
    assert_eq!(below.gets(1, (0, 1), 80, 1), Some(80));
    let mut below = node(NoAlgorithm);
    below.set_parent_lease(Nanos(0), 0, &'r', lease(100, LEASE));
    assert_eq!(below.gets(1, (0, 0), 150, 2), Some(150));
}

/// `docs/design/tree.md`, "How the capacity is split": X is 0 and Y is 1.
#[test]
fn a_tenant_has_one_share_in_a_tree_of_three_levels() {
    let mut root = allocator(EqualWeights, 100, FairShare);
    let [x_east, x_west, y] = root.settle([(0, 0, 120, 3), (0, 1, 40, 1), (1, 1, 30, 1)]);
    assert_eq!([x_east, x_west, y], [52, 18, 30]);

    let mut east = node(FairShare);
    east.set_parent_lease(Nanos(0), 0, &'r', lease(x_east, LEASE));
    let [leaf_1, leaf_2] = east.settle([(0, 0, 80, 2), (0, 1, 40, 1)]);
    assert_eq!([leaf_1, leaf_2], [34, 18]);

    let mut leaf = node(FairShare);
    leaf.set_parent_lease(Nanos(0), 0, &'r', lease(leaf_1, LEASE));
    assert_eq!(leaf.settle([(0, 0, 40, 1), (0, 1, 40, 1)]), [17, 17]);
}

/// D20: what one tenant leaves is not for the others of this node.
#[test]
fn each_tenant_has_its_own_capacity() {
    let mut below = node(FairShare);
    below.set_parent_lease(Nanos(0), 0, &'r', lease(23, LEASE));
    below.set_parent_lease(Nanos(0), 1, &'r', lease(45, LEASE));
    let asks = [(0, 0, 5, 1), (0, 1, 60, 1), (1, 0, 60, 1), (1, 1, 60, 1)];
    assert_eq!(below.settle(asks), [5, 18, 22, 23]);
    let status = below.status(Nanos(2), &'r').expect("it was added");
    assert_eq!((status.capacity, status.sum_has), (68, 68));
}

/// `docs/design/tree.md`, "Never longer than its own" and "Near the end of a
/// lease".
#[test]
fn a_grant_ends_with_the_lease_of_the_parent() {
    let mut below = node(FairShare);
    below.set_parent_lease(Nanos(0), 0, &'r', lease(100, 100));
    let mut terms = |now| {
        let grant = below.asks_for(now, (0, 0), 50, 1)?;
        assert_eq!((grant.capacity, grant.safe_capacity), (50, Some(3)));
        Some((grant.lease_length.0, grant.refresh_interval.0))
    };
    assert_eq!(terms(30), Some((60, 16)));
    assert_eq!(terms(40), Some((60, 16)));
    assert_eq!(terms(60), Some((40, 16)));
    assert_eq!(terms(80), Some((20, 10)));
    assert_eq!(terms(99), Some((1, 0)));
    // A lease with nothing left is no lease.
    assert_eq!(terms(100), None);
    assert_eq!(terms(101), None);
}

/// `docs/design/deviations.md`, D21.
#[test]
fn without_a_lease_there_is_no_grant_and_the_wants_are_kept() {
    for learning in [false, true] {
        let mut below: Node = Allocator::new(Nanos(0), EqualWeights);
        let config = if learning {
            learning_config(7, FairShare)
        } else {
            config(7, FairShare)
        };
        below.set_resource(Nanos(0), 'r', config.with_capacity_from_parent());
        below.set_resource(Nanos(0), 'o', self::config(10, FairShare));
        below.set_parent_lease(Nanos(0), 1, &'r', lease(100, LEASE));

        let mut both = request(4, vec![(0, 'r', 30), (0, 'o', 30), (1, 'r', 30)]);
        for entry in &mut both.resources {
            entry.has = Some(20);
            entry.clients = clients(2);
        }
        let grants = below.on_request(Nanos(5), &both).grants;
        let granted: Vec<_> = grants.iter().map(|it| (it.tenant, it.resource)).collect();
        assert_eq!(granted, [(0, 'o'), (1, 'r')]);

        let known = below.known(0, 4).expect("the wants are kept");
        assert_eq!((known.wants, known.clients), (30, clients(2)));
        assert_eq!(known.expiry, Nanos(5 + LEASE));
        // What the children hold is what the node says to its parent when it has
        // just started.
        assert_eq!(known.has, if learning { 20 } else { 0 });
        below.on_tick(Nanos(6 + LEASE));
        assert_eq!(below.known(0, 4), None);
    }
}

/// `docs/design/tree.md`, "Restarts".
#[test]
fn learning_mode_gives_back_a_claim_within_the_lease() {
    let mut below: Node = Allocator::new(Nanos(0), EqualWeights);
    let config = learning_config(7, FairShare).with_capacity_from_parent();
    below.set_resource(Nanos(0), 'r', config);
    below.set_parent_lease(Nanos(0), 0, &'r', lease(10, 30));
    let mut claim = request(1, vec![(0, 'r', 80)]);
    claim.resources[0].has = Some(70);
    let grant = &below.on_request(Nanos(10), &claim).grants[0];
    assert_eq!((grant.capacity, grant.lease_length.0), (70, 20));
}

/// `docs/design/open-questions.md`, OQ-S69.
#[test]
fn a_client_that_waits_keeps_what_the_books_say() {
    let saved = SavedResource {
        leases: vec![SavedLease {
            tenant: 0,
            client: 1,
            has: 70,
            wants: 80,
            clients: clients(2),
            lease_length: NanosDuration(LEASE),
        }],
        complete: true,
    };
    let mut below: Node = Allocator::new(Nanos(0), EqualWeights);
    below.take_over(Nanos(0), 'r', from_parent(FairShare), saved);
    assert_eq!(below.gets(1, (0, 1), 90, 2), None);
    assert_eq!(
        below.known(0, 1).map(|it| (it.has, it.wants)),
        Some((70, 90))
    );
    // For as long as the books said, and no longer.
    assert_eq!(below.known(0, 1).map(|it| it.expiry), Some(Nanos(LEASE)));
    below.set_parent_lease(Nanos(2), 0, &'r', lease(100, 2 * LEASE));
    assert_eq!(below.gets(3, (0, 2), 90, 1), Some(30));
    assert_eq!(below.gets(LEASE + 1, (0, 2), 90, 1), Some(90));
}

/// `docs/design/deviations.md`, D24.
#[test]
fn a_new_lease_brings_its_capacity_and_never_an_earlier_end() {
    let mut below = node(FairShare);
    below.set_parent_lease(Nanos(0), 0, &'r', lease(100, 94));
    assert_eq!(below.gets(34, (0, 0), 100, 1), Some(100));
    below.set_parent_lease(Nanos(47), 0, &'r', lease(60, 93));
    let kept = below.parent_lease(Nanos(47), &0, &'r');
    assert_eq!(kept, Some(lease(60, 94)));
    let grant = below.asks_for(48, (0, 0), 100, 1).expect("a grant");
    assert_eq!((grant.capacity, grant.lease_length.0), (60, 46));
    // One that has expired does not count any more.
    assert_eq!(below.parent_lease(Nanos(95), &0, &'r'), None);
    below.set_parent_lease(Nanos(95), 0, &'r', lease(60, 90));
    assert_eq!(below.parent_lease(Nanos(95), &0, &'r'), None);
}

/// D24, for the allocator that grants: the length of its leases goes down.
#[test]
fn a_shorter_renewal_does_not_end_the_books_earlier() {
    let mut allocator: Node = allocator(EqualWeights, 100, FairShare);
    assert_eq!(allocator.ask(0, 0, 0, 100), 100);
    let short = ResourceConfig::new(
        100,
        Box::new(FairShare),
        NanosDuration(20),
        NanosDuration(REFRESH),
    );
    allocator.set_resource(Nanos(1), 'r', short.expect("a valid config"));
    let grant = allocator.asks_for(1, (0, 0), 100, 1).expect("a grant");
    assert_eq!(grant.lease_length.0, 20);
    assert_eq!(allocator.ask(LEASE, 0, 1, 100), 0);
    assert_eq!(allocator.ask(LEASE + 1, 0, 1, 100), 100);
}

/// `docs/design/tree.md`, "The safe capacity".
#[test]
fn the_safe_capacity_is_for_one_machine() {
    let mut root = allocator(EqualWeights, 100, FairShare);
    let safe = |root: &mut Node, client, count| {
        let grant = root.asks_for(0, (0, client), 1, count).expect("a grant");
        grant.safe_capacity
    };
    assert_eq!(safe(&mut root, 0, 4), Some(25));
    assert_eq!(safe(&mut root, 1, 6), Some(10));
    assert_eq!(safe(&mut root, 0, 1), Some(14));
    // A lease that is gone does not count.
    root.give_back(0, 0, 1);
    assert_eq!(safe(&mut root, 0, 2), Some(50));
}

#[test]
fn only_a_resource_with_a_parent_takes_its_lease() {
    let mut below = node(FairShare);
    below.set_resource(Nanos(0), 'o', config(10, FairShare));
    assert!(!below.set_parent_lease(Nanos(0), 0, &'o', lease(50, 50)));
    assert!(!below.set_parent_lease(Nanos(0), 0, &'x', lease(50, 50)));
    assert!(below.set_parent_lease(Nanos(0), 0, &'r', lease(50, 50)));
    // A new configuration keeps the leases, and another allocator has none.
    below.set_resource(Nanos(1), 'r', from_parent(FairShare));
    assert_eq!(below.gets(1, (0, 0), 90, 1), Some(50));
    let known = below.give_up(&'r').expect("it was added");
    below.take_over(Nanos(2), 'r', known, SavedResource::default());
    assert_eq!(below.parent_lease(Nanos(2), &0, &'r'), None);
    // Back to a capacity of its own.
    below.set_resource(Nanos(3), 'r', config(80, FairShare));
    assert_eq!(below.parent_lease(Nanos(3), &0, &'r'), None);
    assert_eq!(below.status(Nanos(3), &'r').map(|it| it.capacity), Some(80));
}

fn group_request(client: u8, writes: (u64, u64), bytes: (u64, u64)) -> Request<u8, u8, char, u64> {
    let mut request = request(client, vec![(0, 'w', writes.0), (0, 'b', bytes.0)]);
    request.resources[0].clients = clients(writes.1);
    request.resources[1].clients = clients(bytes.1);
    request
}

fn capacities(response: &Response<u8, char, u64, NanosDuration>) -> Vec<(char, u64)> {
    let grants = response.grants.iter();
    grants.map(|it| (it.resource, it.capacity)).collect()
}

/// `docs/design/open-questions.md`, OQ-S39.
#[test]
fn a_claim_on_a_group_counts_for_its_largest_number_of_clients() {
    for leased in [false, true] {
        let mut allocator: Node = Allocator::new(Nanos(0), EqualWeights);
        allocator.set_group(['w', 'b'], Box::new(Drf));
        for name in ['w', 'b'] {
            let config = config(120, FairShare);
            if leased {
                allocator.set_resource(Nanos(0), name, config.with_capacity_from_parent());
                allocator.set_parent_lease(Nanos(0), 0, &name, lease(120, LEASE));
            } else {
                allocator.set_resource(Nanos(0), name, config);
            }
        }
        // Client 1 stands for three, though the entry of the bytes says one.
        let asks = [
            group_request(1, (200, 3), (200, 1)),
            group_request(2, (200, 1), (200, 1)),
        ];
        let mut last = Vec::new();
        for _ in 0..3 {
            last = asks
                .iter()
                .map(|ask| capacities(&allocator.on_request(Nanos(0), ask)))
                .collect();
        }
        assert_eq!(last, [[('w', 90), ('b', 90)], [('w', 30), ('b', 30)]]);
    }
}

/// `docs/design/open-questions.md`, OQ-S68.
#[test]
fn a_resource_of_a_group_without_a_lease_does_not_hold_back_the_others() {
    let mut below: Node = Allocator::new(Nanos(0), EqualWeights);
    below.set_group(['w', 'b'], Box::new(Drf));
    for name in ['w', 'b'] {
        below.set_resource(Nanos(0), name, from_parent(FairShare));
    }
    below.set_parent_lease(Nanos(0), 0, &'w', lease(100, LEASE));
    let ask = group_request(1, (80, 1), (80, 1));
    let response = below.on_request(Nanos(1), &ask);
    assert_eq!(capacities(&response), [('w', 80)]);
    below.set_parent_lease(Nanos(2), 0, &'b', lease(20, LEASE));
    let response = below.on_request(Nanos(2), &ask);
    assert_eq!(capacities(&response), [('w', 20), ('b', 20)]);
}

/// `docs/design/failover.md`, "What is saved".
#[test]
fn a_change_of_the_number_of_clients_is_saved() {
    let mut allocator: Node = Allocator::new(Nanos(0), EqualWeights);
    allocator.record_changes();
    allocator.set_resource(Nanos(0), 'r', config(100, FairShare));
    allocator.asks_for(0, (0, 0), 50, 2);
    allocator.take_changes();
    allocator.asks_for(1, (0, 0), 50, 2);
    assert_eq!(allocator.take_changes(), []);
    allocator.asks_for(2, (0, 0), 50, 3);
    let changes = allocator.take_changes();
    let [LeaseChange::Set { lease, .. }] = &changes[..] else {
        panic!("one lease changed: {changes:?}");
    };
    assert_eq!((lease.has, lease.clients), (50, clients(3)));
}

#[derive(Clone, Copy, Debug)]
enum Step {
    /// The tenant, the client, the wants and the number of clients.
    Ask(u8, u8, u64, u64),
    Release(u8, u8),
    Wait(u64),
    /// The parent grants a capacity, for so long.
    Grant(u8, u64, u64),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        8 => (0..TENANTS, 0..CLIENTS, amount(), 1..5_u64)
            .prop_map(|(t, c, wants, count)| Step::Ask(t, c, wants, count)),
        1 => (0..TENANTS, 0..CLIENTS).prop_map(|(t, c)| Step::Release(t, c)),
        3 => (0..LEASE).prop_map(Step::Wait),
        3 => (0..TENANTS, amount(), 0..2 * LEASE)
            .prop_map(|(t, capacity, length)| Step::Grant(t, capacity, length)),
    ]
}

proptest! {
    /// `docs/design/invariants.md`, T1 and T2, with a plain model of the leases of
    /// the parent.
    #[test]
    fn a_node_stays_within_the_leases_of_its_parent(
        proportional: bool,
        steps in prop::collection::vec(step(), 0..80),
    ) {
        let mut below = if proportional { node(ProportionalShare) } else { node(FairShare) };
        let mut now = 0;
        // For each tenant, each lease of the parent: from when, until when, and how
        // much. It ends as the next one starts.
        let mut had: BTreeMap<u8, Vec<(u64, u64, u64)>> = BTreeMap::new();
        for step in steps {
            let valid = |had: &BTreeMap<u8, Vec<_>>, tenant: u8, now| {
                let last: Option<(u64, u64, u64)> = had.get(&tenant)?.last().copied();
                last.filter(|&(_, until, _)| now <= until)
            };
            match step {
                Step::Ask(tenant, client, wants, count) => {
                    below.on_tick(Nanos(now));
                    let others: u64 = (0..CLIENTS)
                        .filter(|other| *other != client)
                        .filter_map(|other| below.held(tenant, other))
                        .sum();
                    let grant = below.asks_for(now, (tenant, client), wants, count);
                    let own = valid(&had, tenant, now).filter(|it| it.1 > now);
                    prop_assert_eq!(grant.is_some(), own.is_some());
                    if let (Some(grant), Some((_, until, capacity))) = (grant, own) {
                        prop_assert!(now + grant.lease_length.0 <= until);
                        prop_assert!(grant.lease_length.0 <= LEASE);
                        prop_assert!(2 * grant.refresh_interval.0 <= grant.lease_length.0);
                        prop_assert!(grant.capacity <= wants);
                        prop_assert!(grant.capacity <= capacity.saturating_sub(others));
                    }
                    let known = below.known(tenant, client).expect("it asked");
                    prop_assert_eq!((known.wants, known.clients), (wants, clients(count)));
                }
                Step::Release(tenant, client) => below.give_back(now, tenant, client),
                Step::Wait(time) => now += time,
                Step::Grant(tenant, capacity, length) => {
                    let until = valid(&had, tenant, now).map_or(0, |it| it.1);
                    let until = until.max(now + length);
                    had.entry(tenant).or_default().push((now, until, capacity));
                    below.set_parent_lease(Nanos(now), tenant, &'r', lease(capacity, now + length));
                }
            }
            // T2.3, and nothing is out once the lease of the node is over.
            below.on_tick(Nanos(now));
            for tenant in 0..TENANTS {
                let held = (0..CLIENTS).filter_map(|client| below.held(tenant, client));
                let held: u128 = held.map(u128::from).sum();
                let list = had.get(&tenant).map_or(&[][..], Vec::as_slice);
                let largest = (0..list.len()).filter_map(|i| {
                    let (_, until, capacity) = list[i];
                    let end = list.get(i + 1).map_or(until, |next| next.0.min(until));
                    (now <= end.saturating_add(LEASE)).then_some(capacity)
                });
                prop_assert!(held <= u128::from(largest.max().unwrap_or(0)));
                if valid(&had, tenant, now).is_none() {
                    prop_assert_eq!(held, 0);
                }
            }
        }
    }
}
