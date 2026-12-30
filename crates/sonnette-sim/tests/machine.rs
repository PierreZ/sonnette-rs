//! The judges of a machine under the quotas of its tenants, on histories
//! written by hand.

use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::time::Duration;

use sonnette::NanosDuration;
use sonnette_sim::event::{Answer, Event, Key, Mode, What};
use sonnette_sim::judge;
use sonnette_sim::workload::{Plan, PlannedMachine, TenantWeights};

const MILLI: u64 = 1_000_000;
const ANSWERS: [Answer; 5] = [
    Answer::NotInUse,
    Answer::TooLarge,
    Answer::OverQuota,
    Answer::MachineBusy,
    Answer::Admitted,
];

/// Client 0 and its machine, which does 1000 per second. It has a lease of 2000
/// per second for tenants 0 and 1, from time zero on. Times are in
/// milliseconds, and the clock of the client is that of the world.
#[derive(Clone)]
struct History {
    events: Vec<Event>,
    mode: Mode,
}

fn key(tenant: u64) -> Key {
    Key {
        client: 0,
        tenant,
        resource: 0,
    }
}

impl History {
    fn new() -> Self {
        let mut history = Self {
            events: Vec::new(),
            mode: Mode::Pessimistic,
        };
        history.at(0, What::ClientBooted { client: 0 });
        for tenant in 0..2 {
            history.wants(0, tenant, 2_000).lease(0, tenant, 2_000);
        }
        history
    }

    fn at(&mut self, ms: u64, what: What) -> &mut Self {
        let now = ms * MILLI;
        let clock = What::Clock { client: 0, now };
        if !matches!(what, What::ClientBooted { .. }) {
            self.events.push(Event {
                at: now,
                what: clock,
            });
        }
        self.events.push(Event { at: now, what });
        self
    }

    fn wants(&mut self, ms: u64, tenant: u64, wants: u64) -> &mut Self {
        let key = key(tenant);
        self.at(ms, What::DemandSeen { key, wants })
    }

    /// A lease of one minute.
    fn lease(&mut self, ms: u64, tenant: u64, capacity: u64) -> &mut Self {
        let applied = What::ResponseApplied {
            key: key(tenant),
            seq: 0,
            capacity,
            expires_in: 60_000 * MILLI,
        };
        self.at(ms, applied)
    }

    fn fall_back(&mut self, ms: u64, tenant: u64, limit: u64) -> &mut Self {
        let entered = What::FallbackEntered {
            key: key(tenant),
            mode: self.mode,
            limit: Some(limit),
        };
        self.at(ms, entered)
    }

    /// Work of a tenant that needs `amount` and costs the machine `cost`.
    fn ask(&mut self, ms: u64, tenant: u64, amount: u64, cost: u64, answer: Answer) -> &mut Self {
        let key = key(tenant);
        self.at(ms, What::Needed { key, amount });
        let answered = What::Answered {
            client: 0,
            tenant,
            cost,
            answer,
        };
        // At the same reading of the clock.
        let at = ms * MILLI;
        self.events.push(Event { at, what: answered });
        self
    }

    fn usage(&mut self, ms: u64, usage: u32, limiting: bool, rebalance: bool) -> &mut Self {
        let given = What::UsageGiven {
            client: 0,
            usage,
            limiting,
            rebalance,
        };
        self.at(ms, given)
    }

    /// Lines of the report that has just been made.
    fn lines(&mut self, lines: &[(u64, u128, u128)]) -> &mut Self {
        let at = self.events.last().unwrap().at;
        for &(tenant, admitted, refused) in lines {
            let what = What::LoadReported {
                client: 0,
                tenant,
                admitted,
                refused,
            };
            self.events.push(Event { at, what });
        }
        self
    }

    fn measure(&mut self, ms: u64, usage: u32) -> &mut Self {
        self.at(ms, What::Measured { client: 0, usage })
    }

