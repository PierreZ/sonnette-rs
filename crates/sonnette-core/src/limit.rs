//! What a client may admit.

/// How much a client may admit: a rate, or anything.
///
/// A grant always gives a rate. [`Unlimited`](Self::Unlimited) is for a
/// fallback that turns the limit off while the allocator is away.
///
/// Source: Doorman configuration.md, "`safe_capacity`" (the value −1);
/// `docs/design/open-questions.md`, OQ-S18.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit<Q> {
    /// At most this many units per second. Zero admits nothing.
    Rate(Q),
    /// No limit.
    Unlimited,
}
