use super::*;
use crate::{
    Duration, Expired, Grant, Nanos, NanosDuration, Optimistic, Pessimistic, ResourceRequest,
};
use core::num::NonZeroU64;

mod machine;
mod properties;
mod ring;

type Tested<F = Pessimistic> = Client<u8, char, char, u64, Nanos, F>;
type Answer = Response<char, char, u64, NanosDuration>;

/// 60 s × 0.95 / 1.05.
const USABLE: u64 = 54_285_714_285;

const fn at(secs: u64) -> Nanos {
    Nanos::from_secs(secs)
}

const fn secs(secs: u64) -> NanosDuration {
    NanosDuration::from_secs(secs)
}

/// The default configuration, but for the fallback.
fn client<F: FallbackPolicy<u64>>(fallback: F) -> Tested<F> {
    Client::new(7, ClientConfig::default().with_fallback(fallback))
}

/// A lease of 60 s to refresh after 16 s, with a safe capacity of 10.
fn grant(tenant: char, resource: char, capacity: u64) -> Grant<char, char, u64, NanosDuration> {
    Grant {
        tenant,
        resource,
        capacity,
        lease_length: secs(60),
        refresh_interval: secs(16),
        safe_capacity: Some(10),
    }
}

fn answer(seq: u64, capacity: u64) -> Answer {
    let grants = vec![grant('t', 'r', capacity)];
    Response { seq, grants }
}

/// Wants 100, asked at 100 s, and was granted 50 at 101 s.
fn granted<F: FallbackPolicy<u64>>(fallback: F) -> Tested<F> {
    let mut client = client(fallback);
    assert!(client.add(at(100), 't', 'r', 100));
    let request = client.poll(at(100)).unwrap();
    client.on_response(at(101), &answer(request.seq, 50));
    client
}

impl<F: FallbackPolicy<u64>> Tested<F> {
    fn rate(&mut self, now: Nanos) -> u64 {
        match self.limit(now, &'t', &'r') {
            Some(Limit::Rate(rate)) => rate,
            other => panic!("expected a rate, got {other:?}"),
        }
    }

    fn expiry(&self, now: Nanos) -> Option<Nanos> {
        self.lease(now, &'t', &'r').map(|lease| lease.expiry)
    }

    /// Takes one unit at a time until refused.
    fn drain(&mut self, now: Nanos) -> u64 {
        let mut admitted = 0;
        while self.try_acquire(now, &'t', &'r', 1).is_ok() {
            admitted += 1;
        }
        admitted
    }

    /// Checks that `poll` returns nothing just before the time that
    /// `next_poll` gives, and a request at that time.
    #[track_caller]
    fn polls_at(&mut self, now: Nanos, expected: Nanos) -> Request<u8, char, char, u64> {
        assert_eq!(self.next_poll(now), Some(expected));
        if now < expected {
            assert_eq!(self.poll(now), None);
            let before = Nanos(expected.0 - 1);
            assert_eq!(self.poll(before), None);
            assert_eq!(self.next_poll(before), Some(expected));
        }
        self.poll(expected).expect("a request is due")
    }
}

#[test]
fn the_first_request_has_no_lease_and_the_next_one_has() {
    let mut client = client(Pessimistic);
    assert_eq!(
        (client.next_poll(at(100)), client.poll(at(100))),
        (None, None)
    );
    client.add(at(100), 't', 'r', 100);
    let entry = |has| ResourceRequest {
        tenant: 't',
        resource: 'r',
        wants: 100,
        has,
        clients: NonZeroU64::MIN,
    };
    let request = |seq, has| Request {
        client: 7,
        seq,
        resources: vec![entry(has)],
    };
    assert_eq!(client.polls_at(at(100), at(100)), request(0, None));
    assert_eq!(client.poll(at(100)), None, "one request at a time");
    client.on_response(at(101), &answer(0, 50));
    // The refresh interval counts from the response.
    assert_eq!(client.polls_at(at(101), at(117)), request(1, Some(50)));
}

