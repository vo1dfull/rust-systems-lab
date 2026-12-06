//! Directory listing on Windows.
//!
//! `std::fs::read_dir` cannot report how much space a file uses on disk, and
//! asking per file means opening every one of them. The kernel can return
//! names, sizes, allocated sizes, timestamps and file ids for a whole batch of
//! entries in one call, so that is what this does.

use super::ScanOptions;
use super::attributes;
use super::walk::{Listed, Start};
use crate::tree::{Flags, bytes_to_path};
use sizehound_ntfs::filetime_to_unix;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{
    ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, ERROR_NOT_SUPPORTED, GetLastError, NO_ERROR,
    SetLastError,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FileIdExtdDirectoryInfo, GetCompressedFileSizeW,
    GetFileInformationByHandleEx, GetVolumeInformationByHandleW, INVALID_FILE_SIZE, SYNCHRONIZE,
};

/// Big enough for several hundred entries, small enough to stay in L2 cache.
const BUFFER_BYTES: usize = 64 << 10;

#[derive(Clone)]
pub(super) struct Lister {
    /// `u64` rather than `u8` because the kernel wants 8-byte alignment.
    buffer: Vec<u64>,
    utf8: Vec<u8>,
    /// Whether the low half of a file id identifies a file. True on NTFS. ReFS
    /// uses all 128 bits, and FAT has no hard links at all.
    ids: bool,
}

pub(super) fn start(path: &Path, _: &ScanOptions) -> io::Result<(Start, Lister)> {
    let mtime = filetime_to_unix(std::fs::metadata(path)?.last_write_time());
    let ids = is_ntfs(&open(path)?);
    let lister = Lister { buffer: vec![0; BUFFER_BYTES / 8], utf8: Vec::new(), ids };
    Ok((Start { alloc: 0, mtime }, lister))
}

fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY | SYNCHRONIZE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        // Required to open a directory at all.
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

fn is_ntfs(dir: &File) -> bool {
    let mut name = [0u16; 16];
    // SAFETY: the handle is open for the duration of the call, the name buffer
    // is valid for the length passed with it, and the other outputs are
    // documented as optional.
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            dir.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            name.as_mut_ptr(),
            name.len() as u32,
        )
    };
    let ntfs = "NTFS\0".encode_utf16();
    ok != 0 && name.iter().copied().take(5).eq(ntfs)
}

