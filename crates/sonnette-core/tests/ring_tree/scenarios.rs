use crate::harness::{CAPACITY, LEASE, LEAVES, Process, RIGHT, ROOTS, STEPS_PER_SECOND, World};

const THREE: [&str; 3] = ["a1", "a2", "a3"];
/// Machine 2 of tenant 0 and machine 3 of tenant 1 want more than there is.
const WANTS: [[u64; 4]; 4] = [[20; 4], [10; 4], [200; 4], [40; 4]];
/// Tenant 1 has all that it wants, and tenant 0 the rest.
const HELD: [Option<u64>; 4] = [Some(20), Some(10), Some(50), Some(40)];

fn settled() -> World {
    let mut world = World::new(&THREE, &WANTS, &[RIGHT]);
    world.run(3 * LEASE);
    for held in world.all_held() {
        assert_eq!(held, HELD);
    }
    world
}

/// The machines notice nothing for three leases, and there is one owner at the end.
fn check_unnoticed(world: &mut World) {
    let held = world.all_held();
    world.run_with(3 * LEASE, |world| {
        assert_eq!(world.all_held(), held, "at {}", world.step);
    });
    world.check_one_owner();
}

fn bring_to_leaves(world: &mut World, delay: u64, list: usize) {
    for leaf in LEAVES {
        world.bring(delay, Process::Leaf(leaf), list);
    }
}

#[test]
fn a_root_joins() {
    let mut world = settled();
    let list = world.new_list(&ROOTS);
    // The two leaves have different lists for a while.
    for name in ROOTS {
        world.bring(0, Process::Root(name), list);
    }
    world.bring(0, Process::Leaf(LEAVES[0]), list);
    world.bring(15 * STEPS_PER_SECOND, Process::Leaf(LEAVES[1]), list);
    check_unnoticed(&mut world);
}

#[test]
fn a_root_crashes_and_the_others_take_over() {
    let mut world = settled();
    world.crash(0, Process::Root("a2"));
    let list = world.new_list(&["a1", "a3"]);
    let delay = 20 * STEPS_PER_SECOND;
    for name in ["a1", "a3"] {
        world.bring(delay, Process::Root(name), list);
    }
    bring_to_leaves(&mut world, delay, list);
    check_unnoticed(&mut world);
}

/// The new process starts with the old list, and gets the new one while it listens.
#[test]
fn a_leaf_restarts_while_resources_move() {
    for with_the_new_list in [false, true] {
        let mut world = settled();
        let list = world.new_list(&ROOTS);
        for name in ROOTS {
            world.bring(0, Process::Root(name), list);
        }
        bring_to_leaves(&mut world, 5 * STEPS_PER_SECOND, list);
        world.crash(0, Process::Leaf(LEAVES[0]));
        let start = if with_the_new_list { list } else { list - 1 };
        let delay = 3 * STEPS_PER_SECOND;
        world.start(delay, Process::Leaf(LEAVES[0]), start);
        check_unnoticed(&mut world);
    }
}

/// The new owner starts to learn, and a machine that is new gets its share only after
/// that. The capacity is never out twice.
#[test]
fn a_new_machine_waits_for_the_new_root() {
    let mut wants = WANTS;
    wants[3] = [0; 4];
    let mut world = World::new(&THREE, &wants, &[RIGHT]);
    world.run(3 * LEASE);
    let list = world.new_list(&ROOTS);
    for name in ROOTS {
        world.bring(0, Process::Root(name), list);
    }
    bring_to_leaves(&mut world, 0, list);
    for resource in ["users", "orders"] {
        world.set_wants(1, 3, resource, 40);
    }
    world.run_with(LEASE, |world| {
        assert!(world.total("users") <= CAPACITY);
        assert_eq!(world.held("users")[3], Some(0), "a4 learns");
    });
    assert_eq!(world.held("orders")[3], Some(40), "a2 does not");
    world.run(LEASE);
    assert_eq!(world.held("users"), HELD);
}