#[test]
fn a_request_lists_everything_in_order() {
    let mut client = client(Pessimistic);
    for (tenant, resource) in [('b', 'x'), ('a', 'y'), ('b', 'w'), ('a', 'x')] {
        client.add(at(0), tenant, resource, 1);
    }
    let request = client.poll(at(0)).unwrap();
    let listed = request.resources.iter();
    let listed: Vec<_> = listed.map(|it| (it.tenant, it.resource)).collect();
    assert_eq!(listed, [('a', 'x'), ('a', 'y'), ('b', 'w'), ('b', 'x')]);
}

#[test]
fn the_lease_counts_from_the_request_and_is_shortened() {
    for arrival in [100, 101, 104] {
        let mut client = client(Pessimistic);
        client.add(at(100), 't', 'r', 100);
        let seq = client.poll(at(100)).unwrap().seq;
        client.on_response(at(arrival), &answer(seq, 50));
        let lease = client.lease(at(arrival), &'t', &'r').unwrap();
        assert_eq!(lease.expiry, Nanos(at(100).0 + USABLE));
        assert_eq!(lease.capacity, 50);
        assert_eq!(lease.refresh_interval, secs(16));
    }
}

#[test]
fn the_drift_bound_sets_the_length_of_the_lease() {
    let usable = |ppm| {
        let config: ClientConfig<_, _, _, TokenBucket<u64, Nanos>> = ClientConfig::default();
        config.with_max_clock_drift(ppm).usable(secs(60))
    };
    assert_eq!(usable(50_000), NanosDuration(USABLE));
    assert_eq!(usable(0), secs(60));
    assert_eq!(usable(1_000_000), NanosDuration::ZERO);
    assert_eq!(usable(u32::MAX), NanosDuration::ZERO);
}

/// `docs/design/lease-protocol.md`, "When a lease expires".
#[track_caller]
fn check_expiry<F: FallbackPolicy<u64>>(fallback: F, limit: u64) {
    let mut client = granted(fallback);
    let expiry = Nanos(at(100).0 + USABLE);
    let after = Nanos(expiry.0 + 1);
    // One second of the lease, less one unit for the first nanosecond.
    assert_eq!(client.rate(expiry), 50);
    assert_eq!(client.drain(expiry), 50);
    assert_eq!(client.rate(after), limit);
    assert_eq!(client.expiry(after), None);
    assert_eq!(client.drain(after), 0);
    assert_eq!(client.drain(Nanos(expiry.0 + 1_000_000_000)), limit);
}

#[test]
fn after_the_expiry_each_mode_gives_its_limit() {
    check_expiry(Pessimistic, 0);
    check_expiry(Optimistic, 100);
    check_expiry(SafeCapacity, 10);
}

#[test]
fn the_fallback_counts_from_the_expiry_whenever_the_program_calls() {
    let expiry = Nanos(at(100).0 + USABLE);
    let half_a_second_later = Nanos(expiry.0 + 500_000_000);
    let mut client = granted(Optimistic);
    assert_eq!(client.drain(expiry), 50);
    // 0.5 s at the fallback rate of 100, not at the 50 of the lease.
    assert_eq!(client.drain(half_a_second_later), 50);
}

#[test]
fn without_a_grant_the_fallback_applies() {
    let limits = [
        client(Pessimistic).added(),
        client(Optimistic).added(),
        client(SafeCapacity).added(),
    ];
    assert_eq!(limits, [0, 100, 0]);
}

impl<F: FallbackPolicy<u64>> Tested<F> {
    /// The limit right after something is added.
    fn added(mut self) -> u64 {
        self.add(at(0), 't', 'r', 100);
        self.rate(at(0))
    }
}

#[test]
fn an_optimistic_fallback_follows_the_demand_and_a_lease_does_not() {
    let mut client = granted(Optimistic);
    client.set_wants(at(102), &'t', &'r', 30);
    assert_eq!(client.rate(at(102)), 50);
    assert_eq!(client.rate(at(160)), 30);
    client.set_wants(at(161), &'t', &'r', 40);
    assert_eq!(client.rate(at(161)), 40);
}

#[test]
fn a_fallback_can_lift_the_limit() {
    struct Off;
    impl FallbackPolicy<u64> for Off {
        fn limit(&self, _: &Expired<u64>) -> Limit<u64> {
            Limit::Unlimited
        }
    }
    let mut client = granted(Off);
    assert!(client.try_acquire(at(102), &'t', &'r', 1_000).is_err());
    assert!(client.try_acquire(at(160), &'t', &'r', 1_000).is_ok());
    assert_eq!(client.limit(at(160), &'t', &'r'), Some(Limit::Unlimited));
}

