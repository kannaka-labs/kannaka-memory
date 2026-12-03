//! WavefrontStore — shared tensor storage backing both Medium and Hemisphere.
//!
//! Extracted from duplicated logic in core.rs and hemisphere.rs (#69).
//! Provides amortized-growth insertion, O(1) swap-remove, and compact().

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use ndarray::{Array1, Array2, s};
use uuid::Uuid;

use super::types::WavefrontMeta;

/// Memo of the Gram matrix `H·Hᵀ` over the live rows of a [`WavefrontStore`].
///
/// The Gram is a pure function of two things: the contents of the row tensor
/// and the live count `len`. The cache is therefore valid exactly while
///
/// 1. nobody has taken `&mut` access to the row tensor since it was filled —
///    enforced by construction: the tensor is a private field and its only
///    mutable door, [`WavefrontStore::wavefronts_mut`], empties this cache
///    before handing the reference out; and
/// 2. the cached matrix has `len` rows — checked on every read, so a change of
///    `len` that touched no row (removing the last row, a direct write to the
///    public `len` field) can never be served a matrix of the wrong extent.
///
/// Energy, frequency and phase are not inputs to the Gram, so mutating them
/// leaves the cache valid.
///
/// A clone shares the cached matrix through the `Arc` (the clone's rows and
/// `len` are identical at that instant, and each side invalidates only its own
/// handle), so cloning a store never duplicates the N²·4-byte matrix.
#[derive(Default)]
pub(crate) struct GramCache {
    slot: Mutex<Option<Arc<Array2<f32>>>>,
    /// Test-only switch: when set, every read recomputes and nothing is kept.
    /// The reference arm of the cached-vs-recomputed equivalence tests.
    #[cfg(test)]
    disabled: std::sync::atomic::AtomicBool,
    /// Test-only: number of times the Gram was actually computed.
    #[cfg(test)]
    computes: std::sync::atomic::AtomicUsize,
}

impl GramCache {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Arc<Array2<f32>>>> {
        // The slot only ever holds a fully built matrix or None, so a panic in
        // another holder cannot leave it half-written; recover from poison.
        self.slot.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Drop the cached matrix. Needs `&mut`, so no lock is taken.
    fn invalidate(&mut self) {
        *self.slot.get_mut().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

impl Clone for GramCache {
    fn clone(&self) -> Self {
        Self {
            slot: Mutex::new(self.lock().clone()),
            #[cfg(test)]
            disabled: std::sync::atomic::AtomicBool::new(
                self.disabled.load(std::sync::atomic::Ordering::Relaxed),
            ),
            #[cfg(test)]
            computes: std::sync::atomic::AtomicUsize::new(0),
        }
    }
}

impl std::fmt::Debug for GramCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never dump N² floats into a Debug print.
        match self.lock().as_ref() {
            Some(g) => write!(f, "GramCache(cached {}x{})", g.nrows(), g.ncols()),
            None => write!(f, "GramCache(empty)"),
        }
    }
}

/// Shared wavefront tensor storage with amortized growth and swap-remove.
#[derive(Debug, Clone)]
pub struct WavefrontStore {
    /// N x D tensor of wavefront patterns (capacity may exceed active count).
    ///
    /// PRIVATE on purpose: the Gram cache below is valid only while these rows
    /// are untouched, so every write must go through [`Self::wavefronts_mut`],
    /// which invalidates it. Read through [`Self::wavefronts`].
    wavefronts: Array2<f32>,
    /// Memoized `H·Hᵀ` of the live rows. See [`GramCache`].
    gram_cache: GramCache,
    /// Energy (amplitude) per wavefront
    pub energy: Array1<f32>,
    /// Frequency per wavefront
    pub frequency: Array1<f32>,
    /// Phase per wavefront
    pub phase: Array1<f32>,
    /// Creation timestamps
    pub timestamps: Vec<i64>,
    /// Content & metadata (sparse, kept separate from tensor ops)
    pub metadata: Vec<WavefrontMeta>,
    /// ID -> wavefront index mapping for lookups
    pub id_to_index: HashMap<Uuid, usize>,
    /// Active wavefront count (tensor capacity may be larger for amortized growth)
    pub len: usize,
    /// Dimensionality of each wavefront vector
    pub dims: usize,
}

impl WavefrontStore {
    /// Create a new empty store with the given wavefront dimension.
    pub fn new(dims: usize) -> Self {
        Self {
            wavefronts: Array2::zeros((0, dims)),
            gram_cache: GramCache::default(),
            energy: Array1::zeros(0),
            frequency: Array1::zeros(0),
            phase: Array1::zeros(0),
            timestamps: Vec::new(),
            metadata: Vec::new(),
            id_to_index: HashMap::new(),
            len: 0,
            dims,
        }
    }

