//! An allocator that saves its leases before it answers.

use super::{LeaseStorage, Loaded, Owned, Saved};
use crate::core::{
    Allocator, LeaseChange, ParentLease, Request, ResourceConfig, Response, SavedLease,
    SavedResource,
};
use crate::{
    Duration, EqualWeights, GroupAlgorithm, Id, Nanos, NanosDuration, Quantity, Release, Timestamp,
    Weights,
};
use std::collections::{BTreeMap, BTreeSet};

/// An [`Allocator`](crate::Allocator) whose leases survive a restart, in a
/// [`LeaseStorage`] that the program implements.
///
/// The parameters are the identifiers of clients (`C`), tenants (`T`) and resources
/// (`R`), the storage (`S`), the weights of the tenants (`W`), the quantity (`Q`)
/// and the time (`I`).
///
/// - **A resource is loaded, then served.** Until then a request gets no grant for
///   it, and the others are answered as usual. All its leases are in memory after
///   that. The resources of a group are loaded together.
/// - **A response leaves after its leases are saved.** A refresh that changes nothing
///   writes nothing, but **it still waits for one round trip**: the storage says whether
///   the resource is still owned. Without this, an allocator that was replaced would go
///   on renewing leases whose capacity the new one gives to others.
///   [`with_check_validity`](Self::with_check_validity) makes one check good for a while.
/// - **So decide requests in batches.** Collect those that arrive during a save, and pass
///   them to the next [`on_requests`](Self::on_requests). The number of round trips then
///   does not grow with the number of clients.
/// - **A resource that another allocator takes over is dropped**, and the others go
///   on.
///
/// It has no timer and starts no task. A call to the storage happens inside the
/// `async` methods, and dropping one of their futures is safe.
///
/// ```
/// use sonnette::{MemoryStorage, StoredAllocator, prelude::*};
///
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// let clock = || Nanos::from_secs(0); // Your clock.
/// let storage: MemoryStorage<&str, &str, &str> = MemoryStorage::new();
/// let mut allocator = StoredAllocator::new(clock(), EqualWeights, storage);
/// let (lease, refresh) = (NanosDuration::from_secs(60), NanosDuration::from_secs(16));
/// let writes = ResourceConfig::new(100, Box::new(FairShare), lease, refresh)?;
/// allocator.set_resource(clock(), "writes", writes);
/// allocator.load(clock, &"writes").await?;
///
/// let mut client = Client::new("machine-1", ClientConfig::default());
/// client.add(clock(), "shop", "writes", 30);
/// if let Some(request) = client.poll(clock()) {
///     // On an error there is no response: the client asks again.
///     let response = allocator.on_request(clock(), &request).await?;
///     client.on_response(clock(), &response);
/// }
/// # Ok(())
/// # }
/// ```
///
/// Source: `docs/design/failover.md`, "Stored leases"; `docs/design/deviations.md`,
/// D33.
#[derive(Debug)]
pub struct StoredAllocator<C, T, R, S, W = EqualWeights, Q = u64, I = Nanos>
where
    Q: Quantity,
    I: Timestamp,
{
    /// Has the resources that are served, and every group.
    allocator: Allocator<C, T, R, Q, I, W>,
    storage: S,
    version: u64,
    ignores_marks: bool,
    check_validity: I::Duration,
    /// The resources that are configured and not served.
    waiting: BTreeMap<R, ResourceConfig<Q, I::Duration>>,
    /// The term of each resource that this allocator owns. One that is served and
    /// not in here started without a term. One that is in here and not served was
    /// removed, and the storage does not know it yet.
    terms: BTreeMap<R, Held<I>>,
    /// The resources that are loaded, while an earlier owner may still answer.
    /// They are in `waiting` too.
    starting: BTreeMap<R, Starting<C, T, Q, I>>,
    /// Only for resources with a term.
    unsaved: BTreeMap<R, Unsaved<C, T, Q, I::Duration>>,
    /// The version of the list under which this allocator lost or gave up a
    /// resource: it does not load it again with this one.
    lost: BTreeMap<R, u64>,
}

/// What a load gave.
#[derive(Clone, Copy, Debug)]
struct Held<I> {
    term: u64,
    /// A time before the last save that found this term to be the current one.
    checked: Option<I>,
    /// The version of the list of the load. The one of now may be higher, and give
    /// back what another allocator had in between.
    version: u64,
}

