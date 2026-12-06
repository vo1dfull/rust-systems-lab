//! The in-memory file tree.
//!
//! A scan of a full disk produces millions of entries, so the layout matters
//! more than anything else in the program. The rules:
//!
//! * **No pointers, no per-node allocations.** Nodes live in one `Vec` and
//!   refer to each other by `u32` index. A node is 32 bytes.
//! * **Breadth-first order.** The children of a directory are contiguous, so a
//!   directory needs only a start and a count. Parents always come before
//!   their children, so totals can be rolled up in a single reverse pass with
//!   no recursion.
//! * **All names in one buffer**, in node order, separated by NUL. Searching
//!   every name on the disk is then a linear scan over contiguous memory, and
//!   a match position maps back to its node by binary search.

use std::fmt;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// Index of a node in a [`Tree`]. The root is always 0.
pub type NodeId = u32;

/// Marks a [`RawEntry`] that is not a directory.
pub const NO_KEY: u32 = u32::MAX;

/// Facts about a node that are not sizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Flags(u16);

impl Flags {
    /// Another name for a file that is already counted elsewhere.
    pub const HARD_LINK: Flags = Flags(1 << 0);
    /// A symlink, junction or mount point. Never followed.
    pub const LINK: Flags = Flags(1 << 1);
    /// Contents live in the cloud; reading them would start a download.
    pub const CLOUD: Flags = Flags(1 << 2);
    /// A directory we were not allowed to list, so its size is unknown.
    pub const UNREADABLE: Flags = Flags(1 << 3);

    /// Whether every flag in `other` is set.
    pub fn contains(self, other: Flags) -> bool {
        self.0 & other.0 == other.0
    }
}

