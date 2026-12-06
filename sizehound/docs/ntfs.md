# How the NTFS file table works

This explains the on-disk structures that `sizehound-ntfs` reads, using real bytes you can
generate and look at yourself. No prior knowledge of filesystems is needed.

Make the sample image first. It works on every platform and needs no special rights:

```sh
cargo run -p sizehound-ntfs --example make_image -- sample.img
```

## The idea

Asking an operating system "what is on this disk?" normally means opening a directory, listing it,
opening each subdirectory, and so on. Every directory costs several trips into the kernel.

NTFS also keeps everything we want in one place. The **Master File Table**, or MFT, is a big array
with one fixed-size record per file or directory, usually 1024 bytes. A record holds the file's
name, its parent directory, its sizes and its timestamps. Read the array from front to back and
you know the whole disk without having opened a single directory.

The catch is that you have to decode it yourself, and that reading a raw drive needs administrator
rights.

## 1. The boot sector says where the table is

The first 512 bytes of the volume:

```text
00000000: eb52 904e 5446 5320 2020 2000 0208 0000  .R.NTFS    .....
00000020: 0000 0000 0000 0000 8800 0000 0000 0000  ................
00000030: 0400 0000 0000 0000 0000 0000 0000 0000  ................
00000040: f600 0000 0000 0000 efcd ab89 6745 2351  ............gE#Q
```

Multi-byte numbers are little endian: the smallest byte comes first, so `0002` in the dump is
`0x0200`.

| Offset | Bytes | Meaning |
|--------|-------|---------|
| `0x03` | `NTFS    ` | signature |
| `0x0B` | `00 02` | 512 bytes per sector |
| `0x0D` | `08` | 8 sectors per cluster, so a cluster is 4096 bytes |
| `0x28` | `88 00 …` | the volume is 136 sectors long |
| `0x30` | `04 00 …` | the MFT starts at cluster 4 |
| `0x40` | `F6` | record size |

The record size is a good example of how old formats squeeze numbers in. If the byte is positive it
counts clusters. If it is negative it is a power of two: `F6` is −10 as a signed byte, and 2¹⁰ is
1024.

Code: [`boot.rs`](../ntfs/src/boot.rs)

## 2. A record describes one file

Record *n* starts at `4 × 4096 + n × 1024`. The first 24 records are reserved for NTFS itself, so
the first directory in the sample is record 24, at `0xA000`:

