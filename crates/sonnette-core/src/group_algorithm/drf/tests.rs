use super::*;
use crate::{Algorithm, Claim, FairShare, testing};
use core::num::NonZeroU64;
use num_rational::BigRational;
use proptest::prelude::*;

/// Claims from (wants, weight).
fn claims<const N: usize>(claims: &[([u64; N], u64)]) -> Vec<GroupClaim<u64>> {
    claims
        .iter()
        .map(|&(wants, weight)| GroupClaim {
            wants: wants.to_vec(),
            weight: NonZeroU64::new(weight).expect("a weight is not zero"),
        })
        .collect()
}

fn all_shares(capacities: &[u64], claims: &[GroupClaim<u64>]) -> Vec<Vec<u64>> {
    (0..claims.len())
        .map(|requester| Drf.shares(capacities, claims, requester))
        .collect()
}

fn shares<const N: usize>(capacities: [u64; N], list: &[([u64; N], u64)]) -> Vec<Vec<u64>> {
    all_shares(&capacities, &claims(list))
}

/// UCB/EECS-2011-18, §4.1: 9 CPUs and 18 GB. Three tasks of (1 CPU, 4 GB) and
/// two of (3 CPUs, 1 GB).
#[test]
fn gives_the_example_of_the_paper() {
    assert_eq!(
        shares([9, 18], &[([9, 36], 1), ([27, 9], 1)]),
        [[3, 12], [6, 2]]
    );
}

/// `docs/design/dimensions.md`, "Examples".
#[test]
fn what_a_satisfied_claim_leaves_goes_to_the_others() {
    assert_eq!(
        shares([9, 18], &[([1, 4], 1), ([27, 9], 1)]),
        [[1, 4], [8, 2]]
    );
}

/// UCB/EECS-2011-18, §6.2, Theorem 9; `docs/design/dimensions.md`, "Examples".
#[test]
fn a_claim_goes_on_when_a_resource_that_it_does_not_want_is_full() {
    let list = [([48, 0], 1), ([24, 48], 1), ([0, 48], 1)];
    assert_eq!(shares([24, 24], &list), [[18, 0], [6, 12], [0, 12]]);
    // The first gets less when the third leaves.
    assert_eq!(shares([24, 24], &list[..2]), [[16, 0], [8, 16]]);
}

/// `docs/design/dimensions.md`, "Examples".
#[test]
fn a_weight_is_a_right_to_a_larger_dominant_share() {
    assert_eq!(
        shares([100, 100], &[([100, 50], 3), ([50, 100], 1)]),
        [[85, 42], [15, 30]]
    );
}

/// `docs/design/dimensions.md`, "Examples": both can do 71 % of their work.
#[test]
fn shares_writes_and_bytes_together() {
    let list = [([1000, 2_000_000], 1), ([400, 10_000_000], 1)];
    assert_eq!(
        shares([1000, 10_000_000], &list),
        [[714, 1_428_571], [286, 7_150_000]]
    );
}

/// `docs/design/dimensions.md`, "The clients of a tenant".
#[test]
fn different_mixes_leave_a_part_unused() {
    assert_eq!(
        shares([100, 50], &[([100, 0], 1), ([100, 100], 1)]),
        [[66, 0], [34, 34]]
    );
}

/// `docs/design/open-questions.md`, OQ-S30.
#[test]
fn a_resource_without_capacity_stops_only_those_who_want_it() {
    assert_eq!(
        shares([100, 0], &[([80, 1], 1), ([80, 0], 1), ([80, 0], 1)]),
        [[0, 0], [50, 0], [50, 0]]
    );
}

#[test]
fn everybody_gets_all_when_all_fits() {
    let list = [([7, 3], 5), ([1, 9], 1), ([0, 0], 2)];
    assert_eq!(shares([8, 12], &list), [[7, 3], [1, 9], [0, 0]]);
}

#[test]
fn a_group_or_a_list_of_claims_can_be_empty() {
    assert_eq!(shares([], &[([], 1)]), [[0; 0]]);
    testing::group_algorithm::<u64>(&Drf, &[vec![], vec![1, 2]], &[]);
}

/// `docs/design/dimensions.md`, "How far from the exact shares": the rounding
/// is not small for every group.
#[test]
fn one_unit_can_stand_for_more_than_another_claim_wants() {
    let capacities = [999, 999_501_000, 1000];
    let claims = claims(&[
        ([1000, 0, 0], 1),
        ([1000, 1_000_000_000, 0], 1),
        ([0, 500_000_000, 0], 2),
        ([0, 1000, 1000], 1),
    ]);
    assert_eq!(reference(&capacities, &claims)[3], ratio(1, 1));
    assert_eq!(Drf.shares(&capacities, &claims, 3), [0, 501, 501]);
}

