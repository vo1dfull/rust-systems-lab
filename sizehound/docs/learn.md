# Learn systems programming from this code

This is a route through sizehound for someone who knows a little Rust and wants to understand how a
fast low-level tool works. Each stop has something to read, something to try, and a way to check
yourself. Do them in order. Reading without changing anything teaches very little, so break things.

You need [Rust](https://rustup.rs) and this repository:

```sh
cargo test --workspace
cargo run --release -p sizehound -- .
```

`git checkout .` undoes any experiment. Commit work you want to keep first.

## 1. Bytes, slices and `Option`

**Read:** [`bytes.rs`](../ntfs/src/bytes.rs), then [`runs.rs`](../ntfs/src/runs.rs).

`bytes.rs` is tiny, and it is the reason the parser cannot crash. Every read returns an `Option`, and
the `?` operator turns "this offset is nonsense" into an early return. `runs.rs` builds an iterator on
top of it that borrows its input instead of copying it. That is what the `'a` in `Runs<'a>` means.

**Try:**

- Decode `31 04 00 10 00 11 02 08 00` on paper, with the help of [ntfs.md](ntfs.md#5-where-the-contents-are).
  Then add it as a test in `runs.rs` and see whether you were right.
- Write `fn encode(runs: &[Run]) -> Vec<u8>`, the reverse of `Runs`. Test that decoding what you
  encoded gives back the same runs, including holes and runs that jump backwards.

## 2. Parsing a real format

**Read:** [ntfs.md](ntfs.md) next to a hex dump of `sample.img`, then
[`boot.rs`](../ntfs/src/boot.rs) and [`record.rs`](../ntfs/src/record.rs).

**Try:**

- Find `todo.txt` in the hex dump. Which record is it in? Where are its contents?
- In `Record::parse`, delete the line `apply_fixup(data)?;` and run `cargo test --workspace`. Most
  tests still pass. Which ones fail, and why is it dangerous that the others do not?
- `$STANDARD_INFORMATION` starts with the creation time, 8 bytes before the modification time. Add a
  `created` field to `StandardInfo`, teach [`testing.rs`](../ntfs/src/testing.rs) to write it, and
  test it.

## 3. Memory layout

**Read:** [`tree.rs`](../core/src/tree.rs), starting with the comment at the top.

Most programs would give each directory a `Vec` of children and each file a `String`. With millions
of files that is millions of allocations scattered over memory. Here it is three flat arrays.

**Try:**

- What is `size_of::<Node>()`? Predict it from the fields, then print it in a test. Now add one more
  `u32` field. Why does it grow by 8 bytes rather than 4?
- `roll_up` walks the array backwards. Make it walk forwards and run the tests. Explain the failure
  in one sentence.
- Write `Tree::deepest(&self) -> NodeId`, which finds the most deeply nested file, in a single pass
  and without recursion. Breadth-first order makes this very short.

## 4. Threads

**Read:** [`parallel.rs`](../core/src/parallel.rs), which is the simple case: the list of work is
known in advance. Then [`pool.rs`](../core/src/scan/pool.rs), where every job can create more jobs,
and [`walk.rs`](../core/src/scan/walk.rs), which uses it.

The hard question in `pool.rs` is not how to share the work. It is how each thread knows that
everyone is finished.

**Try:**

- In `wake_all`, delete `drop(self.lock());`. It looks useless: it takes a lock and lets go of it
  again. Run this test a dozen times or so:

  ```sh
  cargo test -p sizehound-core --lib pool::tests::stops
  ```

  Sooner or later it hangs. When this guide was written it took three runs. Stop it with Ctrl-C and
  write down, step by step, what the two threads did.
- A worker gives away the *oldest* half of its stack. Change it to the newest half and time a scan of
  a large folder with [hyperfine](https://github.com/sharkdp/hyperfine). Does it matter on your
  machine? Measuring and finding nothing is a result too.
- Why is `Ordering::Relaxed` enough for `waiting`, while `pending` uses `AcqRel`?

## 5. Talking to the operating system

**Read:** [`list_unix.rs`](../core/src/scan/list_unix.rs), then
[`list_windows.rs`](../core/src/scan/list_windows.rs), which contains all the `unsafe` code in the
project.

**Try:**

- For each `SAFETY` comment, list what would go wrong if one of its claims were false.
- Count the system calls of a scan. On Linux: `strace -fc sizehound top . -n 0`. On Windows, use
  [Process Monitor](https://learn.microsoft.com/sysinternals/downloads/procmon). How many are there
  per directory?
- Run `sizehound verify` on a drive, from an administrator terminal. It compares the two scanners.
  Can you explain every difference it reports?

## 6. Search

**Read:** [`search.rs`](../core/src/search.rs).

**Try:**

- Add an `is:empty` filter that matches files of size zero. This touches parsing, matching, the help
  text and the tests, and is about the size of a typical first contribution.
- Why are the words of a query sorted by length? Construct a query where that helps a lot.

## 7. The interface

**Read:** [`app.rs`](../cli/src/tui/app.rs), then [`view.rs`](../cli/src/tui/view.rs).

**Try:**

- Add a key that jumps straight back to the top directory. Write the test first. The existing ones
  show how to press keys without a terminal.

## Can you explain these?

If you can answer these without looking, you understand the project. They are also the kind of
question that comes up in interviews.

1. Why can reading one table be faster than asking for a list of files? When is it slower?
2. What is the difference between a file's size and its size on disk? Name three reasons for it.
3. How does sizehound count a file that has five names?
4. What stops a malicious disk image from crashing the program, hanging it, or using up all memory?
5. Why does the tree use indexes instead of `Box`, `Rc` or references?
6. How do the worker threads know when to stop?
7. How would you prove that the file table parser is right?
8. Why must a program that prints file names be careful about what is in them?

## Next

Pick something from the
[good first issues](https://github.com/vo1dfull/rust-systems-lab/labels/good%20first%20issue), or
read [CONTRIBUTING.md](../../CONTRIBUTING.md) and fix whatever annoyed you along the way.
