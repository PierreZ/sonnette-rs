//! An allocator, in a process of its own.
//!
//! On a ring there are several. Each one serves what it owns by its own list
//! (`docs/design/ring.md`), and grants nothing for the rest. In a tree, this one is
//! the root, and the module `node` has the others.
//!
//! On most seeds it keeps nothing on a disk: each boot has a new [`Allocator`]
//! with no lease, so each boot starts in learning mode. On the others it is a
//! [`StoredAllocator`], and loads its leases from the storage of the run
//! (`docs/design/failover.md`, "Stored leases").

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::SocketAddr;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use async_trait::async_trait;
use moonpool_sim::{
    DatagramProvider, DatagramSocket, Process, SimContext, SimulationResult, TimeProvider,
};
use sonnette::core::Allocator;
use sonnette::{
    LeaseChange, LeaseStorage, Load, Loaded, Nanos, NanosDuration, Release, Request,
    ResourceConfig, Response, Ring, SavedResource, StoredAllocator,
};

use crate::event::{
    AllocatorId, ClientId, Key, LastWord, Member, Registry, ResourceId, Settings, TenantId, What,
    nanos,
};
use crate::node;
use crate::planted::{self, Break};
use crate::ring::RingPlan;
use crate::storage::{Failed, Storage};
use crate::tree::TreePlan;
use crate::wire::{LARGEST, Message, PORT};
use crate::workload::{Plan, PlannedResource, TenantWeights};

/// The group of the allocators, and the name of its process.
pub const GROUP: &str = "allocator";

/// How often it removes the expired leases of every resource.
pub(crate) const TICK: NanosDuration = NanosDuration::from_secs(1);

/// How often one that is out of order looks if it can start.
const REST: Duration = Duration::from_millis(250);

/// The process of an allocator.
#[derive(Clone, Copy, Debug, Default)]
pub struct AllocatorProcess;

#[async_trait]
impl Process for AllocatorProcess {
    fn name(&self) -> &'static str {
        GROUP
    }

    async fn run(&mut self, ctx: &SimContext) -> SimulationResult<()> {
        let (registry, plan) = Registry::ready(ctx).await?;
        let at = format!("{}:{PORT}", ctx.my_ip());
        let id = ctx.client_id() as AllocatorId;
        loop {
            while registry.is_off(id) {
                moonpool_sim::select! {
                    () = ctx.shutdown().cancelled() => return Ok(()),
                    _ = ctx.time().sleep(REST) => {}
                }
            }
            let is_node = |tree: &TreePlan| tree.parents.contains_key(&id);
            let end = if plan.tree.as_ref().is_some_and(is_node) {
                node::serve(ctx, id, &at, &registry, &plan).await?
            } else {
                serve(ctx, id, &at, &registry, &plan).await?
            };
            if let End::Shutdown = end {
                return Ok(());
            }
        }
    }
}

/// Why an allocator stops.
pub(crate) enum End {
    /// The simulation asks for it.
    Shutdown,
    /// The plan has it out of order from now on.
    Off,
}

