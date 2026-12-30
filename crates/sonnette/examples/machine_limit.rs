//! Two limits together: the quota of each tenant, over all machines, and the
//! machine that does the work.
//!
//! `blog` and `shop` are within their quotas, but both landed on the first
//! machine, which cannot do the work of both. The program measures how busy
//! the machine is; sonnette refuses some of the work of the noisy tenant, and
//! tells the balancer, which moves half of it to the second machine.
//!
//! A machine is a queue here, and the clock is a loop counter. In a real
//! program the usage comes from the operating system or from your own work
//! queue, and the balancer is another program that gets the report.
//!
//! ```sh
//! cargo run -p sonnette --example machine_limit
//! ```

use sonnette::prelude::*;
use sonnette::{Machine, MachineConfig, MachineReport, Percent};
use std::error::Error;

type Tenant = &'static str;

const RESOURCE: &str = "writes";
/// Writes per second, for all the machines together.
const CAPACITY: u64 = 1_100;
/// Writes per second that each machine can do. The library does not know it.
const MACHINE_CAN_DO: u64 = 1_000;
/// What arrives per second. The quota of `shop` is what `blog` leaves: 1000.
const BLOG: u64 = 100;
const SHOP: u64 = 1_200;

/// The loop runs this many times per second.
const TICKS: u64 = 100;
/// Seconds between two measures of the usage.
const REPORT_EVERY: u64 = 5;
const END: u64 = 40;

fn main() -> Result<(), Box<dyn Error>> {
    let start = Nanos::from_secs(0);
    let writes = ResourceConfig::new(
        CAPACITY,
        Box::new(FairShare),
        NanosDuration::from_secs(60),
        NanosDuration::from_secs(5),
    )?
    .with_learning_mode_duration(NanosDuration::from_secs(0));
    let mut allocator = Allocator::new(start, EqualWeights);
    allocator.set_resource(start, RESOURCE, writes);

    // Tell the balancer from 80 % on, and limit from 95 % on.
    let limits = MachineConfig::new(Percent(80), Percent(95))?;
    let mut servers = ["machine-1", "machine-2"].map(|name| Server::new(name, start, limits));
    servers[0].takes(start, "blog", BLOG);
    servers[0].takes(start, "shop", SHOP);

    println!("The first machine, in writes per second:");
    println!("          usage    blog    shop   over quota   machine busy");
    let mut balanced = false;
    let mut seen = [Seen::default(); 2];
    for tick in 1..=END * TICKS {
        let now = Nanos::from_millis(tick * 1_000 / TICKS);
        for server in &mut servers {
            if let Some(request) = server.client.poll(now) {
                let response = allocator.on_request(now, &request);
                server.client.on_response(now, &response);
            }
            server.work(now);
        }
        if tick % (REPORT_EVERY * TICKS) != 0 {
            continue;
        }

        for (server, seen) in servers.iter_mut().zip(&mut seen) {
            let usage = server.measure();
            server.machine.set_usage(now, usage);
            *seen = std::mem::take(&mut server.seen).per_second(usage);
        }
        let second = tick / TICKS;
        let first = seen[0];
        println!(
            "{second:>4} s  {:>5} %  {:>6}  {:>6}  {:>11}  {:>13}",
            first.usage.0, first.blog, first.shop, first.over_quota, first.busy
        );
        assert!(first.blog >= BLOG * 9 / 10, "blog pays for shop");

        // A fake balancer: it moves something once.
        if !balanced
            && servers[0].machine.should_rebalance()
            && let Some(tenant) = heaviest(&servers[0].machine.report(now))
        {
            println!("        the balancer moves half of {tenant} to the second machine");
            assert_eq!(tenant, "shop");
            balanced = true;
            let half = SHOP / 2;
            // What a machine wants is the work that it takes.
            for server in &mut servers {
                server.takes(now, tenant, half);
            }
        }
    }

    // Both machines have room. Only the quota of `shop` still refuses, a sixth
    // of what arrives.
    let [first, second] = seen;
    println!("The second machine: {} for shop", second.shop);
    assert!(first.usage < Percent(80) && second.usage < Percent(80));
    assert_eq!(first.busy + second.busy, 0);
    assert_eq!((first.blog, first.shop + second.shop), (BLOG, 1_000));
    assert_eq!(first.over_quota + second.over_quota, SHOP - 1_000);
    Ok(())
}

