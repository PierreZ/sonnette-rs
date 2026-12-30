//! What a run did, on histories written by hand.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;
use std::time::Duration;

use sonnette::NanosDuration;
use sonnette_sim::event::{Event, Key, Mode, What};
use sonnette_sim::moves::{self, reached};
use sonnette_sim::oracle::Rule;
use sonnette_sim::workload::{Plan, PlannedResource, TenantWeights};

const KEY: Key = Key {
    client: 0,
    tenant: 0,
    resource: 0,
};

const SENT: fn(u64) -> What = |seq| What::RequestSent { client: 0, seq };
const ARRIVED: fn(u64) -> What = |seq| What::ResponseArrived { client: 0, seq };
const CLIENT: What = What::ClientBooted { client: 0 };
const GONE: What = What::ClientStopped { client: 0 };
const DROPPED: What = What::LeaseDropped { key: KEY };

fn granted(seq: u64, has: Option<u64>, capacity: u64, learning: bool) -> What {
    What::Granted {
        key: KEY,
        seq,
        wants: 10,
        has,
        capacity,
        safe_capacity: None,
        learning,
        books: capacity.into(),
    }
}

fn applied(seq: u64, capacity: u64) -> What {
    What::ResponseApplied {
        key: KEY,
        seq,
        capacity,
        expires_in: 1,
    }
}

fn fallback(mode: Mode) -> What {
    let limit = Some(0);
    let key = KEY;
    What::FallbackEntered { key, mode, limit }
}

const CONFIGURED: What = What::ResourceConfigured {
    resource: 0,
    capacity: 100,
    lease_length: 5,
    refresh_interval: 1,
    learning_mode_duration: 5,
};

/// What a run did whose events are one nanosecond apart, after the start of an
/// allocator and a client.
#[track_caller]
fn check(events: &[What], expected: &[&str]) {
    let planned = PlannedResource {
        rule: Rule::FairShare,
        capacity: 100,
        lease_length: NanosDuration(5),
        refresh_interval: NanosDuration(1),
    };
    let plan = Plan {
        resources: BTreeMap::from([(0, planned)]),
        weights: TenantWeights(BTreeMap::from([(0, NonZeroU64::MIN)])),
        modes: BTreeMap::new(),
        demand: BTreeMap::new(),
        script: Vec::new(),
        faults: Duration::ZERO,
    };
    let start = [What::AllocatorBooted, CONFIGURED, CLIENT];
    let events = start.iter().chain(events);
    let events: Vec<_> = (0..)
        .zip(events)
        .map(|(at, what)| Event { at, what: *what })
        .collect();
    let expected: BTreeSet<_> = expected.iter().copied().collect();
    assert_eq!(reached(&events, &plan), expected);
}

#[test]
fn a_message_can_be_lost_doubled_or_late() {
    check(
        &[SENT(0), granted(0, None, 0, true), ARRIVED(0), SENT(1)],
        &[],
    );
    // The last request may still get its answer.
    check(&[SENT(0)], &[]);
    check(&[SENT(0), SENT(1)], &[moves::REQUEST_LOST]);
    let grant = granted(0, None, 0, true);
    check(&[SENT(0), grant, SENT(1)], &[moves::RESPONSE_LOST]);
    check(&[SENT(0), grant, grant], &[moves::REQUEST_TWICE]);
    check(
        &[SENT(0), grant, SENT(1), ARRIVED(0)],
        &[moves::RESPONSE_LATE],
    );
    // A client that is gone does not wait for the answer.
    check(&[SENT(0), GONE, CLIENT, SENT(1)], &[moves::CLIENT_BACK]);
}

#[test]
fn an_allocator_can_restart() {
    let new = granted(0, None, 0, true);
    let back = granted(0, Some(5), 5, true);
    // The first allocator starts in learning mode too.
    check(&[new, back], &[moves::REQUEST_TWICE]);
    let boot = What::AllocatorBooted;
    let wait = What::DemandSeen { key: KEY, wants: 1 };
    let late = [wait, wait, wait, boot, CONFIGURED];
    check(&late, &[moves::RESTARTED]);
    let early = [moves::RESTARTED, moves::RESTARTED_LEARNING];
    check(&[boot, CONFIGURED], &early);
    let with = |more| [early[0], early[1], more];
    // The same request at another allocator did not arrive twice.
    check(&[new, boot, CONFIGURED, new], &with(moves::NOTHING_NEW));
    check(&[boot, CONFIGURED, back], &with(moves::GIVEN_BACK));
}

#[test]
fn learning_mode_can_believe_too_much() {
    let after = granted(1, Some(0), 0, false);
    check(&[granted(0, Some(100), 100, true), after], &[]);
    check(
        &[granted(0, Some(101), 101, true), after],
        &[moves::LEARNED_TOO_MUCH],
    );
}

#[test]
fn a_client_can_hold_more_than_is_booked() {
    let less = granted(1, Some(10), 5, false);
    let first = [granted(0, None, 10, false), applied(0, 10)];
    check(&first, &[]);
    check(&[first[0], first[1], less], &[moves::SHRINK]);
    check(&[first[0], first[1], GONE, less], &[]);
}

#[test]
fn a_fallback_counts_after_a_lease() {
    let modes = [Mode::Pessimistic, Mode::Optimistic, Mode::Safe];
    for (mode, name) in modes.into_iter().zip(moves::FALLBACKS) {
        check(&[fallback(mode)], &[]);
        check(&[DROPPED, fallback(mode)], &[moves::EXPIRED, name]);
    }
}
