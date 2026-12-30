use super::{Ring, RingKey, md5};
use core::num::NonZeroU16;
use proptest::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

fn weight(weight: u16) -> NonZeroU16 {
    NonZeroU16::new(weight).expect("a weight above zero")
}

fn equal<A: crate::Id + RingKey>(allocators: impl IntoIterator<Item = A>) -> Ring<A> {
    Ring::new(1, allocators.into_iter().map(|a| (a, NonZeroU16::MIN)))
}

// The test vectors. They come from a separate program (Python, `hashlib`), and
// must never change: a new value here moves the resources of every user.

const RESOURCES: [&str; 8] = [
    "orders", "users", "events", "images", "logs", "billing", "search", "carts",
];

fn owners<'a>(ring: &Ring<&'a str>) -> [&'a str; 8] {
    RESOURCES.map(|resource| *ring.owner(resource).expect("a list with allocators"))
}

/// The table of `docs/design/ring.md`, "What moves".
#[test]
fn vectors_with_strings() {
    assert_eq!(
        owners(&equal(["a1", "a2", "a3"])),
        ["a2", "a2", "a1", "a2", "a2", "a2", "a2", "a1"]
    );
    assert_eq!(
        owners(&equal(["a1", "a2", "a3", "a4"])),
        ["a2", "a4", "a1", "a2", "a2", "a2", "a2", "a4"]
    );
    assert_eq!(
        owners(&equal(["a1", "a3"])),
        ["a3", "a1", "a1", "a3", "a3", "a3", "a3", "a1"]
    );
}

#[test]
fn vectors_with_weights() {
    let ring = Ring::new(1, [("a1", weight(3)), ("a2", weight(1)), ("a3", weight(1))]);
    assert_eq!(
        owners(&ring),
        ["a2", "a2", "a1", "a1", "a1", "a1", "a1", "a1"]
    );
}

#[test]
fn vectors_with_integers() {
    let ring = equal([1_u64, 2, 3]);
    let owners: Vec<u64> = (0..16_u64)
        .map(|resource| *ring.owner(&resource).expect("a list with allocators"))
        .collect();
    assert_eq!(owners, [1, 2, 2, 3, 3, 2, 3, 3, 3, 1, 2, 2, 1, 3, 1, 3]);
}

#[test]
fn vectors_of_positions() {
    let ring = equal(["a1"]);
    assert_eq!(ring.tokens.len(), 256);
    let first = 0x00e3_b8ca_06fd_6eb6_86fa_f6e0_85f9_3047;
    let last = 0xffde_c8aa_2b33_4cfc_1b19_4ec2_758a_cfbf;
    assert_eq!(ring.tokens.first(), Some(&(first, 0)));
    assert_eq!(ring.tokens.last(), Some(&(last, 0)));
}

// The rules.

#[test]
fn an_empty_list_has_no_owner() {
    assert_eq!(equal::<&str>([]).owner("orders"), None);
}

#[test]
fn an_allocator_that_is_twice_in_the_list_counts_once() {
    let once = Ring::new(1, [("a1", weight(3)), ("a2", weight(1))]);
    let twice = [("a1", weight(3)), ("a2", weight(1)), ("a1", weight(2))];
    assert_eq!(Ring::new(1, twice), once);
    assert_eq!(Ring::new(1, twice.into_iter().rev()), once);
}

/// Every token of one is at the position of a token of the other.
#[test]
fn at_the_same_position_the_lower_identifier_wins() {
    #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
    struct SameKey(u8);
    impl RingKey for SameKey {
        fn ring_key(&self) -> impl AsRef<[u8]> {
            "the same"
        }
    }
    for list in [[1, 2], [2, 1]] {
        let ring = equal(list.map(SameKey));
        assert!(RESOURCES.iter().all(|r| ring.owner(r) == Some(&SameKey(1))));
    }
}

