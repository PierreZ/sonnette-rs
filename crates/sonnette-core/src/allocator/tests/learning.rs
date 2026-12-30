//! Learning mode: `docs/design/failover.md` and `docs/design/invariants.md`,
//! I6.

use super::*;

/// An allocator that was created at `start`, with the resource `'r'`.
fn restarted(start: u64, capacity: u64) -> Tested<(), EqualWeights> {
    let mut allocator = Allocator::new(Nanos(start), EqualWeights);
    let config = learning_config(capacity, FairShare);
    allocator.set_resource(Nanos(start), 'r', config);
    allocator
}

impl<T: Id, W: Weights<T>> Tested<T, W> {
    /// One request for `'r'` that says what the client has.
    fn claim(&mut self, now: u64, tenant: T, client: u8, wants: u64, has: Option<u64>) -> u64 {
        let mut request = request(client, vec![(tenant, 'r', wants)]);
        request.resources[0].has = has;
        self.on_request(Nanos(now), &request).grants[0].capacity
    }

    fn is_learning(&self, now: u64) -> bool {
        self.status(Nanos(now), &'r').unwrap().in_learning_mode
    }
}

/// Doorman `server_test.go:339-383` (`TestLearningMode`), where the same
/// client asks each time. The capacity is 100.
#[test]
fn learning_mode_passes_the_test_of_doorman() {
    let mut allocator = restarted(0, 100);
    assert_eq!(allocator.claim(0, (), 0, 30, Some(20)), 20);
    assert_eq!(allocator.claim(0, (), 0, 90, Some(90)), 90);

    // The test then forgets the leases and moves the start to the past.
    let mut allocator = restarted(0, 100);
    assert_eq!(allocator.claim(2 * LEASE, (), 0, 120, Some(120)), 100);
}

#[test]
fn claims_are_given_back_above_the_capacity() {
    let mut allocator = restarted(0, 100);
    assert_eq!(allocator.claim(0, (), 0, 30, Some(20)), 20);
    assert_eq!(allocator.claim(0, (), 1, 90, Some(90)), 90);
    assert_eq!(allocator.books(), 110);
}

#[test]
fn a_new_client_gets_zero_and_its_share_one_tick_after_the_end() {
    let mut allocator = restarted(0, 100);
    assert_eq!(allocator.claim(LEASE, (), 0, 80, None), 0);
    assert_eq!(allocator.claim(LEASE + 1, (), 0, 80, None), 80);
}

/// The grant is a normal lease in all but its capacity.
#[test]
fn a_learned_lease_is_recorded_as_any_other() {
    let mut allocator = restarted(0, 100);
    let mut request = request(0, vec![((), 'r', 30)]);
    request.resources[0].has = Some(20);
    let grants = vec![Grant {
        tenant: (),
        resource: 'r',
        capacity: 20,
        lease_length: NanosDuration(LEASE),
        refresh_interval: NanosDuration(REFRESH),
        safe_capacity: Some(100),
    }];
    let response = allocator.on_request(Nanos(5), &request);
    assert_eq!(response, Response { seq: 1, grants });
    let lease = StoredLease {
        has: 20,
        wants: 30,
        clients: NonZeroU64::MIN,
        expiry: Nanos(5 + LEASE),
        refresh_interval: NanosDuration(REFRESH),
    };
    assert_eq!(allocator.resources[&'r'].books.get(&((), 0)), Some(&lease));
}

/// `docs/design/deviations.md`, D17.
#[test]
fn learning_mode_includes_its_last_instant() {
    let start = 1000;
    let mut allocator = restarted(start, 100);
    for now in [start, start + LEASE] {
        assert!(allocator.is_learning(now));
        assert_eq!(allocator.claim(now, (), 0, 100, Some(7)), 7);
    }
    assert!(!allocator.is_learning(start + LEASE + 1));
    let grant = allocator.claim(start + LEASE + 1, (), 0, 100, Some(7));
    assert_eq!(grant, 100);
}

#[test]
fn the_duration_can_be_configured() {
    let mut allocator: Tested<(), _> = Allocator::new(Nanos(10), EqualWeights);
    let config = learning_config(100, FairShare).with_learning_mode_duration(NanosDuration(3));
    allocator.set_resource(Nanos(10), 'r', config);
    assert!(allocator.is_learning(13));
    assert!(!allocator.is_learning(14));
}

#[test]
fn a_duration_of_zero_is_no_learning_mode() {
    let mut allocator: Tested<(), _> = Allocator::new(Nanos(10), EqualWeights);
    allocator.set_resource(Nanos(10), 'r', config(100, FairShare));
    assert!(!allocator.is_learning(10));
    assert_eq!(allocator.claim(10, (), 0, 80, Some(5)), 80);
}

#[test]
fn a_resource_that_comes_late_shares_the_start_of_the_allocator() {
    let mut allocator: Tested<(), _> = Allocator::new(Nanos(0), EqualWeights);
    allocator.set_resource(Nanos(LEASE - 1), 'r', learning_config(100, FairShare));
    assert_eq!(allocator.claim(LEASE, (), 0, 80, None), 0);
    assert_eq!(allocator.claim(LEASE + 1, (), 0, 80, None), 80);
    // One that comes after the end never learns.
    allocator.set_resource(Nanos(LEASE + 1), 's', learning_config(100, FairShare));
    let status = allocator.status(Nanos(LEASE + 1), &'s').unwrap();
    assert!(!status.in_learning_mode);
}