impl std::ops::BitOr for Flags {
    type Output = Flags;
    fn bitor(self, rhs: Flags) -> Flags {
        Flags(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for Flags {
    fn bitor_assign(&mut self, rhs: Flags) {
        self.0 |= rhs.0;
    }
}

#[derive(Debug, Clone, Copy)]
struct Node {
    /// For directories, includes everything below.
    size: u64,
    alloc: u64,
    parent: u32,
    name: u32,
    mtime: u32,
    /// Files: their [`Flags`]. Directories: `DIR` plus an index into `dirs`.
    meta: u32,
}

const DIR: u32 = 1 << 31;

#[derive(Debug, Clone, Copy)]
struct Dir {
    first_child: u32,
    children: u32,
    files: u32,
    dirs: u32,
    flags: Flags,
}

/// An entry as a scanner found it, before the tree exists.
#[derive(Debug, Clone, Copy)]
pub struct RawEntry {
    /// Logical size in bytes.
    pub size: u64,
    /// Bytes taken up on disk.
    pub alloc: u64,
    /// Identifies the file on its volume, for spotting hard links. 0 means
    /// "unknown" or "cannot have other names".
    pub file_id: u64,
    /// The key of the directory containing this entry.
    pub parent: u32,
    /// This entry's own key if it is a directory, otherwise [`NO_KEY`].
    pub key: u32,
    /// Modification time, in seconds since the Unix epoch.
    pub mtime: u32,
    /// Start of the name in [`Batch::names`].
    pub name_start: u32,
    /// Length of the name in bytes.
    pub name_len: u16,
    /// Anything unusual about the entry.
    pub flags: Flags,
}

/// Entries gathered by one scanner thread. Threads never share one.
#[derive(Debug, Clone, Default)]
pub struct Batch {
    /// The entries, in no particular order.
    pub entries: Vec<RawEntry>,
    /// Their names, back to back.
    pub names: Vec<u8>,
}

impl Batch {
    /// Adds an entry, filling in its name fields.
    pub fn push(&mut self, name: &[u8], entry: RawEntry) {
        let name = &name[..name.len().min(usize::from(u16::MAX))];
        let name_start = self.names.len() as u32;
        self.names.extend_from_slice(name);
        self.entries.push(RawEntry { name_start, name_len: name.len() as u16, ..entry });
    }

    fn name(&self, e: &RawEntry) -> &[u8] {
        let start = e.name_start as usize;
        &self.names[start..start + usize::from(e.name_len)]
    }
}

/// The directory a tree is rooted at.
#[derive(Debug, Clone)]
pub struct Root {
    /// Where it is. Paths of nodes are built by joining onto this.
    pub path: PathBuf,
    /// Its key, as used by [`RawEntry::parent`].
    pub key: u32,
    /// Bytes used by the directory itself, not counting its contents.
    pub alloc: u64,
    /// Modification time.
    pub mtime: u32,
    /// For example [`Flags::UNREADABLE`].
    pub flags: Flags,
}

/// The scan does not fit the tree's 32-bit indexes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuildError;

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("too many files: the index is limited to 2 billion entries and 4 GiB of names")
    }
}

impl std::error::Error for BuildError {}

/// A scanned directory tree. See the module source for the layout.
#[derive(Debug, Clone)]
pub struct Tree {
    root: PathBuf,
    nodes: Vec<Node>,
    dirs: Vec<Dir>,
    names: Vec<u8>,
    orphans: usize,
}

impl Tree {
    /// Links scanned entries into a tree.
    ///
    /// Entries may arrive in any order and from any number of threads. Those
    /// whose parent cannot be reached from the root are left out and counted
    /// in [`Tree::orphans`].
    pub fn build(root: Root, batches: &[Batch]) -> Result<Tree, BuildError> {
        let total: usize = batches.iter().map(|b| b.entries.len()).sum();
        let name_bytes: usize = batches.iter().map(|b| b.names.len()).sum();
        if total >= DIR as usize - 1 || batches.iter().any(|b| b.names.len() > u32::MAX as usize) {
            return Err(BuildError);
        }

        let by_parent = Grouped::new(batches, root.key);
        let mut nodes: Vec<Node> = Vec::with_capacity(total + 1);
        let mut names: Vec<u8> = Vec::with_capacity(name_bytes + total + 1);
        let mut dirs: Vec<Dir> = Vec::new();
        let mut dir_keys: Vec<u32> = Vec::new();
        // A directory has one parent, but a damaged or malicious image may
        // claim otherwise, or make a directory its own ancestor. Visiting each
        // key once turns those loops into plain missing entries.
        let mut seen = BitSet::new(by_parent.keys());
        let mut links = HardLinks::new(batches);

        let dir = |flags| Dir { first_child: 0, children: 0, files: 0, dirs: 0, flags };
        names.push(0);
        nodes.push(Node {
            size: 0,
            alloc: root.alloc,
            parent: 0,
            name: 0,
            mtime: root.mtime,
            meta: DIR,
        });
        dirs.push(dir(root.flags));
        dir_keys.push(root.key);
        seen.insert(root.key as usize);

        // `dirs` doubles as the breadth-first queue.
        let mut next = 0;
        while next < dirs.len() {
            let parent = if next == 0 { 0 } else { dirs[next].first_child };
            let first_child = nodes.len() as u32;
            for &(batch, index) in by_parent.children(dir_keys[next]) {
                let batch = &batches[batch as usize];
                let e = &batch.entries[index as usize];
                let id = nodes.len() as u32;
                let meta = if e.key == NO_KEY {
                    let mut flags = e.flags;
                    if e.file_id != 0 && !links.first_sighting(e.file_id) {
                        flags |= Flags::HARD_LINK;
                    }
                    u32::from(flags.0)
                } else {
                    if !seen.insert(e.key as usize) {
                        continue;
                    }
                    let meta = DIR | dirs.len() as u32;
                    // Until this directory is visited, remember its node here.
                    dirs.push(Dir { first_child: id, ..dir(e.flags) });
                    dir_keys.push(e.key);
                    meta
                };
                let name = u32::try_from(names.len()).map_err(|_| BuildError)?;
                names.extend_from_slice(batch.name(e));
                names.push(0);
                nodes.push(Node {
                    size: e.size,
                    alloc: e.alloc,
                    parent,
                    name,
                    mtime: e.mtime,
                    meta,
                });
            }
            dirs[next].first_child = first_child;
            dirs[next].children = nodes.len() as u32 - first_child;
            next += 1;
        }

        let orphans = total + 1 - nodes.len();
        let mut tree = Tree { root: root.path, nodes, dirs, names, orphans };
        tree.roll_up();
        tree.nodes.shrink_to_fit();
        tree.names.shrink_to_fit();
        Ok(tree)
    }

