//! Scans of real directories and synthetic NTFS images.

use sizehound_core::compare::{Difference, compare};
use sizehound_core::dupes::{self, DupeOptions};
use sizehound_core::{
    Backend, Flags, NodeId, Progress, ScanError, ScanOptions, Tree, forensics, scan, scan_image,
};
use sizehound_ntfs::ROOT_RECORD;
use sizehound_ntfs::testing::{FileSpec, ImageBuilder};
use std::fs;
use std::path::Path;

fn walk(path: &Path) -> Tree {
    let options = ScanOptions { backend: Backend::Walk, ..ScanOptions::default() };
    scan(path, &options, &Progress::default()).unwrap().tree
}

fn image(builder: &ImageBuilder) -> Tree {
    let file = tempfile::NamedTempFile::new().unwrap();
    fs::write(file.path(), builder.build()).unwrap();
    scan_image(file.path(), &ScanOptions::default(), &Progress::default()).unwrap().tree
}

fn find(tree: &Tree, name: &str) -> NodeId {
    (0..tree.len() as NodeId).find(|&i| tree.name(i) == name.as_bytes()).expect(name)
}

fn file(size: u64) -> FileSpec {
    FileSpec { size, allocated: size.next_multiple_of(4096), ..FileSpec::default() }
}

#[test]
fn walks_a_real_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for dir in 0..40 {
        let dir = root.join(format!("dir{dir}/nested/deeper"));
        fs::create_dir_all(&dir).unwrap();
        for i in 0..25 {
            fs::write(dir.join(format!("file{i}.bin")), vec![b'x'; i * 100]).unwrap();
        }
    }
    fs::write(root.join("Ünïcödé 🦀.txt"), "hi").unwrap();

    let progress = Progress::default();
    let options = ScanOptions { backend: Backend::Walk, ..ScanOptions::default() };
    let result = scan(root, &options, &progress).unwrap();
    let tree = &result.tree;
    assert_eq!(tree.file_count(0), 40 * 25 + 1);
    assert_eq!(tree.dir_count(0), 40 * 3);
    assert_eq!(tree.size(0), 40 * (0..25).map(|i| i * 100).sum::<u64>() + 2);
    assert_eq!(progress.entries(), tree.len() as u64 - 1);
    assert_eq!((result.error_count, tree.orphans()), (0, 0));

    // Paths must lead back to the real files, whatever characters they have.
    for id in 1..tree.len() as NodeId {
        let meta = fs::symlink_metadata(tree.path(id)).unwrap();
        assert_eq!(meta.is_dir(), tree.is_dir(id));
        if meta.is_file() {
            assert_eq!(meta.len(), tree.size(id));
        }
    }
}

#[test]
fn thread_count_does_not_change_the_result() {
    let tmp = tempfile::tempdir().unwrap();
    for i in 0..60 {
        let dir = tmp.path().join(format!("a{}/b{}", i % 7, i % 5));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{i}")), vec![0; i]).unwrap();
    }
    let with = |threads| {
        let options = ScanOptions {
            backend: Backend::Walk,
            threads: Some(threads),
            ..ScanOptions::default()
        };
        scan(tmp.path(), &options, &Progress::default()).unwrap().tree
    };
    let one = with(1);
    for threads in [2, 16] {
        let result = compare(&one, &with(threads));
        assert_eq!((result.matching, result.differences), (60, vec![]));
    }
}

#[test]
fn hard_links_are_counted_once() {
    let tmp = tempfile::tempdir().unwrap();
    let original = tmp.path().join("original");
    fs::write(&original, vec![1; 100_000]).unwrap();
    fs::create_dir(tmp.path().join("sub")).unwrap();
    fs::hard_link(&original, tmp.path().join("sub/link")).unwrap();

    let tree = walk(tmp.path());
    assert_eq!(tree.file_count(0), 2);
    assert_eq!(tree.size(0), 100_000);
    let flagged =
        (0..tree.len() as NodeId).filter(|&i| tree.flags(i).contains(Flags::HARD_LINK)).count();
    assert_eq!(flagged, 1);
}

#[cfg(unix)]
#[test]
fn symlinks_are_not_followed() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir(tmp.path().join("dir")).unwrap();
    fs::write(tmp.path().join("dir/file"), "data").unwrap();
    std::os::unix::fs::symlink(tmp.path(), tmp.path().join("dir/loop")).unwrap();
    let tree = walk(tmp.path());
    assert_eq!(tree.len(), 4);
    let link = find(&tree, "loop");
    assert!(tree.flags(link).contains(Flags::LINK) && !tree.is_dir(link));
}

#[cfg(windows)]
#[test]
fn junctions_are_not_followed() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("dir");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("file"), "data").unwrap();
    let made = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .args([dir.join("loop"), tmp.path().to_owned()])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let tree = walk(tmp.path());
    assert_eq!(tree.len(), 4);
    let link = find(&tree, "loop");
    assert!(tree.flags(link).contains(Flags::LINK) && !tree.is_dir(link));
}

