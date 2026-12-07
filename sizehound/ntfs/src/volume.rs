use crate::boot::BootSector;
use crate::bytes::{u8_at, u16_at, u32_at, u64_at};
use crate::error::{Error, RecordError};
use crate::io::ReadAt;
use crate::record::{AttributeKind, FileReference, NonResident, Record};
use crate::runs::Run;

/// An opened NTFS volume: its geometry, and where every piece of `$MFT` is.
///
/// Holds no file handle. Each call takes the reader as an argument, so any
/// number of threads can share one `Volume` while each reads through its own
/// handle. That matters on Windows, where reads on one synchronous handle are
/// serialised by the kernel.
#[derive(Debug, Clone)]
pub struct Volume {
    boot: BootSector,
    runs: Vec<Run>,
    record_count: u64,
}

/// A range of MFT records, sized to be read in one go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chunk {
    /// Number of the first record.
    pub first_record: u64,
    /// How many records.
    pub count: u64,
}

impl Volume {
    /// Reads the boot sector and locates the MFT.
    pub fn open<R: ReadAt + ?Sized>(reader: &R) -> Result<Self, Error> {
        let mut sector = vec![0; BootSector::READ_SIZE];
        reader.read_exact_at(&mut sector, 0)?;
        let boot = BootSector::parse(&sector)?;

        // Record 0 describes the MFT itself, and the boot sector says where
        // record 0 is. Everything else follows from that.
        let mut raw = vec![0; boot.record_size as usize];
        reader.read_exact_at(&mut raw, boot.mft_cluster * u64::from(boot.cluster_size))?;
        let record = Record::parse(&mut raw).map_err(|_| Error::BadMft("record 0 is damaged"))?;

        let data = record
            .attributes()
            .filter(|a| a.kind() == AttributeKind::Data && !a.is_named())
            .find_map(|a| a.non_resident())
            .ok_or(Error::BadMft("record 0 has no data runs"))?;
        let data_size = data.data_size().ok_or(Error::BadMft("record 0 has no size"))?;

        let mut volume = Volume { boot, runs: Vec::new(), record_count: 0 };
        volume.append_runs(&data)?;

        let list = record.attributes().find(|a| a.kind() == AttributeKind::AttributeList);
        if let Some(list) = list {
            let list = match (list.resident(), list.non_resident()) {
                (Some(bytes), _) => bytes.to_vec(),
                (None, Some(nr)) => volume.read_attribute_list(reader, &nr)?,
                (None, None) => return Err(Error::BadMft("unreadable attribute list")),
            };
            volume.follow_attribute_list(reader, &list)?;
        }

        // Trust the runs over the header: a size that claims more records than
        // there are clusters would only produce read errors later.
        let covered = volume.clusters().saturating_mul(u64::from(boot.cluster_size));
        volume.record_count = data_size.min(covered) / u64::from(boot.record_size);
        Ok(volume)
    }

    /// The volume's geometry.
    pub fn boot(&self) -> &BootSector {
        &self.boot
    }

    /// Number of slots in the MFT, whether used or free.
    pub fn record_count(&self) -> u64 {
        self.record_count
    }

    /// How many pieces the MFT is in on disk.
    pub fn mft_fragments(&self) -> usize {
        self.runs.len()
    }

    fn clusters(&self) -> u64 {
        self.runs.last().map_or(0, |r| r.vcn + r.len)
    }

    fn append_runs(&mut self, data: &NonResident<'_>) -> Result<(), Error> {
        let total = self.boot.volume_bytes() / u64::from(self.boot.cluster_size);
        if data.first_vcn() != self.clusters() {
            return Err(Error::BadMft("data runs are not contiguous"));
        }
        for run in data.runs() {
            let run = run.map_err(|_| Error::BadMft("corrupt data runs"))?;
            let end = run.lcn.and_then(|lcn| lcn.checked_add(run.len));
            if end.is_none_or(|end| end > total) {
                return Err(Error::BadMft("data runs leave the volume"));
            }
            self.runs.push(run);
        }
        Ok(())
    }

    fn read_attribute_list<R: ReadAt + ?Sized>(
        &self,
        reader: &R,
        attr: &NonResident<'_>,
    ) -> Result<Vec<u8>, Error> {
        /// NTFS's own ceiling for an attribute list.
        const MAX: u64 = 256 << 10;
        let size = attr.data_size().filter(|&s| s <= MAX);
        let size = size.ok_or(Error::BadMft("attribute list is too large"))? as usize;

        let cluster = u64::from(self.boot.cluster_size);
        let mut out = Vec::new();
        for run in attr.runs() {
            let run = run.map_err(|_| Error::BadMft("corrupt attribute list runs"))?;
            let offset = run.lcn.and_then(|lcn| lcn.checked_mul(cluster));
            let offset = offset.ok_or(Error::BadMft("corrupt attribute list runs"))?;
            // Whole clusters keep raw-device reads aligned. The bound on
            // `size` caps how many we can be talked into reading.
            let wanted = ((size - out.len()) as u64).div_ceil(cluster).min(run.len);
            let start = out.len();
            out.resize(start + (wanted * cluster) as usize, 0);
            reader.read_exact_at(&mut out[start..], offset)?;
            if out.len() >= size {
                break;
            }
        }
        out.truncate(size);
        Ok(out)
    }

