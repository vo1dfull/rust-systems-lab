# sizehound

Find out what is eating your disk, fast.

![The browser: a folder list on the left, a treemap on the right](docs/img/browse.svg)

*Drawn by the real interface from made-up files.*

- **Browse** a whole drive as a list and a treemap, coloured by kind of file.
- **Search** everything that was scanned, by name, size, age or kind, with results on every key press.
- **Find duplicates** while reading as little of the disk as possible.
- **See deleted files** that the NTFS file table still remembers.
- **Trust the numbers.** Hard links count once, sparse and compressed files count what they really
  use, and files that live only in the cloud count as nothing and are never downloaded.

It is one program of about 2 MB for Windows, Linux and macOS. There is no background service and no
index to maintain. **It never changes or deletes anything**, and there is no option that does.

## Install

Download it, unpack it and run `sizehound` from a terminal. There is nothing to install.

| System | Download |
|--------|----------|
| Windows | [most PCs](https://github.com/vo1dfull/rust-systems-lab/releases/latest/download/sizehound-x86_64-pc-windows-msvc.zip), [ARM](https://github.com/vo1dfull/rust-systems-lab/releases/latest/download/sizehound-aarch64-pc-windows-msvc.zip) |
| macOS | [Apple silicon](https://github.com/vo1dfull/rust-systems-lab/releases/latest/download/sizehound-aarch64-apple-darwin.tar.gz), [Intel](https://github.com/vo1dfull/rust-systems-lab/releases/latest/download/sizehound-x86_64-apple-darwin.tar.gz) |
| Linux | [x86-64](https://github.com/vo1dfull/rust-systems-lab/releases/latest/download/sizehound-x86_64-unknown-linux-musl.tar.gz) |

The programs are not signed, so Windows and macOS may warn you about them. The
[release page](https://github.com/vo1dfull/rust-systems-lab/releases/latest) has checksums.

Or build it yourself with [Rust](https://rustup.rs) 1.88 or newer:

```sh
cargo install --git https://github.com/vo1dfull/rust-systems-lab sizehound
```

## Use

```sh
sizehound                      # browse the current folder
sizehound C:\                  # browse a drive
sizehound top ~ -n 10          # the ten largest files
sizehound top --dirs ~         # the largest directories
sizehound types ~              # space by file extension
sizehound find "kind:video size:>1gb older:1y" --in D:\
sizehound dupes ~/Pictures     # identical files
sizehound deleted disk.img     # deleted files, from an NTFS image or drive
```

**On Windows, run it from an administrator terminal on a whole drive.** It can then read the file
table directly instead of listing every folder, and it can also see folders that are hidden from
normal users. Without administrator rights it falls back to listing folders.

Every command except `verify` can print JSON with `--json`. When the output is piped, `sizehound`
without a command prints a plain list. `find` exits with status 1 when nothing matches, like `grep`.

In the browser, press <kbd>?</kbd> for all keys. The important ones are the arrow keys,
<kbd>/</kbd> to search, <kbd>s</kbd> to sort, <kbd>o</kbd> to show a file in your file manager, and
<kbd>q</kbd> to quit.

### Searching

![Searching for large videos](docs/img/search.svg)

Words must all match, and case is ignored. The same language works in `find` and in the browser.

| Write | To find |
|-------|---------|
| `report` | names containing "report" |
| `*.iso`, `img_????.jpg` | whole names, with wildcards |
| `ext:mp4,mkv` | any of these extensions |
| `kind:video` | video, image, audio, document, archive, code, program, data or other |
| `size:>1gb`, `size:<4k` | by space used on disk |
| `older:1y`, `newer:2d` | by last change, in `h`, `d`, `w` or `y` |
| `is:dir`, `is:file` | only directories, only files |
| `re:^v\d+$` | a regular expression |

### Duplicates

```text
$ sizehound dupes .
 12.2 MiB reclaimable: 3 copies of 6.10 MiB
  2026-12-06  backup/beach.raw
  2026-12-06  backup/old phone/beach (1).raw
  2026-12-06  photos/2019/beach.raw
```

Files smaller than 1 MiB are ignored unless you lower `--min-size`.

## Is it right?

Two scanners that share no code look at the same drive. One asks the operating system, the other
decodes raw disk structures. `sizehound verify D:\` compares them file by file, so you can check
your own drive.

CI does the same on every change, on volumes full of awkward files: hard links, sparse and compressed
files, hidden streams, very long paths and names in several scripts.

| Volume | Files that agree | Missing | Wrong size |
|--------|-----------------:|--------:|-----------:|
| written by Windows | 3,067 | 0 | 0 |
| written by Linux (`ntfs-3g`) | 3,063 | 0 | 0 |

On each volume one more file agrees in size but not in space used. It has a hidden stream, which only
the file table can see. On Linux, CI also compares the totals of every directory in `/usr/share` with
`du`. In the run these numbers come from, all 16,028 were identical.

A real system drive is messier, because files change while it is being read. On one of GitHub's
Windows machines, 1,184,397 files agreed exactly. 85 had a different size or were found by only one
scanner: the ones that `verify` listed were NTFS's own files, logs and other files that Windows was busy
with. Another 28,997 agreed in size but not in space used, nearly all for the reason given under
[Limits](#limits).

The parser is also fed thousands of randomly damaged images, to check that it never crashes or hangs.

## How fast is it?

These are measurements, not promises. Your disk matters more than anything else.

**The first scan of a large Windows drive**, when nothing about it is in memory yet. This is the
system drive of GitHub's Windows machines, with 1.2 million files:

| | Time |
|---|---:|
| reading the file table, as administrator | 12 to 18 s on three machines |
| listing directories | 269 to 461 s on four machines |

**When the operating system already has everything in memory**, the file table has little
advantage, and dua is as fast or faster. These are GitHub's machines again:

| | `/usr` on Linux, 569,000 files | `C:\` on Windows, 1.2 million files |
|---|---:|---:|
| [dua](https://github.com/Byron/dua-cli) | 0.44 s | 5.7 s |
| **sizehound**, listing directories | **0.47 s** | **8.7 s** |
| **sizehound**, file table | | **8.4 s** |
| [dust](https://github.com/bootandy/dust) | 0.75 s | 27.4 s |
| `du` | 2.06 s | |

dua only adds up sizes here. sizehound also keeps every name, so that you can browse and search.

For `C:\Windows` alone, `robocopy` in list mode took 1.3 s, sizehound 3.4 s and `dir /s` 6.0 s.
[Making that faster](https://github.com/vo1dfull/rust-systems-lab/issues/9) is an open issue.

**On a small drive the file table is not worth it.** For a USB drive with 29,000 files, listing
directories took 0.02 s once they were in memory, and reading the table took 0.2 to 0.3 s.

**Searching** a drive with a million files on a 16-thread laptop takes 1 to 3 ms for a word or a size,
and about 45 ms for a wildcard, which has to look at every name. The tree takes up 67 MB for those
million files.

The [benchmark workflow](../.github/workflows/bench.yml) has the exact commands.

## How it works

NTFS keeps one record per file in a single table. Reading that table from front to back gives every
name and size on the drive without opening a single folder.

- [How the NTFS file table works](docs/ntfs.md), byte by byte, with an image you can generate
- [Architecture](docs/architecture.md): how millions of files fit in a compact tree, and how threads
  share work
- [Learn systems programming from this code](docs/learn.md): a guided tour with exercises

The parser is a [crate of its own](ntfs/) without dependencies or `unsafe`, in case you need one.

## Limits

- The file table is only used for whole NTFS drives. Folders, other filesystems and network drives
  are scanned by listing directories, which is the normal way on Linux and macOS.
- Without the file table, some compressed Windows system files are counted too large. When a file with
  several names is compressed, Windows updates only one of its directory entries, and checking the
  others would mean opening every file. On the 120 GiB system drive above, this added 2.4 GiB.
- Images must start at the NTFS partition. Images of a whole disk with a partition table are not
  supported yet.
- `deleted` lists what the table remembers. It does not recover contents.
- Nothing updates while you browse. Press <kbd>r</kbd> to scan again.

## Contributing

See [CONTRIBUTING.md](../CONTRIBUTING.md). The
[good first issues](https://github.com/vo1dfull/rust-systems-lab/labels/good%20first%20issue) say
which files to touch.

[MIT License](../LICENSE)
