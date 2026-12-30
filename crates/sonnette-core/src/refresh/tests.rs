use super::*;
use crate::testing::refresh_policy;
use crate::{Nanos, NanosDuration};
use proptest::prelude::*;

const fn at(secs: u64) -> Nanos {
    Nanos::from_secs(secs)
}

const fn secs(secs: u64) -> NanosDuration {
    NanosDuration::from_secs(secs)
}

fn policy() -> DoormanRefresh<NanosDuration> {
    DoormanRefresh::default()
}

/// Asked at 100 s, answered at 101 s with a refresh interval of 16 s, and it
/// is 102 s.
fn answered() -> RefreshState<Nanos> {
    RefreshState {
        now: at(102),
        last_request: Some(at(100)),
        last_response: Some(at(101)),
        refresh_interval: Some(secs(16)),
        failures: 0,
        last_failure: None,
        resource_added: false,
        demand_change: DemandChange::NONE,
    }
}

/// Then asked at 117 s, and that failed for the `failures`-th time at 120 s.
fn failed(failures: u32) -> RefreshState<Nanos> {
    RefreshState {
        now: at(121),
        last_request: Some(at(117)),
        failures,
        last_failure: Some(at(120)),
        ..answered()
    }
}

/// The table of `docs/design/lease-protocol.md`, "When the client asks".
#[test]
fn each_event_gives_the_time_of_the_table() {
    let doubled = DemandChange::between(10_u64, 20);
    let never = RefreshState {
        last_request: None,
        last_response: None,
        refresh_interval: None,
        ..answered()
    };
    let table = [
        ("never requested", never, at(102)),
        ("a response", answered(), at(117)),
        (
            "a granted interval below the minimum",
            RefreshState {
                refresh_interval: Some(secs(1)),
                ..answered()
            },
            at(106),
        ),
        (
            "a response without a grant",
            RefreshState {
                refresh_interval: None,
                ..answered()
            },
            at(106),
        ),
        (
            "a resource added within the minimum interval",
            RefreshState {
                resource_added: true,
                ..answered()
            },
            at(102),
        ),
        ("a first failure", failed(1), at(121)),
        ("a second failure", failed(2), Nanos::from_millis(121_300)),
        ("many failures", failed(1000), at(180)),
        (
            "a resource added after a failure",
            RefreshState {
                resource_added: true,
                ..failed(1000)
            },
            at(121),
        ),
        (
            "a large change of demand",
            RefreshState {
                demand_change: doubled,
                ..answered()
            },
            at(105),
        ),
        (
            "a large change of demand after a failure",
            RefreshState {
                demand_change: doubled,
                ..failed(1000)
            },
            at(180),
        ),
    ];
    for (event, state, expected) in table {
        assert_eq!(policy().next_request(&state), expected, "{event}");
    }
}

#[test]
fn only_a_change_of_the_factor_brings_the_request_forward() {
    let table = [
        (100_u64, 100, false),
        (0, 0, false),
        (100, 199, false),
        (100, 200, true),
        (100, 51, false),
        (100, 50, true),
        (0, 1, true),
        (1, 0, true),
        (u64::MAX, u64::MAX / 2 + 1, false),
        (u64::MAX, u64::MAX / 2, true),
    ];
    for (before, now, early) in table {
        let state = RefreshState {
            demand_change: DemandChange::between(before, now),
            ..answered()
        };
        let expected = if early { at(105) } else { at(117) };
        assert_eq!(policy().next_request(&state), expected, "{before} to {now}");
    }
}

/// The times of the requests of a client that polls every 100 ms for 20 s.
/// Each request is answered at once with an interval of 16 s.
fn requests(changes: &[(Nanos, u64)]) -> Vec<Nanos> {
    let (mut wants, mut asked) = (10_u64, 10_u64);
    let mut sent: Vec<Nanos> = Vec::new();
    for now in (0..200).map(|tenth| Nanos::from_millis(tenth * 100)) {
        for change in changes.iter().filter(|change| change.0 == now) {
            wants = change.1;
        }
        let last = sent.last().copied();
        let state = RefreshState {
            now,
            last_request: last,
            last_response: last,
            refresh_interval: last.map(|_| secs(16)),
            failures: 0,
            last_failure: None,
            resource_added: false,
            demand_change: DemandChange::between(asked, wants),
        };
        if policy().next_request(&state) <= now {
            sent.push(now);
            asked = wants;
        }
    }
    sent
}

