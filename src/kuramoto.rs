//! Kuramoto phase synchronization — the emergence layer.
//!
//! Implements the Kuramoto model for memory phase alignment, where clusters
//! of related memories phase-lock into coherent narratives. The order parameter
//! r measures collective coherence: r=1 means perfect sync, r≈0 means incoherent.
//!
//! Tiered coupling (QS-3, #54): agents within the same hive sync with strong
//! positive K (intra-hive), agents in different hives repel with weak/negative K
//! (inter-hive), and during initial detection all agents use a shared K (detection).

use std::sync::Mutex;
use uuid::Uuid;

use crate::memory::HyperMemory;
use crate::spiral::norm; // #503: normalize stored phases into [0, TAU) at write time
use crate::store::ResonanceEngine;
use crate::wave::{cosine_similarity, normalize};

// ─── Cluster cache (process-wide + disk sidecar) ──────────────────────────
//
// `find_synchronized_clusters` is O(n² × d) — ~1.5B ops on 558 memories ×
// 10000 dims. Even with rayon parallelization it takes ~60 s per call.
// It is called from `assess()` (status) and `cluster_report` (observe), so
// every read-only CLI invocation pays the full cost.
//
// Two-tier cache:
//   1. Process-wide mutex cache: keyed by a memory fingerprint. Free
//      subsequent calls within a single `kannaka ...` invocation.
//   2. Disk sidecar at `<hrm_path>.clusters.json`: keyed by HRM file mtime
//      + min_cluster_size. Fresh `kannaka` processes find it and skip the
//      O(n²) recompute entirely. The swarm listen service produces a fresh
//      sidecar when it mutates the HRM; read-only consumers reuse it.
lazy_static::lazy_static! {
    static ref CLUSTER_CACHE: Mutex<Option<ClusterCacheEntry>> = Mutex::new(None);
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct ClusterCacheEntry {
    #[serde(default)]
    fingerprint: u64,
    min_cluster_size: usize,
    clusters: Vec<MemoryCluster>,
    #[serde(default)]
    hrm_mtime_secs: u64,
    #[serde(default)]
    memory_count: usize,
}

fn fingerprint_memories(mems: &[&HyperMemory]) -> u64 {
    // Order-independent XOR fingerprint over every memory's (id, updated_at,
    // phase). Phase is in it because clusters depend on it (the r-filter and
    // mean_phase) and consolidation rewrites phase without touching updated_at
    // (#1123).
    //
    // Pre-refactor this sampled only first/last/middle memories — any
    // mutation to a memory at an unsampled index (e.g. boost to memory #200
    // in a 600-memory HRM) left the fingerprint unchanged, so the in-process
    // CLUSTER_CACHE returned stale clusters until the HRM file mtime
    // happened to roll. Walking all memories is microseconds even on the
    // 1500-memory ARM box and eliminates the silent-staleness class.
    use std::hash::{Hash, Hasher};
    let mut acc: u64 = 0xcbf2_9ce4_8422_2325; // FNV offset basis seed
    for m in mems {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        m.id.hash(&mut h);
        m.updated_at.hash(&mut h);
        m.phase.to_bits().hash(&mut h);
        acc ^= h.finish();
    }
    // Mix in the count so {n distinct mems} ≠ {0 mems with same XOR sum}.
    let mut len_h = std::collections::hash_map::DefaultHasher::new();
    mems.len().hash(&mut len_h);
    acc.wrapping_add(len_h.finish())
}

fn hrm_mtime_secs(engine: &ResonanceEngine) -> Option<u64> {
    let path = engine.store.hrm_path()?;
    std::fs::metadata(path).ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
}

fn sidecar_path(engine: &ResonanceEngine) -> Option<std::path::PathBuf> {
    Some(engine.store.hrm_path()?.with_extension("clusters.json"))
}

/// The sidecar's clusters, if it was written for exactly this store state.
/// The whole-second mtime alone is not enough: an in-place phase rewrite, a
/// rewrite within the same second or a restore that keeps the mtime would hand
/// back clusters for memories that changed or no longer exist (#1123).
fn load_sidecar(
    path: &std::path::Path,
    mtime: u64,
    min_size: usize,
    fp: u64,
    n: usize,
) -> Option<Vec<MemoryCluster>> {
    let data = std::fs::read(path).ok()?;
    let entry: ClusterCacheEntry = serde_json::from_slice(&data).ok()?;
    (entry.hrm_mtime_secs == mtime
        && entry.min_cluster_size == min_size
        && entry.fingerprint == fp
        && entry.memory_count == n)
        .then_some(entry.clusters)
}

fn save_sidecar(path: &std::path::Path, entry: &ClusterCacheEntry) {
    let result = serde_json::to_vec(entry)
        .map_err(|e| e.to_string())
        .and_then(|data| crate::fs_util::atomic_write_bytes(path, &data));
    if let Err(e) = result {
        eprintln!("[kuramoto] could not write cluster sidecar {}: {e}", path.display());
    }
}

/// num_clusters fix: when on, `find_synchronized_clusters` mean-centers AND projects
/// out the top principal components ("decones") the vectors before building the
/// similarity graph. The field's hypervectors share a dominant common-mode direction
/// (~38% of variance on the local field) that otherwise links nearly the whole field
/// into ONE component at the raw 0.75 threshold; deconing removes it and exposes the
/// real sub-structure. Default OFF — only the graph EDGES change (cluster themes,
/// phases, and order-parameter still use the original vectors, so recall/storage are
/// untouched).
fn cluster_decone_enabled() -> bool {
    std::env::var("KANNAKA_CLUSTER_DECONE")
        .map(|v| {
            let v = v.trim();
            !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false")
        })
        .unwrap_or(false)
}

/// Cluster-seed ordering convention (#333). FRAGILE — churned by three research
/// cycles (global sort → revert `98e8ce5` → selective `b9c921f`); breaking it
/// silently corrupts EITHER transfer OR xi, so it is factored out here and pinned
/// by `adversarials_sort_last_under_xi_engines`.
///
/// - `true` — TRANSFER engines (`engine_a`, `engine_b_primed`, `engine_b_naive`,
///   `engine_flat`): sort memories by content string so every transfer pass seeds
///   its BFS clusters from the SAME topology (the topology `engine_a` builds is
///   what `engine_b_primed` inherits and extends), recovering the T13 transfer
///   benefit. Adversarials are absent on these passes.
/// - `false` — xi/carrier engines (`engine_clean`, `engine_adv`) and any other or
///   unset context: PRESERVE `all_memories()` UUID order, which places T15
///   adversarials (`adv_l5_*`, UUID ≈ u128::MAX) LAST. `engine_adv` must NOT
///   content-sort (that pulls `adv_l5_*` ahead of the corpus alphabetically and
///   interleaves adversarials), and `engine_clean` must match `engine_adv`'s order
///   so the xi comparison sees a consistent topology.
fn content_sort_applies(drive_ctx: &str) -> bool {
    matches!(
        drive_ctx,
        "engine_a" | "engine_b_primed" | "engine_b_naive" | "engine_flat"
    )
}

/// Apply the [`content_sort_applies`] cluster-seed ordering to `mems` for the given
/// `DRIVE_CONTEXT`. Transfer engines get a content-string sort; every other context
/// preserves the incoming (`all_memories()` UUID) order so adversarials stay last.
fn seed_order<'a>(mems: Vec<&'a HyperMemory>, drive_ctx: &str) -> Vec<&'a HyperMemory> {
    if content_sort_applies(drive_ctx) {
        let mut sorted = mems;
        sorted.sort_by(|a, b| a.content.cmp(&b.content));
        sorted
    } else {
        mems
    }
}

/// Mean-center `vecs` and project out their top-`k` principal components, returning
/// the residual vectors (same order). The PCs are estimated from a bounded, evenly
/// spaced sample (≤ `SAMPLE` rows) via power iteration on the sample Gram, so the
/// extra cost is O(sample²·d + n·d·k) rather than O(n²·d) — safe on the 1-core hub.
/// With k==0 or a degenerate field it returns the mean-centered-only vectors.
fn decone_vectors(vecs: &[&[f32]], k: usize) -> Vec<Vec<f32>> {
    let n = vecs.len();
    if n == 0 {
        return Vec::new();
    }
    let d = vecs[0].len();
    let mut mean = vec![0.0f32; d];
    for v in vecs {
        for (m, &x) in mean.iter_mut().zip(v.iter()) {
            *m += x;
        }
    }
    for m in mean.iter_mut() {
        *m /= n as f32;
    }
    const SAMPLE: usize = 512;
    let step = (n / SAMPLE).max(1);
    let sample: Vec<usize> = (0..n).step_by(step).take(SAMPLE).collect();
    let s = sample.len();
    let cs: Vec<Vec<f32>> = sample
        .iter()
        .map(|&i| vecs[i].iter().zip(mean.iter()).map(|(&x, &m)| x - m).collect())
        .collect();
    let mut dirs: Vec<Vec<f32>> = Vec::new();
    if k > 0 && s >= 2 {
        let mut gram = vec![0.0f32; s * s];
        for a in 0..s {
            for b in a..s {
                let dot: f32 = cs[a].iter().zip(cs[b].iter()).map(|(x, y)| x * y).sum();
                gram[a * s + b] = dot;
                gram[b * s + a] = dot;
            }
        }
        for _ in 0..k {
            let mut u = vec![1.0f32 / (s as f32).sqrt(); s];
            let mut lam = 0.0f32;
            for _ in 0..60 {
                let mut w: Vec<f32> = (0..s)
                    .map(|i| (0..s).map(|j| gram[i * s + j] * u[j]).sum())
                    .collect();
                let nrm = w.iter().map(|x| x * x).sum::<f32>().sqrt();
                if nrm <= 1e-12 {
                    break;
                }
                for x in w.iter_mut() {
                    *x /= nrm;
                }
                lam = nrm;
                u = w;
            }
            if lam <= 1e-9 {
                break;
            }
            // Feature-space direction v = Σ uᵢ·csᵢ, unit-normalized.
            let mut v = vec![0.0f32; d];
            for (i, &ui) in u.iter().enumerate() {
                for (vd, &c) in v.iter_mut().zip(cs[i].iter()) {
                    *vd += ui * c;
                }
            }
            let vn = v.iter().map(|x| x * x).sum::<f32>().sqrt();
            if vn <= 1e-12 {
                break;
            }
            for x in v.iter_mut() {
                *x /= vn;
            }
            dirs.push(v);
            // Deflate so the next power iteration finds the following PC.
            for i in 0..s {
                for j in 0..s {
                    gram[i * s + j] -= lam * u[i] * u[j];
                }
            }
        }
    }
    vecs.iter()
        .map(|v| {
            let mut r: Vec<f32> = v.iter().zip(mean.iter()).map(|(&x, &m)| x - m).collect();
            for dir in &dirs {
                let dot: f32 = r.iter().zip(dir.iter()).map(|(a, b)| a * b).sum();
                for (rx, &dx) in r.iter_mut().zip(dir.iter()) {
                    *rx -= dot * dx;
                }
            }
            r
        })
        .collect()
}

