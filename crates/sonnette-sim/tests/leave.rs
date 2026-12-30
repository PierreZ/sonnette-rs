//! A client that wants nothing any more gives its leases back.

use std::collections::BTreeSet;
use std::time::Duration;

use async_trait::async_trait;
use moonpool_sim::{SimContext, SimulationResult, TimeProvider, Workload};
use sonnette_sim::event::{Event, Registry, What};
use sonnette_sim::level::Level;
use sonnette_sim::system::{Findings, Judge, run};
use sonnette_sim::workload::{Driver, Plan, Shape};

/// The client that stops.
const LEAVER: u64 = 0;

/// The steady workload, after which one client stops.
struct Leave(Driver);

#[async_trait]
impl Workload for Leave {
    fn name(&self) -> &'static str {
        "leave"
    }

    async fn setup(&mut self, ctx: &SimContext) -> SimulationResult<()> {
        self.0.setup(ctx).await
    }

    async fn run(&mut self, ctx: &SimContext) -> SimulationResult<()> {
        self.0.run(ctx).await?;
        let registry = Registry::of(ctx.state());
        for key in registry.demand(LEAVER).into_keys() {
            registry.leave(key, false);
        }
        // The client sees it within half a second.
        let slept = ctx.time().sleep(Duration::from_secs(2)).await;
        Ok(slept.map_err(std::io::Error::other)?)
    }

    async fn check(&mut self, ctx: &SimContext) -> SimulationResult<()> {
        self.0.check(ctx).await
    }
}

/// Each lease of the client is sent back and freed, and nothing else is.
fn all_released(events: &[Event], plan: &Plan) -> Result<(), String> {
    let keys = plan.demand.keys().filter(|key| key.client == LEAVER);
    let expected: BTreeSet<_> = keys.copied().collect();
    let (mut sent, mut freed) = (BTreeSet::new(), BTreeSet::new());
    for event in events {
        match event.what {
            What::ReleaseSent { key } => {
                sent.insert(key);
            }
            What::Freed { key, released, .. } => {
                if !released {
                    return Err(format!("the lease of {key:?} expired"));
                }
                freed.insert(key);
            }
            _ => {}
        }
    }
    if sent == expected && freed == expected {
        return Ok(());
    }
    Err(format!(
        "expected {expected:?}, sent {sent:?}, freed {freed:?}"
    ))
}

const JUDGES: &[Judge] = &[Judge {
    name: "all released",
    check: all_released,
}];

#[test]
fn a_client_that_stops_gives_its_leases_back() {
    let findings = Findings::default();
    let each = findings.clone();
    let builder = Level::Calm
        .processes(Shape::Steady)
        .workload_factory(move || {
            Box::new(Leave(Driver::new(
                Shape::Steady,
                Level::Calm,
                JUDGES,
                &each,
            )))
        })
        .set_iterations(5);
    let report = run(builder, &findings);
    assert!(report.is_green(), "{report}");
}
