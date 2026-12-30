//! Any schedule of polls, responses and time steps.

use super::*;
use crate::testing::Admissions;
use proptest::prelude::*;

#[derive(Clone, Copy, Debug)]
enum Step {
    Wait(u64),
    /// Moves to the time that `next_poll` gives, then polls.
    Poll,
    /// Delivers the response to an earlier request, counted back from the
    /// last one. The same can come several times, or never.
    Respond(usize),
    SendFailed(usize),
    SetWants(u64),
    Acquire(u64),
    /// Waits until the time that `next_available` gives, then acquires.
    AcquireLater(u64),
}

/// What the allocator would answer to one request.
#[derive(Clone, Copy, Debug)]
struct Offer {
    capacity: u64,
    lease_length: NanosDuration,
    refresh_interval: NanosDuration,
    safe_capacity: Option<u64>,
}

fn any_step() -> impl Strategy<Value = Step> {
    prop_oneof![
        4 => prop_oneof![0..2_000_000_000_u64, 0..40_000_000_000_u64].prop_map(Step::Wait),
        3 => Just(Step::Poll),
        3 => prop_oneof![3 => Just(0), 1 => 0..4_usize].prop_map(Step::Respond),
        1 => (0..2_usize).prop_map(Step::SendFailed),
        1 => (0..300_u64).prop_map(Step::SetWants),
        6 => prop_oneof![0..4_u64, 0..200_u64].prop_map(Step::Acquire),
        3 => prop_oneof![0..4_u64, 0..200_u64].prop_map(Step::AcquireLater),
    ]
}

fn any_offer() -> impl Strategy<Value = Offer> {
    (0..200_u64, 1..80_u64, 1..30_u64, any::<Option<u8>>()).prop_map(
        |(capacity, lease_length, refresh_interval, safe_capacity)| Offer {
            capacity,
            lease_length: secs(lease_length),
            refresh_interval: secs(refresh_interval),
            safe_capacity: safe_capacity.map(u64::from),
        },
    )
}

/// Checks I5 for a bucket of one second.
type Record = Admissions<u64, Nanos, fn(u64) -> u64>;

fn record() -> Record {
    Admissions::new(|rate| rate)
}

/// `(L × 0.95 / 1.05)` after `sent`.
fn bound(sent: Nanos, offer: Offer) -> Nanos {
    let usable = u128::from(offer.lease_length.0) * 19 / 21;
    Nanos(sent.0 + u64::try_from(usable).unwrap())
}

/// What the client should be doing, written apart from it.
struct Model<G> {
    /// The fallback limit, from the wants and the last safe capacity.
    fallback: G,
    wants: u64,
    safe_capacity: u64,
    /// The time and the offer of each request, by `seq`.
    requests: Vec<(Nanos, Offer)>,
    /// Whether the last request still waits.
    waiting: bool,
    /// The capacity and the expiry of the last grant applied.
    lease: Option<(u64, Nanos)>,
    in_force: u64,
    /// I5: all that was admitted.
    all: Record,
    /// I4: what was admitted since the last lease ended.
    since: Record,
}

impl<G: Fn(u64, u64) -> u64> Model<G> {
    fn new(now: Nanos, wants: u64, fallback: G) -> Self {
        let mut model = Self {
            fallback,
            wants,
            safe_capacity: 0,
            requests: Vec::new(),
            waiting: false,
            lease: None,
            in_force: 0,
            all: record(),
            since: record(),
        };
        model.set_fallback(now);
        model
    }

    fn set_fallback(&mut self, at: Nanos) {
        self.in_force = (self.fallback)(self.wants, self.safe_capacity);
        self.all.set_rate(at, self.in_force);
        self.since.set_rate(at, self.in_force);
    }

    fn end_lease(&mut self, at: Nanos) {
        self.lease = None;
        self.since = record();
        self.set_fallback(at);
    }

    /// Time passes: the last request can time out and the lease can expire.
    fn advance(&mut self, now: Nanos) {
        if let Some(&(sent, _)) = self.requests.last() {
            self.waiting &= now < sent.saturating_add(secs(5));
        }
        if let Some((_, expiry)) = self.lease.filter(|&(_, expiry)| expiry < now) {
            self.end_lease(expiry);
        }
    }

    /// The response to the last request arrives.
    fn answered(&mut self, now: Nanos) {
        let &(sent, offer) = self.requests.last().unwrap();
        self.waiting = false;
        self.safe_capacity = offer.safe_capacity.unwrap_or(0);
        let expiry = bound(sent, offer);
        if now <= expiry {
            self.lease = Some((offer.capacity, expiry));
            self.in_force = offer.capacity;
            self.all.set_rate(now, offer.capacity);
        } else {
            self.end_lease(now);
        }
    }

    fn set_wants(&mut self, now: Nanos, wants: u64) {
        self.wants = wants;
        if self.lease.is_none() {
            self.set_fallback(now);
        }
    }

    fn admit(&mut self, now: Nanos, n: u64) {
        self.all.admit(now, n);
        if self.lease.is_none() {
            self.since.admit(now, n);
        }
    }

    /// The index of a request, counted back from the last one.
    fn index(&self, back: usize) -> Option<usize> {
        self.requests.len().checked_sub(back + 1)
    }
}

