use crate::bytes::{u8_at, u16_at, u64_at};
use crate::error::Error;

/// Volume geometry, from the first sector of an NTFS partition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootSector {
    /// Logical sector size in bytes: 512 on nearly everything, 4096 on 4Kn.
    pub bytes_per_sector: u32,
    /// Allocation unit in bytes. 4096 unless the volume was formatted oddly.
    pub cluster_size: u32,
    /// Volume length in sectors.
    pub total_sectors: u64,
    /// Cluster where `$MFT` begins.
    pub mft_cluster: u64,
    /// Size of one MFT record in bytes: 1024, or 4096 on 4Kn disks.
    pub record_size: u32,
    /// Volume serial number, as shown by `vol`.
    pub serial: u64,
}

impl BootSector {
    /// Bytes needed by [`BootSector::parse`]. Large enough to be a whole
    /// sector on 4Kn disks, where shorter raw reads fail.
    pub const READ_SIZE: usize = 4096;

    /// Parses and sanity-checks a boot sector.
    pub fn parse(b: &[u8]) -> Result<Self, Error> {
        if b.get(3..11) != Some(b"NTFS    ") {
            return Err(Error::NotNtfs);
        }
        Self::parse_fields(b).ok_or(Error::BadBootSector("truncated"))?
    }

    fn parse_fields(b: &[u8]) -> Option<Result<Self, Error>> {
        let bad = |why| Some(Err(Error::BadBootSector(why)));

        let bytes_per_sector = u32::from(u16_at(b, 0x0B)?);
        if !bytes_per_sector.is_power_of_two() || !(512..=4096).contains(&bytes_per_sector) {
            return bad("sector size");
        }

        // Counts above 0x80 are a negative power of two, which is how clusters
        // larger than 64 KiB (up to 2 MiB) fit in one byte.
        let raw = u8_at(b, 0x0D)?;
        let sectors_per_cluster = match raw {
            0..=0x80 => u32::from(raw),
            0xF4..=0xFF => 1u32 << (256 - u32::from(raw)),
            _ => return bad("cluster size"),
        };
        let cluster_size = bytes_per_sector * sectors_per_cluster;
        if !cluster_size.is_power_of_two() || cluster_size > 2 << 20 {
            return bad("cluster size");
        }

        // Positive: clusters per record. Negative: log2 of the size in bytes.
        let record_size = match u8_at(b, 0x40)? as i8 {
            n @ 1.. => u32::from(n as u8).checked_mul(cluster_size),
            n @ -16..=-9 => Some(1u32 << -n),
            _ => None,
        };
        let Some(record_size) =
            record_size.filter(|r| r.is_power_of_two() && (512..=65536).contains(r))
        else {
            return bad("record size");
        };

        let total_sectors = u64_at(b, 0x28)?;
        let mft_cluster = u64_at(b, 0x30)?;
        let volume_bytes = total_sectors.checked_mul(u64::from(bytes_per_sector));
        let mft_offset = mft_cluster.checked_mul(u64::from(cluster_size));
        match (mft_offset, volume_bytes) {
            (Some(mft), Some(end)) if mft != 0 && mft < end => {}
            _ => return bad("MFT lies outside the volume"),
        }

        Some(Ok(BootSector {
            bytes_per_sector,
            cluster_size,
            total_sectors,
            mft_cluster,
            record_size,
            serial: u64_at(b, 0x48)?,
        }))
    }

    /// Volume length in bytes.
    pub fn volume_bytes(&self) -> u64 {
        self.total_sectors * u64::from(self.bytes_per_sector)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sector() -> Vec<u8> {
        let mut b = vec![0u8; 512];
        b[3..11].copy_from_slice(b"NTFS    ");
        b[0x0B..0x0D].copy_from_slice(&512u16.to_le_bytes());
        b[0x0D] = 8;
        b[0x28..0x30].copy_from_slice(&1_000_000u64.to_le_bytes());
        b[0x30..0x38].copy_from_slice(&4u64.to_le_bytes());
        b[0x40] = (-10i8) as u8;
        b
    }

    #[test]
    fn typical_geometry() {
        let boot = BootSector::parse(&sector()).unwrap();
        assert_eq!(boot.cluster_size, 4096);
        assert_eq!(boot.record_size, 1024);
        assert_eq!(boot.volume_bytes(), 512_000_000);
    }

    #[test]
    fn large_clusters_use_negative_exponent() {
        let mut b = sector();
        b[0x0D] = 0xF8; // 2^8 sectors = 128 KiB
        assert_eq!(BootSector::parse(&b).unwrap().cluster_size, 128 << 10);
    }

    #[test]
    fn record_size_in_clusters() {
        let mut b = sector();
        b[0x40] = 1;
        assert_eq!(BootSector::parse(&b).unwrap().record_size, 4096);
    }

    #[test]
    fn rejects_nonsense() {
        assert!(matches!(BootSector::parse(&[]), Err(Error::NotNtfs)));
        assert!(matches!(BootSector::parse(&[0; 512]), Err(Error::NotNtfs)));
        assert!(BootSector::parse(&sector()[..0x40]).is_err());
        for (at, value) in [(0x0B, 1), (0x0D, 0), (0x0D, 3), (0x0D, 0x90), (0x40, 0), (0x40, 0x80)]
        {
            let mut b = sector();
            b[at] = value;
            assert!(
                matches!(BootSector::parse(&b), Err(Error::BadBootSector(_))),
                "byte {at:#x} = {value:#x} should be rejected"
            );
        }
        let mut b = sector();
        b[0x30..0x38].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(matches!(BootSector::parse(&b), Err(Error::BadBootSector(_))));
    }
}