/// One life of an allocator. All that it has is gone after it.
async fn serve(
    ctx: &SimContext,
    id: AllocatorId,
    at: &str,
    registry: &Registry,
    plan: &Arc<Plan>,
) -> SimulationResult<End> {
    let socket = ctx.network().bind_udp(at).await?;
    let now = || Nanos(nanos(ctx.time().now()));
    let _last = LastWord(registry.clone(), What::AllocatorStopped { allocator: id });
    let storage = plan.storage.clone().map(|storage| Storage {
        allocator: id,
        plan: storage,
        registry: registry.clone(),
        time: ctx.time().clone(),
        random: ctx.random().clone(),
        planted: plan.planted,
        forgotten: Arc::default(),
    });
    let mut server = Server::boot(now(), id, plan.clone(), registry.clone(), storage);
    let mut loads = Loads::default();
    let mut tick = now().0 + TICK.0;
    let mut inbox = Inbox::new(ctx, socket);
    loop {
        loads.start(&server);
        let mut loaded = None;
        if inbox.messages.is_empty() {
            let wake = server.next_start().map_or(tick, |start| start.0.min(tick));
            let wait = Duration::from_nanos(wake.saturating_sub(now().0));
            let next = async {
                moonpool_sim::select! {
                    loaded = loads.next() => Some(loaded),
                    _ = ctx.time().sleep(wait) => None,
                }
            };
            match inbox.during(next, true).await? {
                During::Shutdown => return Ok(End::Shutdown),
                During::Message => {}
                During::Done(next) => loaded = next,
            }
        }
        if registry.is_off(id) {
            return Ok(End::Off);
        }
        // Before any decision, so that a change counts from its instant.
        server.start_due(now());
        server.follow_settings(now());
        server.follow_list(now());
        if let Some((load, loaded)) = loaded {
            // It counts the leases from now, which is after the load.
            server.finish_load(now(), &load, loaded);
        }
        if now().0 >= tick {
            let saved = inbox.during(server.on_tick(now()), false).await?;
            let During::Done(()) = saved else {
                return Ok(End::Shutdown);
            };
            tick = now().0 + TICK.0;
            loads.failed.clear();
        }
        while let Some(release) = inbox.next_release() {
            server.on_release(now(), &release);
        }
        let (requests, from) = inbox.next_requests();
        if requests.is_empty() {
            continue;
        }
        // Those that arrive during the save are decided together after it.
        let at = now();
        let mut answers = server.decide_all(at, &requests);
        if plan.planted == Some(Break::AnswersBeforeTheSave) {
            let early = std::mem::take(&mut answers);
            answer(&server, &inbox.socket, &requests, &from, early.clone()).await;
            let saved = server.save(at, &requests, early);
            if let During::Shutdown = inbox.during(saved, false).await? {
                return Ok(End::Shutdown);
            }
            continue;
        }
        let saved = server.save(at, &requests, answers);
        let During::Done(answers) = inbox.during(saved, false).await? else {
            return Ok(End::Shutdown);
        };
        answer(&server, &inbox.socket, &requests, &from, answers).await;
    }
}

/// Sends the answers to these requests.
async fn answer(
    server: &Server,
    socket: &impl DatagramSocket,
    requests: &[Asked],
    from: &[SocketAddr],
    answers: Vec<Answer>,
) {
    for (response, (request, from)) in answers.into_iter().zip(requests.iter().zip(from)) {
        server.sends(request);
        let datagram = Message::Response(response).encode();
        // The client asks again if this fails.
        let _ = socket.send_to(&datagram, *from).await;
    }
}

type Asked = Request<ClientId, TenantId, ResourceId>;
type Answer = Response<TenantId, ResourceId>;

/// What ended a wait.
enum During<T> {
    /// The simulation asks to stop.
    Shutdown,
    /// A message arrived.
    Message,
    Done(T),
}

/// The messages that nobody has looked at yet.
struct Inbox<'a, S> {
    ctx: &'a SimContext,
    socket: S,
    datagram: Vec<u8>,
    messages: VecDeque<(Message, SocketAddr)>,
}

impl<'a, S: DatagramSocket> Inbox<'a, S> {
    fn new(ctx: &'a SimContext, socket: S) -> Self {
        Self {
            ctx,
            socket,
            datagram: vec![0; LARGEST],
            messages: VecDeque::new(),
        }
    }

    /// Waits for `future`, and takes in what arrives. The first message ends the
    /// wait if `or_message`.
    async fn during<F: Future>(
        &mut self,
        future: F,
        or_message: bool,
    ) -> SimulationResult<During<F::Output>> {
        let mut future = pin!(future);
        loop {
            let (length, from) = moonpool_sim::select! {
                () = self.ctx.shutdown().cancelled() => return Ok(During::Shutdown),
                done = &mut future => return Ok(During::Done(done)),
                received = self.socket.recv_from(&mut self.datagram) => received?,
            };
            if let Some(message) = Message::decode(&self.datagram[..length]) {
                self.messages.push_back((message, from));
                if or_message {
                    return Ok(During::Message);
                }
            }
        }
    }

