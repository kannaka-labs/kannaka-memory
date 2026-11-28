//! Keep a beacon going while one thread is busy.
//!
//! The `swarm join` daemon is single-threaded: its heartbeat, its periodic
//! `assess` and its snapshot all run in one loop. On a one-core host with a
//! mature store an `assess` takes minutes (4 to 9 measured on O1,
//! 2026-11-28), and for that whole time the node sent no phase beacon. Peers
//! prune a silent node after five minutes and every consumer of
//! `QUEEN.phase.*` saw it as gone, several times an hour, while it was
//! healthy and working.
//!
//! [`while_busy`] runs the slow work on the calling thread and re-sends the
//! caller's beacon from a helper thread at a fixed interval until the work
//! returns. The beacon must not need anything the work holds; the daemon
//! re-sends the last phase it already published, which says truthfully "still
//! here, state as of my last tick".

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How often the helper thread looks at the clock and at the stop flag. Bounds
/// how long [`while_busy`] waits for the helper after the work has returned.
const POLL: Duration = Duration::from_millis(100);

/// Sets the flag when dropped, so the helper stops even if the work panics.
struct StopOnDrop<'a>(&'a AtomicBool);
impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Run `work`, calling `beat` every `interval` for as long as it takes.
///
/// `beat` is not called before the first full interval has passed, so work
/// that finishes quickly sends nothing extra, and it is never called after
/// `while_busy` returns.
pub fn while_busy<T>(interval: Duration, beat: impl Fn() + Sync, work: impl FnOnce() -> T) -> T {
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut last = Instant::now();
            while !done.load(Ordering::SeqCst) {
                std::thread::sleep(POLL.min(interval));
                if done.load(Ordering::SeqCst) {
                    break;
                }
                if last.elapsed() >= interval {
                    beat();
                    last = Instant::now();
                }
            }
        });
        let _stop = StopOnDrop(&done);
        work()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn beats_while_the_work_runs_and_returns_its_value() {
        let beats = AtomicUsize::new(0);
        let out = while_busy(
            Duration::from_millis(60),
            || {
                beats.fetch_add(1, Ordering::SeqCst);
            },
            || {
                std::thread::sleep(Duration::from_millis(400));
                42
            },
        );
        assert_eq!(out, 42);
        let n = beats.load(Ordering::SeqCst);
        assert!((2..=7).contains(&n), "expected a few beats in 400 ms at 60 ms, got {n}");
    }

    #[test]
    fn quick_work_sends_nothing() {
        let beats = AtomicUsize::new(0);
        while_busy(
            Duration::from_secs(30),
            || {
                beats.fetch_add(1, Ordering::SeqCst);
            },
            || (),
        );
        assert_eq!(beats.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn nothing_is_sent_after_it_returns() {
        let beats = AtomicUsize::new(0);
        while_busy(
            Duration::from_millis(40),
            || {
                beats.fetch_add(1, Ordering::SeqCst);
            },
            || std::thread::sleep(Duration::from_millis(150)),
        );
        let after = beats.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(beats.load(Ordering::SeqCst), after);
    }

    #[test]
    fn the_helper_stops_when_the_work_panics() {
        let beats = AtomicUsize::new(0);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            while_busy(
                Duration::from_millis(40),
                || {
                    beats.fetch_add(1, Ordering::SeqCst);
                },
                || {
                    std::thread::sleep(Duration::from_millis(100));
                    panic!("work failed");
                },
            )
        }));
        assert!(r.is_err());
        let after = beats.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(beats.load(Ordering::SeqCst), after);
    }
}
