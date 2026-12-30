//! The system under simulation, and a campaign: the run of many seeds.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use moonpool_sim::{SimulationBuilder, SimulationReport};

use crate::event::Event;
use crate::judge::Measures;
use crate::level::Level;
use crate::moves::reached;
use crate::planted::Break;
use crate::workload::{Driver, Plan, Shape};

/// How many clients a seed may run.
pub(crate) const CLIENTS: RangeInclusive<usize> = 3..=8;

/// A rule about a whole run: a pure function of its event stream and its plan.
#[derive(Clone, Copy, Debug)]
pub struct Judge {
    /// The name that the report shows.
    pub name: &'static str,
    /// Returns why the run breaks the rule.
    pub check: fn(&[Event], &Plan) -> Result<(), String>,
}

/// What the runs of a campaign showed. A clone is the same collection.
#[derive(Clone, Debug, Default)]
pub struct Findings(Arc<Mutex<Vec<Seen>>>);

/// What one run showed.
#[derive(Clone, Debug)]
struct Seen {
    measures: Measures,
    /// The moves that it made, each once.
    moves: BTreeSet<&'static str>,
}

impl Findings {
    /// Adds what one run measured, and the moves of its stream.
    pub fn add(&self, measures: Measures, events: &[Event], plan: &Plan) {
        let moves = reached(events, plan);
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.push(Seen { measures, moves });
    }

    /// The worst of all the runs, or `None` without a run.
    fn worst(&self) -> Option<Measures> {
        let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.iter()
            .map(|seen| seen.measures)
            .reduce(Measures::or_worse)
    }

    /// Each move, with the number of runs that made it.
    fn moves(&self) -> BTreeMap<&'static str, usize> {
        let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut moves = BTreeMap::new();
        for name in all.iter().flat_map(|seen| &seen.moves) {
            *moves.entry(*name).or_default() += 1;
        }
        moves
    }
}

/// Runs the workload of `shape` with the faults of `level` on `seeds` new seeds,
/// each under every judge of
/// [`judge::ALL`](crate::judge::ALL) and under `more`.
#[must_use]
pub fn campaign(shape: Shape, level: Level, seeds: usize, more: &'static [Judge]) -> Report {
    driven(shape, level, more, |builder| builder.set_iterations(seeds))
}

/// As [`campaign`], with each seed run twice: a seed whose two runs differ is
/// red.
#[must_use]
pub fn campaign_twice(shape: Shape, level: Level, seeds: usize, more: &'static [Judge]) -> Report {
    driven(shape, level, more, |builder| {
        builder.set_iterations(seeds).check_determinism()
    })
}

/// As [`campaign`], for `seeds` that the caller drew, on every core of the machine.
/// Once `budget` has passed no new seed starts, and the report says how many ran.
///
/// # Panics
///
/// As [`run`].
#[must_use]
pub fn campaign_of(
    shape: Shape,
    level: Level,
    seeds: &[u64],
    budget: Option<Duration>,
    more: &'static [Judge],
) -> Report {
    let findings = Findings::default();
    // Each thread of moonpool has a builder and a simulation of its own.
    let build = || {
        let each = findings.clone();
        let workload = move || Box::new(Driver::new(shape, level, more, &each)) as _;
        let builder = level.processes(shape).workload_factory(workload);
        let builder = builder
            .set_debug_seeds(seeds.to_vec())
            .set_iterations(seeds.len());
        match budget {
            Some(budget) => builder.wall_clock_budget(budget),
            None => builder,
        }
    };
    let jobs = moonpool_sim::campaign::cores();
    let report = moonpool_sim::campaign::run(jobs, build).expect("the simulation is configured");
    Report::new(&report, &findings)
}

/// Runs only `seed`, to debug a red seed that a report named.
#[must_use]
pub fn replay(shape: Shape, level: Level, seed: u64, more: &'static [Judge]) -> Report {
    driven(shape, level, more, |builder| {
        builder.set_debug_seeds(vec![seed]).set_iterations(1)
    })
}

/// Runs `seeds` new seeds with a bug, which its judges must catch.
#[must_use]
pub fn campaign_with(planted: Break, runs: (Shape, Level), seeds: usize) -> Report {
    broken(planted, runs, true, |builder| builder.set_iterations(seeds))
}

/// Runs only `seed` of [`campaign_with`], without the bug if not `is_there`.
#[must_use]
pub fn replay_with(planted: Break, runs: (Shape, Level), is_there: bool, seed: u64) -> Report {
    broken(planted, runs, is_there, |builder| {
        builder.set_debug_seeds(vec![seed]).set_iterations(1)
    })
}

fn broken(
    planted: Break,
    (shape, level): (Shape, Level),
    is_there: bool,
    seeds: impl FnOnce(SimulationBuilder) -> SimulationBuilder,
) -> Report {
    let findings = Findings::default();
    let each = findings.clone();
    let driver = move || Driver::new(shape, level, &[], &each).with_break(planted, is_there);
    let workload = move || Box::new(driver()) as _;
    run(
        seeds(level.processes(shape).workload_factory(workload)),
        &findings,
    )
}