    /// The first message, if it is a release.
    fn next_release(&mut self) -> Option<Release<ClientId, TenantId, ResourceId>> {
        // Nobody sends a response to an allocator.
        let is_response = |(message, _): &mut _| matches!(message, Message::Response(_));
        while self.messages.pop_front_if(is_response).is_some() {}
        let is_release = |(message, _): &mut _| matches!(message, Message::Release(_));
        match self.messages.pop_front_if(is_release)?.0 {
            Message::Release(release) => Some(release),
            _ => None,
        }
    }

    /// The requests before anything else, with their senders.
    fn next_requests(&mut self) -> (Vec<Asked>, Vec<SocketAddr>) {
        let mut requests = (Vec::new(), Vec::new());
        let is_request = |(message, _): &mut _| matches!(message, Message::Request(_));
        while let Some((Message::Request(request), from)) = self.messages.pop_front_if(is_request) {
            requests.0.push(request);
            requests.1.push(from);
        }
        requests
    }
}

type Outcome = Result<Loaded<ClientId, TenantId, ResourceId>, Failed>;
type Loading = Pin<Box<dyn Future<Output = Outcome> + Send>>;

/// The loads that run while the allocator answers for its other resources.
#[derive(Default)]
struct Loads {
    /// By their first resource.
    running: BTreeMap<ResourceId, (Load<ResourceId>, Loading)>,
    /// Those that gave nothing, until the next tick.
    failed: BTreeSet<ResourceId>,
}

impl Loads {
    /// Starts each load that is due.
    fn start(&mut self, server: &Server) {
        let Some(stored) = &server.stored else {
            return;
        };
        for load in stored.loads() {
            let first = load.resources[0];
            if self.running.contains_key(&first) || self.failed.contains(&first) {
                continue;
            }
            let (storage, of) = (stored.storage().clone(), load.clone());
            let loading = async move {
                storage
                    .load(&of.resources, of.version, of.check_validity)
                    .await
            };
            self.running.insert(first, (load, Box::pin(loading)));
        }
    }

    /// The next load that is over. Waits for ever if there is none.
    async fn next(&mut self) -> (Load<ResourceId>, Outcome) {
        std::future::poll_fn(|cx| {
            for (first, (_, loading)) in &mut self.running {
                if let Poll::Ready(outcome) = loading.as_mut().poll(cx) {
                    let first = *first;
                    if !matches!(outcome, Ok(Loaded::Leases { .. })) {
                        self.failed.insert(first);
                    }
                    let (load, _) = self.running.remove(&first).expect("it was running");
                    return Poll::Ready((load, outcome));
                }
            }
            Poll::Pending
        })
        .await
    }
}

type Memory = Allocator<ClientId, TenantId, ResourceId, u64, Nanos, TenantWeights>;
type Stored = StoredAllocator<ClientId, TenantId, ResourceId, Storage, TenantWeights>;

/// An allocator that writes what it does to the event stream.
///
/// With a storage, `stored` answers, and `allocator` is a twin that gets the same
/// calls at the same times. A [`StoredAllocator`] shows its decisions only once
/// they are saved, and the judges need those whose save fails or is cut off too.
/// The two are compared after each call.
struct Server {
    id: AllocatorId,
    stored: Option<Stored>,
    /// What is loaded, while an earlier owner may still answer.
    starting: Vec<(Load<ResourceId>, Loaded<ClientId, TenantId, ResourceId>)>,
    allocator: Memory,
    /// The leases that the changes tell of: a second copy of the books.
    leases: BTreeMap<Key, u64>,
    registry: Registry,
    plan: Arc<Plan>,
    settings: Settings,
    /// The version of its list, and what it owns by it. Without a ring, it owns
    /// everything.
    list: Option<u64>,
    owned: BTreeSet<ResourceId>,
}

