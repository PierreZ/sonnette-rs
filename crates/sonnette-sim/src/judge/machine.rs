//! I10 and I11: the quotas of the tenants and the limit of their machine
//! together (`docs/design/machine-limit.md`).
//!
//! The times here are those of the clock of the client, which the stream has
//! for each client with a machine. So the buckets are exact, and there is only
//! one right answer to each piece of work.
//!
//! The rule from a usage to a budget is in [`next_budget`] alone.

use std::collections::{BTreeMap, VecDeque};

use super::{SECOND, red};
use crate::event::{Answer, ClientId, Event, Key, Mode, ResourceId, TenantId, What};
use crate::workload::{Plan, PlannedMachine};

/// What all tenants of a machine may cost it per second after a report, or
/// `None` without a limit ("What the machine admits"). `budget` is the one in
/// force, and `admitted` the rate of the period that ends.
///
/// Every machine judge takes the rule from here.
fn next_budget(
    machine: &PlannedMachine,
    usage: u32,
    budget: Option<u64>,
    admitted: u64,
) -> Option<u64> {
    if usage >= machine.limit {
        Some(budget.unwrap_or(admitted) / 2)
    } else if usage + machine.margin < machine.limit {
        None
    } else {
        budget
    }
}

/// `units` over `time`, in whole units per second.
fn per_second(units: u128, time: u64) -> u64 {
    let rate = units * u128::from(SECOND) / u128::from(time);
    u64::try_from(rate).unwrap_or(u64::MAX)
}

/// The most that `tenant` gets of `budget`: its max-min fair share if it wants
/// everything, and the others what they asked for ("What the machine admits").
fn cap(budget: u64, asked: &BTreeMap<TenantId, u64>, tenant: TenantId, plan: &Plan) -> u64 {
    let weight = |tenant: &TenantId| u128::from(plan.weights.0[tenant].get());
    let others = asked.iter().filter(|(other, _)| **other != tenant);
    let mut others: Vec<_> = others
        .map(|(other, rate)| (u128::from(*rate), weight(other)))
        .collect();
    let mut left = u128::from(budget);
    let mut weights = weight(&tenant) + others.iter().map(|(_, weight)| weight).sum::<u128>();
    loop {
        // Who asks for no more than its part of what is left gets it all.
        let (all, part) = (left, weights);
        let content = others.extract_if(.., |(rate, weight)| *rate * part <= all * *weight);
        let mut is_done = true;
        for (rate, weight) in content {
            left -= rate;
            weights -= weight;
            is_done = false;
        }
        if is_done {
            let cap = left * weight(&tenant) / weights;
            return u64::try_from(cap).expect("at most the budget");
        }
    }
}

/// A token bucket on the clock of the client, with one second of burst.
#[derive(Clone, Copy)]
struct Bucket {
    rate: u64,
    /// In units × nanoseconds per second.
    tokens: u128,
    at: u64,
}

impl Bucket {
    fn empty(at: u64, rate: u64) -> Self {
        let tokens = 0;
        Self { rate, tokens, at }
    }

    fn size(units: u64) -> u128 {
        u128::from(units) * u128::from(SECOND)
    }

    fn fill(&mut self, at: u64) {
        let elapsed = u128::from(at.saturating_sub(self.at));
        let tokens = self.tokens + u128::from(self.rate) * elapsed;
        self.tokens = tokens.min(Self::size(self.rate));
        self.at = self.at.max(at);
    }

    fn set_rate(&mut self, at: u64, rate: u64) {
        self.fill(at);
        self.tokens = self.tokens.min(Self::size(rate));
        self.rate = rate;
    }

    fn has(&mut self, at: u64, amount: u64) -> bool {
        self.fill(at);
        Self::size(amount) <= self.tokens
    }

    /// Takes what [`has`](Self::has) found.
    fn take(&mut self, amount: u64) {
        self.tokens -= Self::size(amount);
    }
}

/// A quota as the client enforces it.
struct Quota {
    bucket: Bucket,
    /// When the lease expires. `None` without one.
    expiry: Option<u64>,
}