    /// Adds every node to its parent, last to first. Breadth-first order means
    /// a directory is complete by the time it is added to its own parent.
    fn roll_up(&mut self) {
        for i in (1..self.nodes.len()).rev() {
            let node = self.nodes[i];
            let (files, dirs) = match node.meta & DIR {
                0 => (1, 0),
                _ => {
                    let d = self.dirs[(node.meta & !DIR) as usize];
                    (d.files, d.dirs + 1)
                }
            };
            let parent = &mut self.nodes[node.parent as usize];
            let is_duplicate =
                node.meta & DIR == 0 && Flags(node.meta as u16).contains(Flags::HARD_LINK);
            if !is_duplicate {
                // Saturating: a hostile image can claim any size it likes.
                parent.size = parent.size.saturating_add(node.size);
                parent.alloc = parent.alloc.saturating_add(node.alloc);
            }
            let dir = &mut self.dirs[(parent.meta & !DIR) as usize];
            dir.files += files;
            dir.dirs += dirs;
        }
    }

    /// Number of nodes, including the root.
    #[allow(clippy::len_without_is_empty)] // there is always a root
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Entries that were found but hang off no reachable directory.
    pub fn orphans(&self) -> usize {
        self.orphans
    }

    /// Heap memory held by the tree.
    pub fn memory_bytes(&self) -> usize {
        self.nodes.capacity() * size_of::<Node>()
            + self.dirs.capacity() * size_of::<Dir>()
            + self.names.capacity()
    }

    fn dir(&self, id: NodeId) -> Option<&Dir> {
        let meta = self.nodes[id as usize].meta;
        (meta & DIR != 0).then(|| &self.dirs[(meta & !DIR) as usize])
    }

    /// The path the tree was built for.
    pub fn root_path(&self) -> &Path {
        &self.root
    }

    /// Whether the node is a directory.
    pub fn is_dir(&self, id: NodeId) -> bool {
        self.nodes[id as usize].meta & DIR != 0
    }

    /// Logical size. For directories, the sum of everything below.
    pub fn size(&self, id: NodeId) -> u64 {
        self.nodes[id as usize].size
    }

    /// Bytes used on disk. For directories, the sum of everything below, with
    /// hard-linked files counted once.
    pub fn alloc(&self, id: NodeId) -> u64 {
        self.nodes[id as usize].alloc
    }

    /// Modification time, in seconds since the Unix epoch.
    pub fn mtime(&self, id: NodeId) -> u32 {
        self.nodes[id as usize].mtime
    }

    /// Anything unusual about the node.
    pub fn flags(&self, id: NodeId) -> Flags {
        match self.dir(id) {
            Some(d) => d.flags,
            None => Flags(self.nodes[id as usize].meta as u16),
        }
    }

    /// The containing directory, or `None` for the root.
    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        (id != 0).then(|| self.nodes[id as usize].parent)
    }

    /// Children of a directory, in scan order. Empty for files.
    pub fn children(&self, id: NodeId) -> Range<NodeId> {
        self.dir(id).map_or(0..0, |d| d.first_child..d.first_child + d.children)
    }

    /// Files below a directory, at any depth.
    pub fn file_count(&self, id: NodeId) -> u32 {
        self.dir(id).map_or(0, |d| d.files)
    }

    /// Directories below a directory, at any depth.
    pub fn dir_count(&self, id: NodeId) -> u32 {
        self.dir(id).map_or(0, |d| d.dirs)
    }

    /// The node's own name. Empty for the root.
    ///
    /// UTF-8 on Windows and for NTFS images; raw bytes on Unix. Names can
    /// contain control characters, so pass them through
    /// [`format::printable`](crate::format::printable) before showing them.
    pub fn name(&self, id: NodeId) -> &[u8] {
        let range = self.name_range(id);
        &self.names[range]
    }

    fn name_range(&self, id: NodeId) -> Range<usize> {
        let start = self.nodes[id as usize].name as usize;
        let end = self.nodes.get(id as usize + 1).map_or(self.names.len(), |n| n.name as usize);
        start..end - 1
    }

    /// The NUL-separated names of a range of nodes, and where they start.
    pub(crate) fn names_of(&self, nodes: Range<NodeId>) -> (&[u8], usize) {
        if nodes.is_empty() {
            return (&[], 0);
        }
        let start = self.name_range(nodes.start).start;
        let end = self.name_range(nodes.end - 1).end;
        (&self.names[start..end], start)
    }

    /// The node whose name covers a position in the name buffer.
    pub(crate) fn node_at(&self, position: usize, within: Range<NodeId>) -> NodeId {
        let slice = &self.nodes[within.start as usize..within.end as usize];
        let after = slice.partition_point(|n| n.name as usize <= position);
        within.start + after as u32 - 1
    }

