//! An allocator that gets its capacity from another one.

mod config;
mod ring;
mod tier;

pub use config::NodeConfig;
pub use ring::RingNode;

use crate::{
    Allocator, DoormanRefresh, GroupAlgorithm, Id, Quantity, RefreshPolicy, Release, Request,
    ResourceConfig, Response, Timestamp,
};
use tier::{OneParent, Tier};

/// An allocator of a tree that is not its root: an [`Allocator`] for what is below,
/// and a client of its parent, the allocator above.
///
/// Below are clients, or other nodes, or both. The program passes their requests to
/// [`on_request`](Self::on_request) and sends the answers, as for an [`Allocator`]. It
/// sends what [`poll`](Self::poll) returns to the parent and passes the answer to
/// [`on_response`](Self::on_response), as for a [`Client`](crate::Client). The parent
/// is an [`Allocator`] or another node; when the roots are on a [`Ring`](crate::Ring),
/// use a [`RingNode`]. Every method takes the time on the program's
/// clock (`docs/design/open-questions.md`, OQ-S12).
///
/// For each tenant and resource, the node asks for the sum of the wants below, and the
/// grant is the capacity of this tenant in the node. A lease that it gives never
/// outlasts its own. Without a lease of its own it gives **no grant**, so the first
/// answer to a tenant that is new in the node has none.
///
/// A new node does not know what an earlier one granted. It first listens for one
/// refresh interval of what is below, and asks its parent after that. Then learning
/// mode goes on as for any allocator.
///
/// ```
/// use sonnette_core::{
///     Allocator, Client, ClientConfig, EqualWeights, FairShare, Nanos, NanosDuration, Node,
///     NodeConfig, ResourceConfig,
/// };
///
/// // The same on every allocator of the tree, but for the refresh interval.
/// let config = |level| {
///     let (lease, refresh) = (NanosDuration::from_secs(60), NanosDuration::from_secs(10));
///     let config = ResourceConfig::new(100, Box::new(FairShare), lease, refresh)?;
///     // Nobody holds a lease yet, so there is nothing to learn.
///     Ok::<_, sonnette_core::ConfigError>(
///         config.with_learning_mode_duration(NanosDuration(0)).at_level(level),
///     )
/// };
/// let now = Nanos(0);
/// let mut root: Allocator<&str, &str, &str, u64, Nanos> = Allocator::new(now, EqualWeights);
/// root.set_resource(now, "disk", config(0)?);
/// let mut leaf: Node<&str, &str, &str, u64, Nanos> =
///     Node::new(now, "leaf-1", NodeConfig::default());
/// leaf.set_resource(now, "disk", config(1)?);
/// let mut client: Client<&str, &str, &str, u64, Nanos> =
///     Client::new("machine-1", ClientConfig::default());
/// client.add(now, "shop", "disk", 30);
///
/// // The leaf has no lease yet, so it gives no grant, and asks the root.
/// let request = client.poll(now).expect("something was added");
/// assert!(leaf.on_request(now, &request).grants.is_empty());
/// let above = leaf.poll(now).expect("the tenant is new");
/// leaf.on_response(now, &root.on_request(now, &above));
///
/// // The client asks again.
/// let retry = client.next_poll(now).expect("it uses something");
/// assert_eq!(leaf.on_request(retry, &request).grants[0].capacity, 30);
/// # Ok::<(), sonnette_core::ConfigError>(())
/// ```
///
/// The type parameters are those of [`Allocator`], and the refresh policy (`P`). A node
/// has an identifier of the same type as the clients (`C`), because its parent can
/// serve both. It has no weights: only the root splits between tenants.
///
/// Source: Doorman design.md:96-108, 204-220, 418-426 and server.go:228-324;
/// `docs/design/tree.md`; `docs/design/deviations.md`, D20 to D24.
#[derive(Debug)]
pub struct Node<C, T, R, Q, I, P = DoormanRefresh<<I as Timestamp>::Duration>>
where
    Q: Quantity,
    I: Timestamp,
{
    tier: Tier<OneParent, (), C, T, R, Q, I, P>,
}