#[test]
fn an_old_or_doubled_response_changes_nothing() {
    let mut client = granted(Pessimistic);
    let expiry = client.expiry(at(101));
    let mut unchanged = |now, seq| {
        let next = client.next_poll(now);
        client.on_response(now, &answer(seq, 1_000));
        assert_eq!(client.rate(now), 50);
        assert_eq!(client.expiry(now), expiry);
        assert_eq!(client.next_poll(now), next);
    };
    unchanged(at(102), 0);
    unchanged(at(102), 1);
    // While the next request waits.
    let seq = client.poll(at(117)).unwrap().seq;
    assert_eq!(seq, 1);
    client.on_response(at(118), &answer(0, 1_000));
    assert_eq!(client.rate(at(118)), 50);
    client.on_response(at(118), &answer(1, 60));
    assert_eq!(client.rate(at(118)), 60);
}

#[test]
fn a_request_without_a_response_fails_and_backs_off() {
    let mut client = client(Pessimistic);
    client.add(at(100), 't', 'r', 100);
    // Sent at 100 s; each wait is the timeout of 5 s and then the backoff.
    let first = client.polls_at(at(100), at(100));
    let second = client.polls_at(at(100), at(106));
    let third = client.polls_at(at(106), Nanos::from_millis(112_300));
    assert_eq!([first.seq, second.seq, third.seq], [0, 1, 2]);
    // A response resets it: the refresh interval, then 1 s again.
    client.on_response(at(113), &answer(2, 50));
    client.polls_at(at(113), at(129));
    client.polls_at(at(129), at(135));
}

#[test]
fn the_retry_does_not_depend_on_when_the_program_calls() {
    let mut client = client(Pessimistic);
    client.add(at(100), 't', 'r', 100);
    client.poll(at(100));
    // Failed at 105 s, so due since 106 s.
    assert_eq!(client.next_poll(at(200)), Some(at(200)));
    assert!(client.poll(at(200)).is_some());
}

#[test]
fn a_response_after_the_timeout_is_ignored() {
    let mut client = client(Pessimistic);
    client.add(at(100), 't', 'r', 100);
    client.poll(at(100));
    client.on_response(at(105), &answer(0, 50));
    assert_eq!(client.rate(at(105)), 0);
    client.polls_at(at(105), at(106));
}

#[test]
fn a_reported_failure_counts_at_once_and_once() {
    let mut client = client(Pessimistic);
    client.add(at(100), 't', 'r', 100);
    client.poll(at(100));
    client.on_send_failed(at(101), 9);
    assert_eq!(client.next_poll(at(101)), Some(at(106)));
    client.on_send_failed(at(101), 0);
    client.on_send_failed(at(101), 0);
    // The response of a request that was given up is not applied.
    client.on_response(at(101), &answer(0, 50));
    assert_eq!(client.rate(at(101)), 0);
    client.polls_at(at(101), at(102));
    client.on_send_failed(at(102), 1);
    client.polls_at(at(102), Nanos::from_millis(103_300));
}

#[test]
fn has_is_absent_once_the_lease_has_expired() {
    let mut client = granted(Pessimistic);
    assert_eq!(client.poll(at(117)).unwrap().resources[0].has, Some(50));
    let late = Nanos(at(100).0 + USABLE);
    assert_eq!(client.poll(late).unwrap().resources[0].has, Some(50));
    client.on_send_failed(late, 2);
    assert_eq!(client.poll(at(200)).unwrap().resources[0].has, None);
}

#[test]
fn remove_returns_the_release_and_stops_listing() {
    let mut client = granted(Pessimistic);
    client.add(at(101), 'u', 'r', 5);
    let release = Release {
        client: 7,
        resources: vec![('t', 'r')],
    };
    assert_eq!(client.remove(at(102), &'t', &'r'), Some(release));
    assert_eq!(client.remove(at(102), &'t', &'r'), None);
    assert_eq!(client.limit(at(102), &'t', &'r'), None);
    assert!(client.try_acquire(at(102), &'t', &'r', 0).is_err());
    let request = client.poll(at(102)).unwrap();
    assert_eq!(request.resources.len(), 1);
    assert_eq!(request.resources[0].tenant, 'u');
    client.remove(at(102), &'u', &'r');
    assert_eq!(client.next_poll(at(102)), None);
    assert_eq!(client.poll(at(200)), None);
}