/// What is in force while a machine limits.
struct Limitation {
    since: u64,
    budget: u64,
    /// What each tenant asked for in the period before the last report, per
    /// second.
    asked: BTreeMap<TenantId, u64>,
    buckets: BTreeMap<TenantId, Bucket>,
}

/// What a tenant asked of the machine.
#[derive(Clone, Copy, Default)]
struct Load {
    admitted: u128,
    refused: u128,
}

impl Load {
    fn asked(self) -> u128 {
        self.admitted + self.refused
    }
}

/// A client and its machine, as the design describes them.
struct Model {
    now: u64,
    quotas: BTreeMap<(TenantId, ResourceId), Quota>,
    /// What the next piece of work needs.
    needs: Vec<(ResourceId, u64)>,
    period_start: u64,
    loads: BTreeMap<TenantId, Load>,
    rebalance: bool,
    limitation: Option<Limitation>,
    /// The loads of the last period, in the order of the report.
    last: Vec<(TenantId, Load)>,
    /// The lines of the report that have to come now.
    lines: VecDeque<(TenantId, Load)>,
}

impl Model {
    fn new(now: u64) -> Self {
        Self {
            now,
            quotas: BTreeMap::new(),
            needs: Vec::new(),
            period_start: now,
            loads: BTreeMap::new(),
            rebalance: false,
            limitation: None,
            last: Vec::new(),
            lines: VecDeque::new(),
        }
    }

    /// The program told the client what it wants.
    fn demand(&mut self, key: Key, wants: u64, mode: Option<&Mode>) {
        let now = self.now;
        let quota = self.quotas.entry((key.tenant, key.resource));
        let quota = quota.or_insert_with(|| Quota {
            bucket: Bucket::empty(now, 0),
            expiry: None,
        });
        if quota.expiry.is_none() && mode == Some(&Mode::Optimistic) {
            quota.bucket.set_rate(now, wants);
        }
    }

    fn answer(&mut self, tenant: TenantId, cost: u64, plan: &Plan) -> Answer {
        let (now, needs) = (self.now, std::mem::take(&mut self.needs));
        let mut answer = Answer::Admitted;
        for (resource, amount) in &needs {
            let one = match self.quotas.get_mut(&(tenant, *resource)) {
                None => Answer::NotInUse,
                Some(quota) => {
                    let rate = quota.bucket.rate;
                    if quota.bucket.has(now, *amount) {
                        Answer::Admitted
                    } else if rate > 0 && *amount > rate {
                        Answer::TooLarge
                    } else {
                        Answer::OverQuota
                    }
                }
            };
            answer = answer.min(one);
        }
        if answer < Answer::MachineBusy {
            return answer;
        }
        let load = self.loads.entry(tenant).or_default();
        if let Some(limitation) = &mut self.limitation {
            let bucket = limitation.buckets.entry(tenant).or_insert_with(|| {
                // As if it had been there from the start.
                let cap = cap(limitation.budget, &limitation.asked, tenant, plan);
                Bucket::empty(limitation.since, cap)
            });
            if !bucket.has(now, cost) {
                load.refused += u128::from(cost);
                return Answer::MachineBusy;
            }
            bucket.take(cost);
        }
        load.admitted += u128::from(cost);
        for (resource, amount) in needs {
            if let Some(quota) = self.quotas.get_mut(&(tenant, resource)) {
                quota.bucket.take(amount);
            }
        }
        Answer::Admitted
    }

