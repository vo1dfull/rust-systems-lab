//! End-to-end tests over synthetic images.

use sizehound_ntfs::testing::{FileSpec, ImageBuilder};
use sizehound_ntfs::{AttributeKind, Error, Namespace, ROOT_RECORD, RecordError, Volume};

/// Every in-use `(record, name)` pair, in table order.
fn names(image: &[u8]) -> Vec<(u64, String)> {
    let volume = Volume::open(image).unwrap();
    let mut out = Vec::new();
    let mut buf = Vec::new();
    for chunk in volume.chunks(8192) {
        volume.read_chunk(image, &chunk, &mut buf).unwrap();
        for (number, record) in volume.records(&chunk, &mut buf) {
            let Ok(record) = record else { continue };
            if !record.in_use() {
                continue;
            }
            let names = record.attributes().filter_map(|a| a.file_name());
            out.extend(
                names
                    .filter(|n| n.namespace != Namespace::Dos)
                    .map(|n| (number, n.to_string_lossy())),
            );
        }
    }
    out
}

fn sample() -> ImageBuilder {
    let mut b = ImageBuilder::new();
    let docs = b.dir(ROOT_RECORD, "Documents");
    for i in 0..100 {
        b.file(
            docs,
            &format!("file{i}.txt"),
            FileSpec { size: i, resident: true, ..FileSpec::default() },
        );
    }
    let long = b.file(
        ROOT_RECORD,
        "Ünïcödé 🦀.bin",
        FileSpec { size: 9000, allocated: 12288, ..FileSpec::default() },
    );
    b.dos_alias(long, "NICD~1.BIN");
    b
}

#[test]
fn reads_names_from_a_contiguous_table() {
    let image = sample().build();
    let names = names(&image);
    assert_eq!(names[0], (0, "$MFT".into()));
    assert_eq!(names[1], (5, ".".into()));
    assert_eq!(names[2], (24, "Documents".into()));
    assert_eq!(names.last().unwrap().1, "Ünïcödé 🦀.bin");
    assert_eq!(names.len(), 104);
}

#[test]
fn a_fragmented_table_reads_the_same() {
    let plain = sample().build();
    let fragmented = sample().fragmented().build();
    assert_eq!(Volume::open(&fragmented).unwrap().mft_fragments(), 3);
    let visible: Vec<_> = names(&fragmented);
    assert_eq!(visible, names(&plain));
}

#[test]
fn chunks_cover_every_record_exactly_once() {
    let image = sample().build();
    let volume = Volume::open(&image).unwrap();
    for size in [1, 1024, 4096, 10_000, 1 << 20] {
        let mut next = 0;
        for chunk in volume.chunks(size) {
            assert_eq!(chunk.first_record, next);
            assert!(chunk.count > 0);
            next += chunk.count;
        }
        assert_eq!(next, volume.record_count());
    }
}

#[test]
fn sparse_files_report_real_usage() {
    let mut b = ImageBuilder::new();
    let spec = FileSpec { size: 1 << 30, allocated: 65536, sparse: true, ..FileSpec::default() };
    let n = b.file(ROOT_RECORD, "sparse.vhd", spec);
    let image = b.build();

    let volume = Volume::open(&image).unwrap();
    let chunk = volume.chunks(1 << 20).next().unwrap();
    let mut buf = Vec::new();
    volume.read_chunk(&image, &chunk, &mut buf).unwrap();
    let record = volume.records(&chunk, &mut buf).find(|(i, _)| *i == n).unwrap().1.unwrap();
    let data = record.attributes().find(|a| a.kind() == AttributeKind::Data).unwrap();
    let data = data.non_resident().unwrap();
    assert_eq!(data.data_size(), Some(1 << 30));
    assert_eq!(data.allocated_size(), Some(65536));
}

#[test]
fn a_torn_record_is_skipped_without_losing_its_neighbours() {
    let mut image = sample().build();
    // Record 30 starts at cluster 4 + 30 KiB; damage its second sector tail.
    let at = 4 * 4096 + 30 * 1024;
    image[at + 1022] ^= 0xFF;
    assert_eq!(names(&image).len(), 103);

    let volume = Volume::open(&image).unwrap();
    let chunk = volume.chunks(1 << 20).next().unwrap();
    let mut buf = Vec::new();
    volume.read_chunk(&image, &chunk, &mut buf).unwrap();
    let damaged = volume.records(&chunk, &mut buf).nth(30).unwrap();
    assert_eq!(damaged.1.unwrap_err(), RecordError::TornWrite);
}

#[test]
fn other_filesystems_are_refused() {
    let mut fat = vec![0u8; 8192];
    fat[3..11].copy_from_slice(b"MSDOS5.0");
    assert!(matches!(Volume::open(&fat), Err(Error::NotNtfs)));
    assert!(matches!(Volume::open(&vec![0u8; 100]), Err(Error::Io(_))));
}

/// Flips bytes all over valid images and walks whatever is left.
///
/// Nothing is asserted about the results: the point is that hostile input must
/// never panic, hang or read out of bounds. The generator is seeded, so a
/// failure reproduces.
#[test]
fn corrupted_images_never_panic() {
    let originals = [sample().build(), sample().fragmented().build()];
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    let mut opened = 0;
    for round in 0..4000 {
        let mut image = originals[round % 2].clone();
        // Aim most of the damage at the boot sector and the first records,
        // where the structures that steer the parser live.
        for _ in 0..1 + random() % 12 {
            let at = match random() % 4 {
                0 => random() as usize % 0x50,
                1 | 2 => 4 * 4096 + random() as usize % 1024,
                _ => random() as usize % image.len(),
            };
            image[at] = random() as u8;
        }
        let Ok(volume) = Volume::open(&image) else { continue };
        opened += 1;
        let mut buf = Vec::new();
        for chunk in volume.chunks(1 << 16).take(64) {
            if volume.read_chunk(&image, &chunk, &mut buf).is_err() {
                break;
            }
            for (_, record) in volume.records(&chunk, &mut buf) {
                let Ok(record) = record else { continue };
                for a in record.attributes() {
                    let _ = (a.file_name().map(|n| n.to_string_lossy()), a.standard_info());
                    let _ = (a.resident().map(<[u8]>::len), a.reparse_tag());
                    if let Some(nr) = a.non_resident() {
                        let _ = (nr.data_size(), nr.allocated_size(), nr.runs().count());
                    }
                }
            }
        }
    }
    assert!(opened > 500, "only {opened} images survived: the test is not reaching the parser");
}
