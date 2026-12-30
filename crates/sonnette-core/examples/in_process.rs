//! One allocator and three clients of two tenants, in one process.
//!
//! In a real program each client is on its own machine, and the requests and
//! responses travel over the network of your choice. Here they are function
//! calls, and the clock is a loop counter.
//!
//! ```sh
//! cargo run -p sonnette-core --example in_process
//! ```

use sonnette_core::{
    Allocator, Client, ClientConfig, ConfigError, EqualWeights, FairShare, Nanos, NanosDuration,
    ResourceConfig,
};

const RESOURCE: &str = "writes";

fn main() -> Result<(), ConfigError> {
    // 90 writes per second to share. A lease lasts 60 s, and a client asks
    // again after 16 s.
    let writes = ResourceConfig::new(
        90,
        Box::new(FairShare),
        NanosDuration::from_secs(60),
        NanosDuration::from_secs(16),
    )?
    // An allocator that replaces another one must first learn who holds what,
    // so by default it grants nothing new for one lease length. This is the
    // very first one: there is nothing to learn.
    .with_learning_mode_duration(NanosDuration::from_secs(0));
    let start = Nanos::from_secs(0);
    let mut allocator: Allocator<_, _, _, _, _> = Allocator::new(start, EqualWeights);
    allocator.set_resource(start, RESOURCE, writes);

    // Each client wants 60 writes per second. Tenant `shop` has two of them.
    let mut clients =
        [("shop-1", "shop"), ("shop-2", "shop"), ("blog-1", "blog")].map(|(name, tenant)| {
            let mut client = Client::new(name, ClientConfig::default());
            client.add(start, tenant, RESOURCE, 60);
            (name, tenant, client)
        });

    println!("time   shop-1  shop-2  blog-1");
    let mut admitted = [0; 3];
    for second in 0..60 {
        let now = Nanos::from_secs(second);

        // Ask for capacity, when a client says that it is time to.
        let mut refreshed = false;
        for (_, _, client) in &mut clients {
            if let Some(request) = client.poll(now) {
                let response = allocator.on_request(now, &request);
                client.on_response(now, &response);
                refreshed = true;
            }
        }
        if refreshed {
            let [a, b, c] = held(&clients, now);
            println!("{second:>3} s  {a:>6}  {b:>6}  {c:>6}");
        }

        // Do as much work as the lease allows. This asks nobody.
        for ((_, tenant, client), admitted) in clients.iter_mut().zip(&mut admitted) {
            while client.try_acquire(now, tenant, &RESOURCE, 1).is_ok() {
                *admitted += 1;
            }
        }
    }

    // The first client to ask took all that it wanted. One refresh later
    // each tenant has half, whatever its number of clients.
    let last = Nanos::from_secs(59);
    assert_eq!(held(&clients, last), [22, 23, 45]);
    for ((name, ..), admitted) in clients.iter().zip(admitted) {
        println!("{name} did {admitted} writes in 60 s");
    }
    Ok(())
}

type Member = (
    &'static str,
    &'static str,
    Client<&'static str, &'static str, &'static str, u64, Nanos>,
);

/// The capacity of the lease of each client, or zero without a lease.
fn held(clients: &[Member; 3], now: Nanos) -> [u64; 3] {
    clients.each_ref().map(|(_, tenant, client)| {
        let lease = client.lease(now, tenant, &RESOURCE);
        lease.map_or(0, |lease| lease.capacity)
    })
}