/// A resource exactly on a token, and past the last one.
#[test]
fn the_owner_is_at_or_after_the_position() {
    let position = md5(b"orders");
    let ring = |tokens| Ring {
        version: 1,
        allocators: vec!["a1", "a2"],
        tokens,
    };
    let owner = |tokens| ring(tokens).owner("orders").copied();
    assert_eq!(owner(vec![(position, 0), (position + 1, 1)]), Some("a1"));
    assert_eq!(
        owner(vec![(position - 1, 0), (position + 1, 1)]),
        Some("a2")
    );
    assert_eq!(
        owner(vec![(position - 2, 0), (position - 1, 1)]),
        Some("a1")
    );
}

#[test]
fn a_list_that_is_not_newer_moves_nothing() {
    let list = |version, allocators: &[&'static str]| {
        Ring::new(version, allocators.iter().map(|a| (*a, NonZeroU16::MIN)))
    };
    let ring = list(5, &["a1", "a2", "a3"]);
    for version in [0, 4, 5] {
        assert_eq!(ring.moves(&list(version, &["a1"]), &"a1", RESOURCES), None);
    }
}

/// `a1` keeps `events` and `carts`, or gives `carts` up, or gains `users`.
#[test]
fn a_missed_list_starts_again_what_stays() {
    let list = |version, allocators: &[&'static str]| {
        Ring::new(version, allocators.iter().map(|a| (*a, NonZeroU16::MIN)))
    };
    let none: [&str; 0] = [];
    let ring = list(5, &["a1", "a2", "a3"]);
    let moves = |version, allocators: &[&'static str]| {
        let moves = ring.moves(&list(version, allocators), &"a1", RESOURCES);
        let moves = moves.expect("a newer list");
        (moves.given_up, moves.gained)
    };

    // The next version: only what moves.
    let next = |allocators| moves(6, allocators);
    assert_eq!(next(&["a1", "a2", "a3"]), (none.to_vec(), none.to_vec()));
    assert_eq!(next(&["a1", "a3"]), (none.to_vec(), vec!["users"]));
    assert_eq!(
        next(&["a1", "a2", "a3", "a4"]),
        (vec!["carts"], none.to_vec())
    );

    for version in [7, 9, u64::MAX] {
        let later = |allocators| moves(version, allocators);
        let kept = vec!["events", "carts"];
        assert_eq!(later(&["a1", "a2", "a3"]), (kept.clone(), kept.clone()));
        let gained = vec!["users", "events", "carts"];
        assert_eq!(later(&["a1", "a3"]), (kept.clone(), gained));
        assert_eq!(
            later(&["a1", "a2", "a3", "a4"]),
            (kept.clone(), vec!["events"])
        );
        assert_eq!(later(&["a2", "a3"]), (kept, none.to_vec()));
    }
}

#[test]
fn debug_does_not_print_the_tokens() {
    assert_eq!(
        format!("{:?}", equal(["a1", "a2"])),
        r#"Ring { version: 1, allocators: ["a1", "a2"], .. }"#
    );
}

/// The parts of the hash space, against the bound of `docs/design/ring.md`,
/// "How even it is": 0.7 to 1.3 times the mean, up to 100 allocators.
#[test]
fn allocators_of_the_same_weight_own_about_the_same() {
    for count in [2, 3, 10, 30, 100] {
        for names in [
            |i: u32| format!("allocator-{i}"),
            |i: u32| format!("10.0.0.{i}:7000"),
            |i: u32| format!("gac-{i:03}.example"),
        ] {
            assert_even(&equal((0..count).map(names)));
        }
        assert_even(&equal((0..count).map(u64::from)));
    }
}

fn assert_even<A: crate::Id + RingKey>(ring: &Ring<A>) {
    let mut parts = vec![0_u128; ring.allocators.len()];
    let (mut before, _) = *ring.tokens.last().expect("a list with allocators");
    for (position, index) in &ring.tokens {
        // The first token also has what is past the last one.
        parts[*index] += position.wrapping_sub(before);
        before = *position;
    }
    let mean = u128::MAX / ring.allocators.len() as u128;
    for (allocator, part) in ring.allocators.iter().zip(parts) {
        let percent = part / (mean / 100);
        assert!(
            (70..130).contains(&percent),
            "{allocator:?} of {} has {percent} % of the mean",
            ring.allocators.len()
        );
    }
}

