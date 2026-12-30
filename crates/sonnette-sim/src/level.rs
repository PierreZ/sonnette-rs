//! The fault levels: which faults a campaign has.
//!
//! As the levels of Paros (`crates/sim/journal-sim/src/level.rs`), but each of
//! the first ones has one family of faults, so that a red seed says which one
//! it takes. [`Level::Top`] has them all, and each seed draws its own part of
//! them.

use std::ops::Range;
use std::time::Duration;

use moonpool_sim::{
    Attrition, AttritionScope, Chaos, ChaosConfiguration, ChaosMode, GroupFaults, Pause,
    SimulationBuilder,
};

use crate::allocator::AllocatorProcess;
use crate::client::ClientProcess;
use crate::faults::{Crashes, Splits};
use crate::system::CLIENTS;
use crate::workload::Shape;

/// How long the faults last, from the start of the run. Long enough for some
/// restarts, each with its learning mode.
const WINDOW: Duration = Duration::from_secs(300);

/// After the end of the faults, what they left is over within this time: the
/// last process is up again, and the last datagram has arrived.
pub(crate) const AFTERMATH: Duration = Duration::from_secs(21);

/// How long a process that crashes stays down, in milliseconds. The swarm of
/// moonpool doubles it at most.
const DOWN: Range<usize> = 100..10_000;

/// How much more often than in the profile of moonpool a datagram is lost,
/// doubled or late, and the most of it. A client sends one every few seconds
/// only.
const MORE: f64 = 10.0;
const MOST: f64 = 0.3;

/// The profile of moonpool draws the latest datagram of a seed from a few
/// milliseconds to half a second. This makes it up to 20 s: longer than the
/// request timeout, and than the shortest lease.
const LATER: u32 = 40;

/// The faults of a campaign.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// No fault.
    Calm,
    /// Datagrams that are lost, late, doubled, out of order or damaged, and
    /// splits between the allocator and some clients.
    Network,
    /// Processes that crash, stop or freeze, and a storage of leases that fails.
    Restarts,
    /// A clock for each process, which is up to 5 % too fast or too slow.
    Clocks,
    /// All of these. Each seed draws which ones it has.
    Top,
}

impl Level {
    /// Every level.
    pub const ALL: [Self; 5] = [
        Self::Calm,
        Self::Network,
        Self::Restarts,
        Self::Clocks,
        Self::Top,
    ];

    /// How long the faults last, from the start of the run. Zero for a level
    /// where nothing breaks: a clock that is wrong stays wrong, and the
    /// invariants allow for it.
    #[must_use]
    pub fn window(self) -> Duration {
        match self {
            Self::Calm | Self::Clocks => Duration::ZERO,
            Self::Network | Self::Restarts | Self::Top => WINDOW,
        }
    }

    pub(crate) fn has(self, family: Self) -> bool {
        self == family || self == Self::Top
    }

    /// The allocators of `shape` and three to eight clients, with the faults of
    /// this level and no workload.
    ///
    /// They keep nothing on a disk, so a fault may take any of them at any
    /// time.
    #[must_use]
    pub fn processes(self, shape: Shape) -> SimulationBuilder {
        let mut builder = SimulationBuilder::new()
            .processes(shape.allocators(), || Box::new(AllocatorProcess))
            .faults(GroupFaults::Random)
            .processes(CLIENTS, || Box::new(ClientProcess))
            .faults(GroupFaults::Random);
        if !self.window().is_zero() {
            builder = builder.chaos_duration(self.window());
        }
        // At the top, each seed has a part of the families.
        let (mode, chance) = if self == Self::Top {
            (ChaosMode::Swarm, 0.7)
        } else {
            (ChaosMode::Random, 1.0)
        };
        let mut chaos = Vec::new();
        if self.has(Self::Network) {
            chaos.push(Chaos::Network(ChaosMode::Swarm));
            builder = builder
                .tune_network_chaos(tune)
                .fault_factory(move || Box::new(Splits { chance }));
        }
        if self.has(Self::Restarts) {
            chaos.push(Chaos::Attrition {
                config: attrition(),
                mode,
            });
            let config = Pause {
                // Longer than the shortest lease.
                long_ms: 1_000..30_000,
                ..Pause::new(2)
            };
            chaos.push(Chaos::Pause { config, mode });
            builder = builder.fault_factory(move || Box::new(Crashes { chance }));
        }
        if self.has(Self::Clocks) {
            chaos.push(Chaos::Clocks(ChaosMode::Random));
        }
        builder.enable_chaos(chaos)
    }
}

/// Crashes and clean stops of any process.
fn attrition() -> Attrition {
    Attrition {
        prob_graceful: 0.4,
        prob_crash: 0.6,
        prob_wipe: 0.0,
        recovery_delay_ms: Some(DOWN),
        grace_period_ms: None,
        interval_ms: Some(20_000..90_000),
        scope: AttritionScope::PerProcess,
    }
}

/// It makes no draw, so a family that the seed turned off stays off.
fn tune(chaos: &mut ChaosConfiguration) {
    let datagrams = &mut chaos.datagrams;
    for probability in [
        &mut datagrams.loss_probability,
        &mut datagrams.duplication_probability,
        &mut datagrams.reordering_probability,
    ] {
        *probability = (*probability * MORE).min(MOST);
    }
    datagrams.lateness.end *= LATER;
}
