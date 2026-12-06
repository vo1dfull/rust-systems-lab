//! A dependency-free parser for the NTFS Master File Table (`$MFT`).
//!
//! NTFS keeps one fixed-size record per file in a single table. Reading that
//! table front to back yields every name, size and timestamp on the volume
//! without opening a single directory, which is why tools built on it are so
//! much faster than a recursive directory walk.
//!
//! The crate does exactly that and nothing more: it is read-only, it never
//! interprets file contents, and it contains no `unsafe`. Everything it reads
//! is treated as hostile, because disk images come from strangers and real
//! disks get corrupted. Malformed input produces an [`Error`] or a skipped
//! record, never a panic or an unbounded loop.
//!
//! ```no_run
//! use sizehound_ntfs::{Volume, RecordError};
//! use std::fs::File;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let image = File::open("disk.img")?;
//! let volume = Volume::open(&image)?;
//!
//! let mut buf = Vec::new();
//! for chunk in volume.chunks(1 << 20) {
//!     volume.read_chunk(&image, &chunk, &mut buf)?;
//!     for (number, record) in volume.records(&chunk, &mut buf) {
//!         let record = match record {
//!             Ok(r) if r.in_use() => r,
//!             Ok(_) | Err(RecordError::Unused) => continue,
//!             Err(e) => { eprintln!("record {number}: {e}"); continue }
//!         };
//!         for name in record.attributes().filter_map(|a| a.file_name()) {
//!             println!("{number}: {}", name.to_string_lossy());
//!         }
//!     }
//! }
//! # Ok(()) }
//! ```

#![forbid(unsafe_code)]

mod boot;
mod bytes;
mod error;
mod io;
mod record;
mod runs;
mod time;
mod volume;

#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use boot::BootSector;
pub use error::{Error, RecordError};
pub use io::ReadAt;
pub use record::{
    Attribute, AttributeKind, Attributes, FileName, FileReference, Namespace, NonResident, Record,
    StandardInfo, apply_fixup,
};
pub use runs::{Run, RunError, Runs};
pub use time::{FILETIME_UNIX_EPOCH, filetime_to_unix};
pub use volume::{Chunk, Records, Volume};

/// Record number of the volume's root directory. Fixed by the format.
pub const ROOT_RECORD: u64 = 5;

/// Records below this number are reserved for NTFS's own metadata files.
pub const FIRST_USER_RECORD: u64 = 24;
