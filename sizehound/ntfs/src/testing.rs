//! Builds small NTFS images in memory, for tests.
//!
//! The images are just complete enough for an MFT reader: a boot sector and a
//! table of records, with no directory indexes or file contents. Windows would
//! refuse to mount one. Real volumes are covered separately, by the CI jobs
//! that compare sizehound with `ntfs-3g` and with the Windows API.

use crate::record::FileReference;
use crate::{FILETIME_UNIX_EPOCH, FIRST_USER_RECORD, ROOT_RECORD};

const SECTOR: usize = 512;
const CLUSTER: usize = 4096;
const RECORD: usize = 1024;
const MFT_CLUSTER: u64 = 4;
/// Slot used for `$MFT`'s own overflow record, as Windows does.
const MFT_EXTENSION: u64 = 15;

/// Describes one file for [`ImageBuilder::file`].
#[derive(Debug, Clone, Default)]
pub struct FileSpec {
    /// Logical size in bytes.
    pub size: u64,
    /// Bytes on disk. Ignored for resident files.
    pub allocated: u64,
    /// Store the contents inside the record, as NTFS does for tiny files.
    pub resident: bool,
    /// Mark the data sparse, so `allocated` goes in the "total" field.
    pub sparse: bool,
    /// Modification time in seconds since the Unix epoch.
    pub modified: u32,
    /// `FILE_ATTRIBUTE_*` bits.
    pub flags: u32,
    /// Adds a reparse point with this tag.
    pub reparse_tag: Option<u32>,
    /// Sizes on disk of alternate data streams to attach.
    pub streams: Vec<u64>,
    /// Put the data attribute in a separate extension record.
    pub spill: bool,
}

#[derive(Debug, Clone)]
struct Slot {
    number: u64,
    sequence: u16,
    in_use: bool,
    directory: bool,
    names: Vec<(FileReference, String, u8)>,
    spec: FileSpec,
}

/// Assembles an image. Start from [`ImageBuilder::new`], add files, then call
/// [`ImageBuilder::build`].
#[derive(Debug, Clone)]
pub struct ImageBuilder {
    slots: Vec<Slot>,
    next: u64,
    fragmented: bool,
}

impl Default for ImageBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl ImageBuilder {
    /// An empty volume containing only the root directory.
    pub fn new() -> Self {
        let root = FileReference { record: ROOT_RECORD, sequence: 5 };
        ImageBuilder {
            slots: vec![Slot {
                number: ROOT_RECORD,
                sequence: 5,
                in_use: true,
                directory: true,
                names: vec![(root, ".".into(), 3)],
                spec: FileSpec::default(),
            }],
            next: FIRST_USER_RECORD,
            fragmented: false,
        }
    }

    /// Splits the MFT into out-of-order pieces described by an extension
    /// record, like the table of an old and crowded disk.
    pub fn fragmented(mut self) -> Self {
        self.fragmented = true;
        self
    }

    /// Adds a directory and returns its record number.
    pub fn dir(&mut self, parent: u64, name: &str) -> u64 {
        self.add(parent, name, true, FileSpec::default())
    }

    /// Adds a file and returns its record number.
    pub fn file(&mut self, parent: u64, name: &str, spec: FileSpec) -> u64 {
        self.add(parent, name, false, spec)
    }

    /// Adds another name for an existing record.
    pub fn link(&mut self, record: u64, parent: u64, name: &str) {
        let parent = self.reference(parent);
        self.slot(record).names.push((parent, name.into(), 1));
    }

    /// Adds an 8.3 alias, which readers are expected to ignore.
    pub fn dos_alias(&mut self, record: u64, name: &str) {
        let slot = self.slot(record);
        let parent = slot.names[0].0;
        slot.names.push((parent, name.into(), 2));
    }

    /// Marks a record as deleted the way NTFS does: the slot is flagged free
    /// and its sequence number goes up, but the contents stay.
    pub fn delete(&mut self, record: u64) {
        let slot = self.slot(record);
        slot.in_use = false;
        slot.sequence += 1;
    }

    /// Gives a record a new sequence number, as if it had been reused.
    pub fn reuse(&mut self, record: u64) {
        self.slot(record).sequence += 1;
    }

    fn slot(&mut self, record: u64) -> &mut Slot {
        self.slots.iter_mut().find(|s| s.number == record).expect("no such record")
    }

