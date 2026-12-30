use super::*;
use crate::{Nanos, NanosDuration};
use core::num::NonZeroU64;
use proptest::prelude::*;

type Load = Machine<&'static str, u64, Nanos>;

/// The thresholds of `docs/design/machine-limit.md`, "Worked examples".
fn config() -> MachineConfig {
    MachineConfig::new(Percent(80), Percent(95)).unwrap()
}

fn machine() -> Load {
    Machine::new(Nanos(0), config(), EqualWeights)
}

/// Each tenant asks for its rate of cost per second, in 100 calls per second,
/// after `from` and up to `to`. Returns what each one was admitted.
fn run<T: Id, W: Weights<T>>(
    machine: &mut Machine<T, u64, Nanos, W>,
    from: u64,
    to: u64,
    rates: &[(T, u64)],
) -> Vec<u64> {
    let mut admitted = vec![0; rates.len()];
    for step in from * 100 + 1..=to * 100 {
        for ((tenant, rate), admitted) in rates.iter().zip(&mut admitted) {
            if machine.try_acquire(Nanos::from_millis(step * 10), tenant, rate / 100) {
                *admitted += rate / 100;
            }
        }
    }
    admitted
}

fn cap<T: Id, W: Weights<T>>(machine: &Machine<T, u64, Nanos, W>, tenant: &T) -> Option<u64> {
    let limitation = machine.limitation.as_ref()?;
    Some(limitation.split.cap(tenant, &machine.weights))
}

fn budget<T: Id, W>(machine: &Machine<T, u64, Nanos, W>) -> Option<u64> {
    machine.limitation.as_ref().map(|it| it.split.budget())
}

/// `docs/design/machine-limit.md`, "Worked examples", the first one.
#[test]
fn a_quiet_tenant_is_not_refused_for_a_noisy_one() {
    let mut machine = machine();
    let rates = [("noisy", 1400), ("quiet", 100)];
    assert_eq!(run(&mut machine, 0, 5, &rates), [7000, 500]);
    assert!(!machine.should_rebalance());

    machine.set_usage(Nanos::from_secs(5), Percent(100));
    assert_eq!(cap(&machine, &"noisy"), Some(650));
    assert_eq!(cap(&machine, &"quiet"), Some(375));
    assert!(machine.should_rebalance());
    let admitted = run(&mut machine, 5, 10, &rates);
    assert_eq!(admitted[1], 500);
    assert!((3230..=3250).contains(&admitted[0]), "{admitted:?}");

    machine.set_usage(Nanos::from_secs(10), Percent(100));
    assert_eq!(cap(&machine, &"noisy"), Some(275));
    assert_eq!(cap(&machine, &"quiet"), Some(187));
    let report = machine.report(Nanos::from_secs(12));
    assert_eq!(
        report.usage,
        Some((Percent(100), NanosDuration::from_secs(2)))
    );
    assert_eq!(report.period, Some(NanosDuration::from_secs(5)));
    assert!(report.limiting && report.rebalance);
    let noisy = TenantLoad {
        tenant: "noisy",
        admitted: admitted[0].into(),
        refused: (7000 - admitted[0]).into(),
    };
    let quiet = TenantLoad {
        tenant: "quiet",
        admitted: 500,
        refused: 0,
    };
    assert_eq!(report.tenants, [noisy, quiet]);
    assert_eq!(run(&mut machine, 10, 15, &rates)[1], 500);

    // The limitation ends, and the signal goes on: the machine was limiting.
    machine.set_usage(Nanos::from_secs(15), Percent(38));
    assert_eq!(cap(&machine, &"noisy"), None);
    assert!(machine.should_rebalance());
    assert_eq!(run(&mut machine, 15, 20, &rates), [7000, 500]);
    machine.set_usage(Nanos::from_secs(20), Percent(38));
    assert!(!machine.should_rebalance());
}

/// What the design does not promise.
#[test]
fn a_quiet_tenant_is_refused_once_the_budget_is_very_small() {
    let mut machine = machine();
    let rates = [("noisy", 1400), ("quiet", 100)];
    run(&mut machine, 0, 5, &rates);
    // The budget is 750, 375, 187, then 93. The third cap of the quiet tenant is
    // 93, and what its bucket still holds makes up for the rest.
    for report in 1..=4 {
        machine.set_usage(Nanos::from_secs(5 * report), Percent(100));
        let admitted = run(&mut machine, 5 * report, 5 * report + 5, &rates);
        assert_eq!(admitted[1] == 500, report < 4, "after report {report}");
    }
}

/// `docs/design/machine-limit.md`, "Worked examples", the second one.
#[test]
fn equal_tenants_are_all_refused_half() {
    let mut machine = machine();
    let rates = ["a", "b", "c", "d"].map(|tenant| (tenant, 300));
    run(&mut machine, 0, 5, &rates);
    machine.set_usage(Nanos::from_secs(5), Percent(97));
    for admitted in run(&mut machine, 5, 10, &rates) {
        assert!((747..=750).contains(&admitted), "{admitted}");
    }
}