    fn usage(&mut self, usage: u32, machine: &PlannedMachine, plan: &Plan) {
        let now = self.now;
        let time = now - self.period_start;
        // Two reports at one instant: only the first one counts.
        if time > 0 {
            self.period_start = now;
            let loads = std::mem::take(&mut self.loads);
            if usage >= machine.signal {
                self.rebalance = true;
            } else if self.limitation.is_none() && usage + machine.margin < machine.signal {
                self.rebalance = false;
            }
            let admitted = per_second(loads.values().map(|load| load.admitted).sum(), time);
            let before = self.limitation.take();
            let budget = before.as_ref().map(|it| it.budget);
            self.limitation = next_budget(machine, usage, budget, admitted).map(|budget| {
                let asked = loads.iter();
                let asked = asked.map(|(it, load)| (*it, per_second(load.asked(), time)));
                let asked = asked.collect();
                let (since, mut buckets) =
                    before.map_or((now, BTreeMap::new()), |it| (it.since, it.buckets));
                for (tenant, bucket) in &mut buckets {
                    bucket.set_rate(now, cap(budget, &asked, *tenant, plan));
                }
                Limitation {
                    since,
                    budget,
                    asked,
                    buckets,
                }
            });
            self.last = loads.into_iter().collect();
            self.last
                .sort_by_key(|(_, load)| std::cmp::Reverse(load.asked()));
        }
        self.lines = self.last.iter().copied().collect();
    }
}

