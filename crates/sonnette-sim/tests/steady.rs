//! Campaigns with no fault.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;

use sonnette::{Algorithm, Claim, FairShare, Weights};
use sonnette_sim::event::{
    Event, HEAVIEST_DIFFERS, Key, REPORTS_STOP, RESOURCES, TOGETHER, USAGE_FROZEN, USAGE_LOST, What,
};
use sonnette_sim::level::Level;
use sonnette_sim::moves;
use sonnette_sim::system::{Judge, campaign, campaign_twice};
use sonnette_sim::workload::{Plan, Shape};

const JUDGES: &[Judge] = &[
    Judge {
        name: "fair shares",
        check: fair_shares,
    },
    Judge {
        name: "ten rounds",
        check: ten_rounds,
    },
    Judge {
        name: "every kind",
        check: every_kind,
    },
];

/// What each client holds when the stream ends.
fn held(events: &[Event]) -> BTreeMap<Key, u64> {
    let mut held = BTreeMap::new();
    for event in events {
        match event.what {
            What::ResponseApplied { key, capacity, .. } => {
                held.insert(key, capacity);
            }
            What::LeaseDropped { key } | What::ReleaseSent { key } => {
                held.remove(&key);
            }
            What::ClientBooted { client } => held.retain(|key, _| key.client != client),
            _ => {}
        }
    }
    held
}

/// What `FairShare` gives for `wants`: the capacity between the tenants, then
/// the part of each tenant between its clients.
fn shares(wants: &BTreeMap<Key, u64>, plan: &Plan) -> BTreeMap<Key, u64> {
    let mut shares = BTreeMap::new();
    for (&resource, planned) in &plan.resources {
        let mut tenants: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for (key, wants) in wants.iter().filter(|(key, _)| key.resource == resource) {
            tenants.entry(key.tenant).or_default().push((*key, *wants));
        }
        let claims: Vec<_> = tenants
            .iter()
            .map(|(tenant, clients)| Claim {
                wants: clients.iter().map(|(_, wants)| wants).sum(),
                weight: plan.weights.weight(tenant),
            })
            .collect();
        for (place, clients) in tenants.values().enumerate() {
            let part = FairShare.share(planned.capacity, &claims, place);
            let claims: Vec<_> = clients
                .iter()
                .map(|(_, wants)| Claim {
                    wants: *wants,
                    weight: NonZeroU64::MIN,
                })
                .collect();
            for (place, (key, _)) in clients.iter().enumerate() {
                shares.insert(*key, FairShare.share(part, &claims, place));
            }
        }
    }
    shares
}

/// At the end of the run, each client holds its share.
fn fair_shares(events: &[Event], plan: &Plan) -> Result<(), String> {
    let (held, shares) = (held(events), shares(&plan.demand, plan));
    if held == shares {
        return Ok(());
    }
    Err(format!("held {held:?}, expected {shares:?}"))
}

/// Each client asked ten times or more.
fn ten_rounds(events: &[Event], plan: &Plan) -> Result<(), String> {
    let mut requests: BTreeMap<_, usize> = plan.modes.keys().map(|id| (*id, 0)).collect();
    for event in events {
        if let What::RequestSent { client, .. } = event.what {
            *requests.entry(client).or_default() += 1;
        }
    }
    match requests.iter().find(|(_, count)| **count < 10) {
        Some((client, count)) => Err(format!("client {client} asked {count} times")),
        None => Ok(()),
    }
}

/// The run has each kind of event that needs no fault and no change of demand.
fn every_kind(events: &[Event], plan: &Plan) -> Result<(), String> {
    let kinds: BTreeSet<_> = events.iter().map(|event| event.what.kind()).collect();
    let expected = [
        "allocator booted",
        "resource configured",
        "granted in learning mode",
        "granted",
        "client booted",
        "request sent",
        "response arrived",
        "response applied",
        "fallback entered",
        "admitted on a lease",
        "refused",
        "demand changed",
        "demand seen",
    ];
    // Without a fault, nothing else happens but work under a fallback, and what
    // depends on the plan.
    let mut possible = vec!["admitted on a fallback", TOGETHER, HEAVIEST_DIFFERS];
    // When the run is over, some processes still see it.
    possible.extend(["allocator stopped", "client stopped"]);
    possible.extend(RESOURCES);
    if !plan.machines.is_empty() {
        possible.extend(moves::MACHINE);
        possible.extend([USAGE_LOST, USAGE_FROZEN, REPORTS_STOP]);
        possible.extend(["clock read", "work needs a resource"]);
        possible.extend(["usage measured", "usage given", "load reported"]);
    }
    let expected = BTreeSet::from(expected);
    let mut others = kinds.symmetric_difference(&expected);
    match others.find(|kind| !possible.contains(kind)) {
        Some(kind) => Err(format!("unexpected or missing: {kind}")),
        None => Ok(()),
    }
}

#[test]
fn steady_demand_ends_in_fair_shares() {
    let report = campaign(Shape::Steady, Level::Calm, 20, JUDGES);
    println!("{report}");
    assert!(report.is_green(), "{report}");
    // The judge of the fair shares had enough rounds in every run.
    assert!(report.measures.judged, "{report}");
    assert!(report.measures.to_fair.is_some(), "{report}");
    assert!(report.measures.peak.is_some(), "{report}");
}

#[test]
fn a_seed_gives_the_same_run_twice() {
    let report = campaign_twice(Shape::Steady, Level::Calm, 3, JUDGES);
    assert!(report.is_green(), "{report}");
}
