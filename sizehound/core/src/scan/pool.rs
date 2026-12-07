//! A work-sharing pool for jobs that discover more jobs.
//!
//! Directory trees are lopsided, so dividing the work up front does not work:
//! one thread ends up with `node_modules` and the rest go home early. Instead,
//! every worker keeps a private stack and only looks up when somebody is idle:
//!
//! * A worker pops from its own stack. No locks, and depth first, so the stack
//!   stays small.
//! * If any worker is waiting, a busy one donates the *oldest* half of its
//!   stack. Old entries are closest to the root and so hide the most work,
//!   which keeps donations rare.
//! * `pending` counts jobs that exist but are not finished. When it reaches
//!   zero there is nothing left anywhere, and everyone stops.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};

pub(super) struct Pool<J> {
    shared: Mutex<Vec<J>>,
    wake: Condvar,
    waiting: AtomicUsize,
    pending: AtomicUsize,
    /// A worker panicked, so `pending` will never reach zero.
    broken: AtomicBool,
}

impl<J: Send> Pool<J> {
    pub(super) fn new(first: J) -> Self {
        Pool {
            shared: Mutex::new(vec![first]),
            wake: Condvar::new(),
            waiting: AtomicUsize::new(0),
            pending: AtomicUsize::new(1),
            broken: AtomicBool::new(false),
        }
    }

    /// Runs jobs until none are left anywhere. Call it from every worker.
    ///
    /// `work` appends the jobs it discovers to the vector it is given, and
    /// must not remove any.
    pub(super) fn run(&self, mut work: impl FnMut(J, &mut Vec<J>)) {
        let _guard = PanicGuard(self);
        let mut local = Vec::new();
        while let Some(job) = local.pop().or_else(|| self.wait()) {
            let before = local.len();
            work(job, &mut local);

            // Count new jobs before retiring the one that produced them, so
            // `pending` cannot touch zero while there is still work. One out,
            // one in needs no bookkeeping at all.
            let discovered = local.len() - before;
            if discovered > 1 {
                self.pending.fetch_add(discovered - 1, Ordering::Relaxed);
            } else if discovered == 0 && self.pending.fetch_sub(1, Ordering::AcqRel) == 1 {
                self.wake_all();
            }

            if local.len() > 1 && self.waiting.load(Ordering::Relaxed) > 0 {
                let half = local.len() / 2;
                self.lock().extend(local.drain(..half));
                self.wake.notify_all();
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<J>> {
        // The queue is valid after any push or pop, so poisoning is harmless.
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wait(&self) -> Option<J> {
        let mut shared = self.lock();
        loop {
            if self.broken.load(Ordering::Acquire) {
                return None;
            }
            if let Some(job) = shared.pop() {
                return Some(job);
            }
            if self.pending.load(Ordering::Acquire) == 0 {
                return None;
            }
            self.waiting.fetch_add(1, Ordering::Relaxed);
            shared = self.wake.wait(shared).unwrap_or_else(|e| e.into_inner());
            self.waiting.fetch_sub(1, Ordering::Relaxed);
        }
    }

    fn wake_all(&self) {
        // Taking the lock first closes the gap between a waiter checking
        // `pending` and going to sleep; otherwise it could miss the wake-up.
        drop(self.lock());
        self.wake.notify_all();
    }
}

/// Releases the other workers if this one panics.
struct PanicGuard<'a, J: Send>(&'a Pool<J>);

impl<J: Send> Drop for PanicGuard<'_, J> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.broken.store(true, Ordering::Release);
            self.0.wake_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    /// Each job `n` spawns jobs `0..n`, which makes 2^n jobs in total.
    fn count(threads: usize, n: u32) -> u64 {
        let pool = Pool::new(n);
        let done = AtomicU64::new(0);
        std::thread::scope(|s| {
            for _ in 0..threads {
                s.spawn(|| {
                    pool.run(|n, out| {
                        done.fetch_add(1, Ordering::Relaxed);
                        out.extend(0..n);
                    })
                });
            }
        });
        done.into_inner()
    }

    #[test]
    fn every_job_runs_exactly_once() {
        for threads in [1, 2, 8, 32] {
            assert_eq!(count(threads, 14), 1 << 14, "{threads} threads");
        }
    }

    #[test]
    fn stops_when_workers_outnumber_jobs() {
        // The case most likely to expose a missed wake-up, so do it a lot.
        for _ in 0..1000 {
            assert_eq!(count(4, 1), 2);
        }
    }

    #[test]
    fn a_panicking_worker_does_not_strand_the_others() {
        let pool = Pool::new(10u32);
        let finished = std::thread::scope(|s| {
            let handles: Vec<_> = (0..4)
                .map(|_| {
                    s.spawn(|| {
                        pool.run(|n, out| {
                            assert_ne!(n, 3, "deliberate test panic");
                            out.extend(0..n);
                        })
                    })
                })
                .collect();
            handles.into_iter().filter_map(|h| h.join().ok()).count()
        });
        assert!(finished < 4);
    }
}
