//! What a run did, for the list of what a campaign must reach
//! (`docs/design/simulation.md`, "Moves that a campaign must reach").

use std::collections::{BTreeMap, BTreeSet};

use crate::event::{
    AllocatorId, Answer, ClientId, Event, Key, Member, Mode, ResourceId, SaveOutcome, TenantId,
    What,
};
use crate::judge::{Measures, Moved, moved, two_owners};
use crate::tree::node_of;
use crate::workload::Plan;

/// An allocator started again.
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

/// Leases are stored in a storage.
pub const STORED: &str = "leases in a storage";
/// An allocator restarted and went on with complete leases, without learning mode.
pub const RESTARTED_COMPLETE: &str = "allocator restarted with complete leases";
/// It restarted while a save was running.
pub const RESTARTED_SAVING: &str = "allocator restarted in the middle of a save";
/// A save failed, and it had been written. To the allocator it looks like the next
/// one.
pub const SAVE_WRITTEN: &str = "failed save that was written";
/// A save failed, and it had not been written.
pub const SAVE_NOT_WRITTEN: &str = "failed save that was not written";
/// A response left with no save since its decision: the last check was still good.
pub const NOT_CHECKED: &str = "answer without a check of the storage";
/// What the storage of a campaign with restarts must do.
pub const STORAGE: [&str; 8] = [
    NOT_CHECKED,
    STORED,
    RESTARTED_COMPLETE,
    RESTARTED_SAVING,
    SAVE_WRITTEN,
    SAVE_NOT_WRITTEN,
    "response withheld",
    "load failed",
];

/// A machine refused work in a period in which no quota did.
pub const FULL_WITHIN_QUOTA: &str = "full machine with every tenant within its quota";
/// A machine refused a tenant, and in the same period nothing of another one.
pub const QUIET_TENANT: &str = "quiet tenant beside a refused one";
/// A machine that limits got a second usage at its limit.
pub const HALVED_AGAIN: &str = "machine full for two reports";
/// A machine that limited admits everything again.
pub const LIMITATION_OVER: &str = "limitation over";
/// A machine asked for a rebalance and did not limit.
pub const SIGNAL: &str = "rebalance without a limitation";
/// What the machines of a campaign must do: these, and every answer.
pub const MACHINE: [&str; 10] = [
    FULL_WITHIN_QUOTA,
    QUIET_TENANT,
    HALVED_AGAIN,
    LIMITATION_OVER,
    SIGNAL,
    "refused: not in use",
    "refused: too large",
    "refused: over quota",
    "refused: machine busy",
    "admitted by the quota and the machine",
];

/// The period of a machine between two usages.
#[derive(Default)]
struct Period {
    /// The tenants that asked the machine, and whether it refused some of it.
    asked: BTreeMap<TenantId, bool>,
    /// A quota refused something.
    over_quota: bool,
    limiting: bool,
}

