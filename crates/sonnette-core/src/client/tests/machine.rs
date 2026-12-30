//! Why work is refused, and the quotas together with a machine.

use super::*;
use crate::{EqualWeights, MachineConfig, Percent};
use proptest::prelude::*;

type Load = Machine<char, u64, Nanos>;

fn machine(now: Nanos) -> Load {
    let config = MachineConfig::new(Percent(80), Percent(95)).unwrap();
    Machine::new(now, config, EqualWeights)
}

/// A machine that `t` asked for 40 per second, full since 110 s. So its budget
/// is 20, and the cap of `t` with it.
fn full_machine() -> Load {
    let mut machine = machine(at(100));
    assert!(machine.try_acquire(at(105), &'t', 400));
    machine.set_usage(at(110), Percent(100));
    machine
}

/// Two full buckets, of 50 and 10, and none for `x`.
#[test]
fn each_refusal_has_its_reason() {
    let now = at(110);
    let mut client = with_two_resources();
    let mut refusal = |tenant, needs: &[_]| client.try_acquire_all(now, &tenant, needs).err();
    assert_eq!(refusal('u', &[('r', 1)]), Some(Refusal::NotInUse));
    assert_eq!(refusal('t', &[('x', 0)]), Some(Refusal::NotInUse));
    assert_eq!(refusal('t', &[('s', 11)]), Some(Refusal::TooLarge));
    let sum = [('s', u64::MAX), ('s', 1)];
    assert_eq!(refusal('t', &sum), Some(Refusal::TooLarge));
    assert_eq!(refusal('t', &[('s', 6)]), None);
    assert_eq!(refusal('t', &[('s', 6)]), Some(Refusal::TenantOverQuota));

    // The first reason counts, wherever it is in the list.
    let mixed = [('s', 6), ('r', 51), ('x', 1)];
    assert_eq!(refusal('t', &mixed), Some(Refusal::NotInUse));
    assert_eq!(refusal('t', &mixed[..2]), Some(Refusal::TooLarge));
    assert_eq!(refusal('t', &mixed[..1]), Some(Refusal::TenantOverQuota));

    // The same for one resource.
    let mut refusal = |resource, n| client.try_acquire(now, &'t', &resource, n).err();
    assert_eq!(refusal('x', 0), Some(Refusal::NotInUse));
    assert_eq!(refusal('s', 11), Some(Refusal::TooLarge));
    assert_eq!(refusal('s', 6), Some(Refusal::TenantOverQuota));
    assert_eq!(refusal('s', 4), None);
}

#[test]
fn a_quota_of_zero_is_over_quota_and_not_too_large() {
    let mut client = with_two_resources();
    // The leases have ended, and the pessimistic fallback admits nothing.
    let now = at(200);
    let over = Err(Refusal::TenantOverQuota);
    assert_eq!(client.try_acquire(now, &'t', &'r', 1_000), over);
    assert_eq!(client.try_acquire_all(now, &'t', &[('r', 1_000)]), over);
    assert_eq!(client.try_acquire(now, &'t', &'r', 0), Ok(()));
}

#[test]
fn a_full_machine_refuses_what_the_quotas_admit() {
    let mut client = with_two_resources();
    let mut machine = full_machine();
    let needs = [('r', 1), ('s', 1)];
    let mut acquire = |now, cost| {
        let next = client.next_available_on(now, &machine, cost, &'t', &needs);
        let answer = client.try_acquire_on(now, &mut machine, cost, &'t', &needs);
        (answer, next)
    };
    // Its bucket is empty at first, and holds 20 a second later.
    let busy = Err(Refusal::MachineBusy);
    assert_eq!(acquire(at(110), 20), (busy, Some(at(111))));
    // More than the cap is busy too: the limitation ends.
    assert_eq!(acquire(at(111), 21), (busy, None));
    assert_eq!(acquire(at(111), 20), (Ok(()), Some(at(111))));
    assert_eq!(acquire(at(111), 20), (busy, Some(at(112))));

    machine.set_usage(at(112), Percent(10));
    let load = &machine.report(at(112)).tenants[0];
    assert_eq!((load.admitted, load.refused), (20, 61));
}

