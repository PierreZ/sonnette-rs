//! The oracle on the examples of the documentation, and against the
//! algorithms of the core: the only place where the two copies of the rules
//! meet.

use std::collections::BTreeMap;
use std::num::{NonZeroU16, NonZeroU64};

use proptest::prelude::*;
use sonnette::{Algorithm, FairShare, ProportionalShare, Ring};
use sonnette_sim::event::{Key, TenantId};
use sonnette_sim::oracle::ring::owner;
use sonnette_sim::oracle::{Claim, Ratio, Rule, ideals, split};

fn shares(rule: Rule, capacity: u64, claims: &[(u64, u64)]) -> Vec<Ratio> {
    let claims: Vec<_> = claims
        .iter()
        .map(|&(wants, weight)| Claim { wants, weight })
        .collect();
    split(rule, Ratio::new(capacity.into(), 1), &claims)
}

fn whole<const N: usize>(units: [u128; N]) -> Vec<Ratio> {
    units.map(|units| Ratio::new(units, 1)).to_vec()
}

/// Doorman `doc/algorithms.md:23-27`.
#[test]
fn none_gives_what_is_wanted() {
    let claims = [(100, 1), (10, 1), (1_000, 1)];
    assert_eq!(shares(Rule::None, 0, &claims), whole([100, 10, 1_000]));
}

/// Doorman `doc/algorithms.md:37-41`.
#[test]
fn static_caps_each_client() {
    let claims = [(50, 1), (200, 1), (300, 1)];
    assert_eq!(shares(Rule::Static, 120, &claims), whole([50, 120, 120]));
}

/// Doorman `doc/algorithms.md:47-53`: 69.69072165, 40.309278351 and 10.
#[test]
fn proportional_share_tops_up_by_need() {
    let claims = [(1_000, 1), (50, 1), (10, 1)];
    let expected = [
        Ratio::new(40 * 970 + 960 * 30, 970),
        Ratio::new(40 * 970 + 10 * 30, 970),
        Ratio::new(10, 1),
    ];
    assert_eq!(shares(Rule::ProportionalShare, 120, &claims), expected);
}

/// Doorman `doc/algorithms.md:63-67`, and `docs/design/algorithms.md`,
/// "Examples".
#[test]
fn fair_share_is_max_min() {
    let of = |capacity, claims: &[_]| shares(Rule::FairShare, capacity, claims);
    let claims = [(1_000, 1), (50, 1), (10, 1)];
    assert_eq!(of(120, &claims), whole([60, 50, 10]));
    let claims = [(1_000, 1), (60, 1), (10, 1)];
    assert_eq!(of(120, &claims), whole([55, 55, 10]));
    assert_eq!(of(100, &[(80, 3), (80, 1)]), whole([75, 25]));
    // Where two rounds, as in the code of Doorman, are not enough. In tenths.
    let claims = [(0, 1), (210, 1), (262, 1), (1_000, 1), (1_000, 1)];
    assert_eq!(of(1_000, &claims), whole([0, 210, 262, 264, 264]));
}

fn key(tenant: TenantId, client: u64) -> Key {
    Key {
        client,
        tenant,
        resource: 0,
    }
}

/// `docs/design/algorithms.md`, "Two levels": X has two clients, Y has one.
#[test]
fn a_tenant_on_two_machines_gets_one_share() {
    let demand = BTreeMap::from([(key(0, 0), 60), (key(0, 1), 60), (key(1, 2), 60)]);
    let ideals = ideals(Rule::FairShare, 90, &demand, |_| 1);
    let exact: Vec<_> = ideals.clients.values().map(|ideal| ideal.exact).collect();
    // In the order of the keys: by client.
    assert_eq!(
        exact,
        [Ratio::new(45, 2), Ratio::new(45, 2), Ratio::new(45, 1)]
    );
    for (key, held) in [(key(0, 0), 22), (key(0, 1), 23), (key(1, 2), 45)] {
        let ideal = ideals.clients[&key];
        assert!(ideal.least <= held && held <= ideal.most, "{ideal:?}");
    }
    assert_eq!(ideals.total, Some((88, 90)));
}

