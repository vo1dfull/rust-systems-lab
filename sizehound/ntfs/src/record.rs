use crate::bytes::{u8_at, u16_at, u32_at, u64_at};
use crate::error::RecordError;
use crate::runs::Runs;

/// NTFS protects multi-sector structures in 512-byte strides, whatever the
/// disk's real sector size is.
const STRIDE: usize = 512;

/// Verifies and undoes the "update sequence" protection on a raw record.
///
/// Before writing a record, NTFS replaces the last two bytes of every 512-byte
/// stride with a counter and stashes the original bytes in an array in the
/// header. If a power cut leaves the record half written, the counters
/// disagree. A reader has to check them and then put the original bytes back;
/// skipping this step corrupts two bytes in every 512, which is a classic bug
/// in hand-rolled MFT parsers.
pub fn apply_fixup(record: &mut [u8]) -> Result<(), RecordError> {
    let offset = usize::from(u16_at(record, 4).ok_or(RecordError::Malformed)?);
    let count = usize::from(u16_at(record, 6).ok_or(RecordError::Malformed)?);
    let strides = record.len() / STRIDE;
    let array_end = offset + count * 2;
    if count != strides + 1 || offset % 2 != 0 || array_end > STRIDE - 2 {
        return Err(RecordError::Malformed);
    }

    let expected = [record[offset], record[offset + 1]];
    // Check every stride before touching any, so a torn record is left as it
    // was found.
    if (1..=strides).any(|i| record[i * STRIDE - 2..i * STRIDE] != expected) {
        return Err(RecordError::TornWrite);
    }
    for i in 1..=strides {
        let saved = offset + i * 2;
        record.copy_within(saved..saved + 2, i * STRIDE - 2);
    }
    Ok(())
}

/// Points at an MFT record and says which incarnation of it is meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileReference {
    /// Index into the MFT.
    pub record: u64,
    /// Bumped each time the slot is freed. A mismatch means the file this
    /// reference was made for is gone and the slot now holds something else.
    pub sequence: u16,
}

impl FileReference {
    /// Splits the packed on-disk form: 48 bits of record, 16 of sequence.
    pub fn from_raw(raw: u64) -> Self {
        FileReference { record: raw & 0xFFFF_FFFF_FFFF, sequence: (raw >> 48) as u16 }
    }

    /// Packs the reference back into its on-disk form.
    pub fn to_raw(self) -> u64 {
        (self.record & 0xFFFF_FFFF_FFFF) | u64::from(self.sequence) << 48
    }
}

/// One MFT record: a header followed by a list of attributes.
#[derive(Debug, Clone, Copy)]
pub struct Record<'a> {
    data: &'a [u8],
    first_attribute: usize,
}

impl<'a> Record<'a> {
    /// Checks the signature, applies the fixup in place and validates the
    /// header.
    pub fn parse(data: &'a mut [u8]) -> Result<Self, RecordError> {
        match data.get(..4) {
            Some(b"FILE") => {}
            Some([0, 0, 0, 0]) => return Err(RecordError::Unused),
            _ => return Err(RecordError::BadSignature),
        }
        apply_fixup(data)?;

        let data = &*data;
        let first_attribute = u16_at(data, 0x14).map(usize::from).ok_or(RecordError::Malformed)?;
        let used = u32_at(data, 0x18).ok_or(RecordError::Malformed)? as usize;
        let data = data.get(..used).ok_or(RecordError::Malformed)?;
        if first_attribute < 0x2A || first_attribute > used {
            return Err(RecordError::Malformed);
        }
        Ok(Record { data, first_attribute })
    }

    fn header_u16(&self, at: usize) -> u16 {
        u16_at(self.data, at).unwrap_or(0)
    }

    /// False once the file has been deleted. The contents of the record stay
    /// readable until NTFS reuses the slot.
    pub fn in_use(&self) -> bool {
        self.header_u16(0x16) & 1 != 0
    }

    /// Whether the record describes a directory.
    pub fn is_directory(&self) -> bool {
        self.header_u16(0x16) & 2 != 0
    }

