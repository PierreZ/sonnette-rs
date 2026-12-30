//! An allocator that restarts, with and without a storage.
//!
//! With one, the next allocator loads the leases of the first one, and gives a new
//! client its share at once. Without one, it is in learning mode for a whole lease
//! length: the new client gets nothing until then.
//!
//! The storage is in memory here. In a real program it is yours: implement
//! `LeaseStorage` for your database. The clock is a number, and `block_on` stands
//! for your runtime.
//!
//! ```sh
//! cargo run -p sonnette --example stored_leases
//! ```

use sonnette::prelude::*;
use sonnette::{ConfigError, MemoryStorage, StoredAllocator};
use std::error::Error;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake};
use std::thread::{self, Thread};

const RESOURCE: &str = "writes";
const LEASE: u64 = 60;

/// When the allocator restarts, in seconds. The first one has learned by then.
const RESTART: u64 = 100;

type Machine = Client<&'static str, &'static str, &'static str>;
type Storage = MemoryStorage<&'static str, &'static str, &'static str>;
type Stored = StoredAllocator<&'static str, &'static str, &'static str, Storage>;

fn main() -> Result<(), Box<dyn Error>> {
    let with = block_on(run(true))?;
    println!("With a storage, the new machine has its share {with} s after the restart.");
    let without = block_on(run(false))?;
    println!("Without one, {without} s after it: the allocator learns first.");
    assert!(with <= 16 && without > LEASE);
    Ok(())
}

/// Two machines, a restart, and a third machine. Returns how many seconds after the
/// restart the third one has its share.
async fn run(keeps_storage: bool) -> Result<u64, Box<dyn Error>> {
    let mut storage = Storage::new();
    let mut allocator = start(0, storage.clone()).await?;
    let mut machines = vec![
        machine("machine-1", "blog", 0),
        machine("machine-2", "shop", 0),
    ];

    for second in 0..RESTART + 3 * LEASE {
        let now = Nanos::from_secs(second);
        if second == RESTART {
            if !keeps_storage {
                storage = Storage::new();
            }
            // The first allocator is gone, with all that it had in memory.
            allocator = start(second, storage.clone()).await?;
            machines.push(machine("machine-3", "mail", second));
        }
        for machine in &mut machines {
            if let Some(request) = machine.poll(now) {
                // The leases are saved when this returns. On an error, send nothing.
                let response = allocator.on_request(now, &request).await?;
                machine.on_response(now, &response);
            }
        }
        // Saves that learning mode is over, and which leases have expired.
        allocator.on_tick(now).await?;

        // 90 writes per second for three tenants that want more.
        let new = machines.get(2);
        let lease = new.and_then(|it| it.lease(now, &"mail", &RESOURCE));
        if lease.is_some_and(|lease| lease.capacity == 30) {
            return Ok(second - RESTART);
        }
    }
    Err("the new machine never had its share".into())
}

/// A new allocator, which loads what is saved.
async fn start(second: u64, storage: Storage) -> Result<Stored, Box<dyn Error>> {
    let clock = || Nanos::from_secs(second);
    let mut allocator = StoredAllocator::new(clock(), EqualWeights, storage);
    allocator.set_resource(clock(), RESOURCE, config()?);
    allocator.load(clock, &RESOURCE).await?;
    Ok(allocator)
}

fn config() -> Result<ResourceConfig, ConfigError> {
    let (lease, refresh) = (NanosDuration::from_secs(LEASE), NanosDuration::from_secs(5));
    ResourceConfig::new(90, Box::new(FairShare), lease, refresh)
}

fn machine(name: &'static str, tenant: &'static str, second: u64) -> Machine {
    let mut client = Client::new(name, ClientConfig::default());
    client.add(Nanos::from_secs(second), tenant, RESOURCE, 100);
    client
}

/// Runs a future on this thread. A real program has a runtime.
fn block_on<T>(future: impl Future<Output = T>) -> T {
    struct Unpark(Thread);

    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }

    let waker = Arc::new(Unpark(thread::current())).into();
    let mut future = pin!(future);
    loop {
        match future.as_mut().poll(&mut Context::from_waker(&waker)) {
            Poll::Ready(value) => return value,
            Poll::Pending => thread::park(),
        }
    }
}
