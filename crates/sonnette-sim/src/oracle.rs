//! The ideal shares: what each client should hold, from the demand alone.
//!
//! This is a second copy of the rules, written from the documentation and not
//! from the code: Doorman's `doc/algorithms.md` for the four algorithms, and
//! `docs/design/algorithms.md` ("Two levels") for the tenants. It uses nothing
//! of the crates under test. The arithmetic is exact, so a share is a
//! fraction; [`Ideal`] also has the whole units that rounding allows.
//!
//! [`group_ideals`] has the shares of a resource group, and [`tree_ideals`] those in
//! a tree of allocators.

mod group;
pub mod ring;
mod tree;

use std::cmp::Ordering;
use std::collections::BTreeMap;

pub use group::{Demand, GroupIdeal, group_ideals, parts};
pub use tree::{TreeIdeals, Units, tree_group_ideals, tree_ideals};

use crate::event::{Key, TenantId};

/// How a resource is shared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    /// Everybody gets what it wants (`doc/algorithms.md:17-27`).
    None,
    /// The capacity is the most that one client gets
    /// (`doc/algorithms.md:29-41`).
    Static,
    /// An equal share, and a top-up in proportion to what is missing
    /// (`doc/algorithms.md:43-55`).
    ProportionalShare,
    /// Max-min fairness (`doc/algorithms.md:57-69`).
    FairShare,
    /// Together with the other resources that have this rule: they are a group
    /// (`docs/design/dimensions.md`). [`group_ideals`] has the shares. For a
    /// resource alone it is the same as [`FairShare`](Self::FairShare).
    Drf,
}

impl Rule {
    /// Whether the shares together are at most the capacity.
    #[must_use]
    pub fn respects_capacity(self) -> bool {
        matches!(self, Self::ProportionalShare | Self::FairShare | Self::Drf)
    }

    /// A share in whole units is above the exact one minus this, for one level
    /// (`docs/design/algorithms.md`).
    fn lost(self) -> u64 {
        if self == Self::ProportionalShare {
            2
        } else {
            1
        }
    }
}

/// An exact fraction, zero or more, in lowest terms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ratio {
    num: u128,
    den: u128,
}

/// The numbers of a run are far below the point where a product does not fit.
const FITS: &str = "the numbers of a run are small";

impl Ratio {
    /// `num / den`.
    ///
    /// # Panics
    ///
    /// When `den` is zero.
    #[must_use]
    pub fn new(num: u128, den: u128) -> Self {
        assert_ne!(den, 0, "a fraction has a denominator");
        let (mut a, mut b) = (num, den);
        while b > 0 {
            (a, b) = (b, a % b);
        }
        Self {
            num: num / a,
            den: den / a,
        }
    }

    fn whole(units: u64) -> Self {
        Self::new(units.into(), 1)
    }

    fn plus(self, other: Self) -> Self {
        let (left, right, den) = self.with_one_den(other);
        Self::new(left.checked_add(right).expect(FITS), den)
    }

    /// `other` is not larger.
    fn minus(self, other: Self) -> Self {
        let (left, right, den) = self.with_one_den(other);
        Self::new(left.checked_sub(right).expect("not below zero"), den)
    }

    /// Both numerators over the smallest common denominator, and that one.
    fn with_one_den(self, other: Self) -> (u128, u128, u128) {
        let Self { num, den } = Self::new(self.den, other.den);
        let left = self.num.checked_mul(den).expect(FITS);
        let right = other.num.checked_mul(num).expect(FITS);
        (left, right, self.den.checked_mul(den).expect(FITS))
    }

    fn times(self, num: u128, den: u128) -> Self {
        // Reduced first, so that the products stay small.
        let (a, b) = (Self::new(self.num, den), Self::new(num, self.den));
        let num = a.num.checked_mul(b.num).expect(FITS);
        Self::new(num, a.den.checked_mul(b.den).expect(FITS))
    }

    /// The smallest whole number above `self − less`, zero at least.
    fn above(self, less: u64) -> u64 {
        let next = self.num / self.den + 1;
        u64::try_from(next.saturating_sub(less.into())).expect(FITS)
    }

    /// The largest whole number below `self + more`, for `more` above zero.
    fn below(self, more: u64) -> u64 {
        let up = self.num.div_ceil(self.den) + u128::from(more) - 1;
        u64::try_from(up).expect(FITS)
    }
}

impl Ord for Ratio {
    fn cmp(&self, other: &Self) -> Ordering {
        let left = self.num.checked_mul(other.den).expect(FITS);
        left.cmp(&other.num.checked_mul(self.den).expect(FITS))
    }
}

impl PartialOrd for Ratio {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// One of those who share.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Claim {
    /// What it wants.
    pub wants: u64,
    /// Its weight, above zero.
    pub weight: u64,
}

/// Splits `capacity` between `claims`, at one level. The result has the order
/// of `claims`.
#[must_use]
pub fn split(rule: Rule, capacity: Ratio, claims: &[Claim]) -> Vec<Ratio> {
    let wants = |claim: &Claim| Ratio::whole(claim.wants);
    match rule {
        Rule::None => claims.iter().map(wants).collect(),
        Rule::Static => claims.iter().map(|it| wants(it).min(capacity)).collect(),
        Rule::ProportionalShare => proportional(capacity, claims),
        Rule::FairShare | Rule::Drf => max_min(capacity, claims),
    }
}

fn total(parts: impl Iterator<Item = Ratio>) -> Ratio {
    parts.fold(Ratio::whole(0), Ratio::plus)
}

fn weights<'a>(claims: impl Iterator<Item = &'a Claim>) -> u128 {
    claims.map(|claim| u128::from(claim.weight)).sum()
}

