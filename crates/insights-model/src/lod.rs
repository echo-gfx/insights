//! Power-of-two binary-tree LoD pyramid supporting O(delta) incremental tail extension.

use crate::StringId;

/// Compact 24-byte binary-tree LoD summary over a power-of-two range of non-overlapping slices.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LodBlock {
    pub max_duration_ns: u64,
    pub total_duration_ns: u64,
    pub name_id: Option<StringId>,
}

impl LodBlock {
    #[inline]
    fn combine(a: Self, b: Self) -> Self {
        Self {
            max_duration_ns: a.max_duration_ns.max(b.max_duration_ns),
            total_duration_ns: a.total_duration_ns.saturating_add(b.total_duration_ns),
            name_id: (a.name_id == b.name_id).then_some(a.name_id).flatten(),
        }
    }
}

/// Multi-level LoD summary pyramid built over SoA slice columns.
#[derive(Clone, Debug, Default)]
pub struct LodPyramid {
    levels: Vec<Vec<LodBlock>>,
    total_blocks: usize,
}

impl LodPyramid {
    #[inline]
    pub fn max_level(&self) -> usize {
        self.levels.len()
    }

    #[inline]
    pub fn block(&self, level: usize, block_index: usize) -> Option<LodBlock> {
        level
            .checked_sub(1)
            .and_then(|index| self.levels.get(index))
            .and_then(|blocks| blocks.get(block_index))
            .copied()
    }

    #[inline]
    pub fn estimated_bytes(&self) -> usize {
        self.total_blocks
            .saturating_mul(std::mem::size_of::<LodBlock>())
    }

    pub fn clear(&mut self) {
        self.levels.clear();
        self.total_blocks = 0;
    }

    /// Rebuilds the entire pyramid from scratch over the provided SoA columns.
    pub fn rebuild(&mut self, starts_ns: &[u64], ends_ns: &[u64], name_ids: &[StringId]) {
        self.levels.clear();
        self.extend_from(0, starts_ns, ends_ns, name_ids);
    }

    /// Extends the pyramid incrementally after appending slices to the tail.
    ///
    /// Existing completed blocks strictly before `old_slice_count` remain untouched,
    /// giving O(delta) amortized cost for live streaming appends.
    pub fn extend_from(
        &mut self,
        old_slice_count: usize,
        starts_ns: &[u64],
        ends_ns: &[u64],
        name_ids: &[StringId],
    ) {
        let len = starts_ns.len();
        debug_assert_eq!(len, ends_ns.len());
        debug_assert_eq!(len, name_ids.len());
        if len < 2 || old_slice_count >= len {
            return;
        }

        // Level 1: pairs of raw slices.
        let new_pairs = len >> 1;
        let first_pair = old_slice_count >> 1;
        if self.levels.is_empty() {
            self.levels.push(Vec::with_capacity(new_pairs));
        }
        let level0 = &mut self.levels[0];
        level0.truncate(first_pair);
        level0.reserve(new_pairs.saturating_sub(first_pair));
        for pair_idx in first_pair..new_pairs {
            let i0 = pair_idx * 2;
            let i1 = i0 + 1;
            let d0 = ends_ns[i0].saturating_sub(starts_ns[i0]);
            let d1 = ends_ns[i1].saturating_sub(starts_ns[i1]);
            let n0 = name_ids[i0];
            let n1 = name_ids[i1];
            level0.push(LodBlock {
                max_duration_ns: d0.max(d1),
                total_duration_ns: d0.saturating_add(d1),
                name_id: (n0 == n1).then_some(n0),
            });
        }

        // Levels 2+: pairs of blocks from the preceding level.
        let mut level_idx = 1;
        let mut prev_old_count = first_pair;
        loop {
            let prev_len = self.levels[level_idx - 1].len();
            let new_blocks = prev_len >> 1;
            if new_blocks == 0 {
                break;
            }
            let first_block = prev_old_count >> 1;
            if level_idx >= self.levels.len() {
                self.levels.push(Vec::with_capacity(new_blocks));
            }
            let (left, right) = self.levels.split_at_mut(level_idx);
            let prev = &left[level_idx - 1];
            let curr = &mut right[0];
            curr.truncate(first_block);
            curr.reserve(new_blocks.saturating_sub(first_block));
            for block_idx in first_block..new_blocks {
                let b0 = prev[block_idx * 2];
                let b1 = prev[block_idx * 2 + 1];
                curr.push(LodBlock::combine(b0, b1));
            }
            prev_old_count = first_block;
            level_idx += 1;
        }
        self.total_blocks = self.levels.iter().map(Vec::len).sum();
    }
}