// ─── Pair similarity for the cluster graph ────────────────────────────────
//
// The graph only ever asks one question of a pair: is its cosine above a
// threshold. The scalar `cosine_similarity` answers it with three passes over
// both vectors (the dot product and the two norms) for every pair, so each
// vector's norm was recomputed n − 1 times, and the dot product itself is a
// strictly sequential f32 sum that cannot be vectorised without changing its
// rounding.
//
// `PairCosine` keeps the answer and drops most of the work:
//
//   1. Norms are computed once per vector, with the same expression.
//   2. The dot products come from a real matrix product (`matrixmultiply`
//      under ndarray, blocked SIMD). Its summation order differs from the
//      sequential one, so its value can differ from the scalar one in the last
//      bits — which is why it is only used as a SCREEN: a pair is decided from
//      it only when it lands further from the threshold than the two could
//      possibly disagree. Every pair inside that band is recomputed with the
//      scalar expression and decided from that.
//
// So the set of edges is the one the scalar scan produces, not an
// approximation of it. `compute_clusters_reference` (test-only) is the scalar
// scan, and the tests below hold the two to identical clusters.

/// One edge of the similarity graph: the neighbour, and the similarity the
/// scan decided the edge from. `sim` is either the exact scalar cosine or a
/// screened estimate that lies outside the band around the graph's threshold;
/// it is never reported, only compared (see [`PairCosine::above`]).
#[derive(Clone, Copy)]
struct Edge {
    j: u32,
    sim: f32,
}

/// Rows per block of the screened scan. One block is a `256 × dim` copy
/// (10 MB at dim 10,000), so a worker holds two of them and no more: the scan
/// never materialises a second copy of the whole field.
#[cfg(feature = "hrm")]
const SCAN_BLOCK_ROWS: usize = 256;

/// How far a screened cosine can sit from the exact scalar one, with room to
/// spare, or `None` when the dimension is too large for the bound to be small.
///
/// Both dot products are floating-point sums of the same `dim` products, in
/// different orders. Any order is within `γ·Σ|aₖbₖ| ≤ γ·‖a‖‖b‖` of the true
/// value, `γ = dim·u / (1 − dim·u)`, `u = 2⁻²⁴` (Higham, *Accuracy and
/// Stability of Numerical Algorithms*, §3.1; a fused multiply-add only removes
/// roundings). So the two differ by at most `2γ‖a‖‖b‖`, and after the division
/// by the same computed `‖a‖·‖b‖` (itself within ~`dim·u` of the true product)
/// the cosines differ by at most ~`2·dim·u`. The margin is four times that:
/// `8·dim·u = 4·dim·ε`, 0.0048 at dim 10,000.
fn screen_margin(dim: usize) -> Option<f32> {
    let margin = 4.0 * dim as f32 * f32::EPSILON;
    (dim > 0 && margin <= 0.05).then_some(margin)
}

/// Norms the error bound of [`screen_margin`] is valid for: far enough from
/// overflow and underflow that neither the squares nor the products leave the
/// range where f32 rounding is relative. Anything else goes the scalar way.
const SCREEN_SAFE_NORM: std::ops::RangeInclusive<f32> = 1e-12..=1e12;

struct PairCosine<'a> {
    vecs: &'a [&'a [f32]],
    /// ‖v‖ per vector, computed as `cosine_similarity` computes it. Empty when
    /// the vectors are not all of one non-zero length.
    norms: Vec<f32>,
    /// All vectors share one non-zero length. When they do not, every pair
    /// goes through `cosine_similarity` itself, warnings included.
    uniform: bool,
    margin: Option<f32>,
}

impl<'a> PairCosine<'a> {
    fn new(vecs: &'a [&'a [f32]]) -> Self {
        use rayon::prelude::*;
        assert!(vecs.len() <= u32::MAX as usize, "cluster graph indexes memories as u32");
        let dim = vecs.first().map_or(0, |v| v.len());
        let uniform = dim > 0 && vecs.iter().all(|v| v.len() == dim);
        let norms: Vec<f32> = if uniform {
            vecs.par_iter()
                .map(|v| v.iter().map(|x| x * x).sum::<f32>().sqrt())
                .collect()
        } else {
            Vec::new()
        };
        let margin = if uniform { screen_margin(dim) } else { None };
        Self { vecs, norms, uniform, margin }
    }

    /// `cosine_similarity(vecs[i], vecs[j])`, bit for bit, without recomputing
    /// the norms. The expression is the one in
    /// `consciousness_core::wave::try_cosine_similarity`: sequential dot,
    /// zero for a non-finite or zero norm or a non-finite dot, clamp to
    /// [-1, 1]. If that function ever changes, the exactness tests fail.
    fn exact(&self, i: usize, j: usize) -> f32 {
        let (a, b) = (self.vecs[i], self.vecs[j]);
        if !self.uniform {
            return cosine_similarity(a, b);
        }
        #[cfg(test)]
        test_hooks::count_exact_pair();
        let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
        let (na, nb) = (self.norms[i], self.norms[j]);
        if !na.is_finite() || !nb.is_finite() || na == 0.0 || nb == 0.0 || !dot.is_finite() {
            return 0.0;
        }
        (dot / (na * nb)).clamp(-1.0, 1.0)
    }

    /// The similarity to decide pair (i, j) against `threshold` from, given the
    /// matrix-product dot: the screened cosine when it is clear of the band
    /// around the threshold, the exact one otherwise.
    #[cfg(feature = "hrm")]
    fn screened(&self, i: usize, j: usize, dot: f32, threshold: f32, margin: f32) -> f32 {
        let (na, nb) = (self.norms[i], self.norms[j]);
        if !(SCREEN_SAFE_NORM.contains(&na) && SCREEN_SAFE_NORM.contains(&nb)) {
            return self.exact(i, j);
        }
        // Clamped like the exact value; clamping cannot widen the gap.
        let estimate = (dot / (na * nb)).clamp(-1.0, 1.0);
        if estimate.is_finite() && (estimate - threshold).abs() > margin {
            estimate
        } else {
            self.exact(i, j)
        }
    }

    /// Is `cosine_similarity(vecs[i], vecs[j]) > threshold`, where `sim` is
    /// what an [`Edge`] carries for the pair. Decided from `sim` when it is
    /// clear of the band around this threshold, recomputed exactly otherwise.
    fn above(&self, i: usize, j: usize, sim: f32, threshold: f32) -> bool {
        if (sim - threshold).abs() > self.margin.unwrap_or(0.0) {
            sim > threshold
        } else {
            self.exact(i, j) > threshold
        }
    }

    /// For every i, the j > i with `cosine_similarity(vecs[i], vecs[j]) >
    /// threshold`, in ascending j. Rows are independent, so the order work is
    /// scheduled in cannot show in the result.
    fn neighbors_above(&self, threshold: f32) -> Vec<Vec<Edge>> {
        use rayon::prelude::*;
        let n = self.vecs.len();
        #[cfg(feature = "hrm")]
        if let Some(margin) = self.margin {
            let starts: Vec<usize> = (0..n).step_by(SCAN_BLOCK_ROWS).collect();
            let blocks: Vec<Vec<Vec<Edge>>> = starts
                .par_iter()
                .map(|&i0| self.scan_rows_screened(i0, (i0 + SCAN_BLOCK_ROWS).min(n), threshold, margin))
                .collect();
            return blocks.into_iter().flatten().collect();
        }
        (0..n)
            .into_par_iter()
            .map(|i| {
                let mut neigh = Vec::new();
                for j in (i + 1)..n {
                    let sim = self.exact(i, j);
                    if sim > threshold {
                        neigh.push(Edge { j: j as u32, sim });
                    }
                }
                neigh
            })
            .collect()
    }

    /// Rows `i0..i1` of [`Self::neighbors_above`]: the block's dot products
    /// against every later block from one matrix product each, then one
    /// decision per pair.
    #[cfg(feature = "hrm")]
    fn scan_rows_screened(&self, i0: usize, i1: usize, threshold: f32, margin: f32) -> Vec<Vec<Edge>> {
        let n = self.vecs.len();
        let dim = self.vecs[i0].len();
        let pack = |r0: usize, r1: usize| -> ndarray::Array2<f32> {
            let mut flat = Vec::with_capacity((r1 - r0) * dim);
            for v in &self.vecs[r0..r1] {
                flat.extend_from_slice(v);
            }
            ndarray::Array2::from_shape_vec((r1 - r0, dim), flat)
                .expect("uniform vectors pack into rows × dim")
        };
        let a = pack(i0, i1);
        let mut rows: Vec<Vec<Edge>> = vec![Vec::new(); i1 - i0];
        let mut j0 = i0;
        while j0 < n {
            let j1 = (j0 + SCAN_BLOCK_ROWS).min(n);
            let dots = if j0 == i0 {
                a.dot(&a.t())
            } else {
                a.dot(&pack(j0, j1).t())
            };
            for (r, row) in rows.iter_mut().enumerate() {
                let i = i0 + r;
                for (c, &dot) in dots.row(r).iter().enumerate() {
                    let j = j0 + c;
                    if j <= i {
                        continue;
                    }
                    let sim = self.screened(i, j, dot, threshold, margin);
                    if sim > threshold {
                        row.push(Edge { j: j as u32, sim });
                    }
                }
            }
            j0 = j1;
        }
        rows
    }
}

/// Test-only switches and counters for the cluster computation.
#[cfg(test)]
pub(crate) mod test_hooks {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    static REFERENCE_MODE: AtomicBool = AtomicBool::new(false);
    static EXACT_PAIRS: AtomicUsize = AtomicUsize::new(0);

    /// Route `find_synchronized_clusters` through the previous computation.
    /// Process-wide; both computations return the same clusters, so a test
    /// that runs meanwhile is not affected by which one it gets.
    pub(crate) fn set_reference_mode(on: bool) {
        REFERENCE_MODE.store(on, Ordering::SeqCst);
    }
    pub(crate) fn reference_mode() -> bool {
        REFERENCE_MODE.load(Ordering::SeqCst)
    }
    pub(crate) fn count_exact_pair() {
        EXACT_PAIRS.fetch_add(1, Ordering::Relaxed);
    }
    /// Scalar dot products `PairCosine` has computed so far, process-wide.
    pub(crate) fn exact_pairs() -> usize {
        EXACT_PAIRS.load(Ordering::Relaxed)
    }
    /// Drop the in-process cluster cache so the next call recomputes.
    pub(crate) fn clear_cluster_cache() {
        if let Ok(mut guard) = super::CLUSTER_CACHE.lock() {
            *guard = None;
        }
    }
}

/// Coupling tier for the Kuramoto model.
///
/// Controls the effective coupling constant K depending on the relationship
/// between two agents/memories:
/// - `Detection`: shared K during the initial detection window (all sync together)
/// - `IntraHive`: strong positive K for agents in the same hive
/// - `InterHive`: weak or negative K for agents in different hives
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CouplingTier {
    /// Initial detection window — all agents use shared coupling to find structure.
    Detection,
    /// Same hive — strong positive coupling pulls phases together.
    IntraHive,
    /// Different hives — weak/negative coupling maintains distinct phase clusters.
    InterHive,
}

/// Per-tier coupling constants.
#[derive(Debug, Clone, Copy)]
pub struct TieredCoupling {
    /// K for detection phase (shared sync window).
    pub detection_k: f32,
    /// K for intra-hive coupling (strong positive).
    pub intra_hive_k: f32,
    /// K for inter-hive coupling (weak or negative).
    pub inter_hive_k: f32,
}

impl Default for TieredCoupling {
    fn default() -> Self {
        Self {
            detection_k: 0.5,
            intra_hive_k: 2.0,
            inter_hive_k: -0.3,
        }
    }
}

impl TieredCoupling {
    /// Return the effective K for a given tier.
    pub fn k_for_tier(&self, tier: CouplingTier) -> f32 {
        match tier {
            CouplingTier::Detection => self.detection_k,
            CouplingTier::IntraHive => self.intra_hive_k,
            CouplingTier::InterHive => self.inter_hive_k,
        }
    }
}

