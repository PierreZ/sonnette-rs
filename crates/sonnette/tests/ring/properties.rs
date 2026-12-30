//! Any schedule of lists and messages: `docs/design/invariants.md`, O1, O3, O4 and I2.

use crate::harness::{
    CAPACITY, DRIFT, LEASE, LONGEST, Process, REFRESH, RESOURCES, RIGHT, SECOND, Weather, World,
};
use proptest::prelude::*;

const NAMES: [&str; 4] = ["a1", "a2", "a3", "a4"];
const CLIENTS: u8 = 5;

/// `docs/design/ring.md`, "The safe case", for a client that asks its owner again
/// after `wait` at most.
const fn safe(wait: u64) -> u64 {
    let usable = LEASE * (RIGHT - DRIFT) / (RIGHT + DRIFT);
    (usable - REFRESH - wait) * RIGHT / (RIGHT + DRIFT)
}

/// The floor of the refresh interval: 37 s.
const SAFE: u64 = safe(5 * SECOND);
/// The request timeout, and the backoff after six failures: 33 s.
const SAFE_WITHOUT_ANSWER: u64 = safe(5 * SECOND + 3_720_000_000);

/// What happens in one world.
#[derive(Clone, Debug)]
struct Plan {
    /// Each list has a bit for each allocator.
    first: u8,
    /// Whether all allocators run from the start, also without a list. Otherwise an
    /// allocator starts when it gets its first list.
    ready: bool,
    rates: Vec<u64>,
    wants: Vec<[u64; 4]>,
    /// The time since the last list, its allocators, and how long it takes to each
    /// allocator and then to each client. `None`: it never arrives.
    lists: Vec<(u64, u8, Vec<Option<u64>>)>,
    /// When, which client, which resource, and how much.
    changes: Vec<(u64, u8, usize, u64)>,
}

fn names(bits: u8) -> Vec<&'static str> {
    let on = |i: &usize| bits & (1 << i) != 0;
    (0..NAMES.len()).filter(on).map(|i| NAMES[i]).collect()
}

/// `slowest` is how long a list takes at most, and `missing` how often it does not
/// arrive, in percent.
fn plan(lists: usize, slowest: u64, missing: u8) -> impl Strategy<Value = Plan> {
    let wants = || 0..=2 * CAPACITY;
    let reach = (0..100_u8, 0..=slowest);
    let reach = reach.prop_map(move |(chance, delay)| (chance >= missing).then_some(delay));
    let reach = prop::collection::vec(reach, NAMES.len() + usize::from(CLIENTS));
    let list = (0..=2 * LEASE, 1..16_u8, reach);
    let change = (0..=5 * LEASE, 0..CLIENTS, 0..RESOURCES.len(), wants());
    (
        1..16_u8,
        prop::collection::vec(RIGHT - DRIFT..=RIGHT + DRIFT, 11),
        prop::collection::vec([wants(), wants(), wants(), wants()], usize::from(CLIENTS)),
        prop::collection::vec(list, 1..=lists),
        prop::collection::vec(change, 0..30),
    )
        .prop_map(|(first, rates, wants, lists, changes)| Plan {
            first,
            ready: false,
            rates,
            wants,
            lists,
            changes,
        })
}

fn processes() -> impl Iterator<Item = Process> {
    let allocators = NAMES.into_iter().map(Process::Allocator);
    allocators.chain((0..CLIENTS).map(Process::Client))
}

/// Runs the plan. Calls `check` after each second.
fn run(plan: &Plan, stored: bool, weather: Weather, check: impl Fn(&World)) -> World {
    let mut world = World::new(&names(plan.first), stored, weather, plan.rates.clone());
    if plan.ready {
        for name in NAMES {
            world.start(name);
        }
    }
    for (id, wants) in (0..).zip(&plan.wants) {
        world.join(id, 0, *wants);
    }
    world.run(3 * LEASE);
    world.reset();
    for &(at, id, resource, wants) in &plan.changes {
        world.set_wants(at, id, RESOURCES[resource], wants);
    }
    let run = |world: &mut World, time| {
        for _ in 0..time / SECOND {
            world.run(SECOND);
            check(world);
        }
    };
    for (since, bits, reach) in &plan.lists {
        run(&mut world, *since);
        let list = world.new_list(&names(*bits));
        for (process, delay) in processes().zip(reach) {
            if let Some(delay) = delay {
                world.bring(*delay, process, list);
            }
        }
    }
    run(&mut world, 3 * LEASE);
    world
}

fn calm() -> Weather {
    vec![Some(0)]
}

fn weather() -> impl Strategy<Value = Weather> {
    let message = prop::option::weighted(0.9, prop_oneof![4 => 0..200_u64, 1 => 0..8_000_u64]);
    prop::collection::vec(message, 1..40)
}

fn check_safe(plan: &Plan) -> Result<(), TestCaseError> {
    let world = run(plan, false, calm(), World::check_books);
    prop_assert!(world.peak <= CAPACITY, "{}", world.peak);
    prop_assert_eq!(world.lost, 0);
    world.check_one_owner();
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(60))]

    /// "The safe case": nothing is out twice, and no client loses its lease.
    #[test]
    fn lists_that_travel_fast_enough_do_no_harm(plan in plan(1, SAFE, 0)) {
        check_safe(&Plan { ready: true, ..plan })?;
    }

    /// The same, where an allocator that has no list does not answer at all.
    #[test]
    fn a_new_allocator_that_starts_late_does_no_harm(
        plan in plan(1, SAFE_WITHOUT_ANSWER, 0),
    ) {
        check_safe(&plan)?;
    }

    /// O3: what is granted twice is bounded by the books, for as long as the lists
    /// differ, also when some never arrive.
    #[test]
    fn what_is_out_is_in_the_books(plan in plan(4, 3 * LEASE, 20)) {
        run(&plan, false, calm(), World::check_books);
    }

    /// I2 and O1 hold at every step, whatever becomes of the messages. O4: once every
    /// allocator or every client has the list, one lease later there is one owner.
    #[test]
    fn one_owner_again_after_one_lease(
        plan in plan(4, 3 * LEASE, 20),
        weather in weather(),
        stored: bool,
        clients: bool,
        late in 0..LEASE,
    ) {
        let mut world = run(&plan, stored, weather, |_| {});
        let last = plan.lists.len();
        for process in processes() {
            if clients == matches!(process, Process::Client(_)) {
                world.bring(late, process, last);
            }
        }
        // A response can be on its way for 8 s.
        world.run(late + LONGEST + 8 * SECOND);
        for _ in 0..LEASE / SECOND {
            world.check_one_owner();
            world.run(SECOND);
        }
    }

    /// "With stored leases": nothing is out twice, whoever has which list.
    #[test]
    fn with_a_storage_no_list_puts_anything_out_twice(plan in plan(4, 3 * LEASE, 20)) {
        let world = run(&plan, true, calm(), World::check_books);
        prop_assert!(world.peak <= CAPACITY, "{}", world.peak);
    }
}