impl Server {
    fn boot(
        now: Nanos,
        id: AllocatorId,
        plan: Arc<Plan>,
        registry: Registry,
        storage: Option<Storage>,
    ) -> Self {
        registry.record(What::AllocatorBooted { allocator: id });
        let settings = registry.settings(None).expect("the run has started");
        let weights = planted::weights(&plan, settings.weights.clone());
        let mut allocator = Allocator::new(now, weights.clone());
        allocator.record_changes();
        let stored = storage.map(|storage| {
            let validity = storage.plan.check_validity;
            StoredAllocator::new(now, weights, storage).with_check_validity(validity)
        });
        let mut server = Self {
            id,
            stored,
            starting: Vec::new(),
            allocator,
            leases: BTreeMap::new(),
            registry,
            plan,
            settings,
            list: None,
            owned: BTreeSet::new(),
        };
        // Also what it does not own yet: a group is always whole here.
        let group = server.plan.group();
        let planted = server.plan.planted;
        if let Some(stored) = &mut server.stored {
            stored.set_group(group.clone(), planted::group_algorithm(planted));
        }
        server
            .allocator
            .set_group(group, planted::group_algorithm(planted));
        if server.plan.ring.is_some() {
            server.follow_list(now);
        } else {
            server.owned = server.plan.resources.keys().copied().collect();
            for resource in server.owned.clone() {
                server.configure(now, resource);
            }
            // It frees no lease.
            server.allocator.take_changes();
        }
        server
    }

    /// Takes the new settings, if there are any.
    fn follow_settings(&mut self, now: Nanos) {
        let Some(new) = self.registry.settings(Some(self.settings.version)) else {
            return;
        };
        let weights = planted::weights(&self.plan, new.weights.clone());
        self.allocator.set_weights(weights.clone());
        if let Some(stored) = &mut self.stored {
            stored.set_weights(weights);
        }
        let old = std::mem::replace(&mut self.settings, new).capacities;
        for (resource, capacity) in self.settings.capacities.clone() {
            if old.get(&resource) != Some(&capacity) && self.owned.contains(&resource) {
                self.configure(now, resource);
                // It frees no lease.
                self.allocator.take_changes();
            }
        }
    }

    /// Gives a resource its configuration of now. One that is not loaded yet is not
    /// served, so the stream does not have it.
    fn configure(&mut self, now: Nanos, resource: ResourceId) {
        let config = self.config(resource);
        if let Some(stored) = &mut self.stored {
            stored.set_resource(now, resource, config);
            if !stored.is_served(&resource) {
                return;
            }
        }
        let config = self.configured(resource);
        self.allocator.set_resource(now, resource, config);
    }

    /// Takes a new list of allocators, if one has reached it. As the program of
    /// `docs/design/ring.md`, "A resource moves".
    ///
    /// Lists can come late and in the wrong order, so it can jump over some. Then
    /// `Ring::moves` starts again what it still owns.
    fn follow_list(&mut self, now: Nanos) {
        let plan = self.plan.clone();
        let Some(ring) = &plan.ring else {
            return;
        };
        let member = Member::Allocator(self.id);
        let Some(version) = self.registry.list(member, self.list) else {
            return;
        };
        self.registry.record(What::ListSeen { member, version });
        // One that starts owned nothing before.
        let before = self.list.replace(version);
        let before = before.map_or_else(
            || Ring::new(0, []),
            |it| {
                if plan.planted == Some(Break::IgnoresAMissedList) {
                    ring.ring_as(it, version - 1)
                } else {
                    ring.ring(it)
                }
            },
        );
        self.move_to(now, ring, &before, version);
        // They say that the new books are empty.
        self.allocator.take_changes();
    }

