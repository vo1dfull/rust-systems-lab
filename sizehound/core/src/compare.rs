//! Checking one scan against another.
//!
//! The two backends share no code below the tree: one asks the operating
//! system, the other decodes raw disk structures. If they agree on every file,
//! both are very likely right. This is what `sizehound verify` runs, and what
//! CI runs against real volumes.

use crate::tree::{Flags, NodeId, Tree};
use std::collections::HashMap;

/// The smallest difference in disk usage that both sides can express.
///
/// Unix reports usage in 512-byte blocks. NTFS keeps small files inside their
/// MFT record, where they use as little as 8 bytes, and `stat` has to round
/// that up.
const BLOCK: u64 = if cfg!(unix) { 512 } else { 1 };

/// One way in which two trees disagree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Difference {
    /// Present in the first tree only.
    OnlyInFirst(NodeId),
    /// Present in the second tree only.
    OnlyInSecond(NodeId),
    /// Same file, different logical size.
    Size(NodeId, NodeId),
    /// Same file, same logical size, different space on disk.
    Alloc(NodeId, NodeId),
}

/// Result of [`compare`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Comparison {
    /// Files present in both trees with equal sizes.
    pub matching: u64,
    /// Everything else.
    pub differences: Vec<Difference>,
}

/// Compares two scans of the same directory, file by file.
///
/// Directories that could not be listed in the first tree are skipped, since
/// everything below them would show up as a difference. Space used by
/// directories themselves is not compared; not every backend can see it.
pub fn compare(first: &Tree, second: &Tree) -> Comparison {
    let mut out = Comparison::default();
    let mut pairs = vec![(0, 0)];
    while let Some((a_dir, b_dir)) = pairs.pop() {
        let mut theirs: HashMap<&[u8], NodeId> =
            second.children(b_dir).map(|b| (second.name(b), b)).collect();
        for a in first.children(a_dir) {
            let Some(b) = theirs.remove(first.name(a)) else {
                out.differences.push(Difference::OnlyInFirst(a));
                continue;
            };
            if first.is_dir(a) && second.is_dir(b) {
                if !first.flags(a).contains(Flags::UNREADABLE) {
                    pairs.push((a, b));
                }
            } else if first.size(a) != second.size(b) || first.is_dir(a) != second.is_dir(b) {
                out.differences.push(Difference::Size(a, b));
            } else if first.alloc(a).div_ceil(BLOCK) != second.alloc(b).div_ceil(BLOCK) {
                out.differences.push(Difference::Alloc(a, b));
            } else {
                out.matching += 1;
            }
        }
        let mut rest: Vec<_> = theirs.into_values().collect();
        rest.sort_unstable();
        out.differences.extend(rest.into_iter().map(Difference::OnlyInSecond));
    }
    out
}
