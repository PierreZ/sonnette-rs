//! A node whose roots are on a ring.

use super::NodeConfig;
use super::tier::Tier;
use crate::{
    Allocator, DoormanRefresh, GroupAlgorithm, Id, Quantity, RefreshPolicy, Release, Request,
    ResourceConfig, Response, Ring, RingKey, Timestamp,
};

/// A [`Node`](crate::Node) whose resources have their roots on the allocators of a
/// [`Ring`].
///
/// The ring picks the root of each resource, and this node shares what the roots
/// grant between the clients below. For them it is one allocator with all the
/// resources. To the roots it is what a [`RingClient`](crate::RingClient) is: it asks
/// the owner of each resource, and when a resource moves it keeps its lease and tells
/// the new root what it has. What is below does not notice.
///
/// It goes directly below the roots. A node that is lower in the tree is a
/// [`Node`](crate::Node), because its parent is always the same.
///
/// ```
/// use sonnette_core::{
///     Client, ClientConfig, FairShare, Nanos, NanosDuration, NodeConfig, ResourceConfig, Ring,
///     RingNode,
/// };
/// use std::num::NonZeroU16;
///
/// let list = |names: &[&'static str]| -> Vec<_> {
///     names.iter().map(|name| (*name, NonZeroU16::MIN)).collect()
/// };
/// let now = Nanos(0);
/// let ring = Ring::new(1, list(&["a1", "a2", "a3"]));
/// let mut leaf: RingNode<&str, &str, &str, &str, u64, Nanos> =
///     RingNode::new(now, "leaf-1", NodeConfig::default(), ring);
/// let mut client: Client<&str, &str, &str, u64, Nanos> =
///     Client::new("machine-1", ClientConfig::default());
/// for resource in ["orders", "users", "carts"] {
///     let (lease, refresh) = (NanosDuration::from_secs(60), NanosDuration::from_secs(10));
///     let config = ResourceConfig::new(100, Box::new(FairShare), lease, refresh)?;
///     // Nobody holds a lease yet, so there is nothing to learn.
///     let config = config.with_learning_mode_duration(NanosDuration(0)).at_level(1);
///     leaf.set_resource(now, resource, config);
///     client.add(now, "shop", resource, 30);
/// }
///
/// // The client sends one request, and the leaf one for each root.
/// let request = client.poll(now).expect("something was added");
/// leaf.on_request(now, &request);
/// let mut asked = Vec::new();
/// while let Some((root, request)) = leaf.poll(now) {
///     asked.push((root, request.resources.len()));
/// }
/// assert_eq!(asked, [("a1", 1), ("a2", 2)]);
///
/// // A fourth root joins. It now owns `users` and `carts`.
/// assert!(leaf.set_ring(now, Ring::new(2, list(&["a1", "a2", "a3", "a4"]))));
/// let (root, request) = leaf.poll(now).expect("they are new for a4");
/// assert_eq!((root, request.resources.len()), ("a4", 2));
/// # Ok::<(), sonnette_core::ConfigError>(())
/// ```
///
/// The type parameters are the identifiers of the roots (`A`), and those of
/// [`Node`](crate::Node).
///
/// Source: `docs/design/ring.md`, "With a tree"; Doorman design.md:96-108, 418-426;
/// `DynamoDB` ATC'22 §4.2; `docs/design/deviations.md`, D20 to D24 and D32.
#[derive(Debug)]
pub struct RingNode<A, C, T, R, Q, I, P = DoormanRefresh<<I as Timestamp>::Duration>>
where
    Q: Quantity,
    I: Timestamp,
{
    tier: Tier<Ring<A>, A, C, T, R, Q, I, P>,
}

