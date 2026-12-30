//! The scenarios of the parent module on a group of two resources, which are
//! decided together with DRF (`docs/design/invariants.md`, I9). The harness
//! checks I1, I2 and I4 to I6 on each resource apart.

use crate::checks::{DRIFT, Mode, SECOND};
use crate::harness::{DISK, Weather, World};
use crate::{FAST, RIGHT, SLOW, STORM};

const NET: char = 'n';

/// 100 of the disk and 1 000 of the network.
fn world(seed: u64, safe_capacity: Option<u64>, rate: u64) -> World {
    World::with_group(seed, &[(DISK, 100), (NET, 1000)], safe_capacity, rate)
}

fn calm() -> World {
    world(0, None, RIGHT)
}

/// One client for one tenant, with its wants of the disk and of the network.
fn join(world: &mut World, id: u8, mode: Mode, tenant: char, wants: [u64; 2]) {
    join_with_clock(world, id, mode, tenant, wants, RIGHT);
}

fn join_with_clock(
    world: &mut World,
    id: u8,
    mode: Mode,
    tenant: char,
    wants: [u64; 2],
    rate: u64,
) {
    let uses = [(tenant, DISK, wants[0]), (tenant, NET, wants[1])];
    world.join_group(id, mode, &uses, rate, DRIFT);
}

fn set_wants(world: &mut World, id: u8, tenant: char, wants: [u64; 2]) {
    world.set_wants_of(id, tenant, DISK, wants[0]);
    world.set_wants_of(id, tenant, NET, wants[1]);
}

/// What each client holds of the disk, then of the network.
fn held(world: &World) -> [Vec<u64>; 2] {
    [world.held_of(DISK), world.held_of(NET)]
}

#[test]
fn steady_demand_below_the_capacities_is_granted_in_full() {
    let mut world = calm();
    join(&mut world, 1, Mode::Safe, 'a', [60, 100]);
    join(&mut world, 2, Mode::Safe, 'b', [40, 900]);
    world.rounds(3);
    assert_eq!(held(&world), [[60, 40], [100, 900]]);
    world.run(100);
    assert_eq!(held(&world), [[60, 40], [100, 900]]);
}

/// The mixes of the paper's example (UCB/EECS-2011-18, §4.1): one tenant uses
/// mostly the network and the other one mostly the disk.
fn two_mixes(world: &mut World) {
    join(world, 1, Mode::Safe, 'a', [100, 2000]);
    join(world, 2, Mode::Safe, 'b', [300, 500]);
}

/// The disk is full when both have two thirds of their dominant resource.
/// The shares are rounded down at each of the two levels.
const TWO_MIXES: [[u64; 2]; 2] = [[33, 66], [660, 111]];

#[test]
fn demand_above_the_capacities_is_shared_by_the_dominant_share_after_three_rounds() {
    let mut world = calm();
    two_mixes(&mut world);
    world.rounds(3);
    assert_eq!(held(&world), TWO_MIXES);
}

#[test]
fn a_spike_takes_only_what_is_fair_and_gives_it_back() {
    let mut world = calm();
    join(&mut world, 1, Mode::Safe, 'a', [50, 100]);
    join(&mut world, 2, Mode::Safe, 'b', [10, 200]);
    world.rounds(3);
    assert_eq!(held(&world), [[50, 10], [100, 200]]);

    // The network is full: `a` has all it wants and `b` takes the rest.
    set_wants(&mut world, 2, 'b', [100, 2000]);
    world.rounds(3);
    assert_eq!(held(&world), [[50, 45], [100, 900]]);

    set_wants(&mut world, 2, 'b', [10, 200]);
    world.rounds(3);
    assert_eq!(held(&world), [[50, 10], [100, 200]]);
}

