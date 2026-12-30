//! The machine that does the work of a client, and the measure of how busy it
//! is (`docs/design/simulation.md`, "Machines").
//!
//! It is a queue. What the client admits waits in it, and the machine does a
//! fixed amount of work per second. The usage is the part of the time that it
//! was busy, so it stays at 100 % while work waits. The program gives it to
//! sonnette late, and sometimes loses it, repeats an old one, or stops.

use std::collections::VecDeque;

use moonpool_sim::{RandomProvider, SimRandomProvider};
use sonnette::{Machine, MachineConfig, Nanos, Percent};

use crate::event::{ClientId, REPORTS_STOP, Registry, TenantId, USAGE_FROZEN, USAGE_LOST, What};
use crate::planted::{self, Break};
use crate::workload::{Plan, PlannedMachine, TenantWeights};

/// The cost of one unit of a resource. The rates of a machine are in whole
/// units of cost per second, so the cost of a piece of work must be large.
pub(crate) const COST: u64 = 1_000;

const SECOND: u128 = 1_000_000_000;

/// The machine under one client. A restart empties its queue.
pub(crate) struct Server {
    client: ClientId,
    planned: PlannedMachine,
    pub(crate) machine: Machine<TenantId, TenantWeights>,
    planted: Option<Break>,
    /// What is admitted and not done, in cost × nanoseconds per second.
    queue: u128,
    /// What was done since the last measure, in the same unit.
    done: u128,
    /// The work is done until then.
    at: Nanos,
    measured: Nanos,
    next_measure: Nanos,
    /// The measures that sonnette will hear of, and when.
    on_their_way: VecDeque<(Nanos, Percent)>,
    /// The measure is stuck at this value, for so many times more.
    frozen: Option<(Percent, u32)>,
    /// No measure is reported for so many times more.
    silent: u32,
}

impl Server {
    pub(crate) fn boot(now: Nanos, client: ClientId, planned: PlannedMachine, plan: &Plan) -> Self {
        let config = MachineConfig::new(Percent(planned.signal), Percent(planned.limit))
            .and_then(|config| config.with_margin(Percent(planned.margin)))
            .expect("the thresholds of a plan are in order");
        Self {
            client,
            planned,
            machine: Machine::new(now, config, plan.weights.clone()),
            planted: plan.planted,
            queue: 0,
            done: 0,
            at: now,
            measured: now,
            next_measure: Nanos(now.0 + planned.measure_every.0),
            on_their_way: VecDeque::new(),
            frozen: None,
            silent: 0,
        }
    }

    /// What a piece of work costs: at most what the machine does in a second.
    pub(crate) fn cost(&self, units: impl Iterator<Item = u64>) -> u64 {
        let units = units.fold(0, u64::saturating_add);
        units.saturating_mul(COST).min(self.planned.power)
    }

    pub(crate) fn take(&mut self, cost: u64) {
        self.queue += u128::from(cost) * SECOND;
    }

    pub(crate) fn next_step(&self) -> Nanos {
        let report = self.on_their_way.front().map(|(due, _)| *due);
        report.map_or(self.next_measure, |due| due.min(self.next_measure))
    }

    /// Does the work until `now`, then the measures and the reports that are
    /// due.
    pub(crate) fn step(&mut self, now: Nanos, registry: &Registry, random: &SimRandomProvider) {
        let done = u128::from(self.planned.power) * u128::from(now.0 - self.at.0);
        let done = done.min(self.queue);
        self.queue -= done;
        self.done += done;
        self.at = now;
        if now >= self.next_measure {
            self.measure(now, registry, random);
        }
        while let Some((_, usage)) = self.on_their_way.pop_front_if(|(due, _)| *due <= now) {
            self.report(now, usage, registry);
        }
    }

    fn measure(&mut self, now: Nanos, registry: &Registry, random: &SimRandomProvider) {
        let full = u128::from(self.planned.power) * u128::from(now.0 - self.measured.0);
        let percent = std::mem::take(&mut self.done) * 100 / full;
        let mut usage = Percent(u32::try_from(percent).expect("at most 100"));
        self.measured = now;
        self.next_measure = Nanos(now.0 + self.planned.measure_every.0);
        registry.record(What::Measured {
            client: self.client,
            usage: usage.0,
        });
        if self.planned.has_bad_reports {
            if let Some((old, left)) = self.frozen.take() {
                usage = old;
                self.frozen = (left > 1).then_some((old, left - 1));
                registry.record(What::Count(USAGE_FROZEN));
            } else if random.random_bool(0.05) {
                self.frozen = Some((usage, random.random_range(1..6)));
            }
            if self.silent == 0 && random.random_bool(0.03) {
                self.silent = random.random_range(3..12);
                registry.record(What::Count(REPORTS_STOP));
            }
            if self.silent > 0 {
                self.silent -= 1;
                return;
            }
            if random.random_bool(0.1) {
                registry.record(What::Count(USAGE_LOST));
                return;
            }
        }
        let late = random.random_range(0..self.planned.latest.0 + 1);
        // In order, also behind a report that takes longer.
        let last = self.on_their_way.back().map_or(0, |(due, _)| due.0);
        let due = Nanos((now.0 + late).max(last));
        self.on_their_way.push_back((due, usage));
    }

    /// Gives a usage to sonnette, and records what it says about itself.
    fn report(&mut self, now: Nanos, usage: Percent, registry: &Registry) {
        let is_limiting = self.machine.report(now).limiting;
        if planted::hears(self.planted, usage, self.planned.limit, is_limiting) {
            self.machine.set_usage(now, usage);
        }
        let report = self.machine.report(now);
        registry.record(What::UsageGiven {
            client: self.client,
            usage: usage.0,
            limiting: report.limiting,
            rebalance: report.rebalance,
        });
        for load in report.tenants {
            registry.record(What::LoadReported {
                client: self.client,
                tenant: load.tenant,
                admitted: load.admitted,
                refused: load.refused,
            });
        }
    }
}