    fn check(&self, name: &str) -> Result<(), String> {
        let machine = PlannedMachine {
            power: 1_000,
            signal: 80,
            limit: 95,
            margin: 5,
            measure_every: NanosDuration::from_secs(2),
            latest: NanosDuration::from_secs(1),
            has_bad_reports: false,
        };
        let plan = Plan {
            resources: BTreeMap::new(),
            machines: BTreeMap::from([(0, machine)]),
            weights: TenantWeights((0..2).map(|it| (it, NonZeroU64::MIN)).collect()),
            modes: BTreeMap::from([(0, self.mode)]),
            demand: BTreeMap::new(),
            script: Vec::new(),
            faults: Duration::ZERO,
            ring: None,
            storage: None,
            planted: None,
            tree: None,
        };
        let judge = judge::ALL.iter().find(|judge| judge.name == name);
        (judge.expect("there is such a judge").check)(&self.events, &plan)
    }

    #[track_caller]
    fn accepted_by(&self, name: &str) {
        assert_eq!(self.check(name), Ok(()));
    }

    /// Refused at the last event, with an error that has `why` in it.
    #[track_caller]
    fn refused_by(&self, name: &str, why: &str) {
        let error = self.check(name).expect_err("the judge accepts the history");
        assert!(error.contains(why), "{error}");
        let last = self.events.last().unwrap();
        assert!(error.contains(&format!("at {} ns", last.at)), "{error}");
        assert!(error.contains(&format!("{:?}", last.what)), "{error}");
    }

    /// Only `right` is a right answer to this work.
    #[track_caller]
    fn answers(&self, ms: u64, tenant: u64, amount: u64, cost: u64, right: Answer) {
        for answer in ANSWERS {
            let mut history = self.clone();
            history.ask(ms, tenant, amount, cost, answer);
            if answer == right {
                history.accepted_by("answer");
            } else {
                history.refused_by("answer", &format!("the answer is {right:?}"));
            }
        }
    }
}

/// Tenant 0 did 1000 in the first two seconds, and the machine was full. So the
/// budget is 250: all of it for tenant 0, and half of it for tenant 1, which
/// comes on top of the 500 that tenant 0 asks for.
fn limiting() -> History {
    let mut history = History::new();
    history.ask(1_000, 0, 1_000, 1_000, Answer::Admitted);
    history.usage(2_000, 95, true, true).lines(&[(0, 1_000, 0)]);
    history
}

// answer

#[test]
fn each_reason_has_its_place() {
    let history = History::new();
    // One second of the lease is in the bucket, and no more after two.
    for ms in [1_000, 2_000] {
        history.answers(ms, 0, 2_000, 1, Answer::Admitted);
        history.answers(ms, 0, 2_001, 1, Answer::TooLarge);
    }
    history.answers(999, 0, 2_000, 1, Answer::OverQuota);
    // Tenant 2 uses nothing.
    history.answers(1_000, 2, 1, 1, Answer::NotInUse);
    // Nothing is too large for a quota of zero.
    let mut none = history.clone();
    none.lease(0, 0, 0)
        .answers(1_000, 0, 1, 1, Answer::OverQuota);
    limiting().answers(3_000, 0, 1, 251, Answer::MachineBusy);
}

/// The first reason in the order counts, over everything that the work needs
/// and before the machine.
#[test]
fn the_first_reason_is_the_answer() {
    let mut history = limiting();
    history.ask(3_000, 0, 2_000, 250, Answer::Admitted);
    history.answers(3_000, 0, 1, 1, Answer::OverQuota);
    let other = Key {
        resource: 1,
        ..key(0)
    };
    history.at(
        3_000,
        What::Needed {
            key: other,
            amount: 1,
        },
    );
    history.answers(3_000, 0, 2_001, 1, Answer::NotInUse);
}

#[test]
fn a_refusal_by_the_machine_takes_nothing_from_the_quota() {
    let mut history = limiting();
    history.ask(3_000, 0, 2_000, 251, Answer::MachineBusy);
    history.answers(3_000, 0, 2_000, 250, Answer::Admitted);
}

#[test]
fn a_refusal_by_the_quota_takes_nothing_from_the_machine() {
    let mut history = limiting();
    history.ask(3_000, 0, 2_001, 250, Answer::TooLarge);
    history.answers(3_000, 0, 1, 250, Answer::Admitted);
    // The machine does not count it either.
    history.usage(4_000, 0, false, true).lines(&[]);
    history.accepted_by("answer");
    history.lines(&[(0, 0, 250)]);
    history.refused_by("answer", "the report has None here");
}

