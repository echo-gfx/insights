//! Deduplicated prefix-tree arena for sampled call stacks.

use std::hash::{Hash, Hasher};

use hashbrown::HashTable;
use rustc_hash::FxHasher;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{StackId, StringId, StringMatchSet};

pub const NO_PARENT: StackId = u32::MAX;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct StackNode {
    parent: StackId,
    frame_name_id: StringId,
}

#[inline]
fn hash_edge(parent: StackId, frame_name_id: StringId) -> u64 {
    let mut hasher = FxHasher::default();
    parent.hash(&mut hasher);
    frame_name_id.hash(&mut hasher);
    hasher.finish()
}

/// First-class prefix-tree table deduplicating call stacks (Firefox Profiler / Samply style).
///
/// Invariant: parent IDs are always strictly smaller than child IDs, enabling single-pass
/// forward propagation for search matching and live-segment remapping.
#[derive(Clone, Debug, Default)]
pub struct CallStackTable {
    nodes: Vec<StackNode>,
    index: HashTable<StackId>,
}

impl Serialize for CallStackTable {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.nodes.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CallStackTable {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let nodes = Vec::<StackNode>::deserialize(deserializer)?;
        if nodes.len() >= NO_PARENT as usize {
            return Err(serde::de::Error::custom(
                "call stack table exceeds u32::MAX",
            ));
        }
        let mut index = HashTable::with_capacity(nodes.len());
        for (i, node) in nodes.iter().enumerate() {
            if node.parent != NO_PARENT && node.parent as usize >= i {
                return Err(serde::de::Error::custom(
                    "call stack table violates topological parent < child invariant",
                ));
            }
            let hash = hash_edge(node.parent, node.frame_name_id);
            let id = i as StackId;
            if index
                .find(hash, |&existing| nodes[existing as usize] == *node)
                .is_none()
            {
                index.insert_unique(hash, id, |&existing| {
                    let existing_node = nodes[existing as usize];
                    hash_edge(existing_node.parent, existing_node.frame_name_id)
                });
            }
        }
        Ok(Self { nodes, index })
    }
}

impl CallStackTable {
    #[inline]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    #[inline]
    pub fn estimated_bytes(&self) -> usize {
        self.nodes
            .len()
            .saturating_mul(std::mem::size_of::<StackNode>() + std::mem::size_of::<StackId>())
    }

    /// Interns a single `(parent, frame_name_id)` frame node.
    pub fn intern_frame(&mut self, parent: Option<StackId>, frame_name_id: StringId) -> StackId {
        let parent_id = parent.unwrap_or(NO_PARENT);
        debug_assert!(parent_id == NO_PARENT || (parent_id as usize) < self.nodes.len());
        let hash = hash_edge(parent_id, frame_name_id);
        if let Some(&id) = self.index.find(hash, |&existing| {
            let node = self.nodes[existing as usize];
            node.parent == parent_id && node.frame_name_id == frame_name_id
        }) {
            return id;
        }
        let id = u32::try_from(self.nodes.len()).expect("call stack table exceeds u32::MAX");
        assert!(id < NO_PARENT, "call stack table exhausted sentinel ID");
        self.nodes.push(StackNode {
            parent: parent_id,
            frame_name_id,
        });
        let nodes = &self.nodes;
        self.index.insert_unique(hash, id, |&existing| {
            let node = nodes[existing as usize];
            hash_edge(node.parent, node.frame_name_id)
        });
        id
    }

    /// Interns a root-to-leaf sequence of frame names, returning the leaf `StackId`.
    pub fn intern_stack(
        &mut self,
        root_to_leaf: impl IntoIterator<Item = StringId>,
    ) -> Option<StackId> {
        let mut parent = None;
        for frame_name_id in root_to_leaf {
            parent = Some(self.intern_frame(parent, frame_name_id));
        }
        parent
    }

    #[inline]
    pub fn parent(&self, id: StackId) -> Option<StackId> {
        let node = self.nodes.get(id as usize)?;
        (node.parent != NO_PARENT).then_some(node.parent)
    }

    #[inline]
    pub fn frame_name(&self, id: StackId) -> Option<StringId> {
        self.nodes.get(id as usize).map(|node| node.frame_name_id)
    }

    /// Iterates frame `StringId`s from leaf up to root without allocating.
    #[inline]
    pub fn leaf_to_root(&self, id: StackId) -> impl Iterator<Item = StringId> + '_ {
        let mut cursor = ((id as usize) < self.nodes.len()).then_some(id);
        std::iter::from_fn(move || {
            let current = cursor?;
            let node = self.nodes[current as usize];
            cursor = (node.parent != NO_PARENT).then_some(node.parent);
            Some(node.frame_name_id)
        })
    }

    /// Populates `out` with frame `StringId`s ordered root-to-leaf.
    pub fn root_to_leaf(&self, id: StackId, out: &mut Vec<StringId>) {
        out.clear();
        out.extend(self.leaf_to_root(id));
        out.reverse();
    }

    /// Single forward O(N) pass returning whether each `StackId` contains any frame in `matched_strings`.
    pub fn matching_stacks(&self, matched_strings: &StringMatchSet) -> Vec<bool> {
        let mut matched = vec![false; self.nodes.len()];
        if matched_strings.is_empty() {
            return matched;
        }
        for (i, node) in self.nodes.iter().enumerate() {
            let parent_hit = node.parent != NO_PARENT && matched[node.parent as usize];
            matched[i] = parent_hit || matched_strings.contains(node.frame_name_id);
        }
        matched
    }

    /// Remaps all nodes from `other` into `self` in a single topological forward pass.
    pub fn remap_from(
        &mut self,
        other: &CallStackTable,
        string_remap: &[StringId],
    ) -> Vec<StackId> {
        let mut remap = Vec::with_capacity(other.nodes.len());
        for node in &other.nodes {
            let parent = (node.parent != NO_PARENT).then(|| remap[node.parent as usize]);
            let frame_name_id = string_remap[node.frame_name_id as usize];
            remap.push(self.intern_frame(parent, frame_name_id));
        }
        remap
    }
}
