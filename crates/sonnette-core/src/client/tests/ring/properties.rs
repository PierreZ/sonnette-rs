//! Any schedule of lists, polls and responses.

use super::*;
use proptest::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

const RESOURCES: [&str; 5] = ["orders", "users", "events", "carts", "logs"];

#[derive(Clone, Copy, Debug)]
enum Step {
    /// In nanoseconds.
    Wait(u64),
    /// Moves to the time that `next_poll` gives, then polls until nothing is due.
    Poll,
    /// Answers an earlier request, counted back from the last one. The same can
    /// be answered several times, or never. A bit for each entry says whether it
    /// gets a grant.
    Respond(usize, u8),
    SendFailed(usize),
    /// A list with a bit for each allocator. Its version is this much above the
    /// last one, or it is an old one.
    List(u8, u64),
    /// Adds or removes one.
    Toggle(usize),
}

fn any_step() -> impl Strategy<Value = Step> {
    prop_oneof![
        4 => prop_oneof![0..2_000_000_000_u64, 0..40_000_000_000_u64].prop_map(Step::Wait),
        4 => Just(Step::Poll),
        6 => (0..6_usize, prop_oneof![3 => Just(u8::MAX), 1 => any::<u8>()])
            .prop_map(|(back, granted)| Step::Respond(back, granted)),
        1 => (0..4_usize).prop_map(Step::SendFailed),
        2 => (0..16_u8, 0..3_u64).prop_map(|(names, above)| Step::List(names, above)),
        1 => (0..RESOURCES.len()).prop_map(Step::Toggle),
    ]
}

/// What a request was, to judge its answer.
struct Sent {
    allocator: &'static str,
    at: Nanos,
    request: Asked,
    /// Whether an answer still counts.
    waiting: bool,
    /// The resources that have not moved nor been removed since.
    counts: BTreeSet<&'static str>,
}

/// The client, and what it should be doing, written apart from it.
struct World {
    client: Tested,
    now: Nanos,
    sent: Vec<Sent>,
    used: BTreeSet<&'static str>,
    /// Capacity and expiry of each lease.
    leases: BTreeMap<&'static str, (u64, Nanos)>,
}

impl World {
    fn new() -> Self {
        Self {
            client: client(&THREE, &RESOURCES),
            now: at(100),
            sent: Vec::new(),
            used: RESOURCES.into(),
            leases: BTreeMap::new(),
        }
    }

