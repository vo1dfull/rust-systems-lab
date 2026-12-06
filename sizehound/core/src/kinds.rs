//! Sorting files into broad kinds by extension.

use crate::tree::{Flags, NodeId, Tree};
use std::collections::HashMap;
use std::fmt;

/// A broad category of file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[allow(missing_docs)] // the names say it
pub enum Kind {
    Video,
    Image,
    Audio,
    Document,
    Archive,
    Code,
    Program,
    Data,
    Other,
}

// To add an extension, put it in the right list, lower case and without the
// dot. A test checks that nothing is listed twice.
const TABLE: &[(Kind, &[&str])] = &[
    (
        Kind::Video,
        &["mp4", "mkv", "avi", "mov", "wmv", "webm", "flv", "m4v", "mpg", "mpeg", "m2ts", "vob"],
    ),
    (
        Kind::Image,
        &[
            "jpg", "jpeg", "png", "gif", "bmp", "webp", "tif", "tiff", "heic", "avif", "svg",
            "psd", "raw", "cr2", "nef", "arw", "dng", "ico", "dds", "tga", "exr", "hdr", "kra",
        ],
    ),
    (
        Kind::Audio,
        &["mp3", "wav", "flac", "ogg", "m4a", "aac", "opus", "wma", "aiff", "mid", "flp", "wem"],
    ),
    (
        Kind::Document,
        &[
            "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "txt", "md",
            "rtf", "epub", "mobi", "csv", "tex",
        ],
    ),
    (
        Kind::Archive,
        &[
            "zip", "7z", "rar", "tar", "gz", "tgz", "xz", "bz2", "zst", "lz4", "cab", "jar", "whl",
            "deb", "rpm", "apk", "msi", "msix", "nupkg", "crate", "br", "iso", "img", "vhd",
            "vhdx", "vmdk", "vdi", "qcow2", "wim", "esd", "dmg",
        ],
    ),
    (
        Kind::Code,
        &[
            "rs", "c", "h", "cpp", "hpp", "cc", "cs", "java", "kt", "go", "py", "js", "mjs", "ts",
            "tsx", "jsx", "html", "css", "scss", "json", "toml", "yaml", "yml", "xml", "sh", "ps1",
            "bat", "lua", "rb", "php", "swift", "sql", "asm", "wat", "ipynb", "map",
        ],
    ),
    (
        Kind::Program,
        &[
            "exe", "dll", "sys", "so", "dylib", "lib", "a", "o", "obj", "pdb", "rlib", "rmeta",
            "wasm", "class", "pyc", "pyd", "ocx", "drv", "efi", "node", "mui",
        ],
    ),
    (
        Kind::Data,
        &[
            "db",
            "sqlite",
            "sqlite3",
            "mdb",
            "ldb",
            "sst",
            "dat",
            "bin",
            "pak",
            "ucas",
            "utoc",
            "vpk",
            "bundle",
            "assets",
            "ress",
            "unity3d",
            "wad",
            "bsa",
            "ba2",
            "rpf",
            "archive",
            "forge",
            "gguf",
            "safetensors",
            "onnx",
            "pt",
            "pth",
            "npy",
            "npz",
            "parquet",
            "etl",
            "evtx",
            "log",
            "cache",
            "idx",
            "pack",
            "dmp",
            "swap",
        ],
    ),
];

impl Kind {
    /// Every kind, in display order.
    pub const ALL: [Kind; 9] = [
        Kind::Video,
        Kind::Image,
        Kind::Audio,
        Kind::Document,
        Kind::Archive,
        Kind::Code,
        Kind::Program,
        Kind::Data,
        Kind::Other,
    ];

