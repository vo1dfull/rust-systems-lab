//! Prints the geometry of an NTFS volume and what its file table holds.
//!
//! ```text
//! cargo run --release -p sizehound-ntfs --example volume_info -- disk.img
//! cargo run --release -p sizehound-ntfs --example volume_info -- \\.\D:
//! ```

use sizehound_ntfs::{RecordError, Volume};
use std::fs::File;
use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("usage: volume_info <image or device>")?;
    let file = File::open(path)?;
    let volume = Volume::open(&file)?;
    let boot = volume.boot();
    println!("volume size      {} bytes", boot.volume_bytes());
    println!("cluster size     {} bytes", boot.cluster_size);
    println!("record size      {} bytes", boot.record_size);
    println!("serial number    {:016X}", boot.serial);
    println!("MFT              {} records", volume.record_count());
    println!("MFT fragments    {}", volume.mft_fragments());

    let (mut used, mut deleted, mut blank, mut damaged, mut extensions) = (0, 0, 0, 0, 0);
    let started = Instant::now();
    let mut reading = std::time::Duration::ZERO;
    let mut buf = Vec::new();
    for chunk in volume.chunks(1 << 20) {
        let before = Instant::now();
        volume.read_chunk(&file, &chunk, &mut buf)?;
        reading += before.elapsed();
        for (_, record) in volume.records(&chunk, &mut buf) {
            match record {
                Ok(r) if r.in_use() && r.base().is_some() => extensions += 1,
                Ok(r) if r.in_use() => used += 1,
                Ok(_) => deleted += 1,
                Err(RecordError::Unused) => blank += 1,
                Err(_) => damaged += 1,
            }
        }
    }
    println!("  in use         {used} files, {extensions} extension records");
    println!("  deleted        {deleted}");
    println!("  never used     {blank}");
    println!("  damaged        {damaged}");
    println!(
        "read in {:.2?} on one thread, {:.2?} of it waiting for the disk",
        started.elapsed(),
        reading
    );
    Ok(())
}
