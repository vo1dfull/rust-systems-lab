//! Writes a small NTFS image to experiment with. Works on every platform and
//! needs no special rights.
//!
//! ```text
//! cargo run -p sizehound-ntfs --example make_image -- sample.img
//! cargo run -p sizehound -- top sample.img
//! cargo run -p sizehound -- deleted sample.img
//! ```
//!
//! The image holds a file table and nothing else, so it cannot be mounted.

use sizehound_ntfs::ROOT_RECORD;
use sizehound_ntfs::testing::{FileSpec, ImageBuilder};

const MIB: u64 = 1 << 20;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("usage: make_image <file to create>")?;

    let file = |size: u64| FileSpec {
        size,
        allocated: size.next_multiple_of(4096),
        modified: 1_750_000_000,
        ..FileSpec::default()
    };
    let mut b = ImageBuilder::new();
    let films = b.dir(ROOT_RECORD, "films");
    let holiday = b.file(films, "holiday.mkv", file(900 * MIB));
    b.file(films, "wedding.mp4", file(700 * MIB));
    // A second name for the same file. It must not be counted twice.
    b.link(holiday, ROOT_RECORD, "holiday (link).mkv");

    let machines = b.dir(ROOT_RECORD, "machines");
    // Claims 64 GiB, uses 2 GiB.
    b.file(
        machines,
        "linux.vhdx",
        FileSpec { allocated: 2048 * MIB, sparse: true, ..file(65_536 * MIB) },
    );

    let notes = b.dir(ROOT_RECORD, "notes");
    let note = |size| FileSpec { resident: true, ..file(size) };
    b.file(notes, "todo.txt", note(120));
    let secret = b.file(notes, "secret.txt", note(40));
    let draft = b.file(notes, "draft.docx", file(3 * MIB));
    b.delete(secret);
    b.delete(draft);

    // Fails rather than overwriting something that is already there.
    use std::io::Write;
    std::fs::File::create_new(&path)?.write_all(&b.build())?;
    println!("wrote {path}");
    Ok(())
}
