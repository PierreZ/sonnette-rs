//! Six resources on a ring of three allocators, and one of them leaves.
//!
//! Each resource has one owner, which every process finds alone from the same
//! list. When `a2` leaves, only its resources move. The machines keep their
//! leases and go on working, although each process gets the new list at another
//! time. What a move costs is shown by `news`, a tenant that arrives just
//! after it: the new owner is in learning mode, and gives it nothing until it
//! has heard of all the leases that `a2` granted.
//!
//! In a real program each allocator and each machine is a process, and the
//! messages and the lists travel by the means of your choice. Here they are
//! function calls, and the clock is a loop counter.
//!
//! ```sh
//! cargo run -p sonnette --example ring
//! ```

use sonnette::prelude::*;
use sonnette::{ConfigError, Limit, Ring, RingClient, SavedResource};
use std::collections::BTreeMap;
use std::num::NonZeroU16;

type Name = &'static str;

/// Every allocator knows all of them, because it could own any of them.
const RESOURCES: [Name; 6] = ["carts", "events", "orders", "payments", "users", "videos"];
/// Operations per second, for each resource.
const CAPACITY: u64 = 120;
/// In seconds. With these two, every process must have a new list within 32 s
/// of the first one: see `docs/design/ring.md`, "The safe case".
const LEASE: u64 = 60;
const REFRESH: u64 = 10;

/// The allocators get the list without `a2` at this second.
const LEAVE: u64 = 100;
const END: u64 = 240;

/// Each machine, its tenant, the second at which it starts, and the one at which
/// it gets the second list. `news-1` starts with that one.
const MACHINES: [(Name, Name, u64, u64); 4] = [
    ("shop-1", "shop", 0, LEAVE + 4),
    ("shop-2", "shop", 2, LEAVE + 11),
    ("blog-1", "blog", 4, LEAVE + 18),
    ("news-1", "news", LEAVE + 20, LEAVE + 20),
];

type Machine = RingClient<Name, Name, Name, Name, Pessimistic>;

/// The process of an allocator: the library, and the list that it has.
struct Server {
    name: Name,
    ring: Ring<Name>,
    allocator: Allocator<Name, Name, Name>,
}

impl Server {
    /// The very first start: there are no earlier leases to learn about.
    fn first_start(now: Nanos, name: Name, ring: Ring<Name>) -> Result<Self, ConfigError> {
        let mut allocator = Allocator::new(now, EqualWeights);
        for resource in RESOURCES {
            if ring.owner(resource) == Some(&name) {
                let config = config()?.with_learning_mode_duration(NanosDuration::from_secs(0));
                allocator.set_resource(now, resource, config);
            }
        }
        Ok(Self {
            name,
            ring,
            allocator,
        })
    }

    /// What an allocator does with a new list.
    fn set_ring(&mut self, now: Nanos, next: Ring<Name>) -> Result<(), ConfigError> {
        // Lists can arrive late or twice. An old one changes nothing.
        let Some(moves) = self.ring.moves(&next, &self.name, RESOURCES) else {
            return Ok(());
        };
        // First give up, then take over: after a missed list, a resource can be
        // in both.
        for resource in &moves.given_up {
            self.allocator.give_up(resource);
        }
        for resource in moves.gained {
            // Nothing is known of its leases, so this starts learning mode.
            let unknown = SavedResource::default();
            self.allocator.take_over(now, resource, config()?, unknown);
        }
        self.ring = next;
        Ok(())
    }
}