impl<C, T, R, Q, I, P> Node<C, T, R, Q, I, P>
where
    C: Id,
    T: Id,
    R: Id,
    Q: Quantity,
    I: Timestamp,
    P: RefreshPolicy<I>,
{
    /// A node with no resource and no lease. `id` is its identifier at its parent,
    /// unique among the clients of the parent. The listening and the learning mode of
    /// every resource count from `now`.
    ///
    /// Create a new one each time the program becomes the active process of the node,
    /// with the same `id` and a higher first `seq`
    /// ([`NodeConfig::with_first_seq`]).
    ///
    /// Source: Doorman server.go:439-456 (a new master starts empty);
    /// `docs/design/tree.md`, "Restarts"; `docs/design/deviations.md`, D21.
    #[must_use]
    pub fn new(now: I, id: C, config: NodeConfig<I::Duration, P>) -> Self {
        Self {
            tier: Tier::new(now, id, OneParent, config),
        }
    }

    /// Adds a resource, or replaces its configuration, as
    /// [`Allocator::set_resource`]. The capacity and the safe capacity of `config`
    /// are not used: both come from the parent
    /// ([`ResourceConfig::with_capacity_from_parent`]).
    ///
    /// The algorithm must be that of the root. [`ResourceConfig::at_level`] gives the
    /// refresh interval.
    ///
    /// The node listens for one refresh interval after its start, or for the learning
    /// mode if that is shorter. Without a learning mode it asks at once. As for
    /// learning mode, a new configuration does not move the end.
    ///
    /// Source: Doorman design.md:420; `docs/design/tree.md`, "Restarts";
    /// `docs/design/deviations.md`, D21 and D22.
    pub fn set_resource(&mut self, now: I, resource: R, config: ResourceConfig<Q, I::Duration>) {
        self.tier.set_resource(now, resource, config);
    }

    /// Forgets a resource, as [`Allocator::remove_resource`]. The node does not ask
    /// for it any more, and the parent counts its lease until that expires.
    ///
    /// Source: `docs/design/deviations.md`, D9; `docs/design/tree.md`, "When a node
    /// asks".
    pub fn remove_resource(&mut self, resource: &R) {
        self.tier.remove_resource(resource);
    }

    /// Decides these resources together, as [`Allocator::set_group`]. The root and
    /// every node must have the same groups.
    ///
    /// Source: `docs/design/tree.md`, "Groups (DRF)";
    /// `docs/design/open-questions.md`, OQ-S39.
    pub fn set_group(
        &mut self,
        resources: impl IntoIterator<Item = R>,
        algorithm: Box<dyn GroupAlgorithm<Q>>,
    ) {
        self.tier.set_group(resources, algorithm);
    }

    /// Ends the group that `resource` is in, as [`Allocator::remove_group`].
    ///
    /// Source: `docs/design/dimensions.md`, "In the allocator".
    pub fn remove_group(&mut self, resource: &R) {
        self.tier.remove_group(resource);
    }

    /// Answers a client or a node below, as [`Allocator::on_request`]. What changed
    /// below can bring the next request to the parent forward: see
    /// [`next_poll`](Self::next_poll).
    ///
    /// Source: Doorman server.go:726-811 and 813-895; `docs/design/tree.md`, "The
    /// lease of a node".
    pub fn on_request(
        &mut self,
        now: I,
        request: &Request<C, T, R, Q>,
    ) -> Response<T, R, Q, I::Duration> {
        self.tier.on_request(now, request)
    }

    /// Forgets the leases that a client or a node below gives back, as
    /// [`Allocator::on_release`].
    ///
    /// Source: Doorman server.go:663-708.
    pub fn on_release(&mut self, now: I, release: &Release<C, T, R>) {
        self.tier.on_release(now, release);
    }

    /// Removes the expired leases of every resource. It is optional: a request to the
    /// parent never has the wants of a lease that has expired. It can bring that
    /// request forward.
    ///
    /// Source: Doorman design.md:513; `docs/design/deviations.md`, D15.
    pub fn on_tick(&mut self, now: I) {
        self.tier.on_tick(now);
    }

    /// The request to send to the parent now, if one is due, as
    /// [`Client::poll`](crate::Client::poll).
    ///
    /// It has one entry for each tenant and resource that something below uses. When
    /// nothing uses one any more, the node asks for zero of it, and leaves it out
    /// once that is answered. It never sends a release.
    ///
    /// Source: Doorman server.go:228-324 (`performRequests`) and
    /// doorman.proto:73-83; design.md:548-576; `docs/design/tree.md`, "What a node
    /// asks" and "When a node asks"; `docs/design/deviations.md`, D20 and D23.
    pub fn poll(&mut self, now: I) -> Option<Request<C, T, R, Q>> {
        let ((), request) = self.tier.poll(now)?;
        Some(request)
    }

    /// When [`poll`](Self::poll) will next return a request if nothing else happens,
    /// as [`Client::next_poll`](crate::Client::next_poll). It is `None` when nothing
    /// below asked for anything.
    ///
    /// A lease below that expires until then can make that request needless. So ask
    /// again when `poll` returns nothing.
    ///
    /// Source: Doorman client.go:266-276; `docs/design/tree.md`, "Restarts" (the
    /// listening).
    #[must_use]
    pub fn next_poll(&self, now: I) -> Option<I> {
        self.tier.next_poll(now)
    }

    /// Applies the answer of the parent. It counts under the rules of
    /// [`Client::on_response`](crate::Client::on_response), and each grant is the
    /// capacity of its tenant from now on ([`Allocator::set_parent_lease`]).
    ///
    /// Source: Doorman server.go:277-324; `docs/design/tree.md`, "The lease of a
    /// node"; `docs/design/deviations.md`, D3, D4 and D24.
    pub fn on_response(&mut self, now: I, response: &Response<T, R, Q, I::Duration>) {
        self.tier.on_response(now, response);
    }

    /// Tells the node that a request to the parent could not be sent, as
    /// [`Client::on_send_failed`](crate::Client::on_send_failed).
    ///
    /// Source: Doorman client.go:334-349; `docs/design/deviations.md`, D11.
    pub fn on_send_failed(&mut self, now: I, seq: u64) {
        self.tier.on_send_failed(now, seq);
    }

    /// The allocator for what is below, to read its status, its leases, and the leases
    /// that it has from the parent.
    ///
    /// Source: Doorman server.go:930-945 (`Status`).
    pub fn allocator(&self) -> &Allocator<C, T, R, Q, I> {
        self.tier.allocator()
    }
}

#[cfg(test)]
mod tests;