    /// How many times this slot has been freed, plus one.
    pub fn sequence(&self) -> u16 {
        self.header_u16(0x10)
    }

    /// For an extension record, the file it belongs to.
    ///
    /// A file whose attributes do not fit in one record spills into extra
    /// ones. Those carry a pointer back to the base record, so a front-to-back
    /// pass can reassemble such files without chasing `$ATTRIBUTE_LIST`.
    pub fn base(&self) -> Option<FileReference> {
        match u64_at(self.data, 0x20) {
            None | Some(0) => None,
            Some(raw) => Some(FileReference::from_raw(raw)),
        }
    }

    /// Iterates over the attributes, stopping at the first malformed one.
    pub fn attributes(&self) -> Attributes<'a> {
        Attributes { rest: self.data.get(self.first_attribute..).unwrap_or(&[]) }
    }
}

/// What an attribute holds. Only the kinds this crate needs are named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AttributeKind {
    /// Timestamps and DOS flags. Every file has exactly one.
    StandardInformation,
    /// Lists attributes that live in extension records.
    AttributeList,
    /// A name and a parent directory. Hard links add more of these.
    FileName,
    /// File contents. Unnamed is the file itself; named ones are alternate
    /// data streams.
    Data,
    /// Directory index nodes that did not fit in the record.
    IndexAllocation,
    /// Symlinks, junctions, cloud placeholders, compressed system files.
    ReparsePoint,
    /// Anything else, by its raw type code.
    Other(u32),
}

impl From<u32> for AttributeKind {
    fn from(code: u32) -> Self {
        match code {
            0x10 => AttributeKind::StandardInformation,
            0x20 => AttributeKind::AttributeList,
            0x30 => AttributeKind::FileName,
            0x80 => AttributeKind::Data,
            0xA0 => AttributeKind::IndexAllocation,
            0xC0 => AttributeKind::ReparsePoint,
            other => AttributeKind::Other(other),
        }
    }
}

/// Iterator returned by [`Record::attributes`].
#[derive(Debug, Clone)]
pub struct Attributes<'a> {
    rest: &'a [u8],
}

impl<'a> Iterator for Attributes<'a> {
    type Item = Attribute<'a>;

    fn next(&mut self) -> Option<Attribute<'a>> {
        const END: u32 = 0xFFFF_FFFF;
        const MIN_HEADER: usize = 0x18;

        let code = u32_at(self.rest, 0)?;
        let len = u32_at(self.rest, 4)? as usize;
        // The minimum length also guarantees progress: a zero length would
        // otherwise loop forever on the same attribute.
        if code == END || len < MIN_HEADER {
            self.rest = &[];
            return None;
        }
        let (data, rest) = self.rest.split_at_checked(len)?;
        self.rest = rest;
        Some(Attribute { data, kind: code.into() })
    }
}

/// One attribute of a file.
#[derive(Debug, Clone, Copy)]
pub struct Attribute<'a> {
    data: &'a [u8],
    kind: AttributeKind,
}

impl<'a> Attribute<'a> {
    /// What the attribute holds.
    pub fn kind(&self) -> AttributeKind {
        self.kind
    }

    /// Whether the attribute has a name. For [`AttributeKind::Data`] that
    /// makes it an alternate data stream rather than the file's contents.
    pub fn is_named(&self) -> bool {
        u8_at(self.data, 9).unwrap_or(0) != 0
    }

