//! The fast backend: read the NTFS master file table straight off the volume.

use super::attributes::{flags, is_cloud_tag};
use super::{Backend, Progress, Scan, ScanError, ScanOptions};
use crate::parallel;
use crate::tree::{Batch, Flags, NO_KEY, RawEntry, Root, Tree};
use sizehound_ntfs::{
    AttributeKind, Chunk, FileName, Namespace, ROOT_RECORD, Record, RecordError, Volume,
    filetime_to_unix,
};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How much of the table each thread reads at once. Large enough that an SSD
/// is busy transferring rather than seeking, small enough to balance well.
const CHUNK_BYTES: usize = 1 << 20;

/// `$BadClus` has a stream that claims to be as large as the whole volume.
const BAD_CLUSTERS_RECORD: u64 = 8;

pub(super) fn scan_live(
    path: &Path,
    options: &ScanOptions,
    progress: &Progress,
) -> Result<Scan, ScanError> {
    let (device, inside) = device_for(path).ok_or_else(|| ScanError::NoVolume(path.to_owned()))?;
    let found = read_table(&device, options, progress)?;
    found.into_scan(path.to_owned(), &inside)
}

pub(super) fn scan_image(
    image: &Path,
    options: &ScanOptions,
    progress: &Progress,
) -> Result<Scan, ScanError> {
    read_table(image, options, progress)?.into_scan(image.to_owned(), &[])
}

/// Splits `C:\Users\me` into the raw device for `C:` and `["Users", "me"]`.
#[cfg(windows)]
fn device_for(path: &Path) -> Option<(PathBuf, Vec<String>)> {
    use std::path::{Component, Prefix};
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else { return None };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return None;
    };
    let inside = parts.filter_map(|c| match c {
        Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
        _ => None,
    });
    Some((format!(r"\\.\{}:", char::from(letter)).into(), inside.collect()))
}

#[cfg(not(windows))]
fn device_for(_: &Path) -> Option<(PathBuf, Vec<String>)> {
    None
}

/// Maps a drive such as `C:\` to its raw device. Images are used as they are.
pub(crate) fn volume_source(path: &Path) -> Result<PathBuf, ScanError> {
    if !path.is_dir() {
        return Ok(path.to_owned());
    }
    let full = path.canonicalize().map_err(|e| ScanError::Root(path.to_owned(), e))?;
    let (device, _) = device_for(&full).ok_or_else(|| ScanError::NoVolume(path.to_owned()))?;
    Ok(device)
}

/// Opens a raw device or image and parses its boot sector.
pub(crate) fn open_volume(path: &Path) -> Result<(File, Volume), ScanError> {
    let file = open(path)?;
    let volume = Volume::open(&file)?;
    Ok((file, volume))
}