#[cfg(windows)]
#[test]
fn programs_compressed_by_windows_are_not_free() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("program.exe");
    fs::write(&path, b"easy to compress ".repeat(100_000)).unwrap();
    let mut compact = std::process::Command::new("compact");
    let done = compact.args(["/c", "/exe:xpress4k"]).arg(&path).output().unwrap();
    if !done.status.success() {
        return; // not NTFS
    }
    let tree = walk(tmp.path());
    let file = find(&tree, "program.exe");
    assert_eq!(tree.size(file), 1_700_000);
    assert!((1..1_000_000).contains(&tree.alloc(file)), "{} bytes", tree.alloc(file));
}

#[test]
fn bad_starting_points_are_errors() {
    let options = ScanOptions::default();
    let missing = scan(Path::new("no/such/dir"), &options, &Progress::default());
    assert!(matches!(missing, Err(ScanError::Root(..))));

    let file = tempfile::NamedTempFile::new().unwrap();
    assert!(scan(file.path(), &options, &Progress::default()).is_err());
    assert!(scan_image(file.path(), &options, &Progress::default()).is_err());
}

#[test]
fn a_cancelled_scan_says_so() {
    let progress = Progress::default();
    progress.cancel();
    let options = ScanOptions { backend: Backend::Walk, ..ScanOptions::default() };
    assert!(matches!(scan(Path::new("."), &options, &progress), Err(ScanError::Cancelled)));
}

#[test]
fn reads_an_ntfs_image() {
    let mut b = ImageBuilder::new();
    let users = b.dir(ROOT_RECORD, "Users");
    let me = b.dir(users, "me");
    let big = b.file(me, "big.iso", file(10_000_000));
    b.dos_alias(big, "BIG~1.ISO");
    b.file(me, "tiny.txt", FileSpec { size: 13, resident: true, ..FileSpec::default() });
    b.file(
        me,
        "sparse.vhd",
        FileSpec { size: 1 << 40, allocated: 8192, sparse: true, ..FileSpec::default() },
    );
    b.file(me, "streams", FileSpec { streams: vec![4096, 4096], ..file(100) });
    b.file(ROOT_RECORD, "spilled.db", FileSpec { spill: true, modified: 1_000_000, ..file(5000) });

    for (label, builder) in [("contiguous", b.clone()), ("fragmented", b.fragmented())] {
        let tree = image(&builder);
        let check = |name, size, alloc| {
            let id = find(&tree, name);
            assert_eq!((tree.size(id), tree.alloc(id)), (size, alloc), "{label}: {name}");
        };
        check("big.iso", 10_000_000, 10_002_432);
        check("tiny.txt", 13, 16);
        check("sparse.vhd", 1 << 40, 8192);
        check("streams", 100, 4096 * 3);
        check("spilled.db", 5000, 8192);
        assert_eq!(tree.mtime(find(&tree, "spilled.db")), 1_000_000);
        assert!((0..tree.len() as NodeId).all(|i| tree.name(i) != b"BIG~1.ISO"));
        let path = tree.path(find(&tree, "big.iso"));
        assert!(path.ends_with("Users/me/big.iso"), "{path:?}");
    }
}

#[test]
fn image_hard_links_and_reparse_points() {
    const JUNCTION: u32 = 0xA000_0003;
    const ONEDRIVE: u32 = 0x9000_601A;
    let reparse =
        |tag, size| FileSpec { size, flags: 0x400, reparse_tag: Some(tag), ..FileSpec::default() };
    let mut b = ImageBuilder::new();
    let dir = b.dir(ROOT_RECORD, "dir");
    let original = b.file(ROOT_RECORD, "original", file(8192));
    b.link(original, dir, "second name");
    b.file(ROOT_RECORD, "junction", reparse(JUNCTION, 0));
    b.file(ROOT_RECORD, "in-the-cloud", reparse(ONEDRIVE, 1 << 30));
    let tree = image(&b);

    let links = ["original", "second name"].map(|n| tree.flags(find(&tree, n)));
    assert_eq!(links.iter().filter(|f| f.contains(Flags::HARD_LINK)).count(), 1);
    assert!(tree.flags(find(&tree, "junction")).contains(Flags::LINK));
    assert!(tree.flags(find(&tree, "in-the-cloud")).contains(Flags::CLOUD));
    let mft = tree.alloc(find(&tree, "$MFT"));
    assert_eq!(tree.alloc(0), mft + 8192);
}

#[test]
fn comparison_spots_every_kind_of_difference() {
    let build = |changed: bool| {
        let mut b = ImageBuilder::new();
        let dir = b.dir(ROOT_RECORD, "dir");
        b.file(dir, "same", file(10));
        b.file(dir, "grown", file(if changed { 20 } else { 10 }));
        b.file(dir, if changed { "new" } else { "old" }, file(10));
        let allocated = if changed { 4096 } else { 8192 };
        b.file(dir, "compacted", FileSpec { allocated, ..file(10) });
        image(&b)
    };
    let (before, after) = (build(false), build(true));
    let result = compare(&before, &after);
    assert_eq!(result.matching, 2); // "same" and "$MFT"
    let at = |name| (find(&before, name), find(&after, name));
    let (grown, compacted) = (at("grown"), at("compacted"));
    let expected = [
        Difference::Size(grown.0, grown.1),
        Difference::OnlyInFirst(find(&before, "old")),
        Difference::Alloc(compacted.0, compacted.1),
        Difference::OnlyInSecond(find(&after, "new")),
    ];
    assert_eq!(result.differences, expected);
}

