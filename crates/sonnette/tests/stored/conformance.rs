//! The suite of [`LeaseStorage`], and storages that it must refuse.

use crate::harness::{now, once};
use sonnette::testing::lease_storage;
use sonnette::{LeaseChange, LeaseStorage, Loaded, MemoryStorage, NanosDuration, Owned, Saved};
use std::cell::RefCell;
use std::convert::Infallible;
use std::panic::{AssertUnwindSafe, catch_unwind};

const CLIENTS: [(u8, u8); 2] = [(1, 7), (2, 7)];

#[test]
fn the_storage_in_memory_passes() {
    now(lease_storage(
        async || MemoryStorage::<u8, u8, char>::new(),
        ['r', 's'],
        CLIENTS,
    ));
    // Whatever the order of the names, and with other types.
    now(lease_storage(
        async || MemoryStorage::<String, (), u8, u32, std::time::Duration>::new(),
        [9, 1],
        [((), "b".to_owned()), ((), "a".to_owned())],
    ));
}

/// What a storage does wrong.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fault {
    None,
    /// A save keeps half of the changes.
    HalfSave,
    /// An earlier owner can still save.
    OldOwner,
    /// It checks the terms only when there is a change.
    NoCheckWithoutChange,
    /// It says who lost, and writes the changes.
    WritesAndRefuses,
    /// It names all the resources when one is lost.
    AllLost,
    /// A load of a group forgets to take over the last resource.
    HalfTakeover,
    /// A load gives a part of the leases.
    HalfLoad,
    /// A group is complete when one of its resources is.
    OneComplete,
    AlwaysComplete,
    NeverComplete,
    ForgetsToClear,
    /// The version of the list does not matter.
    AnyVersion,
    /// It returns the check validity of this load, or of the one before.
    NewValidity,
    OldValidity,
    /// It loses the number of clients, or the length.
    OneClient,
    ShortLease,
}

struct Faulty {
    memory: MemoryStorage<u8, u8, char>,
    fault: Fault,
}

impl LeaseStorage<u8, u8, char> for Faulty {
    type Error = Infallible;

    async fn load(
        &self,
        resources: &[char],
        version: u64,
        mut check_validity: NanosDuration,
    ) -> Result<Loaded<u8, u8, char>, Infallible> {
        let version = match self.fault {
            Fault::AnyVersion => u64::MAX,
            _ => version,
        };
        if self.fault == Fault::OldValidity {
            check_validity = NanosDuration(0);
        }
        let one_complete = resources.iter().any(|it| {
            let loaded = now(self.memory.load(&[*it], version, check_validity));
            matches!(loaded, Ok(Loaded::Leases { complete: true, .. }))
        });
        let taken = match self.fault {
            Fault::HalfTakeover if resources.len() > 1 => &resources[..1],
            _ => resources,
        };
        let mut loaded = self.memory.load(taken, version, check_validity).await?;
        if let Loaded::Leases {
            leases,
            complete,
            check_validity: longest,
            ..
        } = &mut loaded
        {
            match self.fault {
                Fault::NewValidity => *longest = check_validity,
                Fault::HalfLoad => leases.truncate(1),
                Fault::OneComplete => *complete = one_complete,
                Fault::AlwaysComplete => *complete = true,
                Fault::NeverComplete => *complete = false,
                _ => {}
            }
        }
        Ok(loaded)
    }