/// An allocator is new in the list.
pub const JOINED: &str = "allocator joined";
/// An allocator is not in the list any more.
pub const LEFT: &str = "allocator left";
/// An allocator has another weight.
pub const REWEIGHED: &str = "allocator reweighed";
/// A list gave a resource another owner.
pub const MOVED: &str = "resource moved";
/// A list gave a group another owner.
pub const GROUP_MOVED: &str = "group moved";
/// A process got a list without the one before.
pub const SKIPPED: &str = "list skipped";
/// An allocator missed a list, and started again a resource that it still owned.
pub const STARTED_AGAIN: &str = "resource started again after a missed list";
/// In a list that an allocator missed, another one had a resource of this allocator
/// and granted some of it.
pub const AWAY_AND_BACK: &str = "resource away and back in a missed list";
/// An allocator ran on with an old list until the end.
pub const NEVER_TOLD: &str = "allocator without the newest list";
/// A client asked an allocator that did not own the resource, or not yet.
pub const NOT_OWNER: &str = "request to an allocator that does not own it";
/// A client asked an allocator that did not run.
pub const NO_ANSWER: &str = "request to an allocator that is down";
/// A client got back from a new owner what it had from the old one.
pub const KEPT: &str = "lease kept through a move";
/// Two allocators had clients for one resource.
pub const TWO_OWNERS: &str = "two owners";
/// And the capacity was out more than once.
pub const TWICE: &str = "capacity out twice";
/// A resource moved within the safe time.
pub const SAFE: &str = "list within the safe time";
/// The same, to an allocator that started late.
pub const SAFE_LATE: &str = "list within the safe time of a late start";
/// A new owner went on with the complete leases of the old one.
pub const TAKEN_OVER: &str = "complete leases taken over from another allocator";
/// The old owner found out at a save that it is replaced, before it had the list.
pub const LOST: &str = "resource lost to another allocator";
/// What a campaign on a ring must do too.
pub const RING: [&str; 18] = [
    STORED,
    TAKEN_OVER,
    LOST,
    JOINED,
    LEFT,
    REWEIGHED,
    MOVED,
    GROUP_MOVED,
    SKIPPED,
    STARTED_AGAIN,
    AWAY_AND_BACK,
    NEVER_TOLD,
    NOT_OWNER,
    NO_ANSWER,
    KEPT,
    TWO_OWNERS,
    SAFE,
    SAFE_LATE,
];

/// How deep a tree is, the root included.
pub const TREE_DEPTHS: [&str; 2] = ["tree of two levels", "tree of three levels"];
/// An allocator has a machine and a node right below it.
pub const BOTH_KINDS: &str = "machines beside nodes";
/// A node had no lease for what it was asked, and gave no grant.
pub const NO_GRANT: &str = "no grant without a lease";
/// A node had given out more than it had.
pub const SHORT: &str = "shortfall in a node";
/// A grant was shorter than configured, because the lease of the node was.
pub const SHORTENED: &str = "grant cut to the lease of the node";
/// What a campaign on a tree must do too.
pub const TREE: [&str; 6] = [
    TREE_DEPTHS[0],
    TREE_DEPTHS[1],
    BOTH_KINDS,
    NO_GRANT,
    SHORT,
    SHORTENED,
];
/// The lease of a node expired on its clock.
pub const NODE_EXPIRED: &str = "lease of a node expired";
/// The root started again.
pub const ROOT_RESTARTED: &str = "root restarted";
/// A node started again.
pub const NODE_RESTARTED: &str = "node restarted";
/// A node gave back what a child held, after a restart of its own.
pub const NODE_GAVE_BACK: &str = "lease given back by a node in learning mode";
/// What a campaign on a tree with restarts must do.
pub const TREE_RESTARTS: [&str; 3] = [ROOT_RESTARTED, NODE_RESTARTED, NODE_GAVE_BACK];

/// A node held leases of two roots at once.
pub const TWO_ROOTS: &str = "node with leases of two roots";
/// A resource moved within the time that is safe for the machines below the nodes.
pub const SAFE_BELOW: &str = "list within the safe time of the machines";
/// A node got a list in which a resource had moved, and had not heard all its clients.
pub const MOVED_LISTENING: &str = "resource moved while a node listened";
/// What a campaign on a ring with a tree must do beside all of [`RING`] and [`TREE`].
pub const RING_TREE: [&str; 3] = [TWO_ROOTS, SAFE_BELOW, MOVED_LISTENING];

/// One request of a client.
struct Asked {
    /// Which start of the client sent it.
    life: u64,
    granted: bool,
    /// With stored leases, the answer to it left.
    sent: bool,
    arrived: bool,
}

