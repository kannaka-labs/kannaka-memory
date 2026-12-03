//! Load a replacement value on another thread and hand it over when the
//! caller next asks: the mechanism behind `swarm serve`'s store reload.
//!
//! `swarm serve` answers recall and ask requests from a store held in memory,
//! and loads the store again when the file changes. Loading takes seconds on
//! a small host and used to run on the thread that answers requests, so
//! every request that arrived meanwhile waited. With this, the serve loop
//! keeps answering from the store it has while the next one loads, and
//! replaces it between two requests.
//!
//! Three rules, each one a line of the serve loop's old behaviour that has to
//! survive the move to a second thread:
//!
//! 1. **One load at a time.** [`BackgroundReload::start`] refuses while a
//!    load is in flight. Two loads never overlap, so two fresh stores (each
//!    the size of the store) are never held on top of the one being served,
//!    and results cannot arrive out of order.
//! 2. **Never go backwards.** Every load gets a sequence number when it
//!    starts; a result is delivered only if its number is higher than the
//!    last one delivered. With rule 1 the order is already fixed, so this is a
//!    second lock on the same door: it holds even if a later change lets
//!    loads overlap.
//! 3. **A failed load changes nothing.** The value being served is never
//!    touched here. The caller gets [`ReloadPoll::Failed`] with the error (a
//!    load that panicked is reported the same way) and decides what to do,
//!    still holding the old value.
//!
//! Nothing here knows what is being loaded. The serve loop uses it with the
//! whole memory system; the tests below use it with a real `HrmStore` and
//! with plain values.

use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

/// A finished load, ready to replace the value in use.
#[derive(Debug)]
pub struct Reloaded<T, S> {
    /// The freshly loaded value.
    pub value: T,
    /// What the caller knew about the source when it started this load (the
    /// serve loop passes the file's modification time).
    pub stamp: S,
    /// Start order of this load: higher is newer.
    pub seq: u64,
    /// How long the load ran.
    pub took: Duration,
}

/// What [`BackgroundReload::poll`] found.
#[derive(Debug)]
pub enum ReloadPoll<T, S> {
    /// No load is running and none has finished since the last poll.
    Idle,
    /// A load is running. Keep serving the value you have.
    Loading,
    /// A load finished. Swap it in.
    Ready(Reloaded<T, S>),
    /// A load failed or panicked. The value you have is untouched.
    Failed { stamp: S, error: String, took: Duration },
}

struct InFlight<T, S> {
    stamp: S,
    seq: u64,
    started: Instant,
    rx: Receiver<Result<T, String>>,
}

/// Runs at most one load on a background thread. See the module docs.
pub struct BackgroundReload<T, S> {
    in_flight: Option<InFlight<T, S>>,
    next_seq: u64,
    delivered_seq: u64,
}

impl<T, S> Default for BackgroundReload<T, S>
where
    T: Send + 'static,
    S: Clone,
{
    fn default() -> Self {
        Self::new()
    }
}

