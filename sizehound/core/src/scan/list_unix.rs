//! Directory listing on Linux, macOS and the BSDs.

use super::ScanOptions;
use super::walk::{Listed, Start};
use crate::tree::Flags;
use std::fs::{self, Metadata};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

#[derive(Clone)]
pub(super) struct Lister {
    /// Stay on this device. `None` goes everywhere.
    device: Option<u64>,
}

pub(super) fn start(path: &Path, options: &ScanOptions) -> io::Result<(Start, Lister)> {
    let meta = fs::symlink_metadata(path)?;
    let device = (!options.cross_filesystems).then(|| meta.dev());
    Ok((Start { alloc: meta.blocks() * 512, mtime: mtime(&meta) }, Lister { device }))
}

impl Lister {
    pub(super) fn list(&mut self, path: &Path, sink: &mut dyn FnMut(Listed<'_>)) -> io::Result<()> {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            // Does not follow symlinks.
            let meta = match entry.metadata() {
                Ok(meta) => meta,
                // Deleted since we listed it. Nothing to count.
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            let is_dir = meta.is_dir();
            let is_link = meta.file_type().is_symlink();
            // A mount point's metadata describes what is mounted there, which
            // is exactly what "stay on this filesystem" should leave out.
            let elsewhere = self.device.is_some_and(|d| d != meta.dev());
            sink(Listed {
                name: entry.file_name().as_bytes(),
                is_dir,
                descend: is_dir && !elsewhere,
                // Devices and pipes can report any size they like.
                size: if meta.is_file() || is_link { meta.size() } else { 0 },
                alloc: if elsewhere { 0 } else { meta.blocks() * 512 },
                file_id: if !is_dir && meta.nlink() > 1 { file_id(&meta) } else { 0 },
                mtime: mtime(&meta),
                flags: if is_link { Flags::LINK } else { Flags::default() },
            });
        }
        Ok(())
    }
}

/// Inode numbers are only unique per device, so mix the device in.
fn file_id(meta: &Metadata) -> u64 {
    meta.ino().wrapping_add(meta.dev().wrapping_mul(0x9E37_79B9_7F4A_7C15)).max(1)
}

fn mtime(meta: &Metadata) -> u32 {
    meta.mtime().clamp(0, i64::from(u32::MAX)) as u32
}
