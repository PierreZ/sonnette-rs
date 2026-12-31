//! What the library needs from a storage.

use crate::NanosDuration;
use crate::core::{LeaseChange, SavedLease};
use std::rc::Rc;
use std::sync::Arc;

/// Where a [`StoredAllocator`](crate::StoredAllocator) saves its leases. Your
/// program implements it, for example with a database.
///
/// The parameters are the identifiers of clients (`C`), tenants (`T`) and
/// resources (`R`), the quantity (`Q`) and the length of time (`D`).
///
/// ```
/// use sonnette::{LeaseChange, LeaseStorage, Loaded, NanosDuration, Owned, Saved};
///
/// struct Database;
///
/// impl LeaseStorage<String, String, String> for Database {
///     type Error = std::io::Error;
///
///     async fn load(
///         &self,
///         resources: &[String],
///         version: u64,
///         check_validity: NanosDuration,
///     ) -> Result<Loaded<String, String, String>, Self::Error> {
///         // One transaction: take the resources over, and read their leases.
/// #       let _ = (resources, version, check_validity);
///         Ok(Loaded::NotYet)
///     }
///
///     async fn save(
///         &self,
///         owned: &[Owned<String>],
///         changes: &[LeaseChange<String, String, String>],
///     ) -> Result<Saved<String>, Self::Error> {
///         // One transaction: check the terms, and write the changes.
/// #       let _ = (owned, changes);
///         Ok(Saved::Done)
///     }
/// }
/// ```
///
/// # The contract
///
/// For each resource, a storage has a **term**, the highest **version** and the longest
/// **check validity** of a load, the leases, and whether it is complete
/// ([`LeaseChange`]).
///
/// 1. **A load takes over**, all of `resources` or none. It gives them a new term,
///    above every earlier one, in the transaction that reads their leases. From
///    then on no save with an earlier term changes them.
/// 2. **A load with a lower version is refused**: it changes nothing, and the
///    owner stays. The same version takes over: it is the same allocator after a
///    restart. Only a program with several allocators uses the version (see
///    [`set_list_version`](crate::StoredAllocator::set_list_version)).
/// 3. **A save checks every term of `owned`**, also when there is no change. If one
///    is not the current term, the save writes nothing for that resource, and
///    returns [`Saved::NotOwner`] with each such resource.
/// 4. **A save is all or nothing** for the resources that are still owned. To save
///    the same changes two times is the same as one time.
/// 5. **A save that failed, or whose future was dropped, may have been written or
///    not.** But it must not be written later, after a newer save or load. If your
///    database can do that, number the saves and refuse an old number.
///
/// 6. **A load keeps the longest check validity**, that of its caller included, and
///    returns it: an earlier owner may still answer for that long. It is always zero in a
///    program that never calls
///    [`with_check_validity`](crate::StoredAllocator::with_check_validity).
///
/// `testing::lease_storage` checks it (feature `testing`).
///
/// The calls of one allocator to `save` come one after the other. The library has
/// no timeout: it waits for as long as `save` takes, and the client asks again
/// meanwhile.
///
/// The futures need not be `Send`. If they are, those of
/// [`StoredAllocator`](crate::StoredAllocator) are too.
///
/// # What a failure means
///
/// You decide, at each call. The safe choice is what an error says, so `?` is
/// always safe: after a failed `save` the response is not sent, and after a failed
/// `load` the resource does not start. [`Saved::AnswerAnyway`] and
/// [`Loaded::StartEmpty`] say what the other choices risk.
///
/// Source: `docs/design/failover.md`, "Stored leases"; `docs/design/deviations.md`,
/// D33; `docs/design/open-questions.md`, OQ-S59 to OQ-S66.
pub trait LeaseStorage<C, T, R, Q = u64, D = NanosDuration> {
    /// Why a call failed.
    type Error;

    /// Takes over `resources` and returns their leases. They are one resource, or
    /// all the resources of a group. `version` is that of the list of allocators, and
    /// `check_validity` is for how long the caller may answer after a save without
    /// asking again.
    ///
    /// An error means that they do not start, as [`Loaded::NotYet`].
    ///
    /// Source: `docs/design/failover.md`, "One owner per resource" and "How a
    /// resource starts".
    fn load(
        &self,
        resources: &[R],
        version: u64,
        check_validity: D,
    ) -> impl Future<Output = Result<Loaded<C, T, R, Q, D>, Self::Error>>;

