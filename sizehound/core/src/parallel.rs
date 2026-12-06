//! Small helpers for splitting work over threads.

use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Threads to use for CPU-bound work.
pub(crate) fn cpu_threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// Runs `work` on every item and returns the results in the same order.
///
/// Threads take the next item when they finish the last one, so a few slow
/// items (one huge file among many small ones) do not leave the rest idle.
pub(crate) fn map<T: Sync, R: Send>(
    items: &[T],
    threads: usize,
    work: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let threads = threads.clamp(1, items.len().max(1));
    let run = || {
        let mut out = Vec::new();
        while let Some((i, item)) = {
            let i = next.fetch_add(1, Ordering::Relaxed);
            items.get(i).map(|item| (i, item))
        } {
            out.push((i, work(item)));
        }
        out
    };
    let mut indexed = if threads == 1 {
        run()
    } else {
        std::thread::scope(|s| {
            let handles: Vec<_> = (0..threads).map(|_| s.spawn(run)).collect();
            handles.into_iter().flat_map(|h| h.join().expect("worker panicked")).collect()
        })
    };
    indexed.sort_unstable_by_key(|&(i, _)| i);
    indexed.into_iter().map(|(_, r)| r).collect()
}

/// Splits `0..len` into ranges of at most `size`.
pub(crate) fn split(len: u32, size: u32) -> Vec<Range<u32>> {
    (0..len.div_ceil(size)).map(|i| i * size..len.min((i + 1).saturating_mul(size))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_keeps_order() {
        let items: Vec<u32> = (0..1000).collect();
        for threads in [1, 3, 64] {
            assert_eq!(
                map(&items, threads, |x| x * 2),
                items.iter().map(|x| x * 2).collect::<Vec<_>>()
            );
        }
        assert_eq!(map(&[] as &[u32], 8, |x| *x), []);
    }

    #[test]
    fn split_covers_everything() {
        assert_eq!(split(10, 4), [0..4, 4..8, 8..10]);
        assert_eq!(split(8, 4), [0..4, 4..8]);
        assert!(split(0, 4).is_empty());
    }
}