    fn move_to(&mut self, now: Nanos, ring: &RingPlan, before: &Ring<AllocatorId>, version: u64) {
        let resources: Vec<_> = self
            .plan
            .resources
            .keys()
            .map(|it| ring.placed(*it))
            .collect();
        let moves = before.moves(&ring.ring(version), &self.id, resources);
        let moves = moves.expect("a newer list");
        let allocator = self.id;
        for placed in moves.given_up {
            let resource = placed.resource;
            if let Some(stored) = &mut self.stored {
                stored.give_up(&resource);
            }
            self.owned.remove(&resource);
            self.forget(resource);
        }
        if let Some(stored) = &mut self.stored {
            stored.set_list_version(version);
        }
        for placed in moves.gained {
            let resource = placed.resource;
            self.owned.insert(resource);
            if self.stored.is_some() {
                self.configure(now, resource);
                continue;
            }
            self.registry.record(What::ResourceGained {
                allocator,
                resource,
            });
            let config = self.configured(resource);
            let saved = SavedResource {
                leases: Vec::new(),
                complete: self.plan.planted == Some(Break::NewOwnerNeverLearns),
            };
            self.allocator.take_over(now, resource, config, saved);
        }
    }

    /// Does not serve a resource any more. It did not if its load was not over.
    fn forget(&mut self, resource: ResourceId) {
        if self.allocator.give_up(&resource).is_some() {
            self.leases.retain(|key, _| key.resource != resource);
            self.registry.record(What::ResourceGivenUp {
                allocator: self.id,
                resource,
            });
        }
    }

    /// When the next pause after a load is over.
    fn next_start(&self) -> Option<Nanos> {
        let stored = self.stored.as_ref()?;
        let starts = self.starting.iter();
        let starts = starts.filter_map(|(load, _)| stored.starts_at(&load.resources[0]));
        starts.min()
    }

    /// Serves what is loaded and whose pause is over.
    fn start_due(&mut self, now: Nanos) {
        let Some(stored) = &mut self.stored else {
            return;
        };
        // One that was given up during its pause has no start any more.
        self.starting
            .retain(|(load, _)| stored.starts_at(&load.resources[0]).is_some());
        let is_due = |(load, _): &mut (Load<ResourceId>, _)| {
            let start = stored.starts_at(&load.resources[0]);
            start.is_some_and(|start| start <= now)
        };
        let due: Vec<_> = self.starting.extract_if(.., is_due).collect();
        let Some((load, _)) = due.first() else {
            return;
        };
        // Any call with the time starts all of them at once, so the twin takes all of
        // them before the two are compared.
        let first = load.resources[0];
        let config = self.config(first);
        let stored = self.stored.as_mut().expect("it has loaded");
        stored.set_resource(now, first, config);
        for (load, loaded) in due {
            self.serve(now, &load, loaded);
        }
        self.compare(now);
    }

    /// Serves what a load brought, if it is still due, at once or after a pause.
    fn finish_load(&mut self, now: Nanos, load: &Load<ResourceId>, loaded: Outcome) {
        let Some(stored) = &mut self.stored else {
            return;
        };
        let Ok(mut loaded) = loaded else {
            return;
        };
        let mut load = load.clone();
        if self.plan.planted == Some(Break::NeverPauses)
            && let Loaded::Leases { check_validity, .. } = &mut loaded
        {
            *check_validity = NanosDuration(0);
            load.check_validity = NanosDuration(0);
        }
        if stored.finish_load(now, &load, loaded.clone()) {
            self.serve(now, &load, loaded);
            self.compare(now);
        } else if stored.starts_at(&load.resources[0]).is_some() {
            self.starting.push((load, loaded));
        }
    }

    /// The twin of `stored` serves what was loaded.
    fn serve(
        &mut self,
        now: Nanos,
        load: &Load<ResourceId>,
        loaded: Loaded<ClientId, TenantId, ResourceId>,
    ) {
        let allocator = self.id;
        let Loaded::Leases {
            term,
            leases,
            complete,
            ..
        } = loaded
        else {
            unreachable!("this storage always gives a term");
        };
        for &resource in &load.resources {
            let of_this = leases.iter().filter(|(it, _)| *it == resource);
            let leases: Vec<_> = of_this.map(|(_, lease)| lease.clone()).collect();
            for lease in &leases {
                let key = Key {
                    client: lease.client,
                    tenant: lease.tenant,
                    resource,
                };
                let capacity = lease.has;
                self.leases.insert(key, capacity);
                self.registry.record(What::LeaseLoaded {
                    allocator,
                    key,
                    capacity,
                });
            }
            self.registry.record(What::ResourceLoaded {
                allocator,
                resource,
                term,
                version: load.version,
                complete,
            });
            let config = self.configured(resource);
            let saved = SavedResource { leases, complete };
            self.allocator.take_over(now, resource, config, saved);
        }
        // They are in the storage, or say that it is not complete.
        self.allocator.take_changes();
    }

