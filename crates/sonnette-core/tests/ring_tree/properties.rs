//! Any lists at any time.

use crate::harness::{
    CAPACITY, DRIFT, LEASE, LEAVES, MACHINES, Process, REFRESH, RESOURCES, RIGHT, ROOTS,
    STEPS_PER_SECOND, Weather, World,
};
use proptest::prelude::*;

/// The shortest time between two requests of a client.
const FLOOR: u64 = 5 * STEPS_PER_SECOND;

/// `docs/design/ring.md`, "With a tree": 27 s, less one for the steps.
const SAFE: u64 = {
    let below = FLOOR * (RIGHT + DRIFT) / (RIGHT - DRIFT);
    let usable = LEASE * (RIGHT - DRIFT) / (RIGHT + DRIFT);
    (usable - REFRESH - REFRESH - below) * RIGHT / (RIGHT + DRIFT) - STEPS_PER_SECOND
};

fn names(bits: u8) -> Vec<&'static str> {
    let on = |i: &usize| bits & (1 << i) != 0;
    (0..ROOTS.len()).filter(on).map(|i| ROOTS[i]).collect()
}

fn processes() -> Vec<Process> {
    let roots = ROOTS.map(Process::Root).into_iter();
    roots.chain(LEAVES.map(Process::Leaf)).collect()
}

fn wants() -> impl Strategy<Value = Vec<[u64; 4]>> {
    let one = || 0..=2 * CAPACITY;
    prop::collection::vec([one(), one(), one(), one()], usize::from(MACHINES))
}

fn rates() -> impl Strategy<Value = Vec<u64>> {
    prop::collection::vec(RIGHT - DRIFT..=RIGHT + DRIFT, 10)
}

/// What happens at some time, in steps from the start of the trouble.
#[derive(Clone, Debug)]
enum Trouble {
    /// Which roots, and how long it takes to each process. `None`: it never arrives.
    List(u8, Vec<Option<u64>>),
    /// Which process, and for how long.
    Restart(usize, u64),
    Wants(u8, usize, u64),
}

fn trouble() -> impl Strategy<Value = (u64, Trouble)> {
    let reach = prop::option::weighted(0.8, 0..=2 * LEASE);
    let what = prop_oneof![
        (1..16_u8, prop::collection::vec(reach, 6)).prop_map(|(a, b)| Trouble::List(a, b)),
        (0..6_usize, 0..LEASE).prop_map(|(a, b)| Trouble::Restart(a, b)),
        (0..MACHINES, 0..RESOURCES.len(), 0..=2 * CAPACITY)
            .prop_map(|(a, b, c)| Trouble::Wants(a, b, c)),
    ];
    (0..4 * LEASE, what)
}

fn weather() -> impl Strategy<Value = Weather> {
    let message = prop::option::weighted(0.9, prop_oneof![4 => 0..3_u64, 1 => 0..80_u64]);
    prop::collection::vec(message, 1..40)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// The machines notice nothing of a list that travels fast enough.
    #[test]
    fn a_move_changes_nothing_below(
        first in 1..16_u8,
        second in 1..16_u8,
        wants in wants(),
        rates in rates(),
        start in 0..LEASE,
        reach in prop::collection::vec(0..=SAFE, 6),
    ) {
        let mut world = World::new(&names(first), &wants, &rates);
        world.run(4 * LEASE + start);
        let held = world.all_held();
        let list = world.new_list(&names(second));
        for (process, delay) in processes().into_iter().zip(reach) {
            world.bring(delay, process, list);
        }
        world.run_with(3 * LEASE, |world| {
            assert_eq!(world.all_held(), held, "at {}", world.step);
        });
        world.check_one_owner();
    }

    /// Lost and late messages, restarts at both levels, lists that overlap: no lease
    /// outlives the one behind it, which the harness checks at every step. When it is
    /// over, the shares are those of a ring that never changed.
    #[test]
    fn it_recovers_from_everything(
        first in 1..16_u8,
        mut wants in wants(),
        rates in rates(),
        weather in weather(),
        mut troubles in prop::collection::vec(trouble(), 1..10),
    ) {
        let mut world = World::new(&names(first), &wants, &rates);
        world.run(2 * LEASE);
        world.set_weather(weather);
        troubles.sort_by_key(|it| it.0);
        let (begin, mut last, mut names_now) = (world.step, 0, first);
        for (at, trouble) in troubles {
            world.run((begin + at).saturating_sub(world.step));
            match trouble {
                Trouble::List(bits, reach) => {
                    names_now = bits;
                    last = world.new_list(&names(bits));
                    for (process, delay) in processes().into_iter().zip(reach) {
                        if let Some(delay) = delay {
                            world.bring(delay, process, last);
                        }
                    }
                }
                Trouble::Restart(index, down) => {
                    let process = processes()[index];
                    world.crash(0, process);
                    world.start(down, process, last);
                }
                Trouble::Wants(machine, resource, amount) => {
                    wants[usize::from(machine)][resource] = amount;
                    world.set_wants(0, machine, RESOURCES[resource], amount);
                }
            }
        }
        // The last restart is over, and the last list is everywhere.
        world.run(LEASE);
        world.set_weather(vec![Some(0)]);
        for process in processes() {
            world.bring(0, process, last);
        }
        // What was sent before, one lease, learning mode, and the three rounds.
        world.run(4 * LEASE);
        world.run_with(LEASE, |world| {
            world.check_one_owner();
            for resource in RESOURCES {
                assert!(world.total(resource) <= CAPACITY);
            }
        });
        let mut calm = World::new(&names(names_now), &wants, &rates);
        calm.run(4 * LEASE);
        prop_assert_eq!(world.shares(), calm.shares());
    }
}
