# Contributing

Bug reports, fixes, features, better explanations and questions are all welcome. If you are new to
Rust or to open source, this is a fine place for a first pull request.

## Get going

You need [Rust](https://rustup.rs) 1.88 or newer. Nothing else.

```sh
git clone https://github.com/vo1dfull/rust-systems-lab
cd rust-systems-lab
cargo test --workspace
cargo run --release -p sizehound -- .
```

On Windows, if cloning fails with "Filename too long", clone into a folder with a short path.

You do not need Windows, an NTFS drive or administrator rights to work on the NTFS parser. This makes
an image to try things on:

```sh
cargo run -p sizehound-ntfs --example make_image -- sample.img
cargo run -p sizehound -- deleted sample.img
```

## Find something to do

- [Good first issues](https://github.com/vo1dfull/rust-systems-lab/labels/good%20first%20issue) say
  which files to touch and how to tell that you are done.
- Something annoyed you while using a tool here? That is a good issue too.
- For anything large, open an issue before writing it, so you do not spend a weekend on something
  that does not fit.

## Where things are

| To change | Look in |
|-----------|---------|
| which extensions count as video, code and so on | `sizehound/core/src/kinds.rs` |
| the search language | `sizehound/core/src/search.rs` |
| how directories are listed | `sizehound/core/src/scan/list_windows.rs`, `list_unix.rs` |
| how the NTFS file table is decoded | `sizehound/ntfs/src/` |
| commands and options | `sizehound/cli/src/args.rs`, `commands.rs` |
| what is printed | `sizehound/cli/src/output.rs` |
| keys and behaviour of the browser | `sizehound/cli/src/tui/app.rs` |
| how the browser looks | `sizehound/cli/src/tui/view.rs`, `map.rs` |

[architecture.md](sizehound/docs/architecture.md) explains how these fit together, and
[learn.md](sizehound/docs/learn.md) is a guided tour with exercises.

## Before you open a pull request

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

CI runs the same on Linux, Windows and macOS. It also compares the parser with real volumes written
by Windows and by `ntfs-3g`, which you cannot easily do at home, so let it do that for you.

If you changed how the browser looks, redraw the pictures in the README:

```sh
cargo run --release -p sizehound --example screenshot -- sizehound/docs/img
```

## What gets merged

- **One thing per pull request.** Small ones are reviewed sooner.
- **Behaviour comes with a test.** A bug fix starts with a test that fails.
- **Speed claims come with numbers.** Say what you measured, on what, and how. The
  [benchmark workflow](.github/workflows/bench.yml) shows one way.
- **sizehound never writes to the disk it looks at.** Features that delete, move or repair files will
  not be merged, however handy they are.
- **Data from a disk is hostile.** No indexing with a number read from disk, no unbounded loops or
  allocations. Use the helpers in `sizehound/ntfs/src/bytes.rs`.
- **New dependencies need a reason.** `sizehound-ntfs` has none and stays that way.
- **`unsafe` needs a `SAFETY` comment** that says why it is sound. Clippy enforces this.

Comments should say why, not what. Commit messages start with the area, like
`core: count sparse files correctly`.

AI-written code is fine if you understand it, have tested it and can answer questions about it.

## Adding another project to the lab

Make a folder for it at the top level, add its crates to `members` in `Cargo.toml`, give it a README,
and add a row to the table in the [main README](README.md). CI picks it up from there.

## Being decent

Be kind, assume good intentions and criticise code rather than people. Comments that do not manage
that are removed, and so are people who keep it up.
