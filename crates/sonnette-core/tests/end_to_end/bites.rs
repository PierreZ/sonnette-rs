//! Each check must refuse a history that is wrong.

use crate::checks::{Checks, DRIFT, Granted, Key, LEASE, Mode, SECOND};
use crate::{FAST, SLOW, World};
use sonnette_core::Limit;

const A: Key = (1, 'a');
const B: Key = (2, 'b');

/// All clocks show the time of the world, unless a test says otherwise. The
/// allocator started long ago.
const START: u64 = 10 * LEASE;

fn checks() -> Checks {
    Checks::new(100, 0, 0)
}

fn grant(capacity: u64, at: u64) -> Granted {
    Granted {
        capacity,
        safe_capacity: Some(10),
        at,
    }
}

/// `A` was granted 50 at `START`, in answer to a request of the same moment.
fn granted(mode: Mode) -> Checks {
    let mut checks = checks();
    checks.added(A, START, mode, 80, DRIFT);
    checks.granted(1, A, START, None, grant(50, START));
    checks.applied(1, A, START, START, 50);
    checks
}

#[test]
fn a_right_history_passes() {
    let mut checks = granted(Mode::Safe);
    checks.granted(2, B, START, None, grant(50, START));
    checks.books(START, START, 100, false);
    checks.admitted(A, START + SECOND, START + SECOND, true, 50);
    checks.observed(A, START + 54 * SECOND, true, Limit::Rate(50));
    // 60 s × 0.95 / 1.05 have passed.
    checks.observed(A, START + 55 * SECOND, false, Limit::Rate(10));
    checks.admitted(A, START + 56 * SECOND, START + 56 * SECOND, false, 10);
    checks.books(START + 61 * SECOND, START + 61 * SECOND, 0, false);
}

#[test]
#[should_panic(expected = "I1: (2, 'b') got 51, but the others leave 50")]
fn a_grant_above_what_the_others_leave_is_refused() {
    granted(Mode::Safe).granted(2, B, START, None, grant(51, START));
}

#[test]
#[should_panic(expected = "I1: the books must hold the grants made")]
fn books_that_forget_a_lease_are_refused() {
    granted(Mode::Safe).books(START, START, 0, false);
}

/// Learning mode gave 120 back. That is right at the time, but not for ever.
#[test]
#[should_panic(expected = "I1: 120 is out of 100")]
fn books_above_the_capacity_are_refused_once_settled() {
    let mut checks = checks();
    checks.granted(1, A, LEASE, Some(120), grant(120, LEASE));
    checks.books(LEASE, LEASE, 120, true);
    // The clock of the allocator is stuck, so the lease never expires.
    checks.books(LEASE + 1, LEASE + 1, 120, false);
    checks.books(4 * LEASE, LEASE + 1, 120, false);
}

/// The client's clock is far slower than allowed, so that it still sees a
/// valid lease.
#[test]
#[should_panic(expected = "I2: (1, 'a') used a lease 1 ns after its bound")]
fn a_lease_used_after_its_bound_is_refused() {
    let bound = START + LEASE * 100 / 105;
    let local = START + 30 * SECOND;
    let mut checks = granted(Mode::Safe);
    checks.admitted(A, bound, local, true, 1);
    checks.admitted(A, bound + 1, local, true, 1);
}

#[test]
#[should_panic(expected = "I2: (1, 'a') holds a lease that was never granted")]
fn a_lease_from_nowhere_is_refused() {
    granted(Mode::Safe).applied(2, A, START, START, 50);
}

#[test]
#[should_panic(expected = "I2: (1, 'a') holds another capacity")]
fn a_lease_of_another_capacity_is_refused() {
    granted(Mode::Safe).applied(1, A, START, START, 51);
}

/// A real run this time: a client that takes every clock to be exact, when they
/// are not.
#[test]
#[should_panic(expected = "after its bound")]
fn a_client_that_ignores_the_drift_breaks_the_bound() {
    let mut world = World::new(0, 90, None, FAST);
    world.join_with_clock(1, Mode::Safe, &[('a', 60)], SLOW, 0);
    world.rounds(1);
    world.partition();
    world.run(70);
}

#[test]
#[should_panic(expected = "I4: (1, 'a') used a lease that has expired")]
fn a_lease_used_after_its_expiry_is_refused() {
    let at = START + 55 * SECOND;
    granted(Mode::Safe).admitted(A, at, at, true, 1);
}

#[test]
#[should_panic(expected = "I4: (1, 'a') has no lease and no fallback")]
fn work_admitted_in_the_pessimistic_mode_is_refused() {
    let at = START + 55 * SECOND;
    granted(Mode::Pessimistic).admitted(A, at, at, false, 1);
}

#[test]
#[should_panic(expected = "I4: the limit of (1, 'a')")]
fn a_limit_of_another_mode_is_refused() {
    let at = START + 55 * SECOND;
    granted(Mode::Safe).observed(A, at, false, Limit::Rate(80));
}

#[test]
#[should_panic(expected = "I5: (1, 'a') admitted more than its limit")]
fn more_than_a_burst_and_the_rate_is_refused() {
    let mut checks = granted(Mode::Safe);
    let one_second = START + SECOND;
    checks.admitted(A, one_second, one_second, true, 50);
    checks.admitted(A, one_second + SECOND, one_second + SECOND, true, 50);
    checks.admitted(A, one_second + SECOND, one_second + SECOND, true, 1);
}

#[test]
#[should_panic(expected = "I6: (2, 'b') must get back what it has")]
fn a_new_client_that_gets_capacity_in_learning_mode_is_refused() {
    checks().granted(1, B, LEASE, None, grant(1, LEASE));
}