#[test]
fn two_changes_within_the_minimum_interval_give_one_early_request() {
    assert_eq!(requests(&[]), [at(0), at(16)]);
    assert_eq!(requests(&[(at(1), 20), (at(2), 40)]), [at(0), at(5)]);
    // The second change comes right after the early request.
    assert_eq!(
        requests(&[(at(7), 20), (at(8), 40)]),
        [at(0), at(7), at(12)]
    );
    // Back to the first value before the minimum interval has passed.
    assert_eq!(requests(&[(at(1), 20), (at(2), 10)]), [at(0), at(16)]);
}

/// `min(1 s × 13ⁿ / 10ⁿ, 60 s)`, exact and rounded down.
#[test]
fn the_backoff_is_the_exact_power() {
    for n in 0..=20 {
        let exact = 1_000_000_000 * 13_u128.pow(n) / 10_u128.pow(n);
        let expected = exact.min(60_000_000_000);
        let got = u128::from(policy().backoff(n).0);
        assert!(got.abs_diff(expected) <= 1, "{n}: {got} for {expected}");
        assert_eq!(got == 60_000_000_000, n >= 16, "{n}");
    }
    assert_eq!(policy().backoff(u32::MAX), secs(60));
}

#[test]
fn a_backoff_with_odd_parameters_ends() {
    let huge = NanosDuration(u64::MAX);
    let n = u32::MAX;
    assert_eq!(
        policy().with_backoff(secs(2), 100, secs(9)).backoff(n),
        secs(2)
    );
    assert_eq!(
        policy().with_backoff(secs(2), 0, secs(9)).backoff(n),
        secs(2)
    );
    assert_eq!(
        policy().with_backoff(secs(0), 130, secs(9)).backoff(n),
        secs(0)
    );
    assert_eq!(
        policy().with_backoff(secs(9), 130, secs(2)).backoff(0),
        secs(2)
    );
    assert_eq!(policy().with_backoff(secs(1), 101, huge).backoff(n), huge);
    assert_eq!(
        policy().with_backoff(secs(1), u32::MAX, huge).backoff(n),
        huge
    );
    let max = core::time::Duration::MAX;
    let longest = DoormanRefresh::default().with_backoff(max, u32::MAX, max);
    assert_eq!(longest.backoff(n), max);
}

#[test]
fn the_parameters_replace_the_defaults() {
    let policy = policy()
        .with_minimum_interval(secs(1))
        .with_backoff(secs(2), 200, secs(5))
        .with_demand_change(100);
    let changed = |before: u64, now| RefreshState {
        demand_change: DemandChange::between(before, now),
        ..answered()
    };
    assert_eq!(policy.next_request(&changed(100, 100)), at(117));
    assert_eq!(policy.next_request(&changed(100, 101)), at(101));
    assert_eq!(policy.next_request(&failed(2)), at(124));
    assert_eq!(policy.next_request(&failed(3)), at(125));
}

#[test]
fn the_default_policy_conforms() {
    let times = [0, 1, 5, 6, 100, 1_000_000].map(at);
    let intervals = [0, 1, 5, 16, 1_000_000].map(secs);
    let policy = policy();
    refresh_policy(&policy, |n| policy.backoff(n), &times, &intervals);
    refresh_policy(
        &policy,
        |n| policy.backoff(n),
        &[at(0), Nanos(u64::MAX - 1), Nanos(u64::MAX)],
        &intervals,
    );

    let times = [0, 1, 7].map(core::time::Duration::from_secs);
    let policy = DoormanRefresh::default();
    refresh_policy(&policy, |n| policy.backoff(n), &times, &times);
}

proptest! {
    #[test]
    fn changes_are_ordered_by_their_ratio(
        a in 0..50_u64, b in 0..50_u64, c in 0..50_u64, d in 0..50_u64,
    ) {
        // Zero to something is above every ratio of numbers below 50.
        let ratio = |x: u64, y: u64| match (x.max(y), x.min(y)) {
            (0, 0) => (1, 1),
            (_, 0) => (1000, 1),
            other => other,
        };
        let ((p, q), (r, s)) = (ratio(a, b), ratio(c, d));
        let (left, right) = (DemandChange::between(a, b), DemandChange::between(c, d));
        prop_assert_eq!(left.cmp(&right), (p * s).cmp(&(r * q)));
        prop_assert_eq!(left == right, p * s == r * q);
        prop_assert_eq!(left, DemandChange::between(b, a));
        prop_assert!(left >= DemandChange::NONE);
    }
}
