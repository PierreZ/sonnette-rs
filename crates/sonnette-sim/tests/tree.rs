//! Campaigns on a tree of allocators.

use sonnette_sim::judge::OF_CAMPAIGNS;
use sonnette_sim::level::Level;
use sonnette_sim::must_reach_on_tree;
use sonnette_sim::system::{campaign, campaign_twice};
use sonnette_sim::workload::Shape;

fn is_green(level: Level, seeds: usize) {
    let report = campaign(Shape::Tree, level, seeds, OF_CAMPAIGNS);
    println!("{level:?}: {report}");
    assert!(report.is_green(), "{report}");
}

#[test]
fn shares_go_down_the_tree() {
    let mut unreached = must_reach_on_tree(Level::Calm);
    // Some need several things at once, so 25 seeds can miss one by chance.
    for _ in 0..6 {
        let report = campaign(Shape::Tree, Level::Calm, 25, OF_CAMPAIGNS);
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
fn the_network_loses_delays_and_splits() {
    is_green(Level::Network, 5);
}

#[test]
fn processes_restart_and_freeze() {
    is_green(Level::Restarts, 5);
}

#[test]
fn clocks_drift() {
    is_green(Level::Clocks, 10);
}

#[test]
fn everything_goes_wrong() {
    is_green(Level::Top, 10);
}

/// Doorman's half an hour (`doc/design.md:783-799`). Its numbers are averages of
/// many runs, so one run proves none of them: they are in
/// `docs/design/tree.md`, "Shortfall".
#[test]
fn the_scenario_of_doorman_runs() {
    let report = campaign(Shape::Doorman { mishaps: true }, Level::Calm, 1, &[]);
    println!("{report}");
    assert!(report.is_green(), "{report}");
    let used = report.measures.used.expect("it is measured");
    assert!(used > 800, "{report}");
}

#[test]
fn a_seed_gives_the_same_run_twice() {
    let report = campaign_twice(Shape::Tree, Level::Top, 3, OF_CAMPAIGNS);
    assert!(report.is_green(), "{report}");
}
