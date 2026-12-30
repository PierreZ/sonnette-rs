//! The ideal shares of a resource group: Dominant Resource Fairness
//! (UCB/EECS-2011-18, §6.1), between the tenants and then between the clients
//! of each one (`docs/design/dimensions.md`).

use std::collections::BTreeMap;

use num_rational::BigRational;

use crate::event::{Key, ResourceId, TenantId};

/// One of those who share a group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Demand {
    /// What it wants of each resource.
    pub wants: Vec<u64>,
    /// Its weight, above zero.
    pub weight: u64,
}

pub(super) fn whole(units: u64) -> BigRational {
    BigRational::from_integer(units.into())
}

/// The part of all its wants that each of `demands` gets, from 0 to 1, when
/// they share `capacities`. The result has the order of `demands`.
///
/// The dominant share of each one is `level × weight`, for one level that
/// rises from zero. Who has all it wants stops, and so does everybody who
/// wants some of a resource that is full (§6.1; §4.3 for the weights).
/// Who wants some of a resource without capacity gets nothing (OQ-S30).
#[must_use]
pub fn parts(capacities: &[BigRational], demands: &[Demand]) -> Vec<BigRational> {
    let zero = whole(0);
    // The part of its wants that each one gets per unit of the level.
    let speed = |demand: &Demand| {
        let wanted = demand.wants.iter().zip(capacities);
        let mut wanted = wanted.filter(|(wants, _)| **wants > 0);
        if wanted.clone().any(|(_, capacity)| *capacity == zero) {
            return None;
        }
        // Its dominant share if it had all it wants.
        let first = wanted
            .next()
            .map(|(wants, capacity)| whole(*wants) / capacity)?;
        let dominant = wanted.fold(first, |most, (wants, capacity)| {
            most.max(whole(*wants) / capacity)
        });
        Some(whole(demand.weight) / dominant)
    };
    let mut parts = vec![zero.clone(); demands.len()];
    let mut rising: BTreeMap<usize, BigRational> = demands
        .iter()
        .enumerate()
        .filter_map(|(place, demand)| Some((place, speed(demand)?)))
        .collect();
    loop {
        // The level at which each resource is full, if somebody rises in it.
        let full: Vec<Option<BigRational>> = capacities
            .iter()
            .enumerate()
            .map(|(resource, capacity)| {
                let wants = |place: usize| whole(demands[place].wants[resource]);
                let used = (0..demands.len())
                    .map(|place| &parts[place] * wants(place))
                    .fold(zero.clone(), |sum, used| sum + used);
                let rate = rising
                    .iter()
                    .map(|(place, speed)| speed * wants(*place))
                    .fold(zero.clone(), |sum, rate| sum + rate);
                (rate > zero).then(|| (capacity - used) / rate)
            })
            .collect();
        let content = rising.values().map(BigRational::recip);
        let Some(level) = content.chain(full.iter().flatten().cloned()).min() else {
            // Nobody rises any more.
            return parts;
        };
        rising.retain(|&place, speed| {
            let is_content = speed.recip() == level;
            let mut wanted = demands[place].wants.iter().zip(&full);
            let is_stopped =
                wanted.any(|(wants, full)| *wants > 0 && full.as_ref() == Some(&level));
            if is_content || is_stopped {
                parts[place] = &level * &*speed;
                return false;
            }
            true
        });
    }
}

/// What one client should hold of one resource of a group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupIdeal {
    /// The exact share.
    pub exact: BigRational,
    /// The smallest number of whole units that rounding allows.
    pub least: u64,
    /// The largest one. It is never above what the client wants.
    pub most: u64,
}

/// The shares of the clients that want `demand` of the resources of a group,
/// which have `capacities`.
///
/// The capacities are shared between the tenants, and then what each tenant
/// gets between its clients, which weigh the same.
///
/// # Panics
///
/// When the demand names a resource that has no entry in `capacities`.
#[must_use]
pub fn group_ideals(
    capacities: &BTreeMap<ResourceId, u64>,
    demand: &BTreeMap<Key, u64>,
    weight: impl Fn(TenantId) -> u64,
) -> BTreeMap<Key, GroupIdeal> {
    let places: BTreeMap<ResourceId, usize> = capacities.keys().copied().zip(0..).collect();
    let mut tenants: BTreeMap<TenantId, BTreeMap<u64, Demand>> = BTreeMap::new();
    for (key, wants) in demand {
        let clients = tenants.entry(key.tenant).or_default();
        let client = clients.entry(key.client).or_insert_with(|| Demand {
            wants: vec![0; places.len()],
            weight: 1,
        });
        client.wants[places[&key.resource]] = *wants;
    }
    let sums: Vec<_> = tenants
        .iter()
        .map(|(tenant, clients)| {
            let sum = |place: usize| {
                let wants = clients.values().map(|client| client.wants[place]);
                wants.fold(0, u64::saturating_add)
            };
            Demand {
                wants: (0..places.len()).map(sum).collect(),
                weight: weight(*tenant),
            }
        })
        .collect();
    let units: Vec<_> = capacities.values().map(|units| whole(*units)).collect();

    let mut ideals = BTreeMap::new();
    let of_tenants = parts(&units, &sums);
    for (((tenant, clients), sum), part) in tenants.iter().zip(&sums).zip(of_tenants) {
        let shares: Vec<_> = sum.wants.iter().map(|it| &part * whole(*it)).collect();
        let inside: Vec<_> = clients.values().cloned().collect();
        let rounding = rounding(&sums, &inside);
        for (client, part) in clients.keys().zip(parts(&shares, &inside)) {
            for &resource in capacities.keys() {
                let key = Key {
                    client: *client,
                    tenant: *tenant,
                    resource,
                };
                let Some(&wants) = demand.get(&key) else {
                    continue;
                };
                let units = |part: BigRational| {
                    let part = part.max(whole(0)).min(whole(1));
                    part * whole(wants)
                };
                let to_u64 = |units: BigRational| {
                    u64::try_from(units.to_integer()).expect("at most what is wanted")
                };
                let ideal = GroupIdeal {
                    exact: units(part.clone()),
                    least: to_u64(units(&part - &rounding).ceil()),
                    most: to_u64(units(&part + &rounding)),
                };
                ideals.insert(key, ideal);
            }
        }
    }
    ideals
}

/// How much rounding may move the part of its wants that a client gets:
/// `4 × n × r / s` at each of the two levels. `n` is the number of those who
/// share, `r` the largest ratio between what one of them wants of two
/// resources, and `s` the smallest wants above zero
/// (`docs/design/dimensions.md`, "In integers").
pub(super) fn rounding(tenants: &[Demand], clients: &[Demand]) -> BigRational {
    let wanted = |demand: &Demand| {
        let wants = demand.wants.iter().copied().filter(|wants| *wants > 0);
        Some((wants.clone().min()?, wants.max()?))
    };
    let all = || tenants.iter().chain(clients).filter_map(wanted);
    let smallest = all().map(|(least, _)| least).min().unwrap_or(1);
    let ratio = all().map(|(least, most)| whole(most) / whole(least)).max();
    let count = 4 * (tenants.len() + clients.len()) as u64;
    whole(count) * ratio.unwrap_or(whole(1)) / whole(smallest)
}