/// Doorman resource.go:115-125: `LoadConfig` leaves the end time alone.
#[test]
fn a_new_configuration_does_not_move_the_end() {
    let mut allocator = restarted(0, 100);
    allocator.set_resource(Nanos(1), 'r', config(100, FairShare));
    assert!(allocator.is_learning(LEASE));
    let longer =
        learning_config(100, FairShare).with_learning_mode_duration(NanosDuration(10 * LEASE));
    allocator.set_resource(Nanos(2), 'r', longer);
    assert!(!allocator.is_learning(LEASE + 1));
}

#[test]
fn a_release_works_in_learning_mode() {
    let mut allocator = restarted(0, 100);
    allocator.claim(0, (), 0, 30, Some(20));
    allocator.claim(0, (), 1, 90, Some(90));
    allocator.give_back(1, (), 1);
    assert_eq!(allocator.books(), 20);
    assert_eq!(allocator.held((), 1), None);
}

#[test]
fn a_restart_gives_back_the_leases_then_the_shares() {
    let mut old = restarted(0, 120);
    let mut wants = [1000, 60, 10];
    let mut held = [None; 3];
    let round =
        |allocator: &mut Tested<(), _>, now, wants: [u64; 3], held: &mut [Option<u64>; 3]| {
            for ((client, wants), has) in (0..).zip(wants).zip(held) {
                *has = Some(allocator.claim(now, (), client, wants, *has));
            }
        };
    for i in 0..6 {
        round(&mut old, LEASE + 1 + i, wants, &mut held);
    }
    let steady = [Some(55), Some(55), Some(10)];
    assert_eq!(held, steady);
    let books = old.books();
    drop(old);

    let start = LEASE + 10;
    let mut new = restarted(start, 120);
    round(&mut new, start + 1, wants, &mut held);
    assert_eq!(held, steady);
    assert_eq!(new.books(), books);
    // More demand moves nothing before the end.
    wants[2] = 1000;
    round(&mut new, start + LEASE, wants, &mut held);
    assert_eq!(held, steady);
    assert_eq!(new.books(), books);

    round(&mut new, start + LEASE + 1, wants, &mut held);
    round(&mut new, start + LEASE + 2, wants, &mut held);
    assert_eq!(held, [Some(40); 3]);
}

#[test]
fn over_full_books_shrinks_to_the_capacity() {
    let mut allocator = restarted(0, 100);
    for client in 0..4 {
        assert_eq!(allocator.claim(LEASE, (), client, 100, Some(50)), 50);
    }
    let mut books = allocator.books();
    assert_eq!(books, 200);
    let grants = [0, 1, 2, 3, 0, 1, 2, 3].map(|client| {
        let grant = allocator.claim(LEASE + 1, (), client, 100, Some(50));
        assert!(allocator.books() <= books.max(100));
        books = allocator.books();
        grant
    });
    // The first ones wait for the others to shrink.
    assert_eq!(grants, [0, 0, 25, 25, 25, 25, 25, 25]);
    assert_eq!(books, 100);
}

/// What a client says it has.
fn has() -> impl Strategy<Value = Option<u64>> {
    prop::option::of(amount())
}

/// Requests in learning mode: when, who, wants and has.
fn claims() -> impl Strategy<Value = Vec<(u64, u8, u8, u64, Option<u64>)>> {
    let claim = (0..=LEASE, 0..TENANTS, 0..CLIENTS, amount(), has());
    prop::collection::vec(claim, 0..40)
}

fn learner(kind: Kind, weights: Vec<u64>, capacity: u64) -> Tested<u8, Listed> {
    let mut allocator = Allocator::new(Nanos(0), Listed(weights));
    let config = kind
        .config(capacity)
        .with_learning_mode_duration(NanosDuration(LEASE));
    allocator.set_resource(Nanos(0), 'r', config);
    allocator
}

proptest! {
    /// `docs/design/invariants.md`, I6.
    #[test]
    fn a_grant_in_learning_mode_is_what_the_client_has(
        (kind, weights, capacity) in driven(),
        claims in claims(),
    ) {
        let mut allocator = learner(kind, weights, capacity);
        for (now, tenant, client, wants, has) in claims {
            let grant = allocator.claim(now, tenant, client, wants, has);
            prop_assert_eq!(grant, has.unwrap_or(0));
            prop_assert_eq!(allocator.held(tenant, client), Some(grant));
        }
    }

    /// `docs/design/failover.md`, "Leaving learning mode": whatever the
    /// clients claimed, one round brings the books to the capacity and two
    /// bring the shares.
    #[test]
    fn two_rounds_after_learning_mode_everybody_holds_its_share(
        (kind, weights, capacity) in driven(),
        (wants, orders) in rounds(),
        claimed in prop::collection::vec(has(), usize::from(TENANTS * CLIENTS)),
    ) {
        let mut allocator = learner(kind, weights, capacity);
        for ((&(tenant, client), &wants), has) in wants.iter().zip(claimed) {
            allocator.claim(LEASE, tenant, client, wants, has);
        }
        let limit = u128::from(capacity);
        for order in &orders[..2] {
            for &(tenant, client) in order {
                let before = allocator.books();
                allocator.ask(LEASE + 1, tenant, client, wants[&(tenant, client)]);
                prop_assert!(allocator.books() <= before.max(limit));
            }
            prop_assert!(allocator.books() <= limit);
        }
        let driven = Driven { allocator, kind, capacity, now: LEASE + 1 };
        for ((tenant, client), share) in driven.shares(&wants) {
            prop_assert_eq!(driven.allocator.held(tenant, client), Some(share));
        }
    }
}
