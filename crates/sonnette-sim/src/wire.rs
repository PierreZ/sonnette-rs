//! How a message becomes a datagram.
//!
//! The encoding is private to the simulation: JSON behind a checksum. A
//! datagram that was damaged on its way is no message, as with the checksum of
//! UDP.

use serde::{Deserialize, Serialize};
use sonnette::{Release, Request, Response};

use crate::event::{ClientId, ResourceId, TenantId};

/// The port of the allocator, and of each client on its own machine.
pub(crate) const PORT: u16 = 4_700;

/// Larger than any datagram.
pub(crate) const LARGEST: usize = 65_536;

const CHECKSUM: usize = size_of::<u64>();

/// Everything that crosses the network.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Message {
    Request(Request<ClientId, TenantId, ResourceId>),
    Response(Response<TenantId, ResourceId>),
    Release(Release<ClientId, TenantId, ResourceId>),
}

impl Message {
    pub(crate) fn encode(&self) -> Vec<u8> {
        let body = serde_json::to_vec(self).expect("a message has only numbers and lists");
        let mut datagram = checksum(&body).to_le_bytes().to_vec();
        datagram.extend(body);
        datagram
    }

    /// `None` if `datagram` is not what [`encode`](Self::encode) made.
    pub(crate) fn decode(datagram: &[u8]) -> Option<Self> {
        let (sum, body) = datagram.split_first_chunk::<CHECKSUM>()?;
        if u64::from_le_bytes(*sum) != checksum(body) {
            return None;
        }
        serde_json::from_slice(body).ok()
    }
}

/// FNV-1a.
fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |sum, byte| {
        (sum ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sonnette::{Grant, NanosDuration, ResourceRequest};
    use std::num::NonZeroU64;

    fn messages() -> [Message; 3] {
        [
            Message::Request(Request {
                client: 1,
                seq: u64::MAX,
                resources: vec![ResourceRequest {
                    tenant: 2,
                    resource: 3,
                    wants: 4,
                    has: None,
                    clients: NonZeroU64::MIN,
                }],
            }),
            Message::Response(Response {
                seq: 5,
                grants: vec![Grant {
                    tenant: 2,
                    resource: 3,
                    capacity: u64::MAX,
                    lease_length: NanosDuration::from_secs(60),
                    refresh_interval: NanosDuration::from_secs(16),
                    safe_capacity: Some(0),
                }],
            }),
            Message::Release(Release {
                client: 1,
                resources: vec![(2, 3)],
            }),
        ]
    }

    #[test]
    fn a_message_survives_a_round_trip() {
        for message in messages() {
            assert_eq!(Message::decode(&message.encode()), Some(message));
        }
    }

    #[test]
    fn a_damaged_datagram_is_no_message() {
        for message in messages() {
            let datagram = message.encode();
            for place in 0..datagram.len() {
                let mut damaged = datagram.clone();
                damaged[place] ^= 1;
                assert_eq!(Message::decode(&damaged), None);
                assert_eq!(Message::decode(&datagram[..place]), None);
            }
        }
    }
}
