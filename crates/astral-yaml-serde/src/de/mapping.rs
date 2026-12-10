use crate::Error;
use serde::de::{DeserializeSeed, MapAccess, Visitor};

/// Deserialize a mapping entry from a syntax tree or an owned value.
pub(crate) trait DeserializeEntry<'de, E>: Copy {
    fn key<S: DeserializeSeed<'de>>(
        self,
        entry: E,
        index: usize,
        seed: S,
    ) -> Result<S::Value, Error>;
    fn value<S: DeserializeSeed<'de>>(
        self,
        entry: E,
        index: usize,
        seed: S,
    ) -> Result<S::Value, Error>;
}

pub(crate) fn visit<'de, 'a, E, V: Visitor<'de>>(
    de: impl DeserializeEntry<'de, &'a E>,
    entries: &'a [E],
    visitor: V,
) -> Result<V::Value, Error> {
    let mut access = Mapping {
        de,
        entries,
        index: 0,
        pending: None,
    };

    let result = visitor.visit_map(&mut access)?;
    if access.index != entries.len() || access.pending.is_some() {
        return Err(Error::new("mapping was not fully consumed"));
    }
    Ok(result)
}

struct Mapping<'a, D, E> {
    de: D,
    entries: &'a [E],
    index: usize,
    pending: Option<&'a E>,
}

impl<'de, 'a, D, E> MapAccess<'de> for Mapping<'a, D, E>
where
    D: DeserializeEntry<'de, &'a E>,
{
    type Error = Error;

    fn next_key_seed<S: DeserializeSeed<'de>>(
        &mut self,
        seed: S,
    ) -> Result<Option<S::Value>, Error> {
        if self.pending.is_some() {
            return Err(Error::new("mapping value was not consumed"));
        }

        let Some(entry) = self.entries.get(self.index) else {
            return Ok(None);
        };
        self.pending = Some(entry);
        self.index += 1;
        self.de.key(entry, self.index - 1, seed).map(Some)
    }

    fn next_value_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<S::Value, Error> {
        let entry = self
            .pending
            .take()
            .ok_or_else(|| Error::new("mapping value requested before key"))?;
        self.de.value(entry, self.index - 1, seed)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.entries.len() - self.index)
    }
}