/// The names of what the run did, those that the stream counts included.
#[must_use]
pub fn reached(events: &[Event], plan: &Plan) -> BTreeSet<&'static str> {
    let mut run = Run::default();
    for event in events {
        run.follow(event, plan);
    }
    let is_old = |(member, version): (&Member, &u64)| {
        matches!(member, Member::Allocator(_)) && *version < run.newest
    };
    if plan.storage.is_some() {
        run.reached.insert(STORED);
    }
    if run.lists.iter().any(is_old) {
        run.reached.insert(NEVER_TOLD);
    }
    run.count_lost(plan.storage.is_some());
    run.count_moves(events, plan);
    run.count_tree(events, plan);
    run.reached
}

/// The lives of one allocator.
#[derive(Default)]
struct Boots {
    count: u64,
    last: u64,
    /// Its longest learning mode since then.
    learning: u64,
}

#[derive(Default)]
struct Run {
    reached: BTreeSet<&'static str>,
    /// The lives of each allocator.
    boots: BTreeMap<AllocatorId, Boots>,
    /// The allocators with a save that runs, and those that stopped in one.
    saving: BTreeSet<AllocatorId>,
    /// The allocators that decided something and have started no save since.
    unchecked: BTreeSet<AllocatorId>,
    cut_off: BTreeSet<AllocatorId>,
    /// Who loaded each resource last, and what is complete at each allocator.
    holders: BTreeMap<ResourceId, AllocatorId>,
    complete: BTreeSet<(AllocatorId, ResourceId)>,
    capacities: BTreeMap<ResourceId, u64>,
    /// The sum of the leases of each resource, and whether the last grant was
    /// in learning mode.
    books: BTreeMap<(AllocatorId, ResourceId), (u128, bool)>,
    booked: BTreeMap<(AllocatorId, Key), u64>,
    /// What each client holds, and from whom.
    held: BTreeMap<Key, (AllocatorId, u64)>,
    /// The keys whose lease has expired.
    expired: BTreeSet<Key>,
    /// The grants of each allocator in this life, by key and `seq`.
    grants: BTreeSet<(AllocatorId, Key, u64)>,
    /// Who granted it, in any life.
    granters: BTreeMap<(Key, u64), AllocatorId>,
    /// Who granted some of each resource, with which list.
    granted_with: BTreeSet<(ResourceId, u64, AllocatorId)>,
    /// What each allocator gave up with the list that it got last.
    given_up: BTreeSet<(AllocatorId, ResourceId)>,
    /// The list of each process that runs, and the newest one.
    lists: BTreeMap<Member, u64>,
    newest: u64,
    running: BTreeSet<AllocatorId>,
    lives: BTreeMap<ClientId, u64>,
    asked: BTreeMap<(ClientId, u64), Asked>,
    /// The nodes that have asked nobody since they started.
    silent: BTreeSet<ClientId>,
    /// The period of each machine.
    periods: BTreeMap<ClientId, Period>,
}

