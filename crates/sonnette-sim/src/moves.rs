//! What a run did, for the list of what a campaign must reach
//! (`docs/design/simulation.md`, "Moves that a campaign must reach").

use std::collections::{BTreeMap, BTreeSet};

use crate::event::{ClientId, Event, Key, Mode, ResourceId, What};
use crate::workload::Plan;

/// The allocator started again.
pub const RESTARTED: &str = "allocator restarted";
/// It started again while it was in learning mode.
pub const RESTARTED_LEARNING: &str = "allocator restarted in learning mode";
/// After a restart, a client got back what it held.
pub const GIVEN_BACK: &str = "lease given back in learning mode";
/// After a restart, a client that held nothing got zero.
pub const NOTHING_NEW: &str = "zero for a new client in learning mode";
/// Learning mode ended with more in the books than the capacity.
pub const LEARNED_TOO_MUCH: &str = "books above the capacity after learning mode";
/// A lease expired on the clock of its client.
pub const EXPIRED: &str = "lease expired";
/// After that, the client worked under its fallback mode.
pub const FALLBACKS: [&str; 3] = [
    "pessimistic after a lease",
    "optimistic after a lease",
    "safe capacity after a lease",
];
/// A client asked again because its request never arrived.
pub const REQUEST_LOST: &str = "request lost";
/// A client asked again, and the answer to its request never arrived.
pub const RESPONSE_LOST: &str = "response lost";
/// The allocator got the same request two times.
pub const REQUEST_TWICE: &str = "request arrived twice";
/// A response arrived after the next request of the client.
pub const RESPONSE_LATE: &str = "response after the next request";
/// A client held more than the allocator counted for it.
pub const SHRINK: &str = "shrink window";
/// A client started again with the same identifier.
pub const CLIENT_BACK: &str = "client restarted";

/// One request of a client.
struct Asked {
    /// Which start of the client sent it.
    life: u64,
    granted: bool,
    arrived: bool,
}

/// The names of what the run did, those that the stream counts included.
#[must_use]
pub fn reached(events: &[Event], plan: &Plan) -> BTreeSet<&'static str> {
    let mut run = Run::default();
    for event in events {
        run.follow(event, plan);
    }
    run.count_lost();
    run.reached
}

#[derive(Default)]
struct Run {
    reached: BTreeSet<&'static str>,
    boots: u64,
    booted: u64,
    /// The longest learning mode of the allocator.
    learning: u64,
    capacities: BTreeMap<ResourceId, u64>,
    /// The sum of the leases of each resource, and whether the last grant was
    /// in learning mode.
    books: BTreeMap<ResourceId, (u128, bool)>,
    booked: BTreeMap<Key, u64>,
    held: BTreeMap<Key, u64>,
    /// The keys whose lease has expired.
    expired: BTreeSet<Key>,
    /// The grants of this allocator, by key and `seq`.
    grants: BTreeSet<(Key, u64)>,
    lives: BTreeMap<ClientId, u64>,
    asked: BTreeMap<(ClientId, u64), Asked>,
}

impl Run {
    fn follow(&mut self, event: &Event, plan: &Plan) {
        match event.what {
            What::Moved(_) | What::ClaimForged { .. } | What::Count(_) => {
                self.reached.insert(event.what.kind());
            }
            What::AllocatorBooted => {
                self.boots += 1;
                if self.boots > 1 {
                    self.reached.insert(RESTARTED);
                    if event.at - self.booted < self.learning {
                        self.reached.insert(RESTARTED_LEARNING);
                    }
                }
                self.booted = event.at;
                self.learning = 0;
                self.books.clear();
                self.booked.clear();
                self.grants.clear();
            }
            What::ResourceConfigured {
                resource,
                capacity,
                learning_mode_duration,
                ..
            } => {
                self.capacities.insert(resource, capacity);
                self.learning = self.learning.max(learning_mode_duration);
            }
            What::Granted { .. } => self.granted(event, plan),
            What::Freed { key, books, .. } => {
                self.booked.remove(&key);
                self.books.entry(key.resource).or_default().0 = books;
            }
            What::ClientBooted { client } => {
                let life = self.lives.entry(client).or_default();
                *life += 1;
                if *life > 1 {
                    self.reached.insert(CLIENT_BACK);
                }
            }
            What::ClientStopped { client } => {
                self.held.retain(|key, _| key.client != client);
                self.expired.retain(|key| key.client != client);
            }
            What::RequestSent { client, seq } => {
                let asked = Asked {
                    life: self.lives.get(&client).copied().unwrap_or(0),
                    granted: false,
                    arrived: false,
                };
                self.asked.insert((client, seq), asked);
            }
            What::ResponseArrived { client, seq } => {
                if let Some(asked) = self.asked.get_mut(&(client, seq)) {
                    asked.arrived = true;
                }
                let mut later = self.asked.range((client, seq + 1)..=(client, u64::MAX));
                if later.next().is_some() {
                    self.reached.insert(RESPONSE_LATE);
                }
            }
            What::ResponseApplied { key, capacity, .. } => {
                self.expired.remove(&key);
                self.held.insert(key, capacity);
                self.look_for_shrink(key);
            }
            What::LeaseDropped { key } => {
                self.reached.insert(EXPIRED);
                self.held.remove(&key);
                self.expired.insert(key);
            }
            What::FallbackEntered { key, mode, .. } if self.expired.contains(&key) => {
                self.reached.insert(match mode {
                    Mode::Pessimistic => FALLBACKS[0],
                    Mode::Optimistic => FALLBACKS[1],
                    Mode::Safe => FALLBACKS[2],
                });
            }
            What::ReleaseSent { key } | What::LeftSilently { key } => {
                self.held.remove(&key);
                self.expired.remove(&key);
            }
            _ => {}
        }
    }

    fn granted(&mut self, event: &Event, plan: &Plan) {
        let What::Granted {
            key,
            seq,
            has,
            capacity,
            learning,
            books,
            ..
        } = event.what
        else {
            return;
        };
        if learning && self.boots > 1 {
            match has {
                None => self.reached.insert(NOTHING_NEW),
                Some(_) if capacity > 0 => self.reached.insert(GIVEN_BACK),
                Some(_) => false,
            };
        }
        let before = self.books.insert(key.resource, (books, learning));
        let planned = plan.resources.get(&key.resource);
        let limit = self.capacities.get(&key.resource).copied().unwrap_or(0);
        if let Some((before, true)) = before
            && !learning
            && planned.is_some_and(|it| it.rule.respects_capacity())
            && before > u128::from(limit)
        {
            self.reached.insert(LEARNED_TOO_MUCH);
        }
        if !self.grants.insert((key, seq)) {
            self.reached.insert(REQUEST_TWICE);
        }
        if let Some(asked) = self.asked.get_mut(&(key.client, seq)) {
            asked.granted = true;
        }
        self.booked.insert(key, capacity);
        self.look_for_shrink(key);
    }

    fn look_for_shrink(&mut self, key: Key) {
        if let (Some(held), Some(booked)) = (self.held.get(&key), self.booked.get(&key))
            && held > booked
        {
            self.reached.insert(SHRINK);
        }
    }

    /// A request is lost for good when nothing came of it until the end, and
    /// its client has asked again without a restart.
    fn count_lost(&mut self) {
        for (&(client, seq), asked) in &self.asked {
            let next = self.asked.get(&(client, seq + 1));
            if asked.arrived || next.is_none_or(|next| next.life != asked.life) {
                continue;
            }
            self.reached.insert(if asked.granted {
                RESPONSE_LOST
            } else {
                REQUEST_LOST
            });
        }
    }
}