#[test]
fn a_weight_is_a_right_to_more() {
    #[derive(Clone, Debug)]
    struct GoldThrice;
    impl Weights<&'static str> for GoldThrice {
        fn weight(&self, tenant: &&'static str) -> NonZeroU64 {
            NonZeroU64::new(if *tenant == "gold" { 3 } else { 1 }).unwrap()
        }
    }
    let mut machine = Machine::new(Nanos(0), config(), GoldThrice);
    let rates = [("gold", 800), ("plain", 800)];
    run(&mut machine, 0, 5, &rates);
    machine.set_usage(Nanos::from_secs(5), Percent(95));
    assert_eq!(cap(&machine, &"gold"), Some(600));
    assert_eq!(cap(&machine, &"plain"), Some(200));
}

/// `docs/design/machine-limit.md`, "Old and missing reports".
#[test]
fn without_reports_the_machine_keeps_its_state() {
    let mut machine = machine();
    let rates = [("noisy", 1400), ("quiet", 100)];
    assert_eq!(run(&mut machine, 0, 100, &rates), [140_000, 10_000]);
    let report = machine.report(Nanos::from_secs(100));
    assert_eq!((report.usage, report.period), (None, None));
    assert_eq!(report.tenants, []);

    machine.set_usage(Nanos::from_secs(100), Percent(100));
    let admitted = run(&mut machine, 100, 1_000, &rates);
    assert_eq!(admitted[1], 90_000);
    assert!(admitted[0] <= 650 * 900);
    let report = machine.report(Nanos::from_secs(1_000));
    assert_eq!(
        report.usage,
        Some((Percent(100), NanosDuration::from_secs(900)))
    );
    // The program can end it.
    machine.set_usage(Nanos::from_secs(1_000), Percent(0));
    assert_eq!(cap(&machine, &"noisy"), None);
}

#[test]
fn any_usage_above_the_limit_halves() {
    for usage in [95, 100, 101, u32::MAX] {
        let mut machine = machine();
        run(&mut machine, 0, 5, &[("a", 1000)]);
        for (second, expected) in [(5, 500), (6, 250), (7, 125)] {
            machine.set_usage(Nanos::from_secs(second), Percent(usage));
            assert_eq!(budget(&machine), Some(expected));
        }
    }
}

/// Other work alone fills the machine.
#[test]
fn a_full_machine_that_admitted_nothing_refuses_everything() {
    let mut machine = machine();
    machine.set_usage(Nanos::from_secs(1), Percent(99));
    assert_eq!(machine.next_available(Nanos::from_secs(9), &"a", 1), None);
    assert!(!machine.try_acquire(Nanos::from_secs(9), &"a", 1));
    machine.set_usage(Nanos::from_secs(10), Percent(90));
    assert!(!machine.try_acquire(Nanos::from_secs(19), &"a", 1));
    machine.set_usage(Nanos::from_secs(20), Percent(89));
    assert!(machine.try_acquire(Nanos::from_secs(20), &"a", 1));
}

/// A tenant that asks for the first time, or again after a long silence, finds
/// a bucket that has filled since the limitation started.
#[test]
fn a_tenant_that_comes_later_has_a_cap_and_a_bucket() {
    let mut machine = machine();
    run(&mut machine, 0, 5, &[("noisy", 1000)]);
    let start = Nanos::from_secs(5);
    machine.set_usage(start, Percent(95));
    assert_eq!(cap(&machine, &"new"), Some(250));
    assert_eq!(
        machine.next_available(start, &"new", 100),
        Some(Nanos::from_millis(5_400))
    );
    assert!(!machine.try_acquire(start, &"new", 100));
    let later = Nanos::from_secs(8);
    assert_eq!(machine.next_available(later, &"other", 250), Some(later));
    assert_eq!(machine.next_available(later, &"other", 251), None);
    assert!(machine.try_acquire(later, &"other", 250));
    assert!(!machine.try_acquire(later, &"other", 1));

    // Two periods without it do not fill the bucket again.
    machine.set_usage(Nanos(later.0 + 1), Percent(90));
    machine.set_usage(Nanos(later.0 + 2), Percent(90));
    assert!(!machine.try_acquire(Nanos(later.0 + 2), &"other", 1));
}