/// I10 and I11.1 to I11.4: the answers and the reports are those of the design.
///
/// The judge has its own quotas and its own machine, which a refusal leaves as
/// they are. When a refusal of the client takes something, a later answer is
/// another one. The judge `expiry` looks at the limits of the fallback, and
/// this one takes them as they are.
pub(super) fn answer(events: &[Event], plan: &Plan) -> Result<(), String> {
    let mut models: BTreeMap<ClientId, Model> = BTreeMap::new();
    for event in events {
        let Some(client) = client_of(&event.what) else {
            continue;
        };
        let Some(machine) = plan.machines.get(&client) else {
            continue;
        };
        if let What::ClientBooted { .. } = event.what {
            models.remove(&client);
            continue;
        }
        if let What::Clock { now, .. } = event.what {
            let model = models.entry(client).or_insert_with(|| Model::new(now));
            if let Some((tenant, _)) = model.lines.front() {
                return red(event, format!("the report left tenant {tenant} out"));
            }
            model.now = now;
            continue;
        }
        let Some(model) = models.get_mut(&client) else {
            return red(event, "the client has not read its clock");
        };
        let now = model.now;
        match event.what {
            What::DemandSeen { key, wants } => model.demand(key, wants, plan.modes.get(&client)),
            What::ReleaseSent { key } | What::LeftSilently { key } => {
                model.quotas.remove(&(key.tenant, key.resource));
            }
            What::ResponseApplied {
                key,
                capacity,
                expires_in,
                ..
            } => {
                if let Some(quota) = model.quotas.get_mut(&(key.tenant, key.resource)) {
                    quota.bucket.set_rate(now, capacity);
                    quota.expiry = Some(now + expires_in);
                }
            }
            What::FallbackEntered { key, limit, .. } => {
                if let Some(quota) = model.quotas.get_mut(&(key.tenant, key.resource)) {
                    // The fallback counts from the expiry (D11).
                    let from = quota.expiry.take().map_or(now, |expiry| expiry.min(now));
                    quota.bucket.set_rate(from, limit.unwrap_or(u64::MAX));
                }
            }
            What::Needed { key, amount } => model.needs.push((key.resource, amount)),
            What::Answered {
                tenant,
                cost,
                answer,
                ..
            } => {
                let expected = model.answer(tenant, cost, plan);
                if answer != expected {
                    return red(event, format!("the answer is {expected:?}"));
                }
            }
            What::UsageGiven {
                usage,
                limiting,
                rebalance,
                ..
            } => {
                model.usage(usage, machine, plan);
                let expected = (model.limitation.is_some(), model.rebalance);
                if (limiting, rebalance) != expected {
                    return red(event, format!("(limiting, rebalance) is {expected:?}"));
                }
            }
            What::LoadReported {
                tenant,
                admitted,
                refused,
                ..
            } => {
                let expected = model.lines.pop_front();
                let expected = expected.map(|(it, load)| (it, load.admitted, load.refused));
                if expected != Some((tenant, admitted, refused)) {
                    return red(event, format!("the report has {expected:?} here"));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// The client whose quotas or machine an event is about.
fn client_of(what: &What) -> Option<ClientId> {
    match *what {
        What::ClientBooted { client }
        | What::Clock { client, .. }
        | What::Answered { client, .. }
        | What::Measured { client, .. }
        | What::UsageGiven { client, .. }
        | What::LoadReported { client, .. } => Some(client),
        What::DemandSeen { key, .. }
        | What::ReleaseSent { key }
        | What::LeftSilently { key }
        | What::ResponseApplied { key, .. }
        | What::FallbackEntered { key, .. }
        | What::Needed { key, .. } => Some(key.client),
        _ => None,
    }
}

/// The work of a machine. Work is in cost × nanoseconds per second.
struct Work {
    now: u64,
    period_start: u64,
    /// What was admitted since then, in units of cost.
    admitted: u128,
    budget: Option<u64>,
    /// What waits.
    queue: u128,
    /// While the machine limits, the most that the budgets allow to wait, with
    /// what the tenants have saved in their buckets. If not, the queue.
    waiting: u128,
    /// The most that the machine can have done since the last measure.
    possible: u128,
    measured: u64,
}

impl Work {
    fn new(now: u64) -> Self {
        Self {
            now,
            period_start: now,
            admitted: 0,
            budget: None,
            queue: 0,
            waiting: 0,
            possible: 0,
            measured: now,
        }
    }

    /// Lets the time pass. While the machine limits, each of `tenants` can get
    /// the whole budget: a cap is never above it, and the buckets start empty.
    fn pass(&mut self, now: u64, power: u64, tenants: u128) {
        let time = u128::from(now - self.now);
        self.now = now;
        let done = u128::from(power) * time;
        self.queue = self.queue.saturating_sub(done);
        let Some(budget) = self.budget else {
            self.waiting = self.queue;
            return;
        };
        let budget = u128::from(budget) * tenants;
        let arrives = budget * time;
        // A machine with nothing to do still has full buckets above it.
        let saved = budget * u128::from(SECOND);
        self.possible += arrives;
        let left = (self.waiting + arrives).saturating_sub(done);
        self.waiting = left.max(saved);
    }
}

/// I11.5: while a machine limits, the budget goes down with each report at the
/// limit. After a few of them, and once the queue is empty, there is not enough
/// work to keep the usage at the limit.
///
/// The judge follows the most work that the budgets allow, whatever the tenants
/// ask for, and refuses a measure that needs more.
pub(super) fn relief(events: &[Event], plan: &Plan) -> Result<(), String> {
    let tenants = plan.weights.0.len() as u128;
    let mut works: BTreeMap<ClientId, Work> = BTreeMap::new();
    for event in events {
        let Some(client) = client_of(&event.what) else {
            continue;
        };
        let Some(machine) = plan.machines.get(&client) else {
            continue;
        };
        if let What::ClientBooted { .. } = event.what {
            works.remove(&client);
            continue;
        }
        if let What::Clock { now, .. } = event.what {
            let work = works.entry(client).or_insert_with(|| Work::new(now));
            work.pass(now, machine.power, tenants);
            continue;
        }
        let Some(work) = works.get_mut(&client) else {
            return red(event, "the client has not read its clock");
        };
        match event.what {
            What::Answered {
                cost,
                answer: Answer::Admitted,
                ..
            } => {
                work.admitted += u128::from(cost);
                let cost = u128::from(cost) * u128::from(SECOND);
                work.queue += cost;
                if work.budget.is_none() {
                    work.waiting += cost;
                    work.possible += cost;
                }
            }
            What::Measured { usage, .. } => {
                let full = u128::from(machine.power) * u128::from(work.now - work.measured);
                let possible = work.possible;
                (work.measured, work.possible) = (work.now, work.waiting);
                if u128::from(usage) * full > possible * 100 {
                    let most = possible * 100 / full;
                    return red(event, format!("the budgets leave work for {most} %"));
                }
            }
            What::UsageGiven { usage, .. } if work.now > work.period_start => {
                let time = work.now - work.period_start;
                let admitted = per_second(std::mem::take(&mut work.admitted), time);
                work.period_start = work.now;
                work.budget = next_budget(machine, usage, work.budget, admitted);
                if work.budget.is_none() {
                    work.waiting = work.queue;
                }
            }
            _ => {}
        }
    }
    Ok(())
}
