//! How to wire the library into a program: the loop of the allocator, the loop
//! of a client, and the threads that do the work.
//!
//! Each process of a real deployment is a few threads here, and a message goes
//! through a channel. Put your own transport and your own format in place of
//! the channels. Halfway, another allocator replaces the first one, which
//! takes its leases with it.
//!
//! ```sh
//! cargo run -p sonnette --example service
//! ```

use sonnette::prelude::*;
use sonnette::{ConfigError, DoormanRefresh, Timestamp};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

const RESOURCE: &str = "writes";
/// Writes per second, for all the machines together.
const CAPACITY: u64 = 200;
/// Short, so that the example is. Take a minute in a real program.
const LEASE: Duration = Duration::from_millis(600);
const REFRESH: Duration = Duration::from_millis(150);
/// How long each of the two allocators is the active one.
const TERM: Duration = Duration::from_secs(2);
/// How long the machines work: a little less than the two terms.
const WORK: Duration = Duration::from_millis(3_800);
const WORKERS: usize = 4;

type Machine = Client<&'static str, &'static str, &'static str, Pessimistic>;

/// What arrives at the allocator, with the way back to the sender.
enum ToAllocator {
    Request(
        Request<&'static str, &'static str, &'static str>,
        Sender<ToClient>,
    ),
    Release(Release<&'static str, &'static str, &'static str>),
}

/// What wakes the refresh thread of a client.
enum ToClient {
    Response(Response<&'static str, &'static str>),
    Stop,
}

/// The clock of one process: monotonic, with an origin of its own. No message
/// holds a point in time, so the origins need not agree.
#[derive(Clone, Copy)]
struct Clock(Instant);

impl Clock {
    fn start() -> Self {
        Self(Instant::now())
    }

    fn now(self) -> Nanos {
        self.0.elapsed().into()
    }