#[test]
fn a_time_that_goes_back_changes_nothing() {
    let mut machine = machine();
    // Not after `new`.
    machine.set_usage(Nanos(0), Percent(100));
    assert_eq!(machine.report(Nanos(0)).usage, None);

    run(&mut machine, 0, 10, &[("a", 1000)]);
    machine.set_usage(Nanos::from_secs(10), Percent(100));
    let before = format!("{machine:?}");
    for now in [Nanos(0), Nanos::from_secs(9), Nanos::from_secs(10)] {
        machine.set_usage(now, Percent(100));
        machine.set_usage(now, Percent(0));
        assert_eq!(format!("{machine:?}"), before);
    }

    // After the last report but before an acquire: the time of the acquire
    // counts.
    assert!(machine.try_acquire(Nanos::from_secs(20), &"a", 500));
    assert!(!machine.try_acquire(Nanos::from_secs(12), &"a", 500));
    assert_eq!(
        machine.next_available(Nanos::from_secs(12), &"a", 500),
        Some(Nanos::from_secs(21))
    );
    assert_eq!(
        machine.next_available(Nanos::from_secs(12), &"a", 0),
        Some(Nanos::from_secs(12))
    );
    machine.set_usage(Nanos::from_secs(15), Percent(100));
    let report = machine.report(Nanos::from_secs(15));
    assert_eq!(report.period, Some(NanosDuration::from_secs(10)));
    assert_eq!(
        report.usage,
        Some((Percent(100), NanosDuration::from_secs(0)))
    );
}

#[test]
fn the_heaviest_tenant_is_first_and_a_silent_one_leaves() {
    let mut machine = machine();
    for (tenant, cost) in [("d", 5), ("b", 7), ("c", 5), ("a", 1)] {
        machine.try_acquire(Nanos(1), &tenant, cost);
    }
    let names = |machine: &Load| -> Vec<&str> {
        let tenants = machine.report(Nanos(9)).tenants;
        tenants.into_iter().map(|load| load.tenant).collect()
    };
    machine.set_usage(Nanos(2), Percent(10));
    machine.try_acquire(Nanos(3), &"a", 1);
    assert_eq!(names(&machine), ["b", "c", "d", "a"]);
    machine.set_usage(Nanos(4), Percent(10));
    assert_eq!(names(&machine), ["a"]);
}

#[test]
fn extreme_values_do_not_overflow() {
    let mut machine = Machine::<u8, u64, core::time::Duration>::new(
        core::time::Duration::ZERO,
        config(),
        EqualWeights,
    );
    let nanos = core::time::Duration::from_nanos;
    for tenant in 0..3 {
        for _ in 0..3 {
            assert!(machine.try_acquire(nanos(1), &tenant, u64::MAX));
        }
    }
    machine.set_usage(nanos(1), Percent(u32::MAX));
    for tenant in 0..3 {
        machine.try_acquire(core::time::Duration::MAX, &tenant, u64::MAX);
    }
    machine.set_usage(core::time::Duration::MAX, Percent(u32::MAX));
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Acquire(u8, u64),
    Usage(u32),
    Wait(u64),
}

fn any_step() -> impl Strategy<Value = Step> {
    prop_oneof![
        8 => (0..4_u8, prop_oneof![0..5_u64, 0..500_u64])
            .prop_map(|(tenant, cost)| Step::Acquire(tenant, cost)),
        1 => prop_oneof![0..200_u32, 85..100_u32].prop_map(Step::Usage),
        3 => prop_oneof![0..1_000_u64, 0..500_000_000_u64].prop_map(Step::Wait),
    ]
}

fn any_steps() -> impl Strategy<Value = Vec<Step>> {
    prop::collection::vec(any_step(), 1..200)
}

type Small = Machine<u8, u64, Nanos>;

fn small() -> Small {
    Machine::new(Nanos(0), config(), EqualWeights)
}

/// Makes the calls, and returns the time after the last one.
fn play(machine: &mut Small, steps: &[Step]) -> Nanos {
    let mut now = Nanos(0);
    for step in steps {
        match *step {
            Step::Acquire(tenant, cost) => {
                machine.try_acquire(now, &tenant, cost);
            }
            Step::Usage(usage) => machine.set_usage(now, Percent(usage)),
            Step::Wait(nanos) => now.0 += nanos,
        }
    }
    now
}

/// When each tenant would get each of a few amounts.
fn answers(machine: &Small, now: Nanos) -> Vec<Option<Nanos>> {
    let costs = [0, 1, 10, 200];
    (0..5_u8)
        .flat_map(|tenant| costs.map(|cost| machine.next_available(now, &tenant, cost)))
        .collect()
}

