//! The shares in a tree, against one flat allocator (I7 and I9 of
//! `docs/design/invariants.md`, "A tree of allocators").

use crate::harness::{NODES, ROOT, SECOND, STEP, Want, World};
use proptest::prelude::*;
use std::collections::BTreeMap;

const DISK: char = 'd';
const NET: char = 'n';

/// Nodes with their parents, and the leaves among them.
type Shape = (Vec<(u8, u8)>, Vec<u8>);

/// Two or three levels of allocators, with one to three children for each.
pub fn shape() -> impl Strategy<Value = Shape> {
    let two = (1..=3_u8).prop_map(|leaves| {
        let leaves: Vec<u8> = (NODES..NODES + leaves).collect();
        (leaves.iter().map(|it| (*it, ROOT)).collect(), leaves)
    });
    let three = prop::collection::vec(1..=3_u8, 1..=3).prop_map(|regions| {
        let (mut nodes, mut leaves) = (Vec::new(), Vec::new());
        for (region, count) in (0..).zip(regions) {
            let middle = NODES + 10 * (region + 1);
            nodes.push((middle, ROOT));
            for leaf in middle + 1..=middle + count {
                nodes.push((leaf, middle));
                leaves.push(leaf);
            }
        }
        (nodes, leaves)
    });
    prop_oneof![two, three]
}

/// 10 s and 5 s, or 20, 10 and 5.
pub fn refresh_of_the_root(nodes: &[(u8, u8)]) -> u64 {
    if nodes.iter().any(|it| it.1 != ROOT) {
        20
    } else {
        10
    }
}

fn wants_of_one() -> impl Strategy<Value = u64> {
    prop_oneof![1 => Just(0), 4 => 1..40_u64, 2 => 40..400_u64]
}

/// The machines: the leaf (an index), when it starts, and the wants per tenant.
type Machines = Vec<(prop::sample::Index, u64, BTreeMap<char, u64>)>;

fn machines() -> impl Strategy<Value = Machines> {
    let wants = prop::collection::btree_map(prop::char::range('a', 'c'), wants_of_one(), 1..=3);
    let machine = (any::<prop::sample::Index>(), 0..100_u64, wants);
    prop::collection::vec(machine, 1..12)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn each_tenant_has_the_share_of_one_flat_allocator(
        (nodes, leaves) in shape(),
        machines in machines(),
        capacity in 1..1000_u64,
    ) {
        let mut world = World::new(&[(DISK, capacity)], refresh_of_the_root(&nodes), &nodes);
        let mut all = Vec::new();
        for (id, (leaf, wait, wants)) in (0..).zip(machines) {
            world.run(wait * STEP / 10);
            let wants: Vec<Want> = wants.into_iter().map(|(t, n)| (t, DISK, n)).collect();
            let leaf = *leaf.get(&leaves);
            world.wants(id, leaf, &wants);
            all.push((id, leaf, wants));
        }
        world.run(world.convergence(0));

        let flat = world.flat(&all);
        for tenant in 'a'..='c' {
            let of = |it: &&Want| it.0 == tenant;
            let wants = |machine: &(u8, u8, Vec<Want>)| {
                machine.2.iter().find(of).map_or(0, |it| it.2)
            };
            let share = flat.iter().filter(|it| it.0.0 == tenant).map(|it| it.1).sum::<u64>();
            let held = world.all_held(tenant, DISK);
            prop_assert_eq!(held.iter().sum::<u64>(), share, "tenant {}: {:?}", tenant, held);
            let clients = all.iter().filter(|it| wants(it) > 0).count() as u64;
            for (machine, held) in all.iter().zip(held) {
                let equal = share.checked_div(clients).unwrap_or(0);
                let least = wants(machine).min(equal);
                prop_assert!(held <= wants(machine));
                prop_assert!(held + 1 >= least, "{} of {} on {:?}", held, least, machine);
            }
        }
    }

    /// The clients of one tenant have the same mix here. With several,
    /// some of the capacity is unused, in one allocator too (OQ-S31).
    #[test]
    fn a_group_gives_each_tenant_its_dominant_share(
        (nodes, leaves) in shape(),
        machines in prop::collection::vec(
            (any::<prop::sample::Index>(), prop::char::range('a', 'c'), 1..20_u64), 1..10),
        mixes in prop::collection::vec((1..10_u64, 1..10_u64), 3),
        capacities in (20..200_u64, 20..200_u64),
    ) {
        const UNIT: u64 = 1_000_000;
        let capacities = [(DISK, capacities.0 * UNIT), (NET, capacities.1 * UNIT)];
        let mut world = World::new(&capacities, refresh_of_the_root(&nodes), &nodes);
        let mut all = Vec::new();
        for (id, (leaf, tenant, size)) in (0..).zip(machines) {
            let mix = mixes[usize::from(tenant as u8 - b'a')];
            let wants = vec![
                (tenant, DISK, size * mix.0 * UNIT),
                (tenant, NET, size * mix.1 * UNIT),
            ];
            let leaf = *leaf.get(&leaves);
            world.wants(id, leaf, &wants);
            all.push((id, leaf, wants));
            world.run(SECOND);
        }
        world.run(world.convergence(0));

        let flat = world.flat(&all);
        for tenant in 'a'..='c' {
            for resource in [DISK, NET] {
                let of = |it: &(&(char, char, u8), &u64)| (it.0.0, it.0.1) == (tenant, resource);
                let share = flat.iter().filter(of).map(|it| it.1).sum::<u64>();
                let held = world.all_held(tenant, resource).iter().sum::<u64>();
                // Rounding: `docs/design/dimensions.md`, "In integers".
                prop_assert!(held.abs_diff(share) <= UNIT / 1000, "{} {}: {} and {}",
                    tenant, resource, held, share);
            }
        }
    }
}