    /// Forgets the resources that turned out at a save to have another owner, and
    /// checks that the twins are the same.
    fn compare(&mut self, now: Nanos) {
        let Some(stored) = &self.stored else {
            return;
        };
        let served = self.allocator.resources();
        let lost: Vec<_> = served.filter(|it| !stored.is_served(it)).copied().collect();
        for resource in lost {
            self.registry.record(What::ResourceLost {
                allocator: self.id,
                resource,
            });
            self.forget(resource);
        }
        let Some(stored) = &self.stored else {
            return;
        };
        let status = |allocator: &Memory| {
            let resources = allocator.resources();
            let status = resources.map(|it| (*it, allocator.status(now, it)));
            status.collect::<BTreeMap<_, _>>()
        };
        assert_eq!(status(stored.allocator()), status(&self.allocator));
    }

    fn planned(&self, resource: ResourceId) -> PlannedResource {
        PlannedResource {
            capacity: self.settings.capacities[&resource],
            ..self.plan.resources[&resource]
        }
    }

    fn config(&self, resource: ResourceId) -> ResourceConfig {
        planted::config(self.plan.planted, self.planned(resource))
    }

    /// The configuration of a resource with its capacity of now. It goes to the
    /// stream too.
    fn configured(&self, resource: ResourceId) -> ResourceConfig {
        let config = self.planned(resource).config();
        self.registry.record(What::ResourceConfigured {
            allocator: self.id,
            resource,
            capacity: config.capacity(),
            lease_length: config.lease_length().0,
            refresh_interval: config.refresh_interval().0,
            learning_mode_duration: config.learning_mode_duration().0,
        });
        self.config(resource)
    }

    /// What the allocator hears of the requests: with no bug, what they say.
    fn heard(&self, request: &Asked) -> Asked {
        let mut request = request.clone();
        for entry in &mut request.resources {
            entry.has = planted::has(self.plan.planted, entry.has, entry.wants);
        }
        request
    }

    fn decide_all(&mut self, now: Nanos, requests: &[Asked]) -> Vec<Answer> {
        self.start_due(now);
        let decided = requests.iter().map(|request| self.decide(now, request));
        decided.collect()
    }

    /// Of the responses that were `decided` at `now`, those that may leave: all of
    /// them, or none if their leases could not be saved.
    async fn save(
        &mut self,
        now: Nanos,
        requests: &[Asked],
        mut decided: Vec<Answer>,
    ) -> Vec<Answer> {
        let heard: Vec<_> = requests.iter().map(|it| self.heard(it)).collect();
        let Some(stored) = &mut self.stored else {
            return decided;
        };
        let saved = stored.on_requests(now, &heard).await;
        self.compare(now);
        let Ok(responses) = saved else {
            for request in requests {
                self.registry.record(What::ResponseWithheld {
                    allocator: self.id,
                    client: request.client,
                    seq: request.seq,
                });
            }
            return Vec::new();
        };
        for response in &mut decided {
            let grants = &mut response.grants;
            grants.retain(|grant| self.allocator.has_resource(&grant.resource));
        }
        assert_eq!(responses, decided, "a storage changes no decision");
        responses
    }

    /// The response to `request` leaves now.
    fn sends(&self, request: &Asked) {
        if self.stored.is_some() {
            self.registry.record(What::ResponseSent {
                allocator: self.id,
                client: request.client,
                seq: request.seq,
            });
        }
    }

