//! An allocator and its clients together, with no IO.
//!
//! The scenarios are those of Doorman's own simulation (design.md:767-787:
//! demand that varies, spikes, a server that fails), with partitions and
//! clocks that drift. The harness checks I1, I2, I4, I5 and I6 of
//! `docs/design/invariants.md` at every step; the tests check I7, the shares.

mod bites;
mod checks;
mod groups;
mod harness;

use checks::{DRIFT, Mode, SECOND};
use harness::{Weather, World};

/// The rate of a clock that is right, and the two extremes that the default
/// configuration allows, in parts per million.
const RIGHT: u64 = 1_000_000;
const SLOW: u64 = RIGHT - DRIFT;
const FAST: u64 = RIGHT + DRIFT;

fn world(capacity: u64) -> World {
    World::new(0, capacity, None, RIGHT)
}

#[test]
fn steady_demand_below_the_capacity_is_granted_in_full() {
    let mut world = world(100);
    // Client 1 works for two tenants.
    world.join(1, Mode::Safe, &[('a', 20), ('b', 10)]);
    world.join(2, Mode::Safe, &[('a', 30)]);
    world.rounds(3);
    assert_eq!(world.held(), [20, 10, 30]);

    let before = world.admitted.clone();
    world.run(100);
    assert_eq!(world.held(), [20, 10, 30]);
    for (key, rate) in [((1, 'a'), 20), ((1, 'b'), 10), ((2, 'a'), 30)] {
        let admitted = world.admitted[&key] - before[&key];
        assert!(
            (rate * 95..=rate * 101).contains(&admitted),
            "{key:?} admitted {admitted} in 100 s at {rate}/s"
        );
    }
}

#[test]
fn demand_above_the_capacity_is_shared_fairly_after_three_rounds() {
    // Doorman's algorithm_test.go:132-153.
    let mut doorman = world(120);
    doorman.join(1, Mode::Safe, &[('a', 1000)]);
    doorman.join(2, Mode::Safe, &[('b', 50)]);
    doorman.join(3, Mode::Safe, &[('c', 10)]);
    doorman.rounds(3);
    assert_eq!(doorman.held(), [60, 50, 10]);

    // `docs/design/algorithms.md`, "Two levels".
    let mut tenants = world(90);
    tenants.join(1, Mode::Safe, &[('x', 60)]);
    tenants.run(5);
    tenants.join(2, Mode::Safe, &[('x', 60)]);
    tenants.run(5);
    tenants.join(3, Mode::Safe, &[('y', 60)]);
    tenants.run(1);
    assert_eq!(tenants.held(), [60, 30, 0], "the first ones took it all");
    tenants.rounds(3);
    assert_eq!(tenants.held(), [22, 23, 45]);
}

#[test]
fn a_spike_takes_only_what_is_fair_and_gives_it_back() {
    let mut world = world(100);
    world.join(1, Mode::Safe, &[('a', 20)]);
    world.join(2, Mode::Safe, &[('b', 20)]);
    world.join(3, Mode::Safe, &[('c', 60)]);
    world.rounds(3);
    assert_eq!(world.held(), [20, 20, 60]);

    world.set_wants(2, 'b', 200);
    world.rounds(3);
    assert_eq!(world.held(), [20, 40, 40]);

    world.set_wants(2, 'b', 20);
    // A large change is sent after 5 s, long before the next refresh.
    world.run(6);
    assert_eq!(world.held(), [20, 20, 40]);
    world.rounds(3);
    assert_eq!(world.held(), [20, 20, 60]);
}

#[test]
fn an_idle_tenant_lends_its_share_until_it_wakes_up() {
    let mut world = world(100);
    world.join(1, Mode::Safe, &[('a', 80)]);
    world.join(2, Mode::Safe, &[('b', 80)]);
    world.join(3, Mode::Safe, &[('c', 0)]);
    world.rounds(3);
    assert_eq!(world.held(), [50, 50, 0]);

    world.set_wants(3, 'c', 80);
    world.rounds(3);
    assert_eq!(world.held(), [33, 33, 34]);

    world.set_wants(3, 'c', 0);
    world.rounds(3);
    assert_eq!(world.held(), [50, 50, 0]);
}