/// The same section: the last unit of the first resource stands for 43 units
/// of the third one for one claim and for 78 for another. So the first claim
/// is further from its exact part than claims / smallest wants, four times.
/// A run of CI with a random seed found this group.
#[test]
fn a_mixed_claim_moves_the_others_by_more_than_one_unit() {
    let capacities = [1852, 761_754, 79_068];
    let claims = claims(&[
        ([0, 721_703, 6671], 1),
        ([3493, 198_725, 67_216], 1),
        ([6684, 3705, 287_608], 1),
        ([9899, 2522, 769_765], 1),
    ]);
    let shares = all_shares(&capacities, &claims);
    let expected = [
        [0, 299_997, 2773],
        [728, 41_462, 14_024],
        [723, 401, 31_135],
        [400, 102, 31_136],
    ];
    assert_eq!(shares, expected);
    let gap = &reference(&capacities, &claims)[0] - ratio(2773, 6671);
    assert!(gap > ratio(4 * 4, 2522));
    assert!(gap < rounding(&claims));
    // On the third resource, less than the units that the others can take too
    // many of.
    assert!(
        gap * ratio(6671, 1) < ratio(67_216, 3493) + ratio(287_608, 6684) + ratio(769_765, 9899)
    );
}

fn ratio(num: u64, den: u64) -> BigRational {
    BigRational::new(num.into(), den.into())
}

/// The dominant share of a claim that has all it wants, or `None` if it wants
/// nothing or some of a resource without capacity.
fn dominant_share(capacities: &[u64], claim: &GroupClaim<u64>) -> Option<BigRational> {
    let wanted = || {
        let both = claim.wants.iter().zip(capacities);
        both.filter(|&(&wants, _)| wants > 0)
    };
    if wanted().any(|(_, &capacity)| capacity == 0) {
        return None;
    }
    wanted()
        .map(|(&wants, &capacity)| ratio(wants, capacity))
        .max()
}

/// Progressive filling as the paper describes it (§6.1), with exact fractions:
/// raise all the dominant shares together, stop those who use a full resource,
/// go on. The result is the part of its wants that each claim gets.
fn reference(capacities: &[u64], claims: &[GroupClaim<u64>]) -> Vec<BigRational> {
    let (zero, one) = (ratio(0, 1), ratio(1, 1));
    // The part of its wants that a claim gets while the level rises by one.
    let speeds: Vec<BigRational> = claims
        .iter()
        .map(|claim| {
            dominant_share(capacities, claim)
                .map_or(zero.clone(), |all| ratio(claim.weight.get(), 1) / all)
        })
        .collect();
    let mut left: Vec<BigRational> = capacities.iter().map(|&c| ratio(c, 1)).collect();
    let mut parts = vec![zero.clone(); claims.len()];
    let mut rising: Vec<usize> = (0..claims.len()).filter(|&i| speeds[i] > zero).collect();
    while !rising.is_empty() {
        let rates: Vec<BigRational> = (0..capacities.len())
            .map(|j| {
                let rates = rising
                    .iter()
                    .map(|&i| &speeds[i] * ratio(claims[i].wants[j], 1));
                rates.fold(zero.clone(), |sum, rate| sum + rate)
            })
            .collect();
        let satisfied = rising.iter().map(|&i| (&one - &parts[i]) / &speeds[i]);
        let full = left
            .iter()
            .zip(&rates)
            .filter(|(_, rate)| **rate > zero)
            .map(|(left, rate)| left / rate);
        let step = satisfied.chain(full).min().expect("some claim is rising");
        for &i in &rising {
            parts[i] += &step * &speeds[i];
        }
        for (left, rate) in left.iter_mut().zip(&rates) {
            *left -= &step * rate;
        }
        rising.retain(|&i| {
            let mut wants = claims[i].wants.iter().zip(&left);
            parts[i] < one && wants.all(|(&wants, left)| wants == 0 || *left > zero)
        });
    }
    parts
}

#[test]
fn the_reference_gives_the_example_of_the_paper() {
    let claims = claims(&[([9, 36], 1), ([27, 9], 1)]);
    assert_eq!(reference(&[9, 18], &claims), [ratio(1, 3), ratio(2, 9)]);
}