    /// Full path of a node.
    pub fn path(&self, id: NodeId) -> PathBuf {
        let mut chain = Vec::new();
        let mut at = id;
        while let Some(parent) = self.parent(at) {
            chain.push(at);
            at = parent;
        }
        let mut path = self.root.clone();
        path.extend(chain.iter().rev().map(|&n| bytes_to_path(self.name(n))));
        path
    }

    /// Children sorted by space used, largest first.
    pub fn children_by_alloc(&self, id: NodeId) -> Vec<NodeId> {
        let mut children: Vec<_> = self.children(id).collect();
        children.sort_unstable_by_key(|&c| (std::cmp::Reverse(self.alloc(c)), c));
        children
    }
}

/// Turns a stored name back into something the OS understands.
pub(crate) fn bytes_to_path(name: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(std::ffi::OsStr::from_bytes(name))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(String::from_utf8_lossy(name).into_owned())
    }
}

/// Entries grouped by parent with a counting sort: O(n), two allocations.
struct Grouped {
    starts: Vec<u32>,
    order: Vec<(u32, u32)>,
}

impl Grouped {
    fn new(batches: &[Batch], root_key: u32) -> Self {
        let entries = || batches.iter().flat_map(|b| &b.entries);
        // Keys are dense (directory counter, or MFT record number), so an
        // array indexed by key beats a hash map. A parent that is not itself a
        // known directory can never be reached, which keeps the array bounded
        // by real directories rather than by whatever numbers are on disk.
        let max = entries().filter(|e| e.key != NO_KEY).map(|e| e.key).max();
        let keys = max.unwrap_or(0).max(root_key) as usize + 1;

        let mut starts = vec![0u32; keys + 1];
        for e in entries().filter(|e| (e.parent as usize) < keys) {
            starts[e.parent as usize + 1] += 1;
        }
        for i in 1..starts.len() {
            starts[i] += starts[i - 1];
        }
        let mut cursor = starts.clone();
        let mut order = vec![(0, 0); starts[keys] as usize];
        for (b, batch) in batches.iter().enumerate() {
            for (i, e) in batch.entries.iter().enumerate() {
                if let Some(at) = cursor[..keys].get_mut(e.parent as usize) {
                    order[*at as usize] = (b as u32, i as u32);
                    *at += 1;
                }
            }
        }
        Grouped { starts, order }
    }

    fn keys(&self) -> usize {
        self.starts.len() - 1
    }

    fn children(&self, key: u32) -> &[(u32, u32)] {
        let key = key as usize;
        &self.order[self.starts[key] as usize..self.starts[key + 1] as usize]
    }
}

#[derive(Debug)]
struct BitSet(Vec<u64>);

impl BitSet {
    fn new(bits: usize) -> Self {
        BitSet(vec![0; bits.div_ceil(64)])
    }

    /// Returns false if the bit was already set.
    fn insert(&mut self, bit: usize) -> bool {
        let (word, mask) = (&mut self.0[bit / 64], 1 << (bit % 64));
        let new = *word & mask == 0;
        *word |= mask;
        new
    }
}

/// Remembers which files have been counted, so that a file with several names
/// is only counted once.
enum HardLinks {
    /// NTFS ids are MFT record numbers: small and dense, so one bit each does.
    Dense(BitSet),
    /// Inode numbers and ReFS ids can be anything.
    Sparse(std::collections::HashSet<u64>),
}

impl HardLinks {
    /// Low 48 bits of an NTFS file id. The top 16 are a reuse counter.
    const RECORD: u64 = 0xFFFF_FFFF_FFFF;
    /// 1 Gi records is 128 MiB of bitmap, far beyond any real volume.
    const MAX_DENSE: u64 = 1 << 30;

    fn new(batches: &[Batch]) -> Self {
        let ids = || batches.iter().flat_map(|b| &b.entries).map(|e| e.file_id);
        let max = ids().map(|id| id & Self::RECORD).max().unwrap_or(0);
        if cfg!(windows) && max < Self::MAX_DENSE {
            HardLinks::Dense(BitSet::new(max as usize + 1))
        } else {
            HardLinks::Sparse(std::collections::HashSet::new())
        }
    }

