//! What the file table remembers about files that are gone.
//!
//! Deleting a file on NTFS clears one bit in its MFT record and frees its
//! clusters. The record itself, with the name, size, timestamps and parent,
//! stays until the slot is needed again, which can take months. This module
//! reads those leftovers. It lists them; it does not recover contents.

use crate::scan::{ScanError, open_volume, volume_source};
use sizehound_ntfs::{
    AttributeKind, FileReference, Namespace, ROOT_RECORD, Record, filetime_to_unix,
};
use std::collections::HashMap;
use std::path::Path;

/// A deleted file or directory whose record has not been reused yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedFile {
    /// Its slot in the MFT.
    pub record: u64,
    /// Where it was, separated by `/`. Starts with `?` if a parent directory
    /// has been overwritten and the rest of the path is unknown.
    pub path: String,
    /// Logical size in bytes.
    pub size: u64,
    /// Last modification, in seconds since the Unix epoch.
    pub modified: u32,
    /// Whether it was a directory.
    pub is_dir: bool,
    /// The contents were small enough to live in the record itself, so they
    /// are still there.
    pub resident: bool,
}

struct Dir {
    sequence: u16,
    in_use: bool,
    parent: FileReference,
    name: String,
}

/// Lists deleted files on an NTFS image, or on a live drive such as `C:\`
/// (which needs administrator rights). Largest first.
pub fn deleted_files(source: &Path) -> Result<Vec<DeletedFile>, ScanError> {
    let (file, volume) = open_volume(&volume_source(source)?)?;
    let mut dirs: HashMap<u64, Dir> = HashMap::new();
    let mut found: Vec<(DeletedFile, FileReference)> = Vec::new();

    let mut buf = Vec::new();
    for chunk in volume.chunks(1 << 20) {
        volume.read_chunk(&file, &chunk, &mut buf)?;
        for (number, record) in volume.records(&chunk, &mut buf) {
            let Ok(record) = record else { continue };
            // Extension records have no identity of their own.
            if record.base().is_some() {
                continue;
            }
            let name = record
                .attributes()
                .filter_map(|a| a.file_name())
                .find(|n| n.namespace != Namespace::Dos);
            let Some(name) = name else { continue };

            if record.is_directory() {
                dirs.insert(
                    number,
                    Dir {
                        sequence: record.sequence(),
                        in_use: record.in_use(),
                        parent: name.parent,
                        name: name.to_string_lossy(),
                    },
                );
            }
            if !record.in_use() {
                found.push((describe(number, &record, name.to_string_lossy()), name.parent));
            }
        }
    }

    // Parents may come later in the table than their children, so paths can
    // only be put together once everything has been read.
    let mut out: Vec<_> = found
        .into_iter()
        .map(|(file, parent)| DeletedFile { path: full_path(&dirs, parent, &file.path), ..file })
        .collect();
    out.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));
    Ok(out)
}

fn describe(number: u64, record: &Record<'_>, name: String) -> DeletedFile {
    let data = record.attributes().find(|a| a.kind() == AttributeKind::Data && !a.is_named());
    let resident = data.and_then(|a| a.resident());
    let size = match resident {
        Some(v) => v.len() as u64,
        None => data.and_then(|a| a.non_resident()?.data_size()).unwrap_or(0),
    };
    let info = record.attributes().find_map(|a| a.standard_info());
    DeletedFile {
        record: number,
        path: name,
        size,
        modified: info.map_or(0, |i| filetime_to_unix(i.modified)),
        is_dir: record.is_directory(),
        resident: resident.is_some_and(|v| !v.is_empty()),
    }
}

fn full_path(dirs: &HashMap<u64, Dir>, mut parent: FileReference, name: &str) -> String {
    /// Longer than any path Windows can create; stops loops in bad images.
    const MAX_DEPTH: usize = 1024;

    let mut parts = vec![name];
    while parent.record != ROOT_RECORD {
        let dir = dirs.get(&parent.record).filter(|d| {
            // A slot's sequence number goes up when it is freed. So the same
            // directory is either alive with the number we remember, or
            // deleted with the next one. Anything else is a new tenant.
            let expected = match d.in_use {
                true => parent.sequence,
                false => parent.sequence.wrapping_add(1),
            };
            d.sequence == expected
        });
        match dir {
            Some(dir) if parts.len() < MAX_DEPTH => {
                parts.push(&dir.name);
                parent = dir.parent;
            }
            _ => {
                parts.push("?");
                break;
            }
        }
    }
    parts.reverse();
    parts.join("/")
}