impl<A, C, T, R, Q, I, P> RingNode<A, C, T, R, Q, I, P>
where
    A: Id + RingKey,
    C: Id,
    T: Id,
    R: Id + RingKey,
    Q: Quantity,
    I: Timestamp,
    P: RefreshPolicy<I>,
{
    /// As [`Node::new`](crate::Node::new). `id` is unique among the clients of all the roots, and one
    /// first `seq` ([`NodeConfig::with_first_seq`]) counts for all of them.
    ///
    /// Source: Doorman server.go:439-456; `docs/design/tree.md`, "Restarts";
    /// `docs/design/ring.md`, "The client" and "With a tree".
    #[must_use]
    pub fn new(now: I, id: C, config: NodeConfig<I::Duration, P>, ring: Ring<A>) -> Self {
        Self {
            tier: Tier::new(now, id, ring, config),
        }
    }

    /// Replaces the list of roots. Returns false, and changes nothing, when its version
    /// is not above that of the current one.
    ///
    /// A resource that gets another root keeps its leases, those above and those below.
    /// The node asks the new root at the next [`poll`](Self::poll), once the request
    /// that waits there is answered or has failed, and once it has listened if it is
    /// new. **Tell the old root nothing**, as with
    /// [`RingClient::set_ring`](crate::RingClient::set_ring).
    ///
    /// Without any root in the list, the node asks nobody and its leases run out.
    ///
    /// Source: `docs/design/ring.md`, "The client" and "With a tree";
    /// `docs/design/open-questions.md`, OQ-S53 and OQ-S55.
    pub fn set_ring(&mut self, now: I, ring: Ring<A>) -> bool {
        if ring.version() <= self.ring().version() {
            return false;
        }
        self.tier.set_parents(now, ring);
        true
    }

    /// The list that the node uses.
    ///
    /// Source: `docs/design/ring.md`, "The list".
    #[must_use]
    pub fn ring(&self) -> &Ring<A> {
        self.tier.parents()
    }

    /// As [`Node::set_resource`](crate::Node::set_resource). Give a node **every** resource that something below
    /// uses, whichever root owns it: a resource that moves stays on the node.
    ///
    /// Source: Doorman design.md:420; `docs/design/ring.md`, "With a tree";
    /// `docs/design/deviations.md`, D21 and D22.
    pub fn set_resource(&mut self, now: I, resource: R, config: ResourceConfig<Q, I::Duration>) {
        self.tier.set_resource(now, resource, config);
    }

    /// As [`Node::remove_resource`](crate::Node::remove_resource).
    ///
    /// Source: `docs/design/deviations.md`, D9; `docs/design/tree.md`, "When a node
    /// asks".
    pub fn remove_resource(&mut self, resource: &R) {
        self.tier.remove_resource(resource);
    }

    /// As [`Node::set_group`](crate::Node::set_group). The resources of a group must have one ring key, so
    /// that one root owns them all ([`RingKey`]).
    ///
    /// Source: `docs/design/tree.md`, "Groups (DRF)"; `docs/design/ring.md`, "Groups
    /// (DRF)"; `docs/design/open-questions.md`, OQ-S39 and OQ-S52.
    pub fn set_group(
        &mut self,
        resources: impl IntoIterator<Item = R>,
        algorithm: Box<dyn GroupAlgorithm<Q>>,
    ) {
        self.tier.set_group(resources, algorithm);
    }

    /// As [`Node::remove_group`](crate::Node::remove_group).
    ///
    /// Source: `docs/design/dimensions.md`, "In the allocator".
    pub fn remove_group(&mut self, resource: &R) {
        self.tier.remove_group(resource);
    }

    /// As [`Node::on_request`](crate::Node::on_request).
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

    /// As [`Node::on_release`](crate::Node::on_release).
    ///
    /// Source: Doorman server.go:663-708.
    pub fn on_release(&mut self, now: I, release: &Release<C, T, R>) {
        self.tier.on_release(now, release);
    }

    /// As [`Node::on_tick`](crate::Node::on_tick).
    ///
    /// Source: Doorman design.md:513; `docs/design/deviations.md`, D15.
    pub fn on_tick(&mut self, now: I) {
        self.tier.on_tick(now);
    }

    /// A request to send now, and the root to send it to. **Call it until it returns
    /// `None`**, because several can be due.
    ///
    /// Each root has at most one request that waits for its answer. See
    /// [`Node::poll`](crate::Node::poll) for the rest.
    ///
    /// Source: Doorman server.go:228-324; `docs/design/tree.md`, "What a node asks"
    /// and "When a node asks"; `docs/design/ring.md`, "The client";
    /// `docs/design/deviations.md`, D20, D23 and D32.
    pub fn poll(&mut self, now: I) -> Option<(A, Request<C, T, R, Q>)> {
        self.tier.poll(now)
    }

    /// When [`poll`](Self::poll) will next return a request, for any root, if nothing
    /// else happens. `None` when nothing below asked for anything, or when there is
    /// nobody to ask. See [`Node::next_poll`](crate::Node::next_poll).
    ///
    /// Source: Doorman client.go:266-276; `docs/design/ring.md`, "The client".
    #[must_use]
    pub fn next_poll(&self, now: I) -> Option<I> {
        self.tier.next_poll(now)
    }

    /// Applies the answer of any of the roots, as [`Node::on_response`](crate::Node::on_response). Its `seq`
    /// tells which request it answers. What it grants for a resource that has moved
    /// since then does not count.
    ///
    /// Source: Doorman server.go:277-324; `docs/design/ring.md`, "The client";
    /// `docs/design/deviations.md`, D24; `docs/design/open-questions.md`, OQ-S57.
    pub fn on_response(&mut self, now: I, response: &Response<T, R, Q, I::Duration>) {
        self.tier.on_response(now, response);
    }

    /// As [`Node::on_send_failed`](crate::Node::on_send_failed). Only the root of that request is asked later for
    /// it.
    ///
    /// Source: Doorman client.go:334-349; `docs/design/deviations.md`, D11 and D32.
    pub fn on_send_failed(&mut self, now: I, seq: u64) {
        self.tier.on_send_failed(now, seq);
    }

    /// As [`Node::allocator`](crate::Node::allocator). The leases from above are there, whichever root granted
    /// them.
    ///
    /// Source: Doorman server.go:930-945 (`Status`).
    pub fn allocator(&self) -> &Allocator<C, T, R, Q, I> {
        self.tier.allocator()
    }
}