/// Checks `next_available` against `try_acquire`, and returns the time after
/// that: nothing is admitted before the time that it gives, and `n` is
/// admitted then, unless the lease ends first.
fn acquire_later<F: FallbackPolicy<u64>, G: Fn(u64, u64) -> u64>(
    client: &mut Tested<F>,
    model: &mut Model<G>,
    now: Nanos,
    n: u64,
) -> Nanos {
    let next = client.next_available(now, &'t', &'r', n);
    assert_eq!(client.next_available(now, &'t', &'r', n), next);
    // The same limit until then.
    let end = model.lease.map_or(Nanos(u64::MAX), |(_, expiry)| expiry);
    let Some(at) = next.filter(|&at| at <= end) else {
        // Not under this limit: not now, nor at its end.
        for now in [now, end.min(now.saturating_add(secs(100)))] {
            model.advance(now);
            assert!(client.try_acquire(now, &'t', &'r', n).is_err());
        }
        return end.min(now.saturating_add(secs(100)));
    };
    if at > now {
        for before in [now, Nanos(now.0.midpoint(at.0)), Nanos(at.0 - 1)] {
            model.advance(before);
            assert!(client.try_acquire(before, &'t', &'r', n).is_err());
        }
    }
    model.advance(at);
    assert!(
        client.try_acquire(at, &'t', &'r', n).is_ok(),
        "{n} at {at:?}"
    );
    model.admit(at, n);
    at
}

/// Runs the steps beside the model. Returns all that the client answered.
fn run<F: FallbackPolicy<u64>>(
    fallback: F,
    limit: impl Fn(u64, u64) -> u64,
    steps: &[Step],
    offers: &[Offer],
) -> Vec<String> {
    let mut client = client(fallback);
    let mut now = at(1_000);
    client.add(now, 't', 'r', 100);
    let mut model = Model::new(now, 100, limit);
    let mut log = Vec::new();
    for &step in steps {
        match step {
            Step::Wait(nanos) => now.0 += nanos,
            Step::Poll => now = client.next_poll(now).unwrap(),
            _ => {}
        }
        model.advance(now);
        match step {
            Step::Wait(_) | Step::AcquireLater(_) => {}
            Step::Poll => {
                let request = client.poll(now).expect("due at the time of next_poll");
                assert!(!model.waiting, "two requests at a time");
                assert_eq!(request.seq, model.requests.len() as u64);
                let has = model.lease.map(|(capacity, _)| capacity);
                assert_eq!(request.resources[0].has, has);
                let offer = offers[model.requests.len() % offers.len()];
                model.requests.push((now, offer));
                model.waiting = true;
                log.push(format!("{request:?}"));
            }
            Step::Respond(back) => {
                let Some(index) = model.index(back) else {
                    continue;
                };
                let (_, offer) = model.requests[index];
                let mut response = answer(index as u64, offer.capacity);
                response.grants[0].lease_length = offer.lease_length;
                response.grants[0].refresh_interval = offer.refresh_interval;
                response.grants[0].safe_capacity = offer.safe_capacity;
                client.on_response(now, &response);
                if back == 0 && model.waiting {
                    model.answered(now);
                }
            }
            Step::SendFailed(back) => {
                if let Some(index) = model.index(back) {
                    client.on_send_failed(now, index as u64);
                    model.waiting &= back != 0;
                }
            }
            Step::SetWants(wants) => {
                client.set_wants(now, &'t', &'r', wants);
                model.set_wants(now, wants);
            }
            Step::Acquire(n) => {
                let admitted = client.try_acquire(now, &'t', &'r', n).is_ok();
                log.push(format!("{now:?} {n} {admitted}"));
                if admitted {
                    model.admit(now, n);
                }
            }
        }
        if let Step::AcquireLater(n) = step {
            now = acquire_later(&mut client, &mut model, now, n);
            log.push(format!("{now:?} {n}"));
        }
        // I2: exactly the lease of the last grant applied, until its bound.
        let lease = client.lease(now, &'t', &'r');
        assert_eq!(lease.map(|it| (it.capacity, it.expiry)), model.lease);
        log.push(format!("{lease:?} {:?}", client.next_poll(now)));
        // `limit` drops an expired lease, so it must not run after each step.
        if matches!(step, Step::SetWants(_)) {
            assert_eq!(client.rate(now), model.in_force);
        }
    }
    log
}

proptest! {
    /// `docs/design/invariants.md`, I2: without a lease, a pessimistic client
    /// admits nothing, and it has none after the bound of the grant.
    #[test]
    fn a_pessimistic_client_admits_on_a_lease_only(
        steps in prop::collection::vec(any_step(), 1..120),
        offers in prop::collection::vec(any_offer(), 1..10),
    ) {
        run(Pessimistic, |_, _| 0, &steps, &offers);
    }

    /// `docs/design/invariants.md`, I4 and I5.
    #[test]
    fn without_a_lease_the_fallback_bounds_what_is_admitted(
        steps in prop::collection::vec(any_step(), 1..120),
        offers in prop::collection::vec(any_offer(), 1..10),
    ) {
        run(Optimistic, |wants, _| wants, &steps, &offers);
        run(SafeCapacity, |_, safe| safe, &steps, &offers);
    }

    /// `docs/design/invariants.md`, I8.
    #[test]
    fn the_same_calls_give_the_same_answers(
        steps in prop::collection::vec(any_step(), 1..60),
        offers in prop::collection::vec(any_offer(), 1..10),
    ) {
        let once = || run(SafeCapacity, |_, safe| safe, &steps, &offers);
        prop_assert_eq!(once(), once());
    }
}