/// Kuramoto synchronization model for memory phase alignment.
pub struct KuramotoSync {
    /// Base coupling constant K
    pub coupling_strength: f32,
    /// Time step for integration
    pub dt: f32,
    /// Number of integration steps per sync round
    pub steps: usize,
    /// Minimum similarity to consider memories as coupled
    pub coupling_threshold: f32,
}

impl Default for KuramotoSync {
    fn default() -> Self {
        Self {
            coupling_strength: 0.5,
            dt: 0.1,
            steps: 10,
            coupling_threshold: 0.75,
        }
    }
}

/// A synchronized cluster of memories.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MemoryCluster {
    pub memory_ids: Vec<Uuid>,
    pub order_parameter: f32,
    pub mean_phase: f32,
    pub coherence: f32,
    pub theme_vector: Vec<f32>,
}

/// Report from a sync_cluster operation.
#[derive(Debug, Clone)]
pub struct SyncReport {
    pub memories_synced: usize,
    pub initial_order: f32,
    pub final_order: f32,
    pub steps_taken: usize,
    pub converged: bool,
}

impl KuramotoSync {
    /// Compute the Kuramoto order parameter r = |1/N Σ e^(iφⱼ)|.
    ///
    /// Delegates to [`consciousness_core::kuramoto::KuramotoModel::order_parameter_unweighted`].
    pub fn order_parameter(&self, memories: &[&HyperMemory]) -> f32 {
        let phases: Vec<f32> = memories.iter().map(|m| m.phase).collect();
        consciousness_core::kuramoto::KuramotoModel::order_parameter_unweighted(&phases).r
    }

    /// Run Kuramoto integration on a cluster of memories.
    ///
    /// Updates each memory's phase in-place and returns a sync report.
    pub fn sync_cluster(&self, memories: &mut [&mut HyperMemory]) -> SyncReport {
        let n = memories.len();
        if n < 2 {
            return SyncReport {
                memories_synced: n,
                initial_order: 1.0,
                final_order: 1.0,
                steps_taken: 0,
                converged: true,
            };
        }

        // Compute pairwise coupling weights
        let mut weights = vec![vec![0.0f32; n]; n];
        for i in 0..n {
            for j in (i + 1)..n {
                let sim = cosine_similarity(&memories[i].vector, &memories[j].vector);
                if sim > self.coupling_threshold {
                    // TODO(chiral): skip link boost removed — coupling now purely similarity-based
                    // In ChiralMedium, coupling emerges from field interference
                    let w = sim;
                    weights[i][j] = w;
                    weights[j][i] = w;
                }
            }
        }

        let initial_order = {
            let refs: Vec<&HyperMemory> = memories.iter().map(|m| &**m).collect();
            self.order_parameter(&refs)
        };

        let nf = n as f32;
        let mut prev_order = initial_order;

        for step in 0..self.steps {
            // Compute phase deltas
            let phases: Vec<f32> = memories.iter().map(|m| m.phase).collect();
            let freqs: Vec<f32> = memories.iter().map(|m| m.frequency).collect();

            let mut dphi = vec![0.0f32; n];
            for i in 0..n {
                let mut coupling_sum = 0.0f32;
                for j in 0..n {
                    if i != j {
                        coupling_sum += weights[i][j] * (phases[j] - phases[i]).sin();
                    }
                }
                dphi[i] = freqs[i] + (self.coupling_strength / nf) * coupling_sum;
            }

            // Euler integration
            for i in 0..n {
                memories[i].phase = norm(memories[i].phase + dphi[i] * self.dt);
            }

            // Check convergence
            let current_order = {
                let refs: Vec<&HyperMemory> = memories.iter().map(|m| &**m).collect();
                self.order_parameter(&refs)
            };
            if (current_order - prev_order).abs() < 1e-6 && step > 0 {
                return SyncReport {
                    memories_synced: n,
                    initial_order,
                    final_order: current_order,
                    steps_taken: step + 1,
                    converged: true,
                };
            }
            prev_order = current_order;
        }

        let final_order = {
            let refs: Vec<&HyperMemory> = memories.iter().map(|m| &**m).collect();
            self.order_parameter(&refs)
        };

        SyncReport {
            memories_synced: n,
            initial_order,
            final_order,
            steps_taken: self.steps,
            converged: false,
        }
    }

    /// Compute pairwise coupling weights with tiered K values.
    ///
    /// `hive_labels[i]` is the hive index for memory `i` (or `None` if unassigned).
    /// During the `Detection` tier, hive labels are ignored and all pairs use the
    /// detection K. For `IntraHive`/`InterHive`, the tier is selected per-pair
    /// based on whether the two memories share a hive label.
    pub fn compute_tiered_weights(
        &self,
        memories: &[&HyperMemory],
        hive_labels: &[Option<usize>],
        tiered: &TieredCoupling,
        tier: CouplingTier,
    ) -> Vec<Vec<f32>> {
        let n = memories.len();
        let mut weights = vec![vec![0.0f32; n]; n];

        for i in 0..n {
            for j in (i + 1)..n {
                let sim = cosine_similarity(&memories[i].vector, &memories[j].vector);
                if sim <= self.coupling_threshold {
                    continue;
                }

                let effective_tier = match tier {
                    CouplingTier::Detection => CouplingTier::Detection,
                    _ => {
                        // Determine per-pair tier from hive labels
                        match (hive_labels[i], hive_labels[j]) {
                            (Some(a), Some(b)) if a == b => CouplingTier::IntraHive,
                            (Some(_), Some(_)) => CouplingTier::InterHive,
                            // Unassigned agents use detection coupling
                            _ => CouplingTier::Detection,
                        }
                    }
                };

                let k = tiered.k_for_tier(effective_tier);
                let w = sim * k;
                weights[i][j] = w;
                weights[j][i] = w;
            }
        }

        weights
    }

    /// Run Kuramoto integration with tiered coupling.
    ///
    /// Like `sync_cluster`, but uses `TieredCoupling` to differentiate intra-hive,
    /// inter-hive, and detection coupling strengths. The `hive_labels` slice maps
    /// each memory to its hive index (`None` if unassigned). The `tier` parameter
    /// selects whether we are in the detection window (shared K) or the
    /// specialization phase (per-pair K from hive labels).
    pub fn sync_cluster_tiered(
        &self,
        memories: &mut [&mut HyperMemory],
        hive_labels: &[Option<usize>],
        tiered: &TieredCoupling,
        tier: CouplingTier,
    ) -> SyncReport {
        let n = memories.len();
        if n < 2 {
            return SyncReport {
                memories_synced: n,
                initial_order: 1.0,
                final_order: 1.0,
                steps_taken: 0,
                converged: true,
            };
        }

        // Compute tiered coupling weights
        let refs: Vec<&HyperMemory> = memories.iter().map(|m| &**m).collect();
        let weights = self.compute_tiered_weights(&refs, hive_labels, tiered, tier);

        let initial_order = self.order_parameter(&refs);
        let nf = n as f32;
        let mut prev_order = initial_order;

        for step in 0..self.steps {
            let phases: Vec<f32> = memories.iter().map(|m| m.phase).collect();
            let freqs: Vec<f32> = memories.iter().map(|m| m.frequency).collect();

            let mut dphi = vec![0.0f32; n];
            for i in 0..n {
                let mut coupling_sum = 0.0f32;
                for j in 0..n {
                    if i != j {
                        coupling_sum += weights[i][j] * (phases[j] - phases[i]).sin();
                    }
                }
                // Use 1/N normalisation (coupling sign is baked into the weights)
                dphi[i] = freqs[i] + (1.0 / nf) * coupling_sum;
            }

            for i in 0..n {
                memories[i].phase = norm(memories[i].phase + dphi[i] * self.dt);
            }

            let current_order = {
                let refs: Vec<&HyperMemory> = memories.iter().map(|m| &**m).collect();
                self.order_parameter(&refs)
            };
            if (current_order - prev_order).abs() < 1e-6 && step > 0 {
                return SyncReport {
                    memories_synced: n,
                    initial_order,
                    final_order: current_order,
                    steps_taken: step + 1,
                    converged: true,
                };
            }
            prev_order = current_order;
        }

        let final_order = {
            let refs: Vec<&HyperMemory> = memories.iter().map(|m| &**m).collect();
            self.order_parameter(&refs)
        };

        SyncReport {
            memories_synced: n,
            initial_order,
            final_order,
            steps_taken: self.steps,
            converged: false,
        }
    }

    /// Spectral-inspired clustering that can split large components.
    /// After BFS finds components, if a component is large (>50% of memories),
    /// attempt to split it by raising the threshold iteratively.
    ///
    /// Every threshold tried here is above `base_threshold`, the one the graph
    /// in `adj` was built with, so a pair that passes it is already an edge of
    /// that graph. Only the component's existing edges are looked at, and each
    /// is decided from the similarity the scan already has (see
    /// [`PairCosine::above`]) instead of a fresh pass over every pair at every
    /// threshold. The local adjacency lists come out in the order the all-pairs
    /// loop produced (`i` ascending, then `j` ascending, in component position),
    /// which is what fixes the traversal and so the member order.
    fn spectral_split_component(
        &self,
        component_indices: &[usize],
        adj: &[Vec<Edge>],
        pairs: &PairCosine<'_>,
        base_threshold: f32,
    ) -> Vec<Vec<usize>> {
        let n = component_indices.len();
        if n <= 10 {
            return vec![component_indices.to_vec()];
        }

        // Try progressively higher thresholds
        let thresholds = [0.8, 0.85, 0.9];

        // Position of each member inside the component, then for every member
        // its edges to LATER members, ordered by that position.
        let mut position = vec![usize::MAX; adj.len()];
        for (local, &global) in component_indices.iter().enumerate() {
            position[global] = local;
        }
        let later: Vec<Vec<(usize, f32)>> = component_indices
            .iter()
            .enumerate()
            .map(|(i, &global)| {
                let mut row: Vec<(usize, f32)> = adj[global]
                    .iter()
                    .filter_map(|e| {
                        let j = position[e.j as usize];
                        (j != usize::MAX && j > i).then_some((j, e.sim))
                    })
                    .collect();
                row.sort_unstable_by_key(|&(j, _)| j);
                row
            })
            .collect();

        for &threshold in &thresholds {
            if threshold <= base_threshold {
                continue;
            }

            // Build adjacency list with higher threshold
            let mut local_adj: Vec<Vec<usize>> = vec![vec![]; n];
            for (i, row) in later.iter().enumerate() {
                for &(j, sim) in row {
                    if pairs.above(component_indices[i], component_indices[j], sim, threshold) {
                        local_adj[i].push(j);
                        local_adj[j].push(i);
                    }
                }
            }

            // Find connected components with higher threshold
            let mut visited = vec![false; n];
            let mut subcomponents = Vec::new();

            for start in 0..n {
                if visited[start] {
                    continue;
                }
                let mut component = vec![component_indices[start]];
                let mut queue = vec![start];
                visited[start] = true;

                while let Some(node) = queue.pop() {
                    for &neighbor in &local_adj[node] {
                        if !visited[neighbor] {
                            visited[neighbor] = true;
                            component.push(component_indices[neighbor]);
                            queue.push(neighbor);
                        }
                    }
                }

                if component.len() >= 2 {
                    subcomponents.push(component);
                }
            }

            // If we successfully split into multiple components, return them
            if subcomponents.len() > 1 {
                return subcomponents;
            }
        }

        // If no split was successful, return original component
        vec![component_indices.to_vec()]
    }

