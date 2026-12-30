//! One allocator, two clients, and what each fallback mode does when the
//! allocator stops answering.
//!
//! In a real program each client is on its own machine, and the requests and
//! responses travel over the network of your choice. Here they are function
//! calls, and the clock is a loop counter.
//!
//! ```sh
//! cargo run -p sonnette --example quick_start
//! ```

use sonnette::prelude::*;
use sonnette::{ConfigError, FallbackPolicy, Limit};

const RESOURCE: &str = "writes";

/// The allocator answers no request from this second on.
const SILENT_FROM: u64 = 30;
const END: u64 = 120;

fn main() -> Result<(), ConfigError> {
    // `blog` wants 30 writes per second and `shop` wants 100, out of 100. The
    // fair split is 30 and 70: `blog` gets all that it wants, `shop` the rest.
    let fair = [30, 70];

    // Without a lease: nothing, all that the client wants, or an equal part of
    // the capacity.
    assert_eq!(run("Pessimistic", Pessimistic)?, (fair, [0, 0]));
    assert_eq!(run("Optimistic", Optimistic)?, (fair, [30, 100]));
    assert_eq!(run("SafeCapacity", SafeCapacity)?, (fair, [50, 50]));
    Ok(())
}

/// Two minutes of two clients with one fallback mode. Returns their limits
/// just before the allocator stops answering, and at the end.
fn run<F: FallbackPolicy<u64> + Copy>(
    mode: &str,
    fallback: F,
) -> Result<([u64; 2], [u64; 2]), ConfigError> {
    let start = Nanos::from_secs(0);

    // 100 writes per second to share. A lease lasts 60 s, and a client asks
    // again after 16 s.
    let writes = ResourceConfig::new(
        100,
        Box::new(FairShare),
        NanosDuration::from_secs(60),
        NanosDuration::from_secs(16),
    )?
    // This is the very first allocator, so there are no earlier leases to
    // learn about. Keep the default for one that replaces another.
    .with_learning_mode_duration(NanosDuration::from_secs(0));
    let mut allocator = Allocator::new(start, EqualWeights);
    allocator.set_resource(start, RESOURCE, writes);

    let mut clients =
        [("machine-1", "blog", 30), ("machine-2", "shop", 100)].map(|(machine, tenant, wants)| {
            let config = ClientConfig::default().with_fallback(fallback);
            let mut client = Client::new(machine, config);
            client.add(start, tenant, RESOURCE, wants);
            (tenant, client)
        });

    println!("{mode}: the allocator stops answering at {SILENT_FROM} s");
    println!("  time    blog    shop");
    let mut before = [0; 2];
    let mut shown = None;
    for second in 0..END {
        let now = Nanos::from_secs(second);
        for (_, client) in &mut clients {
            // A client says itself when it is time to ask. A request without
            // an answer fails after a timeout, and the client tries again.
            if let Some(request) = client.poll(now)
                && second < SILENT_FROM
            {
                let response = allocator.on_request(now, &request);
                client.on_response(now, &response);
            }
        }

        // Do as much work as the limit allows. This asks nobody.
        for (tenant, client) in &mut clients {
            while client.try_acquire(now, tenant, &RESOURCE, 1).is_ok() {}
        }

        let limits = clients
            .each_mut()
            .map(|(tenant, client)| limit(client, now, tenant));
        if shown != Some(limits) {
            println!("{second:>4} s  {:>6}  {:>6}", limits[0], limits[1]);
            shown = Some(limits);
        }
        if second < SILENT_FROM {
            before = limits;
        }
    }
    println!();
    Ok((before, shown.unwrap_or_default()))
}

/// The writes per second that the client admits now, with or without a lease.
fn limit<F: FallbackPolicy<u64>>(
    client: &mut Client<&'static str, &'static str, &'static str, F>,
    now: Nanos,
    tenant: &'static str,
) -> u64 {
    match client.limit(now, &tenant, &RESOURCE) {
        Some(Limit::Rate(rate)) => rate,
        Some(Limit::Unlimited) => u64::MAX,
        None => 0,
    }
}
