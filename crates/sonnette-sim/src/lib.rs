#![doc = include_str!("../README.md")]
//!
//! ## The modules
//!
//! - [`allocator`]: the process of the allocator.
//! - [`client`]: the process of a client.
//! - `machine`: the machine under a client, and its usage.
//! - [`event`]: the event stream of a run, in memory outside the processes.
//! - [`level`]: the faults of a campaign.
//! - [`moves`]: what a run did.
//! - `node`: the process of a node of a tree, an allocator with a parent.
//! - [`tree`]: the tree of allocators, and Doorman's own scenario.
//! - [`ring`]: the lists of allocators, and when each process gets them.
//! - [`planted`]: the bugs that are put in on purpose, which a judge must catch.
//! - `quotas`: the client of one allocator, or that of a ring.
//! - [`oracle`]: the ideal shares, by rules written a second time.
//! - [`judge`]: the rules that a run must keep, one judge per invariant.
//! - [`workload`]: the plan of a run, and its driver.
//! - [`storage`]: the storage of the leases, which fails.
//! - [`script`]: the moves that change a run on its way.
//! - [`system`]: the processes together, and the run of many seeds.

pub mod allocator;
pub mod client;
pub mod event;
mod faults;
pub mod judge;
pub mod level;
mod machine;
pub mod moves;
mod node;
pub mod oracle;
pub mod planted;
mod quotas;
pub mod ring;
pub mod script;
pub mod storage;
pub mod system;
pub mod tree;
mod wire;
pub mod workload;

use level::Level;
use workload::Shape;

/// What the seeds of a campaign of [`Shape::Mixed`](workload::Shape) must have
/// done together at `level`: a judge that never sees a situation proves nothing
/// about it.
#[must_use]
pub fn must_reach(level: Level) -> Vec<&'static str> {
    let moves = script::Move::ALL.map(script::Move::name);
    let mut names = Vec::from(moves);
    names.extend([
        event::EARLY,
        event::FORGED,
        event::TOGETHER,
        event::HEAVIEST_DIFFERS,
        event::GROUP,
        event::BESIDE_GROUP,
        event::DOMINANT_DIFFERS,
        moves::SHRINK,
    ]);
    names.extend(event::RESOURCES);
    names.extend([event::USAGE_LOST, event::USAGE_FROZEN, event::REPORTS_STOP]);
    names.extend(moves::MACHINE);
    let network = [
        event::SPLIT,
        event::HEALED,
        event::LONG_SPLIT,
        event::IGNORED,
        moves::REQUEST_LOST,
        moves::RESPONSE_LOST,
        moves::REQUEST_TWICE,
        moves::RESPONSE_LATE,
    ];
    let restarts = [
        moves::RESTARTED,
        moves::RESTARTED_LEARNING,
        moves::GIVEN_BACK,
        moves::NOTHING_NEW,
        moves::LEARNED_TOO_MUCH,
        moves::CLIENT_BACK,
    ];
    if matches!(level, Level::Network | Level::Top) {
        names.extend(network);
        names.push(moves::EXPIRED);
        names.extend(moves::FALLBACKS);
    }
    if matches!(level, Level::Restarts | Level::Top) {
        names.extend(restarts);
        names.extend(moves::STORAGE);
    }
    names
}

/// The same for a campaign of [`Shape::Ring`](workload::Shape).
#[must_use]
pub fn must_reach_on_ring(level: Level) -> Vec<&'static str> {
    let mut names = must_reach(level);
    names.extend(moves::RING);
    without_calm_moves(names, level)
}

/// The same for a campaign of [`Shape::Tree`](workload::Shape).
#[must_use]
pub fn must_reach_on_tree(level: Level) -> Vec<&'static str> {
    let mut names = must_reach(level);
    names.extend(moves::TREE);
    names.retain(|name| !needs_storage(name));
    if matches!(level, Level::Network | Level::Top) {
        names.extend([event::NODE_CUT, moves::NODE_EXPIRED]);
    }
    if matches!(level, Level::Restarts | Level::Top) {
        names.extend(moves::TREE_RESTARTS);
    }
    names
}

/// The same for a campaign of [`Shape::RingTree`](workload::Shape).
#[must_use]
pub fn must_reach_on_ring_tree(level: Level) -> Vec<&'static str> {
    let mut names = must_reach_on_tree(level);
    names.extend(moves::RING);
    names.extend(moves::RING_TREE);
    names.retain(|name| !needs_storage(name));
    without_calm_moves(names, level)
}

/// The judge `move` speaks only about a resource that moves while nothing else happens.
/// With faults that is rare, so only the levels without a window of faults must reach it
/// (`docs/design/simulation.md`, "Moves that a campaign must reach").
fn without_calm_moves(mut names: Vec<&'static str>, level: Level) -> Vec<&'static str> {
    if !level.window().is_zero() {
        names.retain(|name| ![moves::SAFE, moves::SAFE_LATE, moves::SAFE_BELOW].contains(name));
    }
    names
}

/// What a campaign of `shape` must reach at `level`. Nothing for a shape in which
/// no script plays.
#[must_use]
pub fn must_reach_in(shape: Shape, level: Level) -> Vec<&'static str> {
    match shape {
        Shape::Steady | Shape::Doorman { .. } => Vec::new(),
        Shape::Mixed => must_reach(level),
        Shape::Ring => must_reach_on_ring(level),
        Shape::Tree => must_reach_on_tree(level),
        Shape::RingTree => must_reach_on_ring_tree(level),
    }
}

/// The shapes with a tree have no storage.
fn needs_storage(name: &str) -> bool {
    moves::STORAGE.contains(&name) || [moves::TAKEN_OVER, moves::LOST].contains(&name)
}

/// Runs the code of the README at the root of the repository as a doc test. It is
/// here because a published crate cannot read a file outside of its directory.
#[cfg(doctest)]
#[doc = include_str!("../../../README.md")]
struct RootReadme;