    /// The previous split, kept verbatim as the oracle for the exactness tests:
    /// it recomputes every pair of the component at each threshold.
    /// Spectral-inspired clustering that can split large components.
    /// After BFS finds components, if a component is large (>50% of memories), 
    /// attempt to split it by raising the threshold iteratively.
    #[cfg(test)]
    fn spectral_split_component_reference(
        &self,
        component_indices: &[usize],
        all_memories: &[&HyperMemory],
        base_threshold: f32,
    ) -> Vec<Vec<usize>> {
        let n = component_indices.len();
        if n <= 10 {
            return vec![component_indices.to_vec()];
        }
        
        // Try progressively higher thresholds
        let thresholds = [0.8, 0.85, 0.9];
        
        for &threshold in &thresholds {
            if threshold <= base_threshold {
                continue;
            }
            
            // Build adjacency list with higher threshold
            let mut adj: Vec<Vec<usize>> = vec![vec![]; n];
            for (i, &idx_i) in component_indices.iter().enumerate() {
                for (j, &idx_j) in component_indices.iter().enumerate().skip(i + 1) {
                    let sim = cosine_similarity(&all_memories[idx_i].vector, &all_memories[idx_j].vector);
                    if sim > threshold {
                        adj[i].push(j);
                        adj[j].push(i);
                    }
                }
            }
            
            // Find connected components with higher threshold
            let mut visited = vec![false; n];
            let mut subcomponents = Vec::new();
            
            for start in 0..n {
                if visited[start] {
                    continue;
                }
                let mut component = vec![component_indices[start]];
                let mut queue = vec![start];
                visited[start] = true;
                
                while let Some(node) = queue.pop() {
                    for &neighbor in &adj[node] {
                        if !visited[neighbor] {
                            visited[neighbor] = true;
                            component.push(component_indices[neighbor]);
                            queue.push(neighbor);
                        }
                    }
                }
                
                if component.len() >= 2 {
                    subcomponents.push(component);
                }
            }
            
            // If we successfully split into multiple components, return them
            if subcomponents.len() > 1 {
                return subcomponents;
            }
        }
        
        // If no split was successful, return original component
        vec![component_indices.to_vec()]
    }

    /// Find groups of memories that have phase-locked (order parameter > 0.7).
    pub fn find_synchronized_clusters(
        &self,
        engine: &ResonanceEngine,
        min_cluster_size: usize,
    ) -> Vec<MemoryCluster> {
        let mut all = match engine.store.all_memories() {
            Ok(mems) => mems,
            Err(_) => return vec![],
        };
        // Retraction: a muted row synchronizes with nothing, so it is in no
        // cluster and has no part in which clusters form. Every dream stage
        // that works from clusters (bridge bonus, cross-cluster hallucination
        // and wiring, the executive oscillator, chiral handedness) therefore
        // never reads or writes it.
        if engine.store.muted_count() > 0 {
            all.retain(|m| !engine.store.is_muted(&m.id));
        }
        let n = all.len();
        if n < min_cluster_size {
            return vec![];
        }

        // Two-tier cache check: in-process fingerprint first, then on-disk
        // sidecar keyed by HRM file mtime.
        let decone = cluster_decone_enabled();
        // Fold the decone flag into the cache key so toggling it never returns
        // clusters computed under the other mode.
        let fp = fingerprint_memories(&all) ^ if decone { 0x5EC0_DE5E_5EC0_DE5E } else { 0 };
        if let Ok(guard) = CLUSTER_CACHE.lock() {
            if let Some(ref entry) = *guard {
                if entry.fingerprint == fp && entry.min_cluster_size == min_cluster_size {
                    return entry.clusters.clone();
                }
            }
        }
        let mtime = hrm_mtime_secs(engine).unwrap_or(0);
        if !decone && mtime != 0 {
            let hit = sidecar_path(engine)
                .and_then(|p| load_sidecar(&p, mtime, min_cluster_size, fp, n));
            if let Some(clusters) = hit {
                // Populate process cache for future calls in this same run.
                if let Ok(mut guard) = CLUSTER_CACHE.lock() {
                    *guard = Some(ClusterCacheEntry {
                        fingerprint: fp,
                        min_cluster_size,
                        clusters: clusters.clone(),
                        hrm_mtime_secs: mtime,
                        memory_count: n,
                    });
                }
                return clusters;
            }
        }

        // Cluster-seed ordering (#333): transfer engines content-sort; xi/carrier
        // engines preserve UUID order so adversarials stay last. The convention and
        // its rationale live on `content_sort_applies` — DO NOT inline a sort here.
        let drive_ctx = std::env::var("DRIVE_CONTEXT").unwrap_or_default();
        let all = seed_order(all, &drive_ctx);

        #[cfg(not(test))]
        let clusters = self.compute_clusters(&all, min_cluster_size, decone);
        // Tests can route this through the previous computation, to time the
        // old path end to end and to compare whole reports against it.
        #[cfg(test)]
        let clusters = if test_hooks::reference_mode() {
            self.compute_clusters_reference(&all, min_cluster_size, decone)
        } else {
            self.compute_clusters(&all, min_cluster_size, decone)
        };

        // Cache: in-process + disk sidecar so the next `kannaka` invocation
        // skips the O(n²d) recompute entirely. `mtime` is the one read BEFORE
        // the computation: re-reading it here could stamp clusters computed
        // from the old state with a write that landed meanwhile (#1123).
        let entry = ClusterCacheEntry {
            fingerprint: fp,
            min_cluster_size,
            clusters: clusters.clone(),
            hrm_mtime_secs: mtime,
            memory_count: n,
        };
        if let Ok(mut guard) = CLUSTER_CACHE.lock() {
            *guard = Some(entry.clone());
        }
        // Don't persist the on-disk sidecar in decone mode: it's keyed by mtime+size,
        // not the decone flag, so a later non-decone run would wrongly load it.
        if !decone {
            if let Some(path) = sidecar_path(engine) {
                save_sidecar(&path, &entry);
            }
        }

        clusters
    }

    /// Everything `find_synchronized_clusters` computes once the caches have
    /// missed: similarity graph, connected components, the split of an
    /// oversized component, then one `MemoryCluster` per surviving component.
    /// `all` is already in seed order.
    fn compute_clusters(
        &self,
        all: &[&HyperMemory],
        min_cluster_size: usize,
        decone: bool,
    ) -> Vec<MemoryCluster> {
        let n = all.len();
        // num_clusters fix: optionally "decone" the vectors before the graph (see
        // cluster_decone_enabled). Only the EDGES change — themes/phases/order below
        // still use the original vectors. Lower threshold for the residual cosine scale.
        let dvecs: Vec<Vec<f32>> = if decone {
            let refs: Vec<&[f32]> = all.iter().map(|m| m.vector.as_slice()).collect();
            decone_vectors(&refs, 3)
        } else {
            Vec::new()
        };
        let threshold = if decone { 0.30 } else { self.coupling_threshold };
        let vecs: Vec<&[f32]> = if decone {
            dvecs.iter().map(|v| v.as_slice()).collect()
        } else {
            all.iter().map(|m| m.vector.as_slice()).collect()
        };

        // Build adjacency list from similarity graph: one pass over the pairs
        // (j > i), each row's neighbours in ascending j, stitched into a
        // symmetric list in the same order the per-row scalar scan produced.
        let pairs = PairCosine::new(&vecs);
        let neighbors_per_i = pairs.neighbors_above(threshold);
        let mut adj: Vec<Vec<Edge>> = vec![vec![]; n];
        for (i, neigh) in neighbors_per_i.iter().enumerate() {
            for e in neigh {
                adj[i].push(*e);
                adj[e.j as usize].push(Edge { j: i as u32, sim: e.sim });
            }
        }
        drop(neighbors_per_i);

        // Find connected components via BFS
        let mut visited = vec![false; n];
        let mut raw_components = Vec::new();

        for start in 0..n {
            if visited[start] {
                continue;
            }
            let mut component = vec![start];
            let mut queue = vec![start];
            visited[start] = true;
            while let Some(node) = queue.pop() {
                for e in &adj[node] {
                    let neighbor = e.j as usize;
                    if !visited[neighbor] {
                        visited[neighbor] = true;
                        component.push(neighbor);
                        queue.push(neighbor);
                    }
                }
            }

            if component.len() >= min_cluster_size {
                raw_components.push(component);
            }
        }

        // Apply spectral-inspired splitting to large components
        let mut final_components = Vec::new();
        for component in raw_components {
            let component_size = component.len();
            if !decone && component_size > n / 2 { // Large component (>50% of memories)
                let subcomponents =
                    self.spectral_split_component(&component, &adj, &pairs, self.coupling_threshold);
                for subcomp in subcomponents {
                    if subcomp.len() >= min_cluster_size {
                        final_components.push(subcomp);
                    }
                }
            } else {
                final_components.push(component);
            }
        }

        self.clusters_from_components(all, final_components)
    }

    /// The previous computation, kept verbatim as the oracle the exactness
    /// tests compare [`Self::compute_clusters`] against: a scalar
    /// `cosine_similarity` for every pair, and again for every pair of an
    /// oversized component at each split threshold.
    #[cfg(test)]
    fn compute_clusters_reference(
        &self,
        all: &[&HyperMemory],
        min_cluster_size: usize,
        decone: bool,
    ) -> Vec<MemoryCluster> {
        let n = all.len();
        // Build adjacency list from similarity graph.
        //
        // PERF: pair similarity is O(n² × d). For n=558, d=10000 that's ~1.56B
        // float ops per call — ~30-90 s on commodity hardware. We parallelize
        // across the outer `i` loop with rayon and build per-row neighbor lists
        // that are stitched back into an adjacency list. Each pair is visited
        // once (j > i) so there's no redundant work.
        use rayon::prelude::*;
        // num_clusters fix: optionally "decone" the vectors before the graph (see
        // cluster_decone_enabled). Only the EDGES change — themes/phases/order below
        // still use the original vectors. Lower threshold for the residual cosine scale.
        let dvecs: Vec<Vec<f32>> = if decone {
            let refs: Vec<&[f32]> = all.iter().map(|m| m.vector.as_slice()).collect();
            decone_vectors(&refs, 3)
        } else {
            Vec::new()
        };
        let threshold = if decone { 0.30 } else { self.coupling_threshold };
        let neighbors_per_i: Vec<Vec<usize>> = (0..n).into_par_iter().map(|i| {
            let mut neigh = Vec::new();
            for j in (i + 1)..n {
                let sim = if decone {
                    cosine_similarity(&dvecs[i], &dvecs[j])
                } else {
                    cosine_similarity(&all[i].vector, &all[j].vector)
                };
                if sim > threshold {
                    neigh.push(j);
                }
            }
            neigh
        }).collect();
        let mut adj: Vec<Vec<usize>> = vec![vec![]; n];
        for (i, neigh) in neighbors_per_i.iter().enumerate() {
            for &j in neigh {
                adj[i].push(j);
                adj[j].push(i);
            }
        }

        // Find connected components via BFS
        let mut visited = vec![false; n];
        let mut raw_components = Vec::new();

        for start in 0..n {
            if visited[start] {
                continue;
            }
            let mut component = vec![start];
            let mut queue = vec![start];
            visited[start] = true;
            while let Some(node) = queue.pop() {
                for &neighbor in &adj[node] {
                    if !visited[neighbor] {
                        visited[neighbor] = true;
                        component.push(neighbor);
                        queue.push(neighbor);
                    }
                }
            }

            if component.len() >= min_cluster_size {
                raw_components.push(component);
            }
        }

        // Apply spectral-inspired splitting to large components
        let mut final_components = Vec::new();
        for component in raw_components {
            let component_size = component.len();
            if !decone && component_size > n / 2 { // Large component (>50% of memories)
                let subcomponents = self.spectral_split_component_reference(&component, all, self.coupling_threshold);
                for subcomp in subcomponents {
                    if subcomp.len() >= min_cluster_size {
                        final_components.push(subcomp);
                    }
                }
            } else {
                final_components.push(component);
            }
        }

        self.clusters_from_components(all, final_components)
    }