impl Lister {
    pub(super) fn list(&mut self, path: &Path, sink: &mut dyn FnMut(Listed<'_>)) -> io::Result<()> {
        let dir = open(path)?;
        let mut first = true;
        loop {
            // SAFETY: the handle is open for the duration of the call, and the
            // buffer is writable, 8-byte aligned and as long as we say it is.
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    dir.as_raw_handle(),
                    FileIdExtdDirectoryInfo,
                    self.buffer.as_mut_ptr().cast(),
                    BUFFER_BYTES as u32,
                )
            };
            if ok == 0 {
                let e = io::Error::last_os_error();
                return match e.raw_os_error().map(|c| c as u32) {
                    Some(ERROR_NO_MORE_FILES) => Ok(()),
                    // Some network filesystems do not implement this query.
                    Some(ERROR_INVALID_PARAMETER | ERROR_NOT_SUPPORTED) if first => {
                        list_with_std(path, sink)
                    }
                    _ => Err(e),
                };
            }
            first = false;
            self.parse(path, sink);
        }
    }

    /// Walks the entries the kernel left in the buffer.
    ///
    /// Layout of `FILE_ID_EXTD_DIR_INFO`, all little endian:
    ///
    /// | offset | field                                          |
    /// |--------|------------------------------------------------|
    /// | 0x00   | distance to the next entry, 0 for the last one |
    /// | 0x18   | last write time                                |
    /// | 0x28   | size                                           |
    /// | 0x30   | allocated size                                 |
    /// | 0x38   | attributes                                     |
    /// | 0x3C   | name length in bytes                           |
    /// | 0x44   | reparse tag, for reparse points                |
    /// | 0x48   | file id, 128 bits of which NTFS uses 64        |
    /// | 0x58   | name, UTF-16                                   |
    ///
    /// Older query classes also return the 8.3 alias of every file, which NTFS
    /// has to look up separately. Not asking for it is measurably faster.
    fn parse(&mut self, dir: &Path, sink: &mut dyn FnMut(Listed<'_>)) {
        let words = &self.buffer;
        // Entries are 8-byte aligned, so every field sits in a known word.
        let word = |entry: usize, at: usize| words.get((entry + at) / 8).copied().unwrap_or(0);
        let low = |w: u64| w as u32;
        let high = |w: u64| (w >> 32) as u32;

        let mut at = 0;
        loop {
            let attributes_and_len = word(at, 0x38);
            let attrs = low(attributes_and_len);
            let units = high(attributes_and_len) as usize / 2;
            let tag = high(word(at, 0x40));

            self.utf8.clear();
            let name = (0..units).map(|i| {
                let byte = 0x58 + i * 2;
                (word(at, byte) >> ((byte % 8) * 8)) as u16
            });
            push_utf8(name, &mut self.utf8);

            if self.utf8 != b"." && self.utf8 != b".." {
                let flags = attributes::flags(attrs, tag);
                // A junction is a leaf: it has no contents of its own.
                let is_dir = attrs & FILE_ATTRIBUTE_DIRECTORY != 0 && !flags.contains(Flags::LINK);
                let size = if is_dir { 0 } else { word(at, 0x28) };
                let mut alloc = if is_dir { 0 } else { word(at, 0x30) };
                if alloc == 0 && size > 0 && flags == Flags::default() {
                    alloc = hidden_alloc(&dir.join(bytes_to_path(&self.utf8))).unwrap_or(0);
                }
                sink(Listed {
                    name: &self.utf8,
                    is_dir,
                    descend: is_dir,
                    size,
                    alloc,
                    // The listing does not say how many names a file has, so
                    // any file might have more than one.
                    file_id: if self.ids && !is_dir { word(at, 0x48) } else { 0 },
                    mtime: filetime_to_unix(word(at, 0x18)),
                    flags,
                });
            }
            match low(word(at, 0)) as usize {
                0 => break,
                next => at += next,
            }
        }
    }
}

/// Space used by a file that appears to have contents but use no space.
///
/// Windows compresses many of its own programs into an alternate stream (see
/// `compact /exe`). The main stream is then one big hole, and that is all a
/// directory listing reports. Asking about the file itself gives the truth, but
/// costs an open per file, so it is only done for files that look like this.
fn hidden_alloc(path: &Path) -> Option<u64> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut high = 0;
    // SAFETY: the path is NUL-terminated and, like `high`, outlives the call.
    // The other two functions only touch a per-thread error code. It has to be
    // cleared first, because `INVALID_FILE_SIZE` is also a possible low half.
    let (low, error) = unsafe {
        SetLastError(NO_ERROR);
        let low = GetCompressedFileSizeW(wide.as_ptr(), &mut high);
        (low, GetLastError())
    };
    (low != INVALID_FILE_SIZE || error == NO_ERROR).then(|| u64::from(high) << 32 | u64::from(low))
}

fn push_utf8(units: impl Iterator<Item = u16>, out: &mut Vec<u8>) {
    for c in char::decode_utf16(units) {
        match c.unwrap_or(char::REPLACEMENT_CHARACTER) {
            c @ '\0'..='\x7F' => out.push(c as u8),
            c => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
}

/// Slower and without allocated sizes, but works wherever Explorer does.
fn list_with_std(path: &Path, sink: &mut dyn FnMut(Listed<'_>)) -> io::Result<()> {
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        let mut flags = attributes::flags(meta.file_attributes(), 0);
        if meta.file_type().is_symlink() {
            flags |= Flags::LINK;
        }
        let is_dir = meta.is_dir() && !flags.contains(Flags::LINK);
        let size = if is_dir { 0 } else { meta.file_size() };
        sink(Listed {
            name: entry.file_name().to_string_lossy().as_bytes(),
            is_dir,
            descend: is_dir,
            size,
            alloc: if flags.contains(Flags::CLOUD) { 0 } else { size },
            file_id: 0,
            mtime: filetime_to_unix(meta.last_write_time()),
            flags,
        });
    }
    Ok(())
}