/// How much rounding may move the part of its wants that a claim gets
/// (`docs/design/dimensions.md`, "How far from the exact shares").
fn rounding(claims: &[GroupClaim<u64>]) -> BigRational {
    let wanted = |claim: &GroupClaim<u64>| {
        let wants: Vec<u64> = claim.wants.iter().copied().filter(|&w| w > 0).collect();
        Some((*wants.iter().min()?, *wants.iter().max()?))
    };
    let ranges: Vec<(u64, u64)> = claims.iter().filter_map(wanted).collect();
    let smallest = ranges.iter().map(|&(min, _)| min).min().unwrap_or(1);
    let mix = ranges.iter().map(|&(min, max)| ratio(max, min)).max();
    ratio(4 * claims.len() as u64, smallest) * mix.unwrap_or(ratio(1, 1))
}

/// Wants of one to a thousand times `unit`, or none of a resource.
fn any_wants(unit: u64) -> impl Strategy<Value = u64> {
    prop_oneof![
        1 => Just(0),
        2 => unit..10 * unit,
        2 => unit..1000 * unit,
    ]
}

/// 1 to 8 claims on 1 to 3 resources, each with a capacity from nothing to a
/// bit more than all its wants. With wants of a million units and more, the
/// rounding is small even for claims that mix very different wants.
fn any_case() -> impl Strategy<Value = (Vec<u64>, Vec<GroupClaim<u64>>)> {
    (1..=3_usize, prop_oneof![Just(1000), Just(1_000_000)])
        .prop_flat_map(|(resources, unit)| {
            let claim = (
                prop::collection::vec(any_wants(unit), resources),
                prop_oneof![Just(1), 1..10_u64],
            );
            prop::collection::vec(claim, 1..=8)
        })
        .prop_flat_map(|list| {
            let claims: Vec<_> = list
                .into_iter()
                .map(|(wants, weight)| GroupClaim {
                    wants,
                    weight: NonZeroU64::new(weight).expect("a weight is not zero"),
                })
                .collect();
            let capacities: Vec<_> = (0..claims[0].wants.len())
                .map(|j| {
                    let total: u64 = claims.iter().map(|claim| claim.wants[j]).sum();
                    prop_oneof![1 => Just(0), 15 => 0..=total + total / 4]
                })
                .collect();
            (capacities, Just(claims))
        })
}

/// A claim and what `Drf` gave it, in exact numbers.
struct Outcome {
    wants: Vec<u64>,
    shares: Vec<u64>,
    weight: BigRational,
    /// Its dominant share if it had all it wants.
    all: BigRational,
    /// The part of the wants that it holds, on its worst resource.
    part: BigRational,
}

/// The claims that the properties are about: not those that want nothing, or
/// some of a resource without capacity.
fn outcomes(capacities: &[u64], claims: &[GroupClaim<u64>]) -> Vec<Outcome> {
    all_shares(capacities, claims)
        .into_iter()
        .zip(claims)
        .filter_map(|(shares, claim)| {
            Some(Outcome {
                all: dominant_share(capacities, claim)?,
                part: part_done(&claim.wants, &shares, &ratio(1, 1))?,
                wants: claim.wants.clone(),
                weight: ratio(claim.weight.get(), 1),
                shares,
            })
        })
        .collect()
}

/// The part of its work that somebody with these `wants` can do with `shares`
/// times `scale`.
fn part_done(wants: &[u64], shares: &[u64], scale: &BigRational) -> Option<BigRational> {
    let wanted = wants.iter().zip(shares).filter(|&(&wants, _)| wants > 0);
    wanted
        .map(|(&wants, &share)| ratio(share, wants) * scale)
        .min()
}

fn unused(capacity: u64, outcomes: &[Outcome], resource: usize) -> u64 {
    let held: u64 = outcomes
        .iter()
        .map(|outcome| outcome.shares[resource])
        .sum();
    capacity - held
}