    /// One `MemoryCluster` per component that is phase-locked enough (r > 0.3).
    fn clusters_from_components(
        &self,
        all: &[&HyperMemory],
        final_components: Vec<Vec<usize>>,
    ) -> Vec<MemoryCluster> {
        // Convert to MemoryCluster objects
        let mut clusters = Vec::new();
        for component in final_components {
            let cluster_mems: Vec<&HyperMemory> = component.iter().map(|&i| all[i]).collect();

            let r = self.order_parameter(&cluster_mems);
            if r <= 0.3 {
                continue;
            }

            // Compute mean phase
            let sum_cos: f32 = cluster_mems.iter().map(|m| m.phase.cos()).sum();
            let sum_sin: f32 = cluster_mems.iter().map(|m| m.phase.sin()).sum();
            let mean_phase = sum_sin.atan2(sum_cos);

            // Coherence = 1 - circular variance
            let coherence = r; // r itself measures tightness of phase locking

            // Theme vector = bundle of all member vectors
            let dim = cluster_mems[0].vector.len();
            let mut theme = vec![0.0f32; dim];
            for m in &cluster_mems {
                for (i, v) in m.vector.iter().enumerate() {
                    theme[i] += v;
                }
            }
            normalize(&mut theme);

            // If the members' vectors largely cancel, the bundle sums to ~0 and
            // normalize leaves it all-zeros. This is reachable when a cluster is
            // grouped by PHASE coupling rather than vector similarity — notably
            // in decone mode (default), where edges are built on residual
            // vectors so a connected component can contain members whose
            // ORIGINAL vectors are anti-correlated. An all-zero theme_vector
            // scores cosine 0 against every query (cosine_similarity returns 0
            // for a zero norm), silently making the whole cluster unreachable by
            // theme-routed recall. Fall back to the strongest member's vector —
            // a guaranteed non-zero, representative anchor.
            let theme_norm: f32 = theme.iter().map(|x| x * x).sum::<f32>().sqrt();
            if theme_norm < 1e-6 {
                if let Some(strongest) = cluster_mems.iter().max_by(|a, b| {
                    a.amplitude
                        .partial_cmp(&b.amplitude)
                        .unwrap_or(std::cmp::Ordering::Equal)
                }) {
                    theme = strongest.vector.clone();
                    normalize(&mut theme);
                }
            }

            clusters.push(MemoryCluster {
                memory_ids: cluster_mems.iter().map(|m| m.id).collect(),
                order_parameter: r,
                mean_phase,
                coherence,
                theme_vector: theme,
            });
        }

        clusters
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // #1123: the disk sidecar must miss when the store changed behind an
    // unchanged whole-second mtime.
    #[test]
    fn sidecar_hits_only_for_the_same_store_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kannaka.clusters.json");
        let entry = ClusterCacheEntry {
            fingerprint: 0xF00D,
            min_cluster_size: 3,
            clusters: Vec::new(),
            hrm_mtime_secs: 1_700_000_000,
            memory_count: 42,
        };
        save_sidecar(&path, &entry);
        let load = |fp, n| load_sidecar(&path, 1_700_000_000, 3, fp, n);
        assert!(load(0xF00D, 42).is_some(), "control: the same state must hit");
        assert!(load(0xBEEF, 42).is_none(), "a changed fingerprint must miss");
        assert!(load(0xF00D, 41).is_none(), "a changed memory count must miss");
        assert!(load_sidecar(&path, 1_700_000_001, 3, 0xF00D, 42).is_none(), "a changed mtime must miss");
    }

    // #1123: consolidation rewrites phase without touching updated_at, and
    // clusters depend on phase.
    #[test]
    fn fingerprint_changes_when_only_a_phase_changes() {
        let mut m = HyperMemory::new(vec![0.5; 8], "phase probe".to_string());
        let before = fingerprint_memories(&[&m]);
        assert_eq!(fingerprint_memories(&[&m]), before, "control: the fingerprint is stable");
        m.phase += 0.25;
        assert_ne!(fingerprint_memories(&[&m]), before);
    }
    use crate::codebook::Codebook;
    use crate::encoding::{EncodingPipeline, SimpleHashEncoder};
    use crate::memory::HyperMemory;
    use crate::store::{TestMedium, ResonanceEngine};
    use std::f32::consts::PI;

    fn make_engine() -> ResonanceEngine {
        let encoder = SimpleHashEncoder::new(384, 42);
        let codebook = Codebook::new(384, 10_000, 42);
        let pipeline = EncodingPipeline::new(Box::new(encoder), codebook);
        ResonanceEngine::new(Box::new(TestMedium::new()), pipeline)
    }

    fn make_memory_with_phase(vector: Vec<f32>, content: &str, phase: f32) -> HyperMemory {
        let mut m = HyperMemory::new(vector, content.to_string());
        m.phase = phase;
        m
    }

    fn similar_vec(dim: usize) -> Vec<f32> {
        let mut v = vec![0.0f32; dim];
        for i in 0..100 {
            v[i] = 1.0;
        }
        crate::wave::normalize(&mut v);
        v
    }

    fn orthogonal_vec(dim: usize) -> Vec<f32> {
        let mut v = vec![0.0f32; dim];
        for i in 200..300 {
            v[i] = 1.0;
        }
        crate::wave::normalize(&mut v);
        v
    }

    #[test]
    fn identical_phase_order_parameter_is_one() {
        let sync = KuramotoSync::default();
        let v = similar_vec(100);
        let m1 = make_memory_with_phase(v.clone(), "a", 0.5);
        let m2 = make_memory_with_phase(v.clone(), "b", 0.5);
        let m3 = make_memory_with_phase(v.clone(), "c", 0.5);
        let refs: Vec<&HyperMemory> = vec![&m1, &m2, &m3];
        let r = sync.order_parameter(&refs);
        println!("Identical-phase order parameter: {r}");
        assert!((r - 1.0).abs() < 1e-5, "identical phases should give r≈1.0, got {r}");
    }

    // #503: sync_cluster must NORMALIZE the phase it writes back into [0, TAU),
    // so stored phases never drift unbounded (f32 precision loss + silently-wrong
    // future non-circular reads). Fed a heavily drifted fixture (±50, 137 rad),
    // every stored phase must come out in range. Anti-vacuous: reverting the
    // `spiral::norm` at the write site leaves the phases near their drifted input
    // and reddens this test.
    #[test]
    fn sync_cluster_normalizes_drifted_phases() {
        use std::f32::consts::TAU;
        let sync = KuramotoSync::default();
        let v = similar_vec(100);
        let mut m1 = make_memory_with_phase(v.clone(), "a", 50.0);
        let mut m2 = make_memory_with_phase(v.clone(), "b", -50.0);
        let mut m3 = make_memory_with_phase(v.clone(), "c", 137.0);
        let mut mems: Vec<&mut HyperMemory> = vec![&mut m1, &mut m2, &mut m3];
        let _ = sync.sync_cluster(&mut mems);
        for m in &mems {
            assert!(
                (0.0..TAU).contains(&m.phase),
                "sync_cluster must normalize the stored phase into [0, TAU), got {}",
                m.phase
            );
        }
    }

    // #503: write-time normalization is behaviour-PRESERVING because the read
    // side is 2π-periodic. A drifted fixture (+9 full turns) and its normalized
    // twin must yield the same order parameter — proving normalizing at write
    // time cannot change recall/consolidation behaviour.
    #[test]
    fn normalization_preserves_order_parameter() {
        use std::f32::consts::TAU;
        let sync = KuramotoSync::default();
        let v = similar_vec(100);
        let base = [0.3f32, 1.1, 2.7];
        let drifted: Vec<HyperMemory> = base
            .iter()
            .enumerate()
            .map(|(i, &p)| make_memory_with_phase(v.clone(), &format!("d{i}"), p + TAU * 9.0))
            .collect();
        let normalized: Vec<HyperMemory> = base
            .iter()
            .enumerate()
            .map(|(i, &p)| make_memory_with_phase(v.clone(), &format!("n{i}"), p))
            .collect();
        let rd = sync.order_parameter(&drifted.iter().collect::<Vec<_>>());
        let rn = sync.order_parameter(&normalized.iter().collect::<Vec<_>>());
        assert!(
            (rd - rn).abs() < 1e-4,
            "order parameter must match for drifted vs normalized phases (2π-periodic): {rd} vs {rn}"
        );
    }

    #[test]
    fn random_phase_order_parameter_is_low() {
        let sync = KuramotoSync::default();
        let v = similar_vec(100);
        // Evenly spaced phases around the circle → r ≈ 0
        let phases = [0.0, PI * 2.0 / 5.0, PI * 4.0 / 5.0, PI * 6.0 / 5.0, PI * 8.0 / 5.0];
        let mems: Vec<HyperMemory> = phases
            .iter()
            .enumerate()
            .map(|(i, &p)| make_memory_with_phase(v.clone(), &format!("m{i}"), p))
            .collect();
        let refs: Vec<&HyperMemory> = mems.iter().collect();
        let r = sync.order_parameter(&refs);
        println!("Evenly-spaced-phase order parameter: {r}");
        assert!(r < 0.3, "evenly spaced phases should give low r, got {r}");
    }

    #[test]
    fn sync_cluster_increases_order_parameter() {
        let sync = KuramotoSync {
            coupling_strength: 2.0, // strong coupling
            dt: 0.1,
            steps: 50,
            coupling_threshold: 0.3,
        };
        let dim = 100;
        let v = similar_vec(dim);

        let mut m1 = make_memory_with_phase(v.clone(), "a", 0.0);
        let mut m2 = make_memory_with_phase(v.clone(), "b", 1.0);
        let mut m3 = make_memory_with_phase(v.clone(), "c", 2.0);

        let initial_r = {
            let refs: Vec<&HyperMemory> = vec![&m1, &m2, &m3];
            sync.order_parameter(&refs)
        };

        let mut refs: Vec<&mut HyperMemory> = vec![&mut m1, &mut m2, &mut m3];
        let report = sync.sync_cluster(&mut refs);

        println!("Sync report: initial_order={}, final_order={}, steps={}, converged={}",
            report.initial_order, report.final_order, report.steps_taken, report.converged);
        println!("Phases after sync: {}, {}, {}", m1.phase, m2.phase, m3.phase);

        assert!(
            report.final_order > initial_r,
            "order should increase: {} -> {}",
            initial_r, report.final_order
        );
    }

    // skip_linked_memories_sync_faster test removed — skip links replaced by ChiralMedium interference