fn driven(
    shape: Shape,
    level: Level,
    more: &'static [Judge],
    seeds: impl FnOnce(SimulationBuilder) -> SimulationBuilder,
) -> Report {
    let findings = Findings::default();
    let each = findings.clone();
    let workload = move || Box::new(Driver::new(shape, level, more, &each)) as _;
    run(
        seeds(level.processes(shape).workload_factory(workload)),
        &findings,
    )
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
    Report::new(&report, findings)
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
    /// Each move, with the number of runs that made it.
    pub moves: BTreeMap<&'static str, usize>,
    /// Whether moonpool calls the campaign a failure, also without a red seed.
    failed: bool,
}

impl Report {
    fn new(report: &SimulationReport, findings: &Findings) -> Self {
        let cause = |seed: &u64| {
            let cause = report.failure_causes.get(seed).cloned();
            (*seed, cause.unwrap_or_else(|| "no cause reported".into()))
        };
        Self {
            seeds: report.iterations,
            red: report.seeds_failing.iter().map(cause).collect(),
            measures: findings.worst().unwrap_or_default(),
            moves: findings.moves(),
            failed: report.is_failure(),
        }
    }

    /// The report of both campaigns together.
    #[must_use]
    pub fn and(mut self, other: Self) -> Self {
        for (name, runs) in other.moves {
            *self.moves.entry(name).or_default() += runs;
        }
        self.red.extend(other.red);
        Self {
            seeds: self.seeds + other.seeds,
            red: self.red,
            measures: self.measures.or_worse(other.measures),
            moves: self.moves,
            failed: self.failed || other.failed,
        }
    }

    /// Did a seed run, and was every one green?
    #[must_use]
    pub fn is_green(&self) -> bool {
        self.seeds > 0 && self.red.is_empty() && !self.failed
    }

    /// Those of `moves` that no run made.
    #[must_use]
    pub fn unreached(&self, moves: &[&'static str]) -> Vec<&'static str> {
        let unreached = moves.iter().filter(|it| !self.moves.contains_key(*it));
        unreached.copied().collect()
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} seeds, {} red", self.seeds, self.red.len())?;
        let tree = self.measures.tree;
        let peaks = [
            ("largest held / capacity", self.measures.peak),
            ("in a tree of two levels", tree.held[0]),
            ("in a tree of three levels", tree.held[1]),
            ("largest shortfall below the root", tree.shortfall[0]),
            ("largest shortfall one level lower", tree.shortfall[1]),
        ];
        for (name, peak) in peaks {
            let Some(peak) = peak else { continue };
            let (percent, tenth) = (peak.permille() / 10, peak.permille() % 10);
            write!(f, "\n{name}: {percent}.{tenth} %")?;
            write!(f, " ({} of {})", peak.held, peak.capacity)?;
        }
        if let Some(permille) = self.measures.used {
            write!(f, "\nused on average, in the worst run: ")?;
            write!(f, "{}.{} %", permille / 10, permille % 10)?;
        }
        let times = [
            ("from the last change to fair shares", self.measures.to_fair),
            (
                "from the start of the rounds to fair shares",
                self.measures.in_rounds,
            ),
            ("with two owners that clients ask", self.measures.two_owners),
            ("of a shortfall below the root", tree.longest[0]),
            ("of a shortfall one level lower", tree.longest[1]),
        ];
        for (name, time) in times {
            let Some(time) = time else { continue };
            let millis = time.div_ceil(1_000_000);
            let (seconds, millis) = (millis / 1_000, millis % 1_000);
            write!(f, "\nlongest time {name}: {seconds}.{millis:03} s")?;
        }
        let spreads = [
            ("slowest list that did no harm", self.measures.slowest_safe),
            ("fastest list that did", self.measures.fastest_unsafe),
        ];
        let [below, lower] = self.measures.slowest_below;
        let [harmful, harmful_lower] = self.measures.fastest_below;
        let below = [
            ("slowest list that did no harm below a node", below),
            ("fastest list that did", harmful),
            ("slowest list that did no harm below two nodes", lower),
            ("fastest list that did", harmful_lower),
        ];
        for (name, permille) in spreads.into_iter().chain(below) {
            let Some(permille) = permille else { continue };
            write!(f, "\n{name}: {}.{} % of the ", permille / 10, permille % 10)?;
            write!(f, "safe time")?;
        }
        if let Some(permille) = self.measures.rounding {
            write!(f, "\nrounding allowed in a group: at most ")?;
            write!(f, "{}.{} % of the wants", permille / 10, permille % 10)?;
        }
        for (name, runs) in &self.moves {
            write!(f, "\n{name}: {runs} seeds")?;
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
