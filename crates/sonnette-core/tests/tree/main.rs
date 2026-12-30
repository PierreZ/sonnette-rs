//! Trees of allocators, with no IO: `docs/design/tree.md`.

mod drift;
mod harness;
mod shares;
mod shortfall;

use harness::{NODES, ROOT, SECOND, World};

const DISK: char = 'd';
const LEAF_1: u8 = NODES;
const LEAF_2: u8 = NODES + 1;
const LEAF_3: u8 = NODES + 2;
const EAST: u8 = NODES + 10;
const WEST: u8 = NODES + 11;

/// The tree of `docs/design/tree.md`, "Words".
const THREE_LEVELS: [(u8, u8); 5] = [
    (EAST, ROOT),
    (WEST, ROOT),
    (LEAF_1, EAST),
    (LEAF_2, EAST),
    (LEAF_3, WEST),
];

/// The capacity is 100. X wants 40 on each of the machines 0 to 3, Y wants 30 on
/// machine 4.
fn full_tree() -> World {
    let mut world = World::new(&[(DISK, 100)], 20, &THREE_LEVELS);
    for (id, leaf) in [(0, LEAF_1), (1, LEAF_1), (2, LEAF_2), (3, LEAF_3)] {
        world.wants(id, leaf, &[('x', DISK, 40)]);
        // They do not ask at the same time.
        world.run(1_300 * SECOND / 1_000);
    }
    world.wants(4, LEAF_3, &[('y', DISK, 30)]);
    world.run(world.convergence(0));
    world.peak = 0;
    world
}

const X: [u64; 5] = [17, 17, 18, 18, 0];
const Y: [u64; 5] = [0, 0, 0, 0, 30];

#[test]
fn three_levels_share_as_in_the_design() {
    let mut world = full_tree();
    assert_eq!(world.all_held('x', DISK), X);
    assert_eq!(world.all_held('y', DISK), Y);
    world.run(200 * SECOND);
    assert_eq!(world.all_held('x', DISK), X);
    assert_eq!(world.peak, 100);
}

#[test]
fn a_tenant_on_two_leaves_gets_one_share() {
    let mut world = World::new(&[(DISK, 90)], 10, &[(LEAF_1, ROOT), (LEAF_2, ROOT)]);
    world.wants(0, LEAF_1, &[('x', DISK, 60)]);
    world.wants(1, LEAF_2, &[('x', DISK, 60), ('y', DISK, 60)]);
    world.run(world.convergence(0));
    assert_eq!(world.all_held('x', DISK), [22, 23]);
    assert_eq!(world.all_held('y', DISK), [0, 45]);
}

/// `docs/design/open-questions.md`, OQ-S35.
#[test]
fn the_clients_of_a_tenant_can_differ_from_one_allocator() {
    let mut world = World::new(&[(DISK, 100)], 10, &[(LEAF_1, ROOT), (LEAF_2, ROOT)]);
    world.wants(0, LEAF_1, &[('x', DISK, 1)]);
    world.wants(1, LEAF_1, &[('x', DISK, 100)]);
    world.wants(2, LEAF_2, &[('x', DISK, 100)]);
    world.run(world.convergence(0));
    assert_eq!(world.all_held('x', DISK), [1, 65, 34]);
}

/// The others go on, and nothing is given out twice: neither while the process is
/// down, nor while it listens and learns.
fn restart(ids: &[u8], down: u64) {
    let mut world = full_tree();
    for id in ids {
        world.crash(*id);
    }
    world.run(down);
    for id in ids {
        world.start(*id);
    }
    // Learning mode lasts 60 s.
    for second in 0..120 {
        world.run(SECOND);
        assert_eq!(world.all_held('x', DISK), X, "{ids:?} after {second} s");
        assert_eq!(world.all_held('y', DISK), Y, "{ids:?} after {second} s");
    }
    assert_eq!(world.peak, 100, "{ids:?} gave something out twice");

    world.wants(9, LEAF_1, &[('z', DISK, 60)]);
    world.run(world.convergence(0));
    assert_eq!(world.all_held('z', DISK), [0, 0, 0, 0, 0, 35], "{ids:?}");
    assert_eq!(world.total_held(DISK), 100, "{ids:?}");
}

#[test]
fn a_leaf_restarts() {
    restart(&[LEAF_1], 0);
    restart(&[LEAF_1], 3 * SECOND);
    restart(&[LEAF_3], 3 * SECOND);
}

#[test]
fn a_node_in_the_middle_restarts() {
    restart(&[EAST], 0);
    restart(&[EAST], 3 * SECOND);
    restart(&[WEST], 3 * SECOND);
}

#[test]
fn the_root_restarts() {
    restart(&[ROOT], 3 * SECOND);
}

/// Nobody knows anything but the machines: the claims go up to the root.
#[test]
fn everything_but_the_machines_restarts() {
    restart(&[ROOT, EAST, WEST, LEAF_1, LEAF_2, LEAF_3], 3 * SECOND);
}

/// The leases below end with the one of the node, and the capacity goes to the others.
#[test]
fn a_leaf_that_never_comes_back_frees_its_part() {
    let mut world = full_tree();
    world.crash(LEAF_1);
    world.run(60 * SECOND);
    assert_eq!(world.all_held('x', DISK)[..2], [0, 0]);
    world.run(60 * SECOND + world.convergence(0));
    // The other two want 40 each, and Y has 30.
    assert_eq!(world.all_held('x', DISK), [0, 0, 35, 35, 0]);
    assert_eq!(world.total_held(DISK), 100);
    // A shortfall is possible on the way: the node above leaf 1 can give machine 2 the
    // 40 that it wants from what is free, before the root lowers that node to 35.
    assert!(world.peak <= 40 + 35 + 30, "{}", world.peak);
}

/// `docs/design/tree.md`, "Shortfall".
#[test]
fn a_parent_lowers_a_child() {
    let mut world = World::new(&[(DISK, 120)], 20, &[(LEAF_1, ROOT), (LEAF_2, ROOT)]);
    world.wants(0, LEAF_1, &[('x', DISK, 60)]);
    world.wants(1, LEAF_1, &[('x', DISK, 60)]);
    world.run(world.convergence(0));
    assert_eq!(world.all_held('x', DISK), [60, 60]);
    world.wants(2, LEAF_2, &[('y', DISK, 120)]);
    world.run(world.convergence(0));
    assert_eq!(world.all_held('x', DISK), [30, 30, 0]);
    assert_eq!(world.all_held('y', DISK), [0, 0, 60]);
    assert!(world.peak <= 180, "{}", world.peak);
    let longest = world.longest_shortfall[&1];
    assert!(longest <= world.interval_below(1), "{longest}");
}
