//! Work that uses two resources at once, and a running allocator that starts to
//! share them together with Dominant Resource Fairness (DRF).
//!
//! Each write takes 1 from the writes per second and its size from the bytes
//! per second, with one call. Tenant `events` does many small writes, and
//! `images` does few large ones. The example counts the writes that they really
//! do. While the resources are shared apart, `events` does 60 % of its work and
//! `images` 80 %. Together, both do 71 %.
//!
//! In a real program each client is on its own machine, and the requests and
//! responses travel over the network of your choice. Here they are function
//! calls, and the clock is a loop counter.
//!
//! ```sh
//! cargo run -p sonnette --example multi_resource
//! ```

use sonnette::prelude::*;
use sonnette::{ConfigError, Drf};

/// Each resource and its capacity per second: 1 000 writes and 10 MB.
const RESOURCES: [(&str, u64); 2] = [("writes", 1_000), ("bytes", 10_000_000)];

/// Each tenant, the writes per second that it would like to do, and the bytes
/// of one write.
const TENANTS: [(&str, u64, u64); 2] = [("events", 1_000, 2_000), ("images", 400, 25_000)];

/// How often a client asks again, in seconds.
const REFRESH: u64 = 16;
/// The two resources are a group from this second on.
const TOGETHER_FROM: u64 = 60;
const END: u64 = 120;

fn main() -> Result<(), ConfigError> {
    let start = Nanos::from_secs(0);
    let mut allocator = Allocator::new(start, EqualWeights);
    for (resource, capacity) in RESOURCES {
        let config = ResourceConfig::new(
            capacity,
            Box::new(FairShare),
            NanosDuration::from_secs(60),
            NanosDuration::from_secs(REFRESH),
        )?
        // This is the very first allocator, so there are no earlier leases to
        // learn about. Keep the default for one that replaces another.
        .with_learning_mode_duration(NanosDuration::from_secs(0));
        allocator.set_resource(start, resource, config);
    }

    // A client says what it wants of both resources, in the proportions of its
    // work.
    let mut clients = TENANTS.map(|(tenant, writes, size)| {
        let config = ClientConfig::default().with_fallback(Pessimistic);
        let mut client = Client::new(tenant, config);
        client.add(start, tenant, "writes", writes);
        client.add(start, tenant, "bytes", writes * size);
        client
    });

    println!("writes done in each second:");
    println!("  time  events  images");
    let mut apart = [0; 2];
    let mut shown = None;
    let mut settled = 0;
    for second in 0..END {
        let now = Nanos::from_secs(second);
        if second == TOGETHER_FROM {
            // The leases stay, and the shares move as the clients ask again.
            println!("  the two resources are now shared together");
            allocator.set_group(["writes", "bytes"], Box::new(Drf));
        }

        for client in &mut clients {
            if let Some(request) = client.poll(now) {
                let response = allocator.on_request(now, &request);
                client.on_response(now, &response);
            }
        }

        // Do as much work as the leases allow. A write that is refused takes
        // nothing, neither from the writes nor from the bytes.
        let mut done = [0; 2];
        for ((client, (tenant, wants, size)), done) in
            clients.iter_mut().zip(TENANTS).zip(&mut done)
        {
            let needs = [("writes", 1), ("bytes", size)];
            while *done < wants && client.try_acquire_all(now, &tenant, &needs).is_ok() {
                *done += 1;
            }
        }

        if shown != Some(done) {
            println!("{second:>4} s  {:>6}  {:>6}", done[0], done[1]);
            shown = Some(done);
            settled = second;
        }
        if second < TOGETHER_FROM {
            apart = done;
        }
    }
    let together = shown.unwrap_or_default();

    println!("\npart of its work that each tenant does:");
    println!("          apart  together");
    for (((tenant, wants, _), apart), together) in TENANTS.into_iter().zip(apart).zip(together) {
        let (apart, together) = (100 * apart / wants, 100 * together / wants);
        println!("  {tenant:<6}  {apart:>3} %     {together:>3} %");
    }

    // `events` was short of writes, and `images` of bytes.
    assert_eq!(apart, [600, 320]);
    // Now the writes are full, and both do 71 % of what they want.
    assert_eq!(together, [714, 286]);
    // Three refreshes are enough.
    assert!(settled <= TOGETHER_FROM + 3 * REFRESH, "{settled} s");
    Ok(())
}
