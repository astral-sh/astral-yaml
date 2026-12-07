//! Check mapping keys as a serializer writes them to an output buffer.

use std::num::NonZeroU64;
use std::ops::Range;

use crate::keys::{DUPLICATE, check_emitted};

const LINEAR_KEYS: usize = 32;

/// Active mappings share storage. Finishing a mapping releases its entries
/// while retaining capacity for the next mapping.
#[derive(Debug, Default)]
pub struct Keys {
    entries: Vec<Key>,
}

#[derive(Debug, Clone, Copy)]
pub struct Scope {
    start: usize,
    available: u64,
    mixed: bool,
}

#[derive(Debug)]
struct Key {
    range: Range<usize>,
    // Only untagged strings have a signature. Other keys need schema resolution.
    signature: Option<NonZeroU64>,
}

impl Key {
    fn bytes<'a>(&self, output: &'a str) -> &'a [u8] {
        &output.as_bytes()[self.range.clone()]
    }
}

impl Keys {
    #[must_use]
    pub fn scope(&self) -> Scope {
        Scope {
            start: self.entries.len(),
            available: u64::MAX,
            mixed: false,
        }
    }

    #[inline]
    pub fn insert(&mut self, scope: &mut Scope, output: &str, range: Range<usize>, string: bool) {
        let signature = if string {
            let bytes = &output.as_bytes()[range.clone()];
            let prefix = bytes.first_chunk().copied().map_or(0, u32::from_ne_bytes);
            let signature =
                NonZeroU64::new(u64::from(prefix) ^ bytes.len() as u64).unwrap_or(NonZeroU64::MIN);

            // If each string clears a different bit, they must be distinct.
            // A collision clears the mask to request exact comparison at finish.
            let bit = 1 << (signature.get().wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 58);
            scope.available = if scope.available & bit == 0 {
                0
            } else {
                scope.available & !bit
            };
            Some(signature)
        } else {
            scope.mixed = true;
            None
        };
        if self.entries.capacity() == 0 {
            self.entries.reserve(32);
        }
        self.entries.push(Key { range, signature });
    }

    #[inline]
    pub fn finish(&mut self, output: &str, scope: Scope) -> Result<(), &'static str> {
        let result = if scope.mixed || scope.available == 0 {
            Self::check(&mut self.entries[scope.start..], output, scope.mixed)
        } else {
            Ok(())
        };
        self.entries.truncate(scope.start);
        result
    }

    #[cold]
    #[inline(never)]
    fn check(entries: &mut [Key], output: &str, mixed: bool) -> Result<(), &'static str> {
        if mixed {
            return check_emitted(
                entries
                    .iter()
                    .map(|key| (key.signature.is_some(), &output[key.range.clone()])),
            );
        }

        // The serializer uses the same spelling for equal untagged strings.
        let equal = |left: &Key, right: &Key| {
            left.signature == right.signature && left.bytes(output) == right.bytes(output)
        };
        let duplicate = if entries.len() <= LINEAR_KEYS {
            entries
                .iter()
                .enumerate()
                .any(|(index, key)| entries[..index].iter().any(|other| equal(key, other)))
        } else {
            // Sorting bounds the work even when many keys share a signature.
            entries.sort_unstable_by(|left, right| {
                left.signature
                    .cmp(&right.signature)
                    .then_with(|| left.bytes(output).cmp(right.bytes(output)))
            });
            entries.windows(2).any(|pair| equal(&pair[0], &pair[1]))
        };

        if duplicate {
            return Err(DUPLICATE);
        }
        Ok(())
    }
}
