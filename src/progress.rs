//! Shared progress reporter (replaces the duplicated ~45-line reporter threads
//! in compressor/decompressor).
//!
//! `Progress` is clonable; clones share the same counters. `ProgressGuard`
//! owns the spawned reporter thread and stops it on `stop()` *and* on `Drop`,
//! so early returns (`?`, `return Err`, kill-switch paths) don't leak or hang
//! the reporter. If the operation failed, no final "100%" is printed.
use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[derive(Clone)]
pub struct Progress {
    inner: Arc<Inner>,
}

struct Inner {
    total_blocks: usize,
    processed_blocks: AtomicUsize,
    original_bytes: AtomicU64,
    compressed_bytes: AtomicU64,
    stop: AtomicBool,
    failed: AtomicBool,
    silent: bool,
}

impl Progress {
    /// Block processed. The display caps this at `total_blocks`.
    pub fn inc_block(&self) {
        self.inner.processed_blocks.fetch_add(1, Ordering::SeqCst);
    }

    pub fn add_original(&self, n: u64) {
        self.inner.original_bytes.fetch_add(n, Ordering::SeqCst);
    }

    pub fn add_compressed(&self, n: u64) {
        self.inner.compressed_bytes.fetch_add(n, Ordering::SeqCst);
    }

    pub fn set_failed(&self) {
        self.inner.failed.store(true, Ordering::SeqCst);
    }

    fn total(&self) -> usize {
        self.inner.total_blocks.max(1)
    }

    fn processed(&self) -> usize {
        self.inner.processed_blocks.load(Ordering::SeqCst)
    }

    fn original_bytes(&self) -> u64 {
        self.inner.original_bytes.load(Ordering::SeqCst)
    }

    fn compressed_bytes(&self) -> u64 {
        self.inner.compressed_bytes.load(Ordering::SeqCst)
    }

    fn failed(&self) -> bool {
        self.inner.failed.load(Ordering::SeqCst)
    }

    fn ratio(compressed: u64, original: u64) -> f64 {
        // `original == 0` -> 0.0; never `x / 0`.
        if original > 0 {
            (compressed as f64 / original as f64) * 100.0
        } else {
            0.0
        }
    }

    fn percentage(&self) -> u8 {
        let total = self.total();
        let processed = self.processed().min(total);
        // `total >= 1`, `processed <= total`, no `* 100` overflow for realistic totals.
        let pct = (processed as u128 * 100 / total as u128).min(100);
        pct as u8
    }

    fn print(&self, out: &mut impl Write, pct: u8) {
        if self.inner.silent {
            return;
        }
        let ratio = Self::ratio(self.compressed_bytes(), self.original_bytes());
        // `print!`/`println!` panic on EPIPE; `write!` + ignore error, then flush.
        let _ = write!(
            out,
            "\rProcessed: {}% | Compression ratio: {:.2}%",
            pct, ratio
        );
        let _ = out.flush();
    }

    fn run(self) {
        let mut out = io::stdout();
        let mut last_percentage = 0u8;

        loop {
            if self.inner.stop.load(Ordering::SeqCst) {
                break;
            }

            let pct = self.percentage();
            if pct > last_percentage {
                self.print(&mut out, pct);
                last_percentage = pct;
            }

            thread::sleep(Duration::from_millis(100));
        }

        // Final line: only on success, and only if not already at 100%.
        if !self.failed() && !self.inner.silent {
            self.print(&mut out, 100);
            let _ = writeln!(out);
            let _ = out.flush();
        }
    }
}

/// Owns the reporter thread. Stops it on `stop()` or `Drop`; never leaks it on
/// early returns, and never `join().unwrap()`.
pub struct ProgressGuard {
    progress: Progress,
    thread: Option<JoinHandle<()>>,
}

impl ProgressGuard {
    /// `silent` suppresses all stdout progress (`--quiet`).
    pub fn spawn(total_blocks: usize, silent: bool) -> io::Result<ProgressGuard> {
        let progress = Progress {
            inner: Arc::new(Inner {
                total_blocks: total_blocks.max(1),
                processed_blocks: AtomicUsize::new(0),
                original_bytes: AtomicU64::new(0),
                compressed_bytes: AtomicU64::new(0),
                stop: AtomicBool::new(false),
                failed: AtomicBool::new(false),
                silent,
            }),
        };

        let reporter = progress.clone();
        let thread = thread::Builder::new()
            .name("Reporter".to_string())
            .spawn(move || {
                crate::block_sigint_in_thread();
                reporter.run()
            })?;

        Ok(ProgressGuard {
            progress,
            thread: Some(thread),
        })
    }

    pub fn progress(&self) -> Progress {
        self.progress.clone()
    }

    /// Stop the reporter and join it. `success == false` suppresses the final
    /// "100%". Safe to call before `Drop`.
    pub fn stop(mut self, success: bool) {
        if !success {
            self.progress.set_failed();
        }
        self.finish();
    }

    fn finish(&mut self) {
        self.progress.inner.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for ProgressGuard {
    fn drop(&mut self) {
        // Dropped without `stop(success)` (e.g. `?`, `return Err`, kill-switch
        // path): stop the reporter and don't print a final 100%.
        self.progress.set_failed();
        self.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `total_blocks == 0` must not divide by zero.
    #[test]
    fn spawn_zero_total_blocks_does_not_div_by_zero() {
        let guard = ProgressGuard::spawn(0, false).unwrap();
        let progress = guard.progress();
        progress.inc_block();
        guard.stop(true);
    }

    /// `total_blocks == 0`, `original == 0` -> 0% ratio, no panic.
    #[test]
    fn zero_counts_do_not_panic() {
        let guard = ProgressGuard::spawn(0, false).unwrap();
        let progress = guard.progress();
        assert_eq!(progress.percentage(), 0);
        assert_eq!(Progress::ratio(10, 0), 0.0);
        assert_eq!(Progress::ratio(0, 0), 0.0);
        guard.stop(true);
    }

    /// Dropping `ProgressGuard` without `stop` stops the reporter and doesn't
    /// hang (`Drop` -> `finish` + `join`).
    #[test]
    fn drop_without_stop_does_not_hang() {
        let guard = ProgressGuard::spawn(5, false).unwrap();
        let _progress = guard.progress();
        // `guard` dropped here without `stop(...)`.
    }

    /// `stop(success)` doesn't hang or `join().unwrap()` panic.
    #[test]
    fn stop_success_and_failure_do_not_hang() {
        ProgressGuard::spawn(3, false).unwrap().stop(true);
        ProgressGuard::spawn(3, false).unwrap().stop(false);
    }
}
