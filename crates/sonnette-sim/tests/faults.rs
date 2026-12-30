//! Campaigns with faults, while demand, capacities and weights change too.

mod common;

use common::JUDGES;
use sonnette_sim::level::Level;
use sonnette_sim::must_reach;
use sonnette_sim::system::{campaign, campaign_twice};
use sonnette_sim::workload::Shape;

fn is_green(level: Level) {
    let report = campaign(Shape::Mixed, level, 5, JUDGES);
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
    let report = campaign(Shape::Mixed, Level::Top, 30, JUDGES);
    println!("{report}");
    assert!(report.is_green(), "{report}");
    let unreached = report.unreached(&must_reach(Level::Top));
    assert!(unreached.is_empty(), "no seed did: {unreached:?}\n{report}");
}

#[test]
fn a_seed_gives_the_same_run_twice() {
    let report = campaign_twice(Shape::Mixed, Level::Top, 3, JUDGES);
    assert!(report.is_green(), "{report}");
}
