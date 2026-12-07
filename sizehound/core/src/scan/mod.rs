//! Turning a path into a [`Tree`].

mod attributes;
#[cfg_attr(windows, path = "list_windows.rs")]
#[cfg_attr(not(windows), path = "list_unix.rs")]
mod list;
mod mft;
mod pool;
mod walk;

#[cfg(windows)]
pub(crate) use attributes::is_remote;
pub(crate) use mft::{open_volume, volume_source};

use crate::tree::{BuildError, Tree};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// How to gather the file list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Backend {
    /// The MFT for whole NTFS volumes when allowed, otherwise a walk.
    #[default]
    Auto,
    /// Read the NTFS master file table from the raw volume. Windows only, and
    /// needs administrator rights.
    Mft,
    /// List directories in parallel. Works everywhere.
    Walk,
}

impl fmt::Display for Backend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Backend::Auto => "auto",
            Backend::Mft => "mft",
            Backend::Walk => "walk",
        })
    }
}

/// Settings for [`scan`].
#[derive(Debug, Clone, Default)]
pub struct ScanOptions {
    /// Which backend to use.
    pub backend: Backend,
    /// Worker threads. Defaults to the number of logical CPUs.
    pub threads: Option<usize>,
    /// Descend into other mounted filesystems. Unix only: on Windows, mount
    /// points are links and are never followed.
    pub cross_filesystems: bool,
}

impl ScanOptions {
    fn threads(&self) -> usize {
        self.threads.unwrap_or_else(crate::parallel::cpu_threads).max(1)
    }
}

/// Live counters for a scan running on another thread.
#[derive(Debug, Default)]
pub struct Progress {
    entries: AtomicU64,
    bytes: AtomicU64,
    cancelled: AtomicBool,
}

impl Progress {
    /// Files and directories seen so far.
    pub fn entries(&self) -> u64 {
        self.entries.load(Ordering::Relaxed)
    }

    /// Bytes on disk seen so far.
    pub fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }

    /// Asks the scan to stop. It returns [`ScanError::Cancelled`] shortly.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    /// Whether [`Progress::cancel`] has been called.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    fn add(&self, entries: u64, bytes: u64) {
        self.entries.fetch_add(entries, Ordering::Relaxed);
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
    }
}

/// A finished scan.
#[derive(Debug)]
pub struct Scan {
    /// The result.
    pub tree: Tree,
    /// The backend that was actually used. Never [`Backend::Auto`].
    pub backend: Backend,
    /// Wall-clock time, including building the tree.
    pub elapsed: Duration,
    /// Directories that could not be listed. Capped; see `error_count`.
    pub errors: Vec<(PathBuf, io::Error)>,
    /// How many directories or records could not be read in total.
    pub error_count: u64,
    /// Why the faster backend was not used, when that is worth knowing.
    pub hint: Option<&'static str>,
}

/// Why a scan produced nothing.
#[derive(Debug)]
#[non_exhaustive]
pub enum ScanError {
    /// The starting path could not be opened.
    Root(PathBuf, io::Error),
    /// Raw access to the volume was refused.
    NeedsAdmin,
    /// The path is not on a local drive with a letter, so it has no MFT we
    /// can open.
    NoVolume(PathBuf),
    /// The volume could not be parsed.
    Ntfs(sizehound_ntfs::Error),
    /// The directory does not exist inside the volume.
    NotFound(PathBuf),
    /// More files than the index can hold.
    TooBig(BuildError),
    /// Stopped by [`Progress::cancel`].
    Cancelled,
}

impl fmt::Display for ScanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let show = |p: &Path| crate::format::path(p);
        match self {
            ScanError::Root(path, e) => write!(f, "cannot open {}: {e}", show(path)),
            ScanError::NeedsAdmin => f.write_str(
                "reading the MFT needs administrator rights (try again from an elevated terminal)",
            ),
            ScanError::NoVolume(path) => write!(f, "{} is not on a local NTFS drive", show(path)),
            ScanError::Ntfs(e) => write!(f, "{e}"),
            ScanError::NotFound(path) => write!(f, "{} is not in the file table", show(path)),
            ScanError::TooBig(e) => write!(f, "{e}"),
            ScanError::Cancelled => f.write_str("cancelled"),
        }
    }
}

impl std::error::Error for ScanError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ScanError::Root(_, e) => Some(e),
            ScanError::Ntfs(e) => Some(e),
            ScanError::TooBig(e) => Some(e),
            _ => None,
        }
    }
}

impl From<sizehound_ntfs::Error> for ScanError {
    fn from(e: sizehound_ntfs::Error) -> Self {
        ScanError::Ntfs(e)
    }
}

impl From<BuildError> for ScanError {
    fn from(e: BuildError) -> Self {
        ScanError::TooBig(e)
    }
}

/// Scans a directory, or a whole drive if given its root.
pub fn scan(path: &Path, options: &ScanOptions, progress: &Progress) -> Result<Scan, ScanError> {
    let started = Instant::now();
    // Canonical Windows paths carry the `\\?\` prefix, which lifts the
    // 260-character limit for everything we open below.
    let path = path.canonicalize().map_err(|e| ScanError::Root(path.to_owned(), e))?;

    let mut hint = None;
    let use_mft = match options.backend {
        Backend::Mft => true,
        Backend::Walk => false,
        // Reading a whole table to size one folder is usually a bad trade.
        Backend::Auto => cfg!(windows) && path.parent().is_none(),
    };
    if use_mft {
        match mft::scan_live(&path, options, progress) {
            Ok(scan) => return Ok(Scan { elapsed: started.elapsed(), ..scan }),
            Err(e) if options.backend == Backend::Mft => return Err(e),
            Err(ScanError::Cancelled) => return Err(ScanError::Cancelled),
            Err(ScanError::NeedsAdmin) => {
                hint = Some("run as administrator to read the NTFS file table directly");
            }
            // FAT, ReFS, network drives and so on: walking is the normal way.
            Err(_) => {}
        }
    }
    let scan = walk::scan(&path, options, progress)?;
    Ok(Scan { elapsed: started.elapsed(), hint, ..scan })
}

/// Scans an NTFS image file or raw device, without mounting it.
///
/// Works on every platform. The image must start at the NTFS boot sector: a
/// partition image, not a whole-disk one.
pub fn scan_image(
    image: &Path,
    options: &ScanOptions,
    progress: &Progress,
) -> Result<Scan, ScanError> {
    let started = Instant::now();
    let scan = mft::scan_image(image, options, progress)?;
    Ok(Scan { elapsed: started.elapsed(), ..scan })
}
