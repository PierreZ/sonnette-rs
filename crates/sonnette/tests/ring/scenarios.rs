//! The examples of `docs/design/ring.md`: an allocator joins, leaves and crashes, and
//! two clients have different lists.

use crate::harness::{CAPACITY, LEASE, Process, REFRESH, SECOND, World};

const THREE: [&str; 3] = ["a1", "a2", "a3"];
const FOUR: [&str; 4] = ["a1", "a2", "a3", "a4"];
const WITHOUT_A2: [&str; 2] = ["a1", "a3"];

/// Clients 1 and 2 want everything, and have half of it.
fn settled(stored: bool) -> World {
    let mut world = World::calm(&THREE, stored);
    for id in [1, 2] {
        world.join(id, 0, [CAPACITY; 4]);
    }
    world.run(3 * LEASE);
    for resource in ["carts", "events", "orders", "users"] {
        assert_eq!(world.held(resource), [Some(60), Some(60)]);
    }
    world.reset();
    world
}

/// After a move: nothing was out twice, no lease was lost, and a client that
/// comes during learning mode has its share within the bound of the design.
/// `moved` has each resource with its new owner, which has the list by now.
#[track_caller]
fn check_move(mut world: World, stored: bool, list: usize, moved: &[(&'static str, &str)]) {
    world.join(3, list, [CAPACITY; 4]);
    // The others are asked twice, and client 3 a second time.
    world.run(2 * REFRESH + SECOND);
    for resource in ["carts", "events", "orders", "users"] {
        let owner = moved.iter().find(|(it, _)| *it == resource);
        let learns = owner.and_then(|(_, owner)| world.is_learning(find(owner), resource));
        // Without a storage, a new client gets zero from a new owner.
        let waits = owner.is_some() && !stored;
        assert_eq!(learns, owner.map(|_| waits), "{resource}");
        let held = if waits { [60, 60, 0] } else { [40, 40, 40] };
        assert_eq!(world.held(resource), held.map(Some), "{resource}");
    }
    // Learning mode, and two rounds.
    world.run(LEASE);
    for (resource, _) in moved {
        assert_eq!(world.held(resource), [Some(40); 3], "{resource}");
    }
    world.run(LEASE);
    world.check_one_owner();
    assert!(world.peak <= CAPACITY, "{}", world.peak);
    assert_eq!(world.lost, 0);
}

fn find(name: &str) -> &'static str {
    let mut names = FOUR.into_iter();
    names.find(|it| *it == name).expect("one of the four")
}

/// Everybody has the list within 23 s, in the order of the example.
#[test]
fn an_allocator_joins() {
    for stored in [false, true] {
        let mut world = settled(stored);
        let list = world.new_list(&FOUR);
        world.bring(0, Process::Allocator("a4"), list);
        world.bring(4 * SECOND, Process::Client(1), list);
        for name in THREE {
            world.bring(9 * SECOND, Process::Allocator(name), list);
        }
        world.bring(23 * SECOND, Process::Client(2), list);
        world.run(24 * SECOND);
        check_move(world, stored, list, &[("users", "a4"), ("carts", "a4")]);
    }
}

/// It runs until it has the list, and then owns nothing.
#[test]
fn an_allocator_leaves() {
    for stored in [false, true] {
        let mut world = settled(stored);
        let list = world.new_list(&WITHOUT_A2);
        for (seconds, name) in [(0, "a1"), (2, "a3"), (20, "a2")] {
            world.bring(seconds * SECOND, Process::Allocator(name), list);
        }
        world.bring(3 * SECOND, Process::Client(1), list);
        world.bring(12 * SECOND, Process::Client(2), list);
        world.run(21 * SECOND);
        for resource in ["orders", "users"] {
            assert_eq!(world.is_learning("a2", resource), None);
        }
        check_move(world, stored, list, &[("orders", "a3"), ("users", "a1")]);
    }
}

/// The program finds out after 20 s.
#[test]
fn an_allocator_crashes() {
    for stored in [false, true] {
        let mut world = settled(stored);
        world.crash("a2");
        world.run(20 * SECOND);
        let list = world.new_list(&WITHOUT_A2);
        for name in WITHOUT_A2 {
            world.bring(0, Process::Allocator(name), list);
        }
        world.bring(SECOND, Process::Client(1), list);
        world.bring(2 * SECOND, Process::Client(2), list);
        world.run(3 * SECOND);
        check_move(world, stored, list, &[("orders", "a3"), ("users", "a1")]);
    }
}

/// The old owner and one client never get the list. Without a storage the capacity is
/// out twice: first by a client that went on, then by two owners that both run the
/// algorithm. With one, the old owner finds out by itself.
#[test]
fn two_clients_with_different_lists() {
    for (stored, expected) in [(false, [180, 240]), (true, [120, 120])] {
        let mut world = settled(stored);
        let list = world.new_list(&FOUR);
        world.bring(0, Process::Allocator("a4"), list);
        world.bring(0, Process::Client(1), list);
        world.run(LEASE + SECOND);
        assert_eq!(world.peak, expected[0]);
        world.run(LEASE);
        assert_eq!(world.peak, expected[1]);
        // The list at the client is enough, one lease later.
        world.bring(0, Process::Client(2), list);
        world.run(2 * LEASE);
        world.reset();
        world.run(LEASE);
        world.check_one_owner();
        assert_eq!(world.held("users"), [Some(60), Some(60)]);
        assert_eq!((world.peak, world.lost), (CAPACITY, 0));
    }
}

/// `users` goes to a4 and comes back. a2 hears of it only when it is over. It must
/// not go on with its old books: they are empty by then, and it would give client 1
/// everything while client 2 still has a lease of a4.
#[test]
fn an_allocator_misses_a_list() {
    for stored in [false, true] {
        let mut world = settled(stored);
        let list = world.new_list(&FOUR);
        for name in ["a1", "a3", "a4"] {
            world.bring(0, Process::Allocator(name), list);
        }
        for id in [1, 2] {
            world.bring(0, Process::Client(id), list);
        }
        world.run(3 * LEASE);
        let list = world.new_list(&THREE);
        for name in FOUR {
            world.bring(0, Process::Allocator(name), list);
        }
        world.bring(0, Process::Client(1), list);
        world.bring(5 * SECOND, Process::Client(2), list);
        world.run(6 * SECOND);
        assert_eq!(world.is_learning("a2", "users"), Some(!stored));
        world.run(3 * LEASE);
        assert_eq!(world.held("users"), [Some(60), Some(60)]);
        assert_eq!((world.peak, world.lost), (CAPACITY, 0));
    }
}
