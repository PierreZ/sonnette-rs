//! A storage that is broken on purpose, which a judge must catch.

use sonnette_sim::level::Level;
use sonnette_sim::system::campaign_with_broken_storage;
use sonnette_sim::workload::Shape;

/// It says that its leases are complete, and has lost one.
#[test]
fn a_storage_that_loses_a_lease_is_caught() {
    let report = campaign_with_broken_storage(Shape::Mixed, Level::Restarts, 5);
    assert!(!report.is_green(), "{report}");
    for judge in ["judge books", "judge lease"] {
        let is_red = |cause: &String| cause.contains(judge);
        assert!(report.red.values().any(is_red), "{judge}: {report}");
    }
}