fn proportional(capacity: Ratio, claims: &[Claim]) -> Vec<Ratio> {
    let all = weights(claims.iter());
    let wants: Vec<_> = claims.iter().map(|it| Ratio::whole(it.wants)).collect();
    if total(wants.iter().copied()) <= capacity {
        return wants;
    }
    let equal: Vec<_> = claims
        .iter()
        .map(|claim| capacity.times(claim.weight.into(), all))
        .collect();
    let pairs = || wants.iter().copied().zip(equal.iter().copied());
    let left = |(wants, equal): (Ratio, Ratio)| (wants < equal).then(|| equal.minus(wants));
    let missing = |(wants, equal): (Ratio, Ratio)| (wants > equal).then(|| wants.minus(equal));
    let extra = total(pairs().filter_map(left));
    let need = total(pairs().filter_map(missing));
    let share = |pair: (Ratio, Ratio)| match missing(pair) {
        // extra / need of what is missing.
        Some(missing) => {
            let top_up = missing.times(extra.num, extra.den);
            pair.1.plus(top_up.times(need.den, need.num))
        }
        None => pair.0,
    };
    pairs().map(share).collect()
}

/// In rounds: whoever wants no more than its part of what is left gets what it
/// wants, until nobody does. The others get their parts.
fn max_min(capacity: Ratio, claims: &[Claim]) -> Vec<Ratio> {
    let mut left = capacity;
    let mut shares: Vec<Option<Ratio>> = vec![None; claims.len()];
    loop {
        let open = || claims.iter().zip(&shares).filter(|(_, it)| it.is_none());
        let all = weights(open().map(|(claim, _)| claim));
        let part = |claim: &Claim| left.times(claim.weight.into(), all);
        let content: Vec<bool> = claims
            .iter()
            .zip(&shares)
            .map(|(claim, share)| share.is_none() && Ratio::whole(claim.wants) <= part(claim))
            .collect();
        if !content.contains(&true) {
            let rest =
                |(claim, share): (&Claim, &Option<Ratio>)| share.unwrap_or_else(|| part(claim));
            return claims.iter().zip(&shares).map(rest).collect();
        }
        for ((claim, share), content) in claims.iter().zip(&mut shares).zip(content) {
            if content {
                let wants = Ratio::whole(claim.wants);
                left = left.minus(wants);
                *share = Some(wants);
            }
        }
    }
}

/// What one client should hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ideal {
    /// The exact share.
    pub exact: Ratio,
    /// The smallest number of whole units that rounding allows.
    pub least: u64,
    /// The largest one. It is never above what the client wants.
    pub most: u64,
}

/// What the clients of one resource should hold.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ideals {
    /// Each client.
    pub clients: BTreeMap<Key, Ideal>,
    /// The least and the most that they hold together, if the rule respects
    /// the capacity: all of it, or all that they want, less the rounding.
    pub total: Option<(u128, u128)>,
}

/// The shares of the clients that want `demand` of one resource.
///
/// With a rule that respects the capacity, the capacity is shared between the
/// tenants, and then the part of each tenant between its clients, which weigh
/// the same. The other rules look at each client alone.
///
/// # Panics
///
/// When the numbers are too large for exact fractions of 128 bits, far above
/// those of a run.
#[must_use]
pub fn ideals(
    rule: Rule,
    capacity: u64,
    demand: &BTreeMap<Key, u64>,
    weight: impl Fn(TenantId) -> u64,
) -> Ideals {
    let single = |&wants: &u64| Claim { wants, weight: 1 };
    let capacity_units = capacity;
    let capacity = Ratio::whole(capacity);
    if !rule.respects_capacity() {
        let alone = |(key, wants): (&Key, &u64)| {
            let exact = split(rule, capacity, &[single(wants)])[0];
            let units = u64::try_from(exact.num).expect("the smaller of two whole numbers");
            let ideal = Ideal {
                exact,
                least: units,
                most: units,
            };
            (*key, ideal)
        };
        return Ideals {
            clients: demand.iter().map(alone).collect(),
            total: None,
        };
    }

    let mut tenants: BTreeMap<TenantId, Vec<(Key, u64)>> = BTreeMap::new();
    for (key, wants) in demand {
        tenants.entry(key.tenant).or_default().push((*key, *wants));
    }
    let claims: Vec<_> = tenants
        .iter()
        .map(|(tenant, clients)| Claim {
            // More than there is of anything makes no difference.
            wants: clients.iter().fold(0, |sum, it| sum.saturating_add(it.1)),
            weight: weight(*tenant),
        })
        .collect();
    let mut ideals = BTreeMap::new();
    for (part, clients) in split(rule, capacity, &claims)
        .into_iter()
        .zip(tenants.values())
    {
        let inside: Vec<_> = clients.iter().map(|(_, wants)| single(wants)).collect();
        // Each level rounds: down by less than `lost` units, and up by less
        // than one unit per claim.
        let claims = (claims.len() + inside.len()) as u64;
        for (exact, (key, wants)) in split(rule, part, &inside).into_iter().zip(clients) {
            let ideal = Ideal {
                exact,
                least: exact.above(2 * rule.lost()),
                most: exact.below(claims).min(*wants),
            };
            ideals.insert(*key, ideal);
        }
    }
    let wants: u128 = demand.values().copied().map(u128::from).sum();
    let most = wants.min(capacity_units.into());
    // Each split drops fewer units than it has claims.
    let dropped = (demand.len() as u128).saturating_sub(1);
    Ideals {
        clients: ideals,
        total: Some((most.saturating_sub(dropped), most)),
    }
}