fn open(path: &Path) -> Result<File, ScanError> {
    File::open(path).map_err(|e| {
        let is_device = path.as_os_str().as_encoded_bytes().starts_with(br"\\.\");
        if is_device && e.kind() == io::ErrorKind::PermissionDenied {
            ScanError::NeedsAdmin
        } else {
            ScanError::Root(path.to_owned(), e)
        }
    })
}

/// Everything learned from one pass over the table.
#[derive(Default)]
struct Found {
    batches: Vec<Batch>,
    /// Space used by the root directory's index, and its timestamp.
    root: (u64, u32),
    damaged: u64,
}

fn read_table(path: &Path, options: &ScanOptions, progress: &Progress) -> Result<Found, ScanError> {
    let (_, volume) = open_volume(path)?;
    let threads = options.threads();
    let chunks: Vec<_> = volume.chunks(CHUNK_BYTES).collect();
    // One big share per thread would finish unevenly, because parts of the
    // table are mostly free slots. Hand out small groups instead, and give
    // each group its own handle: reads on a shared one are serialised.
    let per_group = chunks.len().div_ceil(threads * 8).max(1);
    let groups: Vec<_> = chunks.chunks(per_group).collect();

    let outputs = parallel::map(&groups, threads, |group| -> Result<Output, ScanError> {
        let file = open(path)?;
        let mut out = Output::default();
        let mut buf = Vec::new();
        for chunk in *group {
            if progress.is_cancelled() {
                return Err(ScanError::Cancelled);
            }
            volume.read_chunk(&file, chunk, &mut buf)?;
            out.digest(&volume, chunk, &mut buf, progress);
        }
        Ok(out)
    });

    let mut found = Found::default();
    let mut partials = Vec::new();
    for out in outputs {
        let out = out?;
        found.batches.push(out.batch);
        found.root = out.root.unwrap_or(found.root);
        found.damaged += out.damaged;
        partials.extend(out.partials);
    }
    let (batch, root) = join_partials(partials);
    found.batches.push(batch);
    found.root = root.unwrap_or(found.root);
    Ok(found)
}

#[derive(Default)]
struct Output {
    batch: Batch,
    partials: Vec<Partial>,
    root: Option<(u64, u32)>,
    damaged: u64,
}

/// One record's share of a file that is spread over several records.
struct Partial {
    /// The file's base record, and which incarnation of it.
    owner: (u64, u16),
    is_base: bool,
    facts: Facts,
    names: Vec<(u32, Vec<u8>)>,
}

#[derive(Clone, Copy, Default)]
struct Facts {
    size: u64,
    alloc: u64,
    mtime: u32,
    attributes: u32,
    tag: u32,
    is_dir: bool,
    /// Some attributes live in other records.
    spilled: bool,
}

impl Facts {
    fn gather(number: u64, record: &Record<'_>) -> Facts {
        let mut facts = Facts { is_dir: record.is_directory(), ..Facts::default() };
        for a in record.attributes() {
            match a.kind() {
                AttributeKind::StandardInformation => {
                    if let Some(info) = a.standard_info() {
                        facts.mtime = filetime_to_unix(info.modified);
                        facts.attributes = info.flags;
                    }
                }
                AttributeKind::AttributeList => facts.spilled = true,
                AttributeKind::ReparsePoint => facts.tag = a.reparse_tag().unwrap_or(0),
                AttributeKind::Data | AttributeKind::IndexAllocation
                    if number != BAD_CLUSTERS_RECORD =>
                {
                    let (size, alloc) = match (a.resident(), a.non_resident()) {
                        // Small values sit inside the record. Windows reports
                        // those as using their size rounded up to 8 bytes.
                        (Some(v), _) => (v.len() as u64, (v.len() as u64).next_multiple_of(8)),
                        (None, Some(nr)) => {
                            (nr.data_size().unwrap_or(0), nr.allocated_size().unwrap_or(0))
                        }
                        (None, None) => (0, 0),
                    };
                    // Alternate streams take up space but do not change what
                    // anyone would call the file's size.
                    if a.kind() == AttributeKind::Data && !a.is_named() {
                        facts.size = facts.size.saturating_add(size);
                    }
                    facts.alloc = facts.alloc.saturating_add(alloc);
                }
                _ => {}
            }
        }
        facts
    }

    fn merge(&mut self, other: &Facts) {
        self.size = self.size.saturating_add(other.size);
        self.alloc = self.alloc.saturating_add(other.alloc);
        self.mtime = self.mtime.max(other.mtime);
        self.attributes |= other.attributes;
        self.tag |= other.tag;
        self.is_dir |= other.is_dir;
    }

    fn entry(&self, number: u64, names: usize, parent: u32) -> RawEntry {
        let mut flags = flags(self.attributes, self.tag);
        if is_cloud_tag(self.tag) && self.alloc == 0 && self.size > 0 {
            flags |= Flags::CLOUD;
        }
        let is_dir = self.is_dir && !flags.contains(Flags::LINK);
        RawEntry {
            size: if is_dir { 0 } else { self.size },
            alloc: self.alloc,
            file_id: if names > 1 && !is_dir { number } else { 0 },
            parent,
            key: if is_dir { number as u32 } else { NO_KEY },
            mtime: self.mtime,
            name_start: 0,
            name_len: 0,
            flags,
        }
    }
}

/// Real names of a record, without 8.3 aliases.
fn names<'a>(record: &Record<'a>) -> impl Iterator<Item = FileName<'a>> + use<'a> {
    record
        .attributes()
        .filter_map(|a| a.file_name())
        .filter(|n| n.namespace != Namespace::Dos && n.parent.record < u64::from(NO_KEY))
}