    /// Assemble a store from already-built parts (the persistence loaders).
    /// Starts with an empty Gram cache.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_parts(
        wavefronts: Array2<f32>,
        energy: Array1<f32>,
        frequency: Array1<f32>,
        phase: Array1<f32>,
        timestamps: Vec<i64>,
        metadata: Vec<WavefrontMeta>,
        id_to_index: HashMap<Uuid, usize>,
        len: usize,
        dims: usize,
    ) -> Self {
        Self {
            wavefronts,
            gram_cache: GramCache::default(),
            energy,
            frequency,
            phase,
            timestamps,
            metadata,
            id_to_index,
            len,
            dims,
        }
    }

    /// Read access to the row tensor (capacity rows; only `..len` are live).
    #[inline]
    pub fn wavefronts(&self) -> &Array2<f32> {
        &self.wavefronts
    }

    /// Mutable access to the row tensor — the ONLY way to write a wavefront
    /// row, replace the tensor, or reshape it. Empties the Gram cache first,
    /// so a Gram computed before this call can never be read after it.
    ///
    /// The returned borrow is exclusive, so no `&self` reader can refill the
    /// cache until the caller's writes are finished.
    #[inline]
    pub fn wavefronts_mut(&mut self) -> &mut Array2<f32> {
        self.gram_cache.invalidate();
        &mut self.wavefronts
    }