#[test]
fn rounding_never_gives_more_than_is_wanted() {
    let demand = BTreeMap::from([(key(0, 0), 10), (key(1, 1), 100)]);
    let ideals = ideals(Rule::FairShare, 50, &demand, |_| 1);
    let small = ideals.clients[&key(0, 0)];
    // Two levels, each less than one unit too low.
    assert_eq!((small.least, small.most), (9, 10));
    let large = ideals.clients[&key(1, 1)];
    assert_eq!((large.least, large.most), (39, 42));
}

#[test]
fn rules_that_ignore_the_total_look_at_each_client_alone() {
    let demand = BTreeMap::from([(key(0, 0), 60), (key(0, 1), 200)]);
    for (rule, second) in [(Rule::None, 200), (Rule::Static, 90)] {
        let ideals = ideals(rule, 90, &demand, |_| 1);
        let units = |client| {
            let ideal = ideals.clients[&key(0, client)];
            (ideal.least, ideal.most)
        };
        assert_eq!((units(0), units(1)), ((60, 60), (second, second)));
        assert_eq!(ideals.total, None);
    }
}

/// What the core gives: the algorithm between the tenants, then inside each.
fn of_the_core(
    algorithm: &dyn Algorithm<u64>,
    capacity: u64,
    tenants: &[(u64, Vec<u64>)],
) -> BTreeMap<Key, u64> {
    let claim = |wants, weight| sonnette::Claim {
        wants,
        weight: NonZeroU64::new(weight).expect("above zero"),
    };
    let claims: Vec<_> = tenants
        .iter()
        .map(|(weight, wants)| claim(wants.iter().sum(), *weight))
        .collect();
    let mut shares = BTreeMap::new();
    for (tenant, (_, wants)) in tenants.iter().enumerate() {
        let part = algorithm.share(capacity, &claims, tenant);
        let inside: Vec<_> = wants.iter().map(|wants| claim(*wants, 1)).collect();
        for client in 0..inside.len() {
            let share = algorithm.share(part, &inside, client);
            shares.insert(key(tenant as u64, client as u64), share);
        }
    }
    shares
}

proptest! {
    /// The shares of the core are the ideal ones, within the rounding that
    /// the oracle allows.
    #[test]
    fn the_core_agrees(
        capacity in 0..3_000_u64,
        tenants in prop::collection::vec(
            (1..5_u64, prop::collection::vec(0..1_000_u64, 1..8)),
            1..6,
        ),
    ) {
        let demand: BTreeMap<_, _> = tenants
            .iter()
            .enumerate()
            .flat_map(|(tenant, (_, wants))| {
                let keys = (0..).map(move |client| key(tenant as u64, client));
                keys.zip(wants.iter().copied())
            })
            .collect();
        let weight = |tenant| tenants[usize::try_from(tenant).unwrap()].0;
        let rules: [(Rule, &dyn Algorithm<u64>); 2] = [
            (Rule::FairShare, &FairShare),
            (Rule::ProportionalShare, &ProportionalShare),
        ];
        for (rule, algorithm) in rules {
            let shares = of_the_core(algorithm, capacity, &tenants);
            let ideals = ideals(rule, capacity, &demand, weight);
            for (key, ideal) in &ideals.clients {
                let share = shares[key];
                prop_assert!(
                    ideal.least <= share && share <= ideal.most,
                    "{rule:?}: {key:?} gets {share}, not {ideal:?}"
                );
            }
            let sum: u128 = shares.values().copied().map(u128::from).sum();
            let (least, most) = ideals.total.unwrap();
            prop_assert!(least <= sum && sum <= most, "{rule:?}: {sum}, not {least} to {most}");
        }
    }
}

proptest! {
    /// The owner of a resource, with the ring of the core and with the oracle.
    #[test]
    fn the_ring_of_the_core_has_the_same_owners(
        allocators in prop::collection::btree_map(any::<u64>(), 1..5_u16, 0..6),
        keys in prop::collection::vec(any::<u64>(), 1..20),
    ) {
        let list = allocators.iter();
        let list = list.map(|(it, weight)| (*it, NonZeroU16::new(*weight).unwrap()));
        let ring = Ring::new(1, list);
        for key in keys {
            prop_assert_eq!(ring.owner(&key).copied(), owner(&allocators, key));
        }
    }
}