    /// Picks up the parts of `$MFT`'s run list that live in extension records.
    ///
    /// On old, full disks the table is in so many pieces that the list of
    /// pieces no longer fits in record 0. The overflow is stored in other MFT
    /// records, which are reachable because NTFS keeps them inside the part of
    /// the table already mapped.
    fn follow_attribute_list<R: ReadAt + ?Sized>(
        &mut self,
        reader: &R,
        mut list: &[u8],
    ) -> Result<(), Error> {
        let record_size = u64::from(self.boot.record_size);
        let mut raw = vec![0; self.boot.record_size as usize];

        while let (Some(code), Some(len)) = (u32_at(list, 0), u16_at(list, 4)) {
            let len = usize::from(len);
            if len < 0x1A || len > list.len() {
                break;
            }
            let (entry, rest) = list.split_at(len);
            list = rest;

            let unnamed = u8_at(entry, 6) == Some(0);
            let first_vcn = u64_at(entry, 8).unwrap_or(0);
            if AttributeKind::from(code) != AttributeKind::Data || !unnamed || first_vcn == 0 {
                continue;
            }
            let target = FileReference::from_raw(u64_at(entry, 0x10).unwrap_or(0)).record;
            let offset = target
                .checked_mul(record_size)
                .ok_or(Error::BadMft("attribute list points nowhere"))?;
            self.read_table(reader, offset, &mut raw)?;
            let record = Record::parse(&mut raw)
                .map_err(|_| Error::BadMft("extension record is damaged"))?;
            let piece = record
                .attributes()
                .filter(|a| a.kind() == AttributeKind::Data && !a.is_named())
                .filter_map(|a| a.non_resident())
                .find(|nr| nr.first_vcn() == first_vcn)
                .ok_or(Error::BadMft("extension record lacks its data runs"))?;
            self.append_runs(&piece)?;
        }
        Ok(())
    }

    /// Reads from the MFT as if it were one contiguous file.
    fn read_table<R: ReadAt + ?Sized>(
        &self,
        reader: &R,
        mut offset: u64,
        mut buf: &mut [u8],
    ) -> Result<(), Error> {
        let cluster = u64::from(self.boot.cluster_size);
        while !buf.is_empty() {
            let vcn = offset / cluster;
            let index = self.runs.partition_point(|r| r.vcn + r.len <= vcn);
            let run = self.runs.get(index).ok_or(Error::BadMft("read past the end"))?;
            let lcn = run.lcn.ok_or(Error::BadMft("hole in the table"))?;
            let into_run = offset - run.vcn * cluster;
            let n = (run.len * cluster - into_run).min(buf.len() as u64) as usize;
            let (head, tail) = buf.split_at_mut(n);
            reader.read_exact_at(head, lcn * cluster + into_run)?;
            buf = tail;
            offset += n as u64;
        }
        Ok(())
    }

    /// Splits the table into chunks of at most `max_bytes` each.
    pub fn chunks(&self, max_bytes: usize) -> impl ExactSizeIterator<Item = Chunk> + use<> {
        // A chunk must hold whole records and whole clusters, or raw-device
        // reads would be misaligned. Both sizes are powers of two, so rounding
        // to the larger one satisfies both.
        let unit = u64::from(self.boot.record_size.max(self.boot.cluster_size));
        let bytes = (max_bytes as u64 / unit).max(1) * unit;
        let per_chunk = bytes / u64::from(self.boot.record_size);
        let total = self.record_count;
        let count = usize::try_from(total.div_ceil(per_chunk)).unwrap_or(usize::MAX);
        (0..count).map(move |i| {
            let first_record = i as u64 * per_chunk;
            Chunk { first_record, count: per_chunk.min(total - first_record) }
        })
    }

    /// Reads one chunk into `buf`, resizing it to fit.
    pub fn read_chunk<R: ReadAt + ?Sized>(
        &self,
        reader: &R,
        chunk: &Chunk,
        buf: &mut Vec<u8>,
    ) -> Result<(), Error> {
        let record_size = u64::from(self.boot.record_size);
        buf.resize((chunk.count * record_size) as usize, 0);
        self.read_table(reader, chunk.first_record * record_size, buf)
    }

    /// Parses the records in a buffer filled by [`Volume::read_chunk`].
    ///
    /// The buffer is modified: undoing the on-disk protection is done in
    /// place, so iterating a second time without re-reading will fail.
    pub fn records<'b>(&self, chunk: &Chunk, buf: &'b mut [u8]) -> Records<'b> {
        Records {
            inner: buf.chunks_exact_mut(self.boot.record_size as usize),
            number: chunk.first_record,
        }
    }
}

/// Iterator returned by [`Volume::records`].
#[derive(Debug)]
pub struct Records<'b> {
    inner: std::slice::ChunksExactMut<'b, u8>,
    number: u64,
}

impl<'b> Iterator for Records<'b> {
    type Item = (u64, Result<Record<'b>, RecordError>);

    fn next(&mut self) -> Option<Self::Item> {
        let raw = self.inner.next()?;
        let number = self.number;
        self.number += 1;
        Some((number, Record::parse(raw)))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}