    fn decide(&mut self, now: Nanos, request: &Asked) -> Answer {
        let response = self.allocator.on_request(now, &self.heard(request));
        // The leases that expired come first for each resource, or for all its
        // group, and then its grants, in order. One that repeats the last one is
        // no change.
        let group = self.plan.group();
        let mut changes = self.allocator.take_changes().into_iter().peekable();
        for grant in &response.grants {
            let key = Key {
                client: request.client,
                tenant: grant.tenant,
                resource: grant.resource,
            };
            let is_before = |change: &Change| {
                let both = [change.resource(), &key.resource];
                let is_together = both[0] == both[1] || both.iter().all(|it| group.contains(it));
                is_together && !matches!(change, Change::Set { .. })
            };
            let mut before = Vec::new();
            while let Some(change) = changes.next_if(is_before) {
                before.push(change);
            }
            self.record_freed(before, false);
            let is_this = |change: &Change| {
                matches!(change, Change::Set { resource, lease }
                    if (*resource, lease.tenant) == (key.resource, key.tenant))
            };
            if let Some(Change::Set { lease, .. }) = changes.next_if(is_this) {
                assert_eq!((lease.client, lease.has), (key.client, grant.capacity));
                self.leases.insert(key, lease.has);
            }
            assert_eq!(self.leases.get(&key), Some(&grant.capacity));
            let books = self.books(key.resource);
            let mut entries = request.resources.iter();
            let entry = entries
                .find(|entry| (entry.tenant, entry.resource) == (key.tenant, key.resource))
                .expect("a grant answers an entry of the request");
            let status = self.allocator.status(now, &key.resource);
            self.registry.record(What::Granted {
                allocator: self.id,
                key,
                seq: request.seq,
                wants: entry.wants,
                has: entry.has,
                capacity: grant.capacity,
                lease_length: grant.lease_length.0,
                refresh_interval: grant.refresh_interval.0,
                safe_capacity: grant.safe_capacity,
                learning: status.is_some_and(|status| status.in_learning_mode),
                books,
            });
        }
        assert!(changes.next().is_none(), "a lease comes with a grant");
        for grant in &response.grants {
            let status = self.allocator.status(now, &grant.resource);
            let books = self.books(grant.resource);
            assert_eq!(status.map(|status| status.sum_has), Some(books));
        }
        response
    }

    fn on_release(&mut self, now: Nanos, release: &Release<ClientId, TenantId, ResourceId>) {
        self.start_due(now);
        if let Some(stored) = &mut self.stored {
            stored.on_release(now, release);
        }
        self.allocator.on_release(now, release);
        let changes = self.allocator.take_changes();
        self.record_freed(changes, true);
    }

    async fn on_tick(&mut self, now: Nanos) {
        self.start_due(now);
        self.allocator.on_tick(now);
        let changes = self.allocator.take_changes();
        self.record_freed(changes, false);
        if let Some(stored) = &mut self.stored {
            // What a save does not save goes out with the next one.
            let _ = stored.on_tick(now).await;
            self.compare(now);
        }
    }

    /// The sum of the leases of a resource.
    fn books(&self, resource: ResourceId) -> u128 {
        let leases = self
            .leases
            .iter()
            .filter(|(key, _)| key.resource == resource);
        leases.map(|(_, has)| u128::from(*has)).sum()
    }

    /// Records the leases that are gone. The books are those after all of them.
    fn record_freed(&mut self, changes: Vec<Change>, released: bool) {
        let mut freed = Vec::new();
        for change in changes {
            if let Change::Gone {
                resource,
                tenant,
                client,
            } = change
            {
                let key = Key {
                    client,
                    tenant,
                    resource,
                };
                assert!(self.leases.remove(&key).is_some(), "it had this lease");
                freed.push(key);
            }
        }
        for key in freed {
            let books = self.books(key.resource);
            self.registry.record(What::Freed {
                allocator: self.id,
                key,
                released,
                books,
            });
        }
    }
}

type Change = LeaseChange<ClientId, TenantId, ResourceId>;