#[test]
fn work_that_is_admitted_takes_from_both() {
    let mut history = limiting();
    history.ask(3_000, 0, 100, 200, Answer::Admitted);
    history.answers(3_000, 0, 1_900, 50, Answer::Admitted);
    history.answers(3_000, 0, 1_901, 50, Answer::OverQuota);
    history.answers(3_000, 0, 1_900, 51, Answer::MachineBusy);
}

#[test]
fn a_cap_starts_empty_and_holds_one_second() {
    let history = limiting();
    history.answers(2_000, 0, 1, 1, Answer::MachineBusy);
    history.answers(2_500, 0, 1, 125, Answer::Admitted);
    history.answers(2_500, 0, 1, 126, Answer::MachineBusy);
    history.answers(9_000, 0, 1, 251, Answer::MachineBusy);
    // Half of the budget, as if the bucket had been there from the start.
    history.answers(3_000, 1, 1, 125, Answer::Admitted);
    history.answers(3_000, 1, 1, 126, Answer::MachineBusy);
}

#[test]
fn a_quiet_tenant_leaves_its_part() {
    let mut history = History::new();
    history.ask(1_000, 0, 1_000, 1_400, Answer::Admitted);
    history.ask(1_000, 1, 1_000, 100, Answer::Admitted);
    history.usage(2_000, 100, true, true);
    history.lines(&[(0, 1_400, 0), (1, 100, 0)]);
    // 375 for both: 325 beside the 50 of tenant 1, and an equal part.
    history.answers(3_000, 0, 1, 325, Answer::Admitted);
    history.answers(3_000, 0, 1, 326, Answer::MachineBusy);
    history.answers(3_000, 1, 1, 187, Answer::Admitted);
    history.answers(3_000, 1, 1, 188, Answer::MachineBusy);
}

#[test]
fn a_report_at_the_limit_halves_again() {
    let mut history = limiting();
    // Inside the margin the budget stays.
    let mut same = history.clone();
    same.usage(4_000, 94, true, true);
    same.usage(6_000, 90, true, true);
    same.answers(6_000, 0, 1, 250, Answer::Admitted);
    same.answers(6_000, 0, 1, 251, Answer::MachineBusy);
    history.usage(4_000, 95, true, true);
    history.answers(4_000, 0, 1, 125, Answer::Admitted);
    history.answers(4_000, 0, 1, 126, Answer::MachineBusy);
}

#[test]
fn two_reports_at_one_instant_are_one() {
    let mut history = limiting();
    history.usage(2_000, 95, true, true).lines(&[(0, 1_000, 0)]);
    history.answers(3_000, 0, 1, 250, Answer::Admitted);
}

#[test]
fn the_machine_says_if_it_limits_and_signals() {
    let given = |history: &History, ms, usage, right: (bool, bool)| {
        for limiting in [false, true] {
            for rebalance in [false, true] {
                let mut history = history.clone();
                history.usage(ms, usage, limiting, rebalance);
                if (limiting, rebalance) == right {
                    history.accepted_by("answer");
                } else {
                    history.refused_by("answer", &format!("(limiting, rebalance) is {right:?}"));
                }
            }
        }
    };
    let new = History::new();
    given(&new, 2_000, 79, (false, false));
    given(&new, 2_000, 80, (false, true));
    given(&new, 2_000, 94, (false, true));
    given(&new, 2_000, 95, (true, true));
    let mut history = limiting();
    given(&history, 4_000, 90, (true, true));
    // It has limited until now, so the signal stays.
    given(&history, 4_000, 0, (false, true));
    history.usage(4_000, 0, false, true);
    given(&history, 6_000, 75, (false, true));
    given(&history, 6_000, 74, (false, false));
}

#[test]
fn the_report_has_what_each_tenant_asked_for() {
    let mut history = limiting();
    history.ask(3_000, 0, 1, 200, Answer::Admitted);
    history.ask(3_000, 1, 1, 300, Answer::MachineBusy);
    history.usage(4_000, 50, false, true);
    // The one that asked for the most first.
    let mut good = history.clone();
    good.lines(&[(1, 0, 300), (0, 200, 0)])
        .accepted_by("answer");
    good.lines(&[(0, 200, 0)]);
    good.refused_by("answer", "the report has None here");
    for wrong in [(0, 200, 0), (1, 300, 0), (1, 0, 299)] {
        let mut history = history.clone();
        history.lines(&[wrong]);
        history.refused_by("answer", "the report has Some((1, 0, 300)) here");
    }
    // The next event shows that a line is missing.
    history.lines(&[(1, 0, 300)]);
    let (at, client) = (5_000 * MILLI, 0);
    let what = What::Clock { client, now: at };
    history.events.push(Event { at, what });
    history.refused_by("answer", "left tenant 0 out");
}

