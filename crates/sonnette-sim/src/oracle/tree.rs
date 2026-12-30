//! The shares in a tree of allocators (`docs/design/tree.md`, "How the capacity
//! is split").
//!
//! The root alone splits between the tenants, so each tenant gets what one flat
//! allocator gives it. Inside a tenant, each allocator splits what it has
//! between its children, by the number of machines that each one stands for.

use std::collections::BTreeMap;

use num_rational::BigRational;

use super::group::{rounding, whole};
use super::{Claim, Demand, Ratio, Rule, ideals, parts, split};
use crate::event::{AllocatorId, ClientId, Key, ResourceId, TenantId};
use crate::tree::{ROOT, TreePlan, as_client, node_of};

/// The least and the most units that rounding allows.
pub type Units = (u64, u64);

/// What the machines below one tree should hold, of a resource alone or of a
/// group.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TreeIdeals {
    /// Each machine.
    pub clients: BTreeMap<Key, Units>,
    /// The machines of each tenant together: the share of the tenant with one
    /// flat allocator. Not for a group, where different mixes leave some of it
    /// unused (`docs/design/open-questions.md`, OQ-S31).
    pub tenants: BTreeMap<(TenantId, ResourceId), (u128, u128)>,
}

/// The shares of the machines that want `demand` of one resource.
///
/// - The machines of a tenant hold together its share `S` of a flat allocator.
/// - A machine holds at least `min(wants, S / N)`, with `N` the machines of its
///   tenant that want something (OQ-S35). `ProportionalShare` counts a claim that
///   wants nothing too, so there `N` is larger: at each level, each child that has
///   an entry is one at least.
/// - With `FairShare`, it holds what the splits of all levels give it.
///
/// # Panics
///
/// When the numbers are too large for exact fractions of 128 bits, far above
/// those of a run.
#[must_use]
pub fn tree_ideals(
    tree: &TreePlan,
    rule: Rule,
    capacity: u64,
    demand: &BTreeMap<Key, u64>,
    weight: impl Fn(TenantId) -> u64,
) -> TreeIdeals {
    if !rule.respects_capacity() {
        // As without a tree: `min(capacity, wants)`, or all the wants.
        let flat = ideals(rule, capacity, demand, weight).clients.into_iter();
        return TreeIdeals {
            clients: flat.map(|(key, it)| (key, (it.least, it.most))).collect(),
            tenants: BTreeMap::new(),
        };
    }
    let mut of_tenants: BTreeMap<TenantId, BTreeMap<Key, u64>> = BTreeMap::new();
    for (key, wants) in demand {
        of_tenants
            .entry(key.tenant)
            .or_default()
            .insert(*key, *wants);
    }
    let claims: Vec<_> = of_tenants
        .iter()
        .map(|(tenant, clients)| Claim {
            wants: clients.values().copied().fold(0, u64::saturating_add),
            weight: weight(*tenant),
        })
        .collect();
    let mut result = TreeIdeals::default();
    let shares = split(rule, Ratio::whole(capacity), &claims);
    for ((clients, claim), share) in of_tenants.values().zip(&claims).zip(shares) {
        let (&first, _) = clients.first_key_value().expect("a tenant has a client");
        // Each split drops fewer units than it has claims, so all the splits of
        // the tenant together fewer than it has machines.
        let dropped = clients.len() as u64 - 1;
        let least = share.above(rule.lost()).saturating_sub(dropped);
        let most = share.below(claims.len() as u64).min(claim.wants);
        let together = (u128::from(least), u128::from(most));
        let place = (first.tenant, first.resource);
        result.tenants.insert(place, together);

        let own = clients.iter().map(|(key, it)| (key.client, vec![*it]));
        let has = BigRational::new(share.num.into(), share.den.into());
        let splits = splits(tree, ROOT, std::slice::from_ref(&has), &own.collect());
        let to_u64 = |units: BigRational| {
            let units = units.max(whole(0)).to_integer();
            u64::try_from(units).expect("about what is wanted")
        };
        for (key, &wants) in clients {
            // One split between the tenants, and one at each level.
            let levels = tree.above(key.client).count() as u64 + 1;
            let split = &splits[&key.client];
            // As `Ratio::above` and `Ratio::below`.
            let sure = (&has * &split.equal).min(whole(wants));
            let least = to_u64(sure + whole(1)).saturating_sub(rule.lost() * levels);
            let mut units = (least, wants);
            if rule == Rule::FairShare {
                let exact = &split.part * whole(wants);
                let least = to_u64(&exact + whole(1)).saturating_sub(levels);
                let claims = (claims.len() + split.claims) as u64;
                let most = to_u64(exact.ceil() + whole(claims - 1));
                units = (units.0.max(least), units.1.min(most));
            }
            result.clients.insert(*key, units);
        }
    }
    result
}

