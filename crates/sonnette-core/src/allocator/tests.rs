use super::*;
use crate::Response;
use crate::{Algorithm, FairShare, Nanos, NanosDuration, NoAlgorithm, ProportionalShare, Static};
use proptest::prelude::*;

mod groups;
mod learning;
mod parent;
mod saved;

const LEASE: u64 = 60;
const REFRESH: u64 = 16;

/// The weight of the tenant `i` is the entry `i`, and 1 after the end.
#[derive(Clone, Debug)]
struct Listed(Vec<u64>);

impl Weights<u8> for Listed {
    fn weight(&self, tenant: &u8) -> NonZeroU64 {
        let weight = self.0.get(usize::from(*tenant)).copied().unwrap_or(1);
        NonZeroU64::new(weight).expect("a weight is not zero")
    }
}

type Tested<T, W> = Allocator<u8, T, char, u64, Nanos, W>;

/// The default configuration: learning mode lasts one lease length.
fn learning_config(
    capacity: u64,
    algorithm: impl Algorithm<u64> + 'static,
) -> ResourceConfig<u64, NanosDuration> {
    let (lease, refresh) = (NanosDuration(LEASE), NanosDuration(REFRESH));
    ResourceConfig::new(capacity, Box::new(algorithm), lease, refresh).expect("a valid config")
}

/// Without learning mode: the first request runs the algorithm.
fn config(
    capacity: u64,
    algorithm: impl Algorithm<u64> + 'static,
) -> ResourceConfig<u64, NanosDuration> {
    learning_config(capacity, algorithm).with_learning_mode_duration(NanosDuration::ZERO)
}

/// An allocator with the resource `'r'` and no learning mode.
fn allocator<T: Id, W: Weights<T>>(
    weights: W,
    capacity: u64,
    algorithm: impl Algorithm<u64> + 'static,
) -> Tested<T, W> {
    let mut allocator = Allocator::new(Nanos(0), weights);
    allocator.set_resource(Nanos(0), 'r', config(capacity, algorithm));
    allocator
}

fn request<T>(client: u8, entries: Vec<(T, char, u64)>) -> Request<u8, T, char, u64> {
    let entry = |(tenant, resource, wants)| ResourceRequest {
        tenant,
        resource,
        wants,
        has: None,
        clients: NonZeroU64::MIN,
    };
    Request {
        client,
        seq: 1,
        resources: entries.into_iter().map(entry).collect(),
    }
}

impl<T: Id, W: Weights<T>> Tested<T, W> {
    /// One request for `'r'`. Returns the capacity granted.
    fn ask(&mut self, now: u64, tenant: T, client: u8, wants: u64) -> u64 {
        let request = request(client, vec![(tenant, 'r', wants)]);
        self.on_request(Nanos(now), &request).grants[0].capacity
    }

    fn give_back(&mut self, now: u64, tenant: T, client: u8) {
        let resources = vec![(tenant, 'r')];
        self.on_release(Nanos(now), &Release { client, resources });
    }

    /// The sum of has in the books.
    fn books(&self) -> u128 {
        self.resources[&'r'].books.sum_has()
    }

    fn held(&self, tenant: T, client: u8) -> Option<u64> {
        let lease = self.resources[&'r'].books.get(&(tenant, client));
        lease.map(|lease| lease.has)
    }
}

#[test]
fn a_lone_client_gets_its_wants_up_to_the_capacity() {
    let mut allocator = allocator(EqualWeights, 100, FairShare);
    assert_eq!(allocator.ask(0, (), 0, 80), 80);
    assert_eq!(allocator.ask(1, (), 0, 120), 100);
    assert_eq!(allocator.ask(2, (), 0, 0), 0);
}