proptest! {
    #[test]
    fn agrees_with_the_reference((capacities, claims) in any_case()) {
        let rounding = rounding(&claims);
        let reference = reference(&capacities, &claims);
        for ((shares, claim), exact) in all_shares(&capacities, &claims).iter().zip(&claims).zip(reference) {
            for (&share, &wants) in shares.iter().zip(&claim.wants) {
                if wants > 0 {
                    let part = ratio(share, wants);
                    prop_assert!(part <= &exact + &rounding, "{part} is not {exact}");
                    prop_assert!(part >= &exact - &rounding, "{part} is not {exact}");
                }
            }
        }
    }

    /// UCB/EECS-2011-18, §6.1, Theorem 1, and §6.2, Theorem 3 (Pareto
    /// efficiency): who lacks something wants some of a full resource, of
    /// which nobody has a larger dominant share for its weight.
    #[test]
    fn who_lacks_something_has_a_bottleneck((capacities, claims) in any_case()) {
        let rounding = rounding(&claims);
        let outcomes = outcomes(&capacities, &claims);
        for poor in outcomes.iter().filter(|o| o.shares != o.wants) {
            let level = (&poor.part + &rounding) * &poor.all / &poor.weight;
            let bottleneck = (0..capacities.len()).any(|j| {
                poor.wants[j] > 0
                    && unused(capacities[j], &outcomes, j) < claims.len() as u64
                    && outcomes
                        .iter()
                        .filter(|rich| rich.wants[j] > 0)
                        .all(|rich| (&rich.part - &rounding) * &rich.all / &rich.weight <= level)
            });
            prop_assert!(bottleneck, "{:?} of {:?}", poor.shares, poor.wants);
        }
    }

    /// UCB/EECS-2011-18, §6.2, Theorem 4.
    #[test]
    fn everybody_has_the_share_of_its_weight((capacities, claims) in any_case()) {
        let rounding = rounding(&claims);
        let outcomes = outcomes(&capacities, &claims);
        let total: u64 = claims.iter().map(|claim| claim.weight.get()).sum();
        for outcome in &outcomes {
            let sure = &outcome.weight / ratio(total, 1) / &outcome.all;
            prop_assert!(&outcome.part + &rounding >= sure.min(ratio(1, 1)));
        }
    }

    /// UCB/EECS-2011-18, §6.2, Theorem 5.
    #[test]
    fn nobody_envies_another((capacities, claims) in any_case()) {
        let rounding = rounding(&claims);
        let outcomes = outcomes(&capacities, &claims);
        for poor in outcomes.iter().filter(|o| o.shares != o.wants) {
            for other in &outcomes {
                // The rounding of the other one, in its own units.
                let exact: Vec<u64> = other
                    .shares
                    .iter()
                    .zip(&other.wants)
                    .map(|(&share, &wants)| {
                        let slack = (&rounding * ratio(wants, 1)).ceil().to_integer();
                        share.saturating_sub(slack.try_into().unwrap_or(u64::MAX))
                    })
                    .collect();
                let scale = &poor.weight / &other.weight;
                let with_the_other = part_done(&poor.wants, &exact, &scale).expect("it wants some");
                prop_assert!(with_the_other <= &poor.part + &rounding);
            }
        }
    }

    /// Unit for unit, with the smallest and the largest numbers.
    #[test]
    fn with_one_resource_it_is_fair_share(
        capacity in prop_oneof![0..1000_u64, any::<u64>()],
        list in prop::collection::vec(
            (prop_oneof![0..100_u64, any::<u64>()], prop_oneof![1..5_u64, 1..=u64::MAX]),
            1..20,
        ),
    ) {
        let single: Vec<Claim<u64>> = list
            .iter()
            .map(|&(wants, weight)| Claim {
                wants,
                weight: NonZeroU64::new(weight).expect("a weight is not zero"),
            })
            .collect();
        let group = claims(&list.iter().map(|&(wants, w)| ([wants], w)).collect::<Vec<_>>());
        for requester in 0..list.len() {
            prop_assert_eq!(
                Drf.shares(&[capacity], &group, requester),
                [FairShare.share(capacity, &single, requester)]
            );
        }
    }

    #[test]
    fn conforms(
        (capacities, claims) in any_case(),
        extreme_capacities: [u64; 3],
        small in prop::array::uniform3(0..20_u64),
        extreme in prop::collection::vec(
            (
                prop::array::uniform3(prop_oneof![0..10_u64, any::<u64>()]),
                prop_oneof![1..5_u64, 1..=u64::MAX],
            ),
            0..12,
        ),
    ) {
        let resources = capacities.len();
        testing::group_algorithm(&Drf, &[capacities, vec![u64::MAX; resources]], &claims);
        let capacities = [small.to_vec(), extreme_capacities.to_vec(), vec![u64::MAX; 3]];
        testing::group_algorithm(&Drf, &capacities, &self::claims(&extreme));
    }
}
