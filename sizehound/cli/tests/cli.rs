//! Runs the real binary and checks what it prints and how it exits.

use serde_json::Value;
use sizehound_ntfs::ROOT_RECORD;
use sizehound_ntfs::testing::{FileSpec, ImageBuilder};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn run(args: &[&str], path: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sizehound")).args(args).arg(path).output().unwrap()
}

fn json(output: &Output) -> Value {
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn sample() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir(tmp.path().join("sub")).unwrap();
    fs::write(tmp.path().join("big.mkv"), vec![1; 400_000]).unwrap();
    fs::write(tmp.path().join("sub/copy.mkv"), vec![1; 400_000]).unwrap();
    fs::write(tmp.path().join("note.txt"), "hello").unwrap();
    tmp
}

#[test]
fn top_lists_the_largest_first() {
    let tmp = sample();
    let rows = json(&run(&["top", "--json"], tmp.path()));
    let sizes: Vec<_> = rows.as_array().unwrap().iter().map(|r| r["size"].as_u64()).collect();
    assert_eq!(sizes, [Some(400_000), Some(400_000), Some(5)]);

    let dirs = json(&run(&["top", "--dirs", "--json"], tmp.path()));
    assert_eq!(dirs.as_array().unwrap().len(), 1);
    assert!(Path::new(dirs[0]["path"].as_str().unwrap()).is_dir());
}

#[test]
fn paths_start_the_way_the_user_wrote_them() {
    let tmp = sample();
    let listed = |path: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sizehound"));
        let output = command.current_dir(tmp.path()).args(["find", "copy", "--in", path]).output();
        let text = String::from_utf8(output.unwrap().stdout).unwrap();
        text.lines().next().unwrap().split_whitespace().last().unwrap().to_owned()
    };
    let path = |parts: &[&str]| parts.join(std::path::MAIN_SEPARATOR_STR);
    assert_eq!(listed("."), path(&["sub", "copy.mkv"]));
    assert_eq!(listed("sub"), path(&["sub", "copy.mkv"]));
    let absolute = tmp.path().join("sub");
    assert_eq!(listed(absolute.to_str().unwrap()), absolute.join("copy.mkv").to_str().unwrap());
}

#[test]
fn find_behaves_like_grep() {
    let tmp = sample();
    let hit = run(&["find", "NOTE", "--in"], tmp.path());
    assert!(hit.status.success());
    let text = String::from_utf8(hit.stdout).unwrap();
    assert!(text.contains("note.txt") && text.contains("1 match ("), "{text}");
    assert_eq!(run(&["find", "absent", "--in"], tmp.path()).status.code(), Some(1));

    let bad = run(&["find", "size:>lots", "--in"], tmp.path());
    assert_eq!(bad.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("size:>100mb"));
}

#[test]
fn dupes_and_types() {
    let tmp = sample();
    let report = json(&run(&["dupes", "--min-size", "1k", "--json"], tmp.path()));
    assert_eq!(report["groups"].as_array().unwrap().len(), 1);
    assert_eq!(report["groups"][0]["files"].as_array().unwrap().len(), 2);

    let types = json(&run(&["types", "--json"], tmp.path()));
    assert_eq!(types[0]["extension"], "mkv");
    assert_eq!(types[0]["kind"], "video");
}

#[test]
fn images_are_detected_and_deleted_files_listed() {
    let mut b = ImageBuilder::new();
    let file = |size| FileSpec { size, allocated: 8192, ..FileSpec::default() };
    b.file(ROOT_RECORD, "kept.bin", file(5000));
    let gone = b.file(ROOT_RECORD, "gone.bin", file(6000));
    b.delete(gone);
    let tmp = tempfile::tempdir().unwrap();
    let image = tmp.path().join("disk.img");
    fs::write(&image, b.build()).unwrap();

    let rows = json(&run(&["top", "--json"], &image));
    let paths: Vec<_> = rows.as_array().unwrap().iter().map(|r| r["path"].to_string()).collect();
    assert!(paths.iter().any(|p| p.contains("kept.bin")));
    assert!(!paths.iter().any(|p| p.contains("gone.bin")));

    let deleted = json(&run(&["deleted", "--json"], &image));
    assert_eq!((&deleted[0]["path"], &deleted[0]["size"]), (&"gone.bin".into(), &6000.into()));

    let dupes = run(&["dupes"], &image);
    assert_eq!(dupes.status.code(), Some(2));
}

#[test]
fn problems_are_reported_without_a_backtrace() {
    let missing = run(&["top"], Path::new("no/such/place"));
    assert_eq!(missing.status.code(), Some(2));
    let text = String::from_utf8_lossy(&missing.stderr).into_owned();
    assert!(text.starts_with("sizehound: cannot open"), "{text}");
    assert_eq!(text.lines().count(), 1);
}

#[test]
fn without_a_terminal_it_prints_a_listing() {
    let tmp = sample();
    let output = run(&[], tmp.path());
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("big.mkv"));
}
