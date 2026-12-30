//! Campaigns with faults, while demand, capacities and weights change too.

use sonnette_sim::judge::OF_CAMPAIGNS;
use sonnette_sim::level::Level;
use sonnette_sim::must_reach;
use sonnette_sim::system::{campaign, campaign_twice};
use sonnette_sim::workload::Shape;

fn is_green(level: Level) {
    let report = campaign(Shape::Mixed, level, 5, OF_CAMPAIGNS);
    println!("{level:?}: {report}");
    assert!(report.is_green(), "{report}");
}

#[test]
fn the_network_loses_delays_and_splits() {
    is_green(Level::Network);
}

#[test]
fn processes_restart_and_freeze() {
    is_green(Level::Restarts);
}

#[test]
fn clocks_drift() {
    is_green(Level::Clocks);
}

#[test]
fn everything_goes_wrong() {
    let mut unreached = must_reach(Level::Top);
    // The rarest moves happen on one seed of five, so 30 seeds can miss one.
    for _ in 0..3 {
        let report = campaign(Shape::Mixed, Level::Top, 30, OF_CAMPAIGNS);
        println!("{report}");
        assert!(report.is_green(), "{report}");
        unreached = report.unreached(&unreached);
        if unreached.is_empty() {
            return;
        }
    }
    panic!("no seed did: {unreached:?}");
}

#[test]
fn a_seed_gives_the_same_run_twice() {
    let report = campaign_twice(Shape::Mixed, Level::Top, 3, OF_CAMPAIGNS);
    assert!(report.is_green(), "{report}");
}
