//! The system under simulation, and a campaign: the run of many seeds.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::RangeInclusive;

use moonpool_sim::SimulationBuilder;

use crate::allocator::AllocatorProcess;
use crate::client::ClientProcess;
use crate::event::Event;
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

/// Runs the steady workload on `seeds` new seeds, each under every judge.
#[must_use]
pub fn campaign(seeds: usize, judges: &'static [Judge]) -> Report {
    run(steady(judges).set_iterations(seeds))
}

/// As [`campaign`], with each seed run twice: a seed whose two runs differ is
/// red.
#[must_use]
pub fn campaign_twice(seeds: usize, judges: &'static [Judge]) -> Report {
    run(steady(judges).set_iterations(seeds).check_determinism())
}

/// Runs only `seed`, to debug a red seed that a report named.
#[must_use]
pub fn replay(seed: u64, judges: &'static [Judge]) -> Report {
    let builder = steady(judges).set_debug_seeds(vec![seed]);
    run(builder.set_iterations(1))
}

fn steady(judges: &'static [Judge]) -> SimulationBuilder {
    processes().workload_factory(move || Box::new(SteadyWorkload::new(judges)))
}

/// Runs what `builder` describes.
///
/// # Panics
///
/// When moonpool refuses the configuration of the simulation: a bug of this
/// crate.
#[must_use]
pub fn run(builder: SimulationBuilder) -> Report {
    let report = builder.run().expect("the simulation is configured");
    let cause = |seed: &u64| {
        let cause = report.failure_causes.get(seed).cloned();
        (*seed, cause.unwrap_or_else(|| "no cause reported".into()))
    };
    Report {
        seeds: report.iterations,
        red: report.seeds_failing.iter().map(cause).collect(),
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
        for (seed, cause) in &self.red {
            write!(f, "\n{seed}: {cause}")?;
        }
        if self.failed && self.red.is_empty() {
            write!(f, "\nmoonpool reports a failure without a red seed")?;
        }
        Ok(())
    }
}
