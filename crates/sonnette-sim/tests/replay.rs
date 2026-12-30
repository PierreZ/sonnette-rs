//! A seed of a campaign on many threads is the same run when it is replayed alone.

use sonnette_sim::event::Event;
use sonnette_sim::level::Level;
use sonnette_sim::system::{Judge, campaign_of, replay};
use sonnette_sim::workload::{Plan, Shape};

/// It refuses every run, and says which one it was.
const STREAM: &[Judge] = &[Judge {
    name: "stream",
    check: stream,
}];

fn stream(events: &[Event], plan: &Plan) -> Result<(), String> {
    let digest = |text: String| {
        let bytes = text.bytes();
        // FNV-1a.
        bytes.fold(0xCBF2_9CE4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3)
        })
    };
    let digests = (digest(format!("{plan:?}")), digest(format!("{events:?}")));
    Err(format!("{} events, {digests:?}", events.len()))
}

#[test]
fn a_red_seed_of_a_campaign_is_red_again() {
    let seeds: Vec<u64> = (0..8).collect();
    let report = campaign_of(Shape::Ring, Level::Top, &seeds, None, STREAM);
    assert_eq!(report.seeds, seeds.len());
    assert!(report.red.keys().eq(&seeds), "{report}");
    for (seed, cause) in &report.red {
        let again = replay(Shape::Ring, Level::Top, *seed, STREAM);
        assert_eq!(again.red.get(seed), Some(cause));
    }
}
