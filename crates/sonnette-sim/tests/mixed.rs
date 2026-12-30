//! Campaigns with demand, capacities and weights that change, and no fault.

use sonnette_sim::event::Event;
use sonnette_sim::judge::Measures;
use sonnette_sim::must_reach;
use sonnette_sim::system::{Judge, campaign, campaign_twice};
use sonnette_sim::workload::{Plan, Shape};

const JUDGES: &[Judge] = &[Judge {
    name: "soon",
    check: soon,
}];

/// The judge `fair` had its three rounds at the end of the run, and the shares
/// are fair three refresh intervals after the last change, on the slowest
/// clock. If leases had to expire first, that wait is three lease lengths at
/// most: learning mode, and two until the resource is settled.
fn soon(events: &[Event], plan: &Plan) -> Result<(), String> {
    /// To see the change, and for the messages.
    const MARGIN: u64 = 3_000_000_000;
    let measures = Measures::of(events, plan);
    if !measures.judged {
        return Err("the stable period was too short for the judge `fair`".into());
    }
    let slowest = |time: u64| time * 100 / 95 + 1;
    let resources = || plan.resources.values();
    let refresh = resources().map(|it| it.refresh_interval.0).max();
    let lease = resources().map(|it| it.lease_length.0).max();
    let rounds = slowest(3 * refresh.unwrap_or(0)) + MARGIN;
    let wait = slowest(3 * lease.unwrap_or(0));
    let in_rounds = measures.in_rounds.unwrap_or(0);
    let to_fair = measures.to_fair.unwrap_or(0);
    if in_rounds > rounds || to_fair > wait + rounds {
        return Err(format!(
            "fair {to_fair} ns after the last change, and {in_rounds} ns after the start of the rounds"
        ));
    }
    Ok(())
}

#[test]
fn shares_follow_every_change() {
    let report = campaign(Shape::Mixed, 30, JUDGES);
    println!("{report}");
    assert!(report.is_green(), "{report}");
    let unreached = report.unreached(&must_reach());
    assert!(unreached.is_empty(), "no seed did: {unreached:?}\n{report}");
}

#[test]
fn a_seed_gives_the_same_run_twice() {
    let report = campaign_twice(Shape::Mixed, 3, JUDGES);
    assert!(report.is_green(), "{report}");
}