#[test]
fn three_clients_hold_their_shares_after_two_rounds() {
    let mut allocator = allocator(EqualWeights, 120, FairShare);
    let round = |allocator: &mut Tested<(), _>, now| {
        [(0, 1000), (1, 60), (2, 10)].map(|(client, wants)| allocator.ask(now, (), client, wants))
    };
    assert_eq!(round(&mut allocator, 0), [120, 0, 0]);
    assert_eq!(round(&mut allocator, 1), [55, 55, 10]);
}

/// `docs/design/algorithms.md`, "How fast the shares converge".
#[test]
fn two_rounds_are_not_enough_in_any_order() {
    let mut allocator = allocator(EqualWeights, 100, FairShare);
    let grants = [1, 2, 2, 1, 1, 2].map(|client| allocator.ask(0, (), client, 100));
    assert_eq!(grants, [100, 0, 0, 50, 50, 50]);
}

/// The same section: what counts is the rounds, not the refreshes of each
/// client.
#[test]
fn three_refreshes_are_not_three_rounds_if_a_client_comes_late() {
    let mut allocator = allocator(EqualWeights, 100, FairShare);
    let grants = [1, 1, 1, 2, 2, 2].map(|client| allocator.ask(0, (), client, 100));
    assert_eq!(grants, [100, 100, 100, 0, 0, 0]);
}

#[test]
fn asking_for_less_frees_the_difference_at_once() {
    let mut allocator = allocator(EqualWeights, 100, FairShare);
    assert_eq!(allocator.ask(0, (), 0, 100), 100);
    assert_eq!(allocator.ask(1, (), 1, 70), 0);
    assert_eq!(allocator.ask(2, (), 0, 30), 30);
    assert_eq!(allocator.ask(3, (), 1, 70), 70);
}

#[test]
fn an_expired_lease_goes_to_the_next_request() {
    let mut allocator = allocator(EqualWeights, 100, FairShare);
    assert_eq!(allocator.ask(0, (), 0, 100), 100);
    // The lease is valid up to its expiry, included.
    assert_eq!(allocator.ask(LEASE, (), 1, 100), 0);
    assert_eq!(allocator.ask(LEASE + 1, (), 1, 100), 100);
    assert_eq!(allocator.held((), 0), None);
}

#[test]
fn a_release_frees_at_once() {
    let mut allocator = allocator(EqualWeights, 100, FairShare);
    assert_eq!(allocator.ask(0, 7, 0, 100), 100);
    // Another tenant, another client, another resource: nothing happens.
    allocator.give_back(1, 8, 0);
    allocator.give_back(1, 7, 1);
    let resources = vec![(7, 'x')];
    allocator.on_release(
        Nanos(1),
        &Release {
            client: 0,
            resources,
        },
    );
    assert_eq!(allocator.books(), 100);
    allocator.give_back(1, 7, 0);
    assert_eq!(allocator.books(), 0);
    assert_eq!(allocator.ask(1, 8, 1, 100), 100);
}

/// `docs/design/algorithms.md`, "Two levels".
#[test]
fn a_tenant_with_two_clients_has_one_share() {
    let mut allocator = allocator(EqualWeights, 90, FairShare);
    let round = |allocator: &mut Tested<char, _>, now| {
        [('X', 1), ('X', 2), ('Y', 1)]
            .map(|(tenant, client)| allocator.ask(now, tenant, client, 60))
    };
    round(&mut allocator, 0);
    assert_eq!(round(&mut allocator, 1), [22, 23, 45]);
}

#[test]
fn a_tenant_counts_for_its_weight() {
    let mut allocator = allocator(Listed(vec![3, 1]), 100, FairShare);
    let round = |allocator: &mut Tested<u8, _>, now| {
        [(0, 1), (0, 2), (1, 1)].map(|(tenant, client)| allocator.ask(now, tenant, client, 80))
    };
    round(&mut allocator, 0);
    assert_eq!(round(&mut allocator, 1), [37, 38, 25]);
}