#[test]
fn a_grant_from_before_a_removal_is_not_used() {
    let mut client = client(Pessimistic);
    client.add(at(100), 't', 'r', 100);
    client.poll(at(100));
    client.remove(at(101), &'t', &'r');
    client.add(at(101), 't', 'r', 100);
    // The release may have freed what this response grants.
    client.on_response(at(102), &answer(0, 50));
    assert_eq!(client.rate(at(102)), 0);
    assert_eq!(client.polls_at(at(102), at(102)).seq, 1);
}

#[test]
fn adding_twice_changes_nothing() {
    let mut client = granted(Pessimistic);
    assert!(!client.add(at(102), 't', 'r', 1));
    assert_eq!(client.rate(at(102)), 50);
    let request = client.polls_at(at(102), at(117));
    assert_eq!(request.resources[0].wants, 100);
}

#[test]
fn an_entry_without_a_grant_keeps_its_lease_until_it_expires() {
    let mut client = granted(Pessimistic);
    let seq = client.poll(at(117)).unwrap().seq;
    let grants = Vec::new();
    client.on_response(at(118), &Response { seq, grants });
    assert_eq!(client.expiry(at(118)), Some(Nanos(at(100).0 + USABLE)));
    assert_eq!(client.rate(at(154)), 50);
    assert_eq!(client.rate(at(155)), 0);
}

#[test]
fn a_lease_that_is_over_on_arrival_replaces_the_old_one() {
    let mut client = granted(SafeCapacity);
    let seq = client.poll(at(117)).unwrap().seq;
    let mut late = answer(seq, 80);
    late.grants[0].lease_length = secs(1);
    late.grants[0].safe_capacity = Some(20);
    client.on_response(at(120), &late);
    assert_eq!(client.expiry(at(120)), None);
    assert_eq!(client.rate(at(120)), 20);
}

#[test]
fn the_next_request_follows_the_policy() {
    // A new resource: at once.
    let mut client = granted(Pessimistic);
    client.add(at(103), 'u', 'r', 1);
    assert_eq!(client.polls_at(at(103), at(103)).resources.len(), 2);
    // The smallest interval of the grants counts.
    let mut short = grant('u', 'r', 1);
    short.refresh_interval = secs(8);
    let grants = vec![grant('t', 'r', 50), short];
    client.on_response(at(103), &Response { seq: 1, grants });
    client.polls_at(at(103), at(111));

    // A demand that doubled: 5 s after the last request.
    let mut client = granted(Pessimistic);
    client.set_wants(at(102), &'t', &'r', 199);
    assert_eq!(client.next_poll(at(102)), Some(at(117)));
    client.set_wants(at(102), &'t', &'r', 200);
    let request = client.polls_at(at(102), at(105));
    assert_eq!(request.resources[0].wants, 200);
}

/// Doorman client.go:380-395: no lease counts as an interval of zero.
#[test]
fn an_entry_without_a_grant_is_asked_for_again_after_the_minimum_interval() {
    let mut client = granted(Pessimistic);
    client.add(at(102), 'u', 'r', 10);
    let seq = client.polls_at(at(102), at(102)).seq;
    let of_t = |seq| answer(seq, 50);
    client.on_response(at(103), &of_t(seq));
    let seq = client.polls_at(at(103), at(108)).seq;
    // For as long as there is none.
    client.on_response(at(108), &of_t(seq));
    let seq = client.polls_at(at(108), at(113)).seq;
    let grants = vec![grant('t', 'r', 50), grant('u', 'r', 10)];
    client.on_response(at(113), &Response { seq, grants });
    let seq = client.polls_at(at(113), at(129)).seq;
    // It has a lease now, which counts without a new grant.
    client.on_response(at(129), &of_t(seq));
    assert_eq!(client.next_poll(at(129)), Some(at(145)));
}