```text
0000a000: 4649 4c45 3000 0300 0000 0000 0000 0000  FILE0...........
0000a010: 0100 0000 3800 0300 0801 0000 0004 0000  ....8...........
0000a020: 0000 0000 0000 0000 0000 0000 1800 0000  ................
0000a030: 2a00 0000 0000 0000 1000 0000 6000 0000  *...........`...
```

| Offset | Bytes | Meaning |
|--------|-------|---------|
| `0x00` | `FILE` | signature |
| `0x04` | `30 00`, `03 00` | the fixup array is at `0x30` and has 3 entries |
| `0x10` | `01 00` | sequence number 1 |
| `0x14` | `38 00` | the first attribute is at `0x38` |
| `0x16` | `03 00` | flags: bit 0 is "in use", bit 1 is "directory" |
| `0x18` | `08 01 00 00` | `0x108` bytes of the record are used |
| `0x20` | zeros | base record, only set for overflow records |

**Deleting a file clears the "in use" bit and little else.** The rest of the record stays until the
slot is needed again. That is the whole trick behind `sizehound deleted`.

**The sequence number goes up every time a slot is freed.** A reference to a file is a record number
plus the sequence number it had at the time. If the two no longer match, the slot has a new tenant.
That is how `deleted` avoids showing a file in a directory that merely moved into the same slot.

Code: [`Record`](../ntfs/src/record.rs), [`forensics.rs`](../core/src/forensics.rs)

## 3. Fixups catch half-finished writes

A record spans two 512-byte sectors, and a power cut can leave one new and one old. To detect that,
NTFS does something odd before writing. It takes the last two bytes of every 512-byte stride, saves
them in the fixup array, and puts a counter in their place. In the sample the counter is `2A 00`, at
`0x30`.

A reader has to check that every stride ends with the counter, then put the saved bytes back. If a
parser skips this, it works in simple tests and quietly corrupts two bytes in every 512. On a real
disk those bytes sometimes land in the middle of a name or a size.

Code: [`apply_fixup`](../ntfs/src/record.rs)

## 4. Attributes hold everything else

After the header comes a list of attributes, each with a type and a length. The list ends with
`FFFFFFFF`. These are the ones that matter here:

| Type | Name | What sizehound takes from it |
|------|------|------------------------------|
| `0x10` | `$STANDARD_INFORMATION` | modification time, flags such as hidden or compressed |
| `0x20` | `$ATTRIBUTE_LIST` | a sign that more attributes live in other records |
| `0x30` | `$FILE_NAME` | the name and the parent directory |
| `0x80` | `$DATA` | the contents, or where they are, and how big |
| `0xA0` | `$INDEX_ALLOCATION` | space used by a large directory's own listing |
| `0xC0` | `$REPARSE_POINT` | symlinks, junctions and cloud placeholders |

The name attribute of record 24:

```text
0000a090:                     3000 0000 6800 0000  ........0...h...
0000a0a0: 0000 1800 0000 0000 4c00 0000 1800 0000  ........L.......
0000a0b0: 0500 0000 0000 0500 0000 0000 0000 0000  ................
0000a0f0: 0501 6600 6900 6c00 6d00 7300 0000 0000  ..f.i.l.m.s.....
0000a100: ffff ffff 0000 0000 0000 0000 0000 0000  ................
```

Type `0x30`, `0x68` bytes long, with a value of `0x4C` bytes that starts `0x18` bytes in, at
`0xA0B0`. The value begins with the parent: record 5, sequence 5. **Record 5 is always the root
directory.** Then, at `0xA0F0`, come 5 UTF-16 characters: `films`.

So the table stores no paths, only parent links. Building full paths, and adding sizes up the tree,
is the reader's job. See [architecture.md](architecture.md) for how that is done quickly.

A file can have several names. Each hard link adds another `$FILE_NAME`, and long names may come
with a short alias like `PROGRA~1`, which is marked so that it can be ignored.

## 5. Where the contents are

Very small files are **resident**: the contents sit inside the record and use no cluster at all.

Anything bigger is **non-resident**, and the attribute holds a list of **runs**, each saying "this
many clusters, starting there". The encoding is compact. One header byte gives the widths of the two
numbers that follow:

```text
21 18 34 56 00
│  │  └──┴── start: 0x5634
│  └──────── length: 0x18 clusters
└─────────── 1 byte of length, 2 bytes of start
```

A zero byte ends the list. Each start is signed and relative to the previous one, so a file in many
pieces still needs only a few bytes per piece. A run with no start at all is a hole in a sparse file.
It reads as zeros and takes up no space, which is why a file has two sizes: the **logical size** you
see in a listing, and the **allocated size** it really uses.

Code: [`runs.rs`](../ntfs/src/runs.rs)

## 6. The table is a file too

Record 0 describes the MFT itself, and its `$DATA` runs say where the rest of the table is. A reader
therefore starts like this:

1. Read the boot sector to find record 0.
2. Read record 0 to find all the pieces of the table.
3. Read those pieces from front to back.

There is one more twist. On an old, full disk the table can be in so many pieces that the list of
pieces no longer fits in record 0. The rest then lives in other records, which are themselves in the
table. This is safe because NTFS keeps those records inside the part that is already mapped.

Any other file whose attributes do not fit is handled the same way. Its overflow records point back
to the base record, so sizehound collects the pieces while reading and joins them at the end.

Code: [`Volume::open`](../ntfs/src/volume.rs), [`join_partials`](../core/src/scan/mft.rs)

## Things that trip up parsers

- **`$BadClus` claims to be as large as the disk.** It is a sparse stream that marks bad clusters.
- **Compressed and sparse files keep their real usage in a different field** from normal files.
- **Directories can be made to contain themselves** in a damaged or malicious image. Walking parent
  links without a limit then never ends.
- **Every length and offset can be a lie.** All reads go through helpers that return `None` when
  they would leave the buffer ([`bytes.rs`](../ntfs/src/bytes.rs)), and the tests feed the parser
  thousands of randomly damaged images to check that it never panics.

## Further reading

- [The Linux-NTFS documentation](https://flatcap.github.io/linux-ntfs/ntfs/), the most complete
  public description of the format
- [Microsoft: Master File Table](https://learn.microsoft.com/en-us/windows/win32/fileio/master-file-table)