fn main() -> Result<(), ConfigError> {
    // The program makes the lists. The version goes up by exactly one.
    let before = list(1, &["a1", "a2", "a3"]);
    let after = list(2, &["a1", "a3"]);

    println!("            before  after");
    let mut moved = Vec::new();
    for resource in RESOURCES {
        let owners = [&before, &after].map(|ring| *ring.owner(resource).expect("not empty"));
        let [old, new] = owners;
        println!("{resource:<10}  {old:<6}  {new}");
        // Only the resources of the allocator that leaves get another owner.
        assert_eq!(old != new, old == "a2");
        if old != new {
            moved.push(resource);
        }
    }
    let watched = moved[0];

    let start = Nanos::from_secs(0);
    let mut servers = BTreeMap::new();
    for name in ["a1", "a2", "a3"] {
        servers.insert(name, Server::first_start(start, name, before.clone())?);
    }
    let mut machines: Vec<(Name, Machine)> = Vec::new();

    println!("\n{watched}, with {CAPACITY} per second to share:");
    println!("  time  shop-1  shop-2  blog-1  news-1     sum");
    let mut shown = Vec::new();
    for second in 0..END {
        let now = Nanos::from_secs(second);

        // The new list goes to the allocators first, so that the new owners are
        // ready when the machines come.
        if second == LEAVE {
            for server in servers.values_mut() {
                server.set_ring(now, after.clone())?;
            }
            // `a2` has given up all that it had. Now it can stop.
            servers.remove("a2");
            println!("{second:>4} s  the allocators have the new list, and a2 stops");
        }
        for (index, (name, tenant, from, new_list)) in MACHINES.into_iter().enumerate() {
            if second == from {
                let ring = if from < LEAVE { &before } else { &after };
                let config = ClientConfig::default().with_fallback(Pessimistic);
                let mut client = Machine::new(name, config, ring.clone());
                for resource in RESOURCES {
                    client.add(now, tenant, resource, CAPACITY);
                }
                machines.push((tenant, client));
            } else if second == new_list {
                // The leases stay. The client asks the new owners at once, and
                // sends no release to the old one.
                machines[index].1.set_ring(now, after.clone());
            }
        }

        for (_, client) in &mut machines {
            // One request for each allocator, until there is none.
            while let Some((owner, request)) = client.poll(now) {
                if let Some(server) = servers.get_mut(owner) {
                    let response = server.allocator.on_request(now, &request);
                    client.on_response(now, &response);
                } else {
                    // This machine has the old list still, and `a2` is gone.
                    client.on_send_failed(now, request.seq);
                }
            }
        }

        for resource in RESOURCES {
            let limits: Vec<u64> = machines
                .iter_mut()
                .map(|(tenant, client)| limit(client, now, tenant, resource))
                .collect();
            let sum: u64 = limits.iter().sum();
            // Two allocators never give out the same capacity.
            assert!(sum <= CAPACITY, "{sum} of {resource} at {second} s");
            // Until learning mode ends, a resource that moved stays as it was: no
            // machine loses anything, and a new tenant gets nothing.
            let learning = (LEAVE..LEAVE + LEASE).contains(&second);
            if learning && moved.contains(&resource) {
                assert_eq!(limits[..3], [30, 30, 60], "{resource} at {second} s");
                assert!(limits.iter().skip(3).all(|limit| *limit == 0));
            }
            // The other resources did not notice, and `news` has its share.
            if second == LEAVE + LEASE - 1 && !moved.contains(&resource) {
                assert_eq!(limits, [20, 20, 40, 40], "{resource} at {second} s");
            }
            if second == END - 1 {
                assert_eq!(limits, [20, 20, 40, 40], "{resource}");
            }
            if resource == watched && limits != shown {
                print!("{second:>4} s");
                for index in 0..MACHINES.len() {
                    let limit = limits.get(index).map_or("-".to_owned(), u64::to_string);
                    print!("  {limit:>6}");
                }
                println!("  {sum:>6}");
                shown = limits;
            }
        }
    }
    println!("\nno machine lost its lease, and no more than {CAPACITY} was ever out");
    Ok(())
}

/// A list of allocators that are all of the same size.
fn list(version: u64, names: &[Name]) -> Ring<Name> {
    Ring::new(version, names.iter().map(|name| (*name, NonZeroU16::MIN)))
}

/// The same on every allocator that could own the resource.
fn config() -> Result<ResourceConfig, ConfigError> {
    ResourceConfig::new(
        CAPACITY,
        Box::new(FairShare),
        NanosDuration::from_secs(LEASE),
        NanosDuration::from_secs(REFRESH),
    )
}

/// The operations per second that the machine admits now.
fn limit(client: &mut Machine, now: Nanos, tenant: Name, resource: Name) -> u64 {
    match client.limit(now, &tenant, &resource) {
        Some(Limit::Rate(rate)) => rate,
        Some(Limit::Unlimited) => u64::MAX,
        None => 0,
    }
}
