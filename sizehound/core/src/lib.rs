//! The engine behind [sizehound](https://github.com/vo1dfull/rust-systems-lab):
//! scan a disk into a compact in-memory tree, then ask it questions.
//!
//! * [`scan()`] builds a [`Tree`], either from the NTFS master file table or by
//!   walking directories in parallel.
//! * [`Query`] finds files by name, size, age or kind in milliseconds.
//! * [`dupes`] finds files with identical contents.
//! * [`treemap`] lays a directory out as nested rectangles.
//!
//! Nothing in this crate writes to the disk it looks at.

pub mod compare;
pub mod dupes;
pub mod forensics;
pub mod format;
pub mod kinds;
pub mod scan;
pub mod search;
pub mod treemap;

mod parallel;
mod tree;

pub use kinds::Kind;
pub use scan::{Backend, Progress, Scan, ScanError, ScanOptions, scan, scan_image};
pub use search::{Hits, Query, QueryError};
pub use tree::{Batch, BuildError, Flags, NO_KEY, NodeId, RawEntry, Root, Tree};