/// Doorman's `testAlgorithm` (`algorithm_test.go:34-62`): each case asks once
/// and gets its grant. With `preload`, the books have the wants before that,
/// with nothing granted.
#[track_caller]
fn doorman_test<T: Id, W: Weights<T>, const N: usize>(
    weights: W,
    capacity: u64,
    algorithm: impl Algorithm<u64> + 'static,
    preload: bool,
    cases: [(T, u8, u64, u64); N],
) {
    let mut allocator: Tested<T, W> = Allocator::new(Nanos(0), weights);
    allocator.set_resource(Nanos(0), 'r', config(capacity, algorithm));
    let resource = allocator.resources.get_mut(&'r').expect("it was added");
    for (tenant, client, wants, _) in cases.iter().filter(|_| preload) {
        let lease = StoredLease {
            has: 0,
            wants: *wants,
            clients: NonZeroU64::MIN,
            expiry: Nanos(LEASE),
            refresh_interval: NanosDuration(REFRESH),
        };
        let key = (tenant.clone(), *client);
        resource.books.assign(key, lease, NanosDuration(LEASE));
    }
    for (tenant, client, wants, should_get) in cases {
        assert_eq!(allocator.ask(0, tenant, client, wants), should_get);
    }
}

/// Doorman `algorithm_test.go:64-107`.
#[test]
fn none_and_static_pass_the_tests_of_doorman() {
    let cases = [((), 0, 10, 10), ((), 1, 100, 100)];
    doorman_test(EqualWeights, 0, NoAlgorithm, false, cases);
    let cases = [((), 0, 100, 100), ((), 1, 10, 10), ((), 2, 120, 100)];
    doorman_test(EqualWeights, 100, Static, false, cases);
}

/// Doorman `algorithm_test.go:109-153`.
#[test]
fn fair_share_passes_the_tests_of_doorman() {
    let cases = [((), 0, 1000, 55), ((), 1, 60, 55), ((), 2, 10, 10)];
    doorman_test(EqualWeights, 120, FairShare, true, cases);
    let cases = [((), 0, 1000, 60), ((), 1, 50, 50), ((), 2, 10, 10)];
    doorman_test(EqualWeights, 120, FairShare, true, cases);
}

/// Doorman `algorithm_test.go:156-197`. A client with subclients is a tenant
/// with a weight (`docs/design/deviations.md`, D13).
#[test]
fn fair_share_passes_the_subclients_tests_of_doorman() {
    let weights = Listed(vec![6, 4, 2]);
    let cases = [(0, 0, 1000, 60), (1, 0, 500, 40), (2, 0, 200, 20)];
    doorman_test(weights, 120, FairShare, true, cases);
    let weights = Listed(vec![10, 10, 30]);
    let cases = [(0, 0, 2000, 200), (1, 0, 500, 200), (2, 0, 700, 600)];
    doorman_test(weights, 1000, FairShare, true, cases);
}

/// Doorman `algorithm_test.go:199-283`.
#[test]
fn proportional_share_passes_the_tests_of_doorman() {
    let cases = [((), 0, 60, 55), ((), 1, 60, 55), ((), 2, 10, 10)];
    doorman_test(EqualWeights, 120, ProportionalShare, true, cases);
    let cases = [((), 0, 60, 60), ((), 1, 75, 60), ((), 2, 10, 0)];
    doorman_test(EqualWeights, 120, ProportionalShare, false, cases);

    let weights = Listed(vec![3, 2, 1]);
    let cases = [(0, 0, 65, 60), (1, 0, 45, 40), (2, 0, 20, 20)];
    doorman_test(weights.clone(), 120, ProportionalShare, true, cases);
    let cases = [(0, 0, 65, 65), (1, 0, 45, 45), (2, 0, 20, 10)];
    doorman_test(weights, 120, ProportionalShare, false, cases);
}

