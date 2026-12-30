//! The oracle of a resource group on the examples of the paper and of
//! `docs/design/dimensions.md`, and against the algorithm of the core.

use std::collections::BTreeMap;
use std::num::NonZeroU64;

use num_rational::BigRational;
use proptest::prelude::*;
use sonnette::{Drf, GroupAlgorithm, GroupClaim};
use sonnette_sim::event::{Key, TenantId};
use sonnette_sim::oracle::{Demand, group_ideals, parts};

fn ratio(num: u64, den: u64) -> BigRational {
    BigRational::new(num.into(), den.into())
}

/// What each one gets of each resource. The wants come with the weight.
#[track_caller]
fn check<const R: usize, const N: usize>(
    capacities: [u64; R],
    demands: [([u64; R], u64); N],
    expected: [[(u64, u64); R]; N],
) {
    let capacities = capacities.map(|units| ratio(units, 1));
    let demands = demands.map(|(wants, weight)| Demand {
        wants: wants.to_vec(),
        weight,
    });
    let parts = parts(&capacities, &demands);
    let gets: Vec<Vec<_>> = demands
        .iter()
        .zip(parts)
        .map(|(it, part)| it.wants.iter().map(|&it| ratio(it, 1) * &part).collect())
        .collect();
    let expected = expected.map(|gets| gets.map(|(num, den)| ratio(num, den)).to_vec());
    assert_eq!(gets, expected);
}

/// UCB/EECS-2011-18, §4.1: 9 CPUs and 18 GB. Three tasks of (1 CPU, 4 GB),
/// and two of (3 CPUs, 1 GB).
#[test]
fn the_example_of_the_paper() {
    let gets = [[(3, 1), (12, 1)], [(6, 1), (2, 1)]];
    check([9, 18], [([9, 36], 1), ([27, 9], 1)], gets);
}

#[test]
fn what_a_content_tenant_leaves_goes_to_the_other() {
    let gets = [[(1, 1), (4, 1)], [(8, 1), (8, 3)]];
    check([9, 18], [([1, 4], 1), ([27, 9], 1)], gets);
}

/// The numbers of §6.2, Theorem 9.
#[test]
fn a_full_resource_does_not_stop_who_wants_none_of_it() {
    let (first, second, third) = (([48, 0], 1), ([24, 48], 1), ([0, 48], 1));
    let gets = [[(18, 1), (0, 1)], [(6, 1), (12, 1)], [(0, 1), (12, 1)]];
    check([24, 24], [first, second, third], gets);
    let gets = [[(16, 1), (0, 1)], [(8, 1), (16, 1)]];
    check([24, 24], [first, second], gets);
}

#[test]
fn the_dominant_shares_follow_the_weights() {
    let gets = [[(600, 7), (300, 7)], [(100, 7), (200, 7)]];
    check([100, 100], [([100, 50], 3), ([50, 100], 1)], gets);
}

/// 1 000 writes/s and 10 MB/s: both do 5/7 of their work.
#[test]
fn writes_and_bytes() {
    let demands = [([1_000, 2_000_000], 1), ([400, 10_000_000], 1)];
    let gets = [[(5_000, 7), (10_000_000, 7)], [(2_000, 7), (50_000_000, 7)]];
    check([1_000, 10_000_000], demands, gets);
}

#[test]
fn the_clients_of_a_tenant_can_leave_a_part_unused() {
    let gets = [[(200, 3), (0, 1)], [(100, 3), (100, 3)]];
    check([100, 50], [([100, 0], 1), ([100, 100], 1)], gets);
}

/// OQ-S30.
#[test]
fn a_resource_without_capacity_stops_who_wants_some_of_it() {
    let gets = [[(0, 1), (0, 1)], [(0, 1), (10, 1)], [(0, 1), (0, 1)]];
    check([0, 10], [([1, 5], 1), ([0, 20], 1), ([0, 0], 1)], gets);
}

fn key(tenant: TenantId, client: u64, resource: u64) -> Key {
    Key {
        client,
        tenant,
        resource,
    }
}

type Tenants = Vec<(u64, Vec<Vec<u64>>)>;

fn demand(tenants: &Tenants) -> BTreeMap<Key, u64> {
    let mut demand = BTreeMap::new();
    for (tenant, (_, clients)) in (0..).zip(tenants) {
        for (client, wants) in (0..).zip(clients) {
            for (resource, wants) in (0..).zip(wants) {
                demand.insert(key(tenant, client, resource), *wants);
            }
        }
    }
    demand
}

/// What the core gives: `Drf` between the tenants, then inside each.
fn of_the_core(capacities: &[u64], tenants: &Tenants) -> BTreeMap<Key, u64> {
    let sum = |clients: &Vec<Vec<u64>>, j: usize| clients.iter().map(|it| it[j]).sum();
    let claims: Vec<_> = tenants
        .iter()
        .map(|(weight, clients)| GroupClaim {
            wants: (0..capacities.len()).map(|j| sum(clients, j)).collect(),
            weight: NonZeroU64::new(*weight).expect("above zero"),
        })
        .collect();
    let mut shares = BTreeMap::new();
    for (tenant, (_, clients)) in tenants.iter().enumerate() {
        let of_tenant = Drf.shares(capacities, &claims, tenant);
        let inside: Vec<_> = clients
            .iter()
            .map(|wants| GroupClaim {
                wants: wants.clone(),
                weight: NonZeroU64::MIN,
            })
            .collect();
        for client in 0..inside.len() {
            let gets = Drf.shares(&of_tenant, &inside, client);
            for (resource, gets) in (0..).zip(gets) {
                shares.insert(key(tenant as u64, client as u64, resource), gets);
            }
        }
    }
    shares
}

/// Wants of a million units and more, some of them zero, and capacities from
/// nothing to a bit more than the wants.
fn any_group() -> impl Strategy<Value = (Vec<u64>, Tenants)> {
    const UNIT: u64 = 1_000_000;
    let wants = prop_oneof![1 => Just(0), 5 => UNIT..10 * UNIT, 2 => UNIT..1_000 * UNIT];
    (1..4_usize)
        .prop_flat_map(move |resources| {
            let client = prop::collection::vec(wants.clone(), resources);
            let clients = prop::collection::vec(client, 1..6);
            let tenants = prop::collection::vec((1..10_u64, clients), 1..6);
            let of_all = prop_oneof![1 => Just(0), 15 => 0..125_u64];
            (prop::collection::vec(of_all, resources), tenants)
        })
        .prop_map(|(percents, tenants)| {
            let all = demand(&tenants);
            let capacities = (0..).zip(percents).map(|(resource, percent)| {
                let wants = all.iter().filter(|(key, _)| key.resource == resource);
                wants.map(|(_, wants)| wants).sum::<u64>() / 100 * percent
            });
            (capacities.collect(), tenants)
        })
}

proptest! {
    /// The shares of the core are the ideal ones, within the rounding that
    /// the oracle allows at the two levels.
    #[test]
    fn the_core_agrees((capacities, tenants) in any_group()) {
        let weight = |tenant| tenants[usize::try_from(tenant).unwrap()].0;
        let shares = of_the_core(&capacities, &tenants);
        let capacities = (0..).zip(capacities).collect();
        let ideals = group_ideals(&capacities, &demand(&tenants), weight);
        prop_assert_eq!(ideals.len(), shares.len());
        for (key, ideal) in &ideals {
            let share = shares[key];
            prop_assert!(
                ideal.least <= share && share <= ideal.most,
                "{:?} gets {}, not {:?}", key, share, ideal
            );
        }
    }
}
