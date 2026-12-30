//! A storage that does what a test says, and no runtime.

use sonnette::prelude::*;
use sonnette::{LeaseChange, LeaseStorage, Load, Loaded, MemoryStorage, Owned, Saved};
use sonnette::{Response, StoredAllocator};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::num::NonZeroU64;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

/// The lease length and the refresh interval, in seconds.
pub const LEASE: u64 = 60;
pub const REFRESH: u64 = 16;

pub type Tested = StoredAllocator<u8, u8, char, Rc<Scripted>>;
pub type Answer = Response<u8, char>;

/// Polls once, and drops a future that is not ready.
pub fn once<T>(future: impl Future<Output = T>) -> Option<T> {
    let mut context = Context::from_waker(Waker::noop());
    match pin!(future).poll(&mut context) {
        Poll::Ready(value) => Some(value),
        Poll::Pending => None,
    }
}

pub fn now<T>(future: impl Future<Output = T>) -> T {
    once(future).expect("nothing here waits")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Broken;

type LoadResult = Result<Loaded<u8, u8, char>, Broken>;

/// What happens to a save.
#[derive(Clone, Copy, Debug)]
pub enum Fate {
    /// It works.
    Works,
    /// An error. The changes are written all the same, or not.
    Fails { written: bool },
    /// It never ends, and the caller drops it.
    Hangs { written: bool },
    /// The storage says to answer anyway.
    Anyway { written: bool },
}

/// A storage in memory with a script. Without one, it works.
#[derive(Default)]
pub struct Scripted {
    pub memory: MemoryStorage<u8, u8, char>,
    pub fates: RefCell<VecDeque<Fate>>,
    /// The next loads return these.
    pub loads: RefCell<VecDeque<LoadResult>>,
    /// Another allocator loads during the next save, before it is written.
    pub intruder: RefCell<Option<Load<char>>>,
    /// What the intruder got.
    pub intruded: RefCell<Option<Loaded<u8, u8, char>>>,
    /// The changes of each save, whatever became of it.
    pub saves: RefCell<Vec<Vec<LeaseChange<u8, u8, char>>>>,
}

impl Scripted {
    pub fn next(&self, fate: Fate) {
        self.fates.borrow_mut().push_back(fate);
    }

    pub fn next_load(&self, loaded: LoadResult) {
        self.loads.borrow_mut().push_back(loaded);
    }

    /// The changes of the saves since the last call.
    pub fn take_saves(&self) -> Vec<Vec<LeaseChange<u8, u8, char>>> {
        self.saves.take()
    }

    /// The saved capacity of a (tenant, client).
    pub fn has(&self, resource: char, tenant: u8, client: u8) -> Option<u64> {
        let leases = self.memory.leases(&resource);
        let mut leases = leases.iter();
        let lease = leases.find(|it| (it.tenant, it.client) == (tenant, client));
        lease.map(|lease| lease.has)
    }
}

#[expect(
    clippy::unused_async_trait_impl,
    reason = "it stands for a real storage"
)]
impl LeaseStorage<u8, u8, char> for Scripted {
    type Error = Broken;

    async fn load(&self, resources: &[char], version: u64) -> Result<Loaded<u8, u8, char>, Broken> {
        let scripted = self.loads.borrow_mut().pop_front();
        match scripted {
            Some(loaded) => loaded,
            None => Ok(now(self.memory.load(resources, version)).expect("it cannot fail")),
        }
    }

    async fn save(
        &self,
        owned: &[Owned<char>],
        changes: &[LeaseChange<u8, u8, char>],
    ) -> Result<Saved<char>, Broken> {
        if let Some(load) = self.intruder.take() {
            let loaded = now(self.memory.load(&load.resources, load.version));
            *self.intruded.borrow_mut() = loaded.ok();
        }
        self.saves.borrow_mut().push(changes.to_vec());
        let fate = self.fates.borrow_mut().pop_front().unwrap_or(Fate::Works);
        let write = |written: bool| {
            written.then(|| now(self.memory.save(owned, changes)).expect("it cannot fail"))
        };
        match fate {
            Fate::Works => Ok(write(true).expect("it was written")),
            Fate::Fails { written } => {
                write(written);
                Err(Broken)
            }
            Fate::Hangs { written } => {
                write(written);
                std::future::pending().await
            }
            Fate::Anyway { written } => {
                write(written);
                Ok(Saved::AnswerAnyway)
            }
        }
    }
}

/// A capacity to share, with a learning mode of zero: a load must see to it.
pub fn config(capacity: u64) -> ResourceConfig {
    let (lease, refresh) = (
        NanosDuration::from_secs(LEASE),
        NanosDuration::from_secs(REFRESH),
    );
    ResourceConfig::new(capacity, Box::new(FairShare), lease, refresh)
        .expect("a valid configuration")
        .with_learning_mode_duration(NanosDuration(0))
}

pub fn at(second: u64) -> Nanos {
    Nanos::from_secs(second)
}

/// A request of the tenant and client with this number, for each resource: wants
/// and has.
pub fn request(client: u8, entries: &[(char, u64, Option<u64>)]) -> Request<u8, u8, char> {
    let entries = entries
        .iter()
        .map(|&(resource, wants, has)| sonnette::ResourceRequest {
            tenant: client,
            resource,
            wants,
            has,
            clients: NonZeroU64::MIN,
        });
    Request {
        client,
        seq: 0,
        resources: entries.collect(),
    }
}

/// The capacities of a response.
pub fn grants(answer: &Answer) -> Vec<(char, u64)> {
    let grants = answer.grants.iter();
    grants
        .map(|grant| (grant.resource, grant.capacity))
        .collect()
}