/// `docs/design/algorithms.md`, "Example: the capacity goes down".
#[test]
fn a_lower_capacity_applies_as_the_clients_ask() {
    let mut allocator = allocator(EqualWeights, 100, FairShare);
    assert_eq!(allocator.ask(0, (), 1, 50), 50);
    assert_eq!(allocator.ask(0, (), 2, 50), 50);
    allocator.set_resource(Nanos(1), 'r', config(50, FairShare));
    assert_eq!(allocator.books(), 100);
    assert_eq!(allocator.ask(2, (), 1, 50), 0);
    assert_eq!(allocator.ask(2, (), 2, 50), 25);
    assert_eq!(allocator.ask(3, (), 1, 50), 25);
    assert_eq!(allocator.books(), 50);
}

#[test]
fn an_unknown_resource_gets_no_grant_and_the_others_do() {
    let mut allocator = allocator(EqualWeights, 100, FairShare);
    allocator.set_resource(Nanos(0), 's', config(10, Static));
    let mut request = request(0, vec![((), 'r', 30), ((), 'x', 30), ((), 's', 30)]);
    request.seq = 42;
    let expected = |resource, capacity, safe_capacity| Grant {
        tenant: (),
        resource,
        capacity,
        lease_length: NanosDuration(LEASE),
        refresh_interval: NanosDuration(REFRESH),
        safe_capacity: Some(safe_capacity),
    };
    let grants = vec![expected('r', 30, 100), expected('s', 10, 10)];
    let response = allocator.on_request(Nanos(0), &request);
    assert_eq!(response, Response { seq: 42, grants });

    allocator.remove_resource(&'r');
    let response = allocator.on_request(Nanos(0), &request);
    assert_eq!(response.grants, [expected('s', 10, 10)]);
    assert_eq!(allocator.status(Nanos(0), &'r'), None);
}

#[test]
fn the_safe_capacity_is_configured_or_an_equal_part() {
    let safe = |allocator: &mut Tested<u8, _>, tenant, client| {
        let request = request(client, vec![(tenant, 'r', 1)]);
        allocator.on_request(Nanos(0), &request).grants[0].safe_capacity
    };
    let mut allocator = allocator(EqualWeights, 100, FairShare);
    assert_eq!(safe(&mut allocator, 0, 0), Some(100));
    assert_eq!(safe(&mut allocator, 0, 1), Some(50));
    // The same client for another tenant is another lease (OQ-S15).
    assert_eq!(safe(&mut allocator, 1, 1), Some(33));

    let configured = config(100, FairShare).with_safe_capacity(7);
    allocator.set_resource(Nanos(0), 'r', configured);
    assert_eq!(safe(&mut allocator, 0, 0), Some(7));
}

/// `docs/design/open-questions.md`, OQ-S12.
#[test]
fn a_time_that_goes_back_is_the_latest_one_seen() {
    let mut allocator = allocator(EqualWeights, 100, FairShare);
    allocator.on_tick(Nanos(1000));
    assert_eq!(allocator.ask(10, (), 0, 100), 100);
    assert_eq!(allocator.ask(1000 + LEASE, (), 1, 100), 0);
    assert_eq!(allocator.ask(1000 + LEASE + 1, (), 1, 100), 100);
    // The status takes the latest time too.
    assert_eq!(allocator.status(Nanos(0), &'r').unwrap().leases, 1);
}

#[test]
fn a_tick_cleans_and_the_status_does_not_count_what_expired() {
    let mut allocator = allocator(EqualWeights, 100, FairShare);
    allocator.ask(0, (), 0, 30);
    allocator.ask(10, (), 1, 90);
    let status = |sum_has, sum_wants, leases| ResourceStatus {
        sum_has,
        sum_wants,
        leases,
        capacity: 100,
        in_learning_mode: false,
    };
    let at = |allocator: &Tested<(), _>, now| allocator.status(Nanos(now), &'r').unwrap();
    assert_eq!(at(&allocator, LEASE), status(100, 120, 2));
    assert_eq!(at(&allocator, LEASE + 1), status(70, 90, 1));
    // Looking changes nothing; a tick does.
    assert_eq!(allocator.resources[&'r'].books.len(), 2);
    allocator.on_tick(Nanos(LEASE + 1));
    assert_eq!(allocator.resources[&'r'].books.len(), 1);
    assert_eq!(at(&allocator, LEASE + 1), status(70, 90, 1));
}