#[test]
fn an_idle_tenant_lends_its_share_until_it_wakes_up() {
    let mut world = calm();
    two_mixes(&mut world);
    join(&mut world, 3, Mode::Safe, 'c', [0, 0]);
    world.rounds(3);
    let [[a, b], [c, d]] = TWO_MIXES;
    let lent = [[a, b, 0], [c, d, 0]];
    assert_eq!(held(&world), lent);

    set_wants(&mut world, 3, 'c', [100, 0]);
    world.rounds(3);
    // 0.4 of the dominant resource for each.
    assert_eq!(held(&world), [[20, 39, 40], [400, 66, 0]]);

    set_wants(&mut world, 3, 'c', [0, 0]);
    world.rounds(3);
    assert_eq!(held(&world), lent);
}

#[test]
fn a_tenant_that_leaves_frees_its_share_at_once_or_when_its_lease_expires() {
    let mut world = calm();
    two_mixes(&mut world);
    world.rounds(3);
    world.leave(2);
    world.run(1);
    assert_eq!([world.books_of(DISK), world.books_of(NET)], [33, 660]);
    world.rounds(3);
    assert_eq!(held(&world), [[50], [1000]]);

    join(&mut world, 2, Mode::Safe, 'b', [300, 500]);
    world.rounds(3);
    assert_eq!(held(&world), TWO_MIXES);
    world.vanish(1);
    // Its last leases are at most one refresh old.
    world.run(40);
    assert_eq!(held(&world), [[66], [111]]);
    world.run(20);
    world.rounds(3);
    assert_eq!(held(&world), [[99], [166]]);
}

#[test]
fn a_restarted_allocator_learns_and_then_shares_again() {
    let mut world = calm();
    two_mixes(&mut world);
    world.rounds(3);
    world.crash_allocator();
    world.run(10);
    world.start_allocator(FAST);
    join(&mut world, 3, Mode::Safe, 'c', [100, 0]);
    // Learning mode lasts 60 s on a clock that is 5 % fast.
    world.run(57);
    let [[a, b], [c, d]] = TWO_MIXES;
    assert_eq!(held(&world), [[a, b, 0], [c, d, 0]]);
    world.run(1);
    world.rounds(3);
    assert_eq!(held(&world), [[20, 39, 40], [400, 66, 0]]);
}

#[test]
fn clients_fall_back_during_a_partition_and_recover() {
    let mut world = world(0, Some(10), RIGHT);
    join(&mut world, 1, Mode::Pessimistic, 'a', [100, 2000]);
    join(&mut world, 2, Mode::Optimistic, 'b', [300, 500]);
    join(&mut world, 3, Mode::Safe, 'c', [100, 0]);
    world.rounds(3);
    let shares = [[20, 39, 40], [400, 66, 0]];
    assert_eq!(held(&world), shares);

    world.partition();
    world.run(55);
    assert_eq!(world.fallbacks_of(DISK), [0, 300, 10]);
    assert_eq!(world.fallbacks_of(NET), [0, 500, 10]);

    world.heal();
    world.rounds(3);
    assert_eq!(held(&world), shares);
}

#[test]
fn slow_messages_and_clocks_that_drift_break_no_invariant() {
    for (allocator, clients) in [(FAST, SLOW), (SLOW, FAST)] {
        for seed in 0..10 {
            let mut world = world(seed, None, allocator);
            world.weather = STORM;
            for (id, mode, tenant, wants) in [
                (1, Mode::Pessimistic, 'a', [100, 2000]),
                (2, Mode::Optimistic, 'b', [300, 500]),
                (3, Mode::Safe, 'c', [100, 0]),
            ] {
                join_with_clock(&mut world, id, mode, tenant, wants, clients);
            }
            // The mix of the demand moves, so the shares do too.
            for wants in [[10, 100], [100, 100], [0, 0], [100, 2000]] {
                set_wants(&mut world, 1, 'a', wants);
                world.run(150);
            }
            world.weather = Weather::CALM;
            // The last messages of the storm arrive.
            world.run(2 * STORM.delay.1 / SECOND);
            world.rounds(3);
            let shares = [[20, 39, 40], [400, 66, 0]];
            assert_eq!(held(&world), shares, "seed {seed}");
        }
    }
}
