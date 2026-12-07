//! Windows file attributes and reparse tags.
//!
//! Compiled on every platform, because NTFS images carry them too.

use crate::tree::Flags;

const REPARSE_POINT: u32 = 0x0000_0400;
const OFFLINE: u32 = 0x0000_1000;
const RECALL_ON_OPEN: u32 = 0x0004_0000;
const RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

/// Set in tags that stand in for another path: symlinks, junctions, mount
/// points. Following them would count files twice or loop forever. Other
/// reparse points (OneDrive folders, compressed system files) are ordinary
/// files and directories with extra machinery behind them.
const NAME_SURROGATE: u32 = 0x2000_0000;

/// Whether reading the file's contents would fetch them from somewhere else.
pub(crate) fn is_remote(attributes: u32) -> bool {
    attributes & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0
}

/// Whether the tag belongs to a cloud sync provider such as OneDrive.
pub(super) fn is_cloud_tag(tag: u32) -> bool {
    tag & 0xFFFF_0FFF == 0x9000_001A
}

/// Derives our flags. `tag` is only meaningful for reparse points.
pub(super) fn flags(attributes: u32, tag: u32) -> Flags {
    let mut flags = Flags::default();
    if attributes & REPARSE_POINT != 0 && tag & NAME_SURROGATE != 0 {
        flags |= Flags::LINK;
    }
    if is_remote(attributes) {
        flags |= Flags::CLOUD;
    }
    flags
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_stand_ins_are_links() {
        const SYMLINK: u32 = 0xA000_000C;
        const JUNCTION: u32 = 0xA000_0003;
        const ONEDRIVE: u32 = 0x9000_601A;
        const WOF: u32 = 0x8000_0017;
        assert!(flags(REPARSE_POINT, SYMLINK).contains(Flags::LINK));
        assert!(flags(REPARSE_POINT, JUNCTION).contains(Flags::LINK));
        assert!(!flags(REPARSE_POINT, ONEDRIVE).contains(Flags::LINK));
        assert!(!flags(REPARSE_POINT, WOF).contains(Flags::LINK));
        // Without the attribute, the field means something else entirely.
        assert!(!flags(0, SYMLINK).contains(Flags::LINK));
        assert!(is_cloud_tag(ONEDRIVE) && is_cloud_tag(0x9000_001A) && !is_cloud_tag(WOF));
    }

    #[test]
    fn placeholders_are_remote() {
        assert!(flags(RECALL_ON_DATA_ACCESS, 0).contains(Flags::CLOUD));
        assert!(!flags(0x20, 0).contains(Flags::CLOUD));
    }
}
