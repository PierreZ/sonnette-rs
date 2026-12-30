use crate::{Id, RingKey};

/// The contract of [`RingKey`], over `samples`: identifiers, each with the
/// bytes that it must give.
///
/// Write the bytes down as literals, and do not compute them with the
/// implementation: they are what other machines and later versions of the
/// program must agree on. Give it also identifiers that are equal but not
/// identical, if the type has some.
///
/// Source: `docs/design/api.md`, "Conformance suites".
///
/// # Panics
///
/// When the implementation breaks the contract.
pub fn ring_key<K: Id + RingKey>(samples: &[(K, &[u8])]) {
    for (id, expected) in samples {
        assert_eq!(
            id.ring_key().as_ref(),
            *expected,
            "the key of {id:?} must be the bytes that are written down"
        );
        for (other, _) in samples.iter().filter(|(other, _)| other == id) {
            assert_eq!(
                id.ring_key().as_ref(),
                other.ring_key().as_ref(),
                "{id:?} and {other:?} are equal, and must have the same key"
            );
        }
        assert_eq!(
            id.clone().ring_key().as_ref(),
            id.ring_key().as_ref(),
            "a clone of {id:?} must have the same key"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::ring_key;
    use crate::RingKey;
    use core::cmp::Ordering;

    #[test]
    fn the_default_types_conform() {
        ring_key(&[("", &b""[..]), ("a1", b"a1"), ("é", &[0xc3, 0xa9])]);
        ring_key(&[(String::from("a1"), b"a1")]);
        ring_key(&[(7_u8, &[7])]);
        ring_key(&[(7_u16, &[0, 7])]);
        ring_key(&[(0x0102_0304_u32, &[1, 2, 3, 4])]);
        ring_key(&[(7_u64, &[0, 0, 0, 0, 0, 0, 0, 7])]);
        ring_key(&[(7_u128, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 7])]);
        ring_key(&[(-1_i8, &[0xff])]);
        ring_key(&[(-2_i16, &[0xff, 0xfe])]);
        ring_key(&[(-2_i32, &[0xff, 0xff, 0xff, 0xfe])]);
        ring_key(&[(7_i64, &[0, 0, 0, 0, 0, 0, 0, 7])]);
        ring_key(&[(7_i128, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 7])]);
    }

    /// The bytes as the machine has them, not as all machines have them.
    #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
    struct Reversed(u16);

    impl RingKey for Reversed {
        fn ring_key(&self) -> impl AsRef<[u8]> {
            self.0.to_le_bytes()
        }
    }

    #[test]
    #[should_panic(expected = "must be the bytes that are written down")]
    fn other_bytes_are_refused() {
        ring_key(&[(Reversed(7), &[0, 7])]);
    }

    /// Compares without the case, but its key has it.
    #[derive(Clone, Debug)]
    struct AnyCase(&'static str);

    impl Ord for AnyCase {
        fn cmp(&self, other: &Self) -> Ordering {
            self.0
                .to_ascii_lowercase()
                .cmp(&other.0.to_ascii_lowercase())
        }
    }

    impl PartialOrd for AnyCase {
        fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
            Some(self.cmp(other))
        }
    }

    impl PartialEq for AnyCase {
        fn eq(&self, other: &Self) -> bool {
            self.cmp(other).is_eq()
        }
    }

    impl Eq for AnyCase {}

    impl RingKey for AnyCase {
        fn ring_key(&self) -> impl AsRef<[u8]> {
            self.0
        }
    }

    #[test]
    #[should_panic(expected = "are equal, and must have the same key")]
    fn two_keys_for_equal_identifiers_are_refused() {
        ring_key(&[(AnyCase("a"), b"a"), (AnyCase("A"), b"A")]);
    }
}
