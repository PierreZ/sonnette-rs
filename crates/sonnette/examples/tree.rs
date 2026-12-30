//! One resource, two regions: a root allocator, a leaf allocator in each
//! region, and a tenant with machines in both.
//!
//! The tenant gets one share for all its machines, not one per region. When a
//! second tenant arrives, the example shows what a tree costs. The change has
//! to cross two levels. On the way, the root lowers a leaf below what the leaf
//! has given out, and a machine of that leaf gets nothing for a few seconds.
//!
//! In a real program each allocator and each machine is a process, and the
//! messages travel over the network of your choice. Here they are function
//! calls, and the clock is a loop counter.
//!
//! ```sh
//! cargo run -p sonnette --example tree
//! ```

use sonnette::prelude::*;
use sonnette::{ConfigError, Limit, Node, NodeConfig};

const RESOURCE: &str = "writes";
/// Writes per second, for all the machines of all the regions together.
const CAPACITY: u64 = 90;
/// What each machine would like to do.
const WANTS: u64 = 60;
/// The refresh interval that the root gives to the leaves, in seconds. The one
/// that a leaf gives to its clients is half of it: 5 s, the shortest that a
/// client uses by default.
const REFRESH: u64 = 10;

/// `blog` starts to work at this second.
const BLOG_FROM: u64 = 62;
const END: u64 = 180;

/// Each machine, its leaf, its tenant and the second at which it starts.
const MACHINES: [(&str, usize, &str, u64); 4] = [
    ("east-1", 0, "shop", 0),
    ("east-2", 0, "shop", 2),
    ("west-1", 1, "shop", 4),
    ("west-2", 1, "blog", BLOG_FROM),
];

type Machine = Client<&'static str, &'static str, &'static str, Pessimistic>;

fn main() -> Result<(), ConfigError> {
    let start = Nanos::from_secs(0);

    // The root has the capacity and splits it between the tenants.
    let mut root = Allocator::new(start, EqualWeights);
    root.set_resource(start, RESOURCE, config(0)?);

    // A leaf is a client of the root and an allocator for its region. What it
    // may give to a tenant is a lease from the root.
    let mut leaves = ["east", "west"].map(|name| Node::new(start, name, NodeConfig::default()));
    for leaf in &mut leaves {
        leaf.set_resource(start, RESOURCE, config(1)?);
    }

    // A machine does not see the tree: it is a client of its leaf.
    let mut machines = MACHINES.map(|(name, leaf, tenant, from)| {
        let config = ClientConfig::default().with_fallback(Pessimistic);
        (leaf, tenant, from, Machine::new(name, config))
    });

    println!("  time  east-1  east-2  west-1  west-2     sum");
    println!("          shop    shop    shop    blog");
    let mut shown = None;
    let mut settled = 0;
    for second in 0..END {
        let now = Nanos::from_secs(second);
        for (_, tenant, from, client) in &mut machines {
            if second == *from {
                client.add(now, *tenant, RESOURCE, WANTS);
            }
        }

        // The machines ask their leaves. The first answer to a new tenant has no
        // grant, because the leaf has no lease for it yet. The client asks again.
        for (leaf, _, _, client) in &mut machines {
            if let Some(request) = client.poll(now) {
                let response = leaves[*leaf].on_request(now, &request);
                client.on_response(now, &response);
            }
        }
        // The leaves ask the root, with one entry per tenant for all their
        // machines. The messages have the same types.
        for leaf in &mut leaves {
            if let Some(request) = leaf.poll(now) {
                let response = root.on_request(now, &request);
                leaf.on_response(now, &response);
            }
        }

        let limits = machines
            .each_mut()
            .map(|(_, tenant, _, client)| limit(client, now, tenant));
        let sum: u64 = limits.iter().sum();
        if shown != Some(limits) {
            let [a, b, c, d] = limits;
            println!("{second:>4} s  {a:>6}  {b:>6}  {c:>6}  {d:>6}  {sum:>6}");
            shown = Some(limits);
            settled = second;
        }
    }

    println!("\nleases of the leaves at the root:");
    let end = Nanos::from_secs(END);
    root.for_each_lease(end, &RESOURCE, |tenant, leaf, lease| {
        let (has, wants, clients) = (lease.has, lease.wants, lease.clients);
        println!("  {leaf} has {has} for {tenant}, which wants {wants} on {clients} machine(s)");
    });
    let delay = settled - BLOG_FROM;
    println!("\nthe shares were right {delay} s after blog arrived");

    // 45 for each tenant. `shop` is in both regions and has one share, split
    // between its three machines as one allocator for all would do it.
    assert_eq!(shown, Some([15, 15, 15, 45]));
    // Three times the sum of the refresh intervals is enough.
    assert!(delay <= 3 * (REFRESH + REFRESH / 2), "{delay} s");
    Ok(())
}

/// The configuration of an allocator `level` steps below the root: the same on
/// all of them, but for the refresh interval.
fn config(level: u32) -> Result<ResourceConfig, ConfigError> {
    let config = ResourceConfig::new(
        CAPACITY,
        Box::new(FairShare),
        NanosDuration::from_secs(60),
        NanosDuration::from_secs(REFRESH),
    )?
    // This is the very first start, so there are no earlier leases to learn
    // about. Keep the default for an allocator that replaces another.
    .with_learning_mode_duration(NanosDuration::from_secs(0));
    Ok(config.at_level(level))
}

/// The writes per second that the machine admits now.
fn limit(client: &mut Machine, now: Nanos, tenant: &'static str) -> u64 {
    match client.limit(now, &tenant, &RESOURCE) {
        Some(Limit::Rate(rate)) => rate,
        Some(Limit::Unlimited) => u64::MAX,
        None => 0,
    }
}