#[test]
fn the_quota_follows_the_lease_and_the_fallback() {
    let mut history = History::new();
    // A lower lease drops what is above one second of it.
    let mut lower = history.clone();
    lower.lease(5_000, 0, 10);
    lower.answers(5_000, 0, 10, 1, Answer::Admitted);
    lower.answers(5_000, 0, 11, 1, Answer::TooLarge);
    // The fallback counts from the expiry at 60 s, whenever it is seen.
    history.ask(60_000, 0, 2_000, 1, Answer::Admitted);
    history.fall_back(60_500, 0, 100);
    history.answers(60_500, 0, 50, 1, Answer::Admitted);
    history.answers(60_500, 0, 51, 1, Answer::OverQuota);
    // Only an optimistic client then follows the demand.
    history.wants(60_500, 0, 20);
    history.answers(60_500, 0, 50, 1, Answer::Admitted);
    history.mode = Mode::Optimistic;
    history.answers(60_500, 0, 21, 1, Answer::TooLarge);
}

#[test]
fn a_client_that_restarts_has_a_new_machine() {
    let mut history = limiting();
    history.at(3_000, What::ClientBooted { client: 0 });
    history.wants(3_000, 0, 2_000).lease(3_000, 0, 2_000);
    history.answers(4_000, 0, 2_000, 5_000, Answer::Admitted);
    history.answers(4_000, 1, 1, 1, Answer::NotInUse);
}

// relief

/// A machine that got 6000 in its first two seconds, and that is as busy as
/// `usage` says at each of `reports` reports, every two seconds.
fn overloaded(usage: impl Fn(u64) -> u32, reports: u64) -> History {
    let mut history = History::new();
    history.ask(0, 0, 1, 6_000, Answer::Admitted);
    for report in 1..=reports {
        let (ms, usage) = (report * 2_000, usage(report));
        history.measure(ms, usage);
        history.usage(ms, usage, usage >= 90, true);
    }
    history
}

/// The budgets are 1500, 750, 375, 187, 93, 46, 23 and 11 per second, and two
/// tenants can have twice that. So at most 4000, 8000, 9000, 8500, 7248, 5620,
/// 3804 and 1896 wait at the first eight reports. The next two seconds bring 44
/// more, which is less than the machine does in them.
#[test]
fn the_usage_goes_down_in_time() {
    let mut history = overloaded(|_| 100, 8);
    history.clone().measure(18_000, 97).accepted_by("relief");
    history
        .measure(18_000, 98)
        .refused_by("relief", "the budgets leave work for 97 %");
    overloaded(|report| if report < 6 { 100 } else { 0 }, 30).accepted_by("relief");
}

/// The reports that would have halved the budget never came.
#[test]
fn only_a_report_brings_relief() {
    let mut history = overloaded(|_| 100, 1);
    for report in 2..30 {
        history.measure(report * 2_000, 100);
    }
    history.accepted_by("relief");
}

/// Without a limitation, a machine is as busy as what it admitted.
#[test]
fn a_machine_with_no_work_is_not_busy() {
    let mut history = History::new();
    history.ask(1_000, 0, 1, 500, Answer::Admitted);
    history.clone().measure(2_000, 25).accepted_by("relief");
    history
        .clone()
        .measure(2_000, 26)
        .refused_by("relief", "leave work for 25 %");
    // What is refused is no work.
    history.ask(1_000, 0, 1, 500, Answer::MachineBusy);
    history
        .measure(2_000, 26)
        .refused_by("relief", "leave work for 25 %");
}

#[test]
fn a_restart_empties_the_queue() {
    let mut history = History::new();
    history.ask(1_000, 0, 1, 9_000, Answer::Admitted);
    history.clone().measure(4_000, 100).accepted_by("relief");
    history.at(2_000, What::ClientBooted { client: 0 });
    history.wants(2_000, 0, 1);
    history
        .measure(4_000, 1)
        .refused_by("relief", "leave work for 0 %");
}