    fn first_sighting(&mut self, id: u64) -> bool {
        match self {
            HardLinks::Dense(bits) => bits.insert((id & Self::RECORD) as usize),
            HardLinks::Sparse(set) => set.insert(id),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(parent: u32, key: u32, size: u64) -> RawEntry {
        RawEntry {
            size,
            alloc: size.next_multiple_of(4096),
            file_id: 0,
            parent,
            key,
            mtime: 0,
            name_start: 0,
            name_len: 0,
            flags: Flags::default(),
        }
    }

    fn root() -> Root {
        Root { path: "/data".into(), key: 0, alloc: 0, mtime: 0, flags: Flags::default() }
    }

    fn find(tree: &Tree, name: &str) -> NodeId {
        (0..tree.len() as u32).find(|&i| tree.name(i) == name.as_bytes()).expect(name)
    }

    #[test]
    fn links_entries_from_several_threads_in_any_order() {
        // /data/{a/{b/{deep},x},y}, with children reported before parents.
        let (mut one, mut two) = (Batch::default(), Batch::default());
        one.push(b"deep", entry(2, NO_KEY, 100));
        one.push(b"a", entry(0, 1, 0));
        two.push(b"y", entry(0, NO_KEY, 9000));
        two.push(b"x", entry(1, NO_KEY, 10));
        two.push(b"b", entry(1, 2, 0));
        let tree = Tree::build(root(), &[one, two]).unwrap();

        assert_eq!(tree.len(), 6);
        assert_eq!((tree.size(0), tree.alloc(0)), (9110, 12288 + 4096 + 4096));
        assert_eq!((tree.file_count(0), tree.dir_count(0)), (3, 2));
        let a = find(&tree, "a");
        assert_eq!((tree.size(a), tree.file_count(a), tree.dir_count(a)), (110, 2, 1));
        assert_eq!(tree.path(find(&tree, "deep")), Path::new("/data/a/b/deep"));
        let order: Vec<_> = tree.children_by_alloc(0).iter().map(|&c| tree.name(c)).collect();
        assert_eq!(order, [b"y", b"a"]);
    }

    #[test]
    fn hard_links_count_once_but_stay_visible() {
        let mut b = Batch::default();
        for name in ["one", "two", "three"] {
            b.push(name.as_bytes(), RawEntry { file_id: 77, ..entry(0, NO_KEY, 4096) });
        }
        b.push(b"unrelated", RawEntry { file_id: 78, ..entry(0, NO_KEY, 4096) });
        let tree = Tree::build(root(), &[b]).unwrap();
        assert_eq!(tree.size(0), 8192);
        assert_eq!(tree.file_count(0), 4);
        let linked = (1..5).filter(|&i| tree.flags(i).contains(Flags::HARD_LINK)).count();
        assert_eq!(linked, 2);
        assert!((1..5).all(|i| tree.size(i) == 4096));
    }

    #[test]
    fn loops_and_orphans_do_not_hang_or_panic() {
        let mut b = Batch::default();
        b.push(b"ok", entry(0, NO_KEY, 1));
        b.push(b"self", entry(3, 3, 0)); // its own parent
        b.push(b"p", entry(5, 4, 0)); // two directories containing each other
        b.push(b"q", entry(4, 5, 0));
        b.push(b"root again", entry(0, 0, 0)); // claims to be the root
        b.push(b"twice", entry(0, 6, 0)); // one directory, two names
        b.push(b"twice", entry(0, 6, 0));
        b.push(b"nowhere", entry(u32::MAX - 1, NO_KEY, 1));
        let tree = Tree::build(root(), &[b]).unwrap();
        assert_eq!(tree.len(), 3);
        assert_eq!(tree.orphans(), 6);
    }

    #[test]
    fn an_empty_scan_is_just_a_root() {
        let tree = Tree::build(root(), &[]).unwrap();
        assert_eq!(tree.len(), 1);
        assert_eq!(tree.children(0), 1..1);
        assert_eq!(tree.name(0), b"");
        assert_eq!(tree.path(0), Path::new("/data"));
        assert_eq!(tree.parent(0), None);
    }

    #[test]
    fn name_positions_map_back_to_nodes() {
        let mut b = Batch::default();
        for name in ["alpha", "b", "gamma"] {
            b.push(name.as_bytes(), entry(0, NO_KEY, 1));
        }
        let tree = Tree::build(root(), &[b]).unwrap();
        let (names, base) = tree.names_of(1..4);
        assert_eq!(names, b"alpha\0b\0gamma");
        for (needle, node) in [("alpha", 1), ("pha", 1), ("b", 2), ("gamma", 3), ("mma", 3)] {
            let at = names.windows(needle.len()).position(|w| w == needle.as_bytes()).unwrap();
            assert_eq!(tree.node_at(base + at, 1..4), node, "{needle}");
        }
    }

    #[test]
    fn nodes_stay_small() {
        assert_eq!(size_of::<Node>(), 32);
    }
}