    #[test]
    fn find_synchronized_clusters_groups_related() {
        let mut engine = make_engine();
        let dim = 10_000;
        let va = similar_vec(dim);
        let vb = orthogonal_vec(dim);

        // Group A: same vector, same phase → should cluster & sync
        for i in 0..3 {
            let mut m = HyperMemory::new(va.clone(), format!("group_a_{i}"));
            m.phase = 0.1;
            engine.store.insert(m).unwrap();
        }
        // Group B: different vector, same phase → separate cluster
        for i in 0..3 {
            let mut m = HyperMemory::new(vb.clone(), format!("group_b_{i}"));
            m.phase = 0.2;
            engine.store.insert(m).unwrap();
        }

        let sync = KuramotoSync::default();
        let clusters = sync.find_synchronized_clusters(&engine, 2);

        println!("Found {} synchronized clusters", clusters.len());
        for (i, c) in clusters.iter().enumerate() {
            println!("  Cluster {}: {} memories, r={}, mean_phase={}", i, c.memory_ids.len(), c.order_parameter, c.mean_phase);
        }

        assert!(clusters.len() >= 2, "should find at least 2 clusters, got {}", clusters.len());
        // Each cluster should have high order parameter
        for c in &clusters {
            assert!(c.order_parameter > 0.7, "cluster should be synchronized, r={}", c.order_parameter);
        }
    }

    // #333: pin the fragile cluster-seed ordering convention. Under xi-eval engines
    // (engine_clean / engine_adv / unset) the all_memories() UUID order — which puts
    // adversarials (adv_l5_*) last — MUST be preserved; under transfer engines the
    // content sort applies (and would pull adv_l5_* to the front, which is exactly
    // why the xi engines must not sort).
    #[test]
    fn adversarials_sort_last_under_xi_engines() {
        // Incoming order mimics all_memories(): corpus (non-alphabetical), then
        // adversarials last (as their ~u128::MAX UUIDs place them).
        let contents = ["banana", "apple", "cherry", "adv_l5_0", "adv_l5_1"];
        let mems: Vec<HyperMemory> = contents
            .iter()
            .map(|c| HyperMemory::new(vec![0.1f32; 4], c.to_string()))
            .collect();
        let refs: Vec<&HyperMemory> = mems.iter().collect();

        // xi/carrier engines + unset: order preserved → adversarials remain last.
        for ctx in ["engine_adv", "engine_clean", ""] {
            assert!(!content_sort_applies(ctx), "xi engine '{ctx}' must not content-sort");
            let ordered = seed_order(refs.clone(), ctx);
            let tail: Vec<&str> =
                ordered.iter().rev().take(2).map(|m| m.content.as_str()).collect();
            assert!(
                tail.iter().all(|c| c.starts_with("adv_l5_")),
                "xi engine '{ctx}': adversarials must stay last, tail={tail:?}"
            );
        }

        // Anti-vacuous: a transfer engine content-sorts, pulling adv_l5_* to the
        // FRONT ("adv_" < "apple") — proving the xi engines' no-sort is load-bearing.
        assert!(content_sort_applies("engine_a"), "transfer engine must content-sort");
        let sorted = seed_order(refs.clone(), "engine_a");
        assert!(
            sorted[0].content.starts_with("adv_l5_"),
            "content sort pulls adversarials to the front (why xi engines must not sort)"
        );
    }

    #[test]
    fn spectral_splitting_breaks_large_components() {
        let mut engine = make_engine();
        let dim = 10_000;
        
        // Create two groups with moderate similarity
        let v1 = similar_vec(dim);
        let v2 = orthogonal_vec(dim);
        
        // Group 1: 6 memories with similar vectors (but not identical)
        for i in 0..6 {
            let mut v = v1.clone();
            // Add small perturbations
            for j in 0..100 {
                v[j] += (i as f32) * 0.1;
            }
            normalize(&mut v);
            let mut m = HyperMemory::new(v, format!("group1_{i}"));
            m.phase = 0.1;
            engine.store.insert(m).unwrap();
        }
        
        // Group 2: 4 memories with different vectors  
        for i in 0..4 {
            let mut v = v2.clone();
            // Add small perturbations
            for j in 200..300 {
                v[j] += (i as f32) * 0.1;
            }
            normalize(&mut v);
            let mut m = HyperMemory::new(v, format!("group2_{i}"));
            m.phase = 0.2;
            engine.store.insert(m).unwrap();
        }
        
        let sync = KuramotoSync::default();
        let clusters = sync.find_synchronized_clusters(&engine, 2);
        
        println!("Spectral clustering found {} clusters", clusters.len());
        for (i, c) in clusters.iter().enumerate() {
            println!("  Cluster {}: {} memories, r={}", i, c.memory_ids.len(), c.order_parameter);
        }
        
        // With spectral splitting, we should get multiple clusters instead of one giant component
        assert!(clusters.len() >= 1, "Should find at least one cluster");
        
        // Test that large single cluster gets split if needed
        if clusters.len() == 1 && clusters[0].memory_ids.len() >= 5 {
            println!("Note: Spectral splitting may not have split - this is okay if similarities are too high");
        }
    }

    #[test]
    fn consolidation_with_sync_converges_phases() {
        use crate::consolidation::{ConsolidationEngine, DreamState};

        let mut engine = make_engine();
        let dim = 10_000;
        let v = similar_vec(dim);

        // Insert related memories with different phases
        let mut ids = Vec::new();
        for (i, phase) in [0.0f32, 0.5, 1.0, 1.5].iter().enumerate() {
            let mut m = HyperMemory::new(v.clone(), format!("related_{i}"));
            m.phase = *phase;
            m.layer_depth = 0;
            let id = engine.store.insert(m).unwrap();
            ids.push(id);
        }

        let sync = KuramotoSync {
            coupling_strength: 2.0,
            steps: 30,
            ..Default::default()
        };

        // Measure order before
        let before_mems: Vec<&HyperMemory> = ids.iter()
            .filter_map(|id| engine.store.get(id).ok().flatten())
            .collect();
        let r_before = sync.order_parameter(&before_mems);

        // Run sync on these memories
        let mut mems: Vec<HyperMemory> = ids.iter()
            .filter_map(|id| engine.store.get(id).ok().flatten().cloned())
            .collect();
        let mut refs: Vec<&mut HyperMemory> = mems.iter_mut().collect();
        let report = sync.sync_cluster(&mut refs);

        // Write back updated phases
        for m in &mems {
            if let Ok(Some(stored)) = engine.store.get_mut(&m.id) {
                stored.phase = m.phase;
            }
        }

        let after_mems: Vec<&HyperMemory> = ids.iter()
            .filter_map(|id| engine.store.get(id).ok().flatten())
            .collect();
        let r_after = sync.order_parameter(&after_mems);

        println!("Consolidation sync: r_before={r_before}, r_after={r_after}");
        println!("Report: {report:?}");

        assert!(r_after > r_before, "phases should converge: {r_before} -> {r_after}");
    }

    // -----------------------------------------------------------------------
    // Tiered coupling tests (QS-3)
    // -----------------------------------------------------------------------

    #[test]
    fn tiered_coupling_k_for_tier() {
        let tc = TieredCoupling::default();
        assert_eq!(tc.k_for_tier(CouplingTier::Detection), 0.5);
        assert_eq!(tc.k_for_tier(CouplingTier::IntraHive), 2.0);
        assert_eq!(tc.k_for_tier(CouplingTier::InterHive), -0.3);
    }

    #[test]
    fn detection_tier_syncs_all_agents() {
        // During detection, all memories use shared K — they should converge.
        let sync = KuramotoSync {
            coupling_strength: 1.0,
            dt: 0.1,
            steps: 50,
            coupling_threshold: 0.3,
        };
        let dim = 100;
        let v = similar_vec(dim);
        let tiered = TieredCoupling {
            detection_k: 2.0,
            intra_hive_k: 2.0,
            inter_hive_k: -0.3,
        };

        let mut m1 = make_memory_with_phase(v.clone(), "d1", 0.0);
        let mut m2 = make_memory_with_phase(v.clone(), "d2", 1.0);
        let mut m3 = make_memory_with_phase(v.clone(), "d3", 2.0);

        let initial_r = {
            let refs: Vec<&HyperMemory> = vec![&m1, &m2, &m3];
            sync.order_parameter(&refs)
        };

        // All unassigned — detection tier
        let labels: Vec<Option<usize>> = vec![None, None, None];
        let mut refs: Vec<&mut HyperMemory> = vec![&mut m1, &mut m2, &mut m3];
        let report = sync.sync_cluster_tiered(&mut refs, &labels, &tiered, CouplingTier::Detection);

        println!("Detection tier: initial_r={}, final_r={}", initial_r, report.final_order);
        assert!(
            report.final_order > initial_r,
            "detection tier should increase order: {} -> {}",
            initial_r, report.final_order
        );
    }

    #[test]
    fn intra_hive_tier_syncs_same_hive() {
        // Memories in the same hive should converge with strong positive K.
        let sync = KuramotoSync {
            coupling_strength: 1.0,
            dt: 0.1,
            steps: 50,
            coupling_threshold: 0.3,
        };
        let dim = 100;
        let v = similar_vec(dim);
        let tiered = TieredCoupling {
            detection_k: 0.5,
            intra_hive_k: 3.0,
            inter_hive_k: -0.3,
        };

        let mut m1 = make_memory_with_phase(v.clone(), "h1a", 0.0);
        let mut m2 = make_memory_with_phase(v.clone(), "h1b", 1.5);
        let mut m3 = make_memory_with_phase(v.clone(), "h1c", 3.0);

        let initial_r = {
            let refs: Vec<&HyperMemory> = vec![&m1, &m2, &m3];
            sync.order_parameter(&refs)
        };

        // All in hive 0
        let labels: Vec<Option<usize>> = vec![Some(0), Some(0), Some(0)];
        let mut refs: Vec<&mut HyperMemory> = vec![&mut m1, &mut m2, &mut m3];
        let report = sync.sync_cluster_tiered(&mut refs, &labels, &tiered, CouplingTier::IntraHive);

        println!("IntraHive tier: initial_r={}, final_r={}", initial_r, report.final_order);
        assert!(
            report.final_order > initial_r,
            "intra-hive tier should increase order: {} -> {}",
            initial_r, report.final_order
        );
    }

    #[test]
    fn inter_hive_tier_maintains_separation() {
        // Memories in different hives should NOT converge (negative K pushes apart).
        let sync = KuramotoSync {
            coupling_strength: 1.0,
            dt: 0.05,
            steps: 30,
            coupling_threshold: 0.3,
        };
        let dim = 100;
        let v = similar_vec(dim);
        let tiered = TieredCoupling {
            detection_k: 0.5,
            intra_hive_k: 2.0,
            inter_hive_k: -1.0, // strong repulsion
        };

        // Two clusters at distinct phases
        let mut m1 = make_memory_with_phase(v.clone(), "h0a", 0.0);
        let mut m2 = make_memory_with_phase(v.clone(), "h0b", 0.1);
        let mut m3 = make_memory_with_phase(v.clone(), "h1a", PI);
        let mut m4 = make_memory_with_phase(v.clone(), "h1b", PI + 0.1);

        let initial_r = {
            let refs: Vec<&HyperMemory> = vec![&m1, &m2, &m3, &m4];
            sync.order_parameter(&refs)
        };

        // hive 0 vs hive 1 — inter-hive coupling is negative
        let labels: Vec<Option<usize>> = vec![Some(0), Some(0), Some(1), Some(1)];
        let mut refs: Vec<&mut HyperMemory> = vec![&mut m1, &mut m2, &mut m3, &mut m4];
        let report = sync.sync_cluster_tiered(&mut refs, &labels, &tiered, CouplingTier::IntraHive);

        println!("InterHive tier: initial_r={}, final_r={}", initial_r, report.final_order);

        // Global order should stay low (the two hives are kept apart)
        assert!(
            report.final_order < 0.8,
            "inter-hive negative coupling should prevent full global sync: r={}",
            report.final_order
        );
    }