    /// The value, if it is stored inside the record itself.
    pub fn resident(&self) -> Option<&'a [u8]> {
        if u8_at(self.data, 8)? != 0 {
            return None;
        }
        let len = u32_at(self.data, 0x10)? as usize;
        let start = usize::from(u16_at(self.data, 0x14)?);
        self.data.get(start..start.checked_add(len)?)
    }

    /// Where the value lives on disk, if it is not in the record.
    pub fn non_resident(&self) -> Option<NonResident<'a>> {
        if u8_at(self.data, 8)? == 0 {
            return None;
        }
        Some(NonResident { data: self.data, first_vcn: u64_at(self.data, 0x10)? })
    }

    /// Decodes a [`AttributeKind::StandardInformation`] attribute.
    pub fn standard_info(&self) -> Option<StandardInfo> {
        if self.kind != AttributeKind::StandardInformation {
            return None;
        }
        let v = self.resident()?;
        Some(StandardInfo { modified: u64_at(v, 8)?, flags: u32_at(v, 0x20)? })
    }

    /// Decodes a [`AttributeKind::FileName`] attribute.
    pub fn file_name(&self) -> Option<FileName<'a>> {
        if self.kind != AttributeKind::FileName {
            return None;
        }
        let v = self.resident()?;
        let units = usize::from(u8_at(v, 0x40)?);
        Some(FileName {
            parent: FileReference::from_raw(u64_at(v, 0)?),
            namespace: match u8_at(v, 0x41)? {
                0 => Namespace::Posix,
                1 => Namespace::Win32,
                2 => Namespace::Dos,
                _ => Namespace::Win32AndDos,
            },
            utf16: v.get(0x42..0x42 + units * 2)?,
        })
    }

    /// The tag of a [`AttributeKind::ReparsePoint`] attribute.
    pub fn reparse_tag(&self) -> Option<u32> {
        if self.kind != AttributeKind::ReparsePoint {
            return None;
        }
        u32_at(self.resident()?, 0)
    }
}

/// Location and sizes of an attribute stored outside its record.
#[derive(Debug, Clone, Copy)]
pub struct NonResident<'a> {
    data: &'a [u8],
    first_vcn: u64,
}

impl<'a> NonResident<'a> {
    /// First cluster described by this piece. Badly fragmented files are split
    /// over several records; only the piece starting at 0 carries the sizes.
    pub fn first_vcn(&self) -> u64 {
        self.first_vcn
    }

    /// Logical length in bytes. `None` on continuation pieces.
    pub fn data_size(&self) -> Option<u64> {
        if self.first_vcn != 0 {
            return None;
        }
        u64_at(self.data, 0x30)
    }

    /// Bytes actually taken up on disk. `None` on continuation pieces.
    ///
    /// Sparse and compressed attributes have a separate field for this; the
    /// plain "allocated" figure would count their holes.
    pub fn allocated_size(&self) -> Option<u64> {
        if self.first_vcn != 0 {
            return None;
        }
        const COMPRESSED_OR_SPARSE: u16 = 0x80FF;
        let flags = u16_at(self.data, 0x0C)?;
        let has_total = flags & COMPRESSED_OR_SPARSE != 0 && u16_at(self.data, 0x20)? >= 0x48;
        u64_at(self.data, if has_total { 0x40 } else { 0x28 })
    }

    /// Decodes the cluster runs.
    pub fn runs(&self) -> Runs<'a> {
        let start = u16_at(self.data, 0x20).map_or(usize::MAX, usize::from);
        Runs::new(self.data.get(start..).unwrap_or(&[]), self.first_vcn)
    }
}

/// The parts of `$STANDARD_INFORMATION` worth having.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StandardInfo {
    /// Last change to the contents, as a FILETIME.
    pub modified: u64,
    /// `FILE_ATTRIBUTE_*` bits.
    pub flags: u32,
}

/// Which naming rules a [`FileName`] follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Namespace {
    /// Case-sensitive, nearly any character allowed.
    Posix,
    /// The ordinary long name.
    Win32,
    /// A generated 8.3 alias such as `PROGRA~1`. Not a separate file.
    Dos,
    /// A long name that already fits 8.3.
    Win32AndDos,
}

/// A file's name together with the directory it appears in.
#[derive(Debug, Clone, Copy)]
pub struct FileName<'a> {
    /// The directory holding this name.
    pub parent: FileReference,
    /// Naming rules in force.
    pub namespace: Namespace,
    utf16: &'a [u8],
}