/// The shares of the machines that want `demand` of the resources of a group,
/// which have `capacities` at the root.
///
/// # Panics
///
/// When the demand names a resource that has no entry in `capacities`.
#[must_use]
pub fn tree_group_ideals(
    tree: &TreePlan,
    capacities: &BTreeMap<ResourceId, u64>,
    demand: &BTreeMap<Key, u64>,
    weight: impl Fn(TenantId) -> u64,
) -> TreeIdeals {
    let places: BTreeMap<ResourceId, usize> = capacities.keys().copied().zip(0..).collect();
    let mut tenants: BTreeMap<TenantId, BTreeMap<ClientId, Vec<u64>>> = BTreeMap::new();
    for (key, wants) in demand {
        let clients = tenants.entry(key.tenant).or_default();
        let client = clients
            .entry(key.client)
            .or_insert_with(|| vec![0; places.len()]);
        client[places[&key.resource]] = *wants;
    }
    let sums = tenants.iter().map(|(tenant, clients)| Demand {
        wants: sum(&clients.values(), places.len()),
        weight: weight(*tenant),
    });
    let sums: Vec<_> = sums.collect();
    let units: Vec<_> = capacities.values().map(|units| whole(*units)).collect();
    let mut result = TreeIdeals::default();
    for (((tenant, clients), sum), part) in tenants.iter().zip(&sums).zip(parts(&units, &sums)) {
        let have: Vec<_> = sum.wants.iter().map(|it| &part * whole(*it)).collect();
        let splits = splits(tree, ROOT, &have, clients);
        // That of a flat allocator is for two levels.
        let machines = clients.values().map(|wants| Demand {
            wants: wants.clone(),
            weight: 1,
        });
        let machines: Vec<_> = machines.collect();
        let rounding = rounding(&sums, &machines) * whole(tree.depth().into());
        for (client, split) in &splits {
            for &resource in places.keys() {
                let key = Key {
                    client: *client,
                    tenant: *tenant,
                    resource,
                };
                let Some(&wants) = demand.get(&key) else {
                    continue;
                };
                let units = |part: BigRational| part.max(whole(0)).min(whole(1)) * whole(wants);
                let to_u64 = |units: BigRational| {
                    u64::try_from(units.to_integer()).expect("at most what is wanted")
                };
                let least = to_u64(units(&split.part - &rounding).ceil());
                let most = to_u64(units(&split.part + &rounding));
                result.clients.insert(key, (least, most));
            }
        }
    }
    result
}

/// What the splits give to a machine.
struct Split {
    /// The part of all its wants that it gets, from 0 to 1.
    part: BigRational,
    /// The part of the share of its tenant that it is sure of, if it wants that
    /// much: its weight among the claims, at each level.
    equal: BigRational,
    /// How many claims all the splits above it have.
    claims: usize,
}

/// Splits what `server` has for one tenant between its children, down to the
/// machines. `have` and the wants of each of `machines` are by resource.
fn splits(
    tree: &TreePlan,
    server: AllocatorId,
    have: &[BigRational],
    machines: &BTreeMap<ClientId, Vec<u64>>,
) -> BTreeMap<ClientId, Split> {
    // The machines that each child stands for: itself, or those below it.
    let mut children: BTreeMap<ClientId, BTreeMap<ClientId, Vec<u64>>> = BTreeMap::new();
    for (machine, wants) in machines {
        let mut path = vec![*machine];
        path.extend(tree.above(*machine).map(as_client));
        let place = path.iter().position(|it| *it == as_client(server));
        let child = path[place.expect("it is below the server") - 1];
        let below = children.entry(child).or_default();
        below.insert(*machine, wants.clone());
    }
    let claims: Vec<_> = children
        .values()
        .map(|below| {
            let busy = below
                .values()
                .filter(|it| it.iter().any(|wants| *wants > 0));
            Demand {
                wants: sum(&below.values(), have.len()),
                weight: busy.count().max(1) as u64,
            }
        })
        .collect();
    let mut result = BTreeMap::new();
    let all = claims.len();
    let weights: u64 = claims.iter().map(|it| it.weight).sum();
    for (((child, below), claim), part) in children.iter().zip(&claims).zip(parts(have, &claims)) {
        let equal = whole(claim.weight) / whole(weights);
        if below.keys().eq([child]) {
            let claims = all;
            result.insert(
                *child,
                Split {
                    part,
                    equal,
                    claims,
                },
            );
            continue;
        }
        let has: Vec<_> = claim.wants.iter().map(|it| &part * whole(*it)).collect();
        let node = node_of(*child).expect("a machine has nothing below");
        for (machine, mut split) in splits(tree, node, &has, below) {
            split.claims += all;
            split.equal *= &equal;
            result.insert(machine, split);
        }
    }
    result
}

/// The sum of each resource.
fn sum<'a>(wants: &(impl Iterator<Item = &'a Vec<u64>> + Clone), resources: usize) -> Vec<u64> {
    let of = |place: usize| {
        let wants = wants.clone().map(|it| it[place]);
        wants.fold(0, u64::saturating_add)
    };
    (0..resources).map(of).collect()
}
