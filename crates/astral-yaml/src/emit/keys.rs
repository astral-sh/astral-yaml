//! Check mapping keys as a serializer writes them to an output buffer.

use std::ops::Range;

use crate::ParseOptions;
use crate::keys::{DUPLICATE, check_emitted};

const LINEAR_KEYS: usize = 32;
const STRING: u64 = 1 << 63;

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
}

#[derive(Debug)]
struct Key {
    range: Range<usize>,
    // Zero marks keys that need schema resolution.
    signature: u64,
}

impl Key {
    fn bytes<'a>(&self, output: &'a str) -> &'a [u8] {
        &output.as_bytes()[self.range.clone()]
    }
}

impl Keys {
    /// Reserve shared storage for a root mapping and its open descendants.
    /// Cap the allocation because the size hint comes from the serializer.
    pub fn reserve_root(&mut self, entries: usize) {
        self.entries.reserve(entries.clamp(64, 4096));
    }

    #[inline]
    #[must_use]
    pub fn scope(&self) -> Scope {
        Scope {
            start: self.entries.len(),
            available: u64::MAX,
        }
    }

    /// Record an untagged string, integer, boolean or null key.
    #[inline]
    pub fn insert_scalar(
        &mut self,
        scope: &mut Scope,
        output: &str,
        range: Range<usize>,
        string: bool,
    ) {
        let bytes = &output.as_bytes()[range.clone()];
        // Related keys often share a prefix. Use the last four bytes
        // to distinguish them before comparing the entire key.
        let suffix = bytes.last_chunk().copied().map_or(0, u32::from_be_bytes);
        // The other canonical scalars are short ASCII tokens, leaving the
        // high bit free to identify strings if another key needs parsing.
        let mut signature = (u64::from(suffix) << 32) | bytes.len() as u64;
        if string {
            signature |= STRING;
        }

        // If each key clears a different bit, they must be distinct.
        // A collision clears the mask to request exact comparison at finish.
        let bit = signature_bit(signature);
        scope.available = if scope.available & bit == 0 {
            0
        } else {
            scope.available & !bit
        };
        self.push(range, signature);
    }

    #[cold]
    pub fn insert_node(&mut self, scope: &mut Scope, range: Range<usize>) {
        scope.available = 0;
        self.push(range, 0);
    }

    #[inline]
    fn push(&mut self, range: Range<usize>, signature: u64) {
        if self.entries.capacity() == 0 {
            self.entries.reserve(32);
        }
        self.entries.push(Key { range, signature });
    }

    #[inline]
    pub fn finish(&mut self, output: &str, scope: Scope) -> Result<(), &'static str> {
        let result = if scope.available == 0 {
            Self::check(&mut self.entries[scope.start..], output)
        } else {
            Ok(())
        };
        self.entries.truncate(scope.start);
        result
    }

    #[cold]
    #[inline(never)]
    fn check(entries: &mut [Key], output: &str) -> Result<(), &'static str> {
        if entries.iter().any(|key| key.signature == 0) {
            return check_emitted(
                entries
                    .iter()
                    .map(|key| (key.signature & STRING != 0, &output[key.range.clone()])),
                ParseOptions::default(),
            );
        }

        // Untagged strings, integers, booleans and null have unique spellings
        // in the serializer. A tag or a float can introduce equivalent spellings.
        let equal = |left: &Key, right: &Key| {
            left.signature == right.signature && left.bytes(output) == right.bytes(output)
        };
        let duplicate = if entries.len() <= LINEAR_KEYS {
            // Compare only keys whose bit was already set by an earlier key.
            let mut seen = 0;
            entries.iter().enumerate().any(|(index, key)| {
                let bit = signature_bit(key.signature);
                let collision = seen & bit != 0;
                seen |= bit;
                collision && entries[..index].iter().any(|other| equal(key, other))
            })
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

#[inline]
fn signature_bit(signature: u64) -> u64 {
    1 << (signature.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 58)
}