    /// The time left until `at`.
    fn until(self, at: Nanos) -> Duration {
        at.saturating_duration_since(self.now()).into()
    }
}

fn main() -> Result<(), ConfigError> {
    let writes =
        || ResourceConfig::new(CAPACITY, Box::new(FairShare), LEASE.into(), REFRESH.into());
    // Only the very first allocator has no earlier leases to learn about.
    let first = writes()?.with_learning_mode_duration(NanosDuration(0));
    let second = writes()?;

    let (network, inbox) = mpsc::channel();
    let begin = Instant::now();
    let allocators = thread::spawn(move || {
        // One after the other: at most one allocator is active for a resource.
        for (name, config) in [("first", first), ("second", second)] {
            run_allocator(name, config, &inbox);
        }
    });
    // Each would like more than the whole capacity.
    let machines = [("machine-1", "blog"), ("machine-2", "shop")].map(|(machine, tenant)| {
        let network = network.clone();
        thread::spawn(move || (tenant, run_machine(machine, tenant, &network)))
    });

    let admitted = machines.map(|machine| machine.join().expect("a machine does not panic"));
    let elapsed = begin.elapsed();
    allocators.join().expect("an allocator does not panic");

    let mut total = 0;
    for (tenant, admitted) in admitted {
        println!("{tenant}: {admitted} writes in {elapsed:.1?}");
        total += admitted;
    }
    assert!(total > 0, "nothing was admitted");
    // The time is measured, so a slow computer gets a larger bound. On top of
    // it comes one burst (a second of the capacity) and, for each allocator, a
    // lease length: the first client to ask gets the whole capacity, and may
    // still use it while the other one gets its share.
    let bound = capacity_during(elapsed + Duration::from_secs(1) + 2 * LEASE);
    assert!(u128::from(total) <= bound, "{total} writes, over {bound}");
    Ok(())
}

fn capacity_during(time: Duration) -> u128 {
    u128::from(CAPACITY) * time.as_millis() / 1000
}

/// The active allocator for one term. It starts empty: never keep the value of
/// an earlier term.
fn run_allocator(name: &str, config: ResourceConfig, inbox: &Receiver<ToAllocator>) {
    let clock = Clock::start();
    let mut allocator = Allocator::new(clock.now(), EqualWeights);
    allocator.set_resource(clock.now(), RESOURCE, config);

    let end = Nanos::from(TERM);
    while clock.now() < end {
        match inbox.recv_timeout(clock.until(end)) {
            Ok(ToAllocator::Request(request, back)) => {
                let response = allocator.on_request(clock.now(), &request);
                // The client asks again if this one is lost.
                let _ = back.send(ToClient::Response(response));
            }
            Ok(ToAllocator::Release(release)) => allocator.on_release(clock.now(), &release),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
        }
    }

    // The second one ends after the machines have given everything back.
    println!("{name} allocator, the leases at the end of its term:");
    allocator.for_each_lease(clock.now(), &RESOURCE, |tenant, machine, lease| {
        let (has, wants) = (lease.has, lease.wants);
        println!("  {tenant} on {machine} has {has} and wants {wants}");
    });
    let status = allocator.status(clock.now(), &RESOURCE);
    if status.is_some_and(|status| status.leases == 0) {
        println!("  none");
    }
}

/// One machine that works for one tenant. Returns how much it admitted.
fn run_machine(machine: &'static str, tenant: &'static str, network: &Sender<ToAllocator>) -> u64 {
    let clock = Clock::start();
    // The default timing is for leases of a minute.
    let refresh = DoormanRefresh::default()
        .with_minimum_interval(REFRESH.into())
        .with_backoff(REFRESH.into(), 130, LEASE.into());
    // A machine that restarts under the same name also needs `with_first_seq`.
    let config = ClientConfig::default()
        .with_fallback(Pessimistic)
        .with_refresh(refresh)
        .with_request_timeout(REFRESH.into());
    let mut client = Machine::new(machine, config);
    client.add(clock.now(), tenant, RESOURCE, 5 * CAPACITY);
    let client = Arc::new(Mutex::new(client));

    let (wake, inbox) = mpsc::channel();
    let refresher = thread::spawn({
        let (client, wake, network) = (Arc::clone(&client), wake.clone(), network.clone());
        move || refresh_loop(clock, &client, &network, &wake, &inbox)
    });
    let end = Nanos::from(WORK);
    let workers = [(); WORKERS].map(|()| {
        let client = Arc::clone(&client);
        thread::spawn(move || work(clock, &client, tenant, end))
    });
    let admitted = workers.map(|worker| worker.join().expect("a worker does not panic"));

    let _ = wake.send(ToClient::Stop);
    refresher.join().expect("the refresh thread does not panic");
    // The others get the capacity now, and not when the lease expires.
    let release = lock(&client).remove(clock.now(), &tenant, &RESOURCE);
    if let Some(release) = release {
        let _ = network.send(ToAllocator::Release(release));
    }
    admitted.into_iter().sum()
}

/// Asks for capacity when it is time. The only thread that sends requests.
fn refresh_loop(
    clock: Clock,
    client: &Mutex<Machine>,
    network: &Sender<ToAllocator>,
    back: &Sender<ToClient>,
    inbox: &Receiver<ToClient>,
) {
    loop {
        // Never hold the lock while sending or waiting: the workers need it.
        let request = lock(client).poll(clock.now());
        if let Some(request) = request {
            let seq = request.seq;
            let message = ToAllocator::Request(request, back.clone());
            if network.send(message).is_err() {
                lock(client).on_send_failed(clock.now(), seq);
            }
        }
        // While a request waits, this is the time to try again. Without
        // anything to ask for, any wait will do.
        let next = lock(client).next_poll(clock.now());
        let wait = next.map_or(REFRESH, |next| clock.until(next));
        match inbox.recv_timeout(wait) {
            Ok(ToClient::Response(response)) => {
                lock(client).on_response(clock.now(), &response);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Ok(ToClient::Stop) | Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Does one write after the other, as fast as the client admits them.
fn work(clock: Clock, client: &Mutex<Machine>, tenant: &'static str, end: Nanos) -> u64 {
    let mut admitted = 0;
    while clock.now() < end {
        let next = {
            let mut client = lock(client);
            let now = clock.now();
            if client.try_acquire(now, &tenant, &RESOURCE, 1).is_ok() {
                None
            } else {
                // Never under this limit: look again after the next refresh.
                let later = now.saturating_add(REFRESH.into());
                let next = client.next_available(now, &tenant, &RESOURCE, 1);
                Some(next.unwrap_or(later))
            }
        };
        match next {
            // The write itself goes here, without the lock.
            None => admitted += 1,
            // A server could answer "retry after this time" instead. Another
            // worker may be faster, so this one asks again.
            Some(next) => thread::sleep(clock.until(next.min(end))),
        }
    }
    admitted
}

fn lock(client: &Mutex<Machine>) -> MutexGuard<'_, Machine> {
    client
        .lock()
        .expect("no thread panics while it holds the lock")
}
