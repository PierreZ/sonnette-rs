//! A program can use the library through the names of the facade alone.

use sonnette::prelude::*;
use sonnette::{
    Machine, MachineConfig, MachineReport, Percent, ProportionalShare, TokenBucket, Weights,
};
use std::num::NonZeroU64;

const START: Nanos = Nanos::from_secs(0);

/// The state of a program: at most three identifiers, no other type.
struct Program {
    allocator: Allocator<u64, u64, u64>,
    safe: Client<u64, u64, u64>,
    optimistic: Client<u64, u64, u64, Optimistic>,
    pessimistic: Client<u64, u64, u64, Pessimistic>,
}

fn config() -> ResourceConfig {
    ResourceConfig::new(
        90,
        Box::new(FairShare),
        NanosDuration::from_secs(60),
        NanosDuration::from_secs(16),
    )
    .expect("a valid configuration")
    .with_learning_mode_duration(NanosDuration::from_secs(0))
}

#[test]
fn the_aliases_need_the_identifiers_only() {
    let mut program = Program {
        allocator: Allocator::new(START, EqualWeights),
        safe: Client::new(1, ClientConfig::default()),
        optimistic: Client::new(2, ClientConfig::default().with_fallback(Optimistic)),
        pessimistic: Client::new(3, ClientConfig::default().with_fallback(Pessimistic)),
    };
    program.allocator.set_resource(START, 7, config());
    program.safe.add(START, 1, 7, 30);
    program.optimistic.add(START, 2, 7, 30);
    program.pessimistic.add(START, 3, 7, 30);

    // The messages have names too, for the signatures of a transport.
    let mut send = |request: Option<Request<u64, u64, u64>>| -> Response<u64, u64> {
        let request = request.expect("the first request is due");
        program.allocator.on_request(START, &request)
    };
    let response = send(program.safe.poll(START));
    program.safe.on_response(START, &response);
    let response = send(program.optimistic.poll(START));
    program.optimistic.on_response(START, &response);
    let response = send(program.pessimistic.poll(START));
    program.pessimistic.on_response(START, &response);

    let leases: [Option<sonnette::Lease>; 3] = [
        program.safe.lease(START, &1, &7),
        program.optimistic.lease(START, &2, &7),
        program.pessimistic.lease(START, &3, &7),
    ];
    assert_eq!(leases.map(|l| l.map(|l| l.capacity)), [Some(30); 3]);

    let release: Option<Release<u64, u64, u64>> = program.safe.remove(START, &1, &7);
    let release = release.expect("the client used it");
    program.allocator.on_release(START, &release);
    let status: Option<sonnette::ResourceStatus> = program.allocator.status(START, &7);
    assert_eq!(status.map(|s| (s.leases, s.sum_has)), Some((2, 60)));
}

/// Tenant 1 counts twice.
struct FirstTwice;

impl Weights<u64> for FirstTwice {
    fn weight(&self, tenant: &u64) -> NonZeroU64 {
        NonZeroU64::MIN.saturating_add(u64::from(*tenant == 1))
    }
}

#[test]
fn the_weights_can_be_replaced() {
    let mut allocator: Allocator<u64, u64, u64, FirstTwice> = Allocator::new(START, FirstTwice);
    allocator.set_resource(START, 7, config());
    let mut clients = [1, 2].map(|id| {
        let mut client = Client::new(id, ClientConfig::default());
        client.add(START, id, 7, 90);
        client
    });
    // Three rounds are enough to converge (`docs/design/algorithms.md`).
    let mut now = START;
    for round in 0..3 {
        now = Nanos::from_secs(round * 16);
        for client in &mut clients {
            let request = client.poll(now).expect("a request is due");
            client.on_response(now, &allocator.on_request(now, &request));
        }
    }
    let [first, second] = &clients;
    assert_eq!(first.lease(now, &1, &7).map(|l| l.capacity), Some(60));
    assert_eq!(second.lease(now, &2, &7).map(|l| l.capacity), Some(30));
}