impl<T, S> BackgroundReload<T, S>
where
    T: Send + 'static,
    S: Clone,
{
    pub fn new() -> Self {
        Self { in_flight: None, next_seq: 1, delivered_seq: 0 }
    }

    /// The stamp and age of the load in flight, if there is one.
    pub fn in_flight(&self) -> Option<(&S, Duration)> {
        self.in_flight.as_ref().map(|f| (&f.stamp, f.started.elapsed()))
    }

    /// Start loading on a new thread.
    ///
    /// `Ok(false)` — and `load` is dropped without running — if a load is
    /// already in flight. `Err` if the thread could not be started; nothing is
    /// in flight afterwards.
    pub fn start<F>(&mut self, stamp: S, load: F) -> std::io::Result<bool>
    where
        F: FnOnce() -> Result<T, String> + Send + 'static,
    {
        if self.in_flight.is_some() {
            return Ok(false);
        }
        let (tx, rx) = mpsc::sync_channel::<Result<T, String>>(1);
        std::thread::Builder::new()
            .name("store-reload".to_string())
            .spawn(move || {
                // A panic in `load` drops `tx` unsent; `poll` reports the
                // closed channel as a failed load.
                let _ = tx.send(load());
            })?;
        let seq = self.next_seq;
        self.next_seq += 1;
        self.in_flight = Some(InFlight { stamp, seq, started: Instant::now(), rx });
        Ok(true)
    }

    /// Whether a result with this sequence number may still be applied: only
    /// one newer than everything already delivered. Marks it delivered.
    fn admit(&mut self, seq: u64) -> bool {
        if seq > self.delivered_seq {
            self.delivered_seq = seq;
            true
        } else {
            false
        }
    }

    /// Check on the load in flight without waiting for it.
    pub fn poll(&mut self) -> ReloadPoll<T, S> {
        let Some(flight) = self.in_flight.as_ref() else {
            return ReloadPoll::Idle;
        };
        let outcome = match flight.rx.try_recv() {
            Err(TryRecvError::Empty) => return ReloadPoll::Loading,
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => {
                Err("the load thread ended without a result (it panicked)".to_string())
            }
        };
        let flight = self.in_flight.take().expect("checked above");
        let took = flight.started.elapsed();
        match outcome {
            Ok(value) => {
                if self.admit(flight.seq) {
                    ReloadPoll::Ready(Reloaded { value, stamp: flight.stamp, seq: flight.seq, took })
                } else {
                    ReloadPoll::Failed {
                        stamp: flight.stamp,
                        error: format!(
                            "load #{} finished after a newer one (#{}) was already delivered; discarded",
                            flight.seq, self.delivered_seq
                        ),
                        took,
                    }
                }
            }
            Err(error) => ReloadPoll::Failed { stamp: flight.stamp, error, took },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codebook::Codebook;
    use crate::encoding::{EncodingPipeline, SimpleHashEncoder};
    use crate::hrm_store::HrmStore;
    use crate::medium::WAVEFRONT_DIM;
    use crate::memory::HyperMemory;
    use crate::store::MediumBackend;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc::{channel, Sender};

    /// A small encoder (32 inputs, not 384): these tests load stores many
    /// times and a full-size codebook per load would dominate their time.
    fn pipeline() -> EncodingPipeline {
        EncodingPipeline::new(Box::new(SimpleHashEncoder::new(32, 42)), Codebook::new(32, WAVEFRONT_DIM, 42))
    }

    /// Poll until the load is no longer `Loading`.
    fn wait<T: Send + 'static, S: Clone>(r: &mut BackgroundReload<T, S>) -> ReloadPoll<T, S> {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            match r.poll() {
                ReloadPoll::Loading => {
                    assert!(Instant::now() < deadline, "the background load never finished");
                    std::thread::sleep(Duration::from_millis(2));
                }
                other => return other,
            }
        }
    }

    /// A loader that waits to be released, so a test decides when it finishes.
    fn gated<T: Send + 'static>(
        make: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> (Sender<()>, impl FnOnce() -> Result<T, String> + Send + 'static) {
        let (release, gate) = channel::<()>();
        (release, move || {
            gate.recv().map_err(|_| "gate dropped".to_string())?;
            make()
        })
    }

    /// Write a store holding `texts` to `path` and return their ids.
    fn write_store(path: &Path, texts: &[&str]) -> Vec<uuid::Uuid> {
        let p = pipeline();
        let mut store = HrmStore::new(pipeline(), path.to_path_buf());
        let mut ids = Vec::new();
        for (k, text) in texts.iter().enumerate() {
            let mut m = HyperMemory::new(p.encode_text(text).unwrap(), (*text).to_string());
            m.amplitude = 0.5 + 0.01 * k as f32;
            ids.push(m.id);
            store.insert(m).unwrap();
        }
        store.flush().unwrap();
        ids
    }

    fn contents(store: &HrmStore) -> Vec<String> {
        let mut v: Vec<String> = store.all_memories().unwrap().iter().map(|m| m.content.clone()).collect();
        v.sort();
        v
    }

    fn load_readonly(path: PathBuf) -> Result<HrmStore, String> {
        let mut s = HrmStore::load(pipeline(), path).map_err(|e| e.to_string())?;
        s.set_readonly(true);
        Ok(s)
    }

    #[test]
    fn the_store_types_can_cross_threads() {
        fn assert_send<T: Send>() {}
        assert_send::<HrmStore>();
        assert_send::<crate::openclaw::KannakaMemorySystem>();
    }

    /// The point of the change: while the next store loads, requests are
    /// answered from the store in hand; when the load is done the swap happens
    /// and the new rows are served.
    #[test]
    fn requests_are_served_from_the_old_store_while_the_new_one_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kannaka.hrm");
        let old_texts = ["the harbor light is green", "trail seven floods in april"];
        write_store(&path, &old_texts);
        let mut serving = load_readonly(path.clone()).unwrap();
        assert_eq!(contents(&serving), {
            let mut v: Vec<String> = old_texts.iter().map(|s| s.to_string()).collect();
            v.sort();
            v
        });

        // A writer replaces the file with a larger store.
        let new_texts =
            ["the harbor light is green", "trail seven floods in april", "the relay moved to channel nine"];
        write_store(&path, &new_texts);

        let mut reload: BackgroundReload<HrmStore, u32> = BackgroundReload::new();
        let (release, loader) = gated({
            let path = path.clone();
            move || load_readonly(path)
        });
        assert!(reload.start(7, loader).unwrap());

        // The load is held open. Every request in this window is answered,
        // and answered from the OLD store.
        for _ in 0..3 {
            assert!(matches!(reload.poll(), ReloadPoll::Loading));
            let hits = serving.recall_resonance("the harbor light is green", 5).unwrap();
            assert!(
                hits.iter().any(|h| h.content == "the harbor light is green"),
                "the old store stopped answering during the load"
            );
            let hits = serving.recall_resonance("the relay moved to channel nine", 5).unwrap();
            assert!(
                hits.iter().all(|h| h.content != "the relay moved to channel nine"),
                "a row that exists only in the new file was served before the swap"
            );
            assert_eq!(serving.count(), 2);
        }

        release.send(()).unwrap();
        let ReloadPoll::Ready(done) = wait(&mut reload) else {
            panic!("the load did not come back ready");
        };
        assert_eq!(done.stamp, 7);
        assert_eq!(done.seq, 1);

        // The swap, between two requests.
        serving = done.value;
        assert_eq!(serving.count(), 3);
        let hits = serving.recall_resonance("the relay moved to channel nine", 5).unwrap();
        assert!(
            hits.iter().any(|h| h.content == "the relay moved to channel nine"),
            "the new row is not served after the swap"
        );
        assert!(matches!(reload.poll(), ReloadPoll::Idle));

        // Read-only survives the trip: the swapped-in store never writes the
        // file, exactly like the one it replaced.
        let before = std::fs::read(&path).unwrap();
        serving.recall_resonance("harbor", 3).unwrap();
        serving.flush().unwrap();
        drop(serving);
        assert_eq!(std::fs::read(&path).unwrap(), before, "a read-only store wrote the .hrm");
    }

    /// The store loaded in the background is the store a load on the calling
    /// thread produces: same rows, same vectors, same wave parameters.
    #[test]
    fn a_background_load_equals_a_load_on_the_calling_thread() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kannaka.hrm");
        write_store(&path, &["alpha harbor beacon", "northern trail floods", "quantum lattice hum"]);

        let here = load_readonly(path.clone()).unwrap();
        let mut reload: BackgroundReload<HrmStore, ()> = BackgroundReload::new();
        assert!(reload.start((), move || load_readonly(path)).unwrap());
        let ReloadPoll::Ready(done) = wait(&mut reload) else {
            panic!("background load failed");
        };
        let there = done.value;

        let key = |s: &HrmStore| {
            let mut rows: Vec<(uuid::Uuid, String, Vec<u32>, u32, u32, u32)> = s
                .all_memories()
                .unwrap()
                .iter()
                .map(|m| {
                    (
                        m.id,
                        m.content.clone(),
                        m.vector.iter().map(|x| x.to_bits()).collect(),
                        m.amplitude.to_bits(),
                        m.frequency.to_bits(),
                        m.phase.to_bits(),
                    )
                })
                .collect();
            rows.sort();
            rows
        };
        assert_eq!(key(&here), key(&there));
    }

    /// A file that cannot be loaded (cut short, as a copy caught mid-write
    /// would be) fails the load and leaves the store in hand exactly as it
    /// was, still answering.
    #[test]
    fn a_failed_load_leaves_the_old_store_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kannaka.hrm");
        write_store(&path, &["the harbor light is green", "trail seven floods in april"]);
        let mut serving = load_readonly(path.clone()).unwrap();
        let before = contents(&serving);

        // Half a file: what a reader sees if it catches a non-atomic write.
        let whole = std::fs::read(&path).unwrap();
        std::fs::write(&path, &whole[..whole.len() / 2]).unwrap();

        let mut reload: BackgroundReload<HrmStore, u32> = BackgroundReload::new();
        assert!(reload.start(3, { let path = path.clone(); move || load_readonly(path) }).unwrap());
        match wait(&mut reload) {
            ReloadPoll::Failed { stamp, error, .. } => {
                assert_eq!(stamp, 3);
                assert!(error.contains("checksum mismatch"), "unexpected error: {error}");
            }
            _ => panic!("half a file loaded"),
        }
        // Nothing was swapped; the old store still answers with its own rows.
        assert_eq!(contents(&serving), before);
        assert!(!serving.recall_resonance("the harbor light is green", 3).unwrap().is_empty());
        assert!(matches!(reload.poll(), ReloadPoll::Idle));

        // And a later good file loads normally: the failure did not wedge it.
        std::fs::write(&path, &whole).unwrap();
        assert!(reload.start(4, move || load_readonly(path)).unwrap());
        let ReloadPoll::Ready(done) = wait(&mut reload) else {
            panic!("the good file did not load after a failed one");
        };
        assert_eq!((done.stamp, done.seq), (4, 2));
        assert_eq!(contents(&done.value), before);
    }

    #[test]
    fn a_load_that_panics_is_a_failed_load() {
        let mut reload: BackgroundReload<u32, &'static str> = BackgroundReload::new();
        assert!(reload.start("m1", || -> Result<u32, String> { panic!("loader blew up") }).unwrap());
        match wait(&mut reload) {
            ReloadPoll::Failed { stamp, error, .. } => {
                assert_eq!(stamp, "m1");
                assert!(error.contains("panicked"), "{error}");
            }
            _ => panic!("a panicking load reported success"),
        }
        assert!(reload.in_flight().is_none());
    }

    /// Two loads never run at once: a second `start` is refused, its loader
    /// never runs, and the first load is the one delivered.
    #[test]
    fn a_second_load_cannot_start_while_one_is_in_flight() {
        let ran_second = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut reload: BackgroundReload<&'static str, u32> = BackgroundReload::new();
        let (release, first) = gated(|| Ok("first"));
        assert!(reload.start(1, first).unwrap());
        assert_eq!(reload.in_flight().map(|(s, _)| *s), Some(1));

        let flag = ran_second.clone();
        let started = reload
            .start(2, move || {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok("second")
            })
            .unwrap();
        assert!(!started, "a second load started while the first was in flight");
        assert!(matches!(reload.poll(), ReloadPoll::Loading));

        release.send(()).unwrap();
        let ReloadPoll::Ready(done) = wait(&mut reload) else { panic!("first load failed") };
        assert_eq!((done.value, done.stamp, done.seq), ("first", 1, 1));
        assert!(!ran_second.load(std::sync::atomic::Ordering::SeqCst), "the refused loader ran anyway");

        // Once the first is delivered the next one may start, and is newer.
        assert!(reload.start(2, || Ok("second")).unwrap());
        let ReloadPoll::Ready(done) = wait(&mut reload) else { panic!("second load failed") };
        assert_eq!((done.value, done.stamp, done.seq), ("second", 2, 2));
    }

    /// An older load can never replace a newer one. Loads are numbered in
    /// start order and a number is admitted once, only if it is higher than
    /// every number admitted before it.
    #[test]
    fn an_older_load_never_overwrites_a_newer_one() {
        let mut reload: BackgroundReload<&'static str, u32> = BackgroundReload::new();
        // Results arriving in start order are all admitted.
        assert!(reload.admit(1));
        assert!(reload.admit(2));
        // A result older than one already delivered is refused — whether it is
        // a late arrival of an earlier load or a repeat.
        assert!(!reload.admit(1), "load #1 was admitted after load #2");
        assert!(!reload.admit(2), "load #2 was admitted twice");
        assert!(reload.admit(5));
        assert!(!reload.admit(4));

        // The same rule, end to end: force a finished load to carry a number
        // older than what has been delivered and it is discarded, not handed
        // over as Ready.
        reload.next_seq = 3;
        assert!(reload.start(9, || Ok("stale")).unwrap());
        match wait(&mut reload) {
            ReloadPoll::Failed { stamp, error, .. } => {
                assert_eq!(stamp, 9);
                assert!(error.contains("newer one"), "{error}");
            }
            ReloadPoll::Ready(done) => panic!("stale load #{} was delivered", done.seq),
            _ => unreachable!(),
        }
        // Sequence numbers handed out by `start` only ever go up.
        reload.next_seq = 6;
        assert!(reload.start(10, || Ok("a")).unwrap());
        let ReloadPoll::Ready(a) = wait(&mut reload) else { panic!() };
        assert!(reload.start(11, || Ok("b")).unwrap());
        let ReloadPoll::Ready(b) = wait(&mut reload) else { panic!() };
        assert!(b.seq > a.seq);
    }
}
