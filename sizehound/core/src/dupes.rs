//! Finding files with identical contents.
//!
//! Reading every file on a disk takes hours, so the work is arranged to read
//! as little as possible:
//!
//! 1. Files with a unique size cannot have a duplicate. The sizes are already
//!    in memory, so this step is free and usually discards most files.
//! 2. Of the rest, hash only the first and last 16 KiB. Different files nearly
//!    always differ there.
//! 3. Hash the remaining candidates in full with BLAKE3.
//!
//! Hard links are ignored (deleting one frees nothing), and so are files that
//! exist only in the cloud: reading one of those would download it.

use crate::parallel;
use crate::tree::{Flags, NodeId, Tree};
use blake3::{Hash, Hasher};
use std::cmp::Reverse;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Settings for [`find`].
#[derive(Debug, Clone)]
pub struct DupeOptions {
    /// Ignore files smaller than this. Empty files are always ignored.
    pub min_size: u64,
    /// Files to read at once. Defaults to the number of logical CPUs, which
    /// suits SSDs; use 1 for a spinning disk.
    pub threads: Option<usize>,
}

impl Default for DupeOptions {
    fn default() -> Self {
        DupeOptions { min_size: 1 << 20, threads: None }
    }
}

/// Files that are byte-for-byte the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DupeGroup {
    /// Size of each copy.
    pub size: u64,
    /// The copies, oldest first.
    pub files: Vec<NodeId>,
    /// Space that keeping only one copy would free.
    pub reclaimable: u64,
}

/// Result of [`find`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DupeReport {
    /// Groups of two or more, most reclaimable space first.
    pub groups: Vec<DupeGroup>,
    /// Space that keeping one copy from every group would free.
    pub reclaimable: u64,
    /// Files that shared a size with another and had to be opened.
    pub candidates: u64,
    /// Bytes read from disk.
    pub bytes_read: u64,
    /// Files that could not be read, or that changed since the scan.
    pub unreadable: u64,
}

const EDGE: u64 = 16 << 10;

/// Finds duplicate files in a scanned tree.
pub fn find(tree: &Tree, options: &DupeOptions) -> DupeReport {
    let threads = options.threads.unwrap_or_else(parallel::cpu_threads);
    let skip = [Flags::HARD_LINK, Flags::LINK, Flags::CLOUD];
    let mut files: Vec<NodeId> = (0..tree.len() as NodeId)
        .filter(|&id| {
            let flags = tree.flags(id);
            !tree.is_dir(id)
                && tree.size(id) >= options.min_size.max(1)
                && !skip.iter().any(|&f| flags.contains(f))
        })
        .collect();

    files.sort_unstable_by_key(|&id| (Reverse(tree.size(id)), id));
    let files: Vec<NodeId> = runs(&files, |&id| tree.size(id)).flatten().copied().collect();

    let read = AtomicU64::new(0);
    let unreadable = AtomicU64::new(0);
    let hash = |files: &[NodeId], whole: bool| -> Vec<(u64, Hash, NodeId)> {
        let hashed = parallel::map(files, threads, |&id| {
            let size = tree.size(id);
            match hash_file(&tree.path(id), size, whole, &read) {
                Ok(hash) => Some((size, hash, id)),
                Err(_) => {
                    unreadable.fetch_add(1, Ordering::Relaxed);
                    None
                }
            }
        });
        let mut hashed: Vec<_> = hashed.into_iter().flatten().collect();
        hashed.sort_unstable_by_key(|&(size, hash, id)| (Reverse(size), *hash.as_bytes(), id));
        hashed
    };

    let edges = hash(&files, false);
    let mut same: Vec<Vec<NodeId>> = Vec::new();
    let mut undecided = Vec::new();
    for run in runs(&edges, |&(size, hash, _)| (size, hash)) {
        let ids = run.iter().map(|&(_, _, id)| id);
        if run[0].0 <= 2 * EDGE {
            same.push(ids.collect()); // the edges were the whole file
        } else {
            undecided.extend(ids);
        }
    }
    let whole = hash(&undecided, true);
    let confirmed = runs(&whole, |&(size, hash, _)| (size, hash));
    same.extend(confirmed.map(|run| run.iter().map(|&(_, _, id)| id).collect()));

    let mut groups: Vec<_> = same
        .into_iter()
        .map(|mut files| {
            files.sort_unstable_by_key(|&id| (tree.mtime(id), id));
            let total: u64 = files.iter().map(|&id| tree.alloc(id)).sum();
            let keep = files.iter().map(|&id| tree.alloc(id)).min().unwrap_or(0);
            DupeGroup { size: tree.size(files[0]), files, reclaimable: total - keep }
        })
        .collect();
    groups.sort_unstable_by_key(|g| (Reverse(g.reclaimable), g.files[0]));

    DupeReport {
        reclaimable: groups.iter().map(|g| g.reclaimable).sum(),
        groups,
        candidates: files.len() as u64,
        bytes_read: read.into_inner(),
        unreadable: unreadable.into_inner(),
    }
}

/// Runs of two or more neighbours with equal keys.
fn runs<T, K: PartialEq>(items: &[T], key: impl Fn(&T) -> K) -> impl Iterator<Item = &[T]> {
    items.chunk_by(move |a, b| key(a) == key(b)).filter(|run| run.len() > 1)
}

fn hash_file(path: &Path, size: u64, whole: bool, read: &AtomicU64) -> io::Result<Hash> {
    let mut file = open_local(path, size)?;
    let mut hasher = Hasher::new();
    if whole || size <= 2 * EDGE {
        io::copy(&mut (&mut file).take(size), &mut hasher)?;
    } else {
        io::copy(&mut (&mut file).take(EDGE), &mut hasher)?;
        file.seek(SeekFrom::Start(size - EDGE))?;
        io::copy(&mut (&mut file).take(EDGE), &mut hasher)?;
    }
    read.fetch_add(hasher.count(), Ordering::Relaxed);
    let expected = if whole { size } else { size.min(2 * EDGE) };
    if hasher.count() != expected {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(hasher.finalize())
}

/// Opens a file only if it is still the one we scanned and its contents are on
/// this machine.
fn open_local(path: &Path, size: u64) -> io::Result<File> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() != size {
        return Err(io::Error::other("changed since the scan"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        // Asks storage providers not to fetch anything on our behalf. Not all
        // of them listen, hence the attribute check as well.
        const FILE_FLAG_OPEN_NO_RECALL: u32 = 0x0010_0000;
        if crate::scan::is_remote(meta.file_attributes()) {
            return Err(io::Error::other("only in the cloud"));
        }
        std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_OPEN_NO_RECALL).open(path)
    }
    #[cfg(not(windows))]
    File::open(path)
}
