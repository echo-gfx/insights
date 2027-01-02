//! Contiguous byte-arena string interner with dense match bitsets.

use std::hash::{Hash, Hasher};

use hashbrown::HashTable;
use rustc_hash::FxHasher;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::StringId;

#[inline]
fn hash_str(value: &str) -> u64 {
    let mut hasher = FxHasher::default();
    value.hash(&mut hasher);
    hasher.finish()
}

#[inline]
fn contains_ascii_ignore_case(haystack: &[u8], needle_lower: &[u8]) -> bool {
    let n = needle_lower.len();
    if n == 0 {
        return true;
    }
    if haystack.len() < n {
        return false;
    }
    let first = needle_lower[0];
    let limit = haystack.len() - n;
    for i in 0..=limit {
        if haystack[i].to_ascii_lowercase() == first
            && haystack[i + 1..i + n]
                .iter()
                .zip(&needle_lower[1..])
                .all(|(&a, &b)| a.to_ascii_lowercase() == b)
        {
            return true;
        }
    }
    false
}

/// Dense bitset over `StringId` values returned by [`StringPool::matching_set`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StringMatchSet {
    words: Vec<u64>,
    count: usize,
}

impl StringMatchSet {
    #[inline]
    pub fn with_capacity(string_count: usize) -> Self {
        Self {
            words: vec![0; string_count.div_ceil(64)],
            count: 0,
        }
    }

    #[inline]
    pub fn insert(&mut self, id: StringId) {
        let idx = id as usize;
        let word_idx = idx >> 6;
        if word_idx >= self.words.len() {
            self.words.resize(word_idx + 1, 0);
        }
        let bit = 1_u64 << (idx & 63);
        if self.words[word_idx] & bit == 0 {
            self.words[word_idx] |= bit;
            self.count += 1;
        }
    }

    #[inline]
    pub fn contains(&self, id: StringId) -> bool {
        let idx = id as usize;
        self.words
            .get(idx >> 6)
            .is_some_and(|word| (word & (1_u64 << (idx & 63))) != 0)
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    #[inline]
    pub fn count(&self) -> usize {
        self.count
    }

    pub fn iter(&self) -> impl Iterator<Item = StringId> + '_ {
        self.words.iter().enumerate().flat_map(|(w_idx, &word)| {
            let mut bits = word;
            std::iter::from_fn(move || {
                if bits == 0 {
                    return None;
                }
                let tz = bits.trailing_zeros();
                bits &= bits - 1;
                Some((w_idx as u32) * 64 + tz)
            })
        })
    }
}

/// Flat contiguous string table storing all interned strings in a single byte buffer.
///
/// String `id` lives at `&bytes[offsets[id] as usize .. offsets[id + 1] as usize]`,
/// eliminating per-string heap allocations and enabling O(1) memory accounting.
#[derive(Clone, Debug)]
pub struct StringPool {
    bytes: Vec<u8>,
    offsets: Vec<u32>,
    ids: HashTable<StringId>,
}

impl Default for StringPool {
    fn default() -> Self {
        Self {
            bytes: Vec::new(),
            offsets: vec![0],
            ids: HashTable::new(),
        }
    }
}

impl Serialize for StringPool {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        #[derive(Serialize)]
        struct SerializedPool<'a> {
            bytes: &'a [u8],
            offsets: &'a [u32],
        }
        SerializedPool {
            bytes: &self.bytes,
            offsets: &self.offsets,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for StringPool {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct SerializedPool {
            bytes: Vec<u8>,
            offsets: Vec<u32>,
        }
        let data = SerializedPool::deserialize(deserializer)?;
        if data.offsets.is_empty() || data.offsets[0] != 0 {
            return Err(serde::de::Error::custom(
                "string pool offsets must start with 0",
            ));
        }
        let last_offset = *data.offsets.last().unwrap_or(&0) as usize;
        if last_offset != data.bytes.len() {
            return Err(serde::de::Error::custom(
                "string pool final offset does not match byte length",
            ));
        }
        let count = data.offsets.len() - 1;
        if count > u32::MAX as usize {
            return Err(serde::de::Error::custom("string pool exceeds u32::MAX"));
        }
        let mut ids = HashTable::with_capacity(count);
        for pair in data.offsets.windows(2) {
            if pair[0] > pair[1] {
                return Err(serde::de::Error::custom(
                    "string pool offsets not monotonic",
                ));
            }
            if std::str::from_utf8(&data.bytes[pair[0] as usize..pair[1] as usize]).is_err() {
                return Err(serde::de::Error::custom(
                    "string pool contains invalid UTF-8",
                ));
            }
        }
        for i in 0..count {
            let start = data.offsets[i] as usize;
            let end = data.offsets[i + 1] as usize;
            let value = std::str::from_utf8(&data.bytes[start..end]).expect("validated UTF-8");
            let hash = hash_str(value);
            let id = i as StringId;
            if ids
                .find(hash, |&existing| {
                    let s = data.offsets[existing as usize] as usize;
                    let e = data.offsets[existing as usize + 1] as usize;
                    &data.bytes[s..e] == value.as_bytes()
                })
                .is_none()
            {
                let bytes = &data.bytes;
                let offsets = &data.offsets;
                ids.insert_unique(hash, id, |&existing| {
                    let s = offsets[existing as usize] as usize;
                    let e = offsets[existing as usize + 1] as usize;
                    hash_str(std::str::from_utf8(&bytes[s..e]).expect("validated UTF-8"))
                });
            }
        }
        Ok(Self {
            bytes: data.bytes,
            offsets: data.offsets,
            ids,
        })
    }
}