#[test]
fn each_lease_is_listed_until_it_expires() {
    let mut allocator = allocator(EqualWeights, 100, FairShare);
    allocator.set_resource(Nanos(0), 'a', config(10, Static));
    allocator.ask(0, 'Y', 1, 30);
    allocator.ask(10, 'X', 2, 90);
    let at = |now, resource| {
        let mut leases = Vec::new();
        allocator.for_each_lease(Nanos(now), &resource, |tenant, client, lease| {
            leases.push((*tenant, *client, lease.has, lease.wants, lease.expiry.0));
        });
        leases
    };
    let late = ('X', 2, 70, 90, 10 + LEASE);
    assert_eq!(at(LEASE, 'r'), [late, ('Y', 1, 30, 30, LEASE)]);
    assert_eq!(at(LEASE + 1, 'r'), [late]);
    assert_eq!(at(10, 'a'), []);
    assert_eq!(at(10, 'x'), []);
    assert_eq!(allocator.resources().collect::<Vec<_>>(), [&'a', &'r']);
}

#[test]
fn a_new_configuration_keeps_the_leases() {
    let mut allocator = allocator(EqualWeights, 100, FairShare);
    allocator.ask(0, (), 0, 100);
    allocator.set_resource(Nanos(0), 'r', config(200, FairShare));
    assert_eq!(allocator.books(), 100);
}

#[derive(Clone, Copy, Debug)]
enum Op {
    Ask(u8, u8, u64),
    Release(u8, u8),
    Tick,
    /// Time passes.
    Wait(u64),
    SetCapacity(u64),
}

const TENANTS: u8 = 3;
const CLIENTS: u8 = 3;

/// Small amounts, where rounding matters, and the largest ones, where a sum
/// would overflow.
fn amount() -> impl Strategy<Value = u64> {
    prop_oneof![4 => 0..20_u64, 4 => 0..1000_u64, 1 => u64::MAX - 5..=u64::MAX]
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        8 => (0..TENANTS, 0..CLIENTS, amount()).prop_map(|(t, c, wants)| Op::Ask(t, c, wants)),
        1 => (0..TENANTS, 0..CLIENTS).prop_map(|(t, c)| Op::Release(t, c)),
        1 => Just(Op::Tick),
        3 => (0..LEASE).prop_map(Op::Wait),
        1 => amount().prop_map(Op::SetCapacity),
    ]
}

fn ops() -> impl Strategy<Value = Vec<Op>> {
    prop::collection::vec(op(), 0..60)
}

/// One of the two algorithms that respect the capacity.
#[derive(Clone, Copy, Debug)]
enum Kind {
    Fair,
    Proportional,
}

impl Kind {
    fn config(self, capacity: u64) -> ResourceConfig<u64, NanosDuration> {
        match self {
            Self::Fair => config(capacity, FairShare),
            Self::Proportional => config(capacity, ProportionalShare),
        }
    }
}

/// An allocator that is driven by [`Op`]s.
struct Driven {
    allocator: Tested<u8, Listed>,
    kind: Kind,
    capacity: u64,
    now: u64,
}

impl Driven {
    fn new(kind: Kind, weights: Vec<u64>, capacity: u64) -> Self {
        let mut allocator = Allocator::new(Nanos(0), Listed(weights));
        allocator.set_resource(Nanos(0), 'r', kind.config(capacity));
        Self {
            allocator,
            kind,
            capacity,
            now: 0,
        }
    }