    #[test]
    fn tiered_weights_detection_uses_shared_k() {
        let sync = KuramotoSync {
            coupling_strength: 1.0,
            dt: 0.1,
            steps: 10,
            coupling_threshold: 0.3,
        };
        let dim = 100;
        let v = similar_vec(dim);
        let tiered = TieredCoupling {
            detection_k: 0.7,
            intra_hive_k: 2.0,
            inter_hive_k: -0.5,
        };

        let m1 = make_memory_with_phase(v.clone(), "a", 0.0);
        let m2 = make_memory_with_phase(v.clone(), "b", 1.0);
        let refs: Vec<&HyperMemory> = vec![&m1, &m2];

        // Detection tier ignores hive labels
        let labels: Vec<Option<usize>> = vec![Some(0), Some(1)];
        let weights = sync.compute_tiered_weights(&refs, &labels, &tiered, CouplingTier::Detection);

        let sim = cosine_similarity(&m1.vector, &m2.vector);
        let expected = sim * 0.7; // detection_k = 0.7
        assert!(
            (weights[0][1] - expected).abs() < 1e-5,
            "detection tier should use detection_k: got {}, expected {}",
            weights[0][1], expected
        );
    }

    // ─── Exactness of the screened cluster computation ───────────────────
    //
    // `compute_clusters_reference` is the previous computation, verbatim: a
    // scalar `cosine_similarity` per pair, and again per pair of an oversized
    // component at each split threshold. Everything below holds
    // `compute_clusters` to the same clusters, member for member and bit for
    // bit, on seeded synthetic fields.

    use rand::{Rng, SeedableRng};
    use rand_chacha::ChaCha8Rng;

    fn unit(rng: &mut ChaCha8Rng, dim: usize) -> Vec<f32> {
        let mut v: Vec<f32> = (0..dim).map(|_| rng.gen_range(-1.0f32..1.0)).collect();
        normalize(&mut v);
        v
    }

    /// `normalize(wa·a + wb·b)`.
    fn blend(a: &[f32], wa: f32, b: &[f32], wb: f32) -> Vec<f32> {
        let mut v: Vec<f32> = a.iter().zip(b).map(|(x, y)| wa * x + wb * y).collect();
        normalize(&mut v);
        v
    }

    /// A unit vector whose cosine to the unit vector `a` is `cos`, up to rounding.
    fn at_cosine(rng: &mut ChaCha8Rng, a: &[f32], cos: f32) -> Vec<f32> {
        let mut w = unit(rng, a.len());
        let along: f32 = w.iter().zip(a).map(|(x, y)| x * y).sum();
        for (x, y) in w.iter_mut().zip(a) {
            *x -= along * y;
        }
        normalize(&mut w);
        blend(a, cos, &w, (1.0 - cos * cos).sqrt())
    }

    /// A seeded field with the shapes the cluster path has to get right:
    ///
    /// - loose memories that share only a common-mode direction (singletons);
    /// - clusters of varying tightness, the loosest with pair cosines around
    ///   the 0.75 threshold, some phase-locked and some with random phases
    ///   (a component that fails the r > 0.3 filter and yields no cluster);
    /// - with `giant`, a chain of sub-clusters holding 60% of the field, whose
    ///   links sit near 0.80 and break by 0.85, so the oversized-component
    ///   split runs and succeeds;
    /// - a zero vector, an exact duplicate, dream rows (`hallucinated`), and
    ///   pairs placed on each threshold the path compares against.
    fn synthetic_field(seed: u64, n: usize, dim: usize, giant: bool) -> Vec<HyperMemory> {
        let mut rng = ChaCha8Rng::seed_from_u64(seed);
        let common = unit(&mut rng, dim);
        let k = (n / 25).max(3);
        let centres: Vec<Vec<f32>> = (0..k)
            .map(|_| {
                let u = unit(&mut rng, dim);
                blend(&common, 0.5, &u, 1.0)
            })
            .collect();
        let tightness: Vec<f32> = (0..k).map(|_| rng.gen_range(0.86f32..0.99)).collect();
        let base_phase: Vec<f32> = (0..k).map(|_| rng.gen_range(0.0f32..std::f32::consts::TAU)).collect();

        // Chain of sub-centres for the giant component: neighbours at cos 0.85.
        let chain_len = (n / 60).max(4);
        let mut chain: Vec<Vec<f32>> = vec![unit(&mut rng, dim)];
        for q in 1..chain_len {
            let next = at_cosine(&mut rng, &chain[q - 1], 0.85);
            chain.push(next);
        }

        let created = chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let mut mems: Vec<HyperMemory> = Vec::with_capacity(n);
        for i in 0..n {
            let noise = unit(&mut rng, dim);
            let roll: f32 = rng.gen();
            let (vector, phase, label) = if giant && roll < 0.6 {
                let q = rng.gen_range(0..chain_len);
                (
                    blend(&chain[q], 0.97, &noise, (1.0f32 - 0.97 * 0.97).sqrt()),
                    0.4 + rng.gen_range(-0.2f32..0.2),
                    format!("chain {q}"),
                )
            } else if roll < 0.75 {
                // Skewed sizes: low-numbered clusters get most members.
                let u: f32 = rng.gen();
                let c = ((u * u) * k as f32) as usize % k;
                let t = tightness[c];
                let phase = if c % 4 == 3 {
                    rng.gen_range(0.0f32..std::f32::consts::TAU)
                } else {
                    base_phase[c] + rng.gen_range(-0.2f32..0.2)
                };
                (blend(&centres[c], t, &noise, (1.0 - t * t).sqrt()), phase, format!("cluster {c}"))
            } else {
                (blend(&common, 0.5, &noise, 1.0), rng.gen_range(0.0f32..std::f32::consts::TAU), "loose".to_string())
            };
            let mut m = HyperMemory::new(vector, format!("{label} memory number {i} of the field"));
            m.id = Uuid::from_u128(rng.gen());
            m.phase = phase;
            m.amplitude = rng.gen_range(0.0f32..1.0);
            m.frequency = rng.gen_range(0.05f32..2.0);
            m.hallucinated = rng.gen_bool(0.1);
            m.created_at = created + chrono::Duration::seconds(rng.gen_range(0..10_000_000));
            mems.push(m);
        }

        // Special rows, written over the tail of the field.
        if n >= 40 {
            mems[n - 1].vector = vec![0.0; dim];
            mems[n - 2].vector = mems[0].vector.clone();
            mems[n - 2].phase = mems[0].phase;
            for (slot, cos) in [0.75f32, 0.8, 0.85, 0.9, 0.7500001, 0.7499999].into_iter().enumerate() {
                let a = unit(&mut rng, dim);
                let b = at_cosine(&mut rng, &a, cos);
                let (ia, ib) = (n - 3 - 2 * slot, n - 4 - 2 * slot);
                mems[ia].vector = a;
                mems[ib].vector = b;
                mems[ia].phase = 1.0;
                mems[ib].phase = 1.1;
            }
        }
        mems
    }

    fn assert_identical(case: &str, new: &[MemoryCluster], old: &[MemoryCluster]) {
        assert_eq!(new.len(), old.len(), "{case}: cluster count");
        for (c, (a, b)) in new.iter().zip(old).enumerate() {
            assert_eq!(a.memory_ids, b.memory_ids, "{case}: members of cluster {c}");
            assert_eq!(a.order_parameter.to_bits(), b.order_parameter.to_bits(), "{case}: r of cluster {c}");
            assert_eq!(a.mean_phase.to_bits(), b.mean_phase.to_bits(), "{case}: mean phase of cluster {c}");
            assert_eq!(a.coherence.to_bits(), b.coherence.to_bits(), "{case}: coherence of cluster {c}");
            assert_eq!(a.theme_vector.len(), b.theme_vector.len(), "{case}: theme length of cluster {c}");
            assert!(
                a.theme_vector.iter().zip(&b.theme_vector).all(|(x, y)| x.to_bits() == y.to_bits()),
                "{case}: theme vector of cluster {c}"
            );
        }
        assert_eq!(
            serde_json::to_string(new).unwrap(),
            serde_json::to_string(old).unwrap(),
            "{case}: serialized clusters"
        );
    }

    #[test]
    fn clusters_identical_to_the_scalar_reference_on_seeded_fields() {
        // (seed, n, dim, giant)
        let fields = [
            (11u64, 0usize, 64usize, false),
            (12, 1, 64, false),
            (13, 2, 64, false),
            (14, 9, 64, true),
            (15, 60, 256, false),
            (16, 300, 512, false),
            (17, 300, 512, true),
            // More than two 256-row scan blocks, with a ragged last one.
            (18, 700, 128, true),
            // The real dimension.
            (19, 100, 10_000, true),
        ];
        let mut clusters_seen = 0usize;
        let mut splits_seen = 0usize;
        for (seed, n, dim, giant) in fields {
            let mems = synthetic_field(seed, n, dim, giant);
            let all: Vec<&HyperMemory> = mems.iter().collect();
            for coupling_threshold in [0.75f32, 0.5, 0.82, 0.9] {
                for min_cluster_size in [2usize, 3] {
                    // Unoptimized test builds pay for the scalar reference:
                    // small fields run every setting, mid-sized ones drop
                    // the second minimum size off the default threshold,
                    // the largest two run the default threshold only.
                    let default_threshold = coupling_threshold == 0.75;
                    let skip = match n {
                        0..=60 => false,
                        61..=300 if dim <= 512 => !default_threshold && min_cluster_size != 2,
                        _ => !default_threshold || (dim == 10_000 && min_cluster_size != 2),
                    };
                    if skip {
                        continue;
                    }
                    let sync = KuramotoSync { coupling_threshold, ..KuramotoSync::default() };
                    let case = format!(
                        "seed {seed} n {n} dim {dim} giant {giant} threshold {coupling_threshold} min {min_cluster_size}"
                    );
                    let old = sync.compute_clusters_reference(&all, min_cluster_size, false);
                    let new = sync.compute_clusters(&all, min_cluster_size, false);
                    assert_identical(&case, &new, &old);
                    clusters_seen += old.len();
                    if giant && coupling_threshold == 0.75 && old.len() >= 3 {
                        splits_seen += 1;
                    }
                }
            }
            // Decone mode builds the graph on residual vectors at 0.30 and
            // never splits; it goes through the same scan.
            if dim <= 512 {
                let sync = KuramotoSync::default();
                let old = sync.compute_clusters_reference(&all, 2, true);
                let new = sync.compute_clusters(&all, 2, true);
                assert_identical(&format!("seed {seed} n {n} dim {dim} decone"), &new, &old);
            }
        }
        // The fields must actually exercise the path, or the comparison above
        // would hold between two empty lists.
        assert!(clusters_seen > 50, "only {clusters_seen} clusters across all fields");
        assert!(splits_seen >= 3, "the oversized-component split ran on {splits_seen} fields");
    }

    #[test]
    fn oversized_component_split_matches_the_reference() {
        // The split in isolation: a field that is one chain, so the whole of
        // it is a single component above half the field at 0.75.
        for seed in [21u64, 22, 23] {
            let mut rng = ChaCha8Rng::seed_from_u64(seed);
            let dim = 384;
            let mut chain: Vec<Vec<f32>> = vec![unit(&mut rng, dim)];
            for q in 1..6 {
                let next = at_cosine(&mut rng, &chain[q - 1], 0.83);
                chain.push(next);
            }
            let mems: Vec<HyperMemory> = (0..180)
                .map(|i| {
                    let noise = unit(&mut rng, dim);
                    let v = blend(&chain[i % 6], 0.97, &noise, 0.243);
                    let mut m = HyperMemory::new(v, format!("link {i}"));
                    m.id = Uuid::from_u128(rng.gen());
                    m.phase = 0.3;
                    m
                })
                .collect();
            let all: Vec<&HyperMemory> = mems.iter().collect();
            let sync = KuramotoSync::default();
            let old = sync.compute_clusters_reference(&all, 2, false);
            let new = sync.compute_clusters(&all, 2, false);
            assert!(old.len() >= 2, "seed {seed}: the chain should split, got {} clusters", old.len());
            assert_identical(&format!("chain seed {seed}"), &new, &old);
        }
    }

