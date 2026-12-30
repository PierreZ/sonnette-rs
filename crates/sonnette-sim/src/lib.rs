#![doc = include_str!("../README.md")]
//!
//! ## The modules
//!
//! - [`allocator`]: the process of the allocator.
//! - [`client`]: the process of a client.
//! - [`event`]: the event stream of a run, in memory outside the processes.
//! - [`oracle`]: the ideal shares, by rules written a second time.
//! - [`judge`]: the rules that a run must keep, one judge per invariant.
//! - [`workload`]: the plan of a run, and its driver.
//! - [`script`]: the moves that change a run on its way.
//! - [`system`]: the processes together, and the run of many seeds.

pub mod allocator;
pub mod client;
pub mod event;
pub mod judge;
pub mod oracle;
pub mod script;
pub mod system;
mod wire;
pub mod workload;

/// What the seeds of a campaign of [`Shape::Mixed`](workload::Shape) must have
/// done together: a judge that never sees a situation proves nothing about it.
#[must_use]
pub fn must_reach() -> Vec<&'static str> {
    let moves = script::Move::ALL.map(script::Move::name);
    let mut names = Vec::from(moves);
    names.extend([
        event::EARLY,
        event::FORGED,
        event::TOGETHER,
        event::HEAVIEST_DIFFERS,
    ]);
    names.extend(event::RESOURCES);
    names
}
