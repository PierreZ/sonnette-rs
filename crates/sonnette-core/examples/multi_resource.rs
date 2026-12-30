//! Two resources that the same work uses, shared in two ways: each one on its
//! own, then together with Dominant Resource Fairness (DRF).
//!
//! Tenant `events` does many small writes, and `images` does few large ones.
//! Shared apart, each of them holds capacity that it cannot use, because it is
//! short of the other resource. The numbers are those of
//! `docs/design/dimensions.md`, "Writes and bytes".
//!
//! In a real program each client is on its own machine, and the requests and
//! responses travel over the network of your choice. Here they are function
//! calls, and the clock is a loop counter.
//!
//! ```sh
//! cargo run -p sonnette-core --example multi_resource
//! ```

use sonnette_core::{
    Allocator, Client, ClientConfig, ConfigError, Drf, EqualWeights, FairShare, Nanos,
    NanosDuration, ResourceConfig,
};

/// Each resource and its capacity per second: 1 000 writes and 10 MB.
const RESOURCES: [(&str, u64); 2] = [("writes", 1_000), ("bytes", 10_000_000)];

/// Each tenant, the writes per second that it would like to do, and the bytes
/// of one write.
const TENANTS: [(&str, u64, u64); 2] = [("events", 1_000, 2_000), ("images", 400, 25_000)];

/// The writes per second and the bytes per second of a tenant.
type Shares = [u64; 2];

fn main() -> Result<(), ConfigError> {
    let apart = shares(false)?;
    print("Each resource on its own, with FairShare", apart);
    // `events` has bytes for 1 000 writes, and may do 600. `images` may do 400
    // writes, and has bytes for 320.
    assert_eq!(apart, [[600, 2_000_000], [400, 8_000_000]]);

    let together = shares(true)?;
    print("Both together, with Drf", together);
    // Each tenant can do the same part of what it wants, and holds the bytes of
    // its writes, no more.
    assert_eq!(together, [[714, 1_428_000], [286, 7_150_000]]);
    Ok(())
}

/// What each tenant holds once the shares are stable.
fn shares(group: bool) -> Result<[Shares; 2], ConfigError> {
    let start = Nanos::from_secs(0);
    let mut allocator: Allocator<_, _, _, _, _> = Allocator::new(start, EqualWeights);
    for (resource, capacity) in RESOURCES {
        // A lease lasts 60 s, and a client asks again after 16 s.
        let config = ResourceConfig::new(
            capacity,
            Box::new(FairShare),
            NanosDuration::from_secs(60),
            NanosDuration::from_secs(16),
        )?
        // This is the very first allocator, so there are no earlier leases to
        // learn about. Keep the default for one that replaces another.
        .with_learning_mode_duration(NanosDuration::from_secs(0));
        allocator.set_resource(start, resource, config);
    }
    if group {
        // The only difference. `Drf` now decides in place of `FairShare`.
        allocator.set_group(RESOURCES.map(|(resource, _)| resource), Box::new(Drf));
    }

    // A client says what it wants of every resource, in the proportions of its
    // work. DRF needs that to know what goes together.
    let mut clients = TENANTS.map(|(tenant, writes, size)| {
        let mut client: Client<_, _, _, u64, Nanos> = Client::new(tenant, ClientConfig::default());
        client.add(start, tenant, "writes", writes);
        client.add(start, tenant, "bytes", writes * size);
        (tenant, client)
    });

    // The shares are stable after three refreshes of every client.
    let end = 3 * 16;
    for second in 0..=end {
        let now = Nanos::from_secs(second);
        for (_, client) in &mut clients {
            if let Some(request) = client.poll(now) {
                let response = allocator.on_request(now, &request);
                client.on_response(now, &response);
            }
        }
    }

    let now = Nanos::from_secs(end);
    Ok(clients.each_ref().map(|(tenant, client)| {
        RESOURCES.map(|(resource, _)| {
            let lease = client.lease(now, tenant, &resource);
            lease.map_or(0, |lease| lease.capacity)
        })
    }))
}

fn print(title: &str, shares: [Shares; 2]) {
    println!("{title}:");
    println!("  tenant  writes/s    bytes/s  can do");
    for ((tenant, wants, size), [writes, bytes]) in TENANTS.into_iter().zip(shares) {
        // One write needs both, so the scarcer one decides.
        let possible = writes.min(bytes / size);
        let part = 100 * possible / wants;
        println!(
            "  {tenant:<6}  {writes:>8}  {bytes:>9}  {possible} of {wants} writes/s, {part} %"
        );
    }
    println!();
}