    async fn save(
        &self,
        owned: &[Owned<char>],
        changes: &[LeaseChange<u8, u8, char>],
    ) -> Result<Saved<char>, Infallible> {
        let mut changes = changes.to_vec();
        match self.fault {
            Fault::HalfSave => changes.truncate(changes.len().div_ceil(2)),
            Fault::NoCheckWithoutChange if changes.is_empty() => return Ok(Saved::Done),
            Fault::ForgetsToClear => {
                changes.retain(|it| !matches!(it, LeaseChange::Cleared { .. }));
            }
            Fault::OneClient | Fault::ShortLease => {
                for change in &mut changes {
                    if let LeaseChange::Set { lease, .. } = change {
                        if self.fault == Fault::OneClient {
                            lease.clients = std::num::NonZeroU64::MIN;
                        } else {
                            lease.lease_length = NanosDuration::from_secs(60);
                        }
                    }
                }
            }
            _ => {}
        }
        let saved = self.memory.save(owned, &changes).await?;
        if let Saved::NotOwner(lost) = &saved {
            let force = || {
                for resource in lost {
                    // The term of now: nobody can guess it, so look for it.
                    for term in 0..20 {
                        let resource = *resource;
                        let owned = [Owned { resource, term }];
                        let changes: Vec<_> = changes
                            .iter()
                            .filter(|it| *it.resource() == resource)
                            .cloned()
                            .collect();
                        let _ = now(self.memory.save(&owned, &changes));
                    }
                }
            };
            match self.fault {
                Fault::OldOwner => {
                    force();
                    return Ok(Saved::Done);
                }
                Fault::WritesAndRefuses => force(),
                Fault::AllLost => {
                    let all = owned.iter().map(|owned| owned.resource);
                    return Ok(Saved::NotOwner(all.collect()));
                }
                _ => {}
            }
        }
        Ok(saved)
    }
}

/// Whether the suite accepts a storage with this fault.
fn passes(fault: Fault) -> bool {
    let new_storage = async || Faulty {
        memory: MemoryStorage::new(),
        fault,
    };
    let suite = || once(lease_storage(new_storage, ['r', 's'], CLIENTS));
    matches!(catch_unwind(AssertUnwindSafe(suite)), Ok(Some(())))
}

#[test]
fn each_broken_storage_is_refused() {
    assert!(passes(Fault::None));
    for fault in [
        Fault::HalfSave,
        Fault::OldOwner,
        Fault::NoCheckWithoutChange,
        Fault::WritesAndRefuses,
        Fault::AllLost,
        Fault::HalfTakeover,
        Fault::HalfLoad,
        Fault::OneComplete,
        Fault::AlwaysComplete,
        Fault::NeverComplete,
        Fault::ForgetsToClear,
        Fault::AnyVersion,
        Fault::NewValidity,
        Fault::OldValidity,
        Fault::OneClient,
        Fault::ShortLease,
    ] {
        assert!(!passes(fault), "{fault:?} is accepted");
    }
}

/// It writes a save that was dropped after the next one.
#[test]
fn a_late_save_is_refused() {
    struct Late {
        memory: MemoryStorage<u8, u8, char>,
        /// The changes of a save that was dropped.
        dropped: RefCell<Vec<LeaseChange<u8, u8, char>>>,
    }

    impl LeaseStorage<u8, u8, char> for Late {
        type Error = Infallible;

        async fn load(
            &self,
            resources: &[char],
            version: u64,
            check_validity: NanosDuration,
        ) -> Result<Loaded<u8, u8, char>, Infallible> {
            self.memory.load(resources, version, check_validity).await
        }

        async fn save(
            &self,
            owned: &[Owned<char>],
            changes: &[LeaseChange<u8, u8, char>],
        ) -> Result<Saved<char>, Infallible> {
            let late = self.dropped.replace(changes.to_vec());
            // It needs two polls. A caller that waits gives them.
            let mut polled = false;
            std::future::poll_fn(|context| {
                if std::mem::replace(&mut polled, true) {
                    return std::task::Poll::Ready(());
                }
                context.waker().wake_by_ref();
                std::task::Poll::Pending
            })
            .await;
            self.dropped.take();
            let saved = self.memory.save(owned, changes).await?;
            if saved == Saved::Done && !late.is_empty() {
                self.memory.save(owned, &late).await?;
            }
            Ok(saved)
        }
    }

    let new_storage = async || Late {
        memory: MemoryStorage::new(),
        dropped: RefCell::default(),
    };
    let suite = || {
        let mut suite = std::pin::pin!(lease_storage(new_storage, ['r', 's'], CLIENTS));
        while once(suite.as_mut()).is_none() {}
    };
    let refused = catch_unwind(AssertUnwindSafe(suite)).expect_err("it is accepted");
    let why = refused.downcast_ref::<String>().expect("a message");
    assert!(why.contains("the leases of"), "{why}");
}