/// A lease that has ended is no lease, and a grant that comes too late is a grant.
#[test]
fn the_next_request_after_a_lease_that_is_over() {
    let mut client = granted(Pessimistic);
    client.add(at(102), 'u', 'r', 10);
    let seq = client.poll(at(102)).unwrap().seq;
    let mut short = grant('u', 'r', 10);
    short.lease_length = secs(20);
    let grants = vec![grant('t', 'r', 50), short.clone()];
    client.on_response(at(102), &Response { seq, grants });
    let seq = client.polls_at(at(102), at(118)).seq;
    // That of `u` ended at 120.
    client.on_response(at(121), &answer(seq, 50));
    let seq = client.polls_at(at(121), at(126)).seq;
    short.lease_length = secs(1);
    let grants = vec![grant('t', 'r', 50), short];
    client.on_response(at(130), &Response { seq, grants });
    assert_eq!(client.lease(at(130), &'u', &'r'), None);
    assert_eq!(client.next_poll(at(130)), Some(at(146)));
}

#[test]
fn something_added_while_a_request_waits_is_asked_for_after_the_answer() {
    let mut client = client(Pessimistic);
    client.add(at(100), 't', 'r', 100);
    client.poll(at(100));
    client.add(at(101), 'u', 'r', 100);
    assert_eq!(client.poll(at(101)), None);
    assert_eq!(client.next_poll(at(101)), Some(at(105)));
    client.on_response(at(102), &answer(0, 50));
    assert_eq!(client.polls_at(at(102), at(102)).resources.len(), 2);
}

#[test]
fn a_time_that_goes_back_is_the_latest_one_seen() {
    let mut client = granted(Pessimistic);
    assert_eq!(client.rate(at(160)), 0);
    assert_eq!(client.rate(at(102)), 0);
    assert!(client.try_acquire(at(102), &'t', &'r', 1).is_err());
    assert_eq!(client.lease(at(102), &'t', &'r'), None);
    assert_eq!(client.next_poll(at(102)), Some(at(160)));
    // The new request counts from 160 s.
    let seq = client.poll(at(102)).unwrap().seq;
    client.on_response(at(102), &answer(seq, 50));
    assert_eq!(client.expiry(at(102)), Some(Nanos(at(160).0 + USABLE)));
}

/// `docs/design/open-questions.md`, OQ-S26.
#[test]
fn a_restarted_client_with_a_new_first_seq_ignores_its_previous_life() {
    let config = ClientConfig::default().with_first_seq(1_000);
    let mut client: Tested<SafeCapacity> = Client::new(7, config);
    client.add(at(100), 't', 'r', 100);
    assert_eq!(client.poll(at(100)).unwrap().seq, 1_000);
    client.on_response(at(101), &answer(0, 50));
    assert_eq!(client.expiry(at(101)), None);
    client.on_response(at(101), &answer(1_000, 50));
    assert!(client.expiry(at(101)).is_some());
}

/// Two resources with a full bucket each: 50 of `r` and 10 of `s`.
fn with_two_resources() -> Tested {
    let mut client = client(Pessimistic);
    client.add(at(100), 't', 'r', 100);
    client.add(at(100), 't', 's', 100);
    client.poll(at(100));
    let grants = vec![grant('t', 'r', 50), grant('t', 's', 10)];
    client.on_response(at(101), &Response { seq: 0, grants });
    client
}

#[test]
fn acquiring_several_resources_is_all_or_nothing() {
    let now = at(110);
    let mut client = with_two_resources();
    assert!(
        client
            .try_acquire_all(now, &'t', &[('r', 50), ('s', 11)])
            .is_err()
    );
    assert!(
        client
            .try_acquire_all(now, &'t', &[('r', 50), ('x', 0)])
            .is_err()
    );
    assert!(client.try_acquire_all(now, &'u', &[('r', 1)]).is_err());
    // Nothing was taken so far.
    assert!(
        client
            .try_acquire_all(now, &'t', &[('r', 50), ('s', 10)])
            .is_ok()
    );
    assert!(client.try_acquire(now, &'t', &'r', 1).is_err());
    assert!(client.try_acquire(now, &'t', &'s', 1).is_err());
    assert!(client.try_acquire_all(now, &'t', &[]).is_ok());
}