impl StringPool {
    pub fn with_capacity(string_count: usize, bytes_capacity: usize) -> Self {
        let mut offsets = Vec::with_capacity(string_count.saturating_add(1));
        offsets.push(0);
        Self {
            bytes: Vec::with_capacity(bytes_capacity),
            offsets,
            ids: HashTable::with_capacity(string_count),
        }
    }

    pub fn intern(&mut self, value: impl AsRef<str>) -> StringId {
        let value = value.as_ref();
        let value_bytes = value.as_bytes();
        let hash = hash_str(value);
        if let Some(&id) = self.ids.find(hash, |&id| {
            let start = self.offsets[id as usize] as usize;
            let end = self.offsets[id as usize + 1] as usize;
            &self.bytes[start..end] == value_bytes
        }) {
            return id;
        }

        let id = u32::try_from(self.offsets.len() - 1).expect("string pool exceeds u32::MAX IDs");
        let new_end = self
            .bytes
            .len()
            .checked_add(value_bytes.len())
            .expect("string pool byte buffer overflow");
        let new_end_u32 = u32::try_from(new_end).expect("string pool exceeds 4 GiB byte limit");

        self.bytes.extend_from_slice(value_bytes);
        self.offsets.push(new_end_u32);
        let bytes = &self.bytes;
        let offsets = &self.offsets;
        self.ids.insert_unique(hash, id, |&existing| {
            let start = offsets[existing as usize] as usize;
            let end = offsets[existing as usize + 1] as usize;
            // SAFETY: only valid UTF-8 `&str` slices are ever appended to `bytes`.
            let s = unsafe { std::str::from_utf8_unchecked(&bytes[start..end]) };
            hash_str(s)
        });
        id
    }

    #[inline]
    pub fn get(&self, id: StringId) -> Option<&str> {
        let idx = id as usize;
        let start = *self.offsets.get(idx)? as usize;
        let end = *self.offsets.get(idx + 1)? as usize;
        // SAFETY: `offsets` are validated monotonic boundaries of valid UTF-8 strings.
        Some(unsafe { std::str::from_utf8_unchecked(&self.bytes[start..end]) })
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.offsets.len().saturating_sub(1)
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn estimated_bytes(&self) -> usize {
        self.bytes
            .len()
            .saturating_add(
                self.offsets
                    .len()
                    .saturating_mul(std::mem::size_of::<u32>()),
            )
            .saturating_add(self.len().saturating_mul(std::mem::size_of::<StringId>()))
    }

    /// Returns a dense bitset of all interned string IDs containing `query_lower` (case-insensitive).
    pub fn matching_set(&self, query_lower: &str) -> StringMatchSet {
        if query_lower.is_empty() {
            return StringMatchSet::default();
        }
        let count = self.len();
        let mut set = StringMatchSet::with_capacity(count);
        let query_ascii = query_lower.is_ascii();
        let needle = query_lower.as_bytes();
        for index in 0..count {
            let start = self.offsets[index] as usize;
            let end = self.offsets[index + 1] as usize;
            let slice_bytes = &self.bytes[start..end];
            let matched = if query_ascii && slice_bytes.is_ascii() {
                contains_ascii_ignore_case(slice_bytes, needle)
            } else {
                // SAFETY: all interned entries are valid UTF-8.
                let s = unsafe { std::str::from_utf8_unchecked(slice_bytes) };
                s.to_lowercase().contains(query_lower)
            };
            if matched {
                set.insert(index as StringId);
            }
        }
        set
    }

    pub fn matching_ids(&self, query_lower: &str) -> Vec<StringId> {
        self.matching_set(query_lower).iter().collect()
    }
}
