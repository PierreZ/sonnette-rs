//! What a node has given out above its capacity: `docs/design/tree.md`, "The bound".
//!
//! The harness checks at each step that the machines hold no more than the bound (T4
//! of `docs/design/invariants.md`).

use crate::harness::{LEASE, SECOND, STEP, World};
use crate::shares::{refresh_of_the_root, shape};
use proptest::prelude::*;

const DISK: char = 'd';
const MACHINES: u8 = 8;

/// After some steps, the wants of a machine for a tenant.
type Change = (u64, u8, char, u64);

fn changes() -> impl Strategy<Value = Vec<Change>> {
    let wants = prop_oneof![1 => Just(0), 3 => 1..300_u64];
    let tenant = prop::char::range('a', 'c');
    prop::collection::vec((0..300_u64, 0..MACHINES, tenant, wants), 1..25)
}

fn play(world: &mut World, leaves: &[u8], changes: Vec<Change>) {
    for (wait, machine, tenant, wants) in changes {
        let leaf = leaves[usize::from(machine) % leaves.len()];
        world.wants(machine, leaf, &[(tenant, DISK, wants)]);
        world.run(wait * STEP);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Every child asks within one interval after the cut.
    #[test]
    fn a_shortfall_ends_within_one_refresh(
        (nodes, leaves) in shape(),
        changes in changes(),
        delays in prop::collection::vec(0..3_u64, 1..50),
    ) {
        let mut world = World::new(&[(DISK, 100)], refresh_of_the_root(&nodes), &nodes);
        world.set_fates(delays.into_iter().map(Some).collect());
        play(&mut world, &leaves, changes);
        world.run(world.convergence(SECOND));
        for (level, longest) in &world.longest_shortfall {
            // An answer that is on its way, the request and its answer.
            let bound = world.interval_below(*level) + 6 * STEP;
            prop_assert!(*longest <= bound, "{} at level {}", longest, level);
        }
        prop_assert!(world.total_held(DISK) <= 100);
    }

    /// With lost messages it lasts one lease at most.
    #[test]
    fn a_shortfall_always_ends(
        (nodes, leaves) in shape(),
        changes in changes(),
        fates in prop::collection::vec(prop::option::weighted(0.8, 0..30_u64), 1..200),
    ) {
        let mut world = World::new(&[(DISK, 100)], refresh_of_the_root(&nodes), &nodes);
        world.set_fates(fates);
        play(&mut world, &leaves, changes);
        for longest in world.longest_shortfall.values() {
            prop_assert!(*longest <= LEASE, "{}", longest);
        }
        world.set_fates(vec![Some(0)]);
        world.run(LEASE + world.convergence(SECOND));
        prop_assert!(world.total_held(DISK) <= 100);
    }
}
