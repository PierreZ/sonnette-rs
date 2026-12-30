//! Campaigns with demand, capacities and weights that change, and no fault.

mod common;

use common::JUDGES;
use sonnette_sim::level::Level;
use sonnette_sim::must_reach;
use sonnette_sim::system::{campaign, campaign_twice};
use sonnette_sim::workload::Shape;

#[test]
fn shares_follow_every_change() {
    let report = campaign(Shape::Mixed, Level::Calm, 30, JUDGES);
    println!("{report}");
    assert!(report.is_green(), "{report}");
    let unreached = report.unreached(&must_reach(Level::Calm));
    assert!(unreached.is_empty(), "no seed did: {unreached:?}\n{report}");
}

#[test]
fn a_seed_gives_the_same_run_twice() {
    let report = campaign_twice(Shape::Mixed, Level::Calm, 3, JUDGES);
    assert!(report.is_green(), "{report}");
}