    /// Returns the grant of a request.
    fn apply(&mut self, op: Op) -> Option<u64> {
        match op {
            Op::Ask(tenant, client, wants) => {
                return Some(self.allocator.ask(self.now, tenant, client, wants));
            }
            Op::Release(tenant, client) => self.allocator.give_back(self.now, tenant, client),
            Op::Tick => self.allocator.on_tick(Nanos(self.now)),
            Op::Wait(time) => self.now += time,
            Op::SetCapacity(capacity) => {
                self.capacity = capacity;
                let config = self.kind.config(capacity);
                self.allocator.set_resource(Nanos(self.now), 'r', config);
            }
        }
        None
    }

    /// What each client should hold once the shares have converged.
    fn shares(&self, wants: &BTreeMap<(u8, u8), u64>) -> BTreeMap<(u8, u8), u64> {
        let config = self.kind.config(self.capacity);
        let mut tenants: BTreeMap<u8, Vec<(u8, u64)>> = BTreeMap::new();
        for (&(tenant, client), &wants) in wants {
            tenants.entry(tenant).or_default().push((client, wants));
        }
        let of_tenants: Vec<Claim<u64>> = tenants
            .iter()
            .map(|(tenant, clients)| Claim {
                wants: clients
                    .iter()
                    .fold(0, |sum: u64, (_, wants)| sum.saturating_add(*wants)),
                weight: self.allocator.weights.weight(tenant),
            })
            .collect();
        let mut shares = BTreeMap::new();
        for (i, (&tenant, clients)) in tenants.iter().enumerate() {
            let part = config.algorithm().share(self.capacity, &of_tenants, i);
            let claims: Vec<Claim<u64>> = clients
                .iter()
                .map(|&(_, wants)| Claim {
                    wants,
                    weight: NonZeroU64::MIN,
                })
                .collect();
            for (j, &(client, _)) in clients.iter().enumerate() {
                let share = config.algorithm().share(part, &claims, j);
                shares.insert((tenant, client), share);
            }
        }
        shares
    }
}

/// An allocator with a history of its own, still to be played.
fn driven() -> impl Strategy<Value = (Kind, Vec<u64>, u64)> {
    let kind = prop_oneof![Just(Kind::Fair), Just(Kind::Proportional)];
    let weights = prop::collection::vec(1..5_u64, usize::from(TENANTS));
    (kind, weights, amount())
}

/// The wants of some clients, at least one, and three orders to ask in.
type Rounds = (BTreeMap<(u8, u8), u64>, Vec<Vec<(u8, u8)>>);

fn rounds() -> impl Strategy<Value = Rounds> {
    let wants = prop::collection::btree_map((0..TENANTS, 0..CLIENTS), amount(), 1..=9);
    wants.prop_flat_map(|wants| {
        let keys: Vec<(u8, u8)> = wants.keys().copied().collect();
        let orders = prop::collection::vec(Just(keys).prop_shuffle(), 3);
        (Just(wants), orders)
    })
}