    fn reference(&mut self, record: u64) -> FileReference {
        FileReference { record, sequence: self.slot(record).sequence }
    }

    fn add(&mut self, parent: u64, name: &str, directory: bool, spec: FileSpec) -> u64 {
        let number = self.next;
        self.next += if spec.spill { 2 } else { 1 };
        let parent = self.reference(parent);
        self.slots.push(Slot {
            number,
            sequence: 1,
            in_use: true,
            directory,
            names: vec![(parent, name.into(), 1)],
            spec,
        });
        number
    }

    /// Produces the image.
    pub fn build(&self) -> Vec<u8> {
        let per_cluster = (CLUSTER / RECORD) as u64;
        let mft_clusters = self.next.div_ceil(per_cluster).max(8);
        let mut table = vec![0u8; mft_clusters as usize * CLUSTER];
        let mut put = |number: u64, record: Vec<u8>| {
            let at = number as usize * RECORD;
            table[at..at + RECORD].copy_from_slice(&record);
        };

        for slot in &self.slots {
            for (number, record) in encode_slot(slot) {
                put(number, record);
            }
        }

        // Extents as (first cluster on disk, length). The first has to hold
        // the extension record that describes the others.
        let extents: Vec<(u64, u64)> = if self.fragmented {
            let first = MFT_EXTENSION / per_cluster + 1;
            let rest = mft_clusters - first;
            let a = rest / 2;
            let after = MFT_CLUSTER + mft_clusters;
            vec![(MFT_CLUSTER, first), (after + rest + 3, a), (after + 1, rest - a)]
                .into_iter()
                .filter(|&(_, len)| len > 0)
                .collect()
        } else {
            vec![(MFT_CLUSTER, mft_clusters)]
        };
        let size = (self.next.max(32) * RECORD as u64).min(table_len(mft_clusters));
        let root = FileReference { record: ROOT_RECORD, sequence: 5 };
        let name = attribute(0x30, "", &file_name(root, "$MFT", 3));
        let data = |first_vcn, extents: &[(u64, u64)]| {
            let sizes = Sizes { allocated: table_len(mft_clusters), size, total: None };
            non_resident(0x80, "", first_vcn, sizes, &encode_runs(extents))
        };
        let (mft, extension) = if self.fragmented {
            let mut list = attribute_list_entry(0x80, 0, 0);
            list.extend(attribute_list_entry(0x80, extents[0].1, MFT_EXTENSION));
            let base = vec![
                standard_info(&FileSpec::default()),
                attribute(0x20, "", &list),
                name,
                data(0, &extents[..1]),
            ];
            (base, Some(vec![data(extents[0].1, &extents[1..])]))
        } else {
            (vec![standard_info(&FileSpec::default()), name, data(0, &extents)], None)
        };
        put(0, record(0, 1, 1, None, &mft));
        if let Some(attrs) = extension {
            let base = FileReference { record: 0, sequence: 1 };
            put(MFT_EXTENSION, record(MFT_EXTENSION, 1, 1, Some(base), &attrs));
        }

        let end = extents.iter().map(|&(lcn, len)| lcn + len).max().unwrap_or(0) + 4;
        let mut image = vec![0u8; end as usize * CLUSTER];
        let mut vcn = 0;
        for &(lcn, len) in &extents {
            let (from, to, n) =
                (vcn as usize * CLUSTER, lcn as usize * CLUSTER, len as usize * CLUSTER);
            image[to..to + n].copy_from_slice(&table[from..from + n]);
            vcn += len;
        }
        write_boot(&mut image);
        image
    }
}

fn table_len(clusters: u64) -> u64 {
    clusters * CLUSTER as u64
}

fn write_boot(image: &mut [u8]) {
    let sectors = (image.len() / SECTOR) as u64;
    image[..3].copy_from_slice(&[0xEB, 0x52, 0x90]);
    image[3..11].copy_from_slice(b"NTFS    ");
    image[0x0B..0x0D].copy_from_slice(&(SECTOR as u16).to_le_bytes());
    image[0x0D] = (CLUSTER / SECTOR) as u8;
    image[0x28..0x30].copy_from_slice(&sectors.to_le_bytes());
    image[0x30..0x38].copy_from_slice(&MFT_CLUSTER.to_le_bytes());
    image[0x40] = (-(RECORD.trailing_zeros() as i8)) as u8;
    image[0x48..0x50].copy_from_slice(&0x5123_4567_89AB_CDEFu64.to_le_bytes());
    image[510..512].copy_from_slice(&[0x55, 0xAA]);
}