#[test]
fn the_quota_answers_before_the_machine() {
    let mut client = with_two_resources();
    let mut machine = full_machine();
    let mut refusal =
        |needs: &[_]| client.try_acquire_on(at(110), &mut machine, 1_000, &'t', needs);
    assert_eq!(refusal(&[('x', 1)]), Err(Refusal::NotInUse));
    assert_eq!(refusal(&[('r', 51)]), Err(Refusal::TooLarge));
    assert_eq!(refusal(&[('r', 50)]), Err(Refusal::MachineBusy));
    assert!(client.try_acquire(at(110), &'t', &'r', 50).is_ok());
    let mut refusal =
        |needs: &[_]| client.try_acquire_on(at(110), &mut machine, 1_000, &'t', needs);
    assert_eq!(refusal(&[('r', 1)]), Err(Refusal::TenantOverQuota));

    // Only the one that reached the machine is counted.
    machine.set_usage(at(111), Percent(10));
    assert_eq!(machine.report(at(111)).tenants[0].refused, 1_000);
}

/// The later one of the two, whichever it is.
#[test]
fn work_is_available_when_both_sides_have_room() {
    let mut client = with_two_resources();
    let machine = full_machine();
    assert!(client.try_acquire(at(110), &'t', &'r', 50).is_ok());
    let mut next = |n, cost| client.next_available_on(at(110), &machine, cost, &'t', &[('r', n)]);
    assert_eq!(next(50, 10), Some(at(111)));
    assert_eq!(next(25, 20), Some(at(111)));
    assert_eq!(next(25, 5), Some(Nanos::from_millis(110_500)));
    assert_eq!(next(0, 0), Some(at(110)));
    assert_eq!(next(51, 0), None);
    assert_eq!(next(0, 21), None);
}

#[derive(Clone, Debug)]
enum Step {
    Wait(u64),
    Usage(u32),
    /// The next response grants these capacities to `t` and `u`.
    Refresh([u64; 4]),
    Acquire(char, Vec<(char, u64)>, u64),
}

fn any_step() -> impl Strategy<Value = Step> {
    let amount = || prop_oneof![10 => 0..5_u64, 10 => 0..100_u64, 1 => Just(u64::MAX)];
    let resource = prop_oneof![10 => Just('r'), 10 => Just('s'), 1 => Just('x')];
    let needs = prop::collection::vec((resource, amount()), 0..4);
    prop_oneof![
        3 => prop_oneof![0..500_000_000_u64, 0..20_000_000_000_u64].prop_map(Step::Wait),
        1 => prop_oneof![0..200_u32, 90..120_u32].prop_map(Step::Usage),
        1 => prop::array::uniform4(prop_oneof![1 => Just(0), 4 => 0..200_u64])
            .prop_map(Step::Refresh),
        8 => (prop_oneof![10 => Just('t'), 5 => Just('u'), 1 => Just('v')], needs, amount())
            .prop_map(|(tenant, needs, cost)| Step::Acquire(tenant, needs, cost)),
    ]
}

/// A client and a machine. In a test, one pair gets the calls for both, and
/// the other pair only the calls that took something, one side at a time.
struct Pair {
    client: Tested<SafeCapacity>,
    machine: Load,
}

impl Pair {
    fn new(now: Nanos) -> Self {
        let mut client = client(SafeCapacity);
        for tenant in ['t', 'u'] {
            for resource in ['r', 's'] {
                client.add(now, tenant, resource, 100);
            }
        }
        let machine = machine(now);
        Self { client, machine }
    }

    fn refresh(&mut self, now: Nanos, capacities: [u64; 4]) {
        let Some(request) = self.client.poll(now) else {
            return;
        };
        let keys = [('t', 'r'), ('t', 's'), ('u', 'r'), ('u', 's')];
        let grants = keys.iter().zip(capacities);
        let grants = grants.map(|(&(t, r), capacity)| grant(t, r, capacity));
        let response = Response {
            seq: request.seq,
            grants: grants.collect(),
        };
        self.client.on_response(now, &response);
    }

