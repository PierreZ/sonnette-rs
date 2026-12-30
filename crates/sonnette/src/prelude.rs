//! The names that almost every program needs.
//!
//! ```
//! use sonnette::prelude::*;
//! ```
//!
//! The other algorithms, the traits and the content of the messages are at the
//! root of the crate.
//!
//! Source: `docs/design/open-questions.md`, OQ-P1.

pub use crate::{
    Allocator, Client, ClientConfig, EqualWeights, FairShare, Nanos, NanosDuration, Optimistic,
    Pessimistic, Refusal, Release, Request, ResourceConfig, Response, SafeCapacity,
};