fn encode_slot(slot: &Slot) -> Vec<(u64, Vec<u8>)> {
    let spec = &slot.spec;
    let mut attrs = vec![standard_info(spec)];
    for (parent, name, namespace) in &slot.names {
        attrs.push(attribute(0x30, "", &file_name(*parent, name, *namespace)));
    }

    let mut data = Vec::new();
    if !slot.directory {
        data.push(if spec.resident {
            attribute(0x80, "", &vec![0x42; spec.size as usize])
        } else {
            let clusters = spec.allocated.div_ceil(CLUSTER as u64);
            let sizes = if spec.sparse {
                let full = spec.size.next_multiple_of(CLUSTER as u64);
                Sizes { allocated: full, size: spec.size, total: Some(spec.allocated) }
            } else {
                Sizes { allocated: spec.allocated, size: spec.size, total: None }
            };
            let extents = if clusters > 0 { vec![(1000, clusters)] } else { vec![] };
            non_resident(0x80, "", 0, sizes, &encode_runs(&extents))
        });
    }
    for (i, &allocated) in spec.streams.iter().enumerate() {
        let sizes = Sizes { allocated, size: allocated, total: None };
        let runs = encode_runs(&[(2000, allocated.div_ceil(CLUSTER as u64).max(1))]);
        data.push(non_resident(0x80, &format!("s{i}"), 0, sizes, &runs));
    }
    if let Some(tag) = spec.reparse_tag {
        let mut value = tag.to_le_bytes().to_vec();
        value.extend([0; 4]);
        data.push(attribute(0xC0, "", &value));
    }

    let flags = u16::from(slot.in_use) | u16::from(slot.directory) << 1;
    let mut out = Vec::new();
    if spec.spill {
        let extension = slot.number + 1;
        attrs.insert(1, attribute(0x20, "", &attribute_list_entry(0x80, 0, extension)));
        let base = FileReference { record: slot.number, sequence: slot.sequence };
        out.push((extension, record(extension, 1, flags & 1, Some(base), &data)));
    } else {
        attrs.append(&mut data);
    }
    out.push((slot.number, record(slot.number, slot.sequence, flags, None, &attrs)));
    out
}

fn standard_info(spec: &FileSpec) -> Vec<u8> {
    let mut v = vec![0u8; 0x48];
    let time = FILETIME_UNIX_EPOCH + u64::from(spec.modified) * 10_000_000;
    v[8..16].copy_from_slice(&time.to_le_bytes());
    v[0x20..0x24].copy_from_slice(&spec.flags.to_le_bytes());
    attribute(0x10, "", &v)
}

fn file_name(parent: FileReference, name: &str, namespace: u8) -> Vec<u8> {
    let utf16: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut v = vec![0u8; 0x42];
    v[..8].copy_from_slice(&parent.to_raw().to_le_bytes());
    v[0x40] = (utf16.len() / 2) as u8;
    v[0x41] = namespace;
    v.extend(utf16);
    v
}

fn attribute_list_entry(code: u32, first_vcn: u64, target: u64) -> Vec<u8> {
    let mut e = vec![0u8; 0x20];
    e[..4].copy_from_slice(&code.to_le_bytes());
    e[4..6].copy_from_slice(&0x20u16.to_le_bytes());
    e[7] = 0x1A;
    e[8..16].copy_from_slice(&first_vcn.to_le_bytes());
    let reference = FileReference { record: target, sequence: 1 };
    e[16..24].copy_from_slice(&reference.to_raw().to_le_bytes());
    e
}

fn header(code: u32, name: &str, size: usize) -> Vec<u8> {
    let mut a = vec![0u8; size];
    a[..4].copy_from_slice(&code.to_le_bytes());
    a[9] = name.len() as u8;
    a[0x0A..0x0C].copy_from_slice(&(size as u16).to_le_bytes());
    a.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
    a.resize(a.len().next_multiple_of(8), 0);
    a
}