#[test]
fn the_amounts_of_a_resource_listed_twice_add_up() {
    let now = at(110);
    let mut client = with_two_resources();
    let twice = [('r', 25), ('s', 1), ('r', 26)];
    assert!(client.try_acquire_all(now, &'t', &twice).is_err());
    assert!(
        client
            .try_acquire_all(now, &'t', &[('r', u64::MAX), ('r', u64::MAX)])
            .is_err()
    );
    let twice = [('r', 25), ('s', 1), ('r', 25)];
    assert!(client.try_acquire_all(now, &'t', &twice).is_ok());
    assert!(client.try_acquire(now, &'t', &'r', 1).is_err());
    assert!(client.try_acquire(now, &'t', &'s', 9).is_ok());
}

#[test]
fn acquiring_several_resources_stops_at_the_expiry() {
    let mut client = with_two_resources();
    assert!(
        client
            .try_acquire_all(at(155), &'t', &[('r', 1), ('s', 1)])
            .is_err()
    );
}

#[test]
fn the_next_time_is_that_of_the_limit_in_force() {
    let mut client = granted(Pessimistic);
    // The bucket is empty at 101 s and gets 50 per second.
    assert_eq!(
        client.next_available(at(101), &'t', &'r', 25),
        Some(Nanos::from_millis(101_500))
    );
    assert_eq!(client.next_available(at(101), &'t', &'r', 51), None);
    assert_eq!(client.next_available(at(101), &'t', &'x', 0), None);
    assert_eq!(client.next_available(at(101), &'x', &'r', 0), None);
    // It took nothing.
    assert_eq!(
        client.next_available(at(102), &'t', &'r', 50),
        Some(at(102))
    );
    assert!(client.try_acquire(at(102), &'t', &'r', 50).is_ok());
    // The lease ends 54.3 s after 100 s, and the fallback admits nothing.
    assert_eq!(client.next_available(at(155), &'t', &'r', 1), None);
}

/// What is available now is so for a caller with an older time (OQ-S12).
#[test]
fn a_time_that_goes_back_is_available_as_it_is() {
    let mut client = granted(Pessimistic);
    assert!(client.try_acquire(at(103), &'t', &'r', 51).is_err());
    assert_eq!(
        client.next_available(at(102), &'t', &'r', 50),
        Some(at(102))
    );
    let needs = [('r', 50)];
    assert_eq!(
        client.next_available_all(at(102), &'t', &needs),
        Some(at(102))
    );
    assert!(client.try_acquire(at(102), &'t', &'r', 50).is_ok());
    assert_eq!(
        client.next_available(at(102), &'t', &'r', 50),
        Some(at(104))
    );
}

/// The answer does not look past the expiry (OQ-S28).
#[test]
fn a_lease_that_ends_first_changes_the_next_time() {
    // The fallback gives 100 per second, where the lease gives 50.
    let mut client = granted(Optimistic);
    let end = Nanos(at(100).0 + USABLE);
    assert!(client.try_acquire(end, &'t', &'r', 50).is_ok());
    let said = client.next_available(end, &'t', &'r', 50);
    assert_eq!(said, Some(end.saturating_add(secs(1))));
    let earlier = end.saturating_add(NanosDuration::from_millis(501));
    assert!(client.try_acquire(earlier, &'t', &'r', 50).is_ok());
}

#[test]
fn several_resources_are_available_with_the_last_one() {
    let mut client = with_two_resources();
    let now = at(101);
    let one = |client: &mut Tested, resource, n| client.next_available(now, &'t', &resource, n);
    let slowest = one(&mut client, 'r', 5).max(one(&mut client, 's', 5));
    let needs = [('r', 5), ('s', 5)];
    assert_eq!(client.next_available_all(now, &'t', &needs), slowest);
    let twice = [('r', 2), ('s', 5), ('r', 3)];
    assert_eq!(client.next_available_all(now, &'t', &twice), slowest);
    let slowest = slowest.unwrap();
    assert!(
        client
            .try_acquire_all(Nanos(slowest.0 - 1), &'t', &needs)
            .is_err()
    );
    assert!(client.try_acquire_all(slowest, &'t', &needs).is_ok());

    for never in [
        [('r', 1), ('x', 1)],
        [('r', 1), ('s', u64::MAX)],
        [('r', u64::MAX), ('r', 1)],
    ] {
        assert_eq!(client.next_available_all(now, &'t', &never), None);
    }
    let none = client.next_available_all(now, &'t', &[]);
    assert_eq!(none, Some(now), "as try_acquire_all, which admits nothing");
}