/// Allocators with their weights.
fn lists() -> impl Strategy<Value = BTreeMap<u16, u16>> {
    prop::collection::btree_map(any::<u16>(), 1..4_u16, 1..6)
}

fn ring_of(version: u64, list: &BTreeMap<u16, u16>) -> Ring<u16> {
    Ring::new(version, list.iter().map(|(a, w)| (*a, weight(*w))))
}

fn resources() -> impl Strategy<Value = BTreeSet<String>> {
    prop::collection::btree_set("[a-z]{0,8}", 1..100)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// The definition, read token by token.
    #[test]
    fn the_owner_is_that_of_the_definition(list in lists(), resources in resources()) {
        let ring = ring_of(1, &list);
        let mut tokens = Vec::new();
        for (allocator, weight) in &list {
            for i in 0..u32::from(*weight) * 256 {
                let bytes = [&allocator.to_be_bytes()[..], &i.to_be_bytes()[..]].concat();
                tokens.push((md5(&bytes), *allocator));
            }
        }
        for resource in &resources {
            let position = md5(resource.as_bytes());
            let after = tokens.iter().filter(|(token, _)| *token >= position).min();
            let owner = after.or_else(|| tokens.iter().min()).map(|(_, allocator)| allocator);
            prop_assert_eq!(ring.owner(resource), owner);
        }
    }

    #[test]
    fn the_order_of_the_list_does_not_matter(
        (list, shuffled) in lists().prop_flat_map(|list| {
            let entries: Vec<_> = list.clone().into_iter().collect();
            (Just(list), Just(entries).prop_shuffle())
        }),
    ) {
        let shuffled = Ring::new(1, shuffled.into_iter().map(|(a, w)| (a, weight(w))));
        prop_assert!(shuffled == ring_of(1, &list));
    }

    /// Read from right to left, an allocator leaves.
    #[test]
    fn only_the_allocator_that_joins_gains(
        list in lists(), joins: u16, its_weight in 1..4_u16, resources in resources(),
    ) {
        prop_assume!(!list.contains_key(&joins));
        let without = ring_of(1, &list);
        let mut list = list;
        list.insert(joins, its_weight);
        let with = ring_of(1, &list);
        for resource in &resources {
            if with.owner(resource) != Some(&joins) {
                prop_assert_eq!(with.owner(resource), without.owner(resource));
            }
        }
    }

    #[test]
    fn only_the_allocator_with_more_weight_gains(list in lists(), resources in resources()) {
        let light = ring_of(1, &list);
        let mut list = list;
        let mut first = list.first_entry().expect("a list with allocators");
        let heavier = *first.key();
        *first.get_mut() += 1;
        let heavy = ring_of(1, &list);
        for resource in &resources {
            if heavy.owner(resource) != Some(&heavier) {
                prop_assert_eq!(heavy.owner(resource), light.owner(resource));
            }
        }
    }

    /// Between any two lists: what each allocator had, less what it gives up,
    /// plus what it gains, is what it has. After a missed list it keeps nothing.
    #[test]
    fn moves_lead_from_one_list_to_the_next(
        before in lists(), after in lists(), missed in 0..3_u64, resources in resources(),
    ) {
        let (ring, next) = (ring_of(1, &before), ring_of(2 + missed, &after));
        let owned = |ring: &Ring<u16>, me: u16| -> BTreeSet<&String> {
            resources.iter().filter(|r| ring.owner(r) == Some(&me)).collect()
        };
        for me in before.keys().chain(after.keys()) {
            let moves = ring.moves(&next, me, &resources).expect("a newer list");
            let mut mine = owned(&ring, *me);
            for resource in moves.given_up {
                prop_assert!(mine.remove(resource), "{me} gives up what it had");
            }
            prop_assert!(missed == 0 || mine.is_empty(), "{me} keeps {mine:?}");
            for resource in moves.gained {
                prop_assert!(mine.insert(resource), "{me} gains what it had not");
            }
            prop_assert_eq!(mine, owned(&next, *me));
        }
    }
}