fn finish(mut a: Vec<u8>) -> Vec<u8> {
    a.resize(a.len().next_multiple_of(8), 0);
    let len = a.len() as u32;
    a[4..8].copy_from_slice(&len.to_le_bytes());
    a
}

fn attribute(code: u32, name: &str, value: &[u8]) -> Vec<u8> {
    let mut a = header(code, name, 0x18);
    let start = a.len() as u16;
    a[0x10..0x14].copy_from_slice(&(value.len() as u32).to_le_bytes());
    a[0x14..0x16].copy_from_slice(&start.to_le_bytes());
    a.extend(value);
    finish(a)
}

struct Sizes {
    allocated: u64,
    size: u64,
    total: Option<u64>,
}

fn non_resident(code: u32, name: &str, first_vcn: u64, sizes: Sizes, runs: &[u8]) -> Vec<u8> {
    let mut a = header(code, name, if sizes.total.is_some() { 0x48 } else { 0x40 });
    let start = a.len() as u16;
    a[8] = 1;
    a[0x10..0x18].copy_from_slice(&first_vcn.to_le_bytes());
    a[0x20..0x22].copy_from_slice(&start.to_le_bytes());
    if let Some(total) = sizes.total {
        a[0x0C..0x0E].copy_from_slice(&0x8000u16.to_le_bytes());
        a[0x40..0x48].copy_from_slice(&total.to_le_bytes());
    }
    if first_vcn == 0 {
        a[0x28..0x30].copy_from_slice(&sizes.allocated.to_le_bytes());
        a[0x30..0x38].copy_from_slice(&sizes.size.to_le_bytes());
    }
    a.extend(runs);
    finish(a)
}

fn encode_runs(extents: &[(u64, u64)]) -> Vec<u8> {
    fn minimal(value: i64) -> Vec<u8> {
        let bytes = value.to_le_bytes();
        let fits = |n: usize| {
            let shift = 64 - 8 * n as u32;
            value << shift >> shift == value
        };
        let n = (1..=8).find(|&n| fits(n)).unwrap_or(8);
        bytes[..n].to_vec()
    }
    let mut out = Vec::new();
    let mut previous = 0i64;
    for &(lcn, len) in extents {
        let (l, o) = (minimal(len as i64), minimal(lcn as i64 - previous));
        previous = lcn as i64;
        out.push((o.len() << 4 | l.len()) as u8);
        out.extend(l);
        out.extend(o);
    }
    out.push(0);
    out
}

fn record(
    number: u64,
    sequence: u16,
    flags: u16,
    base: Option<FileReference>,
    attributes: &[Vec<u8>],
) -> Vec<u8> {
    let mut r = vec![0u8; 0x38];
    r[..4].copy_from_slice(b"FILE");
    r[4..6].copy_from_slice(&0x30u16.to_le_bytes());
    r[6..8].copy_from_slice(&3u16.to_le_bytes());
    r[0x10..0x12].copy_from_slice(&sequence.to_le_bytes());
    r[0x14..0x16].copy_from_slice(&0x38u16.to_le_bytes());
    r[0x16..0x18].copy_from_slice(&flags.to_le_bytes());
    r[0x1C..0x20].copy_from_slice(&(RECORD as u32).to_le_bytes());
    r[0x20..0x28].copy_from_slice(&base.map_or(0, FileReference::to_raw).to_le_bytes());
    r[0x2C..0x30].copy_from_slice(&(number as u32).to_le_bytes());
    for a in attributes {
        r.extend(a);
    }
    r.extend([0xFF; 4]);
    r.extend([0; 4]);
    let used = r.len() as u32;
    r[0x18..0x1C].copy_from_slice(&used.to_le_bytes());
    assert!(r.len() <= RECORD, "record {number} does not fit: use fewer names or `spill`");
    r.resize(RECORD, 0);

    // Apply the update sequence protection that readers have to undo.
    const COUNTER: [u8; 2] = [0x2A, 0x00];
    r[0x30..0x32].copy_from_slice(&COUNTER);
    for i in 1..=RECORD / SECTOR {
        let tail = i * SECTOR - 2;
        let saved = 0x30 + i * 2;
        r.copy_within(tail..tail + 2, saved);
        r[tail..tail + 2].copy_from_slice(&COUNTER);
    }
    r
}