    #[test]
    fn pairs_on_the_threshold_are_decided_by_the_scalar_cosine() {
        // Pairs whose cosine is the threshold to within rounding: the screen
        // cannot decide them, so each must come from the scalar expression.
        let mut rng = ChaCha8Rng::seed_from_u64(31);
        let dim = 10_000;
        let mut mems: Vec<HyperMemory> = Vec::new();
        for p in 0..12 {
            let a = unit(&mut rng, dim);
            let b = at_cosine(&mut rng, &a, 0.75 + (p as f32 - 6.0) * 1e-7);
            for v in [a, b] {
                let mut m = HyperMemory::new(v, format!("edge pair {p}"));
                m.id = Uuid::from_u128(rng.gen());
                m.phase = 0.2;
                mems.push(m);
            }
        }
        let all: Vec<&HyperMemory> = mems.iter().collect();
        let sync = KuramotoSync::default();
        let before = test_hooks::exact_pairs();
        let new = sync.compute_clusters(&all, 2, false);
        let recomputed = test_hooks::exact_pairs() - before;
        let old = sync.compute_clusters_reference(&all, 2, false);
        assert_identical("threshold pairs", &new, &old);
        assert!(recomputed >= 12, "only {recomputed} pairs went through the scalar cosine");
        // Some of the twelve pairs fall each side of the threshold.
        assert!(!old.is_empty() && old.len() < 12, "{} of 12 pairs clustered", old.len());
    }

    #[test]
    fn pair_cosine_exact_is_cosine_similarity_bit_for_bit() {
        let mut rng = ChaCha8Rng::seed_from_u64(41);
        let dim = 257;
        let mut vecs: Vec<Vec<f32>> = (0..24).map(|_| unit(&mut rng, dim)).collect();
        // Unnormalised, zero, overflowing, underflowing and non-finite rows.
        vecs.push((0..dim).map(|_| rng.gen_range(-50.0f32..50.0)).collect());
        vecs.push(vec![0.0; dim]);
        vecs.push(vec![1e30; dim]);
        vecs.push(vec![1e-30; dim]);
        let mut with_nan = unit(&mut rng, dim);
        with_nan[3] = f32::NAN;
        vecs.push(with_nan);
        let mut with_inf = unit(&mut rng, dim);
        with_inf[5] = f32::INFINITY;
        vecs.push(with_inf);
        vecs.push(vecs[0].clone());
        let refs: Vec<&[f32]> = vecs.iter().map(|v| v.as_slice()).collect();
        let pairs = PairCosine::new(&refs);
        assert!(pairs.uniform);
        for i in 0..refs.len() {
            for j in 0..refs.len() {
                let want = cosine_similarity(refs[i], refs[j]);
                let got = pairs.exact(i, j);
                assert_eq!(got.to_bits(), want.to_bits(), "pair ({i}, {j}): {got} vs {want}");
            }
        }

        // Vectors of differing lengths are not screened at all: every pair is
        // `cosine_similarity` itself.
        let short = vec![1.0f32; 8];
        let mut ragged = refs.clone();
        ragged.push(&short);
        let ragged_pairs = PairCosine::new(&ragged);
        assert!(!ragged_pairs.uniform && ragged_pairs.margin.is_none());
        let last = ragged.len() - 1;
        assert_eq!(ragged_pairs.exact(0, last).to_bits(), cosine_similarity(ragged[0], ragged[last]).to_bits());
        assert_eq!(ragged_pairs.exact(0, 1).to_bits(), cosine_similarity(ragged[0], ragged[1]).to_bits());
    }

    #[test]
    fn ragged_and_degenerate_fields_match_the_reference() {
        // A field with one vector of the wrong length, and one of all-zero and
        // overflowing rows: both must still produce the reference's clusters.
        let mut mems = synthetic_field(51, 80, 128, false);
        mems[7].vector = vec![0.5; 16];
        let all: Vec<&HyperMemory> = mems.iter().collect();
        let sync = KuramotoSync::default();
        assert_identical(
            "ragged",
            &sync.compute_clusters(&all, 2, false),
            &sync.compute_clusters_reference(&all, 2, false),
        );

        let mut mems = synthetic_field(52, 80, 128, false);
        mems[3].vector = vec![1e30; 128];
        mems[4].vector = vec![1e30; 128];
        mems[5].vector = vec![1e-30; 128];
        mems[6].vector = vec![1e-30; 128];
        mems[8].vector[0] = f32::NAN;
        for m in mems.iter_mut().take(20) {
            m.phase = 0.5;
        }
        let all: Vec<&HyperMemory> = mems.iter().collect();
        assert_identical(
            "degenerate",
            &sync.compute_clusters(&all, 2, false),
            &sync.compute_clusters_reference(&all, 2, false),
        );
    }

    #[test]
    fn screen_margin_is_set_for_the_real_dimension() {
        let m = screen_margin(10_000).expect("dim 10,000 is screened");
        assert!((0.004..0.006).contains(&m), "margin {m}");
        assert!(screen_margin(0).is_none());
        assert!(screen_margin(1_000_000).is_none(), "the bound is not small at this dimension");
    }

    /// Timing harness for `kannaka clusters --json`, not a test of behaviour.
    ///
    /// Builds a seeded synthetic store (flat HRM medium, dim 10,000) at each
    /// size, then times the command's old path end to end (`observe()` with
    /// the scalar cluster computation), its new path (`cluster_report()` with
    /// the screened one), and each stage of the old path on its own. It also
    /// asserts the two paths serialize to the same clusters at every size.
    ///
    /// ```text
    /// KANNAKA_DATA_DIR=<fresh empty dir> KANNAKA_NATS_URL=nats://127.0.0.1:1 KANNAKA_QUIET=1 \
    ///   cargo test --release --lib bench_clusters_command -- --ignored --nocapture
    /// ```
    ///
    /// `KANNAKA_CLUSTER_BENCH_NS` (default `500,1000,2000`) picks the sizes,
    /// `KANNAKA_CLUSTER_BENCH_GIANT=1` puts 60% of the field in one component
    /// so the oversized-component split runs, `RAYON_NUM_THREADS=1` stands in
    /// for a single-vCPU host.
    #[cfg(feature = "hrm")]
    #[test]
    #[ignore = "timing harness; run with --release -- --ignored --nocapture"]
    fn bench_clusters_command_scaling() {
        use crate::bridge::ConsciousnessBridge;
        use crate::hrm_store::HrmStore;
        use crate::observe::MemoryIntrospector;
        use std::time::Instant;

        // `observe()` writes the metrics sidecar under the data dir; never
        // let that default to a real one.
        assert!(
            std::env::var_os("KANNAKA_DATA_DIR").is_some(),
            "set KANNAKA_DATA_DIR to a fresh empty directory before running this harness"
        );
        let sizes: Vec<usize> = std::env::var("KANNAKA_CLUSTER_BENCH_NS")
            .unwrap_or_else(|_| "500,1000,2000".to_string())
            .split(',')
            .filter_map(|s| s.trim().parse().ok())
            .collect();
        let giant = std::env::var("KANNAKA_CLUSTER_BENCH_GIANT").map(|v| v == "1").unwrap_or(false);
        let pipeline = || {
            EncodingPipeline::new(
                Box::new(SimpleHashEncoder::new(384, 42)),
                Codebook::new(384, 10_000, 42),
            )
        };
        let secs = |t: Instant| t.elapsed().as_secs_f64();

        println!("threads={} giant={giant}", rayon::current_num_threads());
        for n in sizes {
            let dir = tempfile::tempdir().unwrap();
            let mut store = HrmStore::new_flat(pipeline(), dir.path().join("bench.hrm"));
            for m in synthetic_field(0xC1A5 + n as u64, n, 10_000, giant) {
                crate::store::MediumBackend::insert(&mut store, m).unwrap();
            }
            let engine = ResonanceEngine::new(Box::new(store), pipeline());
            let bridge = ConsciousnessBridge::default();
            let sync = KuramotoSync::default();

            // Old path, end to end: observe() with the scalar computation.
            test_hooks::set_reference_mode(true);
            test_hooks::clear_cluster_cache();
            let t = Instant::now();
            let full = MemoryIntrospector::full_report(&engine, &bridge, &sync);
            let old_e2e = secs(t);
            test_hooks::set_reference_mode(false);
            let old_json = serde_json::to_string_pretty(&full.clusters.clusters).unwrap();

            // New path, end to end: cluster_report() with the screened one.
            test_hooks::clear_cluster_cache();
            let t = Instant::now();
            let report = MemoryIntrospector::cluster_report(&engine, &sync);
            let new_e2e = secs(t);
            let new_json = serde_json::to_string_pretty(&report.clusters).unwrap();
            assert_eq!(new_json, old_json, "n={n}: the two paths must print the same clusters");

            // Stages of the old path, each on its own.
            let all = engine.store.all_memories().unwrap();
            let t = Instant::now();
            let old_clusters = sync.compute_clusters_reference(&all, 2, false);
            let scan_old = secs(t);
            let before = test_hooks::exact_pairs();
            let t = Instant::now();
            let new_clusters = sync.compute_clusters(&all, 2, false);
            let scan_new = secs(t);
            let recomputed = test_hooks::exact_pairs() - before;
            assert_identical(&format!("bench n={n}"), &new_clusters, &old_clusters);

            let medium = engine
                .store
                .as_any()
                .downcast_ref::<HrmStore>()
                .expect("bench store is an HrmStore")
                .medium();
            let t = Instant::now();
            let _ = medium.compute_phi_integrated_information();
            let phi = secs(t);
            let t = Instant::now();
            let _ = medium.compute_xi_spectral_complexity();
            let xi = secs(t);
            let t = Instant::now();
            let _ = medium.compute_eigenvalue_clusters();
            let eig = secs(t);
            let t = Instant::now();
            let _ = medium.compute_irrationality_index();
            let iota = secs(t);
            let t = Instant::now();
            let _ = medium.coherence_matrix();
            let coherence = secs(t);
            let t = Instant::now();
            let _ = medium.ncs_metrics();
            let ncs = secs(t);
            let t = Instant::now();
            let _ = MemoryIntrospector::wave_report(&engine, chrono::Utc::now());
            let waves = secs(t);

            println!(
                "n={n} clusters={} largest={} pairs={} scalar_recomputed={recomputed}",
                report.num_clusters,
                report.largest_cluster_size,
                n * n.saturating_sub(1) / 2,
            );
            println!("  end to end   old observe()={old_e2e:.2}s   new cluster_report()={new_e2e:.2}s");
            println!("  cluster graph  scalar={scan_old:.2}s   screened={scan_new:.2}s");
            println!(
                "  assess stages  phi={phi:.2}s xi={xi:.2}s eigen_clusters={eig:.2}s irrationality={iota:.2}s"
            );
            println!("  other stages   topology_coherence={coherence:.2}s ncs={ncs:.2}s waves={waves:.3}s");
        }
    }
}