    /// When each side has room for a few amounts, which shows what is left in
    /// each bucket.
    fn room(&mut self, now: Nanos) -> Vec<Option<Nanos>> {
        let mut room = Vec::new();
        for n in [1, 2, 5, 10, 20, 50, 100, 200] {
            for tenant in ['t', 'u', 'v'] {
                room.push(self.machine.next_available(now, &tenant, n));
                for resource in ['r', 's'] {
                    room.push(self.client.next_available(now, &tenant, &resource, n));
                }
            }
        }
        room
    }

    /// What the design says, from one side at a time.
    fn expected(
        &mut self,
        now: Nanos,
        tenant: char,
        needs: &[(char, u64)],
        cost: u64,
    ) -> Result<(), Refusal> {
        let limits: Vec<_> = needs
            .iter()
            .map(|(resource, _)| self.client.limit(now, &tenant, resource))
            .collect();
        if limits.contains(&None) {
            return Err(Refusal::NotInUse);
        }
        for (&(resource, _), limit) in needs.iter().zip(limits) {
            let same = needs.iter().filter(|need| need.0 == resource);
            let sum: u128 = same.map(|need| u128::from(need.1)).sum();
            // A bucket holds one second of its rate.
            let Some(Limit::Rate(rate)) = limit else {
                panic!("expected a rate");
            };
            if sum > u64::MAX.into() || (rate > 0 && sum > rate.into()) {
                return Err(Refusal::TooLarge);
            }
        }
        if self.client.next_available_all(now, &tenant, needs) != Some(now) {
            return Err(Refusal::TenantOverQuota);
        }
        if self.machine.next_available(now, &tenant, cost) != Some(now) {
            return Err(Refusal::MachineBusy);
        }
        Ok(())
    }
}

proptest! {
    /// `docs/design/invariants.md`, I10 and I11.1: work is admitted when each
    /// side alone would admit it. A refusal takes nothing from either side,
    /// and only the machine counts it, only when it is the one that refused.
    #[test]
    fn a_refusal_leaves_both_sides_as_they_were(steps in prop::collection::vec(any_step(), 1..80)) {
        let mut now = at(100);
        let (mut both, mut apart) = (Pair::new(now), Pair::new(now));
        for step in steps {
            match step {
                Step::Wait(nanos) => now.0 += nanos,
                Step::Usage(usage) => {
                    both.machine.set_usage(now, Percent(usage));
                    apart.machine.set_usage(now, Percent(usage));
                }
                Step::Refresh(capacities) => {
                    both.refresh(now, capacities);
                    apart.refresh(now, capacities);
                }
                Step::Acquire(tenant, needs, cost) => {
                    let expected = apart.expected(now, tenant, &needs, cost);
                    let quotas = apart.client.next_available_all(now, &tenant, &needs);
                    let load = apart.machine.next_available(now, &tenant, cost);
                    let Pair { client, machine } = &mut both;
                    let next = client.next_available_on(now, machine, cost, &tenant, &needs);
                    prop_assert_eq!(next, quotas.and_then(|at| Some(at.max(load?))));

                    let answer = client.try_acquire_on(now, machine, cost, &tenant, &needs);
                    prop_assert_eq!(answer, expected);
                    prop_assert_eq!(answer.is_ok(), next == Some(now));
                    match answer {
                        Ok(()) => {
                            prop_assert!(apart.client.try_acquire_all(now, &tenant, &needs).is_ok());
                            prop_assert!(apart.machine.try_acquire(now, &tenant, cost));
                        }
                        Err(Refusal::MachineBusy) => {
                            prop_assert!(!apart.machine.try_acquire(now, &tenant, cost));
                        }
                        Err(_) => {}
                    }
                }
            }
            prop_assert_eq!(both.room(now), apart.room(now));
            prop_assert_eq!(both.machine.report(now), apart.machine.report(now));
        }
    }
}
