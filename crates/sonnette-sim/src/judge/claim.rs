//! I6: what a client says that it holds is what it holds.

use std::collections::BTreeMap;

use super::red;
use crate::event::{ClientId, Event, Key, What};
use crate::tree::node_of;
use crate::workload::Plan;

/// What a client held when it sent a request.
struct Held {
    leases: BTreeMap<Key, u64>,
    /// What the workload made it lie about.
    forged: Vec<Key>,
}

/// Learning mode gives back what it is told, so a client that says nothing loses its
/// lease with the next allocator, and no other judge sees it.
///
/// A node without a lease says what is claimed below it (`docs/design/tree.md`,
/// "Restarts"), which is not judged here.
pub(super) fn claim(events: &[Event], _: &Plan) -> Result<(), String> {
    let mut leases: BTreeMap<Key, u64> = BTreeMap::new();
    let mut lies: Vec<Key> = Vec::new();
    let mut sent: BTreeMap<(ClientId, u64), Held> = BTreeMap::new();
    for event in events {
        match event.what {
            What::ClientBooted { client } => leases.retain(|key, _| key.client != client),
            What::ResponseApplied { key, capacity, .. } => _ = leases.insert(key, capacity),
            What::LeaseDropped { key }
            | What::ResponseExpired { key, .. }
            | What::ReleaseSent { key }
            | What::LeftSilently { key } => _ = leases.remove(&key),
            What::ClaimForged { key, .. } => lies.push(key),
            What::RequestSent { client, seq, .. } => {
                let own = leases.iter().filter(|(key, _)| key.client == client);
                let held = Held {
                    leases: own.map(|(key, has)| (*key, *has)).collect(),
                    forged: lies.extract_if(.., |key| key.client == client).collect(),
                };
                sent.insert((client, seq), held);
            }
            What::Granted { key, seq, has, .. } => {
                let Some(held) = sent.get(&(key.client, seq)) else {
                    return red(event, "nobody sent this request");
                };
                let holds = held.leases.get(&key).copied();
                let is_open = holds.is_none() && node_of(key.client).is_some();
                if has != holds && !is_open && !held.forged.contains(&key) {
                    return red(
                        event,
                        format!("the client held {holds:?}, and says {has:?}"),
                    );
                }
            }
            _ => {}
        }
    }
    Ok(())
}
