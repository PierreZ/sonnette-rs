//! What the campaigns share.

use sonnette_sim::event::Event;
use sonnette_sim::judge::Measures;
use sonnette_sim::system::Judge;
use sonnette_sim::tree::convergence;
use sonnette_sim::workload::Plan;

pub const JUDGES: &[Judge] = &[Judge {
    name: "soon",
    check: soon,
}];

/// The judge `fair` had its three rounds at the end of the run, and the shares
/// are fair three refresh intervals after the last change, on the slowest
/// clock. If leases had to expire first, that wait is three lease lengths at
/// most: learning mode, and two until the resource is settled. After faults, a
/// client can also have to wait until it tries again. In a group, the judge must
/// not have allowed much rounding.
fn soon(events: &[Event], plan: &Plan) -> Result<(), String> {
    /// To see the change, and for the messages.
    const MARGIN: u64 = 3_000_000_000;
    /// The request timeout, and the longest wait after a failure.
    const RETRY: u64 = 65_000_000_000;
    let measures = Measures::of(events, plan);
    if !measures.judged {
        return Err("the stable period was too short for the judge `fair`".into());
    }
    // Or it would accept wrong shares of a group.
    if measures.rounding.is_some_and(|permille| permille > 10) {
        return Err("the judge `fair` allows more than 1 % of rounding".into());
    }
    let slowest = |time: u64| time * 100 / 95 + 1;
    let resources = || plan.resources.values();
    let refresh = resources().map(|it| it.refresh_interval.0).max();
    let lease = resources().map(|it| it.lease_length.0).max();
    let is_calm = plan.faults.is_zero() && plan.ring.is_none();
    let retry = if is_calm { 0 } else { RETRY };
    let rounds = if let Some(tree) = &plan.tree {
        let all = resources().map(|it| convergence(it.refresh_interval, tree.depth()));
        all.max().unwrap_or(0) + slowest(retry) + MARGIN
    } else {
        slowest(3 * refresh.unwrap_or(0) + retry) + MARGIN
    };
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
