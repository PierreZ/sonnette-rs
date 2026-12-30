/// The bytes that place an identifier on a [`Ring`](crate::Ring).
///
/// Every process must find the same owner, so equal identifiers must give the
/// same bytes on every machine and in every version of the program.
/// `std::hash::Hash` does not promise that. Changing the bytes moves
/// resources, as changing the list of allocators does: all processes must
/// change together.
///
/// It is implemented for strings (their UTF-8 bytes) and for integers of a
/// fixed size (highest byte first, so `7_u32` and `7_u64` have different
/// keys). `usize` and `isize` have none, because their size depends on the
/// machine.
///
/// Two resources with the same key have the same owner. **The resources of a
/// group must have the same key**, because one allocator decides for all of
/// them ([`Allocator::set_group`](crate::Allocator::set_group)). The library
/// cannot check it:
///
/// ```
/// use sonnette_core::RingKey;
///
/// /// The writes and the bytes of one cluster are shared as a group.
/// #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
/// struct Resource {
///     cluster: String,
///     measure: &'static str,
/// }
///
/// impl RingKey for Resource {
///     fn ring_key(&self) -> impl AsRef<[u8]> {
///         self.cluster.as_bytes()
///     }
/// }
/// ```
///
/// The conformance suite is `testing::ring_key`.
///
/// Source: Dynamo SOSP'07 §4.1 (the key is an array of bytes, and is hashed);
/// `docs/design/ring.md`, "The hash, and the ring key of an identifier";
/// `docs/design/open-questions.md`, OQ-S52 (groups).
pub trait RingKey {
    /// The bytes of this identifier.
    ///
    /// Source: `docs/design/ring.md`, "The hash, and the ring key of an
    /// identifier".
    fn ring_key(&self) -> impl AsRef<[u8]>;
}

impl<K: RingKey + ?Sized> RingKey for &K {
    fn ring_key(&self) -> impl AsRef<[u8]> {
        (**self).ring_key()
    }
}

impl RingKey for str {
    fn ring_key(&self) -> impl AsRef<[u8]> {
        self.as_bytes()
    }
}

impl RingKey for String {
    fn ring_key(&self) -> impl AsRef<[u8]> {
        self.as_bytes()
    }
}

macro_rules! integers {
    ($($integer:ty)*) => {$(
        impl RingKey for $integer {
            fn ring_key(&self) -> impl AsRef<[u8]> {
                self.to_be_bytes()
            }
        }
    )*};
}

integers!(u8 u16 u32 u64 u128 i8 i16 i32 i64 i128);