proptest! {
    /// `docs/design/invariants.md`, I10, for the machine alone, and I11.2.
    #[test]
    fn a_refused_call_takes_nothing(steps in any_steps(), tenant in 0..5_u8, cost in 0..500_u64) {
        let mut machine = small();
        let now = play(&mut machine, &steps);
        let next = machine.next_available(now, &tenant, cost);
        let before = answers(&machine, now);
        let admitted = machine.try_acquire(now, &tenant, cost);
        prop_assert_eq!(admitted, next == Some(now));
        if admitted {
            return Ok(());
        }
        prop_assert!(machine.report(now).limiting);
        prop_assert_eq!(answers(&machine, now), before);
        if let Some(at) = next {
            prop_assert!(!machine.clone().try_acquire(Nanos(at.0 - 1), &tenant, cost));
            prop_assert!(machine.try_acquire(at, &tenant, cost));
        }
    }

    /// `docs/design/invariants.md`, I11.3.
    #[test]
    fn a_tenant_gets_one_second_and_the_rate_of_its_cap(steps in any_steps()) {
        let mut machine = small();
        let mut now = Nanos(0);
        let mut calls = Vec::new();
        for step in steps {
            match step {
                Step::Acquire(tenant, cost) => {
                    let cap = cap(&machine, &tenant);
                    if machine.try_acquire(now, &tenant, cost) {
                        calls.push((tenant, now, cost));
                    }
                    let Some(cap) = cap else { continue };
                    // Over every interval that ends here.
                    let mut sum = 0;
                    for &(_, at, cost) in calls.iter().rev().filter(|call| call.0 == tenant) {
                        sum += u128::from(cost) * 1_000_000_000;
                        let time = u128::from(now.0 - at.0) + 1_000_000_000;
                        prop_assert!(sum <= u128::from(cap) * time);
                    }
                }
                Step::Usage(usage) => {
                    machine.set_usage(now, Percent(usage));
                    if machine.period_start == now {
                        calls.clear();
                    }
                }
                Step::Wait(nanos) => now.0 += nanos,
            }
        }
    }

    /// `docs/design/invariants.md`, I11.4.
    #[test]
    fn a_higher_usage_never_admits_sooner(
        steps in any_steps(), one in 0..200_u32, other in 0..200_u32,
    ) {
        let mut low = small();
        let now = Nanos(play(&mut low, &steps).0 + 1);
        let mut high = low.clone();
        low.set_usage(now, Percent(one.min(other)));
        high.set_usage(now, Percent(one.max(other)));
        prop_assert!(low.should_rebalance() <= high.should_rebalance());
        for wait in [0, 100_000_000, 5_000_000_000] {
            let now = Nanos(now.0 + wait);
            for (low, high) in answers(&low, now).into_iter().zip(answers(&high, now)) {
                let Some(high) = high else { continue };
                prop_assert!(low.is_some_and(|low| low <= high), "{low:?} after {high:?}");
            }
        }
    }

    /// The same calls give the same state.
    #[test]
    fn is_deterministic(steps in any_steps()) {
        let (mut one, mut other) = (small(), small());
        play(&mut one, &steps);
        play(&mut other, &steps);
        prop_assert_eq!(format!("{one:?}"), format!("{other:?}"));
    }

    /// A usage that moves by the margin at most switches each state once.
    #[test]
    fn the_thresholds_do_not_flap(
        base in 70..100_u32, moves in prop::collection::vec(0..=5_u32, 1..50),
    ) {
        let mut machine = small();
        let mut switches = [0, 0];
        for (second, by) in moves.into_iter().enumerate() {
            let before = (machine.limitation.is_some(), machine.should_rebalance());
            machine.set_usage(Nanos::from_secs(second as u64 + 1), Percent(base + by));
            switches[0] += u32::from(before.0 != machine.limitation.is_some());
            switches[1] += u32::from(before.1 != machine.should_rebalance());
        }
        prop_assert!(switches.iter().all(|&count| count <= 1), "{switches:?}");
    }

    /// `docs/design/invariants.md`, I11.5: a steady demand on a machine that
    /// is full as long as it admits more than it can do.
    #[test]
    fn a_steady_demand_comes_under_what_the_machine_can_do(
        hundreds in prop::collection::vec(1..50_u64, 1..6), can_do in 20..2_000_u64,
    ) {
        let rates: Vec<(u8, u64)> = (0..).zip(hundreds.iter().map(|rate| rate * 100)).collect();
        let demand: u64 = rates.iter().map(|&(_, rate)| rate).sum();
        // The smallest number of halvings that is enough.
        let halvings = (0..64).find(|&n| demand <= can_do << n).unwrap();
        let mut machine = small();
        run(&mut machine, 0, 5, &rates);
        for report in 1..=halvings {
            machine.set_usage(Nanos::from_secs(5 * report), Percent(100));
            let admitted: u64 = run(&mut machine, 5 * report, 5 * report + 5, &rates)
                .into_iter()
                .sum();
            let budget = budget(&machine).unwrap();
            prop_assert!(budget <= demand >> report);
            // The buckets can hold one more second of the budget.
            prop_assert!(admitted <= budget * 6, "{admitted} of {budget} per second");
        }
        prop_assert!(budget(&machine).unwrap_or(demand) <= can_do);
    }
}