impl Run {
    fn follow(&mut self, event: &Event, plan: &Plan) {
        self.follow_allocators(event, plan);
        self.follow_storage(event);
        match event.what {
            What::Moved(_) | What::ClaimForged { .. } | What::Count(_) => {
                self.reached.insert(event.what.kind());
            }
            What::Answered {
                client,
                tenant,
                answer,
                ..
            } => {
                self.reached.insert(event.what.kind());
                let period = self.periods.entry(client).or_default();
                match answer {
                    Answer::NotInUse => {}
                    Answer::TooLarge | Answer::OverQuota => period.over_quota = true,
                    Answer::MachineBusy => *period.asked.entry(tenant).or_default() = true,
                    Answer::Admitted => _ = period.asked.entry(tenant).or_default(),
                }
            }
            What::UsageGiven { .. } => self.end_period(event, plan),
            What::ClientBooted { client } => {
                self.periods.remove(&client);
                if node_of(client).is_some() {
                    self.silent.insert(client);
                }
                self.lists.remove(&Member::Client(client));
                let life = self.lives.entry(client).or_default();
                *life += 1;
                if *life > 1 && node_of(client).is_none() {
                    self.reached.insert(CLIENT_BACK);
                }
            }
            What::ClientStopped { client } => {
                self.held.retain(|key, _| key.client != client);
                self.expired.retain(|key| key.client != client);
            }
            What::RequestSent {
                client,
                seq,
                allocator,
            } => {
                self.look_for_owner(client, allocator, plan);
                self.silent.remove(&client);
                let asked = Asked {
                    life: self.lives.get(&client).copied().unwrap_or(0),
                    granted: false,
                    sent: false,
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
            What::ResponseApplied {
                key, seq, capacity, ..
            } => {
                self.expired.remove(&key);
                let by = self.granters.get(&(key, seq)).copied().unwrap_or(0);
                self.held.insert(key, (by, capacity));
                if node_of(key.client).is_some() {
                    let of_node = self.held.iter().filter(|(it, _)| it.client == key.client);
                    if of_node.map(|(_, (by, _))| by).any(|it| *it != by) {
                        self.reached.insert(TWO_ROOTS);
                    }
                }
                self.look_for_shrink(key);
            }
            What::LeaseDropped { key } if node_of(key.client).is_some() => {
                self.reached.insert(NODE_EXPIRED);
                self.held.remove(&key);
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

    /// What the allocators do, and their lists.
    fn follow_allocators(&mut self, event: &Event, plan: &Plan) {
        match event.what {
            What::AllocatorBooted { allocator } => {
                let boots = self.boots.entry(allocator).or_default();
                boots.count += 1;
                if boots.count > 1 {
                    self.reached.insert(RESTARTED);
                    if plan.tree.is_some() {
                        let is_root = !plan.is_node(allocator);
                        let name = [NODE_RESTARTED, ROOT_RESTARTED][usize::from(is_root)];
                        self.reached.insert(name);
                    }
                    if event.at - boots.last < boots.learning {
                        self.reached.insert(RESTARTED_LEARNING);
                    }
                }
                if self.cut_off.remove(&allocator) {
                    self.reached.insert(RESTARTED_SAVING);
                }
                self.complete.retain(|(it, _)| *it != allocator);
                boots.last = event.at;
                boots.learning = 0;
                self.books.retain(|(it, _), _| *it != allocator);
                self.booked.retain(|(it, _), _| *it != allocator);
                self.grants.retain(|(it, _, _)| *it != allocator);
                self.lists.remove(&Member::Allocator(allocator));
                self.running.insert(allocator);
            }
            What::AllocatorStopped { allocator } => {
                self.running.remove(&allocator);
                if self.saving.remove(&allocator) {
                    self.cut_off.insert(allocator);
                }
                self.lists.remove(&Member::Allocator(allocator));
            }
            What::ListPublished { version } => self.published(version, plan),
            What::ListSeen { member, version } => {
                let before = self.lists.insert(member, version);
                if before.is_some_and(|before| before + 1 < version) {
                    self.reached.insert(SKIPPED);
                }
                if let Member::Allocator(allocator) = member
                    && let Some(before) = before
                    && self.came_back(allocator, before, version, plan)
                {
                    self.reached.insert(AWAY_AND_BACK);
                }
                self.look_for_listening(member, before, version, plan);
                self.given_up
                    .retain(|(it, _)| Member::Allocator(*it) != member);
            }
            What::ResourceGivenUp {
                allocator,
                resource,
            } => {
                let forgotten = (allocator, resource);
                self.books.remove(&forgotten);
                self.given_up.insert(forgotten);
                self.booked
                    .retain(|(it, key), _| (*it, key.resource) != forgotten);
            }
            What::ResourceGained {
                allocator,
                resource,
            } => self.started(allocator, resource),
            What::ResourceLoaded {
                allocator,
                resource,
                complete,
                ..
            } => {
                self.started(allocator, resource);
                self.loaded(allocator, resource, complete);
            }
            What::ResourceConfigured {
                allocator,
                resource,
                capacity,
                learning_mode_duration,
                ..
            } => {
                if !plan.is_node(allocator) {
                    self.capacities.insert(resource, capacity);
                }
                if !self.complete.contains(&(allocator, resource)) {
                    let boots = self.boots.entry(allocator).or_default();
                    boots.learning = boots.learning.max(learning_mode_duration);
                }
            }
            What::Granted { .. } => self.granted(event, plan),
            What::Freed {
                allocator,
                key,
                books,
                ..
            } => {
                self.booked.remove(&(allocator, key));
                self.books.entry((allocator, key.resource)).or_default().0 = books;
            }
            _ => {}
        }
    }

    fn follow_storage(&mut self, event: &Event) {
        match event.what {
            What::Granted { allocator, .. } => _ = self.unchecked.insert(allocator),
            What::SaveStarted { allocator } => {
                self.saving.insert(allocator);
                self.unchecked.remove(&allocator);
            }
            What::SaveEnded { allocator, outcome } => {
                self.saving.remove(&allocator);
                if let SaveOutcome::Failed { is_written } = outcome {
                    self.reached.insert(if is_written {
                        SAVE_WRITTEN
                    } else {
                        SAVE_NOT_WRITTEN
                    });
                }
            }
            What::ResponseSent {
                allocator,
                client,
                seq,
            } => {
                if self.unchecked.contains(&allocator) {
                    self.reached.insert(NOT_CHECKED);
                }
                if let Some(asked) = self.asked.get_mut(&(client, seq)) {
                    asked.sent = true;
                }
            }
            What::ResponseWithheld { .. }
            | What::LoadFailed { .. }
            | What::LoadRefused { .. }
            | What::ResourceLost { .. } => {
                self.reached.insert(event.what.kind());
            }
            _ => {}
        }
    }

    fn started(&mut self, allocator: AllocatorId, resource: ResourceId) {
        if self.given_up.contains(&(allocator, resource)) {
            self.reached.insert(STARTED_AGAIN);
        }
    }

    /// An allocator goes on with the leases of the last owner, which can be itself
    /// in an earlier life.
    fn loaded(&mut self, allocator: AllocatorId, resource: ResourceId, complete: bool) {
        let before = self.holders.insert(resource, allocator);
        if !complete {
            self.complete.remove(&(allocator, resource));
            return;
        }
        self.complete.insert((allocator, resource));
        if before.is_some_and(|before| before != allocator) {
            self.reached.insert(TAKEN_OVER);
        } else if self.boots.get(&allocator).is_some_and(|it| it.count > 1) {
            self.reached.insert(RESTARTED_COMPLETE);
        }
    }

    fn end_period(&mut self, event: &Event, plan: &Plan) {
        let What::UsageGiven {
            client,
            usage,
            limiting,
            rebalance,
        } = event.what
        else {
            return;
        };
        let next = Period {
            limiting,
            ..Period::default()
        };
        let period = self.periods.insert(client, next).unwrap_or_default();
        let refused = period.asked.values().filter(|refused| **refused).count();
        let is_full = plan
            .machines
            .get(&client)
            .is_some_and(|it| usage >= it.limit);
        let done = [
            (FULL_WITHIN_QUOTA, refused > 0 && !period.over_quota),
            (QUIET_TENANT, refused > 0 && refused < period.asked.len()),
            (HALVED_AGAIN, period.limiting && is_full),
            (LIMITATION_OVER, period.limiting && !limiting),
            (SIGNAL, rebalance && !limiting && !period.limiting),
        ];
        let done = done.into_iter().filter(|(_, is_done)| *is_done);
        self.reached.extend(done.map(|(name, _)| name));
    }

    fn granted(&mut self, event: &Event, plan: &Plan) {
        let What::Granted {
            allocator,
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
        let other = |(by, _): &(AllocatorId, u64)| *by != allocator;
        if learning && capacity > 0 && self.held.get(&key).is_some_and(other) {
            self.reached.insert(KEPT);
        }
        let boots = self.boots.get(&allocator).map_or(0, |it| it.count);
        // A node has only what its parent gives.
        let has_own = !plan.is_node(allocator);
        if learning && boots > 1 {
            if !has_own && capacity > 0 {
                self.reached.insert(NODE_GAVE_BACK);
            }
            match has {
                None => self.reached.insert(NOTHING_NEW),
                Some(_) if capacity > 0 => self.reached.insert(GIVEN_BACK),
                Some(_) => false,
            };
        }
        let before = self
            .books
            .insert((allocator, key.resource), (books, learning));
        let planned = plan.resources.get(&key.resource);
        let limit = self.capacities.get(&key.resource).copied().unwrap_or(0);
        if let Some((before, true)) = before
            && !learning
            && has_own
            && planned.is_some_and(|it| it.rule.respects_capacity())
            && before > u128::from(limit)
        {
            self.reached.insert(LEARNED_TOO_MUCH);
        }
        if !self.grants.insert((allocator, key, seq)) {
            self.reached.insert(REQUEST_TWICE);
        }
        if let Some(asked) = self.asked.get_mut(&(key.client, seq)) {
            asked.granted = true;
        }
        if let Some(version) = self.lists.get(&Member::Allocator(allocator))
            && capacity > 0
        {
            let granted = (key.resource, *version, allocator);
            self.granted_with.insert(granted);
        }
        self.granters.insert((key, seq), allocator);
        self.booked.insert((allocator, key), capacity);
        self.look_for_shrink(key);
    }

    fn look_for_shrink(&mut self, key: Key) {
        if let Some((by, held)) = self.held.get(&key)
            && self.booked.get(&(*by, key)).is_some_and(|it| held > it)
        {
            self.reached.insert(SHRINK);
        }
    }

    /// Whether `allocator` owns a resource by its list of version `before` and by
    /// that of `after`, and another one has granted it with a list between them.
    fn came_back(&self, allocator: AllocatorId, before: u64, after: u64, plan: &Plan) -> bool {
        let Some(ring) = &plan.ring else {
            return false;
        };
        let owns = |version, it| ring.list(version).owners.get(it) == Some(&allocator);
        self.granted_with.iter().any(|(resource, version, by)| {
            let is_between = before < *version && *version < after;
            is_between && *by != allocator && owns(before, resource) && owns(after, resource)
        })
    }

    /// What the program changed with a list.
    fn published(&mut self, version: u64, plan: &Plan) {
        self.newest = version;
        let Some(ring) = plan.ring.as_ref().filter(|_| version > 1) else {
            return;
        };
        let (before, after) = (ring.list(version - 1), ring.list(version));
        let is_moved = |it: &ResourceId| before.owners.get(it) != after.owners.get(it);
        let mut in_both = before.allocators.iter();
        let done = [
            (
                JOINED,
                after
                    .allocators
                    .keys()
                    .any(|it| !before.allocators.contains_key(it)),
            ),
            (
                LEFT,
                before
                    .allocators
                    .keys()
                    .any(|it| !after.allocators.contains_key(it)),
            ),
            (
                REWEIGHED,
                in_both.any(|(it, old)| after.allocators.get(it).is_some_and(|new| new != old)),
            ),
            (MOVED, plan.resources.keys().any(is_moved)),
            (GROUP_MOVED, plan.group().iter().any(is_moved)),
        ];
        let done = done.into_iter().filter(|(_, is_done)| *is_done);
        self.reached.extend(done.map(|(name, _)| name));
    }

    /// A node gets a list before it has asked anybody.
    fn look_for_listening(
        &mut self,
        member: Member,
        before: Option<u64>,
        version: u64,
        plan: &Plan,
    ) {
        if let (Some(before), Some(ring), Member::Client(client)) = (before, &plan.ring, member)
            && self.silent.contains(&client)
        {
            let owners = [before, version].map(|it| &ring.list(it).owners);
            let mut all = plan.resources.keys();
            if all.any(|it| owners[0].get(it) != owners[1].get(it)) {
                self.reached.insert(MOVED_LISTENING);
            }
        }
    }

    /// A client asks an allocator, which can be down or have another list.
    fn look_for_owner(&mut self, client: ClientId, allocator: AllocatorId, plan: &Plan) {
        let Some(ring) = &plan.ring else {
            return;
        };
        if plan.is_node(allocator) {
            return;
        }
        if !self.running.contains(&allocator) {
            self.reached.insert(NO_ANSWER);
            return;
        }
        let owned = |member: Member| -> BTreeSet<ResourceId> {
            let list = self.lists.get(&member).map(|it| ring.list(*it));
            let owners = list.into_iter().flat_map(|list| &list.owners);
            let own = owners.filter(|(_, owner)| **owner == allocator);
            own.map(|(resource, _)| *resource).collect()
        };
        let asked = owned(Member::Client(client));
        let owns = owned(Member::Allocator(allocator));
        let mut asked = asked.iter().filter(|it| plan.resources.contains_key(it));
        if asked.any(|it| !owns.contains(it)) {
            self.reached.insert(NOT_OWNER);
        }
    }

    /// What the judges of a ring find in the whole run.
    fn count_moves(&mut self, events: &[Event], plan: &Plan) {
        if plan.ring.is_none() {
            return;
        }
        let moves = moved(events, plan);
        let done = [
            (TWO_OWNERS, two_owners(events, plan).is_some()),
            (TWICE, moves.iter().any(Moved::is_out_twice)),
            (SAFE, moves.iter().any(|it| it.is_safe() && !it.is_late)),
            (SAFE_LATE, moves.iter().any(|it| it.is_safe() && it.is_late)),
            (
                SAFE_BELOW,
                plan.tree.as_ref().is_some_and(|tree| {
                    let nodes = tree.depth() as usize - 1;
                    moves.iter().any(|it| it.is_safe_below(nodes))
                }),
            ),
        ];
        let done = done.into_iter().filter(|(_, is_done)| *is_done);
        self.reached.extend(done.map(|(name, _)| name));
    }

    /// The shape of a tree, and what its nodes did.
    fn count_tree(&mut self, events: &[Event], plan: &Plan) {
        let Some(tree) = &plan.tree else {
            return;
        };
        let depth = usize::from(tree.depth() > 2);
        let mut machines = tree.servers.values();
        let is_cut = |event: &Event| {
            let What::Granted {
                allocator,
                key,
                lease_length,
                ..
            } = event.what
            else {
                return false;
            };
            let planned = plan.resources.get(&key.resource);
            plan.is_node(allocator) && planned.is_some_and(|it| lease_length < it.lease_length.0)
        };
        let waited = |event: &Event| matches!(event.what, What::Waited { .. });
        let shortfall = Measures::of(events, plan).tree.shortfall;
        let done = [
            (TREE_DEPTHS[depth], true),
            (
                BOTH_KINDS,
                machines.any(|it| tree.parents.values().any(|parent| parent == it)),
            ),
            (NO_GRANT, events.iter().any(waited)),
            (SHORT, shortfall.iter().flatten().next().is_some()),
            (SHORTENED, events.iter().any(is_cut)),
        ];
        let done = done.into_iter().filter(|(_, is_done)| *is_done);
        self.reached.extend(done.map(|(name, _)| name));
    }

    /// A request is lost for good when nothing came of it until the end, and
    /// its client has asked again without a restart.
    fn count_lost(&mut self, is_stored: bool) {
        for (&(client, seq), asked) in &self.asked {
            let next = self.asked.get(&(client, seq + 1));
            if asked.arrived || next.is_none_or(|next| next.life != asked.life) {
                continue;
            }
            // It is the allocator that lost it, and not the network.
            if is_stored && asked.granted && !asked.sent {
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