/// The balancer looks at the tenant that asked the machine for the most.
fn heaviest(report: &MachineReport<Tenant>) -> Option<Tenant> {
    report.tenants.first().map(|load| load.tenant)
}

/// A machine that does the work: the quotas of its tenants, its own limit, and
/// the queue of what it has admitted and not done yet.
struct Server {
    client: Client<&'static str, Tenant, &'static str>,
    machine: Machine<Tenant>,
    /// What arrives here, per second.
    arrivals: Vec<(Tenant, u64)>,
    queue: u64,
    /// Since the last measure.
    done: u64,
    seen: Seen,
}

/// What happened on a server between two measures.
#[derive(Clone, Copy, Default)]
struct Seen {
    usage: Percent,
    blog: u64,
    shop: u64,
    over_quota: u64,
    busy: u64,
}

impl Server {
    fn new(name: &'static str, now: Nanos, limits: MachineConfig) -> Self {
        Self {
            client: Client::new(name, ClientConfig::default()),
            machine: Machine::new(now, limits, EqualWeights),
            arrivals: Vec::new(),
            queue: 0,
            done: 0,
            seen: Seen::default(),
        }
    }

    /// The balancer sends this much work of a tenant here from now on.
    fn takes(&mut self, now: Nanos, tenant: Tenant, rate: u64) {
        self.arrivals.retain(|(other, _)| *other != tenant);
        self.arrivals.push((tenant, rate));
        if !self.client.add(now, tenant, RESOURCE, rate) {
            self.client.set_wants(now, &tenant, &RESOURCE, rate);
        }
    }

    /// One tick: some work arrives, and the machine does what it can.
    fn work(&mut self, now: Nanos) {
        for &(tenant, rate) in &self.arrivals {
            for _ in 0..rate / TICKS {
                // One write takes 1 from the quota, and costs the machine 1.
                let needs = [(RESOURCE, 1)];
                let answer = self
                    .client
                    .try_acquire_on(now, &mut self.machine, 1, &tenant, &needs);
                match answer {
                    Ok(()) if tenant == "blog" => self.seen.blog += 1,
                    Ok(()) => self.seen.shop += 1,
                    // The caller should slow down.
                    Err(Refusal::TenantOverQuota) => self.seen.over_quota += 1,
                    // The caller can try another machine that has this tenant.
                    Err(Refusal::MachineBusy) => self.seen.busy += 1,
                    // A mistake of the program, not of the caller.
                    Err(refusal @ (Refusal::NotInUse | Refusal::TooLarge)) => panic!("{refusal}"),
                }
                self.queue += u64::from(answer.is_ok());
            }
        }
        let done = self.queue.min(MACHINE_CAN_DO / TICKS);
        self.queue -= done;
        self.done += done;
    }

    /// The part of the time that the machine was busy. It stays at 100 % while
    /// work waits in the queue, as it must.
    fn measure(&mut self) -> Percent {
        let done = std::mem::take(&mut self.done);
        let percent = done * 100 / (MACHINE_CAN_DO * REPORT_EVERY);
        Percent(u32::try_from(percent).unwrap_or(u32::MAX))
    }
}

impl Seen {
    fn per_second(self, usage: Percent) -> Self {
        Self {
            usage,
            blog: self.blog / REPORT_EVERY,
            shop: self.shop / REPORT_EVERY,
            over_quota: self.over_quota / REPORT_EVERY,
            busy: self.busy / REPORT_EVERY,
        }
    }
}