proptest! {
    /// `docs/design/invariants.md`, I1.3: the capacity never goes down.
    #[test]
    fn the_books_never_exceed_the_capacity((kind, weights, capacity) in driven(), ops in ops()) {
        let mut driven = Driven::new(kind, weights, capacity);
        for op in ops {
            let op = match op {
                Op::SetCapacity(capacity) => Op::SetCapacity(capacity.max(driven.capacity)),
                op => op,
            };
            driven.apply(op);
            prop_assert!(driven.allocator.books() <= u128::from(driven.capacity));
        }
    }

    /// `docs/design/invariants.md`, I1.1 and I1.2, and D8: any capacity.
    #[test]
    fn a_grant_is_bounded_by_what_the_others_leave(
        (kind, weights, capacity) in driven(),
        ops in ops(),
    ) {
        let mut driven = Driven::new(kind, weights, capacity);
        for op in ops {
            let before = driven.allocator.books();
            let grant = driven.apply(op);
            let after = driven.allocator.books();
            let capacity = u128::from(driven.capacity);
            prop_assert!(after <= before.max(capacity));
            if let (Op::Ask(_, _, wants), Some(grant)) = (op, grant) {
                let others = after - u128::from(grant);
                prop_assert!(grant <= wants);
                prop_assert!(u128::from(grant) <= capacity.saturating_sub(others));
            }
        }
    }

    /// `docs/design/algorithms.md`, "How fast the shares converge".
    #[test]
    fn everybody_holds_its_share_after_three_rounds(
        (kind, weights, capacity) in driven(),
        ops in ops(),
        (wants, orders) in rounds(),
    ) {
        let mut driven = Driven::new(kind, weights, capacity);
        for op in ops {
            driven.apply(op);
        }
        // The others are gone.
        for tenant in 0..TENANTS {
            for client in 0..CLIENTS {
                if !wants.contains_key(&(tenant, client)) {
                    driven.apply(Op::Release(tenant, client));
                }
            }
        }
        for order in orders {
            for (tenant, client) in order {
                driven.apply(Op::Ask(tenant, client, wants[&(tenant, client)]));
            }
        }
        for ((tenant, client), share) in driven.shares(&wants) {
            prop_assert_eq!(driven.allocator.held(tenant, client), Some(share));
        }
    }

    /// `docs/design/lease-protocol.md`, "Capacity that changes", and
    /// `docs/design/invariants.md`, I1.
    #[test]
    fn new_weights_give_new_shares_after_three_rounds(
        (kind, weights, capacity) in driven(),
        new_weights in prop::collection::vec(1..5_u64, usize::from(TENANTS)),
        (wants, orders) in rounds(),
    ) {
        let mut driven = Driven::new(kind, weights, capacity);
        // Three rounds with the old weights, then three with the new ones.
        for turn in 0..2 {
            for (tenant, client) in orders.iter().flatten().copied() {
                driven.apply(Op::Ask(tenant, client, wants[&(tenant, client)]));
                prop_assert!(driven.allocator.books() <= u128::from(capacity));
            }
            for ((tenant, client), share) in driven.shares(&wants) {
                prop_assert_eq!(driven.allocator.held(tenant, client), Some(share));
            }
            if turn == 0 {
                let books = driven.allocator.books();
                driven.allocator.set_weights(Listed(new_weights.clone()));
                prop_assert_eq!(driven.allocator.books(), books);
            }
        }
    }

    /// Any time, cleaned or not, and one that goes back.
    #[test]
    fn the_leases_add_up_to_the_status(
        (kind, weights, capacity) in driven(),
        ops in ops(),
        ahead in 0..2 * LEASE,
    ) {
        let mut driven = Driven::new(kind, weights, capacity);
        for op in ops {
            driven.apply(op);
            for now in [0, driven.now, driven.now + ahead] {
                let mut keys = Vec::new();
                let (mut has, mut wants) = (0, 0);
                driven.allocator.for_each_lease(Nanos(now), &'r', |tenant, client, lease| {
                    keys.push((*tenant, *client));
                    has += u128::from(lease.has);
                    wants += u128::from(lease.wants);
                });
                let status = driven.allocator.status(Nanos(now), &'r').unwrap();
                prop_assert_eq!((has, wants), (status.sum_has, status.sum_wants));
                prop_assert_eq!(keys.len(), status.leases);
                prop_assert!(keys.is_sorted_by(|a, b| a < b));
            }
        }
    }

    /// `docs/design/invariants.md`, I8.
    #[test]
    fn the_same_calls_give_the_same_answers((kind, weights, capacity) in driven(), ops in ops()) {
        let run = || {
            let mut driven = Driven::new(kind, weights.clone(), capacity);
            let step = |&op: &Op| {
                let grant = driven.apply(op);
                (grant, driven.allocator.status(Nanos(driven.now), &'r'))
            };
            ops.iter().map(step).collect::<Vec<_>>()
        };
        prop_assert_eq!(run(), run());
    }
}