    /// Checks that the allocator still owns `owned`, and saves `changes`, which are
    /// all about resources of `owned`. There may be no change.
    ///
    /// An error means that the allocator does not answer. It saves the changes
    /// again before its next response.
    ///
    /// Source: `docs/design/failover.md`, "Save, then answer" and "When a save
    /// fails".
    fn save(
        &self,
        owned: &[Owned<R>],
        changes: &[LeaseChange<C, T, R, Q, D>],
    ) -> impl Future<Output = Result<Saved<R>, Self::Error>>;
}

/// A resource, with the term under which the allocator owns it.
///
/// Source: `docs/design/failover.md`, "One owner per resource".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owned<R> {
    /// The resource.
    pub resource: R,
    /// The term that its load returned.
    pub term: u64,
}

/// How the resources of a load start.
///
/// Source: `docs/design/failover.md`, "How a resource starts";
/// `docs/design/open-questions.md`, OQ-S65.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Loaded<C, T, R, Q = u64, D = NanosDuration> {
    /// With their saved leases.
    Leases {
        /// The new term.
        term: u64,
        /// The leases, each with its resource. None for resources that the storage
        /// has never seen.
        leases: Vec<(R, SavedLease<C, T, Q, D>)>,
        /// Whether **all** the resources are complete, as the changes said. If so,
        /// the algorithm runs at once. If not, they go through learning mode.
        ///
        /// Say `false` for a resource that was answered for without a save
        /// ([`Saved::AnswerAnyway`], or a start with no term) since its last save.
        complete: bool,
        /// The longest check validity with which any of the resources was ever loaded,
        /// this load included. The allocator grants nothing for twice this time.
        check_validity: D,
    },
    /// Without data, in learning mode: for one lease length at least, clients get
    /// back what they say they have, and nothing new is granted.
    ///
    /// Learning mode is as long as the configuration of now says. If the leases
    /// were longer under an earlier configuration, configure a learning mode of
    /// that length: the library cannot know it. The same goes for the check validity:
    /// the allocator waits for twice its own.
    StartEmpty {
        /// The new term, if the storage answers but the data is lost. The leases
        /// are saved again from the first response on.
        ///
        /// `None` if the storage cannot be reached. **Nobody is locked out then,
        /// and nothing is saved.** If an earlier owner is still answering, both
        /// hand out the capacity, for as long as this lasts: learning mode does not
        /// protect against it. The library asks for another load
        /// ([`loads`](crate::StoredAllocator::loads)), and learns once more after
        /// the first one that returns a term.
        term: Option<u64>,
    },
    /// Not at all: no grant for them until a later load. Clients keep their leases
    /// until these expire, and then fall back.
    NotYet,
}

/// What came of a save that is not an error.
///
/// Source: `docs/design/failover.md`, "When a save fails";
/// `docs/design/open-questions.md`, OQ-S64.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Saved<R> {
    /// The allocator owns all of `owned`, and the changes are saved.
    Done,
    /// The changes may not be saved, and the allocator answers all the same. They
    /// go out again with the next save, and you are asked again then: you can
    /// answer for a minute, and then return an error.
    ///
    /// Two things can go wrong:
    ///
    /// - **A restart before the changes are saved.** The saved leases are behind,
    ///   and the next allocator can grant the same capacity a second time, for one
    ///   lease length at most. To be safe, have `load` say that the resource is not
    ///   complete.
    /// - **A second owner.** An allocator that cannot reach the storage does not see
    ///   that it lost a resource. If another one has loaded it, both hand out its
    ///   capacity, for as long as this one answers. Only a bound in time protects.
    AnswerAnyway,
    /// Another allocator has taken over these resources. The allocator stops serving
    /// them at once, and tries again to save the changes of the others.
    ///
    /// Never empty. If it names nothing of `owned`, the allocator stops serving all
    /// of `owned`.
    NotOwner(Vec<R>),
}

/// A pointer to a storage is one too: the same storage.
macro_rules! through_a_pointer {
    ($pointer:ty) => {
        impl<C, T, R, Q, D, S: LeaseStorage<C, T, R, Q, D>> LeaseStorage<C, T, R, Q, D>
            for $pointer
        {
            type Error = S::Error;

            fn load(
                &self,
                resources: &[R],
                version: u64,
                check_validity: D,
            ) -> impl Future<Output = Result<Loaded<C, T, R, Q, D>, Self::Error>> {
                (**self).load(resources, version, check_validity)
            }

            fn save(
                &self,
                owned: &[Owned<R>],
                changes: &[LeaseChange<C, T, R, Q, D>],
            ) -> impl Future<Output = Result<Saved<R>, Self::Error>> {
                (**self).save(owned, changes)
            }
        }
    };
}

through_a_pointer!(&S);
through_a_pointer!(Arc<S>);
through_a_pointer!(Rc<S>);