    fn owner(&self, resource: &str) -> Option<&'static str> {
        self.client.ring().owner(resource).copied()
    }

    fn index(&self, back: usize) -> Option<usize> {
        self.sent.len().checked_sub(back + 1)
    }

    fn advance(&mut self) {
        for sent in &mut self.sent {
            sent.waiting &= self.now < sent.at.saturating_add(secs(5));
        }
        self.leases.retain(|_, (_, expiry)| self.now <= *expiry);
    }

    fn follow(&mut self, step: Step) {
        match step {
            Step::Wait(nanos) => self.now.0 += nanos,
            Step::Poll => self.now = self.client.next_poll(self.now).unwrap_or(self.now),
            _ => {}
        }
        self.advance();
        match step {
            Step::Wait(_) => {}
            Step::Poll => self.poll(),
            Step::Respond(back, granted) => self.respond(back, granted),
            Step::SendFailed(back) => {
                if let Some(index) = self.index(back) {
                    let sent = &mut self.sent[index];
                    self.client.on_send_failed(self.now, sent.request.seq);
                    sent.waiting = false;
                }
            }
            Step::List(names, above) => self.new_list(names, above),
            Step::Toggle(index) => self.toggle(RESOURCES[index]),
        }
    }

    fn poll(&mut self) {
        let due = self.client.next_poll(self.now) == Some(self.now);
        let requests = self.client.all_due(self.now);
        assert_eq!(due, !requests.is_empty());
        for (allocator, request) in requests {
            // O1: to the owner, with all that it owns and nothing else.
            let listed = listed(&request);
            let expected = self
                .used
                .iter()
                .filter(|it| self.owner(it) == Some(allocator));
            let has = |it: &&'static str| (*it, self.leases.get(*it).map(|lease| lease.0));
            assert_eq!(listed, expected.map(has).collect::<Vec<_>>());
            let mut others = self.sent.iter();
            assert!(!others.any(|it| it.waiting && it.allocator == allocator));
            // A number is used once, whatever the allocator.
            assert_eq!(request.seq, self.sent.len() as u64);
            self.sent.push(Sent {
                allocator,
                at: self.now,
                counts: listed.iter().map(|(resource, _)| *resource).collect(),
                request,
                waiting: true,
            });
        }
    }

    fn respond(&mut self, back: usize, granted: u8) {
        let Some(index) = self.index(back) else {
            return;
        };
        let sent = &mut self.sent[index];
        // Each request has a capacity of its own.
        let capacity = 1 + sent.request.seq;
        let mut response = granting(&sent.request, capacity);
        let mut bits = (0..8).map(|bit| granted & (1 << bit) != 0);
        response.grants.retain(|_| bits.next() == Some(true));
        self.client.on_response(self.now, &response);
        if !std::mem::take(&mut sent.waiting) {
            return;
        }
        // I2: from the time of this very request.
        let expiry = Nanos(sent.at.0 + USABLE);
        for grant in &response.grants {
            if sent.counts.contains(grant.resource) {
                self.leases.insert(grant.resource, (capacity, expiry));
            }
        }
    }

    fn new_list(&mut self, names: u8, above: u64) {
        let names: Vec<_> = (0..4).filter(|bit| names & (1 << bit) != 0).collect();
        let names: Vec<_> = names.into_iter().map(|bit| FOUR[bit]).collect();
        let version = self.client.ring().version() + above;
        let before = RESOURCES.map(|it| self.owner(it));
        assert_eq!(
            self.client.set_ring(self.now, ring(version, &names)),
            above > 0
        );
        let after = RESOURCES.map(|it| self.owner(it));
        for (i, resource) in RESOURCES.into_iter().enumerate() {
            if before[i] != after[i] {
                self.forget(resource);
            }
        }
        for sent in &mut self.sent {
            // Nothing is left there.
            let owns = |it: &&str| self.client.ring().owner(*it) == Some(&sent.allocator);
            sent.waiting &= above == 0 || self.used.iter().any(owns);
        }
    }

    fn forget(&mut self, resource: &str) {
        for sent in &mut self.sent {
            sent.counts.remove(resource);
        }
    }

    fn toggle(&mut self, resource: &'static str) {
        if self.used.insert(resource) {
            assert!(self.client.add(self.now, 't', resource, 100));
            return;
        }
        self.used.remove(resource);
        self.leases.remove(resource);
        self.forget(resource);
        let released = self.client.remove(self.now, &'t', &resource);
        assert_eq!(released.map(|(to, _)| to), self.owner(resource));
    }

    fn check(&mut self) {
        for resource in RESOURCES {
            let lease = self.client.lease(self.now, &'t', &resource);
            let lease = lease.map(|it| (it.capacity, it.expiry));
            assert_eq!(lease, self.leases.get(resource).copied(), "{resource}");
            // Pessimistic: it admits on a lease only.
            let next = self.client.next_available(self.now, &'t', &resource, 1);
            assert_eq!(next.is_some(), lease.is_some());
        }
    }
}

proptest! {
    /// `docs/design/invariants.md`, I2 and O1, with any lists and any messages.
    #[test]
    fn a_lease_is_from_the_answer_of_the_owner_and_ends_in_time(
        steps in prop::collection::vec(any_step(), 1..150),
    ) {
        let mut world = World::new();
        for step in steps {
            world.follow(step);
            world.check();
        }
    }
}
