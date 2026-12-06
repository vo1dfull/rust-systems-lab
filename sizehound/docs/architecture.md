# Architecture

sizehound is three crates, each usable without the ones after it:

```text
sizehound-ntfs   bytes on disk  ->  records, names, sizes     no dependencies, no unsafe
      |
sizehound-core   a path         ->  a tree you can query      scanners, search, duplicates
      |
sizehound        a tree         ->  text, JSON or a screen    command line, interactive browser
```

## From path to tree

```text
             +-- mft.rs    read the raw file table ----+
scan(path) --+                                         +-->  Vec<Batch>  -->  Tree::build
             +-- walk.rs   list directories -----------+
```

Both scanners produce the same thing: for each thread, a `Batch` of entries in no particular order.
An entry knows its own key and its parent's key. `Tree::build` does not care who made them.

That boundary is also what makes the scanners testable. They share no code below the tree, so
`sizehound verify` can run both on the same drive and compare every file. CI does this on volumes
written by Windows and by `ntfs-3g`.

`Backend::Auto` picks the file table only when you scan a whole NTFS drive and have the rights for
it. To size a single folder, reading the entire table is usually a bad trade.

## The tree

A full drive has millions of files, so the layout in [`tree.rs`](../core/src/tree.rs) matters more
than anything else in the program.

**One `Vec` of 32-byte nodes.** Nodes refer to each other by `u32` index instead of by pointer. There
are no allocations per file, and two nodes fit in a cache line.

**Breadth-first order.** All children of a directory sit next to each other, so a directory needs
only a start and a count. Parents always come before their children, which makes adding up sizes one
loop from back to front:

```rust
for i in (1..nodes.len()).rev() {
    nodes[parent_of(i)].size += nodes[i].size;
}
```

By the time a directory is added to its parent, everything inside it has already been added to the
directory. There is no recursion, so a hostile image with a million nested directories cannot
overflow the stack.

**All names in one buffer**, in the same order, separated by zero bytes. Searching every name on the
disk is then a scan over one block of memory.

To get there, entries are grouped by parent with a counting sort, which is linear and needs no
hashing.

## Listing directories in parallel

Directory trees are lopsided, so splitting the work up front leaves most threads idle. In
[`pool.rs`](../core/src/scan/pool.rs) each worker has a private stack, and gives away half of it only
when another worker is waiting. It gives away the oldest half, because directories near the root
tend to hide the most work.

On Windows, [`list_windows.rs`](../core/src/scan/list_windows.rs) asks the kernel for names, sizes,
disk usage, timestamps and file ids for a whole batch of files per call. The standard library cannot
report disk usage, and asking for each file separately would mean opening every one of them. The one
exception is programs that Windows has compressed, which a listing claims use no space at all. Those
are looked up one by one.

## Search

There is no index to build or keep fresh. A query's longest plain word is searched for directly in
the names buffer, split over all cores, and the position of each hit is mapped back to its node by
binary search. Filters like `size:` and `ext:` then run only on the hits. The browser repeats the
whole search on every key press.

## Duplicates

[`dupes.rs`](../core/src/dupes.rs) reads as little as it can:

1. Group by size. A file with a unique size has no duplicate, and the sizes are already in memory.
2. Hash only the first and last 16 KiB of what is left.
3. Hash the survivors completely with BLAKE3.

Hard links are skipped, because deleting one frees nothing. Files that exist only in the cloud are
skipped too, because reading them would download them.

## The browser

[`app.rs`](../cli/src/tui/app.rs) holds the state and turns key presses into state changes. It knows
nothing about terminals. [`view.rs`](../cli/src/tui/view.rs) draws that state, and
[`map.rs`](../cli/src/tui/map.rs) paints the treemap with half-block characters, which gives two
pixels per cell. Tests can therefore press keys and look at the resulting screen without a terminal.

## Rules

- **Never write to the disk being looked at.** There is no delete key, on purpose. `o` opens the
  file's folder in your file manager, where you can act on it.
- **Treat all input as hostile.** That covers disk images and file names alike. Names are escaped
  before they are printed, so a file cannot send control codes to your terminal.
- **`unsafe` only at the edge of the operating system.** The parser forbids it. The Windows lister
  has three blocks, and each says why it is sound. CI rejects one without an explanation.
- **Count what is really used.** Space on disk is the headline number, hard links count once, and
  links are never followed.

## What is not here

- **No background service and no saved index.** Every run reads the disk as it is now.
- **No file recovery.** `deleted` lists what the table remembers. It does not restore contents.
- **No ReFS, ext4 or APFS parser.** Those are walked. A new parser would fit next to `mft.rs` and
  only has to produce batches.