impl FileName<'_> {
    /// Appends the name to `out` as UTF-8.
    ///
    /// NTFS allows unpaired surrogates, which UTF-8 cannot express; they
    /// become U+FFFD. So does an embedded NUL, which no real file name has but
    /// a hostile image might.
    pub fn push_utf8(&self, out: &mut Vec<u8>) {
        out.reserve(self.utf16.len() / 2);
        let units = self.utf16.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b));
        for c in char::decode_utf16(units) {
            match c {
                Ok(c @ '\u{1}'..='\u{7F}') => out.push(c as u8),
                Ok('\0') | Err(_) => out.extend("\u{FFFD}".as_bytes()),
                Ok(c) => out.extend(c.encode_utf8(&mut [0; 4]).as_bytes()),
            }
        }
    }

    /// The name as an owned string. See [`FileName::push_utf8`] for what
    /// happens to names that are not valid Unicode.
    pub fn to_string_lossy(&self) -> String {
        let mut out = Vec::new();
        self.push_utf8(&mut out);
        String::from_utf8(out).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1 KiB record with a valid update sequence array and no attributes.
    fn raw() -> Vec<u8> {
        let mut r = vec![0u8; 1024];
        r[..4].copy_from_slice(b"FILE");
        r[4..6].copy_from_slice(&0x30u16.to_le_bytes());
        r[6..8].copy_from_slice(&3u16.to_le_bytes());
        r[0x14..0x16].copy_from_slice(&0x38u16.to_le_bytes());
        r[0x16..0x18].copy_from_slice(&3u16.to_le_bytes());
        r[0x18..0x1C].copy_from_slice(&0x40u32.to_le_bytes());
        r[0x30..0x36].copy_from_slice(&[0x07, 0x00, 0xAA, 0xBB, 0xCC, 0xDD]);
        r[0x38..0x3C].copy_from_slice(&[0xFF; 4]);
        r[510..512].copy_from_slice(&[0x07, 0x00]);
        r[1022..1024].copy_from_slice(&[0x07, 0x00]);
        r
    }

    #[test]
    fn fixup_restores_the_original_bytes() {
        let mut r = raw();
        apply_fixup(&mut r).unwrap();
        assert_eq!(r[510..512], [0xAA, 0xBB]);
        assert_eq!(r[1022..1024], [0xCC, 0xDD]);
    }

    #[test]
    fn torn_write_is_detected_and_left_alone() {
        let mut r = raw();
        r[1022] = 0x06; // second sector still holds the previous version
        let before = r.clone();
        assert_eq!(apply_fixup(&mut r), Err(RecordError::TornWrite));
        assert_eq!(r, before);
    }

    #[test]
    fn header_flags() {
        let mut r = raw();
        let rec = Record::parse(&mut r).unwrap();
        assert!(rec.in_use() && rec.is_directory());
        assert_eq!(rec.base(), None);
        assert_eq!(rec.attributes().count(), 0);
    }

    #[test]
    fn rejects_bad_headers() {
        assert_eq!(Record::parse(&mut [0; 1024]).unwrap_err(), RecordError::Unused);
        assert_eq!(Record::parse(&mut []).unwrap_err(), RecordError::BadSignature);
        assert_eq!(Record::parse(&mut b"FILE".to_vec()).unwrap_err(), RecordError::Malformed);
        for (at, value) in [(4, 0xFFu8), (5, 0xFF), (6, 9), (0x15, 0xFF), (0x19, 0xFF), (0x14, 4)] {
            let mut r = raw();
            r[at] = value;
            assert!(Record::parse(&mut r).is_err(), "byte {at:#x} = {value:#x}");
        }
    }

    #[test]
    fn zero_length_attribute_ends_iteration() {
        let mut r = raw();
        r[0x38..0x3C].copy_from_slice(&0x10u32.to_le_bytes());
        r[0x3C..0x40].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(Record::parse(&mut r).unwrap().attributes().count(), 0);
    }

    #[test]
    fn reference_round_trips() {
        let r = FileReference { record: 0x1234_5678_9ABC, sequence: 0xBEEF };
        assert_eq!(FileReference::from_raw(r.to_raw()), r);
    }
}