#[test]
fn a_tenant_that_leaves_frees_its_share_at_once_or_when_its_lease_expires() {
    let mut world = world(90);
    for (id, tenant) in [(1, 'a'), (2, 'b'), (3, 'c')] {
        world.join(id, Mode::Safe, &[(tenant, 60)]);
    }
    world.rounds(3);
    assert_eq!(world.held(), [30, 30, 30]);

    world.leave(3);
    // The release arrives. Nobody has had the time to refresh and take it.
    world.run(1);
    assert_eq!(world.books(), 60);
    world.rounds(3);
    assert_eq!(world.held(), [45, 45]);

    world.vanish(2);
    // Its last lease is at most one refresh old, so it is still out.
    world.run(40);
    assert_eq!((world.held(), world.books()), (vec![45], 90));
    // Now it has expired.
    world.run(20);
    world.rounds(3);
    assert_eq!(world.held(), [60]);
}

#[test]
fn a_restarted_allocator_learns_and_then_shares_again() {
    let mut world = world(90);
    world.join(1, Mode::Safe, &[('x', 60)]);
    world.join(2, Mode::Safe, &[('x', 60)]);
    world.join(3, Mode::Safe, &[('y', 60)]);
    world.rounds(3);
    assert_eq!(world.held(), [22, 23, 45]);

    world.peak = 0;
    world.crash_allocator();
    world.run(10);
    world.start_allocator(FAST);
    world.join(4, Mode::Safe, &[('z', 60)]);
    // Learning mode lasts 60 s on a clock that is 5 % fast.
    world.run(57);
    assert_eq!(
        world.held(),
        [22, 23, 45, 0],
        "everybody keeps what it had, and the new client gets zero"
    );
    world.run(1);
    assert_eq!(world.peak, 90, "the restart gives nothing out twice");

    world.rounds(3);
    assert_eq!(world.held(), [15, 15, 30, 30]);
}

#[test]
fn clients_fall_back_during_a_partition_and_recover() {
    let mut world = World::new(0, 90, Some(10), RIGHT);
    world.join(1, Mode::Pessimistic, &[('a', 60)]);
    world.join(2, Mode::Optimistic, &[('b', 60)]);
    world.join(3, Mode::Safe, &[('c', 60)]);
    world.rounds(3);
    assert_eq!(world.held(), [30, 30, 30]);

    world.partition();
    // A lease is good for 54 s, and at most 16 s old.
    world.run(37);
    assert_eq!(world.held(), [30, 30, 30]);
    world.run(18);
    assert_eq!(world.fallbacks(), [0, 60, 10]);
    let before = world.admitted.clone();
    world.run(100);
    assert_eq!(world.fallbacks(), [0, 60, 10]);
    assert_eq!(world.admitted[&(1, 'a')], before[&(1, 'a')]);
    for (key, rate) in [((2, 'b'), 60), ((3, 'c'), 10)] {
        let admitted = world.admitted[&key] - before[&key];
        assert!(
            (rate * 95..=rate * 101).contains(&admitted),
            "{key:?} admitted {admitted} in 100 s at {rate}/s"
        );
    }

    world.heal();
    world.rounds(3);
    assert_eq!(world.held(), [30, 30, 30]);
}

/// Up to 3 s each way, so that some answers come after the request timeout.
const STORM: Weather = Weather {
    delay: (0, 3 * SECOND),
    lost: 10,
    doubled: 10,
};

#[test]
fn slow_messages_and_clocks_that_drift_break_no_invariant() {
    for (allocator, clients) in [(FAST, SLOW), (SLOW, FAST)] {
        for seed in 0..10 {
            let mut world = World::new(seed, 90, None, allocator);
            world.weather = STORM;
            for (id, mode, tenant) in [
                (1, Mode::Pessimistic, 'a'),
                (2, Mode::Optimistic, 'b'),
                (3, Mode::Safe, 'c'),
            ] {
                world.join_with_clock(id, mode, &[(tenant, 60)], clients, DRIFT);
            }
            // The demand moves, so the shares do too.
            for wants in [10, 60, 0, 60] {
                world.set_wants(1, 'a', wants);
                world.run(150);
            }
            world.weather = Weather::CALM;
            // The last messages of the storm arrive.
            world.run(6);
            world.rounds(3);
            assert_eq!(world.held(), [30, 30, 30], "seed {seed}");
        }
    }
}

#[test]
fn the_same_seed_gives_the_same_run() {
    let run = |seed| {
        let mut world = World::new(seed, 90, None, FAST);
        world.weather = STORM;
        world.join(1, Mode::Safe, &[('a', 60)]);
        world.join(2, Mode::Safe, &[('b', 60)]);
        world.run(300);
        world.admitted
    };
    assert_eq!(run(1), run(1));
    assert_ne!(run(1), run(2));
}