    /// `H·Hᵀ` over the live rows, memoized.
    ///
    /// `compute` is called with the live `..len` slice only when no valid
    /// matrix is cached; the result is kept and shared.
    ///
    /// The slot is held across the computation, so at most one matrix is ever
    /// cached. A reader that finds the slot busy does NOT wait for it: it
    /// computes its own matrix and returns that uncached — exactly what every
    /// reader did before the cache existed. Never blocking is deliberate: the
    /// kernel fans out on rayon, and a rayon worker waiting on its own block
    /// jobs may steal an unrelated task; if that task read this same store and
    /// blocked on the slot, the thread would be waiting on a lock held further
    /// down its own stack.
    pub(crate) fn gram_cached(
        &self,
        compute: impl FnOnce(&ndarray::ArrayView2<f32>) -> Array2<f32>,
    ) -> Arc<Array2<f32>> {
        let n = self.len;
        #[cfg(test)]
        if self.gram_cache.disabled.load(std::sync::atomic::Ordering::Relaxed) {
            self.gram_cache.computes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Arc::new(compute(&self.wavefronts.slice(s![..n, ..])));
        }
        let mut slot = match self.gram_cache.slot.try_lock() {
            Ok(slot) => slot,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                #[cfg(test)]
                self.gram_cache.computes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return Arc::new(compute(&self.wavefronts.slice(s![..n, ..])));
            }
        };
        if let Some(g) = slot.as_ref() {
            // Rows untouched since this was built (else the slot would be
            // empty); it is the Gram of the first `g.nrows()` rows. Valid iff
            // that is still the live count.
            if g.nrows() == n {
                return Arc::clone(g);
            }
        }
        // Release a stale-extent matrix BEFORE building the new one so the two
        // never coexist.
        *slot = None;
        #[cfg(test)]
        self.gram_cache.computes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let g = Arc::new(compute(&self.wavefronts.slice(s![..n, ..])));
        *slot = Some(Arc::clone(&g));
        g
    }

    /// Test-only: force every Gram read to recompute (and keep nothing).
    #[cfg(test)]
    pub(crate) fn set_gram_cache_disabled(&mut self, disabled: bool) {
        self.gram_cache.invalidate();
        self.gram_cache.disabled.store(disabled, std::sync::atomic::Ordering::Relaxed);
    }

    /// Test-only: is a Gram currently cached (regardless of extent)?
    #[cfg(test)]
    pub(crate) fn gram_is_cached(&self) -> bool {
        self.gram_cache.lock().is_some()
    }

    /// Test-only: how many times the Gram has actually been computed.
    #[cfg(test)]
    pub(crate) fn gram_compute_count(&self) -> usize {
        self.gram_cache.computes.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Number of active wavefronts.
    #[inline]
    pub fn count(&self) -> usize {
        self.len
    }

    /// Current allocated tensor capacity (rows).
    #[inline]
    pub fn capacity(&self) -> usize {
        self.wavefronts.nrows()
    }

    /// Insert a wavefront into the store with amortized growth.
    ///
    /// The `vector` must already be adapted to `self.dims` length.
    /// Returns the UUID assigned to the new wavefront.
    pub fn insert(
        &mut self,
        vector: &[f32],
        content: String,
        importance: f32,
    ) -> Uuid {
        let id = Uuid::new_v4();
        let index = self.len;

        // Amortized growth: only reallocate when capacity is exhausted
        let cap = self.wavefronts.nrows();
        if index >= cap {
            let new_cap = if cap == 0 { 8 } else { cap * 2 };
            let mut new_wf = Array2::zeros((new_cap, self.dims));
            if cap > 0 {
                new_wf.slice_mut(s![..cap, ..]).assign(&self.wavefronts);
            }
            *self.wavefronts_mut() = new_wf;

            let mut new_energy = Array1::zeros(new_cap);
            let mut new_frequency = Array1::zeros(new_cap);
            let mut new_phase = Array1::zeros(new_cap);
            if cap > 0 {
                new_energy.slice_mut(s![..cap]).assign(&self.energy);
                new_frequency.slice_mut(s![..cap]).assign(&self.frequency);
                new_phase.slice_mut(s![..cap]).assign(&self.phase);
            }
            self.energy = new_energy;
            self.frequency = new_frequency;
            self.phase = new_phase;
        }

        // Write into pre-allocated slot
        let copy_len = vector.len().min(self.dims);
        let wf = self.wavefronts_mut();
        for i in 0..copy_len {
            wf[[index, i]] = vector[i];
        }
        self.energy[index] = importance;
        self.frequency[index] = 1.0;
        // Born phase: content-smooth (belief substrate) or legacy phase-0.
        self.phase[index] = if crate::medium::chiral::belief_phase_enabled() {
            crate::medium::chiral::content_born_phase(vector)
        } else {
            0.0
        };

        self.timestamps.push(chrono::Utc::now().timestamp_millis());
        self.metadata.push(WavefrontMeta::new(id, content));
        self.id_to_index.insert(id, index);
        self.len += 1;

        id
    }

    /// Remove a wavefront by ID using swap-remove (O(1) tensor op).
    /// Returns true if the wavefront was found and removed.
    pub fn remove(&mut self, id: &Uuid) -> bool {
        let index = match self.id_to_index.get(id) {
            Some(&idx) => idx,
            None => return false,
        };

        if self.len == 0 {
            return false;
        }

        let last = self.len - 1;
        self.id_to_index.remove(id);

        if index != last {
            let last_row = self.wavefronts.row(last).to_owned();
            self.wavefronts_mut().row_mut(index).assign(&last_row);
            self.energy[index] = self.energy[last];
            self.frequency[index] = self.frequency[last];
            self.phase[index] = self.phase[last];

            self.timestamps.swap(index, last);
            self.metadata.swap(index, last);

            let swapped_id = self.metadata[index].id;
            self.id_to_index.insert(swapped_id, index);
        }

        self.timestamps.pop();
        self.metadata.pop();
        self.len -= 1;

        true
    }

    /// Shrink tensors to exactly fit active wavefronts.
    /// Called before persistence to avoid writing unused capacity rows.
    pub fn compact(&mut self) {
        if self.len < self.wavefronts.nrows() {
            // Only capacity rows past `len` are dropped, so the live Gram is
            // unchanged — but the tensor is replaced, and every replacement
            // goes through the invalidating door, no exceptions.
            let compacted = self.wavefronts.slice(s![..self.len, ..]).to_owned();
            *self.wavefronts_mut() = compacted;
            self.energy = self.energy.slice(s![..self.len]).to_owned();
            self.frequency = self.frequency.slice(s![..self.len]).to_owned();
            self.phase = self.phase.slice(s![..self.len]).to_owned();
        }
    }
}