/// What the aliases fix is open in the generic types of `sonnette::core`.
#[test]
fn the_generic_types_are_reachable() {
    type Time = std::time::Duration;

    let start = Time::ZERO;
    let minute = Time::from_mins(1);
    let config = sonnette::core::ResourceConfig::new(
        90_u32,
        Box::new(ProportionalShare),
        minute,
        Time::from_secs(16),
    )
    .expect("a valid configuration")
    .with_learning_mode_duration(Time::ZERO);
    let mut allocator: sonnette::core::Allocator<u64, u64, u64, u32, Time> =
        sonnette::core::Allocator::new(start, EqualWeights);
    allocator.set_resource(start, 7, config);

    let mut client: sonnette::core::Client<u64, u64, u64, u32, Time> =
        sonnette::core::Client::new(1, sonnette::core::ClientConfig::default());
    client.add(start, 1, 7, 90);
    let request = client.poll(start).expect("a request is due");
    client.on_response(start, &allocator.on_request(start, &request));
    assert!(client.try_acquire(Time::from_secs(1), &1, &7, 90).is_ok());
}

/// The configuration of the facade fits the generic client.
#[test]
fn the_limiter_can_be_replaced() {
    let mut allocator = Allocator::new(START, EqualWeights);
    allocator.set_resource(START, 7, config());

    let limiter = TokenBucket::with_window(NanosDuration::from_secs(60));
    let config = ClientConfig::default().with_limiter(limiter);
    let mut client = sonnette::core::Client::new(1, config);
    client.add(START, 1, 7, 90);
    let request = client.poll(START).expect("a request is due");
    client.on_response(START, &allocator.on_request(START, &request));
    // The bucket holds one minute of tokens, not one second.
    assert!(client.try_acquire(Nanos::from_secs(2), &1, &7, 180).is_ok());
}

#[test]
fn a_machine_needs_the_tenants_only() {
    let config = MachineConfig::new(Percent(80), Percent(95)).expect("valid thresholds");
    let mut machine: Machine<u64> = Machine::new(START, config, EqualWeights);
    assert!(machine.try_acquire(Nanos::from_secs(1), &1, 30));
    machine.set_usage(Nanos::from_secs(1), Percent(87));
    let report: MachineReport<u64> = machine.report(Nanos::from_secs(1));
    assert!(report.rebalance && !report.limiting);
    assert_eq!(report.tenants[0].admitted, 30);
}

/// A program can move them to a thread, and share them behind a lock.
#[test]
fn the_state_machines_are_send() {
    fn check<S: Send>() {}
    check::<Allocator<u64, u64, u64>>();
    check::<Client<u64, u64, u64>>();
    check::<sonnette::Machine<u64>>();
    check::<sonnette::Ring<String>>();
    check::<sonnette::Node<u64, u64, u64>>();
    check::<sonnette::RingNode<u64, u64, u64, u64>>();
    check::<Client<u64, u64, u64, Optimistic>>();
    check::<Client<u64, u64, u64, Pessimistic>>();
    check::<sonnette::core::Allocator<String, String, String, u32, std::time::Duration>>();
    check::<sonnette::core::Client<String, String, String, u32, std::time::Duration>>();
}

#[cfg(feature = "testing")]
#[test]
fn the_conformance_suites_are_reachable() {
    sonnette::testing::fallback_policy(&Pessimistic, true, &[0_u64, 1, u64::MAX]);
    sonnette::testing::ring_key(&[("a1", b"a1")]);
}

#[cfg(feature = "serde")]
#[test]
fn the_messages_are_serializable() {
    fn check<M: serde::Serialize + serde::de::DeserializeOwned>() {}
    check::<Request<u64, u64, u64>>();
    check::<Response<u64, u64>>();
    check::<Release<u64, u64, u64>>();
}