impl Output {
    fn digest(&mut self, volume: &Volume, chunk: &Chunk, buf: &mut [u8], progress: &Progress) {
        let before = self.batch.entries.len();
        let mut bytes = 0u64;
        for (number, record) in volume.records(chunk, buf) {
            match record {
                Ok(record) if record.in_use() && number < u64::from(NO_KEY) => {
                    bytes = bytes.saturating_add(self.add(number, &record));
                }
                Ok(_) | Err(RecordError::Unused) => {}
                Err(_) => self.damaged += 1,
            }
        }
        progress.add((self.batch.entries.len() - before) as u64, bytes);
    }

    /// Files a record away and returns how much space it accounts for.
    fn add(&mut self, number: u64, record: &Record<'_>) -> u64 {
        let facts = Facts::gather(number, record);
        let base = record.base();

        if base.is_some() || facts.spilled {
            let owned = |n: FileName<'_>| {
                let mut utf8 = Vec::new();
                n.push_utf8(&mut utf8);
                (n.parent.record as u32, utf8)
            };
            self.partials.push(Partial {
                owner: base.map_or((number, record.sequence()), |b| (b.record, b.sequence)),
                is_base: base.is_none(),
                facts,
                names: names(record).map(owned).collect(),
            });
        } else if number == ROOT_RECORD {
            self.root = Some((facts.alloc, facts.mtime));
        } else {
            let count = names(record).count();
            for name in names(record) {
                // Decode straight into the batch; this is the hot path.
                let start = self.batch.names.len();
                name.push_utf8(&mut self.batch.names);
                self.batch.entries.push(RawEntry {
                    name_start: start as u32,
                    name_len: (self.batch.names.len() - start) as u16,
                    ..facts.entry(number, count, name.parent.record as u32)
                });
            }
        }
        facts.alloc
    }
}

/// Reassembles files whose attributes were spread over several records.
///
/// These are rare, so they take a slower path through a hash map and
/// everything else stays allocation-free.
fn join_partials(partials: Vec<Partial>) -> (Batch, Option<(u64, u32)>) {
    let mut files: HashMap<(u64, u16), Partial> = HashMap::new();
    for p in partials {
        match files.entry(p.owner) {
            Entry::Vacant(slot) => {
                slot.insert(p);
            }
            Entry::Occupied(mut slot) => {
                let file = slot.get_mut();
                file.facts.merge(&p.facts);
                file.names.extend(p.names);
                file.is_base |= p.is_base;
            }
        }
    }

    // Without its base record, an extension is debris from a deleted file.
    let mut files: Vec<_> = files.into_values().filter(|f| f.is_base).collect();
    files.sort_unstable_by_key(|f| f.owner);
    let mut batch = Batch::default();
    let mut root = None;
    for file in files {
        let number = file.owner.0;
        if number == ROOT_RECORD {
            root = Some((file.facts.alloc, file.facts.mtime));
            continue;
        }
        for (parent, name) in &file.names {
            batch.push(name, file.facts.entry(number, file.names.len(), *parent));
        }
    }
    (batch, root)
}

impl Found {
    fn into_scan(self, path: PathBuf, inside: &[String]) -> Result<Scan, ScanError> {
        let (alloc, mtime) = self.root;
        let mut root =
            Root { path, key: ROOT_RECORD as u32, alloc, mtime, flags: Flags::default() };
        for name in inside {
            let Some(entry) = self.child(root.key, name.as_bytes()) else {
                return Err(ScanError::NotFound(root.path));
            };
            (root.key, root.alloc, root.mtime) = (entry.key, entry.alloc, entry.mtime);
        }
        Ok(Scan {
            tree: Tree::build(root, &self.batches)?,
            backend: Backend::Mft,
            elapsed: Duration::ZERO,
            errors: Vec::new(),
            error_count: self.damaged,
            hint: None,
        })
    }

    /// Finds a subdirectory with a linear search. There are at most a handful
    /// of path components, so building an index for them would cost more.
    fn child(&self, parent: u32, name: &[u8]) -> Option<&RawEntry> {
        self.batches.iter().find_map(|b| {
            b.entries.iter().find(|e| {
                let start = e.name_start as usize;
                e.parent == parent
                    && e.key != NO_KEY
                    && &b.names[start..start + usize::from(e.name_len)] == name
            })
        })
    }
}
