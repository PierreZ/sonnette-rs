//! Identifiers of clients, tenants and resources.

use core::fmt::Debug;

/// Anything that names a client, a tenant or a resource.
///
/// It is implemented for every type with the three bounds, so there is
/// nothing to write for a new identifier. The order makes every iteration
/// deterministic.
///
/// Source: `docs/design/deviations.md`, D9. Doorman's identifiers are strings
/// (doorman.proto:31, 41).
pub trait Id: Ord + Clone + Debug {}

impl<T: Ord + Clone + Debug> Id for T {}