    /// Lower-case name, as used in `kind:` queries.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Video => "video",
            Kind::Image => "image",
            Kind::Audio => "audio",
            Kind::Document => "document",
            Kind::Archive => "archive",
            Kind::Code => "code",
            Kind::Program => "program",
            Kind::Data => "data",
            Kind::Other => "other",
        }
    }

    /// Parses a name, accepting a trailing `s`.
    pub fn from_name(name: &str) -> Option<Kind> {
        let name = name.to_ascii_lowercase();
        let singular = name.strip_suffix('s').unwrap_or(&name);
        Kind::ALL.into_iter().find(|k| k.name() == name || k.name() == singular)
    }

    /// Classifies a file by its name.
    pub fn of(name: &[u8]) -> Kind {
        let mut buf = [0u8; MAX_EXTENSION];
        let Some(ext) = extension(name).and_then(|e| lower(e, &mut buf)) else {
            return Kind::Other;
        };
        let has = |list: &[&str]| list.iter().any(|e| e.as_bytes() == ext);
        TABLE.iter().find(|(_, list)| has(list)).map_or(Kind::Other, |&(kind, _)| kind)
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.name())
    }
}

/// Longest extension that is treated as one. `file.this-is-not-an-extension`
/// has none.
const MAX_EXTENSION: usize = 16;

fn lower<'b>(ext: &[u8], buf: &'b mut [u8; MAX_EXTENSION]) -> Option<&'b [u8]> {
    let out = buf.get_mut(..ext.len())?;
    out.copy_from_slice(ext);
    out.make_ascii_lowercase();
    Some(out)
}

/// The part after the last dot. Dotfiles such as `.gitignore` have none.
pub fn extension(name: &[u8]) -> Option<&[u8]> {
    let dot = name.iter().rposition(|&b| b == b'.')?;
    let ext = &name[dot + 1..];
    (dot > 0 && !ext.is_empty() && ext.len() <= MAX_EXTENSION).then_some(ext)
}

/// Totals for one extension.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionTotal {
    /// Lower case, without the dot. Empty for files that have none.
    pub extension: String,
    /// The kind it belongs to.
    pub kind: Kind,
    /// Number of files.
    pub files: u64,
    /// Bytes on disk.
    pub alloc: u64,
}

/// Adds up space by extension, largest first.
pub fn by_extension(tree: &Tree) -> Vec<ExtensionTotal> {
    let mut totals: HashMap<Vec<u8>, (u64, u64)> = HashMap::new();
    let mut buf = [0u8; MAX_EXTENSION];
    for id in 0..tree.len() as NodeId {
        if tree.is_dir(id) || tree.flags(id).contains(Flags::HARD_LINK) {
            continue;
        }
        let ext = extension(tree.name(id)).and_then(|e| lower(e, &mut buf)).unwrap_or(b"");
        // Look up before inserting: almost every file hits an existing key,
        // and this way only new extensions allocate.
        let slot = match totals.get_mut(ext) {
            Some(slot) => slot,
            None => totals.entry(ext.to_vec()).or_default(),
        };
        slot.0 += 1;
        slot.1 += tree.alloc(id);
    }
    let mut out: Vec<_> = totals
        .into_iter()
        .map(|(ext, (files, alloc))| ExtensionTotal {
            kind: Kind::of(&[b"x.", ext.as_slice()].concat()),
            extension: String::from_utf8_lossy(&ext).into_owned(),
            files,
            alloc,
        })
        .collect();
    out.sort_unstable_by(|a, b| b.alloc.cmp(&a.alloc).then_with(|| a.extension.cmp(&b.extension)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions() {
        assert_eq!(extension(b"movie.MKV"), Some(&b"MKV"[..]));
        assert_eq!(extension(b"a.tar.gz"), Some(&b"gz"[..]));
        for none in
            [&b".gitignore"[..], b"README", b"trailing.", b"", b"x.waytoolongtobeanextension"]
        {
            assert_eq!(extension(none), None);
        }
    }

    #[test]
    fn classification() {
        assert_eq!(Kind::of(b"movie.MKV"), Kind::Video);
        assert_eq!(Kind::of(b"lib.rs"), Kind::Code);
        assert_eq!(Kind::of(b"pagefile"), Kind::Other);
        assert_eq!(Kind::from_name("Videos"), Some(Kind::Video));
        assert_eq!(Kind::from_name("nope"), None);
    }

    #[test]
    fn the_table_is_well_formed() {
        let mut seen = std::collections::HashSet::new();
        for ext in TABLE.iter().flat_map(|(_, list)| *list) {
            assert!(seen.insert(ext), "{ext} is listed twice");
            assert!(ext.len() <= MAX_EXTENSION && **ext == ext.to_lowercase(), "{ext}");
        }
    }
}