/// What was loaded of a resource that is not served yet.
#[derive(Debug)]
struct Starting<C, T, Q, I: Timestamp> {
    /// No earlier owner answers from then on.
    at: I,
    saved: SavedResource<C, T, Q, I::Duration>,
}

/// The load of one resource, or of the resources of one group, that a program has to
/// do: [`StoredAllocator::begin_load`].
///
/// Source: `docs/design/failover.md`, "One owner per resource".
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Load<R, D = NanosDuration> {
    /// What to pass to [`LeaseStorage::load`].
    pub resources: Vec<R>,
    /// What to pass to [`LeaseStorage::load`].
    pub version: u64,
    /// What to pass to [`LeaseStorage::load`].
    pub check_validity: D,
}

/// What the storage may not have of one resource: the latest change of each lease.
#[derive(Debug)]
struct Unsaved<C, T, Q, D> {
    cleared: bool,
    /// Whether the resource is complete, if that changed.
    complete: Option<bool>,
    /// `None` for a lease that is gone.
    leases: LatestLeases<C, T, Q, D>,
}

type LatestLeases<C, T, Q, D> = BTreeMap<(T, C), Option<SavedLease<C, T, Q, D>>>;

impl<C: Id, T: Id, Q: Quantity, D: Copy> Unsaved<C, T, Q, D> {
    fn new() -> Self {
        Self {
            cleared: false,
            complete: None,
            leases: BTreeMap::new(),
        }
    }

    fn add<R>(&mut self, change: LeaseChange<C, T, R, Q, D>) {
        match change {
            LeaseChange::Set { lease, .. } => {
                let key = (lease.tenant.clone(), lease.client.clone());
                self.leases.insert(key, Some(lease));
            }
            // Also when it was never saved: a save that failed may have done it.
            LeaseChange::Gone { tenant, client, .. } => {
                self.leases.insert((tenant, client), None);
            }
            LeaseChange::Cleared { .. } => {
                *self = Self {
                    cleared: true,
                    ..Self::new()
                };
            }
            LeaseChange::Learning { .. } => self.complete = Some(false),
            LeaseChange::Learned { .. } => self.complete = Some(true),
        }
    }

    fn changes<R: Id>(&self, resource: &R) -> impl Iterator<Item = LeaseChange<C, T, R, Q, D>> {
        let name = || resource.clone();
        let cleared = self
            .cleared
            .then(|| LeaseChange::Cleared { resource: name() });
        let leases = self.leases.iter().map(move |((tenant, client), lease)| {
            let resource = name();
            match lease.clone() {
                Some(lease) => LeaseChange::Set { resource, lease },
                None => LeaseChange::Gone {
                    resource,
                    tenant: tenant.clone(),
                    client: client.clone(),
                },
            }
        });
        let complete = self.complete.map(|complete| {
            let resource = name();
            if complete {
                LeaseChange::Learned { resource }
            } else {
                LeaseChange::Learning { resource }
            }
        });
        cleared.into_iter().chain(leases).chain(complete)
    }
}

