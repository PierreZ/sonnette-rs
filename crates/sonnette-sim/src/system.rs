//! The system under simulation, and a campaign: the run of many seeds.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex, PoisonError};

use moonpool_sim::SimulationBuilder;

use crate::allocator::AllocatorProcess;
use crate::client::ClientProcess;
use crate::event::Event;
use crate::judge::Measures;
use crate::workload::{Plan, SteadyWorkload};

/// How many clients a seed may run.
const CLIENTS: RangeInclusive<usize> = 3..=8;

/// A rule about a whole run: a pure function of its event stream and its plan.
#[derive(Clone, Copy, Debug)]
pub struct Judge {
    /// The name that the report shows.
    pub name: &'static str,
    /// Returns why the run breaks the rule.
    pub check: fn(&[Event], &Plan) -> Result<(), String>,
}

/// One allocator and three to eight clients, with no fault and no workload.
#[must_use]
pub fn processes() -> SimulationBuilder {
    SimulationBuilder::new()
        .processes(1, || Box::new(AllocatorProcess))
        .processes(CLIENTS, || Box::new(ClientProcess))
}

/// What the runs of a campaign measured. A clone is the same collection.
#[derive(Clone, Debug, Default)]
pub struct Findings(Arc<Mutex<Vec<Measures>>>);

impl Findings {
    /// Adds what one run measured.
    pub fn add(&self, measures: Measures) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.push(measures);
    }

    /// The worst of all the runs, or `None` without a run.
    fn worst(&self) -> Option<Measures> {
        let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.iter().copied().reduce(Measures::or_worse)
    }
}

/// Runs the steady workload on `seeds` new seeds, each under every judge of
/// [`judge::ALL`](crate::judge::ALL) and under `more`.
#[must_use]
pub fn campaign(seeds: usize, more: &'static [Judge]) -> Report {
    steady(more, |builder| builder.set_iterations(seeds))
}

/// As [`campaign`], with each seed run twice: a seed whose two runs differ is
/// red.
#[must_use]
pub fn campaign_twice(seeds: usize, more: &'static [Judge]) -> Report {
    steady(more, |builder| {
        builder.set_iterations(seeds).check_determinism()
    })
}

/// Runs only `seed`, to debug a red seed that a report named.
#[must_use]
pub fn replay(seed: u64, more: &'static [Judge]) -> Report {
    steady(more, |builder| {
        builder.set_debug_seeds(vec![seed]).set_iterations(1)
    })
}

fn steady(
    more: &'static [Judge],
    seeds: impl FnOnce(SimulationBuilder) -> SimulationBuilder,
) -> Report {
    let findings = Findings::default();
    let each = findings.clone();
    let workload = move || Box::new(SteadyWorkload::new(more, &each)) as _;
    run(seeds(processes().workload_factory(workload)), &findings)
}

/// Runs what `builder` describes, whose workloads add to `findings`.
///
/// # Panics
///
/// When moonpool refuses the configuration of the simulation: a bug of this
/// crate.
#[must_use]
pub fn run(builder: SimulationBuilder, findings: &Findings) -> Report {
    let report = builder.run().expect("the simulation is configured");
    let cause = |seed: &u64| {
        let cause = report.failure_causes.get(seed).cloned();
        (*seed, cause.unwrap_or_else(|| "no cause reported".into()))
    };
    Report {
        seeds: report.iterations,
        red: report.seeds_failing.iter().map(cause).collect(),
        measures: findings.worst().unwrap_or_default(),
        failed: report.is_failure(),
    }
}

/// What a campaign found.
#[derive(Clone, Debug)]
pub struct Report {
    /// How many seeds ran.
    pub seeds: usize,
    /// Each red seed, with its cause: the judges that refused it, or the error
    /// of the run.
    pub red: BTreeMap<u64, String>,
    /// The worst that a run measured.
    pub measures: Measures,
    /// Whether moonpool calls the campaign a failure, also without a red seed.
    failed: bool,
}

impl Report {
    /// Did a seed run, and was every one green?
    #[must_use]
    pub fn is_green(&self) -> bool {
        self.seeds > 0 && self.red.is_empty() && !self.failed
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} seeds, {} red", self.seeds, self.red.len())?;
        if let Some(peak) = self.measures.peak {
            let (percent, tenth) = (peak.permille() / 10, peak.permille() % 10);
            write!(f, "\nlargest held / capacity: {percent}.{tenth} %")?;
            write!(f, " ({} of {})", peak.held, peak.capacity)?;
        }
        if let Some(to_fair) = self.measures.to_fair {
            let millis = to_fair.div_ceil(1_000_000);
            let (seconds, millis) = (millis / 1_000, millis % 1_000);
            write!(f, "\nlongest time from the last change to fair shares: ")?;
            write!(f, "{seconds}.{millis:03} s")?;
        }
        if !self.measures.judged {
            write!(f, "\na run ended before fair shares could be judged")?;
        }
        for (seed, cause) in &self.red {
            write!(f, "\n{seed}: {cause}")?;
        }
        if self.failed && self.red.is_empty() {
            write!(f, "\nmoonpool reports a failure without a red seed")?;
        }
        Ok(())
    }
}
