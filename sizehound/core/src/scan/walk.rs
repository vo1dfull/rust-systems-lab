//! The portable backend: list every directory, many at a time.

use super::list::{Lister, start};
use super::pool::Pool;
use super::{Backend, Progress, Scan, ScanError, ScanOptions};
use crate::tree::{Batch, Flags, NO_KEY, RawEntry, Root, Tree, bytes_to_path};
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// What a platform's directory lister reports about one entry.
pub(super) struct Listed<'a> {
    pub name: &'a [u8],
    pub is_dir: bool,
    /// False for directories that must be counted but not entered.
    pub descend: bool,
    pub size: u64,
    pub alloc: u64,
    /// 0 if the file cannot have other names.
    pub file_id: u64,
    pub mtime: u32,
    pub flags: Flags,
}

/// Facts about the starting directory itself.
pub(super) struct Start {
    pub alloc: u64,
    pub mtime: u32,
}

struct Job {
    path: PathBuf,
    key: u32,
}

#[derive(Default)]
struct Output {
    batch: Batch,
    errors: Vec<(PathBuf, io::Error)>,
    unreadable: Vec<u32>,
}

/// Errors kept per thread. Enough to show the user, and bounded on a disk
/// where everything fails.
const MAX_ERRORS: usize = 100;

pub(super) fn scan(
    path: &Path,
    options: &ScanOptions,
    progress: &Progress,
) -> Result<Scan, ScanError> {
    let (info, lister) = start(path, options).map_err(|e| ScanError::Root(path.to_owned(), e))?;

    let next_key = AtomicU32::new(1);
    let pool = Pool::new(Job { path: path.to_owned(), key: 0 });
    let worker = || {
        let mut out = Output::default();
        let mut lister = lister.clone();
        pool.run(|job, jobs| {
            if !progress.is_cancelled() {
                visit(job, jobs, &mut lister, &mut out, &next_key, progress);
            }
        });
        out
    };
    let outputs: Vec<Output> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..options.threads()).map(|_| s.spawn(worker)).collect();
        handles.into_iter().map(|h| h.join().expect("scanner thread panicked")).collect()
    });
    if progress.is_cancelled() {
        return Err(ScanError::Cancelled);
    }

    let mut batches = Vec::with_capacity(outputs.len());
    let mut errors = Vec::new();
    let mut unreadable = HashSet::new();
    for out in outputs {
        batches.push(out.batch);
        errors.extend(out.errors);
        unreadable.extend(out.unreadable);
    }
    // If the starting directory itself cannot be listed, that is a failure,
    // not an empty result.
    if unreadable.contains(&0)
        && batches.iter().all(|b| b.entries.is_empty())
        && let Some((path, e)) = errors.pop()
    {
        return Err(ScanError::Root(path, e));
    }
    if !unreadable.is_empty() {
        for e in batches.iter_mut().flat_map(|b| &mut b.entries) {
            if e.key != NO_KEY && unreadable.contains(&e.key) {
                e.flags |= Flags::UNREADABLE;
            }
        }
    }

    errors.sort_by(|a, b| a.0.cmp(&b.0));
    let root = Root {
        path: path.to_owned(),
        key: 0,
        alloc: info.alloc,
        mtime: info.mtime,
        flags: Flags::default(),
    };
    Ok(Scan {
        tree: Tree::build(root, &batches)?,
        backend: Backend::Walk,
        elapsed: Duration::ZERO,
        errors,
        error_count: unreadable.len() as u64,
        hint: None,
    })
}

fn visit(
    job: Job,
    jobs: &mut Vec<Job>,
    lister: &mut Lister,
    out: &mut Output,
    next_key: &AtomicU32,
    progress: &Progress,
) {
    let (mut entries, mut bytes) = (0, 0);
    let batch = &mut out.batch;
    let result = lister.list(&job.path, &mut |e: Listed<'_>| {
        let mut key = NO_KEY;
        if e.is_dir {
            key = next_key.fetch_add(1, Ordering::Relaxed);
            if e.descend {
                jobs.push(Job { path: job.path.join(bytes_to_path(e.name)), key });
            }
        }
        entries += 1;
        bytes += e.alloc;
        batch.push(
            e.name,
            RawEntry {
                size: e.size,
                alloc: e.alloc,
                file_id: e.file_id,
                parent: job.key,
                key,
                mtime: e.mtime,
                name_start: 0,
                name_len: 0,
                flags: e.flags,
            },
        );
    });
    progress.add(entries, bytes);
    if let Err(e) = result {
        out.unreadable.push(job.key);
        if out.errors.len() < MAX_ERRORS {
            out.errors.push((job.path, e));
        }
    }
}