impl<C, T, R, S, W, Q, I> StoredAllocator<C, T, R, S, W, Q, I>
where
    C: Id,
    T: Id,
    R: Id,
    S: LeaseStorage<C, T, R, Q, I::Duration>,
    W: Weights<T>,
    Q: Quantity,
    I: Timestamp,
{
    /// An allocator with no resource. Create a new one each time the program becomes
    /// the active allocator.
    ///
    /// Source: Doorman server.go:439-456; `docs/design/failover.md`, "Which allocator
    /// is active".
    #[must_use]
    pub fn new(now: I, weights: W, storage: S) -> Self {
        let mut allocator = Allocator::new(now, weights);
        allocator.record_changes();
        Self {
            allocator,
            storage,
            version: 0,
            ignores_marks: false,
            check_validity: I::Duration::ZERO,
            waiting: BTreeMap::new(),
            terms: BTreeMap::new(),
            starting: BTreeMap::new(),
            unsaved: BTreeMap::new(),
            lost: BTreeMap::new(),
        }
    }

    /// Every resource goes through learning mode after its load, also when the
    /// storage says that it is complete.
    ///
    /// For a program that has answered requests without this storage for a while: the
    /// saved leases are then not all those that are out.
    ///
    /// Source: `docs/design/failover.md`, "Without learning mode".
    #[must_use]
    pub fn ignoring_marks(mut self) -> Self {
        self.ignores_marks = true;
        self
    }

    /// Makes one check of the storage good for `validity`: during this time after a save,
    /// a response whose leases did not change leaves without asking the storage. What
    /// changed is always saved first. Zero by default: the storage is asked before every
    /// response with a grant.
    ///
    /// **The cost is a pause at each load.** An earlier owner may still answer for this
    /// time, so the next one grants nothing for twice the longest validity that the
    /// resource was ever loaded with. Twice, because the two clocks may differ. Clients
    /// keep their leases meanwhile. So choose a time that is short next to what is left
    /// of a lease at a refresh: a second or two, for leases of a minute.
    ///
    /// The storage keeps the longest one. To shorten the pause after a lower validity,
    /// lower it in the storage too, once no allocator runs with the higher one.
    ///
    /// Source: `docs/design/failover.md`, "A check that is good for a while";
    /// `docs/design/deviations.md`, D33.
    #[must_use]
    pub fn with_check_validity(mut self, validity: I::Duration) -> Self {
        self.check_validity = validity;
        self
    }

    /// Sets the version of the list of allocators, for a program that has several of
    /// them ([`Load::version`]). It is zero at the start, and a lower one is ignored.
    ///
    /// With a new list, first [`give_up`](Self::give_up) what the list takes away.
    /// Then call this, add what the list gives with
    /// [`set_resource`](Self::set_resource), and do the [`loads`](Self::loads).
    /// [`Ring::moves`](crate::Ring::moves) tells both.
    ///
    /// A resource that this allocator has lost or given up can be loaded again only
    /// with a higher version. After a missed list, `moves` has resources in both: with
    /// this call before `give_up`, they would wait for one more list.
    ///
    /// Source: `docs/design/ring.md`, "With stored leases";
    /// `docs/design/open-questions.md`, OQ-S58.
    pub fn set_list_version(&mut self, version: u64) {
        self.version = self.version.max(version);
    }

    /// Adds a resource, or replaces its configuration. A new one is not served before
    /// its load. With several allocators, add only what this one owns.
    ///
    /// Its learning mode lasts as long as a lease at least, whatever the
    /// configuration says. See [`core::Allocator::take_over`](Allocator::take_over).
    ///
    /// Source: Doorman server.go:188-219; `docs/design/failover.md`, "How a resource
    /// starts".
    pub fn set_resource(&mut self, now: I, resource: R, config: ResourceConfig<Q, I::Duration>) {
        self.start_due(now);
        if self.is_served(&resource) {
            self.allocator.set_resource(now, resource, config);
        } else {
            self.waiting.insert(resource, config);
        }
    }

    /// Records what the parent granted to this allocator for one tenant. See
    /// [`core::Allocator::set_parent_lease`](Allocator::set_parent_lease).
    ///
    /// Returns false, with no change, if the resource is not served, or has a
    /// capacity of its own. A parent lease is not saved: after a load, the
    /// resource gives no grant until the next one.
    ///
    /// Source: `docs/design/tree.md`, "Restarts".
    pub fn set_parent_lease(
        &mut self,
        now: I,
        tenant: T,
        resource: &R,
        lease: ParentLease<Q, I>,
    ) -> bool {
        self.start_due(now);
        self.allocator
            .set_parent_lease(now, tenant, resource, lease)
    }

    /// Forgets a resource and its leases. The storage forgets them with the next
    /// save.
    ///
    /// Use [`give_up`](Self::give_up) for a resource that goes to another allocator.
    ///
    /// Source: `docs/design/deviations.md`, D9 and D33.
    pub fn remove_resource(&mut self, resource: &R) {
        self.waiting.remove(resource);
        self.allocator.remove_resource(resource);
        self.note_changes();
        if self.starting.remove(resource).is_some() {
            // Its leases are only in the storage.
            let cleared = LeaseChange::Cleared {
                resource: resource.clone(),
            };
            self.note_change(cleared);
        }
    }

    /// Stops serving a resource that another allocator serves from now on, with all
    /// its group, and returns their configurations. The saved leases stay.
    ///
    /// Call it when a new list says so, before
    /// [`set_list_version`](Self::set_list_version), also for a resource that is not loaded: it
    /// must not be among the next [`loads`](Self::loads), because a load would take it
    /// from its owner. For the allocator in memory it is not needed for safety: the
    /// other one takes the resource over with its load.
    ///
    /// If a list with a higher version gives the resource back, add it with
    /// [`set_resource`](Self::set_resource), and load it. The group stays.
    ///
    /// Source: `docs/design/ring.md`, "The old owner" and "With stored leases".
    pub fn give_up(&mut self, resource: &R) -> Vec<(R, ResourceConfig<Q, I::Duration>)> {
        let mut given_up = Vec::new();
        for member in self.allocator.group(resource) {
            self.stop(&member);
            self.lost.insert(member.clone(), self.version);
            if let Some(config) = self.waiting.remove(&member) {
                given_up.push((member, config));
            }
        }
        given_up
    }

    /// Decides these resources together. See
    /// [`core::Allocator::set_group`](Allocator::set_group).
    ///
    /// Call it before the load: a group is loaded and served as a whole. If some of
    /// the resources are served and others are not, all of them stop until their next
    /// load.
    ///
    /// Source: `docs/design/dimensions.md`, "In the allocator";
    /// `docs/design/failover.md`, "Stored leases".
    pub fn set_group(
        &mut self,
        resources: impl IntoIterator<Item = R>,
        algorithm: Box<dyn GroupAlgorithm<Q>>,
    ) {
        let members: BTreeSet<R> = resources.into_iter().collect();
        self.allocator.set_group(members.iter().cloned(), algorithm);
        let owned = |it: &R| self.is_served(it) && self.terms.contains_key(it);
        if !members.iter().all(owned) {
            for member in &members {
                self.stop(member);
            }
        }
    }

    /// Ends the group that `resource` is in. See
    /// [`core::Allocator::remove_group`](Allocator::remove_group).
    ///
    /// Source: `docs/design/dimensions.md`, "In the allocator".
    pub fn remove_group(&mut self, resource: &R) {
        self.allocator.remove_group(resource);
    }

    /// Replaces the weights of the tenants. See
    /// [`core::Allocator::set_weights`](Allocator::set_weights).
    ///
    /// Source: `docs/design/deviations.md`, D13.
    pub fn set_weights(&mut self, weights: W) {
        self.allocator.set_weights(weights);
    }

    /// The allocator in memory, to read its status and its leases. It has only the
    /// resources that are served.
    ///
    /// Source: Doorman server.go:930-945 (`Status`).
    pub fn allocator(&self) -> &Allocator<C, T, R, Q, I, W> {
        &self.allocator
    }

    /// The storage.
    ///
    /// Source: `docs/design/deviations.md`, D33.
    pub fn storage(&self) -> &S {
        &self.storage
    }

    /// Whether requests for this resource get a grant.
    ///
    /// Source: `docs/design/failover.md`, "How a resource starts".
    pub fn is_served(&self, resource: &R) -> bool {
        self.allocator.has_resource(resource)
    }

    /// When a resource that is loaded will be served, if it is not yet: after the pause of
    /// [`with_check_validity`](Self::with_check_validity). The first call with a time from
    /// then on starts it.
    ///
    /// Source: `docs/design/failover.md`, "A check that is good for a while".
    pub fn starts_at(&self, resource: &R) -> Option<I> {
        self.starting.get(resource).map(|starting| starting.at)
    }

    /// Loads one resource, with all its group, and returns whether it is served now.
    /// Does nothing if it is served and owned already. After a load with a pause it is not
    /// served yet: see [`starts_at`](Self::starts_at).
    ///
    /// `clock` is read after the load, because the leases count from then.
    ///
    /// No request is answered meanwhile. While the allocator serves other resources,
    /// use [`begin_load`](Self::begin_load) and [`finish_load`](Self::finish_load).
    ///
    /// # Errors
    ///
    /// That of the storage. The resource is as before, so try again later.
    ///
    /// Source: `docs/design/failover.md`, "How a resource starts".
    pub async fn load(&mut self, clock: impl Fn() -> I, resource: &R) -> Result<bool, S::Error> {
        if let Some(load) = self.begin_load(resource) {
            let loading = self
                .storage
                .load(&load.resources, load.version, load.check_validity);
            let loaded = loading.await?;
            self.finish_load(clock(), &load, loaded);
        }
        Ok(self.is_served(resource))
    }

    /// The loads that are due: each resource, or group, that is configured and not
    /// served, or that started without a term.
    ///
    /// Call it from time to time. A resource that another allocator took over is not
    /// among them before the version of the list goes up.
    ///
    /// Source: `docs/design/failover.md`, "How a resource starts".
    pub fn loads(&self) -> Vec<Load<R, I::Duration>> {
        let resources: BTreeSet<&R> = self
            .waiting
            .keys()
            .chain(self.allocator.resources())
            .collect();
        let loads = resources.into_iter().filter_map(|resource| {
            // Once for each group.
            let load = self.begin_load(resource)?;
            (load.resources.first() == Some(resource)).then_some(load)
        });
        loads.collect()
    }

    /// The load of `resource` and of its group, to run without this allocator:
    ///
    /// 1. call `begin_load`,
    /// 2. await [`LeaseStorage::load`] with it, while this allocator answers for its
    ///    other resources,
    /// 3. pass what it returned to [`finish_load`](Self::finish_load).
    ///
    /// Have one load of a resource at a time. It is safe to drop one.
    ///
    /// `None` if there is nothing to load: a resource of the group is not configured,
    /// or it is loaded and owned, or another allocator took it over and the version of
    /// the list is still the same.
    ///
    /// Source: `docs/design/failover.md`, "One owner per resource".
    pub fn begin_load(&self, resource: &R) -> Option<Load<R, I::Duration>> {
        let resources = self.allocator.group(resource);
        let is_due = |it: &R| {
            let is_free = self.lost.get(it).is_none_or(|lost| *lost < self.version);
            let served = self.is_served(it) && !self.terms.contains_key(it);
            let waits = self.waiting.contains_key(it) && !self.starting.contains_key(it);
            is_free && (served || waits)
        };
        resources.iter().all(is_due).then_some(Load {
            resources,
            version: self.version,
            check_validity: self.check_validity,
        })
    }

    /// Starts to serve what was loaded, as the storage said. Returns whether it is
    /// served now: not yet if there is a pause first ([`starts_at`](Self::starts_at)).
    ///
    /// **Read `now` after the load**: the leases and learning mode count from it, and
    /// the earlier owner may have granted until the load.
    ///
    /// It does nothing if the resources are not those to load any more: another load
    /// was faster, the group changed, or this allocator gave them up.
    ///
    /// Source: `docs/design/failover.md`, "How a resource starts".
    pub fn finish_load(
        &mut self,
        now: I,
        load: &Load<R, I::Duration>,
        loaded: Loaded<C, T, R, Q, I::Duration>,
    ) -> bool {
        let Some(first) = load.resources.first() else {
            return false;
        };
        let is_lost = |it: &R| self.lost.get(it).is_some_and(|lost| *lost >= load.version);
        let due = self.begin_load(first);
        if due.is_none_or(|due| due.resources != load.resources)
            || load.resources.iter().any(is_lost)
        {
            return self.is_served(first);
        }
        // It serves already, without a term.
        let was_served = self.is_served(first);
        let own = load.check_validity;
        let (term, leases, complete, validity) = match loaded {
            Loaded::Leases {
                term,
                leases,
                complete,
                check_validity,
            } => (Some(term), leases, complete, own.max(check_validity)),
            Loaded::StartEmpty { term: None } if was_served => return true,
            Loaded::StartEmpty { term } => (term, Vec::new(), false, own),
            Loaded::NotYet => return was_served,
        };
        // What it granted without a term is not in the storage, whatever the mark.
        let complete = complete && !was_served && !self.ignores_marks;

        let mut saved: BTreeMap<&R, SavedResource<C, T, Q, I::Duration>> = BTreeMap::new();
        for resource in &load.resources {
            let empty = SavedResource {
                leases: Vec::new(),
                complete,
            };
            saved.insert(resource, empty);
        }
        for (resource, lease) in leases {
            if let Some(saved) = saved.get_mut(&resource) {
                saved.leases.push(lease);
            }
        }
        // The clock of the earlier owner may be slower.
        let at = now.saturating_add(validity.mul_ratio(2, 1));
        for (resource, saved) in saved {
            self.stop(resource);
            if let Some(term) = term {
                let held = Held {
                    term,
                    checked: None,
                    version: load.version,
                };
                self.terms.insert(resource.clone(), held);
            }
            self.lost.remove(resource);
            self.starting
                .insert(resource.clone(), Starting { at, saved });
        }
        self.start_due(now);
        self.is_served(first)
    }

    /// Serves the resources whose pause is over at `now`. Their leases count from now: an
    /// earlier owner may have renewed them during the pause.
    fn start_due(&mut self, now: I) {
        let due = self.starting.extract_if(.., |_, it| it.at <= now);
        for (resource, Starting { saved, .. }) in due.collect::<Vec<_>>() {
            if let Some(config) = self.waiting.remove(&resource) {
                self.allocator.take_over(now, resource, config, saved);
            }
        }
        self.note_changes();
    }

    /// As [`on_requests`](Self::on_requests), for one request.
    ///
    /// Source: Doorman server.go:726-811; `docs/design/failover.md`, "Save, then
    /// answer".
    ///
    /// # Errors
    ///
    /// That of the storage: send no response.
    pub async fn on_request(
        &mut self,
        now: I,
        request: &Request<C, T, R, Q>,
    ) -> Result<Response<T, R, Q, I::Duration>, S::Error> {
        self.start_due(now);
        let mut response = self.allocator.on_request(now, request);
        self.save_before(now, std::slice::from_mut(&mut response))
            .await?;
        Ok(response)
    }

    /// Decides several requests, one after the other, and saves what changed in one
    /// call. Returns the responses in the same order.
    ///
    /// See [`core::Allocator::on_request`](Allocator::on_request). A resource that is
    /// not served gets no grant, nor one that another allocator has taken over: this
    /// one then stops serving it.
    ///
    /// Source: Doorman server.go:726-811; `docs/design/failover.md`, "Save, then
    /// answer".
    ///
    /// # Errors
    ///
    /// That of the storage: send no response, to any of these clients. They keep their
    /// leases and ask again. The changes are saved before the next response.
    pub async fn on_requests<'a>(
        &mut self,
        now: I,
        requests: impl IntoIterator<Item = &'a Request<C, T, R, Q>>,
    ) -> Result<Vec<Response<T, R, Q, I::Duration>>, S::Error>
    where
        C: 'a,
        T: 'a,
        R: 'a,
        Q: 'a,
    {
        self.start_due(now);
        let requests = requests.into_iter();
        let mut responses: Vec<_> = requests
            .map(|request| self.allocator.on_request(now, request))
            .collect();
        self.save_before(now, &mut responses).await?;
        Ok(responses)
    }

    /// Forgets the leases that a client gives back. The storage forgets them with the
    /// next save: before the next response, or with [`on_tick`](Self::on_tick).
    ///
    /// Source: Doorman server.go:663-708.
    pub fn on_release(&mut self, now: I, release: &Release<C, T, R>) {
        self.start_due(now);
        self.allocator.on_release(now, release);
        self.note_changes();
    }

    /// Removes the expired leases of every resource, and saves what is not saved.
    ///
    /// Call it from time to time. It also saves that learning mode is over, for a
    /// resource that nobody asks for.
    ///
    /// Source: Doorman design.md:513; `docs/design/failover.md`, "What is saved".
    ///
    /// # Errors
    ///
    /// That of the storage. The changes are saved again with the next call.
    pub async fn on_tick(&mut self, now: I) -> Result<(), S::Error> {
        self.start_due(now);
        self.allocator.on_tick(now);
        self.note_changes();
        self.save(now, BTreeSet::new()).await
    }

    /// Saves all that is behind these responses, and takes out the grants of the
    /// resources that turn out to be lost.
    async fn save_before(
        &mut self,
        now: I,
        responses: &mut [Response<T, R, Q, I::Duration>],
    ) -> Result<(), S::Error> {
        self.note_changes();
        let grants = responses.iter().flat_map(|response| &response.grants);
        let granted: BTreeSet<&R> = grants.map(|grant| &grant.resource).collect();
        let answered = granted
            .into_iter()
            .flat_map(|resource| self.allocator.group(resource));
        let answered: BTreeSet<R> = answered.collect();
        if self.unsaved.is_empty() && answered.iter().all(|it| self.is_checked(now, it)) {
            return Ok(());
        }
        self.save(now, answered).await?;
        for response in responses {
            response
                .grants
                .retain(|grant| self.is_served(&grant.resource));
        }
        Ok(())
    }

    /// Whether a response at `now` needs no check that this resource is still owned. One
    /// without a term has nothing to check.
    fn is_checked(&self, now: I, resource: &R) -> bool {
        self.terms.get(resource).is_none_or(|held| {
            // A clock that went back says nothing.
            held.checked.is_some_and(|checked| {
                checked <= now && now < checked.saturating_add(self.check_validity)
            })
        })
    }

    /// Checks that `answered` is still owned, and saves what is not saved. Resources
    /// that are lost are not served any more after it. `now` is a time before the call.
    async fn save(&mut self, now: I, answered: BTreeSet<R>) -> Result<(), S::Error> {
        loop {
            // A lost resource has no term any more, so each turn has fewer.
            let named: BTreeSet<&R> = answered.iter().chain(self.unsaved.keys()).collect();
            let owned = named.into_iter().filter_map(|resource| {
                let term = self.terms.get(resource)?.term;
                let resource = resource.clone();
                Some(Owned { resource, term })
            });
            let owned: Vec<Owned<R>> = owned.collect();
            if owned.is_empty() {
                return Ok(());
            }
            let unsaved = self.unsaved.iter();
            let changes: Vec<_> = unsaved
                .flat_map(|(resource, unsaved)| unsaved.changes(resource))
                .collect();
            // Until it says that it is done, all of them stay unsaved: also if this
            // future is dropped here.
            match self.storage.save(&owned, &changes).await? {
                Saved::Done => {
                    for Owned { resource, .. } in &owned {
                        if let Some(held) = self.terms.get_mut(resource) {
                            held.checked = Some(now);
                        }
                    }
                    for resource in std::mem::take(&mut self.unsaved).into_keys() {
                        // The storage knows now that it was removed.
                        if !self.is_served(&resource) {
                            self.terms.remove(&resource);
                        }
                    }
                    return Ok(());
                }
                Saved::AnswerAnyway => return Ok(()),
                Saved::NotOwner(lost) => {
                    let lost: BTreeSet<R> = lost.into_iter().collect();
                    let all = owned.iter().map(|owned| &owned.resource);
                    let named: Vec<&R> = all.clone().filter(|it| lost.contains(it)).collect();
                    let lost: Vec<&R> = if named.is_empty() {
                        all.collect()
                    } else {
                        named
                    };
                    for resource in lost {
                        self.lose(resource);
                    }
                }
            }
        }
    }

    /// Another allocator has this resource, and with it the whole group.
    fn lose(&mut self, resource: &R) {
        for member in self.allocator.group(resource) {
            let held = self.terms.get(&member).copied();
            // One that was removed is not to be loaded.
            if let Some(held) = held.filter(|_| self.is_served(&member)) {
                self.lost.insert(member.clone(), held.version);
            }
            self.stop(&member);
        }
    }

    /// Stops serving a resource, and keeps its configuration.
    fn stop(&mut self, resource: &R) {
        if let Some(config) = self.allocator.give_up(resource) {
            self.waiting.insert(resource.clone(), config);
        }
        self.terms.remove(resource);
        self.unsaved.remove(resource);
        self.starting.remove(resource);
    }

    /// Moves the changes of the allocator to those that are not saved.
    fn note_changes(&mut self) {
        for change in self.allocator.take_changes() {
            self.note_change(change);
        }
    }

    fn note_change(&mut self, change: LeaseChange<C, T, R, Q, I::Duration>) {
        // Without a term there is nothing to save under.
        if self.terms.contains_key(change.resource()) {
            let resource = change.resource().clone();
            let unsaved = self.unsaved.entry(resource).or_insert_with(Unsaved::new);
            unsaved.add(change);
        }
    }
}