#[test]
fn deleted_files_are_listed_with_their_old_paths() {
    let mut b = ImageBuilder::new();
    let docs = b.dir(ROOT_RECORD, "docs");
    let gone = b.dir(docs, "gone");
    let reused = b.dir(docs, "reused");
    b.file(docs, "alive.txt", file(1));
    let in_live_dir = b.file(
        docs,
        "secret.txt",
        FileSpec { size: 20, resident: true, modified: 1_600_000_000, ..FileSpec::default() },
    );
    let in_dead_dir = b.file(gone, "photo.jpg", file(50_000));
    let in_lost_dir = b.file(reused, "lost.bin", file(10));
    for record in [in_live_dir, in_dead_dir, in_lost_dir, gone] {
        b.delete(record);
    }
    b.reuse(reused);

    let tmp = tempfile::NamedTempFile::new().unwrap();
    fs::write(tmp.path(), b.build()).unwrap();
    let found = forensics::deleted_files(tmp.path()).unwrap();
    let summary: Vec<_> = found.iter().map(|f| (f.path.as_str(), f.size, f.resident)).collect();
    assert_eq!(
        summary,
        [
            ("docs/gone/photo.jpg", 50_000, false),
            ("docs/secret.txt", 20, true),
            ("?/lost.bin", 10, false),
            ("docs/gone", 0, false),
        ]
    );
    assert_eq!(found[1].modified, 1_600_000_000);
}

#[test]
fn corrupted_images_never_panic() {
    let mut b = ImageBuilder::new();
    let mut parent = ROOT_RECORD;
    for i in 0..30 {
        parent = b.dir(parent, &format!("dir{i}"));
        let f = b.file(parent, &format!("file{i}"), FileSpec { spill: i % 3 == 0, ..file(i) });
        b.link(f, ROOT_RECORD, &format!("link{i}"));
        if i % 5 == 0 {
            b.delete(f);
        }
    }
    let original = b.fragmented().build();
    let tmp = tempfile::NamedTempFile::new().unwrap();

    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    for _ in 0..300 {
        let mut damaged = original.clone();
        for _ in 0..1 + random() % 40 {
            // Leave the boot sector and $MFT alone so the scan gets going.
            let at = 5 * 4096 + random() % (damaged.len() - 5 * 4096);
            damaged[at] = random() as u8;
        }
        fs::write(tmp.path(), &damaged).unwrap();
        if let Ok(scan) = scan_image(tmp.path(), &ScanOptions::default(), &Progress::default()) {
            for id in 0..scan.tree.len() as NodeId {
                let _ = scan.tree.path(id);
            }
        }
        let _ = forensics::deleted_files(tmp.path());
    }
}

#[test]
fn finds_duplicates_by_content() {
    let tmp = tempfile::tempdir().unwrap();
    let write = |name: &str, data: &[u8]| fs::write(tmp.path().join(name), data).unwrap();
    let mut big = vec![7u8; 200_000];
    write("big-1", &big);
    write("big-2", &big);
    write("big-3", &big);
    // Same size, same first and last 16 KiB, different middle: only reading
    // the whole file can tell.
    big[100_000] = 8;
    write("impostor", &big);
    write("small-1", b"hello");
    write("small-2", b"hello");
    write("small-3", b"world");
    write("unique", b"one of a kind");
    write("empty-1", b"");
    write("empty-2", b"");
    fs::hard_link(tmp.path().join("unique"), tmp.path().join("unique-link")).unwrap();

    let tree = walk(tmp.path());
    let report = dupes::find(&tree, &DupeOptions { min_size: 0, threads: Some(4) });
    let names: Vec<Vec<_>> = report
        .groups
        .iter()
        .map(|g| {
            let mut names: Vec<_> =
                g.files.iter().map(|&f| String::from_utf8_lossy(tree.name(f))).collect();
            names.sort();
            names
        })
        .collect();
    assert_eq!(names, [vec!["big-1", "big-2", "big-3"], vec!["small-1", "small-2"]]);
    assert_eq!(report.candidates, 7);
    assert_eq!(report.unreadable, 0);
    assert!(report.groups[0].reclaimable >= 400_000);

    let only_big = dupes::find(&tree, &DupeOptions { min_size: 1000, threads: None });
    assert_eq!(only_big.groups.len(), 1);
}

#[test]
fn files_that_changed_since_the_scan_are_not_reported() {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["a", "b"] {
        fs::write(tmp.path().join(name), [1; 5000]).unwrap();
    }
    let tree = walk(tmp.path());
    fs::write(tmp.path().join("b"), [1; 4999]).unwrap();
    let report = dupes::find(&tree, &DupeOptions { min_size: 0, threads: None });
    assert_eq!((report.groups.len(), report.unreadable), (0, 1));
}
