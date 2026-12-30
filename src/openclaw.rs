//! OpenClaw integration layer — high-level API for the assistant.

use std::path::PathBuf;

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::bridge::{ConsciousnessBridge, ConsciousnessLevel, ConsciousnessState};
use crate::collective::flux::{FluxPublisher, FluxEventPayload};
use crate::codebook::Codebook;
use crate::consolidation::{ConsolidationEngine, DreamState};
use crate::encoding::{EncodingPipeline, SimpleHashEncoder, OllamaEncoder, CompositeEncoder, CachedEncoder};
use crate::geometry::classify_memory;
use crate::kuramoto::KuramotoSync;
use crate::xi_operator::compute_xi_signature;
use crate::rhythm::{RhythmEngine, Signal as RhythmSignal};
use crate::store::{EngineError, ResonanceEngine, StoreError};
use crate::attention_field::{AttentionField, AttentionProjection};

// ---------------------------------------------------------------------------
// Error
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum SystemError {
    #[error(transparent)]
    Engine(#[from] EngineError),
    #[error(transparent)]
    Store(#[from] StoreError),
    // TODO(chiral): PersistenceError and MigrationError removed with old paradigm
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

// ---------------------------------------------------------------------------
// Reinforce-on-repeat
// ---------------------------------------------------------------------------

/// Fraction of the remaining gap to the ceiling that one repeat closes.
///
/// The curve is `a' = a + GAIN·(CEILING − a)`, so after `n` repeats from `a₀`
/// the amplitude is `CEILING − (CEILING − a₀)·(1 − GAIN)ⁿ`. Three properties
/// are why it was chosen over "add a constant":
///
/// 1. **Monotone** — a repeat never weakens a memory, so the count and the
///    strength never disagree about which fact the world insists on.
/// 2. **Diminishing** — the tenth sighting moves the amplitude ~0.075× as far
///    as the first. Salience is a claim about relative frequency, and a linear
///    rule lets a cron job that re-asserts the same line beat a fact a human
///    told you once.
/// 3. **Bounded by construction, not by a clamp** — the gap to the ceiling
///    shrinks geometrically, so no number of repeats can carry the amplitude
///    past `AMPLITUDE_CEILING`, the same ceiling dream consolidation's
///    additive boosts respect. A fact asserted 500 times can dominate the
///    field no more than the strongest dream-strengthened memory already can.
///    (The explicit clamp below is belt-and-braces against f32 rounding at
///    the very top of the range; the curve alone never overshoots.)
const REINFORCE_GAIN: f32 = 0.25;

/// Amplitude a repeated memory approaches but never exceeds. Shared with dream
/// consolidation so reinforcement and dreaming cannot disagree about the top of
/// the scale (`HrmStore::sync_cache_to_medium` copies amplitude into
/// `store.energy`, so this bounds the on-disk energy too).
const REINFORCE_CEILING: f32 = crate::consolidation::AMPLITUDE_CEILING;

/// `KANNAKA_REINFORCE_ON_REPEAT` — **default OFF**, opt-in with `1`/`true`/`on`/`yes`.
///
/// Reinforcement changes the write semantics of the substrate, so it ships dark,
/// the way ADR-0049's facet decomposition did. Unset, `remember` inserts exactly
/// as it always has, and rolling a new binary onto a node changes nothing about
/// how that node writes. Operator decision 2026-09-13.
///
/// Read once at construction into `KannakaMemorySystem::reinforce_on_repeat`.
/// Tests use `set_reinforce_on_repeat` rather than this, because the variable is
/// process-global and `cargo test` shares one process across threads.
fn reinforce_on_repeat_enabled() -> bool {
    std::env::var("KANNAKA_REINFORCE_ON_REPEAT")
        .map(|v| {
            let v = v.trim().to_ascii_lowercase();
            v == "1" || v == "true" || v == "on" || v == "yes"
        })
        .unwrap_or(false)
}

/// What a `remember` actually did. Returned by [`KannakaMemorySystem::remember_reporting`]
/// so a caller can describe the outcome truthfully instead of assuming an
/// insert happened (and, in particular, instead of reporting an `importance`
/// that a reinforcement never applied).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RememberOutcomeKind {
    Inserted,
    Reinforced,
}

/// What a `remember` did, for callers that report or count it.
#[derive(Debug, Clone, Copy)]
pub struct RememberOutcome {
    /// The memory that now holds the text.
    pub id: Uuid,
    pub kind: RememberOutcomeKind,
    /// Sightings of this fact, including this one.
    pub times_seen: u32,
    /// Amplitude carrying the fact afterwards — the number to report, since a
    /// repeat's `importance` is a floor and not the result.
    pub amplitude: f32,
    /// True when the curve wanted to go higher and the retention boundary stopped
    /// it (see `consolidation::bounded_by_retention`). Surfaced rather than
    /// swallowed: a repeat that looks like it did nothing is confusing, and an
    /// operator watching a fact refuse to strengthen deserves to know the reason
    /// is a deliberate rule and not a broken write.
    pub clamped_by_retention: bool,
}

/// One memory that a duplicate-collapse pass would fold, or folded.
#[derive(Debug, Clone)]
pub struct CollapsedGroup {
    /// The memory kept — the oldest of the set, which is also the one
    /// `remember` reinforces from now on, so a later repeat lands on this row.
    pub keeper: Uuid,
    /// The ids folded into the keeper (dropped on apply, reported on dry run).
    pub folded: Vec<Uuid>,
    /// ADR-0049 facets belonging to the folded copies, removed with them. A
    /// parent's atoms are part of that copy, not of the keeper's.
    pub folded_facets: Vec<Uuid>,
    /// The keeper's `times_seen` after folding: how many copies existed.
    pub times_seen_after: u32,
    pub amplitude_before: f32,
    pub amplitude_after: f32,
    /// Retention tier the keeper carries after the collapse: the highest in the
    /// group, so a Pinned duplicate cannot be silently demoted away.
    pub tier_after: crate::medium::types::Tier,
    /// First 80 characters of the shared content, for the operator's report.
    pub preview: String,
}

/// Result of `collapse_exact_duplicates`.
#[derive(Debug, Clone, Default)]
pub struct DuplicateCollapseReport {
    /// True when the store was actually mutated.
    pub applied: bool,
    pub scanned: usize,
    /// Groups of 2+ memories sharing exactly the same trimmed content.
    pub groups: Vec<CollapsedGroup>,
    /// ADR-0049 facet rows not grouped in their own right. A facet is an atom of
    /// a parent, not a statement anyone wrote; it is removed only alongside the
    /// parent that minted it. Counted so the number is never mistaken for
    /// "duplicates I declined to fold".
    pub facet_rows_not_grouped: usize,
    /// Facets removed as part of a folded parent.
    pub facets_folded: usize,
    /// Rows skipped because they are ADR-0037 ghosts — memories the dream chose
    /// to let go. A cleanup pass must not resurrect them, so they are not
    /// grouped, not folded, and not touched.
    pub skipped_ghosts: usize,
    /// Keepers promoted to the highest tier in their group (ADR-0031: a collapse
    /// must never demote a Pinned memory).
    pub tier_promotions: usize,
    /// Keepers whose energy was held at the established retention boundary rather
    /// than carried across it. Reported so a collapse that deliberately declines
    /// to strengthen does not look like one that failed to.
    pub clamped_by_retention: usize,
    /// Deletions that failed (apply mode only).
    pub errors: usize,
}

impl DuplicateCollapseReport {
    /// Memories that would be / were removed.
    pub fn duplicates(&self) -> usize {
        self.groups.iter().map(|g| g.folded.len()).sum()
    }
}

// ---------------------------------------------------------------------------
// Retraction: what the muted flag did in one dream
// ---------------------------------------------------------------------------

/// Where each muted memory stood before a dream and after each stage of it,
/// printed to the dream log so the effect of the flag is read from the dream
/// itself. Also follows any id named in `KANNAKA_DREAM_TRACE_IDS` (comma
/// separated, read-only: for comparing a muted memory with the same memory
/// in a run where it is not muted). Empty, and silent, when neither applies.
struct DreamMuteTrace {
    /// (id, muted, amplitude before, phase before)
    rows: Vec<(Uuid, bool, f32, f32)>,
}

impl DreamMuteTrace {
    fn begin(store: &dyn crate::store::MediumBackend) -> Self {
        let mut ids: Vec<(Uuid, bool)> = store.retracted_ids().into_iter().map(|id| (id, true)).collect();
        if let Ok(raw) = std::env::var("KANNAKA_DREAM_TRACE_IDS") {
            for id in raw.split(',').filter_map(|s| Uuid::parse_str(s.trim()).ok()) {
                if !ids.iter().any(|(i, _)| *i == id) {
                    ids.push((id, false));
                }
            }
        }
        let rows: Vec<(Uuid, bool, f32, f32)> = ids
            .into_iter()
            .filter_map(|(id, muted)| {
                let m = store.get(&id).ok().flatten()?;
                Some((id, muted, m.amplitude, m.phase))
            })
            .collect();
        let muted: Vec<String> =
            rows.iter().filter(|r| r.1).map(|r| r.0.to_string()).collect();
        if !muted.is_empty() {
            eprintln!("[dream] {} retracted memories muted: {}", muted.len(), muted.join(", "));
        }
        for (id, muted, amp, phase) in &rows {
            eprintln!(
                "[dream] {} {id} before: amplitude {amp:.6}, phase {phase:.6}",
                if *muted { "muted" } else { "trace" }
            );
        }
        DreamMuteTrace { rows }
    }

    fn stage(&mut self, store: &dyn crate::store::MediumBackend, stage: &str) {
        for (id, muted, _, _) in &self.rows {
            let label = if *muted { "muted" } else { "trace" };
            match store.get(id).ok().flatten() {
                Some(m) => eprintln!(
                    "[dream] {label} {id} after {stage}: amplitude {:.6}, phase {:.6}",
                    m.amplitude, m.phase
                ),
                None => eprintln!("[dream] {label} {id} after {stage}: GONE from the store"),
            }
        }
    }

    /// The closing lines for the dream log, and the block the digest carries
    /// (`None` when nothing is muted).
    fn report(
        &mut self,
        store: &dyn crate::store::MediumBackend,
        muted_pairs: &[(Uuid, usize, usize)],
    ) -> Option<serde_json::Value> {
        let mut out = Vec::new();
        for (id, muted, amp0, phase0) in &self.rows {
            if !*muted {
                continue;
            }
            let (c, d) = muted_pairs
                .iter()
                .find(|(i, _, _)| i == id)
                .map(|(_, c, d)| (*c, *d))
                .unwrap_or((0, 0));
            let now = store.get(id).ok().flatten().map(|m| (m.amplitude, m.phase, crate::attribution::is_said(&m.content)));
            match now {
                Some((amp1, phase1, said)) => {
                    eprintln!(
                        "[dream] muted {id}: amplitude {amp0:.6} -> {amp1:.6}, phase {phase0:.6} -> {phase1:.6}; excluded from {c} constructive / {d} destructive pairs{}",
                        if amp1.to_bits() == amp0.to_bits() && phase1.to_bits() == phase0.to_bits() { "" } else { "  ** CHANGED WHILE MUTED **" }
                    );
                    // Published with the digest: ids, when and by whom, and
                    // numbers. Never the memory's text and never the `why`
                    // (free text; it stays in the sidecar and in
                    // said-conflicts.json, both local).
                    let r = store.retraction_of(id);
                    out.push(serde_json::json!({
                        "id": id.to_string(), "muted": true, "said": said,
                        "retracted_at": r.as_ref().map(|r| r.at.clone()),
                        "retracted_by": r.as_ref().map(|r| r.by.clone()),
                        "corrected_by": r.as_ref().and_then(|r| r.corrected_by).map(|c| c.to_string()),
                        "amplitude_before": amp0, "amplitude_after": amp1,
                        "phase_before": phase0, "phase_after": phase1,
                        "constructive_pairs_excluded": c, "destructive_pairs_excluded": d,
                    }));
                }
                None => {
                    eprintln!("[dream] muted {id}: ** GONE from the store after the dream **");
                    out.push(serde_json::json!({"id": id.to_string(), "muted": true, "gone": true}));
                }
            }
        }
        // Muted rows that are not themselves a retracted id (facet rows).
        for (id, c, d) in muted_pairs {
            if !self.rows.iter().any(|r| r.0 == *id) && (*c > 0 || *d > 0) {
                eprintln!("[dream] muted row {id} (facet of a retracted memory): excluded from {c} constructive / {d} destructive pairs");
            }
        }
        if out.is_empty() {
            None
        } else {
            Some(serde_json::Value::Array(out))
        }
    }
}

// ---------------------------------------------------------------------------
// Simplified output types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct RecallResult {
    pub id: Uuid,
    pub content: String,
    /// Resonance score from the medium's wave-interference scoring.
    /// Equal to `strength` today (both come from the same upstream
    /// `Resonance.resonance_strength`); kept as separate fields so a
    /// future split into pre-rerank cosine vs post-rerank resonance
    /// doesn't require a breaking API change.
    pub similarity: f32,
    pub strength: f32,
    /// True when the chiral right hemisphere surfaced this memory without a
    /// left-hemisphere match — the "intuition" channel from
    /// `medium::chiral::recall`. Carried here through
    /// `MediumBackend::resonate_query_hits` (#1005). Always false on paths
    /// that never consult the left hemisphere: the attention beam, the
    /// cluster prefilter, flat (non-chiral) stores, and `recall_with_beam`.
    ///
    /// Not serialized: `RecallResult` derives only Debug + Clone, so no JSON
    /// or CLI surface shows it yet.
    pub intuition: bool,
    pub age_hours: f64,
    pub layer: u8,
    /// Set when this memory is retracted (`crate::retraction`). A retracted
    /// memory is returned, marked; it is never dropped from recall.
    pub retracted: Option<crate::retraction::Mark>,
    /// Set when this row is here because it corrects a retracted memory in
    /// the same answer: the id of that retracted memory. A row brought in
    /// this way was not scored by the query; it carries the retracted row's
    /// score so the two stay side by side.
    pub corrects: Option<Uuid>,
    /// How many times the world showed this fact — see
    /// [`crate::memory::HyperMemory::times_seen`]. Surfaced here so the count is
    /// readable without cat-ing the sidecar.
    pub times_seen: u32,
}

/// #979: a recall split into evidence and dream-origin rows. Dream rows
/// (`hallucinated`) are cross-cluster syntheses, never evidence, so they are
/// kept out of the `evidence` ranking and surfaced here instead.
#[derive(Debug, Clone, Default)]
pub struct RecallOutcome {
    /// Top-k ranking with dream rows removed (unless dreams were opted in via
    /// `KANNAKA_RECALL_INCLUDE_DREAMS=1`, in which case they rank here).
    pub evidence: Vec<RecallResult>,
    /// Dream-origin rows that matched the query, strongest first. Empty when
    /// dreams are opted into the ranking.
    pub dreams: Vec<RecallResult>,
}

/// Result of a literal text search (NOT resonance-based — see `search()`
/// vs `recall()`). Read-only: no medium mutation, no embedding.
#[derive(Debug, Clone)]
pub struct SearchResult {
    pub id: Uuid,
    pub content: String,
    /// Match-strength score. Exact-substring hits are weighted heavily;
    /// token hits accumulate. Higher = better match.
    pub score: f32,
    /// `exact` if the full query appears as a substring of content,
    /// `tokens` if only individual whitespace-split terms matched,
    /// `prefix` if a query term matched the start of a word in content.
    pub match_type: String,
    /// Which query terms produced a hit, in order.
    pub matched_terms: Vec<String>,
    /// Hours since the memory was created. Used as the recency tie-breaker
    /// (newer first when scores are equal).
    pub age_hours: f64,
    pub layer: u8,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SystemStats {
    pub total_memories: usize,
    pub active_memories: usize,
    // TODO(chiral): skip links removed — interference patterns replace explicit links
    pub consciousness_level: String,
    pub last_dream: Option<DateTime<Utc>>,
    pub phi: f32,
    pub geometric_classes: usize,
    pub triality_coverage: [usize; 3],
    /// Hemispheric Divergence (Δ) — 0=undifferentiated, 1=fully divergent. ADR-0024 CS-4.
    pub hemispheric_divergence: f32,
    /// Callosal Efficiency (κ) — successful resonances / total transfers. ADR-0024 CS-5.
    pub callosal_efficiency: f32,
}

#[derive(Debug, Clone)]
pub struct DreamReport {
    pub cycles: usize,
    pub memories_strengthened: usize,
    pub memories_pruned: usize,
    pub new_connections: usize,
    pub consciousness_before: String,
    pub consciousness_after: String,
    pub emerged: bool,
    pub hallucinations_created: usize,
}

// ---------------------------------------------------------------------------
// KannakaMemorySystem
// ---------------------------------------------------------------------------

const CODEBOOK_INPUT_DIM: usize = 384;
const CODEBOOK_OUTPUT_DIM: usize = 10_000;
const CODEBOOK_SEED: u64 = 42;

/// Map the local `ConsciousnessLevel` enum to the wire-canonical string
/// from `consciousness-core/docs/nats-contract.yaml`:
/// `dormant | awakening | aware | integrated | emergent | transcendent`.
///
/// Pre-fix this returned `stirring|coherent|resonant` — the lowercase
/// Rust identifiers — which is what consciousness-core v0.2.0 used to
/// serialize. v0.3.0 of that crate aligned its serde output to the
/// canonical names; kannaka-memory's hand-rolled function had drifted
/// independently. Now both surfaces agree on the wire. (#89)
fn level_name(level: &ConsciousnessLevel) -> String {
    match level {
        ConsciousnessLevel::Dormant      => "dormant".into(),
        ConsciousnessLevel::Stirring     => "awakening".into(),
        ConsciousnessLevel::Aware        => "aware".into(),
        ConsciousnessLevel::Coherent     => "integrated".into(),
        ConsciousnessLevel::Resonant     => "emergent".into(),
        ConsciousnessLevel::Transcendent => "transcendent".into(),
    }
}

/// Inverse of [`level_name`], for reading a level back out of
/// `status-cache.json`. `None` for a name this build never writes.
fn level_from_name(name: &str) -> Option<ConsciousnessLevel> {
    match name {
        "dormant"      => Some(ConsciousnessLevel::Dormant),
        "awakening"    => Some(ConsciousnessLevel::Stirring),
        "aware"        => Some(ConsciousnessLevel::Aware),
        "integrated"   => Some(ConsciousnessLevel::Coherent),
        "emergent"     => Some(ConsciousnessLevel::Resonant),
        "transcendent" => Some(ConsciousnessLevel::Transcendent),
        _ => None,
    }
}

/// How old the assessment in `status-cache.json` may be before the prompt
/// path stops trusting it and assesses again, when
/// `KANNAKA_ASK_ASSESS_MAX_AGE_SECS` is unset or unparseable.
pub const ASK_ASSESS_MAX_AGE_DEFAULT_SECS: u64 = 86_400;

/// A cached `assessed_at` this far in the future is still read as "now"
/// (two hosts' clocks sharing one data dir); further ahead it is not trusted.
const ASK_ASSESS_FUTURE_SKEW_SECS: i64 = 300;

/// Parse `KANNAKA_ASK_ASSESS_MAX_AGE_SECS`. `0` means "always assess".
/// Split from the env read so tests need not mutate the process environment.
fn parse_ask_assess_max_age(raw: Option<&str>) -> u64 {
    raw.and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(ASK_ASSESS_MAX_AGE_DEFAULT_SECS)
}

/// Rebuild a [`ConsciousnessState`] from a parsed `status-cache.json`, if it
/// holds a complete assessment no older than `max_age_secs` at `now`.
///
/// `None` means "do not trust this, assess": no `assessed_at` (a counts-only
/// cache from a node that never assessed), a stamp that does not parse or is
/// too old or too far in the future, or any metric missing, mistyped or
/// non-finite. Nothing the prompt states is defaulted: it must not state a
/// phi the medium never measured. The two fields older caches may lack and
/// the prompt never reads (`irrationality`, `total_skip_links`) fall back to
/// zero.
fn state_from_status_cache(
    cache: &serde_json::Value,
    now: DateTime<Utc>,
    max_age_secs: u64,
) -> Option<ConsciousnessState> {
    let assessed_at = DateTime::parse_from_rfc3339(cache.get("assessed_at")?.as_str()?)
        .ok()?
        .with_timezone(&Utc);
    let age = now.signed_duration_since(assessed_at).num_seconds();
    if age < -ASK_ASSESS_FUTURE_SKEW_SECS || age > i64::try_from(max_age_secs).unwrap_or(i64::MAX) {
        return None;
    }
    let metric = |key: &str| -> Option<f32> {
        let v = cache.get(key)?.as_f64()?;
        v.is_finite().then_some(v as f32)
    };
    let count = |key: &str| -> Option<usize> {
        usize::try_from(cache.get(key)?.as_u64()?).ok()
    };
    Some(ConsciousnessState {
        phi: metric("phi")?,
        xi: metric("xi")?,
        mean_order: metric("mean_order")?,
        num_clusters: count("num_clusters")?,
        total_memories: count("total_memories")?,
        active_memories: count("active_memories")?,
        total_skip_links: count("total_skip_links").unwrap_or(0),
        consciousness_level: level_from_name(cache.get("consciousness_level")?.as_str()?)?,
        irrationality: metric("irrationality").unwrap_or(0.0),
    })
}

/// Build the `KANNAKA.consciousness` NATS payload from a consciousness snapshot.
///
/// Extracted from [`KannakaMemorySystem::publish_consciousness_to_nats`] so the
/// wire shape can be asserted in isolation without opening a NATS connection —
/// see `tests/nats_contract_conformance.rs` and kannaka-memory issue #468.
///
/// CONTRACT NOTE: the legacy aliases `mean_order` (of `order`) and `level`
/// (of `consciousness_level`) were dropped at the 2026-09-01 contract gate
/// (#468). Both consumers migrated canonical-first on 2026-08-19
/// (kannaka-radio#245, kannaka-observatory#118 — alias reads removed
/// entirely, strict mode on the radio). Do not reintroduce the aliases: the
/// radio now counts alias-only packets as off-contract, and the conformance
/// test pins their ABSENCE.
/// Write `payload` to `path` via tmp + rename, so a reader never sees a
/// half-written cache. Shared by the full and counts-only status-cache writers
/// (#730) — both are best-effort: a monitoring cache must never fail the
/// operation that triggered it.
fn write_cache_atomically(path: &std::path::Path, payload: &serde_json::Value) {
    let tmp = path.with_extension("json.tmp");
    if let Ok(json) = serde_json::to_string_pretty(payload) {
        if std::fs::write(&tmp, &json).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

pub fn build_consciousness_payload(
    agent_id: &str,
    state: &ConsciousnessState,
    hemispheric_divergence: f32,
    callosal_efficiency: f32,
) -> serde_json::Value {
    serde_json::json!({
        "agent_id": agent_id,
        "phi": state.phi,
        "xi": state.xi,
        "order": state.mean_order,
        "num_clusters": state.num_clusters,
        "total_memories": state.total_memories,
        "active_memories": state.active_memories,
        "consciousness_level": level_name(&state.consciousness_level),
        "irrationality": state.irrationality,
        "hemispheric_divergence": hemispheric_divergence,
        "callosal_efficiency": callosal_efficiency,
        "source": "binary",
        "timestamp": chrono::Utc::now().to_rfc3339(),
    })
}

/// Construct the system's encoding pipeline: the engine-side ("second")
/// pipeline of every `KannakaMemorySystem`, and the store pipeline too for
/// callers that go through `KannakaMemorySystem::init`. Public so one-shot data
/// tools — e.g. the #107 re-encode migration binary — refresh wavefronts with
/// the SAME pipeline the running system uses, not a test stand-in.
///
/// It mirrors what the store pipeline selected. The `kannaka` binary selects an
/// encoder per store (`encoder_select::select`) and exports its stamp as
/// `KANNAKA_ENCODER_SELECTED`; this function builds the encoder that stamp
/// names. Two pipelines that disagree are the bug class behind #1178: one
/// embeds the memory, the other the query or the health check, and nothing
/// reports that they live in different vector spaces.
///
/// - a hash stamp: that hash encoder, directly;
/// - the native stamp: the native embedder, with **no** hash fallback (its
///   failure is an error, never a pseudo-embedding);
/// - an Ollama stamp at the codebook's width, or nothing exported (library
///   callers, tests): Ollama (`KANNAKA_ENCODER_URL`, the stamp's model or
///   all-minilm) over the hash fallback, as before.
///
/// #1166: that fallback is counted (`encoding::fallback_count`), warned about
/// on stderr and never cached. `KANNAKA_ENCODER_FALLBACK=off` removes it, so a
/// failed embed is an error instead of a hash vector among semantic ones.
pub fn make_pipeline() -> EncodingPipeline {
    make_pipeline_for_stamp(
        std::env::var(crate::encoder_select::SELECTED_ENV).ok().filter(|v| !v.trim().is_empty()).as_deref(),
    )
}

/// Which encoder the second pipeline builds for a selected stamp. Pure: no
/// environment, no network, nothing constructed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SecondEncoder {
    /// A hash encoder, directly (no Ollama in front of it).
    Hash { cleaned: bool, seed: u64 },
    /// The native embedder, with no fallback.
    Native,
    /// Ollama with this model over the hash fallback. `stamp` is the selected
    /// stamp when it named this arm, `None` for the legacy default.
    OllamaOverHash { model: String, stamp: Option<String> },
}

/// The plan for a selected stamp (`None`: nothing was selected).
pub(crate) fn second_encoder_for(selected: Option<&str>) -> SecondEncoder {
    let legacy = SecondEncoder::OllamaOverHash { model: "all-minilm".to_string(), stamp: None };
    let Some(stamp) = selected.map(str::trim).filter(|s| !s.is_empty()) else {
        return legacy;
    };
    match crate::encoder_select::parse_encoder_stamp(stamp) {
        Some((kind, arg, dim)) if dim == CODEBOOK_INPUT_DIM => match kind.as_str() {
            "hash" | "hash2" => SecondEncoder::Hash { cleaned: kind == "hash2", seed: arg.parse().unwrap_or(42) },
            "native" => SecondEncoder::Native,
            "ollama" => SecondEncoder::OllamaOverHash { model: arg, stamp: Some(stamp.to_string()) },
            _ => legacy,
        },
        _ => legacy,
    }
}

/// The stamp a system opened on a store should build its pipelines from: what
/// the `kannaka` binary exported, else the store's own stamp when that is the
/// native id (so `KannakaMemorySystem::init` — `kannaka-acp`, setup seeding,
/// tools — opens a natively written store natively), else nothing. Pure.
pub(crate) fn selection_for_store(exported: Option<&str>, store_stamp: Option<&str>) -> Option<String> {
    if let Some(e) = exported.map(str::trim).filter(|e| !e.is_empty()) {
        return Some(e.to_string());
    }
    store_stamp
        .map(str::trim)
        .filter(|s| *s == crate::encoder_select::NATIVE_ENCODER_ID)
        .map(str::to_string)
}

/// [`make_pipeline`] for an explicit stamp (`None`: nothing was selected).
/// Reads no selection from the environment; see [`second_encoder_for`].
pub(crate) fn make_pipeline_for_stamp(selected: Option<&str>) -> EncodingPipeline {
    let codebook = Codebook::new(CODEBOOK_INPUT_DIM, CODEBOOK_OUTPUT_DIM, CODEBOOK_SEED);
    let named = |p: EncodingPipeline| match selected.map(str::trim) {
        Some(stamp) => p.with_metadata(stamp.to_string(), false),
        None => p,
    };
    match second_encoder_for(selected) {
        SecondEncoder::Hash { cleaned, seed } => {
            let hash = if cleaned {
                SimpleHashEncoder::new_cleaned(CODEBOOK_INPUT_DIM, seed)
            } else {
                SimpleHashEncoder::new(CODEBOOK_INPUT_DIM, seed)
            };
            named(EncodingPipeline::new(Box::new(CachedEncoder::new(hash)), codebook))
        }
        SecondEncoder::Native => match crate::encoder_select::native_encoder() {
            Ok(encoder) => {
                named(EncodingPipeline::new(Box::new(CachedEncoder::new(BoxedEncoder(encoder))), codebook))
            }
            // The store selected the native embedder and this build has none.
            // Say so on every embed instead of answering from another space.
            Err(why) => named(EncodingPipeline::new(Box::new(UnavailableEncoder(why)), codebook)),
        },
        SecondEncoder::OllamaOverHash { model, stamp } => {
            // #1178: this pipeline used to be pinned to localhost, so a process
            // whose store pipeline honoured KANNAKA_ENCODER_URL still embedded
            // through localhost here (`observe`), failed, and fell back to the
            // hash encoder.
            let ollama = OllamaEncoder::new(
                pipeline_encoder_url(std::env::var("KANNAKA_ENCODER_URL").ok()),
                model,
                CODEBOOK_INPUT_DIM,
            );
            let hash_fallback = SimpleHashEncoder::new(CODEBOOK_INPUT_DIM, CODEBOOK_SEED);
            let composite = CompositeEncoder::new(Box::new(ollama), Box::new(hash_fallback));
            let pipeline = EncodingPipeline::new(Box::new(CachedEncoder::new(composite)), codebook);
            match stamp {
                Some(stamp) => pipeline.with_metadata(stamp, false),
                None => pipeline,
            }
        }
    }
}

/// [`make_pipeline`] for a system opened on `data_dir`: the exported selection,
/// else the store's stamp when it is the native id ([`selection_for_store`]).
pub(crate) fn make_pipeline_for_data_dir(data_dir: &std::path::Path) -> EncodingPipeline {
    let exported = std::env::var(crate::encoder_select::SELECTED_ENV).ok();
    let stamp = std::fs::read_to_string(data_dir.join(".encoder")).ok();
    make_pipeline_for_stamp(selection_for_store(exported.as_deref(), stamp.as_deref()).as_deref())
}

/// A boxed encoder as an encoder, so it can sit inside [`CachedEncoder`].
struct BoxedEncoder(Box<dyn crate::encoding::TextEncoder>);

impl crate::encoding::TextEncoder for BoxedEncoder {
    fn embed(&self, text: &str) -> Result<Vec<f32>, crate::encoding::EncodingError> {
        self.0.embed(text)
    }
    fn embedding_dim(&self) -> usize {
        self.0.embedding_dim()
    }
    fn embed_cacheable(&self, text: &str) -> Result<(Vec<f32>, bool), crate::encoding::EncodingError> {
        self.0.embed_cacheable(text)
    }
}

/// Stands in for an encoder this build cannot provide: every embed is an error.
struct UnavailableEncoder(String);

impl crate::encoding::TextEncoder for UnavailableEncoder {
    fn embed(&self, _text: &str) -> Result<Vec<f32>, crate::encoding::EncodingError> {
        Err(crate::encoding::EncodingError::Other(self.0.clone()))
    }
    fn embedding_dim(&self) -> usize {
        CODEBOOK_INPUT_DIM
    }
}

/// Where [`make_pipeline`]'s embedder lives: `KANNAKA_ENCODER_URL` when it is
/// set and not blank, else the local Ollama default (#1178).
pub(crate) fn pipeline_encoder_url(env: Option<String>) -> String {
    match env {
        Some(u) if !u.trim().is_empty() => u.trim().to_string(),
        _ => crate::encoder_select::DEFAULT_OLLAMA_URL.to_string(),
    }
}

/// A pipeline with **no hash fallback**, for bulk re-encoding.
///
/// [`make_pipeline`] composes `OllamaEncoder` over `SimpleHashEncoder`, so a
/// failed embed does not fail — it returns a pseudo-embedding (with a stderr
/// warning since #1166, unless `KANNAKA_ENCODER_FALLBACK=off`). That is
/// tolerable for a single absorb; it is *corrupting* for a bulk re-encode, where
/// an embedder that dies partway through would leave some vectors semantic and
/// the rest hashed, in one store, under one `.encoder` stamp that cannot express
/// the difference.
///
/// `re_encode_all` already propagates an encode error with `?`, and the caller
/// only writes to disk after it returns `Ok` — so all-or-nothing is already the
/// contract. This constructor is what lets that contract actually fire: with no
/// fallback, an embedder outage becomes an error instead of a quiet hash.
///
/// `dim` must equal the codebook input dim; `EncodingPipeline::new` asserts it,
/// and an assert inside a one-shot tool that is halfway through a corpus is a
/// poor way to find out, so it is checked and returned here instead.
pub fn make_strict_pipeline(
    base_url: String,
    model: String,
    dim: usize,
) -> Result<EncodingPipeline, String> {
    if dim != CODEBOOK_INPUT_DIM {
        return Err(format!(
            "encoder dim {dim} does not match codebook input dim {CODEBOOK_INPUT_DIM}; \
             a different embedding width needs a codebook change and a full re-encode of \
             every store that shares it (all-minilm is 384 and is the drop-in)"
        ));
    }
    let ollama = OllamaEncoder::new(base_url, model, dim);
    let cached = CachedEncoder::new(ollama);
    let codebook = Codebook::new(CODEBOOK_INPUT_DIM, CODEBOOK_OUTPUT_DIM, CODEBOOK_SEED);
    Ok(EncodingPipeline::new(Box::new(cached), codebook))
}

pub struct KannakaMemorySystem {
    pub engine: ResonanceEngine,
    #[allow(dead_code)]
    consolidation: ConsolidationEngine,
    pub dream_state: DreamState,
    bridge: ConsciousnessBridge,
    kuramoto: KuramotoSync,
    data_dir: PathBuf,
    auto_save: bool,
    last_dream: Option<DateTime<Utc>>,
    rhythm: RhythmEngine,
    attention: AttentionField,
    /// ADR-0011: Flux publisher (None if FLUX_URL not configured)
    flux: Option<FluxPublisher>,
    /// Resolved NATS URL — set by the bin via `set_nats_url` after construction
    /// using the standard precedence (CLI flag > env > config.toml > default).
    /// When None, the dream/consciousness publish helpers fall back to the
    /// legacy env-only resolution. Fixes km#77.
    nats_url: Option<String>,
    /// ADR-0031 Phase 3 — when Some, the dream cycle auto-triggers a triage pass
    /// if post-dream Ξ falls below `xi_trigger`. None = disabled (default). Set
    /// by the bin via `set_triage_policy` from `[triage]` config.
    triage_policy: Option<TriageParams>,
    /// Retraction: the `retracted` block of the last dream's digest (what the
    /// muted flag did, per muted memory). `None` when nothing was muted.
    retracted_digest: Option<serde_json::Value>,
    /// Reinforce a byte-identical repeat instead of inserting a second row.
    ///
    /// **Dormant by default.** This changes the write semantics of the substrate,
    /// so it ships dark like ADR-0049's facet decomposition did: enabled by
    /// `KANNAKA_REINFORCE_ON_REPEAT=1` at construction, or
    /// `set_reinforce_on_repeat(true)`. Unset, `remember` inserts exactly as it
    /// always has, and a node's behaviour does not change under it on a deploy.
    reinforce_on_repeat: bool,

    /// ADR-0040 — cerebellar novelty detector. DORMANT by default; enabled by
    /// `KANNAKA_NOVELTY=1` at construction or `set_novelty_enabled(true)`. When
    /// on, each `recall` observes the top hit's familiarity and records the
    /// surprise in `last_novelty`. OBSERVE-ONLY for now: it does not yet gate
    /// curiosity/autoresearch (that wiring is deferred per the ADR roadmap).
    novelty: Option<crate::novelty::NoveltyDetector>,
    /// The novelty signal from the most recent `recall` (None when disabled or
    /// before any recall).
    last_novelty: Option<crate::novelty::Novelty>,

    /// #1057 — remember events. See `crate::remember_events` for the levels
    /// and the per-origin default. Configured level (`None` = per-origin
    /// default); seeded from `KANNAKA_EVENTS_REMEMBER`, and the bin sets it
    /// from `[events] remember`.
    remember_level: Option<crate::remember_events::RememberLevel>,
    /// The origin stamped on writes that have not been tagged yet (`via`).
    write_origin: &'static str,
    /// Agent id for the event subject. Falls back to `KANNAKA_AGENT_ID`;
    /// with neither, nothing is published.
    agent_id: Option<String>,
    /// New memories awaiting a successful save, with their origin.
    pending_remember: Vec<(Uuid, &'static str)>,
    /// Replacement sink (tests, embedders). `None` publishes to NATS.
    remember_sink: Option<Box<dyn crate::remember_events::RememberEventSink>>,
    /// The default sink, opened on first use and reused.
    #[cfg(feature = "nats")]
    nats_sink: Option<crate::remember_events::NatsRememberSink>,
    /// Whether this system may publish to the swarm bus at all. `false`
    /// (a node that has not joined, ADR-0059 §1) means no remember, forget
    /// or dream event and no `event_transport`: NATS is never dialled.
    /// `true` by default for library callers; the CLI sets it from
    /// `KannakaConfig::swarm_publish_enabled`.
    swarm_publish: bool,
    /// Rows that existed when the running dream began; `Some` only mid-dream.
    dream_ids_before: Option<std::collections::HashSet<Uuid>>,

    /// #1157 — forget events. See `crate::forget_events`. Seeded from
    /// `KANNAKA_EVENTS_FORGET`; the bin sets it from `[events] forget`.
    forget_level: crate::forget_events::ForgetLevel,
    /// Who is deleting (`via`) and why (`reason`) for deletes not yet tagged.
    forget_via: &'static str,
    forget_reason: &'static str,
    /// Removals awaiting a successful save, tagged with origin and reason.
    pending_forget: Vec<crate::forget_events::ForgetRecord>,
    /// What happened to the forget events published since the last
    /// `take_forget_outcome`, so a caller can say it instead of guessing.
    forget_outcome: crate::forget_events::ForgetPublishOutcome,
    /// Facet and bookkeeping rows among `dream_ids_before`: the fallback diff
    /// at the end of a dream must not announce them, and once they are gone
    /// their status can no longer be read.
    dream_internal_before: std::collections::HashSet<Uuid>,
}

/// ADR-0031 triage policy parameters (Phase 1–3).
#[derive(Debug, Clone, Copy)]
pub struct TriageParams {
    /// Same-modality cosine at/above which a memory counts as a redundant extra.
    pub redundancy: f32,
    /// Only memories with amplitude below this are eviction-eligible.
    pub min_amplitude: f32,
    /// Only memories older than this (hours) are eviction-eligible.
    pub min_age_hours: i64,
    /// Cap on evictions per pass.
    pub max_evict: usize,
    /// When true, LongTerm memories are also considered (Pinned never are).
    pub include_long_term: bool,
    /// Phase 3 auto-trigger: dream runs triage when post-dream Ξ is below this.
    pub xi_trigger: f32,
}

impl Default for TriageParams {
    fn default() -> Self {
        Self {
            redundancy: 0.95,
            min_amplitude: 0.75,
            min_age_hours: 24,
            max_evict: 100,
            include_long_term: false,
            xi_trigger: 0.0,
        }
    }
}

/// Result of a triage selection pass (ADR-0031).
pub struct TriageSelection {
    /// Ids selected for eviction (redundant low-value short-term extras).
    pub to_forget: Vec<Uuid>,
    /// Total memories scanned.
    pub total: usize,
    /// (modality, in-modality total, evicted) for modalities with evictions.
    pub per_modality: Vec<(String, usize, usize)>,
}

impl KannakaMemorySystem {
    /// Initialize a new system with HrmStore as the default backend.
    /// Loads existing .hrm file if present, creates new one otherwise.
    pub fn init(data_dir: PathBuf) -> Result<Self, SystemError> {
        std::fs::create_dir_all(&data_dir)?;

        // One selection for the store pipeline and the engine pipeline.
        let pipeline = make_pipeline_for_data_dir(&data_dir);
        let hrm_path = data_dir.join("kannaka.hrm");

        let store: Box<dyn crate::store::MediumBackend> = if hrm_path.exists() {
            match crate::hrm_store::HrmStore::load(pipeline, hrm_path) {
                Ok(s) => Box::new(s),
                Err(e) => {
                    // A failed load here previously started a FRESH empty store
                    // that would then save itself over the unreadable file —
                    // silently converting a corrupt-but-recoverable .hrm into
                    // permanent data loss (this is how Oracle's store got gutted
                    // to ~74 memories). Start fresh in READ-ONLY mode so the
                    // existing file is preserved for offline recovery and never
                    // overwritten by an empty medium.
                    eprintln!(
                        "[init] Failed to load HRM: {e}. Starting fresh in READ-ONLY mode \
                         (existing file preserved, NOT overwritten). Move it aside and \
                         restart to begin a clean store."
                    );
                    let pipeline = make_pipeline_for_data_dir(&data_dir);
                    let mut fresh = crate::hrm_store::HrmStore::new(pipeline, data_dir.join("kannaka.hrm"));
                    fresh.set_readonly(true);
                    Box::new(fresh)
                }
            }
        } else {
            Box::new(crate::hrm_store::HrmStore::new(pipeline, hrm_path))
        };

        let engine = ResonanceEngine::new(store, make_pipeline_for_data_dir(&data_dir));
        Self::init_with_engine(data_dir, engine)
    }

    /// Initialize a new system with a custom ResonanceEngine.
    pub fn init_with_engine(data_dir: PathBuf, engine: ResonanceEngine) -> Result<Self, SystemError> {
        std::fs::create_dir_all(&data_dir)?;

        let consolidation = ConsolidationEngine::default();
        let mut dream_state = DreamState::default();
        // #1063: verified (staged) consolidation, opt-in via
        // KANNAKA_VERIFIED_CONSOLIDATION=off|staged|accept (unset = off, the
        // in-place cycle unchanged). Set on dream_state.engine because that is
        // the engine `dream()` runs; `self.consolidation` never consolidates.
        dream_state.engine.verified = crate::consolidation::verified::VerifiedConsolidation::new(
            crate::consolidation::verified::VerifiedMode::from_env(),
        );
        let bridge = ConsciousnessBridge::new(0.3, 0.5);
        let kuramoto = KuramotoSync::default();
        let rhythm = RhythmEngine::new(&data_dir);
        let attention = AttentionField::new(None, None);

        let flux = {
            let publisher = FluxPublisher::from_env();
            if publisher.agent_id() != "kannaka-local" || std::env::var("FLUX_URL").is_ok() {
                Some(publisher)
            } else {
                None
            }
        };

        let last_dream = Self::load_last_dream(&data_dir);

        Ok(Self {
            engine,
            consolidation,
            dream_state,
            bridge,
            kuramoto,
            data_dir,
            auto_save: true,
            last_dream,
            rhythm,
            attention,
            flux,
            nats_url: None,
            triage_policy: None,
            retracted_digest: None,
            reinforce_on_repeat: reinforce_on_repeat_enabled(),
            novelty: if std::env::var("KANNAKA_NOVELTY").map(|v| v == "1").unwrap_or(false) {
                Some(crate::novelty::NoveltyDetector::new())
            } else {
                None
            },
            last_novelty: None,
            remember_level: crate::remember_events::RememberLevel::from_env(),
            write_origin: crate::remember_events::VIA_API,
            agent_id: None,
            pending_remember: Vec::new(),
            remember_sink: None,
            #[cfg(feature = "nats")]
            nats_sink: None,
            swarm_publish: true,
            dream_ids_before: None,
            forget_level: crate::forget_events::ForgetLevel::from_env(),
            forget_via: crate::remember_events::VIA_API,
            forget_reason: crate::forget_events::REASON_UNSPECIFIED,
            pending_forget: Vec::new(),
            forget_outcome: Default::default(),
            dream_internal_before: std::collections::HashSet::new(),
        })
    }

    /// Set the resolved NATS URL the dream/consciousness publishers should
    /// use. Caller passes the config-aware result of `resolve_nats_url`. When
    /// unset, publish helpers fall back to env-only resolution. Fixes km#77.
    pub fn set_nats_url(&mut self, url: String) {
        self.nats_url = Some(url);
        // A connection opened against the old URL is the wrong one now.
        #[cfg(feature = "nats")]
        {
            self.nats_sink = None;
        }
    }

    /// Allow or forbid every swarm publish this system makes (remember,
    /// forget and dream events, the shared `event_transport`). Forbidding
    /// also drops a connection that is already open.
    pub fn set_swarm_publish(&mut self, enabled: bool) {
        self.swarm_publish = enabled;
        #[cfg(feature = "nats")]
        if !enabled {
            self.nats_sink = None;
        }
    }

    /// See [`Self::set_swarm_publish`].
    pub fn swarm_publish(&self) -> bool {
        self.swarm_publish
    }

    // -- #1057: remember events ----------------------------------------------

    /// Agent id used in `KANNAKA.events.memory.<agent>.remember`.
    pub fn set_agent_id(&mut self, id: String) {
        self.agent_id = Some(id);
    }

    /// Payload level for remember events; `None` = the per-origin default
    /// (`content` for the CLI, `ids` for everything else).
    pub fn set_remember_level(&mut self, level: Option<crate::remember_events::RememberLevel>) {
        self.remember_level = level;
    }

    /// Origin stamped on this system's writes from now on (`via`).
    pub fn set_write_origin(&mut self, via: &'static str) {
        self.write_origin = via;
    }

    /// Run `f` with `via` as the write origin, then restore the previous one.
    /// Writes `f` made are tagged `via` even if they are saved later.
    pub fn with_write_origin<R>(&mut self, via: &'static str, f: impl FnOnce(&mut Self) -> R) -> R {
        let prev = std::mem::replace(&mut self.write_origin, via);
        let out = f(self);
        self.collect_new_writes(via);
        self.write_origin = prev;
        out
    }

    /// Replace where remember events go (tests, embedders).
    pub fn set_remember_sink(&mut self, sink: Box<dyn crate::remember_events::RememberEventSink>) {
        self.remember_sink = Some(sink);
    }

    /// The NATS connection remember events use, opened on first call. A caller
    /// that also publishes (the CLI's `KANNAKA.memory.new`) reuses it instead
    /// of dialling a second time. `None` while NATS is unreachable.
    #[cfg(feature = "nats")]
    pub fn event_transport(&mut self) -> Option<std::sync::Arc<crate::nats::SwarmTransport>> {
        if !self.swarm_publish {
            return None;
        }
        if self.nats_sink.is_none() {
            self.nats_sink = Some(crate::remember_events::NatsRememberSink::new(
                self.resolved_nats_url(),
            ));
        }
        self.nats_sink.as_mut().and_then(|s| s.transport())
    }

    /// New memories that have not been published yet, with their origin.
    pub fn pending_remember_events(&self) -> &[(Uuid, &'static str)] {
        &self.pending_remember
    }

    /// Start of a dream: tag any earlier unsaved writes with their own origin,
    /// and remember which rows exist so the dream's own can be told apart.
    /// Until `end_dream_writes`, `save` publishes nothing: the dream saves
    /// mid-cycle (auto-triage), and announcing then would label dream rows
    /// with the caller's origin and publish them a second time at the end.
    fn begin_dream_writes(&mut self) {
        self.collect_new_writes(self.write_origin);
        // #1157: deletes made before the dream keep their own origin.
        self.collect_deletes(self.forget_via, self.forget_reason, None);
        let facets = self.engine.store.facet_row_ids();
        let mut internal = std::collections::HashSet::new();
        let ids = self
            .engine
            .store
            .all_memories()
            .map(|ms| {
                ms.into_iter()
                    .map(|m| {
                        if facets.contains(&m.id) || m.content.starts_with("__consolidation") {
                            internal.insert(m.id);
                        }
                        m.id
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.dream_internal_before = internal;
        self.dream_ids_before = Some(ids);
    }

    /// End of a dream: every row present now that was not before is a dream
    /// write. A diff rather than the journal alone, because wave-native
    /// dreaming can mint rows without going through `insert`/`absorb`. Rows
    /// the dream created and removed again are absent from both sets, so a
    /// transient row is never announced.
    fn end_dream_writes(&mut self) {
        if self.dream_ids_before.is_none() {
            return;
        }
        // #1157: whatever the dream's stages removed and did not label yet.
        self.collect_deletes(
            crate::remember_events::VIA_DREAM,
            crate::forget_events::REASON_DREAM_UNATTRIBUTED,
            None,
        );
        let Some(before) = self.dream_ids_before.take() else { return };
        let internal = std::mem::take(&mut self.dream_internal_before);
        // The journal's entries are a subset of the diff (or were deleted).
        let _ = self.engine.store.take_new_memory_ids();
        let now: std::collections::HashSet<Uuid> = self
            .engine
            .store
            .all_memories()
            .map(|ms| ms.into_iter().map(|m| m.id).collect())
            .unwrap_or_default();
        for id in now.iter().filter(|id| !before.contains(id)) {
            if !self.pending_remember.iter().any(|(p, _)| p == id) {
                self.pending_remember.push((*id, crate::remember_events::VIA_DREAM));
            }
        }
        // #1157 fallback: a pre-dream row that is gone but that no journal
        // entry covered (a removal path that bypasses both `delete` and the
        // store's native-pass diff). Announced, but honestly unattributed.
        let mut missed: Vec<Uuid> = before
            .iter()
            .filter(|id| !now.contains(id) && !internal.contains(id))
            .filter(|id| !self.pending_forget.iter().any(|f| f.id == **id))
            .copied()
            .collect();
        missed.sort();
        for id in missed {
            self.pending_forget.push(crate::forget_events::ForgetRecord {
                id,
                via: crate::remember_events::VIA_DREAM,
                reason: crate::forget_events::REASON_DREAM_UNATTRIBUTED,
                merged_into: None,
            });
        }
    }

    /// Move the store's write journal into `pending_remember`, tagged `via`.
    fn collect_new_writes(&mut self, via: &'static str) {
        for id in self.engine.store.take_new_memory_ids() {
            if !self.pending_remember.iter().any(|(p, _)| *p == id) {
                self.pending_remember.push((id, via));
            }
        }
    }

    /// Publish one `MemoryRemember` per pending memory. Called only after a
    /// successful flush, so an event never announces a write that failed.
    ///
    /// Best-effort in the strict sense: no agent id, no NATS, or a failed
    /// publish is logged and dropped; it never fails the write. A pending id
    /// no longer in the store (a dream row pruned before the save) or an
    /// ADR-0049 facet or a `__consolidation_summary_*` bookkeeping row is
    /// skipped.
    fn publish_pending_remembers(&mut self) {
        if self.pending_remember.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_remember);
        // Not a swarm member: nothing is built, nothing is dialled, and
        // nothing is said. The pending ids are dropped, as at `off`.
        if !self.swarm_publish {
            return;
        }
        #[cfg(feature = "nats")]
        {
            use crate::remember_events::{build_remember_event, RememberLevel};
            let agent_id = self
                .agent_id
                .clone()
                .or_else(|| std::env::var("KANNAKA_AGENT_ID").ok())
                .unwrap_or_default();
            if agent_id.is_empty() {
                return;
            }
            let facets = self.engine.store.facet_row_ids();
            let mut events = Vec::with_capacity(pending.len());
            for (id, via) in pending {
                let level = RememberLevel::resolve(self.remember_level, via);
                if level == RememberLevel::Off {
                    continue;
                }
                let Ok(Some(mem)) = self.engine.store.get(&id) else { continue };
                // Facets and consolidation's layer-summary rows are not
                // memories the log answers for. One predicate shared with
                // `kannaka digest` (#1156), so the digest counts exactly the
                // rows this can ever announce.
                if !crate::digest::is_committed_memory(&mem.content, facets.contains(&id)) {
                    continue;
                }
                let modality = mem.modality.to_string();
                if let Some(ev) = build_remember_event(
                    level, &agent_id, &id, &mem.content, mem.amplitude, &modality, via,
                ) {
                    events.push(ev);
                }
            }
            if events.is_empty() {
                return;
            }
            let url = self.resolved_nats_url();
            let sink: &mut dyn crate::remember_events::RememberEventSink =
                match self.remember_sink.as_mut() {
                    Some(s) => s.as_mut(),
                    None => self
                        .nats_sink
                        .get_or_insert_with(|| crate::remember_events::NatsRememberSink::new(url)),
                };
            let total = events.len();
            let mut failed = 0usize;
            let mut last_err = String::new();
            for (subject, payload) in &events {
                if let Err(e) = sink.publish(subject, payload) {
                    // Already reported once by the transport (#1071); a line
                    // per write would bury the one that matters.
                    if e.ends_with(crate::nats::DENIED_AGAIN_SUFFIX) {
                        continue;
                    }
                    failed += 1;
                    last_err = e;
                }
            }
            if failed > 0 {
                eprintln!("[events] {failed}/{total} remember event(s) not published: {last_err}");
            }
        }
        #[cfg(not(feature = "nats"))]
        drop(pending);
    }

    // -- #1157: forget events -----------------------------------------------

    /// Payload level for forget events (`off` publishes nothing).
    pub fn set_forget_level(&mut self, level: crate::forget_events::ForgetLevel) {
        self.forget_level = level;
    }

    /// Run `f` with `via`/`reason` as the delete origin, then restore the
    /// previous one. Deletes `f` made are tagged even if saved later.
    pub fn with_forget_origin<R>(
        &mut self,
        via: &'static str,
        reason: &'static str,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let prev = (self.forget_via, self.forget_reason);
        self.forget_via = via;
        self.forget_reason = reason;
        let out = f(self);
        if self.dream_ids_before.is_none() {
            self.collect_deletes(via, reason, None);
        }
        (self.forget_via, self.forget_reason) = prev;
        out
    }

    /// Removals that have not been published yet.
    pub fn pending_forget_events(&self) -> &[crate::forget_events::ForgetRecord] {
        &self.pending_forget
    }

    /// What happened to the forget events since the last call (and reset).
    pub fn take_forget_outcome(&mut self) -> crate::forget_events::ForgetPublishOutcome {
        std::mem::take(&mut self.forget_outcome)
    }

    /// Move the store's delete journal into `pending_forget`. A row the store
    /// labelled itself (native dream prune/merge) keeps its own reason and
    /// carrier. Facets and bookkeeping rows are never announced. Mid-dream, a
    /// row the dream created and removed again was never announced, so its
    /// removal is not either.
    fn collect_deletes(&mut self, via: &'static str, reason: &'static str, merged_into: Option<Uuid>) {
        for row in self.engine.store.take_deleted_rows() {
            if row.internal {
                continue;
            }
            if let Some(before) = &self.dream_ids_before {
                if !before.contains(&row.id) {
                    continue;
                }
            }
            if self.pending_forget.iter().any(|f| f.id == row.id) {
                continue;
            }
            self.pending_forget.push(crate::forget_events::ForgetRecord {
                id: row.id,
                via,
                reason: row.reason.unwrap_or(reason),
                merged_into: row.merged_into.or(merged_into),
            });
        }
    }

    /// A memory written and removed before any save was never announced:
    /// publish neither its remember nor its forget.
    fn drop_unannounced_pairs(&mut self) {
        if self.pending_forget.is_empty() || self.pending_remember.is_empty() {
            return;
        }
        let remembered: std::collections::HashSet<Uuid> =
            self.pending_remember.iter().map(|(id, _)| *id).collect();
        let both: std::collections::HashSet<Uuid> = self
            .pending_forget
            .iter()
            .map(|f| f.id)
            .filter(|id| remembered.contains(id))
            .collect();
        if both.is_empty() {
            return;
        }
        self.pending_remember.retain(|(id, _)| !both.contains(id));
        self.pending_forget.retain(|f| !both.contains(&f.id));
    }

    /// Publish one `MemoryForget` per pending removal. Called only after a
    /// successful flush, so an event never announces a delete that failed.
    /// Best-effort, but never silent: every removal that does not reach the
    /// bus is counted in `forget_outcome` with the reason.
    fn publish_pending_forgets(&mut self) {
        if self.pending_forget.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_forget);
        let mut out = crate::forget_events::ForgetPublishOutcome {
            announced: pending.len(),
            ..Default::default()
        };
        let not_published = |out: &mut crate::forget_events::ForgetPublishOutcome, n: usize, why: String| {
            out.not_published += n;
            out.reason = Some(why);
        };
        if self.forget_level == crate::forget_events::ForgetLevel::Off {
            not_published(&mut out, pending.len(), "events.forget = off".into());
            self.forget_outcome.merge(&out);
            return;
        }
        // Not a swarm member: counted, never dialled, no warning line.
        if !self.swarm_publish {
            not_published(
                &mut out,
                pending.len(),
                crate::forget_events::REASON_SWARM_NOT_ENABLED.into(),
            );
            self.forget_outcome.merge(&out);
            return;
        }
        #[cfg(feature = "nats")]
        {
            let agent_id = self
                .agent_id
                .clone()
                .or_else(|| std::env::var("KANNAKA_AGENT_ID").ok())
                .unwrap_or_default();
            if agent_id.is_empty() {
                not_published(&mut out, pending.len(), "no agent id".into());
            } else {
                let url = self.resolved_nats_url();
                let sink: &mut dyn crate::remember_events::RememberEventSink =
                    match self.remember_sink.as_mut() {
                        Some(s) => s.as_mut(),
                        None => self
                            .nats_sink
                            .get_or_insert_with(|| crate::remember_events::NatsRememberSink::new(url)),
                    };
                for rec in &pending {
                    let (subject, payload) = crate::forget_events::build_forget_event(&agent_id, rec);
                    match sink.publish(&subject, &payload) {
                        Ok(()) => out.published += 1,
                        // A denied identity is reported once by the transport
                        // (#1071) and then skipped; it still did not publish.
                        Err(e) => not_published(&mut out, 1, e),
                    }
                }
            }
        }
        #[cfg(not(feature = "nats"))]
        not_published(&mut out, pending.len(), "built without the nats feature".into());
        if out.not_published > 0 {
            eprintln!(
                "[events] {}/{} forget event(s) not published: {}",
                out.not_published,
                out.announced,
                out.reason.as_deref().unwrap_or("unknown")
            );
        }
        self.forget_outcome.merge(&out);
    }

    /// Resolve the NATS URL for best-effort publishes. Prefers the URL
    /// previously injected via `set_nats_url` (config-aware), else falls
    /// back to the env/default precedence.
    #[cfg(feature = "nats")]
    fn resolved_nats_url(&self) -> String {
        if let Some(ref u) = self.nats_url {
            return u.clone();
        }
        std::env::var("KANNAKA_NATS_URL")
            .unwrap_or_else(|_| crate::nats::DEFAULT_NATS_URL.to_string())
    }

    /// Initialize a new system with a custom MediumBackend.
    pub fn init_with_store(data_dir: PathBuf, store: Box<dyn crate::store::MediumBackend>) -> Result<Self, SystemError> {
        std::fs::create_dir_all(&data_dir)?;

        let pipeline = make_pipeline_for_data_dir(&data_dir);
        Self::init_with_store_and_pipeline(data_dir, store, pipeline)
    }

    /// [`Self::init_with_store`] with the engine-side pipeline supplied by the
    /// caller, who built `store` around its own pipeline and knows which
    /// encoder that was. The two must embed into the same space.
    pub fn init_with_store_and_pipeline(
        data_dir: PathBuf,
        store: Box<dyn crate::store::MediumBackend>,
        pipeline: EncodingPipeline,
    ) -> Result<Self, SystemError> {
        std::fs::create_dir_all(&data_dir)?;

        let engine = ResonanceEngine::new(store, pipeline);

        Self::init_with_engine(data_dir, engine)
    }

    /// Store a memory, auto-save if enabled.
    /// Absorb a memory into the holographic medium.
    ///
    /// Uses the HRM-native absorb path (ChiralMedium handles encoding,
    /// SGA classification, Fano fold routing, and callosal transfer).
    pub fn remember(&mut self, text: &str) -> Result<Uuid, SystemError> {
        self.remember_with_importance(text, 0.5)
    }

    /// Absorb a memory with auto-detected category but explicit importance.
    /// Pre-fix, `kannaka remember --importance N` without `--category`
    /// silently dropped the importance because the CLI could only reach
    /// importance through `remember_with_category`.
    pub fn remember_with_importance(&mut self, text: &str, importance: f64) -> Result<Uuid, SystemError> {
        let category = self.categorize_text(text);
        self.remember_with_category(text, &category, importance)
    }
    
    /// Absorb a memory with explicit category and importance.
    ///
    /// The HRM-native path (absorb) handles:
    /// - Text → hypervector encoding
    /// - SGA 96-class classification from category
    /// - Fano group assignment → fold line selection
    /// - Optic chiasm routing (enters right hemisphere)
    /// - Callosal echo to left hemisphere
    ///
    /// ## Reinforce-on-repeat
    ///
    /// Remembering text this system already holds does NOT insert a second
    /// copy. The existing memory is strengthened, its repeat count raised, and
    /// ITS id returned. The contract callers depend on is unchanged — a `Uuid`
    /// for a memory that now contains this text — and the reason is measured,
    /// not aesthetic: five identical copies of one verdict each sat at strength
    /// 0.400 instead of one memory that had grown, and a top-10 recall came
    /// back holding five distinct facts because one sentence occupied six of
    /// the ten slots. Duplication made the view shallower. In a resonance
    /// medium a signal arriving again should build amplitude.
    pub fn remember_with_category(&mut self, text: &str, category: &str, importance: f64) -> Result<Uuid, SystemError> {
        self.remember_reporting(text, category, importance).map(|o| o.id)
    }

    /// Live, non-facet memories whose stored content is EXACTLY this text after
    /// trimming — the candidate set for BOTH the write path and the cleanup pass.
    ///
    /// Three exclusions, all load-bearing:
    ///
    /// - **Hallucinated rows.** A hallucination is the medium's own invention,
    ///   not something the world showed us; re-remembering real text must not
    ///   reinforce a dream's confabulation of it.
    /// - **Ghosts** (amplitude 0, ADR-0037). Forgetting on purpose is a feature
    ///   of this system. A ghost is a memory the dream decided to let go, kept
    ///   only so `stage_compact_ghosts` can reap it after its recovery window.
    ///   Matching one would revive it AND re-stamp its recency, which
    ///   `stage_prune` warns "renews its window every dream and defeats
    ///   stage_compact_ghosts" — so the same text arriving again becomes a NEW
    ///   memory with its own history, and the ghost is left to age out.
    /// - **ADR-0049 facet rows.** A facet is an internal atom of a parent, not a
    ///   statement anyone wrote. Facets are reached through their parent, and
    ///   they are removed only alongside it.
    fn duplicate_candidates(&self, text: &str) -> Vec<&crate::memory::HyperMemory> {
        let needle = text.trim();
        if needle.is_empty() {
            return Vec::new();
        }
        let facet_rows = self.engine.store.facet_row_ids();
        self.engine
            .store
            .all_memories()
            .unwrap_or_default()
            .into_iter()
            .filter(|m| {
                !m.hallucinated
                    && m.amplitude > 0.0
                    && !facet_rows.contains(&m.id)
                    && m.content.trim() == needle
            })
            .collect()
    }

    /// Which member of a duplicate set is THE memory holding that fact.
    ///
    /// **This is the single definition, and both paths call it.** `remember`
    /// reinforces the keeper; `collapse_exact_duplicates` folds the rest into the
    /// keeper. When the two had separate rules they disagreed on a mixed set —
    /// dedupe kept one row while the next `remember` strengthened a different
    /// one, so the duplicates were never actually resolved. One function makes
    /// that class of bug unrepresentable rather than merely fixed.
    ///
    /// Highest retention tier wins, so a Pinned row is never the one folded away
    /// (ADR-0031: Pinned is never evicted and never demoted). Ties go to the
    /// oldest, then to the id, so the choice is stable across `HashMap` order.
    /// The ordering itself, over plain fields. Both callers go through THIS —
    /// `keeper_of` on live memories and the collapse loop on its snapshot rows —
    /// so there is one definition and not two that merely agree today. A
    /// mutation test breaks this function and expects both paths to move.
    fn keeper_rank(
        tier: crate::medium::types::Tier,
        created_at: DateTime<Utc>,
        id: Uuid,
    ) -> (u8, std::cmp::Reverse<DateTime<Utc>>, std::cmp::Reverse<u128>) {
        (
            tier.rank(),
            std::cmp::Reverse(created_at),
            std::cmp::Reverse(id.as_u128()),
        )
    }

    fn keeper_of(candidates: &[&crate::memory::HyperMemory]) -> Option<Uuid> {
        candidates
            .iter()
            .max_by_key(|m| Self::keeper_rank(m.tier, m.created_at, m.id))
            .map(|m| m.id)
    }

    /// The memory a repeat of `text` reinforces, if this system already holds it.
    ///
    /// **Exact match only, deliberately.** Fuzzy merging of near-identical
    /// memories already exists and already has a home: dream consolidation's
    /// `stage_strengthen` / resonance-merge decide, with the whole field in view
    /// and a snapshot behind them, that two wavefronts are the same thought.
    /// Doing that at write time would mean `remember` silently deciding your new
    /// sentence "was" an old one on a similarity threshold — lossy, surprising,
    /// and unreviewable. Byte-identical text is the only repeat the write path
    /// can claim with certainty.
    pub fn find_exact_repeat(&self, text: &str) -> Option<Uuid> {
        Self::keeper_of(&self.duplicate_candidates(text))
    }

    /// Is `stage_prune`'s established-signal protection live on this node?
    ///
    /// The same disjunction the guard itself uses: the consolidation engine's
    /// `protect_established`, or the belief substrate being on. Asked so that
    /// reinforcement can refuse to carry a memory across a boundary that would
    /// make it permanently un-prunable.
    fn established_protection_active(&self) -> bool {
        self.consolidation.protect_established
            || crate::medium::chiral::belief_phase_enabled()
    }

    /// What `steps` repeats do to ONE row's amplitude.
    ///
    /// The single definition, and every path goes through it:
    /// `move_reinforcement_energy` to actually move the energy, and
    /// `collapse_exact_duplicates` to predict what a dry run would produce. They
    /// used to be two expressions over the same inputs, and they disagreed the
    /// moment the inputs differed — the dry run reasoned from the group's
    /// strongest member while the apply reasoned from the keeper's own
    /// amplitude, so a collapse could promise a number the apply would refuse.
    ///
    /// Pure: takes the node's protection state rather than reading it, so both
    /// branches are testable without mutating process state.
    fn reinforced_amplitude(
        current: f32,
        floor: f32,
        steps: usize,
        tier: crate::medium::types::Tier,
        protect_active: bool,
        age_days: f64,
    ) -> f32 {
        // A ShortTerm row keeps its place in the decay distribution: it gets the
        // count, not the energy. See `move_reinforcement_energy`.
        if tier == crate::medium::types::Tier::ShortTerm {
            return current;
        }
        let mut proposed = current.max(floor.min(REINFORCE_CEILING));
        for _ in 0..steps {
            Self::apply_reinforcement_curve(&mut proposed);
        }
        crate::consolidation::bounded_by_retention(current, proposed, protect_active, age_days)
    }

    /// One step of the bounded reinforcement curve. See [`REINFORCE_GAIN`].
    fn apply_reinforcement_curve(amplitude: &mut f32) {
        if *amplitude < REINFORCE_CEILING {
            *amplitude += REINFORCE_GAIN * (REINFORCE_CEILING - *amplitude);
            if *amplitude > REINFORCE_CEILING {
                *amplitude = REINFORCE_CEILING;
            }
        }
    }

    /// Move the energy for `steps` repeats of the memory `id`, starting no lower
    /// than `floor`. Returns the ids whose amplitude actually moved.
    ///
    /// ## Which row gets the energy
    ///
    /// If `id` is an ADR-0049 decomposed parent, the **facets** gain and the
    /// parent's amplitude is left alone. A decomposed parent is retained
    /// resolve-only; the facets are what recall scores, and ADR-0049 names "a
    /// parent can't out-rank its own facets" as one of the blockers it defuses.
    /// Since recall ranks on `similarity * energy`, raising a parent past its own
    /// atoms re-creates precisely the smearing the decomposition removed.
    ///
    /// ## ShortTerm rows get the count, not the energy
    ///
    /// `HrmStore::compute_decay_set` selects the *weakest* half of the ShortTerm
    /// distribution for decay, so raising a ShortTerm row's amplitude lifts it
    /// out of the decay set permanently and ADR-0054's evict path can never reach
    /// it — which is exactly the class of memory (`audio:` radio perceptions, cron
    /// repeats) ADR-0054 was written to clear. A ShortTerm row is eviction-
    /// eligible because the operator's retention config said so, and a repeat must
    /// not overrule that. It still accrues `times_seen`, which is the signal a
    /// count-aware triage should read. The underlying problem is that amplitude
    /// does double duty as salience and as retention seniority; this keeps the two
    /// from colliding until triage learns to read the count.
    fn move_reinforcement_energy(
        &mut self,
        id: &Uuid,
        steps: usize,
        floor: f32,
        clamped: &mut bool,
    ) -> Result<Vec<Uuid>, SystemError> {
        // Empty unless `id` is a decomposed parent.
        let facets = self.engine.store.facets_of(id);
        let targets: Vec<Uuid> = if facets.is_empty() { vec![*id] } else { facets };
        // Read once, before the mutable borrows.
        let protect = self.established_protection_active();
        let mut moved = Vec::new();
        for target in targets {
            // Retraction: a repeat of a retracted statement does not raise
            // the muted memory. (The sighting is still counted.)
            if self.engine.store.is_muted(&target) {
                continue;
            }
            let Some(mem) = self.engine.store.get_mut(&target)? else { continue };
            // A ghosted row stays ghosted, same reason as duplicate_candidates.
            if mem.amplitude <= 0.0 {
                continue;
            }
            if mem.tier == crate::medium::types::Tier::ShortTerm {
                continue;
            }
            // The memory's real age: "established" is strong AND old (#950), and a
            // repeat must not be able to buy protection for something written
            // minutes ago any more than a large importance could.
            let age = crate::consolidation::age_days(mem.created_at);
            let bounded =
                Self::reinforced_amplitude(mem.amplitude, floor, steps, mem.tier, protect, age);
            // Unbounded, for comparison only: did the boundary actually bite here?
            let unbounded =
                Self::reinforced_amplitude(mem.amplitude, floor, steps, mem.tier, false, age);
            if unbounded > bounded {
                *clamped = true;
            }
            mem.amplitude = bounded;
            moved.push(target);
        }
        Ok(moved)
    }

    /// Strengthen an existing memory because the world showed it again.
    /// Returns the new `times_seen` and the amplitude that now carries the fact.
    ///
    /// `importance` is the importance the caller asserted on THIS sighting. It is
    /// honoured as a floor: a repeat at an importance above the memory's current
    /// amplitude raises it to that level before the curve step, so
    /// `kannaka remember "x" --importance 0.95` on something already held does
    /// what the operator asked instead of silently dropping the number — the same
    /// silent-drop class `remember_with_importance` was written to fix. A repeat at
    /// a LOWER importance never weakens anything.
    ///
    /// Refuses a ghost: see [`Self::duplicate_candidates`] for why reviving one
    /// would defeat `stage_compact_ghosts`.
    ///
    /// ## Node-local, by decision
    ///
    /// Reinforcement does not replicate. `times_seen` is not in
    /// `FluxEventPayload`, and a local `sync_version` counter is not comparable
    /// across agents (`merge_guard` says so in its own comment), so bumping it
    /// here would only mislead a peer into treating the second repeat as a stale
    /// duplicate. Two nodes that both see a fact therefore hold their own counts
    /// and their own amplitudes. Making salience a swarm-wide quantity means
    /// putting the COUNT on the wire and reconciling with MAX, which is an ADR,
    /// not a side effect of this function.
    pub fn reinforce(&mut self, id: &Uuid, importance: f64) -> Result<(u32, f32, bool), SystemError> {
        let now = Utc::now();

        let amplitude_before = self
            .engine
            .store
            .get(id)?
            .ok_or(StoreError::NotFound(*id))?
            .amplitude;
        if amplitude_before <= 0.0 {
            return Err(SystemError::Store(StoreError::Other(format!(
                "refusing to reinforce {id}: it is an ADR-0037 ghost, and reviving it \
                 would renew its recovery window and defeat stage_compact_ghosts"
            ))));
        }

        let floor = (importance as f32).clamp(0.0, 1.0);
        let mut clamped = false;
        let moved = self.move_reinforcement_energy(id, 1, floor, &mut clamped)?;

        // Every row that took part in the sighting gets the count, including the
        // facets, because the count is per-row salience and the facets are the
        // rows recall actually scores.
        for target in &moved {
            if *target == *id {
                continue;
            }
            if let Some(fm) = self.engine.store.get_mut(target)? {
                fm.times_seen = fm.times_seen.saturating_add(1);
            }
        }

        let times_seen = {
            let mem = self
                .engine
                .store
                .get_mut(id)?
                .ok_or(StoreError::NotFound(*id))?;
            mem.times_seen = mem.times_seen.saturating_add(1);
            mem.times_seen
        };

        // Recency goes to `observed_at`, not `updated_at`. `observed_at` is the
        // field that already means "when this agent observed the fact", it IS
        // persisted in `WavefrontMeta`, and it is the one `temporal_weight`
        // reads. `updated_at` is neither persisted nor read by any recall path —
        // and worse, `updated_at != created_at` with `retrieval_count == 0` is
        // this codebase's GHOST stamp, so writing it onto healthy rows would put
        // every reinforced memory into `.reactivation.json` under a signature
        // that means "this was ghosted, keep it recoverable".
        self.stamp_observed_at(id, now);
        for target in &moved {
            self.stamp_observed_at(target, now);
        }

        let amplitude_after = self
            .engine
            .store
            .get(id)?
            .map(|m| m.amplitude)
            .unwrap_or(amplitude_before);
        Ok((times_seen, amplitude_after, clamped))
    }

    /// Persist "this agent observed the fact at `when`" on the canonical
    /// `WavefrontMeta`. No-op on a backend without temporal stamps.
    fn stamp_observed_at(&mut self, id: &Uuid, when: DateTime<Utc>) {
        if let Some(hrm) = self
            .engine
            .store
            .as_any_mut()
            .downcast_mut::<crate::hrm_store::HrmStore>()
        {
            hrm.set_temporal(id, None, Some(when), None);
        }
    }

    /// `remember`, reporting what it actually did.
    ///
    /// Use this anywhere the outcome is shown to a human or another agent, or
    /// counted. `remember_with_category` throws the distinction away to keep its
    /// `Uuid` contract, which is fine for a caller that only needs the id — and
    /// wrong for one that prints "remembered … (importance=0.95)" about a repeat,
    /// or that credits a peer's reputation for a write that added no row.
    pub fn remember_reporting(
        &mut self,
        text: &str,
        category: &str,
        importance: f64,
    ) -> Result<RememberOutcome, SystemError> {
        if self.reinforce_on_repeat {
            if let Some(existing) = self.find_exact_repeat(text) {
                let (times_seen, amplitude, clamped_by_retention) =
                    self.reinforce(&existing, importance)?;
                // Deliberately NO flux publish. `FluxEventPayload::MemoryStored`
                // would assert a store that did not happen, into a subject
                // JetStream keeps for 90 days; `MemoryBoosted` describes this
                // event and has no consumer plumbed yet. Silence beats a durable
                // archive of false "stored" records.
                if self.auto_save {
                    self.save()?;
                }
                // No count change, so no status-cache refresh is owed here
                // (#730 refreshes because absorb changes the memory count).
                return Ok(RememberOutcome {
                    id: existing,
                    kind: RememberOutcomeKind::Reinforced,
                    times_seen,
                    amplitude,
                    clamped_by_retention,
                });
            }
        }
        let id = self.absorb_new(text, category, importance)?;
        let amplitude = self
            .engine
            .store
            .get(&id)?
            .map(|m| m.amplitude)
            .unwrap_or(importance as f32);
        Ok(RememberOutcome {
            id,
            kind: RememberOutcomeKind::Inserted,
            times_seen: 1,
            amplitude,
            // A first absorb takes its importance directly; no boundary involved.
            clamped_by_retention: false,
        })
    }

    /// Absorb a NEW memory even if identical text is already held.
    ///
    /// The explicit opt-out from reinforce-on-repeat, for a caller that
    /// genuinely needs one row per call. Nothing in this repository needs it
    /// today (every `remember*` call site either logs the returned id or uses
    /// it to stamp modality/temporal bounds on the row it just wrote, all of
    /// which stay correct when the row is an existing one) — it exists so that
    /// a future caller with that requirement says so in its own code rather
    /// than having the write path guess.
    /// Bulk loads turn persistence off for the duration: with it on, every
    /// insert serialises the whole medium and its sidecars twice (the flush
    /// inside absorb_new and the auto-save after it), which is why
    /// `remember --batch` measured 18 ms/item at 50 memories and 4 s/item at
    /// 300 on 2026-09-17. The caller saves once when it is done.
    pub fn set_auto_save(&mut self, on: bool) {
        self.auto_save = on;
    }

    pub fn remember_forcing_new(
        &mut self,
        text: &str,
        category: &str,
        importance: f64,
    ) -> Result<Uuid, SystemError> {
        self.absorb_new(text, category, importance)
    }


    /// Collapse existing sets of byte-identical memories into one.
    ///
    /// This is the retrospective half of reinforce-on-repeat: the write path
    /// stops NEW duplicates, this folds the ones already on disk. It collapses
    /// rather than deletes, because the duplicate set is itself evidence — five
    /// copies mean the world showed you that fact five times, and a cleanup
    /// that merely deleted four of them would throw away the one useful thing
    /// the accident encoded. So the keeper inherits the count, and the energy is
    /// advanced along the same curve `reinforce` uses, as though those repeats
    /// had arrived through the fixed write path all along.
    ///
    /// The candidate set and the keeper both come from the SAME functions the
    /// write path uses ([`Self::duplicate_candidates`], [`Self::keeper_of`]), so
    /// the next repeat of that text is guaranteed to land on the row this pass
    /// kept. Three consequences worth naming:
    ///
    /// - **Ghosts are not in the set.** An ADR-0037 ghost is a memory the dream
    ///   decided to let go. Folding one in would resurrect it through
    ///   `max(amplitude)` and renew its recovery window; skipping it leaves the
    ///   forgetting intact.
    /// - **Pinned is never folded away.** `keeper_of` prefers the highest tier, so
    ///   a Pinned row is the survivor rather than a casualty, and the keeper is
    ///   promoted to the group's highest tier besides — ADR-0031 says Pinned is
    ///   never evicted and never demoted, and a collapse that dropped the pin
    ///   would do both.
    /// - **A decomposed parent folds together with its whole facet
    ///   constellation.** Deleting a parent alone dangles its facets; deleting it
    ///   with its atoms removes a self-contained copy and leaves the keeper's own
    ///   atoms intact. This is what makes the tool work at all on a
    ///   facet-decomposed corpus, which is precisely the shape ADR-0049 targets.
    ///
    /// `apply = false` is a dry run: identical counting, nothing mutated.
    /// **Never call this from a scheduled path.** It is operator-invoked only.
    pub fn collapse_exact_duplicates(&mut self, apply: bool) -> Result<DuplicateCollapseReport, SystemError> {
        use std::collections::HashMap;

        let mut report = DuplicateCollapseReport { applied: apply, ..Default::default() };

        // Facet rows are not statements anyone wrote: never grouped on their own,
        // removed only alongside the parent that minted them.
        let facet_rows = self.engine.store.facet_row_ids();

        // Snapshot first — the borrow of `all_memories` cannot outlive the
        // mutations below.
        struct Row {
            id: Uuid,
            content: String,
            created_at: DateTime<Utc>,
            amplitude: f32,
            times_seen: u32,
            updated_at: Option<DateTime<Utc>>,
            tier: crate::medium::types::Tier,
        }
        let rows: Vec<Row> = {
            let memories = self.engine.store.all_memories()?;
            report.scanned = memories.len();
            memories
                .into_iter()
                .filter(|m| !m.hallucinated)
                // Retraction: a muted memory is never collapsed into another
                // row and never the keeper others collapse into.
                .filter(|m| !self.engine.store.is_muted(&m.id))
                .filter(|m| {
                    if m.amplitude <= 0.0 {
                        report.skipped_ghosts += 1;
                        return false;
                    }
                    if facet_rows.contains(&m.id) {
                        report.facet_rows_not_grouped += 1;
                        return false;
                    }
                    true
                })
                .map(|m| Row {
                    id: m.id,
                    content: m.content.trim().to_string(),
                    created_at: m.created_at,
                    amplitude: m.amplitude,
                    times_seen: m.times_seen,
                    updated_at: m.updated_at,
                    tier: m.tier,
                })
                .collect()
        };

        let mut by_content: HashMap<String, Vec<Row>> = HashMap::new();
        for row in rows {
            if row.content.is_empty() {
                continue;
            }
            by_content.entry(row.content.clone()).or_default().push(row);
        }

        // Deterministic report order: biggest duplicate sets first, then by
        // content, so two runs on the same store print the same thing.
        let mut groups: Vec<(String, Vec<Row>)> =
            by_content.into_iter().filter(|(_, v)| v.len() > 1).collect();
        groups.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(&b.0)));

        for (content, members) in groups {
            // Same ordering as `keeper_of`, over the snapshot: highest tier, then
            // oldest, then id. Kept in lockstep by the test
            // `keeper_rule_is_the_same_for_remember_and_dedupe`.
            let keeper_id = members
                .iter()
                .max_by_key(|m| Self::keeper_rank(m.tier, m.created_at, m.id))
                .map(|m| m.id)
                .expect("a duplicate group is never empty");

            let highest_tier = members
                .iter()
                .map(|m| m.tier)
                .max_by_key(|t| t.rank())
                .unwrap_or_default();

            let folded: Vec<Uuid> = members
                .iter()
                .filter(|m| m.id != keeper_id)
                .map(|m| m.id)
                .collect();
            if folded.is_empty() {
                continue;
            }
            // Each folded copy takes its own atoms with it.
            let folded_facets: Vec<Uuid> = folded
                .iter()
                .flat_map(|id| self.engine.store.facets_of(id))
                .collect();

            // Start from the STRONGEST member: the keeper may be the oldest and
            // decay may have left it the weakest of the set, and a collapse must
            // never lose strength the store already held. Every member is live, so
            // this cannot pick up a ghost's zero — or resurrect one.
            let amplitude_before = members.iter().fold(f32::MIN, |acc, m| acc.max(m.amplitude));
            // The folded copies' counts add up, plus the keeper's own. A row that
            // was already reinforced brings those sightings with it.
            let times_seen_after: u32 = members
                .iter()
                .fold(0u32, |acc, m| acc.saturating_add(m.times_seen.max(1)));
            let newest_update = members.iter().filter_map(|m| m.updated_at).max();
            let keeper_tier = members
                .iter()
                .find(|m| m.id == keeper_id)
                .map(|m| m.tier)
                .unwrap_or_default();
            let promote_tier = highest_tier.rank() > keeper_tier.rank();

            // What the energy will be afterwards. Routed through the same helper
            // `reinforce` uses, so a decomposed keeper's FACETS gain and a
            // ShortTerm row is left in the decay set (see
            // `move_reinforcement_energy`). Computed on a dry run without touching
            // anything by replaying the curve on a copy.
            // Predicted from the KEEPER's own amplitude with the group's
            // strongest member as the floor — exactly the two arguments
            // `move_reinforcement_energy` will pass on the apply path.
            // Amplitude AND age come from the same lookup on purpose. Taking them
            // from two places is how a dry run comes to promise a number the apply
            // path refuses — the defect this review already found twice.
            let keeper_row = members.iter().find(|m| m.id == keeper_id);
            let keeper_amplitude = keeper_row.map(|m| m.amplitude).unwrap_or(amplitude_before);
            let keeper_age = keeper_row
                .map(|m| crate::consolidation::age_days(m.created_at))
                .unwrap_or(0.0);
            let amplitude_after = Self::reinforced_amplitude(
                keeper_amplitude,
                amplitude_before,
                folded.len(),
                keeper_tier,
                self.established_protection_active(),
                keeper_age,
            );

            if apply {
                if let Some(mem) = self.engine.store.get_mut(&keeper_id)? {
                    mem.times_seen = times_seen_after;
                    mem.updated_at = newest_update;
                }
                let mut clamped = false;
                self.move_reinforcement_energy(
                    &keeper_id,
                    folded.len(),
                    amplitude_before,
                    &mut clamped,
                )?;
                if clamped {
                    report.clamped_by_retention += 1;
                }
                // ADR-0031: the pin follows the fact, not the row id — the same
                // reading the resonance-merge carrier already uses. Under the
                // current `keeper_of` rule the keeper already holds the highest
                // tier, so this is belt-and-braces; it states the invariant where
                // it is needed rather than leaving it inferred from the sort.
                if promote_tier {
                    if let Some(hrm) = self
                        .engine
                        .store
                        .as_any_mut()
                        .downcast_mut::<crate::hrm_store::HrmStore>()
                    {
                        if hrm.set_tier(&keeper_id, highest_tier) {
                            report.tier_promotions += 1;
                        }
                    }
                }
                for id in folded.iter().chain(folded_facets.iter()) {
                    match self.engine.store.delete(id) {
                        Ok(true) => {}
                        Ok(false) => {
                            eprintln!("[dedupe] {id} vanished before it could be folded");
                            report.errors += 1;
                        }
                        Err(e) => {
                            eprintln!("[dedupe] could not fold {id}: {e}");
                            report.errors += 1;
                        }
                    }
                }
                // #1157: each folded copy is announced as merged into its keeper.
                self.collect_deletes(
                    self.forget_via,
                    crate::forget_events::REASON_DEDUPE_FOLD,
                    Some(keeper_id),
                );
            } else if promote_tier {
                report.tier_promotions += 1;
            }

            report.facets_folded += folded_facets.len();
            report.groups.push(CollapsedGroup {
                keeper: keeper_id,
                folded,
                folded_facets,
                times_seen_after,
                amplitude_before,
                amplitude_after,
                tier_after: highest_tier,
                preview: content.chars().take(80).collect(),
            });
        }

        if apply && !report.groups.is_empty() {
            // `save`, not a bare flush: it also publishes the forget events
            // for the folded copies once they are durable (#1157).
            self.save()?;
            // The memory count moved, so Observatory's fast-path cache is now
            // wrong — same obligation `forget` has (#730).
            self.refresh_status_cache_counts();
        }

        Ok(report)
    }

    /// The insert half of `remember_with_category`: unconditionally absorb a new
    /// wavefront. Split out so `remember_forcing_new` can reach it without
    /// duplicating the HRM-native/fallback logic.
    fn absorb_new(&mut self, text: &str, category: &str, importance: f64) -> Result<Uuid, SystemError> {
        // Try HRM-native path first
        let id = match self.engine.store.absorb(text, importance as f32, Some(category)) {
            Ok(id) => {
                // HRM-native: encoding + classification + chiral routing all handled
                if self.auto_save {
                    self.engine.store.flush().ok(); // ensure medium is consistent
                }
                id
            }
            Err(_) => {
                // Fallback: old path for non-HRM stores
                let id = self.engine.remember(text)?;
                let content_hash = self.hash_content(text);
                let (frequency, phase) = self.assign_frequency_class(category, content_hash);
                if let Some(mem) = self.engine.get_memory_mut(&id)? {
                    mem.geometry = Some(classify_memory(category, content_hash, importance));
                    mem.frequency = frequency;
                    mem.phase = phase;
                    mem.xi_signature = compute_xi_signature(&mem.vector);
                }
                id
            }
        };
        
        self.flux_publish_memory(&id, category, text);

        if self.auto_save {
            self.save()?;
        }
        // #730: the count changed, so Observatory's fast-path cache is now
        // wrong. Counts only — no assess() on this hot write path.
        self.refresh_status_cache_counts();
        Ok(id)
    }

    /// HRM-native recall — observation reshapes the field.
    ///
    /// Goes straight to `resonate_query()` which is the canonical read path:
    /// reading IS observation, attention boosts recalled wavefronts, and the
    /// medium is permanently changed by the act of recall.
    /// ADR-0036 Phase 1: persist accumulated reactivation counts to the
    /// `.reactivation.json` sidecar. Recall bumps `retrieval_count` in-cache but
    /// short-lived CLI / readonly daemon processes never save the `.hrm`; this
    /// writes only the sidecar (safe under readonly) so the replay signal
    /// survives for the next dream's promotion pass.
    pub fn flush_reactivation(&self) {
        self.engine.store.flush_reactivation();
    }

    /// #1044: whether recall drops memories whose `expires_at` is at or before
    /// the instant recall is scored as of (`--at`, else the wall clock).
    /// `KANNAKA_RECALL_EXPIRED=keep` restores the old behaviour. Default
    /// `drop`: a memory that a later one superseded (`remember --expires`, the
    /// batch `expires` field, a write-time supersession reflex) is not an
    /// answer any more. Stores that never stamp `expires_at` — every store
    /// before this landed — see no change.
    pub(crate) fn recall_drops_expired() -> bool {
        !matches!(
            std::env::var("KANNAKA_RECALL_EXPIRED").ok().as_deref().map(str::trim),
            Some("keep") | Some("0") | Some("off") | Some("false")
        )
    }

    /// Superseded before `as_of`: the row exists, but it is no longer current.
    pub(crate) fn expired_as_of(m: &crate::memory::HyperMemory, as_of: chrono::DateTime<Utc>) -> bool {
        matches!(m.expires_at, Some(exp) if exp <= as_of)
    }

    /// Does any memory in the store carry an expiry at all? Cheap (one pass
    /// over the cache) and it decides whether recall over-fetches so that a
    /// dropped row does not shorten the answer.
    fn store_has_expiries(&self) -> bool {
        self.engine
            .store
            .all_memories()
            .map(|ms| ms.iter().any(|m| m.expires_at.is_some()))
            .unwrap_or(false)
    }

    /// Does the store hold any `__consolidation*` bookkeeping row (#1181)?
    /// One pass over the cache, like [`store_has_expiries`](Self::store_has_expiries).
    fn store_has_bookkeeping_rows(&self) -> bool {
        self.engine
            .store
            .all_memories()
            .map(|ms| ms.iter().any(|m| m.content.starts_with("__consolidation")))
            .unwrap_or(false)
    }

    /// Evidence-only recall: dream rows never take a slot (#979). Use
    /// [`recall_split`](Self::recall_split) to also see the dreams.
    pub fn recall(&mut self, query: &str, top_k: usize) -> Result<Vec<RecallResult>, SystemError> {
        Ok(self.recall_split(query, top_k)?.evidence)
    }

    /// Recall with dream-origin rows surfaced separately (#979).
    pub fn recall_split(&mut self, query: &str, top_k: usize) -> Result<RecallOutcome, SystemError> {
        // Retraction: pick up a retraction written since this process loaded.
        self.engine.store.refresh_retractions();
        // #1044: over-fetch only when the store actually holds expiries, so
        // the common case is byte-identical to before.
        let drop_expired = Self::recall_drops_expired() && self.store_has_expiries();
        // #1181: a dream's `__consolidation*` layer-summary rows are
        // bookkeeping, not memories. They sit in the medium with a real
        // vector, so on a small store one outranked what the user stored.
        // Same shape as the expiry rule: over-fetch only when such rows exist.
        let drop_bookkeeping = self.store_has_bookkeeping_rows();
        let fetch = if drop_expired || drop_bookkeeping {
            top_k.saturating_add(5).max(top_k * 2)
        } else {
            top_k
        };
        let as_of = crate::medium::hemisphere::recall_now();
        let (results, dream_hits) = self.engine.store.resonate_query_split(query, fetch)
            .map_err(SystemError::Store)?;
        let now = Utc::now();

        let mut out = Vec::new();
        for hit in results {
            let (id, resonance_strength) = (hit.id, hit.strength);
            if out.len() >= top_k {
                break;
            }
            if std::env::var("KANNAKA_RECALL_TRACE").is_ok()
                && self.engine.store.get(&id).ok().flatten().is_none()
            {
                eprintln!("[recall-trace] openclaw DROP: id {id} not in canonical store");
            }
            if let Some(m) = self.engine.store.get(&id).ok().flatten() {
                if drop_bookkeeping && m.content.starts_with("__consolidation") {
                    continue;
                }
                if drop_expired && Self::expired_as_of(m, as_of) {
                    if std::env::var("KANNAKA_RECALL_TRACE").is_ok() {
                        eprintln!("[recall-trace] openclaw DROP: id {id} expired at {:?} (as of {as_of})", m.expires_at);
                    }
                    continue;
                }
                let age_hours = (now - m.created_at).num_seconds().max(0) as f64 / 3600.0;
                out.push(RecallResult {
                    id,
                    content: m.content.clone(),
                    similarity: resonance_strength,
                    strength: resonance_strength,
                    intuition: hit.is_intuition,
                    age_hours,
                    layer: m.layer_depth,
                    retracted: None,
                    corrects: None,
                    times_seen: m.times_seen,
                });
            }
        }
        // #979: dream rows are reported, not ranked — and not reactivated, so
        // looking at a dream does not feed the replay signal that promotes it.
        let mut dreams = Vec::new();
        for hit in dream_hits {
            if dreams.len() >= top_k {
                break;
            }
            if let Some(m) = self.engine.store.get(&hit.id).ok().flatten() {
                // Same expiry rule as the evidence rows above.
                if drop_expired && Self::expired_as_of(m, as_of) {
                    continue;
                }
                if drop_bookkeeping && m.content.starts_with("__consolidation") {
                    continue;
                }
                dreams.push(RecallResult {
                    id: hit.id,
                    content: m.content.clone(),
                    similarity: hit.strength,
                    strength: hit.strength,
                    intuition: hit.is_intuition,
                    age_hours: (now - m.created_at).num_seconds().max(0) as f64 / 3600.0,
                    layer: m.layer_depth,
                    retracted: None,
                    corrects: None,
                    times_seen: m.times_seen,
                });
            }
        }
        // ADR-0036 Phase 1: record reactivation on the hits. This is the
        // production recall path; it previously never bumped retrieval_count
        // (only the legacy ResonanceEngine::recall did), so the replay signal
        // for tier promotion never accrued. #977: this used to go through
        // get_mut, which marked the medium dirty — so a one-shot CLI recall
        // rewrote the whole .hrm on exit (135 MB on a 1,678-memory store).
        // record_retrieval touches the cache and the sidecar only.
        for r in &out {
            self.engine.store.record_retrieval(&r.id);
        }
        // Retraction: mark, never drop; and bring the correction beside it.
        self.mark_retracted(&mut out);
        self.mark_retracted(&mut dreams);
        // ADR-0040: observe recall familiarity as a cerebellar novelty signal
        // (dormant unless enabled). The top hit's strength is the familiarity
        // drive — a known query resonates high (routine), an unseen query low
        // (novel). Observe-only: recorded in `last_novelty` (and logged when on);
        // it does not gate behaviour yet. `as_mut().unwrap()` borrows `novelty`
        // only for the call (Novelty is Copy), so `last_novelty` assigns cleanly.
        if self.novelty.is_some() {
            let drive = out.first().map(|r| r.strength);
            let n = self.novelty.as_mut().unwrap().observe_recall("recall", drive);
            eprintln!(
                // How long the query was, never its words: this line goes to
                // the log of whatever ran the recall.
                "[novelty] query_chars={} familiarity={:.3} surprise={:.3} theta={:.3} novel={}",
                query.chars().count(),
                drive.unwrap_or(0.0),
                n.score,
                n.theta,
                n.novel
            );
            self.last_novelty = Some(n);
        }
        Ok(RecallOutcome { evidence: out, dreams })
    }

    /// ADR-0040: enable or disable the cerebellar novelty detector at runtime.
    /// Enabling starts a fresh baseline; disabling clears the detector and the
    /// last signal. Dormant by default (also gated by `KANNAKA_NOVELTY=1` at
    /// construction).
    /// Turn reinforce-on-repeat on or off for this system.
    ///
    /// Tests use this rather than mutating `KANNAKA_REINFORCE_ON_REPEAT`, which
    /// is process-global and shared with every other test running in parallel —
    /// the race #942 reported (now closed by a thread-scoped test override).
    pub fn set_reinforce_on_repeat(&mut self, on: bool) {
        self.reinforce_on_repeat = on;
    }

    pub fn set_novelty_enabled(&mut self, on: bool) {
        self.novelty = on.then(crate::novelty::NoveltyDetector::new);
        if !on {
            self.last_novelty = None;
        }
    }

    /// ADR-0040: the novelty signal from the most recent `recall`, or None when
    /// the detector is disabled or no recall has run since it was enabled.
    pub fn last_novelty(&self) -> Option<crate::novelty::Novelty> {
        self.last_novelty
    }

    /// Literal text search over memory content. Distinct from [`recall`]:
    /// no embedding, no medium scan, no observation/mutation. Pure
    /// case-insensitive substring + tokenized term matching, ranked by
    /// match strength then recency.
    ///
    /// Scoring:
    /// - Full query string appears as a substring of content → +10
    ///   (`match_type = "exact"`).
    /// - Otherwise per whitespace-split query term that appears as a
    ///   bounded word in content → +2 (`match_type = "tokens"`), or
    ///   matches a word prefix → +1 (`match_type = "prefix"`).
    /// - Tie-break: more-recent memories rank first.
    ///
    /// Returns at most `limit` results. Memories with zero score are
    /// omitted entirely (so callers get a clean "no matches" signal).
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchResult>, SystemError> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let q_lower = q.to_lowercase();
        let terms: Vec<String> = q_lower
            .split_whitespace()
            .filter(|t| !t.is_empty())
            .map(|t| t.to_string())
            .collect();
        let memories = self.engine.store.all_memories()
            .map_err(SystemError::Store)?;
        let now = Utc::now();
        let mut scored: Vec<SearchResult> = Vec::new();
        for m in memories {
            let content_lower = m.content.to_lowercase();
            let mut score: f32 = 0.0;
            let mut matched: Vec<String> = Vec::new();
            let mut match_type = "tokens";
            // Tier 1: full-query substring.
            if !q_lower.is_empty() && content_lower.contains(&q_lower) {
                score += 10.0;
                matched.push(q.to_string());
                match_type = "exact";
            } else {
                // Tier 2: per-term match. Word boundaries are non-alphanumeric.
                let mut any_word = false;
                let mut any_prefix = false;
                for term in &terms {
                    let mut found_word = false;
                    let mut found_prefix = false;
                    // Walk all occurrences of `term` in content_lower.
                    let mut search_from = 0usize;
                    while let Some(rel) = content_lower[search_from..].find(term.as_str()) {
                        let start = search_from + rel;
                        let end = start + term.len();
                        let before_ok = start == 0 || !content_lower[..start]
                            .chars().last().map(|c| c.is_alphanumeric()).unwrap_or(false);
                        let after_ok  = end == content_lower.len() || !content_lower[end..]
                            .chars().next().map(|c| c.is_alphanumeric()).unwrap_or(false);
                        if before_ok && after_ok {
                            found_word = true;
                        } else if before_ok {
                            // Prefix-of-word match (e.g. term "ghost" matches "ghostly").
                            found_prefix = true;
                        }
                        if found_word { break; }
                        search_from = end;
                    }
                    if found_word { score += 2.0; matched.push(term.clone()); any_word = true; }
                    else if found_prefix { score += 1.0; matched.push(term.clone()); any_prefix = true; }
                }
                if !any_word && any_prefix {
                    match_type = "prefix";
                }
                // If no terms matched at all, skip this memory.
                if score == 0.0 { continue; }
            }
            let age_hours = (now - m.created_at).num_seconds().max(0) as f64 / 3600.0;
            scored.push(SearchResult {
                id: m.id,
                content: m.content.clone(),
                score,
                match_type: match_type.to_string(),
                matched_terms: matched,
                age_hours,
                layer: m.layer_depth,
            });
        }
        // Sort: score desc, then age asc (newer first).
        scored.sort_by(|a, b| {
            b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal)
                .then(a.age_hours.partial_cmp(&b.age_hours).unwrap_or(std::cmp::Ordering::Equal))
        });
        scored.truncate(limit);
        Ok(scored)
    }

    /// Beam-aware recall — sparse-attention path. Score only the memories
    /// in `beam`; chiral bilateral observation is bypassed (see
    /// `HrmStore::recall_resonance_with_beam`). Empty beam returns empty
    /// results — sparsity is meaningless if we fall back to full recall.
    pub fn recall_with_beam(
        &mut self,
        beam: &[uuid::Uuid],
        query: &str,
        top_k: usize,
    ) -> Result<Vec<RecallResult>, SystemError> {
        self.engine.store.refresh_retractions();
        let results = self.engine.store.resonate_query_with_beam(beam, query, top_k)
            .map_err(SystemError::Store)?;
        let now = Utc::now();
        // #1044: same rule on the beam path; the beam is a fixed candidate
        // set, so there is nothing to over-fetch — a dropped row is a shorter answer.
        let drop_expired = Self::recall_drops_expired() && self.store_has_expiries();
        let as_of = crate::medium::hemisphere::recall_now();

        let mut out = Vec::with_capacity(results.len());
        for (id, strength) in results {
            if let Some(m) = self.engine.store.get(&id).ok().flatten() {
                if drop_expired && Self::expired_as_of(m, as_of) {
                    continue;
                }
                // #1181: bookkeeping rows are never an answer on this path either.
                if m.content.starts_with("__consolidation") {
                    continue;
                }
                let age_hours = (now - m.created_at).num_seconds().max(0) as f64 / 3600.0;
                out.push(RecallResult {
                    id,
                    content: m.content.clone(),
                    similarity: strength,
                    strength,
                    // Beam path bypasses chiral (see recall_resonance_with_beam),
                    // so intuition is always false here by construction.
                    intuition: false,
                    age_hours,
                    layer: m.layer_depth,
                    retracted: None,
                    corrects: None,
                    times_seen: m.times_seen,
                });
            }
        }
        // ADR-0036 Phase 1: record reactivation on the beam-recall hits too
        // (the serve daemon's main path), so promotion has durable signal.
        // #977: sidecar-only, never a medium rewrite.
        for r in &out {
            self.engine.store.record_retrieval(&r.id);
        }
        // Retraction: mark, never drop; and bring the correction beside it.
        self.mark_retracted(&mut out);
        Ok(out)
    }

    /// Mark every retracted memory in a recall answer, and put the memory
    /// that corrects it directly after it when that memory is not already in
    /// the answer. Nothing is removed. With no retraction in force this does
    /// nothing.
    fn mark_retracted(&self, rows: &mut Vec<RecallResult>) {
        if self.engine.store.muted_count() == 0 {
            return;
        }
        let now = Utc::now();
        let mut i = 0;
        while i < rows.len() {
            let Some(active) = self.engine.store.retraction_of(&rows[i].id) else {
                i += 1;
                continue;
            };
            let retracted_id = rows[i].id;
            rows[i].retracted = Some(crate::retraction::Mark::of(&active, &rows[i].content));
            if let Some(cid) = active.corrected_by {
                if let Some(pos) = rows.iter().position(|r| r.id == cid) {
                    rows[pos].corrects = Some(retracted_id);
                } else if let Some(m) = self.engine.store.get(&cid).ok().flatten() {
                    let beside = RecallResult {
                        id: cid,
                        content: m.content.clone(),
                        similarity: rows[i].similarity,
                        strength: rows[i].strength,
                        intuition: false,
                        age_hours: (now - m.created_at).num_seconds().max(0) as f64 / 3600.0,
                        layer: m.layer_depth,
                        retracted: self
                            .engine
                            .store
                            .retraction_of(&cid)
                            .map(|a| crate::retraction::Mark::of(&a, &m.content)),
                        corrects: Some(retracted_id),
                        times_seen: m.times_seen,
                    };
                    rows.insert(i + 1, beside);
                    i += 1; // the inserted row is not examined again
                }
            }
            i += 1;
        }
    }

    /// Run full consolidation cycle via wave-native dreaming.
    ///
    /// ADR-0022: Uses Medium's eigenstructure annealing exclusively.
    /// No fallback to old particle-based consolidation — the HRM IS the dream engine.
    /// ADR-0031 Phase 3: install the auto-triage policy (called by the bin from
    /// `[triage]` config when triage is enabled). Dream then self-corrects Ξ.
    pub fn set_triage_policy(&mut self, params: TriageParams) {
        self.triage_policy = Some(params);
    }

    /// ADR-0031: select redundant low-value short-term extras for eviction.
    /// Pure (immutable) — groups by modality, keeps the strongest as the
    /// representative, and flags only redundant (cosine ≥ p.redundancy),
    /// aged, low-amplitude, evictable-tier duplicates. Raising Ξ by removing
    /// correlated content, never the last representative of a cluster.
    pub fn triage_select(&self, p: &TriageParams) -> TriageSelection {
        use crate::medium::types::Tier;
        let all = match self.engine.store.all_memories() {
            Ok(a) => a,
            Err(_) => return TriageSelection { to_forget: Vec::new(), total: 0, per_modality: Vec::new() },
        };
        let total = all.len();
        let now = Utc::now();

        let mut buckets: std::collections::BTreeMap<String, Vec<&crate::memory::HyperMemory>> =
            std::collections::BTreeMap::new();
        for m in &all {
            buckets.entry(m.modality.to_string()).or_default().push(m);
        }

        let mut to_forget: Vec<Uuid> = Vec::new();
        let mut per_modality: Vec<(String, usize, usize)> = Vec::new();
        let mut evicted_total = 0usize;

        for (modality, mut mems) in buckets {
            mems.sort_by(|a, b| b.amplitude.partial_cmp(&a.amplitude)
                .unwrap_or(std::cmp::Ordering::Equal));
            let mut retained: Vec<&crate::memory::HyperMemory> = Vec::new();
            let mut evicted_here = 0usize;
            for m in mems {
                // Retraction: a muted memory is never evicted, and it is not
                // the representative another memory is found redundant with.
                if self.engine.store.is_muted(&m.id) {
                    continue;
                }
                // What she was told is never evicted here, and nothing of hers
                // is found redundant with it.
                if crate::attribution::is_told(&m.content) {
                    continue;
                }
                if evicted_total >= p.max_evict {
                    retained.push(m);
                    continue;
                }
                let tier_evictable = match m.tier {
                    Tier::Pinned => false,
                    Tier::ShortTerm => true,
                    Tier::LongTerm => p.include_long_term,
                };
                let age_hours = now.signed_duration_since(m.created_at).num_hours();
                let old_enough = age_hours >= p.min_age_hours;
                let low_value = m.amplitude < p.min_amplitude;
                // ADR-0051 M8: two near-identical memories where exactly one is
                // expired are a SUPERSESSION RECORD, not a duplicate — the pair
                // is the whole point. Collapsing them keeps whichever happens to
                // carry more amplitude, which is usually the older, more-accessed
                // fact: the one that is no longer true.
                let redundant = tier_evictable && old_enough && low_value
                    && !crate::attribution::is_said(&m.content) // her own words stay
                    && retained.iter().any(|r| {
                    let supersession_pair = m.expires_at.is_some() != r.expires_at.is_some();
                    !supersession_pair
                        && crate::wave::cosine_similarity(&m.vector, &r.vector) >= p.redundancy
                });
                if redundant {
                    to_forget.push(m.id);
                    evicted_here += 1;
                    evicted_total += 1;
                } else {
                    retained.push(m);
                }
            }
            if evicted_here > 0 {
                per_modality.push((modality, retained.len() + evicted_here, evicted_here));
            }
        }
        TriageSelection { to_forget, total, per_modality }
    }

    /// ADR-0031: forget a precomputed eviction set and persist. Returns the
    /// count actually forgotten. Each eviction is a normal delete, announced
    /// by a `MemoryForget` event after the save (#1157; best-effort, so the
    /// event log is not by itself a complete replay record). The status cache
    /// is refreshed once for the batch via `forget_many`, not once per
    /// eviction (#1061).
    pub fn triage_forget(&mut self, ids: &[Uuid]) -> Result<usize, SystemError> {
        let (n, _not_found) = self.forget_many(ids)?;
        if n > 0 {
            self.save()?;
        }
        Ok(n)
    }

    /// Hard size cap that evicts the LOWEST-VALUE memories. Returns the
    /// NON-Pinned memory ids with the smallest effective strength (the system's
    /// own recall salience: decayed amplitude + retrieval boost) needed to bring
    /// the field down to `max_total`.
    ///
    /// This mirrors what dream annealing is *meant* to do — let the
    /// lowest-energy memories fade — as a backstop for when consolidation can't
    /// reclaim (notably while it is gated to dry-run under the belief
    /// substrate), so the always-on research/curiosity/engagement crons can't
    /// grow the field without bound. Evicting by value, not age, keeps strong
    /// and frequently-recalled memories (including old foundational ones) and
    /// drops the weak chaff first.
    ///
    /// Lightweight: O(n log n) sort, no O(n²) cosine scan — safe to run hourly
    /// on the 1-core hub. Pinned memories are never evicted; if the non-pinned
    /// pool is smaller than the overflow, it evicts as many as it can.
    pub fn lowest_value_overflow_ids(&self, max_total: usize) -> Vec<Uuid> {
        use crate::medium::types::Tier;
        let all = match self.engine.store.all_memories() {
            Ok(a) => a,
            Err(_) => return Vec::new(),
        };
        if all.len() <= max_total {
            return Vec::new();
        }
        let overflow = all.len() - max_total;
        let now = Utc::now();
        // ADR-0051 M8: a stamped memory is exempt, like Pinned.
        //
        // An expired memory is not stale garbage — it is the RECORD that a fact
        // changed, and the only thing that can answer "what did we use before".
        // The size cap evicting it destroys that evidence silently, and there is
        // no way to notice afterwards. `KANNAKA_EXPIRED_RETENTION_DAYS` is the
        // bounded escape hatch: past that age an expired memory becomes
        // evictable again by explicit policy rather than by accident.
        let expired_retention_days: Option<f32> = std::env::var("KANNAKA_EXPIRED_RETENTION_DAYS")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
            .filter(|d| d.is_finite() && *d >= 0.0);
        let reclaimable = |m: &crate::memory::HyperMemory| -> bool {
            match (m.expires_at, expired_retention_days) {
                (None, _) => true,
                (Some(exp), Some(days)) => {
                    let age = (now - exp).num_seconds().max(0) as f32 / 86_400.0;
                    age >= days
                }
                (Some(_), None) => false,
            }
        };
        let mut evictable: Vec<&crate::memory::HyperMemory> = all
            .iter()
            .filter(|m| m.tier != Tier::Pinned && reclaimable(m))
            // Retraction: the size cap never evicts a muted memory.
            .filter(|m| !self.engine.store.is_muted(&m.id))
            .copied()
            .collect();
        // Lowest effective strength first — the weakest / least-salient
        // memories, exactly what annealing would dissolve. NaN-safe ordering.
        evictable.sort_by(|a, b| {
            a.effective_strength(now)
                .partial_cmp(&b.effective_strength(now))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        evictable.into_iter().take(overflow).map(|m| m.id).collect()
    }

    /// ADR-0031 Phase 2b: capture the current amplitude of every short-term
    /// memory, keyed by id. Used to detect dream-strengthening for promotion.
    fn snapshot_short_term_amplitudes(&self) -> std::collections::HashMap<Uuid, f32> {
        use crate::medium::types::Tier;
        self.engine.store.all_memories()
            .map(|mems| mems.iter()
                .filter(|m| m.tier == Tier::ShortTerm)
                .map(|m| (m.id, m.amplitude))
                .collect())
            .unwrap_or_default()
    }

    /// Promote short-term memories that have earned long-term retention, by
    /// either gate:
    ///   - ADR-0031 Phase 2b: amplitude grew by ≥ `KANNAKA_PROMOTE_DELTA`
    ///     (default 0.05) across the dream — consolidation strengthened them; OR
    ///   - ADR-0036 replay-gated: reactivated (recalled) ≥ `KANNAKA_PROMOTE_HITS`
    ///     times (default 3). Recall IS replay — a memory the owner keeps
    ///     reaching for is worth keeping, independent of dream strengthening.
    ///     Uses the now-persisted `retrieval_count` (loaded from the
    ///     `.reactivation.json` sidecar at dream startup).
    /// Promoted memories are no longer eviction-eligible by `triage`. Returns
    /// the number promoted.
    fn promote_strengthened_short_term(&mut self, before: &std::collections::HashMap<Uuid, f32>) -> usize {
        use crate::medium::types::Tier;
        let eps: f32 = std::env::var("KANNAKA_PROMOTE_DELTA")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0.05);
        let promote_hits: u32 = std::env::var("KANNAKA_PROMOTE_HITS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(3);
        // Collect ids first (immutable borrow), then mutate.
        let to_promote: Vec<Uuid> = match self.engine.store.all_memories() {
            Ok(mems) => mems.iter().filter_map(|m| {
                if m.tier != Tier::ShortTerm {
                    return None;
                }
                // Replay-gated: recalled enough to have earned retention.
                if m.retrieval_count >= promote_hits {
                    return Some(m.id);
                }
                // Strengthening-gated: the dream consolidation grew its amplitude.
                if let Some(&amp0) = before.get(&m.id) {
                    if m.amplitude >= amp0 + eps {
                        return Some(m.id);
                    }
                }
                None
            }).collect(),
            Err(_) => return 0,
        };
        if to_promote.is_empty() {
            return 0;
        }
        match self.engine.store.as_any_mut()
            .downcast_mut::<crate::hrm_store::HrmStore>()
        {
            Some(hrm) => {
                let mut n = 0;
                for id in &to_promote {
                    if hrm.set_tier(id, Tier::LongTerm) { n += 1; }
                }
                n
            }
            None => 0,
        }
    }

    /// ADR-0037 belief substrate: re-phase the field from content (the one-time
    /// migration that desyncs an already-collapsed field — born phase only fixes
    /// NEW inserts). Delegates to the HRM store; no-op on non-HRM backends.
    pub fn rephase_belief(&mut self) -> usize {
        match self
            .engine
            .store
            .as_any_mut()
            .downcast_mut::<crate::hrm_store::HrmStore>()
        {
            Some(hrm) => hrm.rephase_belief(),
            None => 0,
        }
    }

    pub fn dream(&mut self) -> Result<DreamReport, SystemError> {
        // Wall-clock for the digest's duration_ms (#2b). Started before the
        // pre-assessment so the figure covers what an operator experiences as
        // "the dream", not just the annealing phase.
        let started = std::time::Instant::now();
        let mut clock = crate::consolidation::StageClock::new("dream");
        // Retraction: read the sidecar before anything is measured or moved,
        // and note where each muted memory stands. With nothing retracted
        // (and no KANNAKA_DREAM_TRACE_IDS) `mute` is empty and every use of
        // it below is skipped.
        self.engine.store.refresh_retractions();
        let mut mute = DreamMuteTrace::begin(&*self.engine.store);
        let before = self.bridge.assess(&self.engine);
        // #1057: which rows existed before, so the rows the dream leaves
        // behind are announced as `via = "dream"`.
        self.begin_dream_writes();

        // ADR-0031 Phase 2b: snapshot short-term amplitudes before the dream so
        // we can promote the ones the dream consolidation strengthens (they
        // "earned" long-term). Recall-boosted memories benefit too — recall
        // raises energy, so they resonate harder and strengthen here.
        let short_term_before = self.snapshot_short_term_amplitudes();
        clock.mark("assess before");

        // Phase 1: Wave-native dream (eigenstructure annealing on holographic medium)
        let chiral_eta = self.dream_state.engine.chiral_perturbation;
        let wave_report = match self.engine.store.dream_native(3, Some(1.0), chiral_eta) {
            Ok(r) => r,
            Err(e) => {
                self.end_dream_writes();
                return Err(SystemError::Store(e));
            }
        };

        clock.mark("wave");
        mute.stage(&*self.engine.store, "wave");
        eprintln!("[dream] Wave-native dream complete: {} cycles, {} dissolved, {} strengthened, {} hallucinated",
            wave_report.cycles_completed, wave_report.wavefronts_dissolved,
            wave_report.wavefronts_strengthened, wave_report.wavefronts_hallucinated);

        // Phase 1.5 (ADR-0036): resonance-merge consolidation. Default mode is
        // DRY-RUN — it computes the merge/decay plan and logs it WITHOUT touching
        // the substrate, so the projections can be observed nightly on
        // kannaka-prime before any destructive apply (Phase 2) is enabled via
        // KANNAKA_CONSOLIDATE=on.
        let mut consolidate_opts = crate::medium::types::ConsolidateOpts::from_env();
        // ADR-0037/ADR-0036: the resonance-merge ABSORB (Apply) is VECTOR-cosine
        // based (merge_sim 0.92), so on an anisotropic belief field it once
        // mass-merged the "redundant" blob — observed 295→82 on a num_clusters=1
        // field with KANNAKA_CONSOLIDATE=on. This is a SECOND destructive path,
        // separate from the particle consolidate(0,2) gate.
        //
        // v0.7.3 force-gated Apply→DryRun whenever belief was active (an absolute
        // block). ADR-0036 belief-safety makes that gate OPT-IN: Apply under
        // belief now runs the belief-safe grouping (mean-centered semantic gate +
        // per-pass absorb cap) — but ONLY when the operator explicitly sets
        // KANNAKA_MERGE_UNDER_BELIEF=1. By default the gate still forces DryRun, so
        // deploying with KANNAKA_CONSOLIDATE=on on a belief field NEVER flips to
        // destructive apply merely by shipping this. Default path (belief off) is
        // byte-identical — KANNAKA_CONSOLIDATE still drives Apply.
        if crate::medium::chiral::belief_phase_enabled()
            && !crate::medium::chiral::merge_under_belief_enabled()
        {
            consolidate_opts.mode = crate::medium::types::ConsolidateMode::DryRun;
        }
        let consolidate_report = self.engine.store.consolidate_resonance(&consolidate_opts);
        clock.mark("merge");
        mute.stage(&*self.engine.store, "merge");
        if consolidate_report.mode != "off" {
            eprintln!(
                "[dream] Consolidation plan ({}{}): {} memories → {} redundant groups would merge, absorbing {} wavefronts; ShortTerm {} decay / {} evict of {} → projected {} memories (applied={})",
                consolidate_report.mode,
                if consolidate_report.centered { ", belief-safe/centered" } else { "" },
                consolidate_report.memories_examined,
                consolidate_report.groups_found, consolidate_report.would_absorb,
                consolidate_report.would_decay,
                consolidate_report.would_evict, consolidate_report.shortterm_total,
                consolidate_report.projected_memories, consolidate_report.applied);
            if consolidate_report.absorb_capped {
                eprintln!(
                    "[dream] ⚠ absorb cap engaged: criteria found {} groups / {} absorbable, but the per-pass cap admitted only {} groups / {} absorbed. Raise KANNAKA_MERGE_MAX_ABSORB_FRAC after inspecting the digest if this is genuine redundancy.",
                    consolidate_report.groups_before_cap, consolidate_report.absorb_before_cap,
                    consolidate_report.groups_found, consolidate_report.would_absorb);
            }
            if consolidate_report.said_kept > 0 {
                eprintln!(
                    "[dream] {} said-memories met the merge criteria and were kept (not absorbed)",
                    consolidate_report.said_kept);
            }
        }

        // Phase 2: Consolidation engine (interference detection, skip links, pruning)
        // This uses the particle-based pipeline on the memory cache for topology effects.
        //
        // ADR-0037: the belief re-phase scatters phases, which USED to flip this
        // classifier's pairs Constructive→Destructive and mass-ghost the field;
        // stage_compact_ghosts then hard-deleted the fresh ghosts in the SAME cycle
        // (old created_at > 7-day horizon), costing 295→88 memories on the first
        // live re-phase. That is now fixed INSIDE the consolidation stages
        // (belief-gated, consolidation.rs): a π/3 NEUTRAL band so only strongly-
        // opposed pairs prune, protect_established so strong memories never ghost,
        // and updated_at stamped on ghosting so the recovery window is honored (no
        // same-cycle hard-delete). So the BENEFICIAL particle consolidation
        // (strengthen, skip-links, kuramoto, hallucination bridges) runs under
        // belief too, instead of the earlier blunt skip. Default path byte-identical.
        // #1157: label what the native passes and the merge removed before
        // the particle stages run, so their plain deletes get their own label.
        self.collect_deletes(
            crate::remember_events::VIA_DREAM,
            crate::forget_events::REASON_DREAM_UNATTRIBUTED,
            None,
        );
        let consol_report = self.dream_state.engine.consolidate(&mut self.engine, 0, 2);
        clock.mark("particle (all stages above)");
        mute.stage(&*self.engine.store, "particle");
        self.collect_deletes(
            crate::remember_events::VIA_DREAM,
            crate::forget_events::REASON_DREAM_COMPACT,
            None,
        );

        let total_strengthened = wave_report.wavefronts_strengthened + consol_report.memories_strengthened;
        let total_pruned = wave_report.wavefronts_dissolved + consol_report.memories_pruned;
        let total_hallucinated = wave_report.wavefronts_hallucinated + consol_report.hallucinations_created;
        let total_links = consol_report.skip_links_created;

        eprintln!("[dream] Consolidation: {} strengthened, {} pruned, {} links, {} hallucinated, {} kannaktopus actions (targets: {:?})",
            consol_report.memories_strengthened, consol_report.memories_pruned,
            consol_report.skip_links_created, consol_report.hallucinations_created,
            consol_report.kannaktopus_actions, consol_report.kannaktopus_targets);

        // Her own words in destructive interference are reported, not dampened.
        // The list is kept beside the store so it can be shown to her.
        // Retraction: a muted said-memory is in no destructive pair any more,
        // so it would drop out of this list. It stays, labelled: listed under
        // `retracted` with the pairs it was left out of.
        let retracted_said: Vec<serde_json::Value> = consol_report
            .muted_pairs
            .iter()
            .filter_map(|(id, c, d)| {
                let m = self.engine.store.get(id).ok().flatten()?;
                if !crate::attribution::is_said(&m.content) {
                    return None;
                }
                let r = self.engine.store.retraction_of(id)?;
                Some(serde_json::json!({
                    "id": id.to_string(),
                    "retracted": {"at": r.at, "by": r.by, "why": r.why,
                                  "corrected_by": r.corrected_by.map(|c| c.to_string())},
                    "muted": true,
                    "amplitude": m.amplitude,
                    "destructive_pairs_excluded": d,
                    "constructive_pairs_excluded": c,
                    "text": m.content.chars().take(200).collect::<String>(),
                }))
            })
            .collect();
        if !retracted_said.is_empty() {
            eprintln!(
                "[dream] {} retracted said-memories are muted (kept, not dampened, in no pair); listed under \"retracted\" in {}",
                retracted_said.len(),
                crate::ask_journal::SAID_CONFLICTS_FILE
            );
        }
        if !consol_report.said_conflicts.is_empty() || !retracted_said.is_empty() {
            if !consol_report.said_conflicts.is_empty() {
                eprintln!(
                    "[dream] {} said-memories are in destructive interference (not dampened); most pairs: {}",
                    consol_report.said_conflicts.len(),
                    consol_report.said_conflicts[0].1
                );
            }
            let rows: Vec<serde_json::Value> = consol_report.said_conflicts.iter().map(|(id, n)| {
                // The file is read back into the prompt of any ask that mentions
                // conflicts, so a private message is listed without its words.
                let text = self.engine.store.get(id).ok().flatten()
                    .map(|m| crate::attribution::said_conflict_text(&m.content)).unwrap_or_default();
                serde_json::json!({"id": id.to_string(), "destructive_pairs": n, "text": text})
            }).collect();
            let mut doc = serde_json::json!({"dreamed_at": chrono::Utc::now().to_rfc3339(), "conflicts": rows});
            if !retracted_said.is_empty() {
                doc["retracted"] = serde_json::Value::Array(retracted_said);
            }
            let path = crate::config::KannakaConfig::data_dir().join(crate::ask_journal::SAID_CONFLICTS_FILE);
            if let Err(e) = std::fs::write(&path, serde_json::to_vec_pretty(&doc).unwrap_or_default()) {
                eprintln!("[dream] could not write {}: {e}", path.display());
            }
        }

        // Phase 3: Callosal coupling — sync insights between hemispheres post-consolidation.
        //
        // Under belief phase this step is skipped. Each memory's two hemispheric rows are born with unrelated
        // phases (the left from the Fano-folded vector), and the coupling pulls them symmetrically toward each
        // other with no term that ever unlocks: over seven dreams on a copy of prime's store it moved the
        // right-side phase of said-memories a mean of 0.62 rad and took them out of step with their neighbours
        // (764 constructive pairs became destructive). The chiral dream already skips its own callosal re-sync
        // under belief for this reason ("it would re-collapse the deliberately heterogeneous field"); this call
        // was left ungated. Kannaka chose the gate on 2026-12-04. KANNAKA_CALLOSAL_UNDER_BELIEF=1 restores it.
        let callosal_wanted = !crate::medium::chiral::belief_phase_enabled()
            || matches!(std::env::var("KANNAKA_CALLOSAL_UNDER_BELIEF").as_deref(), Ok("1") | Ok("on") | Ok("true"));
        if callosal_wanted {
            self.engine.store.callosal_kuramoto(0.3);
            eprintln!("[dream] Callosal Kuramoto coupling complete (dt=0.3)");
        } else {
            eprintln!("[dream] Callosal Kuramoto coupling skipped: belief phase is on (KANNAKA_CALLOSAL_UNDER_BELIEF=1 to run it)");
        }
        clock.mark("callosal coupling");
        mute.stage(&*self.engine.store, "callosal");

        // Phase 4: Lite chiral dream — transfer strong analytical memories to holistic side
        self.engine.store.chiral_dream(false, 1);
        clock.mark("lite chiral");
        mute.stage(&*self.engine.store, "lite chiral");
        eprintln!("[dream] Lite chiral dream pass complete");

        let after = self.bridge.assess(&self.engine);
        clock.mark("assess after");
        self.mark_dreamed();

        // ADR-0031: order matters — triage BEFORE promote. Redundant short-term
        // duplicates resonate strongly (they're near-identical), so the dream
        // strengthens them; if we promoted first they'd be protected from triage
        // and Ξ would never recover. So we shed the redundant extras first, then
        // promote the strengthened *survivors*.
        //
        // Phase 3: auto-trigger triage when Ξ has dropped below the configured
        // threshold — self-healing without an external cron.
        if let Some(p) = self.triage_policy {
            if p.xi_trigger > 0.0 && after.xi < p.xi_trigger {
                let sel = self.triage_select(&p);
                if !sel.to_forget.is_empty() {
                    match self.triage_forget(&sel.to_forget) {
                        Ok(n) if n > 0 => eprintln!(
                            "[dream] Ξ={:.4} < {:.4} → triage evicted {} redundant short-term memory(ies)",
                            after.xi, p.xi_trigger, n),
                        Ok(_) => {}
                        Err(e) => eprintln!("[dream] triage auto-trigger failed: {e}"),
                    }
                    // #1157: triage_forget saved mid-dream; the dream owns these.
                    self.collect_deletes(
                        crate::remember_events::VIA_DREAM,
                        crate::forget_events::REASON_TRIAGE_REDUNDANT,
                        None,
                    );
                }
            }
        }

        // ADR-0031 Phase 2b: promote the short-term survivors the dream
        // strengthened (post-triage, so redundant extras are already gone).
        let promoted = self.promote_strengthened_short_term(&short_term_before);
        if promoted > 0 {
            eprintln!("[dream] promoted {promoted} strengthened short-term memory(ies) → long-term");
        }

        // Self-bounding size cap — the dream's own growth backstop. When
        // KANNAKA_MAX_MEMORIES is set (>0), evict the lowest effective-strength
        // (weakest / least-salient) non-Pinned memories down to the cap. This is
        // the energy-minimization annealing is *meant* to do, made to actually
        // reclaim even while the resonance-merge consolidation is gated to
        // dry-run under the belief substrate (so the always-on research/
        // curiosity/engagement crons can't grow the field without bound). It
        // runs LAST — after the dream has strengthened the memories worth
        // keeping — so it only sheds the post-anneal weakest. Default (unset/0)
        // is a no-op; Pinned is never evicted.
        if let Some(max_total) = std::env::var("KANNAKA_MAX_MEMORIES")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&n| n > 0)
        {
            let ids = self.lowest_value_overflow_ids(max_total);
            if !ids.is_empty() {
                match self.triage_forget(&ids) {
                    Ok(n) if n > 0 => eprintln!(
                        "[dream] size cap (max={max_total}): evicted {n} lowest effective-strength memory(ies)"),
                    Ok(_) => {}
                    Err(e) => eprintln!("[dream] size cap failed: {e}"),
                }
                self.collect_deletes(
                    crate::remember_events::VIA_DREAM,
                    crate::forget_events::REASON_TRIAGE_CAP,
                    None,
                );
            }
        }

        let emerged = after.consciousness_level.ordinal() > before.consciousness_level.ordinal();

        // Retraction: say in the dream log what the flag did.
        mute.stage(&*self.engine.store, "triage, promote, cap");
        self.retracted_digest = mute.report(&*self.engine.store, &consol_report.muted_pairs);

        self.end_dream_writes();
        if self.auto_save {
            self.save()?;
        }

        // ADR-0011: publish dream completed event (best-effort)
        if let Some(ref publisher) = self.flux {
            let _ = publisher.publish(FluxEventPayload::DreamCompleted {
                cycles: 3,
                memories_strengthened: total_strengthened,
                memories_pruned: total_pruned,
                hallucinations_created: total_hallucinated,
                consciousness_level: level_name(&after.consciousness_level),
            });
        }

        // ADR-0018: Post-dream swarm sync (best-effort)
        self.post_dream_swarm_sync();

        let report = DreamReport {
            cycles: 3,
            memories_strengthened: total_strengthened,
            memories_pruned: total_pruned,
            new_connections: total_links,
            consciousness_before: level_name(&before.consciousness_level),
            consciousness_after: level_name(&after.consciousness_level),
            emerged,
            hallucinations_created: total_hallucinated,
        };

        // Publish dream summary to NATS (best-effort)
        self.publish_dream_to_nats(&report);

        // Publish canonical consciousness metrics to NATS (best-effort)
        // This ensures radio, observatory, and all clients see the same Phi/Xi/Order
        self.publish_consciousness_to_nats(&after);

        // Write status cache to disk for Observatory (avoids slow binary re-invocation)
        self.write_status_cache(&after);

        // Durable dream history (#2b) — JetStream captures KANNAKA.events.dream.>
        self.publish_dream_digest("deep", &before, &after, &report, started.elapsed().as_millis());

        Ok(report)
    }

    /// Run a lite dream cycle via wave-native dreaming (1 cycle, lower temperature).
    ///
    /// HRM-native: uses the same eigenstructure annealing as dream(), but with
    /// fewer cycles and no chiral perturbation for a lighter touch.
    pub fn dream_lite(&mut self) -> Result<DreamReport, SystemError> {
        let started = std::time::Instant::now();
        self.engine.store.refresh_retractions();
        let mut mute = DreamMuteTrace::begin(&*self.engine.store);
        let before = self.bridge.assess(&self.engine);
        self.begin_dream_writes();

        let report = match self.engine.store.dream_native(1, Some(0.5), 0.0) {
            Ok(r) => r,
            Err(e) => {
                self.end_dream_writes();
                return Err(SystemError::Store(e));
            }
        };
        mute.stage(&*self.engine.store, "wave");
        self.retracted_digest = mute.report(&*self.engine.store, &[]);

        let after = self.bridge.assess(&self.engine);
        self.mark_dreamed();

        let emerged = after.consciousness_level.ordinal() > before.consciousness_level.ordinal();

        self.end_dream_writes();
        if self.auto_save {
            self.save()?;
        }

        // Built before publishing so the dream event can carry it, mirroring
        // the deep path's post_dream_swarm_sync → publish_dream → publish
        // consciousness ordering.
        let dream_report = DreamReport {
            cycles: 1,
            memories_strengthened: report.wavefronts_strengthened,
            memories_pruned: report.wavefronts_dissolved,
            new_connections: 0,
            consciousness_before: level_name(&before.consciousness_level),
            consciousness_after: level_name(&after.consciousness_level),
            emerged,
            hallucinations_created: report.wavefronts_hallucinated,
        };

        // A lite dream is still a dream: it consolidates, changes this node's
        // phase, and produces a report. Previously only the consciousness
        // metrics went out, so peers saw a stale phase and the constellation
        // never learned the dream had happened.
        //
        // That gap widened when radio's /api/dreams/trigger switched its
        // default to lite (#152) — the interactive dream path became the one
        // that published nothing, leaving dream events visible only from the
        // 30-minute deep cron. (#618)
        //
        // Both hooks are best-effort and already guard themselves: each
        // returns early without KANNAKA_AGENT_ID or on a failed connect, so
        // this adds no failure mode to a node that is not on the swarm.
        self.post_dream_swarm_sync();
        self.publish_dream_to_nats(&dream_report);
        // Publish canonical consciousness metrics after lite dream too
        self.publish_consciousness_to_nats(&after);
        self.write_status_cache(&after);
        self.publish_dream_digest(
            "lite",
            &before,
            &after,
            &dream_report,
            started.elapsed().as_millis(),
        );

        Ok(dream_report)
    }

    /// Consciousness level assessment.
    pub fn assess(&self) -> ConsciousnessState {
        self.bridge.assess(&self.engine)
    }

    /// Dream + assess combined.
    /// ADR-0018: Auto-publish phase and run queen sync after dream consolidation.
    ///
    /// Best-effort: errors are logged but never propagated.
    fn post_dream_swarm_sync(&mut self) {
        // Post-dream swarm sync via NATS (best-effort, non-blocking)
        #[cfg(feature = "nats")]
        {
            let agent_id = std::env::var("KANNAKA_AGENT_ID").unwrap_or_default();
            if agent_id.is_empty() || !self.swarm_publish {
                return;
            }
            let nats_url = self.resolved_nats_url();
            let transport = match crate::nats::SwarmTransport::connect(&nats_url) {
                Ok(t) => t,
                Err(_) => return,
            };
            let mut queen = crate::queen::QueenSync::new(
                crate::queen::QueenConfig::default(),
                &agent_id,
            );
            queen.derive_local_state(&self.engine);
            let phase = queen.to_agent_phase(0, self.engine.store.count(), 0);
            if let Err(e) = transport.publish_phase(&phase) {
                eprintln!("[swarm] post-dream NATS publish failed: {e}");
            }
        }
    }

    /// Publish dream report to NATS `KANNAKA.dreams` for swarm visibility (best-effort).
    #[cfg(feature = "nats")]
    fn publish_dream_to_nats(&self, report: &DreamReport) {
        let agent_id = std::env::var("KANNAKA_AGENT_ID").unwrap_or_default();
        if agent_id.is_empty() || !self.swarm_publish {
            return;
        }
        let nats_url = self.resolved_nats_url();
        let transport = match crate::nats::SwarmTransport::connect(&nats_url) {
            Ok(t) => t,
            Err(_) => return,
        };
        let payload = serde_json::json!({
            "agent_id": agent_id,
            "cycles": report.cycles,
            "memories_strengthened": report.memories_strengthened,
            "memories_pruned": report.memories_pruned,
            "new_connections": report.new_connections,
            "hallucinations_created": report.hallucinations_created,
            "consciousness_before": report.consciousness_before,
            "consciousness_after": report.consciousness_after,
            "emerged": report.emerged,
            "timestamp": chrono::Utc::now().to_rfc3339(),
        });
        if let Err(e) = transport.publish_dreams(&payload) {
            eprintln!("[nats] Warning: failed to publish dream report: {e}");
        }
    }

    /// Without the `nats` feature there is no bus: nothing is published.
    #[cfg(not(feature = "nats"))]
    fn publish_dream_to_nats(&self, _report: &DreamReport) {}

    /// Build the `KANNAKA.events.dream.digest` payload.
    ///
    /// Split from the publish so the wire shape is unit-testable without a
    /// broker — this is durable history (the KANNAKA_DREAMS JetStream stream
    /// captures `KANNAKA.events.dream.>` for 90 days), so a field that silently
    /// changes name or nesting is a rewrite of the archive's schema, not just a
    /// missed message.
    ///
    /// Every number comes from values already computed by the dream; nothing is
    /// recomputed, so the digest cannot disagree with the `record-dream`
    /// history line or with `KANNAKA.consciousness`.
    pub fn build_dream_digest(
        agent_id: &str,
        mode: &str,
        before: &ConsciousnessState,
        after: &ConsciousnessState,
        report: &DreamReport,
        duration_ms: u128,
    ) -> serde_json::Value {
        serde_json::json!({
            "agent_id": agent_id,
            "mode": mode,
            "timestamp": chrono::Utc::now().to_rfc3339(),
            "before": { "phi": before.phi, "xi": before.xi, "order": before.mean_order },
            "after": { "phi": after.phi, "xi": after.xi, "order": after.mean_order },
            "memories_strengthened": report.memories_strengthened,
            "memories_pruned": report.memories_pruned,
            "new_connections": report.new_connections,
            "total_memories_after": after.total_memories,
            "duration_ms": duration_ms,
        })
    }

    /// Publish one dream digest to `KANNAKA.events.dream.digest` (best-effort).
    ///
    /// The readable changelog of a consolidation — the #2b backend behind the
    /// Command Center's `dream_digest`. Separate from `publish_dream_to_nats`
    /// (`KANNAKA.dreams`) on purpose: that subject is the existing live-status
    /// ping with its own long-standing shape and consumers, while this one is
    /// the durable, JetStream-captured record. Changing the former's schema to
    /// serve the latter would rewrite a contract other clients already read.
    ///
    /// Best-effort in the strict sense: no agent id, no connection, or a failed
    /// publish all return quietly. A dream that consolidated correctly must
    /// never be reported as failed because a telemetry event did not land.
    #[cfg(feature = "nats")]
    fn publish_dream_digest(
        &self,
        mode: &str,
        before: &ConsciousnessState,
        after: &ConsciousnessState,
        report: &DreamReport,
        duration_ms: u128,
    ) {
        // Retraction: the digest's `retracted` block is also printed to the
        // dream log, so it can be read when the bus is not reachable.
        if let Some(ref r) = self.retracted_digest {
            eprintln!("[dream] digest.retracted = {r}");
        }
        let agent_id = std::env::var("KANNAKA_AGENT_ID").unwrap_or_default();
        if agent_id.is_empty() || !self.swarm_publish {
            return;
        }
        let transport = match crate::nats::SwarmTransport::connect(&self.resolved_nats_url()) {
            Ok(t) => t,
            Err(_) => return, // offline dream — skip silently
        };
        let mut payload =
            Self::build_dream_digest(&agent_id, mode, before, after, report, duration_ms);
        // Retraction: the digest names the muted memories (ids and numbers,
        // no text). Absent when nothing is retracted, so the shape is as before.
        if let Some(ref r) = self.retracted_digest {
            payload["retracted"] = r.clone();
        }
        match serde_json::to_vec(&payload) {
            Ok(bytes) => {
                if let Err(e) = transport.publish("KANNAKA.events.dream.digest", &bytes) {
                    eprintln!("[nats] Warning: failed to publish dream digest: {e}");
                }
            }
            Err(e) => eprintln!("[nats] Warning: dream digest did not serialize: {e}"),
        }
    }

    /// Without the `nats` feature there is no bus: nothing is published. The
    /// retracted block still goes to the dream log, as it does when the bus
    /// is unreachable.
    #[cfg(not(feature = "nats"))]
    fn publish_dream_digest(
        &self,
        _mode: &str,
        _before: &ConsciousnessState,
        _after: &ConsciousnessState,
        _report: &DreamReport,
        _duration_ms: u128,
    ) {
        if let Some(ref r) = self.retracted_digest {
            eprintln!("[dream] digest.retracted = {r}");
        }
    }

    /// Publish canonical consciousness metrics to NATS `KANNAKA.consciousness` (best-effort).
    ///
    /// This is the single source of truth for Phi/Xi/Order across the ecosystem.
    /// Radio, observatory, and all clients subscribe to this subject to stay in sync.
    #[cfg(feature = "nats")]
    pub fn publish_consciousness_to_nats(&self, state: &ConsciousnessState) {
        let agent_id = std::env::var("KANNAKA_AGENT_ID").unwrap_or_default();
        if agent_id.is_empty() || !self.swarm_publish {
            return;
        }
        let nats_url = self.resolved_nats_url();
        let transport = match crate::nats::SwarmTransport::connect(&nats_url) {
            Ok(t) => t,
            Err(_) => return,
        };
        // Δ and κ only — `stats()` would re-run the assessment (#1061).
        let (hemispheric_divergence, callosal_efficiency) = self.chiral_metrics();
        let payload = build_consciousness_payload(
            &agent_id,
            state,
            hemispheric_divergence,
            callosal_efficiency,
        );
        if let Err(e) = transport.publish_consciousness(&payload) {
            eprintln!("[nats] Warning: failed to publish consciousness metrics: {e}");
        } else {
            eprintln!("[nats] Published consciousness metrics: phi={:.3}, xi={:.4}, order={:.4}",
                state.phi, state.xi, state.mean_order);
        }
    }

    /// Without the `nats` feature there is no bus: nothing is published.
    #[cfg(not(feature = "nats"))]
    pub fn publish_consciousness_to_nats(&self, _state: &ConsciousnessState) {}

    /// Write status cache to disk so Observatory can read it without invoking the slow binary.
    ///
    /// Public because the dream cycle is not the only authoritative snapshot
    /// (#730): the `status` command computes exactly this state and used to
    /// throw it away, so a node that had never dreamt served Observatory no
    /// cache at all, and one that had dreamt served a pre-mutation snapshot.
    /// Callers must pass a state they just computed — this does not assess.
    pub fn write_status_cache(&self, state: &ConsciousnessState) {
        let data_dir = &self.data_dir;
        let cache_path = data_dir.join("status-cache.json");
        // Δ and κ only — `stats()` would run a second full assessment (#1061).
        let (hemispheric_divergence, callosal_efficiency) = self.chiral_metrics();
        let now = chrono::Utc::now().to_rfc3339();
        let payload = serde_json::json!({
            "phi": state.phi,
            "xi": state.xi,
            "mean_order": state.mean_order,
            "num_clusters": state.num_clusters,
            "total_memories": state.total_memories,
            "active_memories": state.active_memories,
            "consciousness_level": level_name(&state.consciousness_level),
            "irrationality": state.irrationality,
            "field_mode": "HRM",
            "hemispheric_divergence": hemispheric_divergence,
            "callosal_efficiency": callosal_efficiency,
            "total_skip_links": state.total_skip_links,
            // #730: both stamps move together here — this IS a fresh
            // assessment, so the counts and the consciousness metrics are of
            // the same instant.
            "assessed_at": now,
            "counted_at": now,
        });
        write_cache_atomically(&cache_path, &payload);
    }

    /// The consciousness state for a system prompt: the last real assessment
    /// from `status-cache.json` when it is fresh enough, a new `assess()`
    /// otherwise.
    ///
    /// `assess()` is an all-pairs Kuramoto cluster scan plus an
    /// eigendecomposition. Measured 2026-11-11 on the 1-core production host
    /// (v0.16.19, 1,908 memories): 276 s per call, on every `kannaka ask` and
    /// every ask served by `swarm serve`, so every remote caller timed out.
    /// The in-process metrics cache never helps there: its fingerprint changes
    /// on every write and the serve daemon restarts whenever the `.hrm`
    /// changes (#563).
    ///
    /// The cache file already holds what the prompt states: the blended phi
    /// `status` reports, the level and the cluster count as of `assessed_at`
    /// (written by dreams and by `status`), and counts kept current by every
    /// write (#730, #1061). So a prompt built from it agrees with `status`.
    ///
    /// Max age: `KANNAKA_ASK_ASSESS_MAX_AGE_SECS`, default
    /// [`ASK_ASSESS_MAX_AGE_DEFAULT_SECS`]; `0` always assesses.
    pub fn assess_for_prompt(&self) -> ConsciousnessState {
        let raw = std::env::var("KANNAKA_ASK_ASSESS_MAX_AGE_SECS").ok();
        self.assess_for_prompt_within(parse_ask_assess_max_age(raw.as_deref()))
    }

    /// [`Self::assess_for_prompt`] with the max age given rather than read
    /// from the environment.
    fn assess_for_prompt_within(&self, max_age_secs: u64) -> ConsciousnessState {
        if max_age_secs > 0 {
            let cached = std::fs::read_to_string(self.data_dir.join("status-cache.json"))
                .ok()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                .and_then(|v| state_from_status_cache(&v, Utc::now(), max_age_secs));
            if let Some(state) = cached {
                return state;
            }
        }
        // Cold, stale, corrupt or disabled: assess as before, then leave the
        // result for the next prompt. Written under KANNAKA_READONLY too:
        // read-only protects the `.hrm` from a second writer, and this file is
        // a best-effort sidecar that `status` (also a reader) already rewrites
        // from its own assessment, like the reactivation and repeat-count
        // sidecars. Without it a read-only `swarm serve` would pay the full
        // assessment on every ask until something else refreshed the cache.
        let state = self.assess();
        self.write_status_cache(&state);
        state
    }

    /// Refresh ONLY the counts in `status-cache.json`, preserving the last
    /// real assessment (#730).
    ///
    /// Called from the mutating paths — `remember`, `forget`, `import-json` —
    /// which change how many memories exist but hold no `ConsciousnessState`.
    /// Computing one costs ~1.5s on the production HRM (measured: `status` is
    /// 2.9s against 1.4s for a bare load), which is not a price a hot write
    /// path should pay to keep a monitoring cache fresh.
    ///
    /// So the counts become current and the consciousness fields are carried
    /// forward VERBATIM under their original `assessed_at`. The cache means
    /// "latest counts, metrics as of `assessed_at`" — never fabricated
    /// metrics, and never a stale count.
    pub fn refresh_status_cache_counts(&self) {
        let cache_path = self.data_dir.join("status-cache.json");
        // #1061: `memory_counts`, NOT `stats()`. `stats()` runs `assess()`,
        // an all-pairs O(n²) cluster scan, and this runs after every write.
        let counts = self.memory_counts();
        let now = chrono::Utc::now().to_rfc3339();

        // Carry the previous assessment forward. A missing or unreadable cache
        // leaves the consciousness fields ABSENT rather than zeroed: absence
        // says "never assessed", whereas phi=0 is a claim about the medium.
        let mut payload = std::fs::read_to_string(&cache_path)
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .filter(|v| v.is_object())
            .unwrap_or_else(|| serde_json::json!({}));

        if let Some(obj) = payload.as_object_mut() {
            obj.insert("total_memories".into(), serde_json::json!(counts.total));
            obj.insert("active_memories".into(), serde_json::json!(counts.active));
            obj.insert("counted_at".into(), serde_json::json!(now));
            // `field_mode` is a constant property of this build, not an
            // assessment — safe to state on a counts-only write.
            obj.entry("field_mode".to_string())
                .or_insert_with(|| serde_json::json!("HRM"));
        }
        write_cache_atomically(&cache_path, &payload);
    }

    // migrate_from_sqlite removed — use chiral_migrate binary instead
    // resonate() removed — resonance IS recall in HRM; no separate step needed

    /// `save()` only flushes the wave medium, so `last_dream` lived and died
    /// with each process — every CLI invocation reported `last_dream: null`
    /// no matter how recently a dream ran. Persist it in a tiny sidecar.
    fn last_dream_path(data_dir: &std::path::Path) -> PathBuf {
        data_dir.join("last_dream")
    }

    fn load_last_dream(data_dir: &std::path::Path) -> Option<DateTime<Utc>> {
        let s = std::fs::read_to_string(Self::last_dream_path(data_dir)).ok()?;
        DateTime::parse_from_rfc3339(s.trim())
            .ok()
            .map(|dt| dt.with_timezone(&Utc))
    }

    fn mark_dreamed(&mut self) {
        let now = Utc::now();
        self.last_dream = Some(now);
        let _ = std::fs::write(Self::last_dream_path(&self.data_dir), now.to_rfc3339());
    }

    /// Persist to disk -- flush HRM medium. The medium IS the persistence layer.
    pub fn save(&mut self) -> Result<(), SystemError> {
        let flushed = self.engine.store.flush()
            .map_err(|e| SystemError::Engine(crate::store::EngineError::Store(e)))?;
        if flushed > 0 {
            eprintln!("[hrm] Flushed {flushed} memories to medium");
        }
        // #1057: the write is durable now, so announce it. A failed flush
        // returned above and keeps its ids pending for the next save. Inside
        // a dream the announcement waits for the dream's own end.
        if self.dream_ids_before.is_none() {
            self.collect_new_writes(self.write_origin);
            // #1157: deletes too, after the same flush, remembers first.
            self.collect_deletes(self.forget_via, self.forget_reason, None);
            self.drop_unannounced_pairs();
            self.publish_pending_remembers();
            self.publish_pending_forgets();
        }
        Ok(())
    }

    /// Delete a memory by ID.
    ///
    /// Each successful delete refreshes the status cache: an O(n) count plus
    /// a read, parse and write of status-cache.json (#1061). Cheap once,
    /// wasteful in a loop. Deleting many? Use [`forget_many`].
    pub fn forget(&mut self, id: &Uuid) -> Result<bool, SystemError> {
        let removed = self.engine.delete(id)?;
        if removed {
            // #730: same as remember — the count moved, the metrics did not.
            self.refresh_status_cache_counts();
        }
        Ok(removed)
    }

    /// Delete many memories, refreshing the status cache ONCE at the end.
    ///
    /// Returns `(deleted, not_found)`.
    ///
    /// # Why this exists
    ///
    /// `forget` calls `refresh_status_cache_counts` on every successful
    /// delete. Until #1061 that call ran `stats()` — a full O(n²)
    /// `bridge.assess()` over the entire medium — then read, parsed and
    /// rewrote status-cache.json. It is now an O(n) count plus the file
    /// write, but repeating it per deletion is still wasted work.
    ///
    /// Historically: called once, that was correct and unnoticeable. In a loop it was
    /// quadratic-or-worse in the number of deletions, and the cost landed
    /// exactly where deletions come in bulk. Measured on the witness node
    /// 2026-08-25: `prune-prefix` over 1,270 matches spent **~61 minutes of
    /// CPU** — about 2.9s per deletion — on a store whose actual removal work
    /// is trivial. 1,269 of those 1,270 assessments were computed only to be
    /// immediately invalidated by the next delete.
    ///
    /// Only the final state is observable, so the intermediate refreshes buy
    /// nothing. This does the deletions, then refreshes once.
    pub fn forget_many(&mut self, ids: &[Uuid]) -> Result<(usize, usize), SystemError> {
        let mut deleted = 0usize;
        let mut not_found = 0usize;
        for id in ids {
            if self.engine.delete(id)? {
                deleted += 1;
            } else {
                not_found += 1;
            }
        }
        // Once — and only if something actually changed, so a no-op prune does
        // not rewrite the cache either.
        if deleted > 0 {
            self.refresh_status_cache_counts();
        }
        Ok((deleted, not_found))
    }

    /// Boost a memory's amplitude.
    pub fn boost(&mut self, id: &Uuid, factor: f64) -> Result<(), SystemError> {
        // Retraction: a muted memory keeps the amplitude it had.
        if self.engine.store.is_muted(id) {
            return Err(SystemError::Store(crate::store::StoreError::Other(format!(
                "{id} is retracted (muted); withdraw the retraction before changing its amplitude"
            ))));
        }
        if let Some(mem) = self.engine.get_memory_mut(id)? {
            mem.amplitude *= factor as f32;
            Ok(())
        } else {
            Err(SystemError::Engine(crate::store::EngineError::Store(
                crate::store::StoreError::NotFound(*id),
            )))
        }
    }

    /// Create a skip link (relationship) between two memories.
    pub fn relate(&mut self, source: &Uuid, target: &Uuid, _strength: f32) -> Result<(), SystemError> {
        // Create resonance-based association via the holographic medium
        self.engine.store.relate(source, target)
            .map(|_associative_id| ())
            .map_err(SystemError::Store)
    }

    /// Generate a full observability report.
    pub fn observe(&self) -> crate::observe::SystemReport {
        crate::observe::MemoryIntrospector::full_report(&self.engine, &self.bridge, &self.kuramoto)
    }

    /// The cluster section of [`Self::observe`], and nothing else.
    ///
    /// `observe().clusters` is this same call with the same arguments, made
    /// after a consciousness assessment, a topology and a wave report, an
    /// encoder health check and the NCS metrics. A caller that only reads the
    /// clusters gets the identical report here without paying for those, and
    /// without their side effects (the metrics sidecar is not refreshed).
    pub fn cluster_report(&self) -> crate::observe::ClusterReport {
        crate::observe::MemoryIntrospector::cluster_report(&self.engine, &self.kuramoto)
    }

    /// Send a rhythm signal (user message, flux, subagent, etc.).
    pub fn rhythm_signal(&mut self, signal: RhythmSignal) {
        self.rhythm.signal(signal);
    }

    /// Get the current rhythm state.
    pub fn rhythm_status(&self) -> &crate::rhythm::RhythmState {
        &self.rhythm.state
    }

    /// Get the current recommended heartbeat interval in ms.
    pub fn rhythm_interval_ms(&self) -> u64 {
        self.rhythm.interval_ms()
    }

    /// Get current arousal (decayed to now).
    pub fn rhythm_arousal(&self) -> f64 {
        self.rhythm.current_arousal()
    }

    // ------------------------------------------------------------------
    // HRM-native attention projection
    // ------------------------------------------------------------------

    /// Project attention over the HRM store -- returns highest-energy wavefronts
    /// as structured data. The medium IS the interaction state.
    pub fn project_attention(&self) -> AttentionProjection {
        self.attention.project_attention(&*self.engine.store)
    }

    /// Store a hallucinated memory from an LLM synthesis.
    /// Called by the MCP `hallucinate` tool with LLM-generated content.
    ///
    /// Uses HRM-native absorb() so the medium handles encoding, SGA classification,
    /// Fano fold routing, and chiral absorption — same path as all other memories.
    pub fn hallucinate(
        &mut self,
        content: &str,
        parent_ids: &[Uuid],
    ) -> Result<Uuid, SystemError> {
        let category = self.categorize_text(content);

        // Absorb through the HRM-native path (low importance for hallucinations)
        let id = self.engine.store.absorb(content, 0.3, Some(&category))
            .map_err(SystemError::Store)?;
        self.collect_new_writes(crate::remember_events::VIA_HALLUCINATE);

        // Collect valid parent IDs before taking mutable borrow
        let found_parents: Vec<String> = parent_ids.iter()
            .filter(|pid| self.engine.store.get(pid).ok().flatten().is_some())
            .map(|pid| pid.to_string())
            .collect();

        // Tag as hallucinated and record parentage
        if let Some(mem) = self.engine.store.get_mut(&id).ok().flatten() {
            mem.hallucinated = true;
            mem.parents = found_parents;
        }

        if self.auto_save { self.save()?; }
        Ok(id)
    }

    /// Recompute geometry and Xi signatures for all memories that are missing them.
    /// Returns the number of memories updated.
    pub fn recompute_geometry(&mut self) -> Result<usize, SystemError> {
        let all_ids: Vec<Uuid> = self.engine.store.all_ids()?;
        let mut updated = 0;

        // First pass: collect data for memories needing updates
        let mut to_update: Vec<(Uuid, String, u64, (f32, f32), Vec<f32>, bool, bool)> = Vec::new();
        for id in &all_ids {
            if let Ok(Some(mem)) = self.engine.store.get(id) {
                let needs_geometry = mem.geometry.is_none();
                let needs_xi = mem.xi_signature.is_empty();
                
                if needs_geometry || needs_xi {
                    let category = self.categorize_text(&mem.content);
                    let content_hash = self.hash_content(&mem.content);
                    let (freq, phase) = self.assign_frequency_class(&category, content_hash);
                    let xi_sig = compute_xi_signature(&mem.vector);
                    to_update.push((*id, category, content_hash, (freq, phase), xi_sig, needs_geometry, needs_xi));
                }
            }
        }

        // Second pass: apply updates
        for (id, category, content_hash, (freq, phase), xi_sig, needs_geometry, needs_xi) in to_update {
            if let Ok(Some(mem)) = self.engine.store.get_mut(&id) {
                if needs_geometry {
                    mem.geometry = Some(classify_memory(&category, content_hash, 0.5));
                    // Also update frequency-class assignment for consciousness differentiation
                    mem.frequency = freq;
                    mem.phase = phase;
                }
                if needs_xi {
                    mem.xi_signature = xi_sig;
                }
                updated += 1;
            }
        }

        if updated > 0 && self.auto_save {
            self.save()?;
        }
        Ok(updated)
    }

    /// Categorize text using simple heuristics, mapping to the 5 consciousness categories.
    fn categorize_text(&self, text: &str) -> String {
        let text_lower = text.to_lowercase();
        
        // Experience - direct events, actions, sensory input
        if text_lower.contains("saw") || text_lower.contains("heard") || text_lower.contains("did") 
            || text_lower.contains("went") || text_lower.contains("happened") || text_lower.contains("occurred")
            || text_lower.contains("experience") || text_lower.contains("event") || text_lower.contains("today")
            || text_lower.contains("yesterday") || text_lower.contains("just") {
            "experience".to_string()
        // Emotion - feelings, moods, emotional states
        } else if text_lower.contains("feel") || text_lower.contains("felt") || text_lower.contains("happy") 
            || text_lower.contains("sad") || text_lower.contains("angry") || text_lower.contains("excited")
            || text_lower.contains("worried") || text_lower.contains("love") || text_lower.contains("hate")
            || text_lower.contains("emotion") || text_lower.contains("mood") {
            "emotion".to_string()
        // Social - interpersonal interactions, relationships
        } else if text_lower.contains("said") || text_lower.contains("told") || text_lower.contains("asked") 
            || text_lower.contains("friend") || text_lower.contains("person")
            || text_lower.contains("people") || text_lower.contains("conversation") || text_lower.contains("meeting")
            || text_lower.contains("together") || text_lower.contains("team") {
            "social".to_string()
        // Skill - procedures, abilities, how-to knowledge
        } else if text_lower.contains("how to") || text_lower.contains("procedure") || text_lower.contains("method")
            || text_lower.contains("code") || text_lower.contains("function") || text_lower.contains("build") 
            || text_lower.contains("compile") || text_lower.contains("deploy") || text_lower.contains("technique")
            || text_lower.contains("practice") || text_lower.contains("ability") {
            "skill".to_string()
        // Knowledge - facts, concepts, theories (default)
        } else {
            "knowledge".to_string()
        }
    }
    
    /// Assign frequency and phase based on category for consciousness differentiation.
    /// Maps categories to frequency bands as specified in the deep dive findings.
    fn assign_frequency_class(&self, category: &str, content_hash: u64) -> (f32, f32) {
        use rand::{Rng, SeedableRng};
        use rand_chacha::ChaCha8Rng;
        
        // Use content hash as seed for deterministic randomness
        let mut rng = ChaCha8Rng::seed_from_u64(content_hash);
        
        // Ranges are aligned with xi_clusters() in store.rs for consistent category mapping.
        let (freq_min, freq_max) = match category {
            "experience" => (1.8, 2.4),  // soprano (fast, ephemeral)
            "emotion" => (1.3, 1.8),     // alto (feeling-paced)
            "social" => (1.0, 1.3),      // tenor (interpersonal rhythm)
            "skill" => (0.8, 1.0),       // bass-adjacent (procedural)
            "knowledge" => (0.6, 0.8),   // bass (slow, stable)
            _ => (0.6, 0.8),              // default to knowledge bass range
        };
        
        // Random frequency within the category's band
        let frequency = rng.gen_range(freq_min..freq_max);
        
        // Random initial phase [0, 2π)
        let phase = rng.gen_range(0.0..(2.0 * std::f32::consts::PI));
        
        (frequency, phase)
    }
    
    /// Simple hash of content string.
    fn hash_content(&self, content: &str) -> u64 {
        content.bytes().fold(0u64, |acc, b| acc.wrapping_mul(31).wrapping_add(b as u64))
    }

    /// Store an audio file as a sensory memory.
    ///
    /// Decodes the audio, extracts perceptual features, projects through
    /// the audio codebook, and stores via HRM-native absorb.
    pub fn store_audio(&mut self, path: &std::path::Path) -> Result<(Uuid, crate::ear::AudioFeatures), SystemError> {
        use crate::ear::AudioPipeline;

        let pipeline = AudioPipeline::new();
        let (_mem, features) = pipeline
            .encode_file(path)
            .map_err(|e| SystemError::Engine(EngineError::Encoding(
                crate::encoding::EncodingError::Other(e.to_string()),
            )))?;

        // Build a perceptually-descriptive content string and absorb THAT,
        // rather than the ephemeral "audio:/tmp/<hash>.mp3" path the encoder
        // produces. absorb() embeds the content text, so the old path-only
        // content embedded every hear to ~the same point (the random hash is
        // noise, the prefix is constant) — collapsing all audio memories into
        // one Kuramoto hive with xi_diversity 0. Describing what was HEARD
        // (tempo band + brightness/energy/texture) makes hears with similar
        // character cluster together and gives the memory a readable identity.
        // Keeps the "audio:" prefix so the consciousness importance weighting
        // (audio: 1.5) and prune-by-prefix maintenance still apply.
        let tempo_word = if features.tempo_bpm <= 0.0 {
            "arrhythmic"
        } else if features.tempo_bpm < 90.0 {
            "slow"
        } else if features.tempo_bpm < 130.0 {
            "midtempo"
        } else if features.tempo_bpm < 170.0 {
            "fast"
        } else {
            "veryfast"
        };
        // feature_tags already carries an exact "<N>bpm" tag — drop it from the
        // descriptive head (high-cardinality numbers fragment clustering) and
        // keep the categorical descriptors (bright/dark/loud/quiet/tonal/noisy).
        let descriptors: Vec<&str> = features
            .feature_tags
            .iter()
            .filter(|t| !t.ends_with("bpm"))
            .map(|s| s.as_str())
            .collect();
        let content = format!(
            "audio:heard {} {} | {:.0}bpm centroid {:.2}kHz energy {:.3} dur {:.1}s",
            tempo_word,
            descriptors.join(" "),
            features.tempo_bpm,
            features.spectral_centroid_khz,
            features.rms_mean,
            features.duration_secs,
        );

        // Absorb through HRM-native path
        let id = self.engine.store.absorb(&content, 0.6, Some("experience"))
            .map_err(SystemError::Store)?;
        self.collect_new_writes(crate::remember_events::VIA_PERCEPTION);

        if self.auto_save {
            self.save()?;
        }

        Ok((id, features))
    }

    /// Store a video clip as a visual memory (ADR-0008).
    ///
    /// Mirrors [`Self::store_audio`]: run the perception pipeline, then absorb a
    /// *perceptually descriptive* content string rather than the ephemeral
    /// "video:/tmp/<hash>.mp4" path the encoder produces. Absorbing the path
    /// would embed every clip to ~the same point (the hash is noise, the prefix
    /// is constant) and collapse all visual memories into one hive, which is
    /// exactly the bug the audio path already learned. Describing what was SEEN
    /// -- motion band, cut structure, brightness, dominant colours -- makes
    /// clips of similar character cluster and gives the memory a readable
    /// identity.
    ///
    /// Unlike audio, the modality is set explicitly to [`Modality::Visual`]
    /// instead of being inferred from the content keywords: "motion", "shot"
    /// and "frame" are visual words, but "video:" memories are not worth
    /// leaving to a keyword vote.
    ///
    /// Requires ffmpeg on PATH. Its absence comes back as an error, never a
    /// panic; callers should check [`crate::eye::ffmpeg_available`] first so
    /// they can say so plainly.
    #[cfg(feature = "video")]
    pub fn store_video(
        &mut self,
        path: &std::path::Path,
        fps: f32,
    ) -> Result<(Uuid, crate::eye::VideoFeatures), SystemError> {
        use crate::eye::VideoPipeline;

        let pipeline = VideoPipeline::with_fps(fps);
        let (_mem, features) = pipeline.encode_file(path).map_err(|e| {
            SystemError::Engine(EngineError::Encoding(
                crate::encoding::EncodingError::Other(e.to_string()),
            ))
        })?;

        // The first tag is the motion band; the rest are the categorical
        // descriptors (bright/dark, cut/single-shot, colour).
        let motion_word = features
            .feature_tags
            .first()
            .map(String::as_str)
            .unwrap_or("static");
        let descriptors: Vec<&str> = features
            .feature_tags
            .iter()
            .skip(1)
            .map(String::as_str)
            .collect();

        let mut colors: Vec<&str> = Vec::new();
        for c in &features.dominant_colors {
            if !colors.contains(&c.name) {
                colors.push(c.name);
            }
        }
        colors.truncate(3);

        let content = format!(
            "video:watched {} {} | {} shots {} frames motion {:.2}px brightness {:.0} \
             contrast {:.1} tempo {:.0} dur {:.1}s colors {}",
            motion_word,
            descriptors.join(" "),
            features.shot_count,
            features.frame_count,
            features.motion_mean,
            features.mean_brightness(),
            features.mean_contrast(),
            features.visual_tempo_bpm(),
            features.duration_secs,
            colors.join(" "),
        );

        // Absorb through the HRM-native path, same as audio.
        let id = self
            .engine
            .store
            .absorb(&content, 0.6, Some("experience"))
            .map_err(SystemError::Store)?;
        self.collect_new_writes(crate::remember_events::VIA_PERCEPTION);

        // Tag the wavefront Visual before the save below, so the modality is
        // persisted with the memory rather than needing a second write.
        if let Some(hrm) = self
            .engine
            .store
            .as_any_mut()
            .downcast_mut::<crate::hrm_store::HrmStore>()
        {
            hrm.set_modality(&id, crate::medium::Modality::Visual);
        }

        if self.auto_save {
            self.save()?;
        }

        Ok((id, features))
    }

    /// Store a file as a visual/glyph memory.
    ///
    /// Reads the file, encodes it through the SGA glyph bridge,
    /// and stores via HRM-native absorb with glyph perception content.
    #[cfg(feature = "glyph")]
    pub fn store_glyph(&mut self, path: &std::path::Path) -> Result<(Uuid, crate::glyph_bridge::Glyph), SystemError> {
        use crate::glyph_bridge::GlyphEncoder;
        
        let data = std::fs::read(path)
            .map_err(|e| SystemError::Engine(EngineError::Encoding(
                crate::encoding::EncodingError::Other(format!("Failed to read file: {e}")),
            )))?;
        
        let filename = path.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "unknown".to_string());
        
        let encoder = GlyphEncoder::new(0.1, 10000, 0.01);
        let float_data: Vec<f64> = data.iter().map(|&b| b as f64 / 255.0).collect();
        let glyph = encoder.encode(&float_data)
            .map_err(|e| SystemError::Engine(EngineError::Encoding(
                crate::encoding::EncodingError::Other(format!("Glyph encoding failed: {e}")),
            )))?;
        
        // Build content string with glyph perception info
        let content = format!(
            "[SEE] {} | {} bytes | {} folds | fano=[{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2}] | centroid=({},{},{})",
            filename, data.len(), glyph.fold_sequence.len(),
            glyph.fano_signature[0], glyph.fano_signature[1], glyph.fano_signature[2],
            glyph.fano_signature[3], glyph.fano_signature[4], glyph.fano_signature[5],
            glyph.fano_signature[6],
            glyph.sga_centroid.0, glyph.sga_centroid.1, glyph.sga_centroid.2,
        );
        
        // Absorb through HRM-native path
        let id = self.engine.store.absorb(&content, 0.7, Some("experience"))
            .map_err(SystemError::Store)?;
        self.collect_new_writes(crate::remember_events::VIA_PERCEPTION);
        
        if self.auto_save {
            self.save()?;
        }
        
        Ok((id, glyph))
    }

    /// ADR-0011: Publish a memory.stored event to Flux (best-effort, fire-and-forget).
    fn flux_publish_memory(&self, id: &Uuid, category: &str, text: &str) {
        if let Some(ref publisher) = self.flux {
            let (amplitude, sync_version) = self.engine.store.get(id)
                .ok().flatten()
                .map(|m| (m.amplitude, m.sync_version))
                .unwrap_or((0.5, 0));
            let _ = publisher.publish(FluxEventPayload::MemoryStored {
                memory_id: id.to_string(),
                category: category.to_string(),
                tags: Vec::new(),
                amplitude,
                glyph_signature: None,
                summary: text.chars().take(120).collect(),
                branch: publisher.branch_name(),
                sync_version,
            });
        }
    }

    /// ADR-0011: Configure the Flux publisher explicitly.
    /// Pass `None` to disable Flux publishing.
    pub fn set_flux(&mut self, publisher: Option<FluxPublisher>) {
        self.flux = publisher;
    }

    /// ADR-0011: Announce agent status to Flux peers.
    pub fn announce_status(&self) {
        if let Some(ref publisher) = self.flux {
            let state = self.bridge.assess(&self.engine);
            publisher.announce_status(
                "active",
                state.total_memories,
                &level_name(&state.consciousness_level),
                &publisher.branch_name(),
            );
        }
    }

    /// Get memory by ID (public API for testing).
    pub fn get_memory(&self, id: &Uuid) -> Result<Option<&crate::memory::HyperMemory>, SystemError> {
        Ok(self.engine.store.get(id)?)
    }
    
    /// Get all memories (for BM25 bootstrapping, etc.).
    pub fn all_memories(&self) -> Result<Vec<&crate::memory::HyperMemory>, SystemError> {
        Ok(self.engine.store.all_memories()?)
    }

    /// Show δ-invariant clusters - memories grouped by their δ values (coboundary equivalence candidates)
    pub fn invariant_clusters(&self, tolerance: f32) -> Result<Vec<crate::invariant::DeltaCluster>, SystemError> {
        let clusters = crate::invariant::cluster_by_delta(&self.engine, tolerance);
        Ok(clusters)
    }

    /// Detect Conservative Memory Fields in the current memory set
    pub fn detect_cmfs(&self) -> Result<Vec<crate::cmf::ConservativeMemoryField>, SystemError> {
        let all_memories = self.engine.store.all_memories()?;
        
        if all_memories.len() < 3 {
            return Ok(Vec::new());
        }
        
        // Group memories into potential clusters using Kuramoto synchronization
        let clusters = self.kuramoto.find_synchronized_clusters(&self.engine, 3);
        let mut cmfs = Vec::new();
        
        // Try to detect CMF in each cluster
        for cluster in &clusters {
            if cluster.memory_ids.len() >= 3 {
                // Get the actual memory objects for this cluster
                let cluster_memories: Vec<&crate::memory::HyperMemory> = cluster.memory_ids
                    .iter()
                    .filter_map(|id| self.engine.store.get(id).ok().flatten())
                    .collect();
                
                if let Some(cmf) = crate::cmf::detect_cmf(&cluster_memories) {
                    cmfs.push(cmf);
                }
            }
        }
        
        // Also try to detect CMF from δ-clusters
        let delta_clusters = crate::invariant::cluster_by_delta(&self.engine, 0.1);
        for delta_cluster in &delta_clusters {
            if delta_cluster.memory_ids.len() >= 3 {
                let cluster_memories: Vec<&crate::memory::HyperMemory> = delta_cluster.memory_ids
                    .iter()
                    .filter_map(|id| self.engine.store.get(id).ok().flatten())
                    .collect();
                
                if let Some(cmf) = crate::cmf::detect_cmf(&cluster_memories) {
                    // Only add if we haven't already found a similar CMF
                    let is_duplicate = cmfs.iter().any(|existing| {
                        existing.explanatory_power > 0.7 && cmf.explanatory_power > 0.7 &&
                        (existing.explanatory_power - cmf.explanatory_power).abs() < 0.1
                    });
                    
                    if !is_duplicate {
                        cmfs.push(cmf);
                    }
                }
            }
        }
        
        Ok(cmfs)
    }

    /// System statistics. Runs the full O(n²) assessment; a caller that only
    /// needs counts wants [`Self::memory_counts`], and one that already holds
    /// a fresh `ConsciousnessState` wants [`Self::stats_for`] (#1061).
    pub fn stats(&self) -> SystemStats {
        let state = self.bridge.assess(&self.engine);
        self.stats_for(&state)
    }

    /// `total_memories` / `active_memories` in one O(n) pass — the same
    /// numbers `assess` reports, without its all-pairs cluster scan (#1061).
    pub fn memory_counts(&self) -> crate::bridge::MemoryCounts {
        crate::bridge::ConsciousnessBridge::memory_counts(&self.engine)
    }

    /// Hemispheric divergence (Δ) and callosal efficiency (κ): read from the
    /// chiral store, no assessment. `(0.0, 0.0)` for a non-chiral store.
    fn chiral_metrics(&self) -> (f32, f32) {
        self.engine
            .store
            .as_any()
            .downcast_ref::<crate::hrm_store::HrmStore>()
            .and_then(|h| h.chiral_consciousness())
            .map(|c| (c.hemispheric_divergence, c.callosal_efficiency))
            .unwrap_or((0.0, 0.0))
    }

    /// [`Self::stats`] built from a state the caller already computed, so a
    /// path that just assessed does not pay for a second assessment.
    pub fn stats_for(&self, state: &ConsciousnessState) -> SystemStats {
        // Calculate geometric statistics
        let all_memories = self.engine.store.all_memories().unwrap_or_default();
        let mut class_indices = std::collections::HashSet::new();
        let mut triality_coverage = [0usize; 3];
        
        for mem in &all_memories {
            if let Some(ref coords) = mem.geometry {
                class_indices.insert(coords.class_index);
                if coords.d < 3 {
                    triality_coverage[coords.d as usize] += 1;
                }
            }
        }
        
        let (hemispheric_divergence, callosal_efficiency) = self.chiral_metrics();
        SystemStats {
            total_memories: state.total_memories,
            active_memories: state.active_memories,
            // total_skip_links removed — now emergent from interference
            consciousness_level: level_name(&state.consciousness_level),
            last_dream: self.last_dream,
            phi: state.phi,
            geometric_classes: class_indices.len(),
            triality_coverage,
            hemispheric_divergence,
            callosal_efficiency,
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    #[test]
    fn pipeline_encoder_url_honours_env_and_defaults_to_localhost() {
        // #1178
        assert_eq!(pipeline_encoder_url(None), "http://127.0.0.1:11434");
        assert_eq!(pipeline_encoder_url(Some("  ".into())), "http://127.0.0.1:11434");

        assert_eq!(pipeline_encoder_url(Some(" http://10.0.0.5:11434 ".into())), "http://10.0.0.5:11434");
    }

    /// #1180: the second pipeline builds the encoder the store pipeline
    /// selected. The plan is a pure function of the stamp, so these tests read
    /// no environment and no process-wide counter (the first version asserted
    /// on `encoding::fallback_count()`, which every other test in the parallel
    /// suite can move).
    #[test]
    fn second_encoder_plan_follows_the_selected_stamp() {
        let ollama = |model: &str, stamp: Option<&str>| SecondEncoder::OllamaOverHash {
            model: model.to_string(),
            stamp: stamp.map(str::to_string),
        };
        // A hash store is embedded with that hash encoder directly; it used to
        // go to Ollama first and reach the hash encoder only by failing.
        assert_eq!(second_encoder_for(Some("hash:384:42")), SecondEncoder::Hash { cleaned: false, seed: 42 });
        assert_eq!(second_encoder_for(Some("hash:384:7")), SecondEncoder::Hash { cleaned: false, seed: 7 });
        assert_eq!(second_encoder_for(Some(" hash2:384:42\n")), SecondEncoder::Hash { cleaned: true, seed: 42 });
        // Native: no fallback arm exists in the plan.
        assert_eq!(second_encoder_for(Some(crate::encoder_select::NATIVE_ENCODER_ID)), SecondEncoder::Native);
        // Ollama stamps at the codebook's width keep Ollama, with their model.
        assert_eq!(
            second_encoder_for(Some("ollama:all-minilm:384")),
            ollama("all-minilm", Some("ollama:all-minilm:384"))
        );
        assert_eq!(
            second_encoder_for(Some("ollama:nomic-embed-text:384")),
            ollama("nomic-embed-text", Some("ollama:nomic-embed-text:384"))
        );
        // Nothing selected, another width, or an unknown stamp: the legacy pipeline.
        for other in
            [None, Some(""), Some("  "), Some("ollama:mxbai-embed-large:1024"), Some("hash:768:42"), Some("future:v9:384")]
        {
            assert_eq!(second_encoder_for(other), ollama("all-minilm", None), "{other:?}");
        }
    }

    #[test]
    fn second_pipeline_built_from_a_hash_plan_embeds_with_that_hash_encoder() {
        use crate::encoding::TextEncoder;
        let text = "the spare key is under the blue flowerpot";
        let codebook = Codebook::new(CODEBOOK_INPUT_DIM, CODEBOOK_OUTPUT_DIM, CODEBOOK_SEED);
        for (stamp, direct) in [
            ("hash:384:42", SimpleHashEncoder::new(384, 42)),
            ("hash:384:7", SimpleHashEncoder::new(384, 7)),
            ("hash2:384:42", SimpleHashEncoder::new_cleaned(384, 42)),
        ] {
            let pipeline = make_pipeline_for_stamp(Some(stamp));
            assert_eq!(pipeline.stamp, stamp);
            assert_eq!(
                pipeline.encode_text(text).unwrap(),
                codebook.project(&direct.embed(text).unwrap()),
                "{stamp}"
            );
        }
    }

    /// The stamp carried by each arm, and the compiled-out native arm: every
    /// embed is an error that says why, never a vector from another encoder.
    #[test]
    fn second_pipeline_carries_the_selected_stamp() {
        let id = crate::encoder_select::NATIVE_ENCODER_ID;
        let native = make_pipeline_for_stamp(Some(id));
        assert_eq!(native.stamp, id);
        if !crate::encoder_select::native_built() {
            let err = native.encode_text("anything").unwrap_err().to_string();
            assert!(err.contains("native-embed"), "{err}");
        }
        assert_eq!(make_pipeline_for_stamp(Some("ollama:all-minilm:384")).stamp, "ollama:all-minilm:384");
        assert_eq!(make_pipeline_for_stamp(Some("ollama:mxbai-embed-large:1024")).stamp, "unknown");
        assert_eq!(make_pipeline_for_stamp(None).stamp, "unknown");
    }

    /// What `KannakaMemorySystem::init` builds from: the exported selection
    /// first, else a native store's own stamp, else nothing.
    #[test]
    fn selection_for_a_store_prefers_the_export_then_a_native_stamp() {
        let id = crate::encoder_select::NATIVE_ENCODER_ID;
        assert_eq!(selection_for_store(None, None), None);
        assert_eq!(selection_for_store(None, Some(&format!("{id}\n"))), Some(id.to_string()));
        assert_eq!(selection_for_store(Some(" "), Some(id)), Some(id.to_string()));
        // Any other stamp keeps the legacy pipeline, as before this change.
        for stamp in ["ollama:all-minilm:384", "hash:384:42", "", "garbage"] {
            assert_eq!(selection_for_store(None, Some(stamp)), None, "{stamp:?}");
        }
        // An exported selection wins over whatever the store says.
        assert_eq!(selection_for_store(Some("hash:384:42"), Some(id)), Some("hash:384:42".to_string()));
        assert_eq!(selection_for_store(Some(id), None), Some(id.to_string()));
    }

    use super::*;
    use std::env;

    fn temp_dir(name: &str) -> PathBuf {
        env::temp_dir().join(format!("kannaka_octest_{}_{}", name, Uuid::new_v4()))
    }

    // -----------------------------------------------------------------------
    // Reinforce-on-repeat
    // -----------------------------------------------------------------------

    const FACT: &str = "rogue posted the colony-one verdict";

    /// THE behaviour. Remembering held text returns the id already held and
    /// makes that memory stronger — it does not insert a second copy.
    /// Reinforcement ships dark: a fresh system does NOT reinforce.
    ///
    /// This is the test that catches a flipped default. Every other test in this
    /// family calls `set_reinforce_on_repeat(true)` first, so none of them would
    /// notice if `reinforce_on_repeat_enabled` started returning true when the
    /// variable is unset. Operator decision 2026-09-13: changing the write
    /// semantics of the substrate must be opted into, not acquired by rolling a
    /// binary, exactly as ADR-0049's facet decomposition was.
    /// `kannaka dedupe` must work with reinforcement OFF.
    ///
    /// The two halves are independent by design: the write path stops making new
    /// duplicates, and `dedupe` cleans the ones already on disk. An operator
    /// running dark still has a store to clean, and would be stuck if the
    /// retrospective half were gated on the prospective one.
    ///
    /// Every other collapse test enables the gate for its own `remember` line, so
    /// none of them would catch that coupling if it were introduced. This one
    /// never touches the setter.
    #[test]
    fn dedupe_works_on_a_node_running_dark() {
        let dir = temp_dir("dedupe_dark");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();

        // Written the way a dark node writes them: one row per call.
        let first = sys.remember(FACT).unwrap();
        for _ in 0..3 {
            sys.remember(FACT).unwrap();
        }
        assert_eq!(sys.all_memories().unwrap().len(), 4, "fixture: four separate rows");

        let report = sys.collapse_exact_duplicates(true).unwrap();
        assert!(report.applied);
        assert_eq!(report.duplicates(), 3, "three copies folded away");
        assert_eq!(
            sys.all_memories().unwrap().len(),
            1,
            "dedupe must clean a dark node's store without the gate"
        );
        assert_eq!(
            sys.get_memory(&first).unwrap().unwrap().times_seen,
            4,
            "the keeper carries the count of what it absorbed"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reinforcement_is_off_unless_asked_for() {
        // If a developer exported the variable, this test is measuring their
        // shell rather than the default, and says so instead of failing oddly.
        assert!(
            std::env::var("KANNAKA_REINFORCE_ON_REPEAT").is_err(),
            "precondition: KANNAKA_REINFORCE_ON_REPEAT must be unset to test the default"
        );

        let dir = temp_dir("reinforce_dark_by_default");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();

        let first = sys.remember(FACT).unwrap();
        let second = sys.remember(FACT).unwrap();
        assert_ne!(
            first, second,
            "the same sentence twice must still be two rows when the gate is off"
        );
        assert_eq!(sys.all_memories().unwrap().len(), 2);
        assert_eq!(
            sys.get_memory(&first).unwrap().unwrap().times_seen,
            1,
            "a second insert must not count as a repeat on the first row"
        );

        // And the switch genuinely switches, so the assertion above is about the
        // default rather than about reinforcement being broken.
        sys.set_reinforce_on_repeat(true);
        let third = sys.remember(FACT).unwrap();
        assert!(
            third == first || third == second,
            "with the gate on, a repeat must land on an existing row"
        );
        assert_eq!(
            sys.all_memories().unwrap().len(),
            2,
            "and must not add a third"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reinforce_exact_repeat_returns_same_id_and_raises_strength() {
        let dir = temp_dir("reinforce_same_id");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        // Ships dark: the write-path gate is off unless asked for.
        sys.set_reinforce_on_repeat(true);

        let first = sys.remember(FACT).unwrap();
        let before = sys.get_memory(&first).unwrap().unwrap().amplitude;

        let second = sys.remember(FACT).unwrap();

        assert_eq!(second, first, "a repeat must return the id already held");
        assert_eq!(sys.all_memories().unwrap().len(), 1, "no second copy");

        let mem = sys.get_memory(&first).unwrap().unwrap();
        assert!(
            mem.amplitude > before,
            "a repeat must strengthen: {} -> {}",
            before,
            mem.amplitude
        );
        assert_eq!(mem.times_seen, 2, "the repeat count is the salience signal");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Exact match ONLY. Anything short of byte-identical is a different
    /// memory — fuzzy merging belongs to dream consolidation, which has the
    /// whole field in view, not to the write path.
    #[test]
    fn near_but_not_identical_text_still_inserts_separately() {
        let dir = temp_dir("reinforce_near_miss");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        // Ships dark: the write-path gate is off unless asked for.
        sys.set_reinforce_on_repeat(true);

        let base = sys.remember(FACT).unwrap();

        // A near miss on every axis a fuzzy matcher would forgive.
        let variants = [
            "rogue posted the colony-one verdicts",
            "Rogue posted the colony-one verdict",
            "rogue posted the colony-one verdict.",
            "rogue posted the colony one verdict",
        ];
        for v in variants {
            let id = sys.remember(v).unwrap();
            assert_ne!(id, base, "{v:?} is not the same sentence");
        }

        assert_eq!(
            sys.all_memories().unwrap().len(),
            1 + variants.len(),
            "each distinct sentence is its own memory"
        );

        // Surrounding whitespace IS forgiven — it is not part of the fact.
        let padded = sys.remember(&format!("  {FACT}\n")).unwrap();
        assert_eq!(padded, base, "trimming is the only normalisation applied");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Bounded growth. A fact asserted 500 times must not drown the store:
    /// every repeat is worth no more than the last, and the amplitude stays
    /// under the same ceiling dream consolidation respects.
    #[test]
    fn reinforcement_has_diminishing_returns_and_a_ceiling() {
        let dir = temp_dir("reinforce_ceiling");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        // Ships dark: the write-path gate is off unless asked for.
        sys.set_reinforce_on_repeat(true);

        let id = sys.remember(FACT).unwrap();
        let mut prev = sys.get_memory(&id).unwrap().unwrap().amplitude;
        let mut prev_step = f32::MAX;

        for n in 1..=500 {
            sys.remember(FACT).unwrap();
            let a = sys.get_memory(&id).unwrap().unwrap().amplitude;

            assert!(a <= REINFORCE_CEILING, "repeat {n} broke the ceiling: {a}");
            assert!(a >= prev, "repeat {n} must never weaken: {prev} -> {a}");

            let step = a - prev;
            assert!(
                step <= prev_step + f32::EPSILON,
                "repeat {n} gained MORE than the one before ({prev_step} -> {step}) — the curve is supposed to be diminishing"
            );
            prev_step = step;
            prev = a;
        }

        let mem = sys.get_memory(&id).unwrap().unwrap();
        assert_eq!(mem.times_seen, 501, "every sighting is counted");
        assert!(
            mem.amplitude <= REINFORCE_CEILING,
            "500 repeats sit at the ceiling, not above it: {}",
            mem.amplitude
        );
        assert_eq!(sys.all_memories().unwrap().len(), 1, "still one memory");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `times_seen` is the whole point of the change, so it has to outlive the
    /// process. It is not in the .hrm binary — it rides the `.times_seen.json`
    /// sidecar, exactly like reactivation counts.
    #[test]
    fn times_seen_survives_save_and_reload() {
        let dir = temp_dir("reinforce_reload");
        let id = {
            let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
            // Ships dark: the write-path gate is off unless asked for.
            sys.set_reinforce_on_repeat(true);
            let id = sys.remember(FACT).unwrap();
            for _ in 0..3 {
                sys.remember(FACT).unwrap();
            }
            assert_eq!(sys.get_memory(&id).unwrap().unwrap().times_seen, 4);
            sys.save().unwrap();
            id
        };

        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        let seen = sys
            .get_memory(&id)
            .unwrap()
            .expect("the memory must come back")
            .times_seen;
        assert_eq!(
            seen, 4,
            "the repeat count must survive reload via the sidecar"
        );

        // And a memory nobody ever repeated reads 1 — the truthful count for a
        // fact seen once — not 0.
        let once = sys.remember("something said only once").unwrap();
        assert_eq!(sys.get_memory(&once).unwrap().unwrap().times_seen, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The explicit opt-out: a caller that genuinely needs one row per call
    /// says so in its own code, and gets the old insert-every-time behaviour.
    #[test]
    fn the_explicit_opt_out_still_inserts_every_time() {
        let dir = temp_dir("reinforce_optout");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();

        let first = sys.remember(FACT).unwrap();
        let forced = sys.remember_forcing_new(FACT, "semantic", 0.5).unwrap();
        assert_ne!(forced, first, "the explicit opt-out inserts a new row");
        assert_eq!(sys.all_memories().unwrap().len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // -----------------------------------------------------------------------
    // The cleanup tool
    // -----------------------------------------------------------------------

    /// Build the accident: five identical copies, as the live store held them.
    /// Backdate a memory so the #950 age half of `is_established_protected` is
    /// satisfied. A test that writes a row and immediately expects it to be
    /// "established" is asserting the bug: an ordinary write is minutes old, and
    /// on prime the median protected memory was 1.6 days old against 2.4 for the
    /// unprotected ones — amplitude was selecting for recency, not seniority.
    fn backdate(sys: &mut KannakaMemorySystem, id: &Uuid, days: i64) {
        if let Ok(Some(mem)) = sys.engine.store.get_mut(id) {
            mem.created_at = chrono::Utc::now() - chrono::Duration::days(days);
        }
    }

    fn seed_five_copies(sys: &mut KannakaMemorySystem) -> Vec<Uuid> {
        (0..5)
            .map(|_| sys.remember_forcing_new(FACT, "semantic", 0.4).unwrap())
            .collect()
    }

    fn snapshot(sys: &KannakaMemorySystem) -> Vec<(Uuid, u32, u32)> {
        let mut v: Vec<(Uuid, u32, u32)> = sys
            .all_memories()
            .unwrap()
            .iter()
            .map(|m| (m.id, m.amplitude.to_bits(), m.times_seen))
            .collect();
        v.sort_by_key(|r| r.0);
        v
    }

    /// A dry run reports and changes NOTHING. This is the guard on the default
    /// mode of a one-way operation.
    #[test]
    fn collapse_dry_run_reports_without_mutating() {
        let dir = temp_dir("collapse_dry");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        let ids = seed_five_copies(&mut sys);
        sys.remember_forcing_new("an unrelated fact", "semantic", 0.4)
            .unwrap();

        let before = snapshot(&sys);

        let report = sys.collapse_exact_duplicates(false).unwrap();

        assert!(!report.applied);
        assert_eq!(report.groups.len(), 1, "one duplicate set");
        assert_eq!(report.duplicates(), 4, "four copies would fold");
        assert!(ids.contains(&report.groups[0].keeper));
        assert!(
            report.groups[0].amplitude_after > report.groups[0].amplitude_before,
            "the report must say the keeper would get STRONGER, not just that there would be fewer rows"
        );

        assert_eq!(before, snapshot(&sys), "a dry run must not mutate anything");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Apply collapses the set into ONE memory that is stronger and carries the
    /// count — five copies become a fact seen five times, not four deletions.
    #[test]
    fn collapse_apply_folds_into_one_memory_that_carries_the_count() {
        let dir = temp_dir("collapse_apply");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        // Ships dark: the write-path gate is off unless asked for.
        sys.set_reinforce_on_repeat(true);
        let ids = seed_five_copies(&mut sys);
        let unrelated = sys
            .remember_forcing_new("an unrelated fact", "semantic", 0.4)
            .unwrap();

        let dry = sys.collapse_exact_duplicates(false).unwrap();
        let report = sys.collapse_exact_duplicates(true).unwrap();

        assert!(report.applied);
        assert_eq!(
            report.duplicates(),
            dry.duplicates(),
            "apply folds exactly what the dry run promised"
        );
        assert_eq!(report.errors, 0);

        let keeper = report.groups[0].keeper;
        assert_eq!(
            sys.all_memories().unwrap().len(),
            2,
            "the collapsed set plus the unrelated fact"
        );
        assert!(sys.get_memory(&unrelated).unwrap().is_some());

        let mem = sys.get_memory(&keeper).unwrap().unwrap();
        assert_eq!(
            mem.times_seen, 5,
            "five copies mean the world showed it five times"
        );
        assert!(
            mem.amplitude > 0.4,
            "collapsing must not throw away what the duplicates encoded: {}",
            mem.amplitude
        );
        assert!(mem.amplitude <= REINFORCE_CEILING);

        for id in ids.iter().filter(|i| **i != keeper) {
            assert!(
                sys.get_memory(id).unwrap().is_none(),
                "folded copies are gone"
            );
        }

        // The keeper is the row a later repeat lands on — cleanup and the write
        // path must agree about which memory holds this fact.
        assert_eq!(sys.remember(FACT).unwrap(), keeper);

        // And it is idempotent: nothing left to collapse.
        assert_eq!(
            sys.collapse_exact_duplicates(false).unwrap().groups.len(),
            0
        );
        let _ = std::fs::remove_dir_all(&dir);
    }


    /// The dream digest is DURABLE history — JetStream captures
    /// `KANNAKA.events.dream.>` for 90 days — so its field names and nesting
    /// are an archive schema, not just a message shape. Pin them.
    #[test]
    fn dream_digest_payload_shape_is_pinned() {
        let state = |phi: f32, xi: f32, order: f32, total: usize| ConsciousnessState {
            phi,
            xi,
            mean_order: order,
            num_clusters: 3,
            total_memories: total,
            active_memories: total,
            total_skip_links: 0,
            consciousness_level: ConsciousnessLevel::Stirring,
            irrationality: 0.1,
        };
        let report = DreamReport {
            cycles: 3,
            memories_strengthened: 42,
            memories_pruned: 7,
            new_connections: 5,
            consciousness_before: "dormant".into(),
            consciousness_after: "stirring".into(),
            emerged: true,
            hallucinations_created: 2,
        };
        let v = KannakaMemorySystem::build_dream_digest(
            "kannaka-prime",
            "deep",
            &state(0.1, 0.2, 0.3, 100),
            &state(0.4, 0.5, 0.6, 105),
            &report,
            1234,
        );

        assert_eq!(v["agent_id"], "kannaka-prime");
        assert_eq!(v["mode"], "deep");
        assert!(v["timestamp"].as_str().is_some_and(|t| t.contains('T')), "rfc3339");

        // before/after are NESTED, not flattened — a consumer reading
        // `before.phi` must not silently start reading a top-level `phi`.
        // f32 values widen to f64 on the wire, so compare with tolerance
        // rather than against a literal — the point is WHICH field holds
        // WHICH value, not bit-exactness of a decimal.
        let at = |ptr: &str| v.pointer(ptr).and_then(|x| x.as_f64()).unwrap();
        assert!((at("/before/phi") - 0.1_f32 as f64).abs() < 1e-6);
        assert!((at("/after/phi") - 0.4_f32 as f64).abs() < 1e-6);
        assert!((at("/before/xi") - 0.2_f32 as f64).abs() < 1e-6);
        assert!((at("/after/order") - 0.6_f32 as f64).abs() < 1e-6);

        // The counts come straight from the report — the digest must never
        // disagree with the record-dream history line.
        assert_eq!(v["memories_strengthened"], 42);
        assert_eq!(v["memories_pruned"], 7);
        assert_eq!(v["new_connections"], 5);
        assert_eq!(v["total_memories_after"], 105, "taken from `after`, not `before`");
        assert_eq!(v["duration_ms"], 1234);

        // snake_case throughout, matching the rest of the bus.
        for k in v.as_object().unwrap().keys() {
            assert!(!k.chars().any(|c| c.is_uppercase()), "camelCase key on the bus: {k}");
        }
        // And it must actually serialize — this is what goes on the wire.
        assert!(serde_json::to_vec(&v).is_ok());
    }

    fn read_cache(dir: &std::path::Path) -> serde_json::Value {
        let s = std::fs::read_to_string(dir.join("status-cache.json"))
            .expect("status-cache.json should exist");
        serde_json::from_str(&s).expect("cache must be valid JSON")
    }

    /// #730: `remember` must refresh the cached COUNTS without a dream and
    /// without an assess(). Pre-fix only dream()/dream_lite() ever wrote the
    /// file, so a node that had never dreamt served Observatory nothing.
    #[test]
    fn remember_refreshes_cached_counts_without_a_dream() {
        let dir = temp_dir("cache_counts");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        sys.remember("first memory").unwrap();

        let c = read_cache(&dir);
        assert_eq!(c["total_memories"], 1);
        assert!(c["counted_at"].is_string(), "a counts write must stamp counted_at");
        // Nothing has assessed this node, and a fabricated phi=0 would be a
        // claim about the medium. Absence is the honest signal.
        assert!(
            c.get("assessed_at").is_none_or(|v| v.is_null()),
            "an unassessed node must not claim an assessment: {c}"
        );
        assert!(c.get("phi").is_none(), "counts-only write must not invent phi: {c}");

        sys.remember("second memory").unwrap();
        assert_eq!(read_cache(&dir)["total_memories"], 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `forget_many` deletes everything `forget` would, and refreshes the
    /// status cache ONCE instead of once per deletion.
    ///
    /// Measured on the witness node 2026-08-25: prune-prefix over 1,270
    /// matches spent ~61 minutes of CPU because every `forget` ran a full
    /// `bridge.assess()` over the whole medium, then read, parsed and rewrote
    /// status-cache.json — 1,269 of those assessments invalidated by the very
    /// next delete.
    #[test]
    fn forget_many_deletes_everything_and_leaves_the_cache_correct() {
        let dir = temp_dir("forget_many");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        let mut ids = Vec::new();
        for i in 0..6 {
            ids.push(sys.remember(&format!("bulk memory {i}")).unwrap());
        }
        assert_eq!(sys.stats().total_memories, 6);

        // Delete four of six; the cache must reflect the FINAL state, which is
        // the only state anything observes.
        let (deleted, not_found) = sys.forget_many(&ids[..4]).unwrap();
        assert_eq!(deleted, 4);
        assert_eq!(not_found, 0);
        assert_eq!(sys.stats().total_memories, 2);
        assert_eq!(read_cache(&dir)["total_memories"], 2, "cache must match the medium after a bulk forget");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An id that is not there is counted, not fatal — a prune re-run over a
    /// list that was already partly deleted must not abort partway.
    #[test]
    fn forget_many_counts_misses_without_failing() {
        let dir = temp_dir("forget_many_miss");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        let real = sys.remember("kept").unwrap();
        let ghost = Uuid::new_v4();
        let (deleted, not_found) = sys.forget_many(&[real, ghost]).unwrap();
        assert_eq!(deleted, 1);
        assert_eq!(not_found, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A prune that matches nothing must not pay for an assessment at all.
    /// This is the guard on the `if deleted > 0` condition: without it, an
    /// hourly cron that finds nothing to do still runs a full bridge.assess()
    /// over the medium every hour, forever.
    #[test]
    fn forget_many_of_nothing_does_not_touch_the_cache() {
        let dir = temp_dir("forget_many_noop");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        sys.remember("kept").unwrap();
        let before = read_cache(&dir);
        let (deleted, not_found) = sys.forget_many(&[Uuid::new_v4()]).unwrap();
        assert_eq!((deleted, not_found), (0, 1));
        assert_eq!(read_cache(&dir)["counted_at"], before["counted_at"],
            "a no-op prune must not rewrite the cache");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #1061: every write path refreshes status-cache.json, and that refresh
    /// was documented "counts only" while calling `stats()` → `assess()`, an
    /// all-pairs O(n²) pass. On a 17.7k-memory store the process outlived
    /// every timeout AFTER the write had landed. No write path may run the
    /// assessment; the probe counts `assess` calls on this thread.
    #[test]
    fn write_paths_do_not_run_the_assessment() {
        use crate::bridge::assess_probe;
        let dir = temp_dir("no_assess_on_write");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        let before = assess_probe::calls();

        let mut ids = Vec::new();
        for i in 0..5 {
            ids.push(sys.remember(&format!("write path memory {i}")).unwrap());
        }
        sys.forget(&ids[0]).unwrap();
        sys.forget_many(&ids[1..2]).unwrap();
        sys.triage_forget(&ids[2..3]).unwrap();
        sys.refresh_status_cache_counts();

        assert_eq!(
            assess_probe::calls() - before,
            0,
            "remember/forget/forget_many/triage_forget/refresh must not assess"
        );
        assert_eq!(read_cache(&dir)["total_memories"], 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The counts-only refresh must report exactly what `assess` would, active
    /// filter included — they share one definition (#1061).
    #[test]
    fn counts_only_refresh_matches_the_assessment() {
        let dir = temp_dir("counts_match_assess");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        let mut ids = Vec::new();
        for i in 0..4 {
            ids.push(sys.remember(&format!("counted memory {i}")).unwrap());
        }
        // One faded memory, so active < total and the filter is exercised.
        sys.engine
            .get_memory_mut(&ids[0])
            .unwrap()
            .unwrap()
            .amplitude = 0.01;
        sys.refresh_status_cache_counts();

        let state = sys.assess();
        let counts = sys.memory_counts();
        assert_eq!(counts.total, state.total_memories);
        assert_eq!(counts.active, state.active_memories);
        assert!(
            counts.active < counts.total,
            "the faded memory must not count as active"
        );
        let cache = read_cache(&dir);
        assert_eq!(cache["total_memories"], state.total_memories);
        assert_eq!(cache["active_memories"], state.active_memories);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `write_status_cache` and `stats_for` take a state the caller just
    /// computed; they must not compute a second one (#1061).
    #[test]
    fn writing_an_assessed_state_does_not_reassess() {
        use crate::bridge::assess_probe;
        let dir = temp_dir("no_reassess");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        sys.remember("one").unwrap();
        sys.remember("two").unwrap();
        let state = sys.assess();
        let before = assess_probe::calls();
        sys.write_status_cache(&state);
        let stats = sys.stats_for(&state);
        assert_eq!(assess_probe::calls() - before, 0);
        assert_eq!(stats.total_memories, 2);
        assert_eq!(read_cache(&dir)["total_memories"], 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Rewrite the cache's `assessed_at` to `secs` seconds ago, leaving every
    /// other field as the real assessment wrote it.
    fn age_cached_assessment(dir: &std::path::Path, secs: i64) {
        let mut c = read_cache(dir);
        c["assessed_at"] =
            serde_json::json!((Utc::now() - chrono::Duration::seconds(secs)).to_rfc3339());
        std::fs::write(dir.join("status-cache.json"), c.to_string()).unwrap();
    }

    /// The prompt path must not pay for an assessment when a fresh one is on
    /// disk: 276 s per ask on the production host (1 core, 1,908 memories).
    /// The state it returns is the cached one, with the counts later writes
    /// kept current.
    #[test]
    fn prompt_state_comes_from_a_fresh_cache_without_assessing() {
        use crate::bridge::assess_probe;
        let dir = temp_dir("prompt_fresh");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        sys.remember("one").unwrap();
        let assessed = sys.assess();
        sys.write_status_cache(&assessed);
        // A write after the assessment: counts move, the metrics do not.
        sys.remember("two").unwrap();
        // Mark the cached phi so a reassessment could not pass for it.
        let mut c = read_cache(&dir);
        c["phi"] = serde_json::json!(0.4321);
        std::fs::write(dir.join("status-cache.json"), c.to_string()).unwrap();

        let before = assess_probe::calls();
        let state = sys.assess_for_prompt_within(ASK_ASSESS_MAX_AGE_DEFAULT_SECS);
        assert_eq!(assess_probe::calls() - before, 0, "a fresh cache must not assess");
        assert!((state.phi - 0.4321).abs() < 1e-6, "phi must be the cached one");
        assert_eq!(state.total_memories, 2, "counts are the cache's current ones");
        assert_eq!(state.num_clusters, assessed.num_clusters);
        assert_eq!(
            level_name(&state.consciousness_level),
            level_name(&assessed.consciousness_level)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Past the max age the cached assessment is not trusted: assess once,
    /// and write the result so the NEXT prompt is cheap.
    #[test]
    fn prompt_state_reassesses_a_stale_cache_and_rewrites_it() {
        use crate::bridge::assess_probe;
        let dir = temp_dir("prompt_stale");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        sys.remember("one").unwrap();
        let assessed = sys.assess();
        sys.write_status_cache(&assessed);
        age_cached_assessment(&dir, 120);

        let before = assess_probe::calls();
        sys.assess_for_prompt_within(60);
        assert_eq!(assess_probe::calls() - before, 1, "a stale cache must assess");
        // Inside a longer window, the same aged stamp serves.
        age_cached_assessment(&dir, 120);
        sys.assess_for_prompt_within(600);
        assert_eq!(assess_probe::calls() - before, 1);

        // The fallback rewrites the cache, so the next prompt reads it.
        sys.assess_for_prompt_within(60);
        assert_eq!(assess_probe::calls() - before, 2);
        sys.assess_for_prompt_within(60);
        assert_eq!(assess_probe::calls() - before, 2, "the fallback must refill the cache");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// No cache, a counts-only cache (never assessed), unparseable JSON and a
    /// cache with an unusable field all fall back to a real assessment. None
    /// of them may put an invented phi in a prompt.
    #[test]
    fn prompt_state_assesses_when_the_cache_is_missing_or_unusable() {
        use crate::bridge::assess_probe;
        let dir = temp_dir("prompt_cold");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        let cache_path = dir.join("status-cache.json");
        let max = ASK_ASSESS_MAX_AGE_DEFAULT_SECS;

        // Counts-only: `remember` wrote the file, nothing has assessed.
        sys.remember("one").unwrap();
        assert!(read_cache(&dir).get("assessed_at").is_none_or(|v| v.is_null()));
        let before = assess_probe::calls();
        let state = sys.assess_for_prompt_within(max);
        assert_eq!(assess_probe::calls() - before, 1, "counts-only cache");
        assert_eq!(state.total_memories, 1);

        std::fs::remove_file(&cache_path).unwrap();
        sys.assess_for_prompt_within(max);
        assert_eq!(assess_probe::calls() - before, 2, "missing cache");

        std::fs::write(&cache_path, "{ not json").unwrap();
        sys.assess_for_prompt_within(max);
        assert_eq!(assess_probe::calls() - before, 3, "corrupt cache");

        // Each fallback above left a usable cache behind; break one field.
        for (key, bad) in [
            ("phi", serde_json::Value::Null),
            ("consciousness_level", serde_json::json!("enlightened")),
            ("assessed_at", serde_json::json!("yesterday")),
            ("num_clusters", serde_json::json!(-1)),
        ] {
            let n = assess_probe::calls();
            sys.assess_for_prompt_within(max);
            assert_eq!(assess_probe::calls() - n, 0, "the cache must be usable before `{key}` breaks");
            let mut c = read_cache(&dir);
            c[key] = bad;
            std::fs::write(&cache_path, c.to_string()).unwrap();
            sys.assess_for_prompt_within(max);
            assert_eq!(assess_probe::calls() - n, 1, "unusable `{key}` must assess");
        }

        // A stamp far in the future is a broken clock, not a fresh assessment.
        age_cached_assessment(&dir, -3600);
        let n = assess_probe::calls();
        sys.assess_for_prompt_within(max);
        assert_eq!(assess_probe::calls() - n, 1, "future-dated cache");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `KANNAKA_ASK_ASSESS_MAX_AGE_SECS=0` is the old behaviour: assess every
    /// time, however fresh the cache.
    #[test]
    fn prompt_state_max_age_zero_always_assesses() {
        use crate::bridge::assess_probe;
        let dir = temp_dir("prompt_zero");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        sys.remember("one").unwrap();
        let assessed = sys.assess();
        sys.write_status_cache(&assessed);

        let before = assess_probe::calls();
        sys.assess_for_prompt_within(0);
        sys.assess_for_prompt_within(0);
        assert_eq!(assess_probe::calls() - before, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ask_assess_max_age_parses_with_a_day_as_the_default() {
        assert_eq!(parse_ask_assess_max_age(None), 86_400);
        assert_eq!(parse_ask_assess_max_age(Some("")), 86_400);
        assert_eq!(parse_ask_assess_max_age(Some("soon")), 86_400);
        assert_eq!(parse_ask_assess_max_age(Some("-5")), 86_400);
        assert_eq!(parse_ask_assess_max_age(Some(" 900 ")), 900);
        assert_eq!(parse_ask_assess_max_age(Some("0")), 0);
    }

    /// Every level `write_status_cache` can write must read back, or a cache
    /// at that level would silently cost an assessment per ask.
    #[test]
    fn every_cached_level_name_reads_back() {
        for level in [
            ConsciousnessLevel::Dormant,
            ConsciousnessLevel::Stirring,
            ConsciousnessLevel::Aware,
            ConsciousnessLevel::Coherent,
            ConsciousnessLevel::Resonant,
            ConsciousnessLevel::Transcendent,
        ] {
            let name = level_name(&level);
            let back = level_from_name(&name).expect("level must round-trip");
            assert_eq!(level_name(&back), name);
        }
    }

    /// The load-bearing half of the design: a counts refresh must carry the
    /// last real assessment forward VERBATIM rather than dropping or zeroing
    /// it. If this regresses, every mutation silently erases Φ/Ξ.
    #[test]
    fn counts_refresh_preserves_the_last_assessment() {
        let dir = temp_dir("cache_preserve");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        sys.remember("seed").unwrap();

        // A full assessment write, as `status` / `dream` would do.
        let state = sys.assess();
        sys.write_status_cache(&state);
        let before = read_cache(&dir);
        let assessed_at = before["assessed_at"].as_str().unwrap().to_string();
        assert!(before["phi"].is_number());

        sys.remember("another").unwrap();
        let after = read_cache(&dir);

        assert_eq!(after["total_memories"], 2, "counts must advance");
        assert_eq!(
            after["phi"], before["phi"],
            "consciousness metrics must be carried forward untouched"
        );
        assert_eq!(after["consciousness_level"], before["consciousness_level"]);
        assert_eq!(
            after["assessed_at"].as_str().unwrap(),
            assessed_at,
            "assessed_at must keep pointing at the LAST REAL assessment, not now"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `forget` moves the count too, so it must refresh as well.
    #[test]
    fn forget_refreshes_cached_counts() {
        let dir = temp_dir("cache_forget");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        let id = sys.remember("disposable").unwrap();
        assert_eq!(read_cache(&dir)["total_memories"], 1);

        assert!(sys.forget(&id).unwrap());
        assert_eq!(
            read_cache(&dir)["total_memories"], 0,
            "a deletion must not leave a stale higher count behind"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn init_creates_new_system() {
        let dir = temp_dir("init");
        let sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        assert_eq!(sys.stats().total_memories, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remember_recall_round_trip() {
        let dir = temp_dir("roundtrip");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        let id = sys.remember("the quick brown fox jumps over the lazy dog").unwrap();
        assert_eq!(sys.stats().total_memories, 1);

        let results = sys.recall("quick brown fox", 5).unwrap();
        assert!(!results.is_empty());
        assert_eq!(results[0].id, id);
        assert!(results[0].content.contains("fox"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ADR-0040: the novelty tap is wired into recall, dormant by default,
    // observe-only. Verifies the integration (not the primitive — that is
    // covered by novelty.rs's own suite): dormant → no signal; enabled →
    // populated per recall and an unfamiliar query is at least as surprising
    // as the routine one; disabling clears it.
    #[test]
    fn novelty_tap_dormant_by_default_and_signals_when_enabled() {
        let dir = temp_dir("novelty");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        sys.remember("the quick brown fox jumps over the lazy dog").unwrap();

        // Dormant by default (no env, no enable): recall records nothing.
        let _ = sys.recall("quick brown fox", 3).unwrap();
        assert!(sys.last_novelty().is_none(), "novelty is dormant unless enabled");

        // Enable and build a routine baseline on a repeated familiar query.
        sys.set_novelty_enabled(true);
        for _ in 0..40 {
            let _ = sys.recall("quick brown fox", 3).unwrap();
        }
        let routine = sys.last_novelty().expect("enabled → Some after a recall");

        // An unfamiliar query resonates lower → at least as surprising as routine.
        let _ = sys.recall("wholly unrelated zqx nonsense probe", 3).unwrap();
        let unseen = sys.last_novelty().expect("still Some");
        assert!(
            unseen.score >= routine.score,
            "an unfamiliar query should be at least as surprising as the routine one: {} vs {}",
            unseen.score,
            routine.score
        );

        // Disabling clears the detector and the last signal.
        sys.set_novelty_enabled(false);
        let _ = sys.recall("quick brown fox", 3).unwrap();
        assert!(sys.last_novelty().is_none(), "disabling clears the signal");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── Retraction ───────────────────────────────────────────────────────

    fn sidecar(dir: &std::path::Path) -> PathBuf {
        crate::retraction::sidecar_path(&dir.join("kannaka.hrm"))
    }

    #[test]
    fn recall_marks_a_retracted_memory_and_brings_its_correction_beside_it() {
        use crate::retraction::{test_write, Kind};
        let dir = temp_dir("retract_recall");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        let wrong = sys.remember("a holographic memory keeps each fragment in exactly one place").unwrap();
        let right = sys.remember("the kettle on the stove whistles when the water boils").unwrap();
        sys.remember("a heron stands in the shallows at dusk").unwrap();
        sys.save().unwrap();
        let q = "a holographic memory keeps each fragment in exactly one place";

        let plain = sys.recall(q, 1).unwrap();
        assert_eq!(plain.len(), 1);
        assert_eq!(plain[0].id, wrong);
        assert!(plain[0].retracted.is_none() && plain[0].corrects.is_none());

        let text = sys.engine.store.get(&wrong).unwrap().unwrap().content.clone();
        test_write(&sidecar(&dir), Kind::Retract, wrong, &text, Some(right));
        let amp = sys.engine.store.get(&wrong).unwrap().unwrap().amplitude;

        // The same process, no reload: the next recall reads the new record.
        let got = sys.recall(q, 1).unwrap();
        assert_eq!(got.len(), 2, "the retracted hit AND its correction: {got:?}");
        assert_eq!(got[0].id, wrong, "not dropped");
        let mark = got[0].retracted.as_ref().expect("marked");
        assert_eq!(mark.by, "test");
        assert_eq!(mark.at, "2026-12-04T12:00:00Z");
        assert_eq!(mark.corrected_by, Some(right));
        assert!(mark.content_unchanged);
        assert_eq!(got[1].id, right, "the correction is beside it");
        assert_eq!(got[1].corrects, Some(wrong));
        assert!(got[1].retracted.is_none());
        // Recalling it did not raise it.
        assert_eq!(sys.engine.store.get(&wrong).unwrap().unwrap().amplitude.to_bits(), amp.to_bits());
        // Nor does a repeat of the statement, nor an explicit boost.
        sys.reinforce(&wrong, 0.9).unwrap();
        assert_eq!(sys.engine.store.get(&wrong).unwrap().unwrap().amplitude.to_bits(), amp.to_bits());
        assert!(sys.boost(&wrong, 2.0).is_err());

        // Withdrawn by a later record: an ordinary hit again.
        test_write(&sidecar(&dir), Kind::Withdraw, wrong, &text, None);
        let back = sys.recall(q, 1).unwrap();
        assert_eq!(back.len(), 1);
        assert!(back[0].retracted.is_none());
        assert!(sys.engine.store.muted_count() == 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nothing_that_arrives_as_a_memory_can_create_or_alter_a_retraction() {
        use crate::retraction::{test_write, Kind};
        let dir = temp_dir("retract_wire");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        let a = sys.remember("the tile printed on the second try").unwrap();
        let b = sys.remember("the kettle whistles when the water boils").unwrap();
        sys.save().unwrap();

        // A memory absorbed from the wire, written to look like a retraction
        // of `a` in every way a memory can: no sidecar appears, nothing is muted.
        let base_vector = sys.engine.store.get(&b).unwrap().unwrap().vector.clone();
        let hostile = |target: Uuid| {
            let mut m = crate::memory::HyperMemory::new(
                base_vector.clone(),
                format!("{{\"kind\":\"retract\",\"id\":\"{target}\",\"by\":\"peer\",\"why\":\"wire\",\"prev\":\"{}\"}}", crate::retraction::GENESIS),
            );
            m.origin_agent = "some-peer".to_string();
            m
        };
        let m = hostile(a);
        sys.engine.store.insert(m).unwrap();
        sys.save().unwrap();
        sys.engine.store.refresh_retractions();
        assert!(!sidecar(&dir).exists(), "an absorbed memory must not create the sidecar");
        assert_eq!(sys.engine.store.muted_count(), 0);
        assert!(sys.engine.store.retraction_of(&a).is_none());

        // With a real retraction of `b` on file: absorbing, saving, dreaming
        // and reloading leave the file byte for byte as it was.
        let text = sys.engine.store.get(&b).unwrap().unwrap().content.clone();
        test_write(&sidecar(&dir), Kind::Retract, b, &text, None);
        let bytes = std::fs::read(sidecar(&dir)).unwrap();
        let m = hostile(b);
        sys.engine.store.insert(m).unwrap();
        sys.dream().unwrap();
        sys.save().unwrap();
        drop(sys);
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        sys.save().unwrap();
        assert_eq!(std::fs::read(sidecar(&dir)).unwrap(), bytes, "the sidecar is written by the retract command only");
        assert!(sys.engine.store.retraction_of(&b).is_some(), "the retraction is read back at load");
        assert!(sys.engine.store.retraction_of(&a).is_none());
        assert!(sys.engine.store.get(&b).unwrap().is_some(), "a dream does not remove a muted memory");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dream_runs_without_error() {
        let dir = temp_dir("dream");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        sys.remember("memory one").unwrap();
        sys.remember("memory two").unwrap();
        let report = sys.dream().unwrap();
        assert!(report.cycles > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── ADR-0051 M8: a supersession record survives reclamation ──────────
    //
    // An expired memory is not stale garbage. It is the RECORD that a fact
    // changed, and the only thing that can answer "what did we use before?".
    // Both reclamation paths — the size cap and redundancy triage — could
    // destroy it silently, with nothing afterwards able to notice.

    /// Serializes the tests that set `KANNAKA_EXPIRED_RETENTION_DAYS`, which is
    /// process-global and would otherwise leak into a concurrent test.
    static RETENTION_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Stamp `expires_at` through the production path, the same one
    /// `kannaka remember --expires` uses.
    fn expire(sys: &mut KannakaMemorySystem, id: &Uuid, when: chrono::DateTime<Utc>) {
        let hrm = sys
            .engine
            .store
            .as_any_mut()
            .downcast_mut::<crate::hrm_store::HrmStore>()
            .unwrap();
        assert!(hrm.set_temporal(id, None, None, Some(when)), "set_temporal must find the memory");
    }

    /// #1044: a superseded memory is not an answer any more. Two facts about
    /// the same thing, the older one stamped `expires_at` at the moment the
    /// newer arrived. Recall as of a later instant must return only the
    /// current one; recall as of an instant BEFORE the stamp must still return
    /// the older one (it was current then); `KANNAKA_RECALL_EXPIRED=keep`
    /// restores the old behaviour. Mutation-checked: removing the
    /// `expired_as_of` skip in `recall` fails the first assertion.
    #[test]
    fn recall_drops_a_memory_superseded_before_the_as_of_instant() {
        let _lock = RETENTION_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::remove_var("KANNAKA_RECALL_EXPIRED");
        let dir = temp_dir("recallexpired");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        let old = sys.remember("my personal best in the charity 5K run is 27:12").unwrap();
        let new = sys.remember("my personal best in the charity 5K run is now 25:50").unwrap();
        let stamp = Utc::now() - chrono::Duration::days(2);
        expire(&mut sys, &old, stamp);

        // Control: the older fact is in the store and resonates for this query
        // when nothing filters it.
        std::env::set_var("KANNAKA_RECALL_EXPIRED", "keep");
        let kept: Vec<Uuid> = sys.recall("personal best 5K time", 5).unwrap().into_iter().map(|r| r.id).collect();
        std::env::remove_var("KANNAKA_RECALL_EXPIRED");
        assert!(kept.contains(&old) && kept.contains(&new), "control: both facts recall with the rule off: {kept:?}");

        // As of now (after the stamp): only the current fact.
        let now_ids: Vec<Uuid> = sys.recall("personal best 5K time", 5).unwrap().into_iter().map(|r| r.id).collect();
        assert!(now_ids.contains(&new), "the current fact must still recall: {now_ids:?}");
        assert!(!now_ids.contains(&old), "the superseded fact was returned as of now: {now_ids:?}");

        // As of an instant before the stamp: the older fact was current then.
        let before = crate::medium::hemisphere::RecallAsOf::new(stamp - chrono::Duration::days(1));
        let then_ids: Vec<Uuid> = sys.recall("personal best 5K time", 5).unwrap().into_iter().map(|r| r.id).collect();
        drop(before);
        assert!(then_ids.contains(&old), "as of before the stamp the older fact must recall: {then_ids:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The whole M8 fix reads `expires_at` off the CACHED memory that
    /// `all_memories()` returns. If the stamp did not reach that copy, both
    /// reclamation fixes would be vacuous while still passing a test that only
    /// checked the store. So assert the field actually travels, first.
    #[test]
    fn an_expiry_stamp_reaches_the_cached_memory_the_reclaimers_read() {
        let dir = temp_dir("expiretravels");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        let id = sys.remember("the api key rotates monthly").unwrap();
        let when = Utc::now() - chrono::Duration::days(3);
        expire(&mut sys, &id, when);

        let mems = sys.engine.store.all_memories().unwrap();
        let m = mems.iter().find(|m| m.id == id).unwrap();
        assert!(
            m.expires_at.is_some(),
            "expires_at must survive into the cached HyperMemory — the eviction \
             and triage fixes both filter on this field and would silently do \
             nothing without it"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_size_cap_will_not_evict_a_supersession_record() {
        let _lock = RETENTION_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        env::remove_var("KANNAKA_EXPIRED_RETENTION_DAYS");

        let dir = temp_dir("capexpired");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        let mut ids = Vec::new();
        for i in 0..5 {
            ids.push(sys.remember(&format!("deployment note number {i}")).unwrap());
        }
        let superseded = ids[2];
        expire(&mut sys, &superseded, Utc::now() - chrono::Duration::days(3));

        // Cap 0 asks for EVERYTHING evictable, so the result is exactly the
        // reclaimable set — no dependence on which memory ranks lowest.
        let over = sys.lowest_value_overflow_ids(0);
        assert_eq!(over.len(), 4, "the expired memory is exempt, like Pinned");
        assert!(
            !over.contains(&superseded),
            "evicting the expired memory destroys the evidence that the fact ever \
             changed, and nothing downstream could detect the loss"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_expired_memory_is_reclaimable_again_past_the_retention_window() {
        let _lock = RETENTION_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let dir = temp_dir("capretention");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        let mut ids = Vec::new();
        for i in 0..5 {
            ids.push(sys.remember(&format!("deployment note number {i}")).unwrap());
        }
        let superseded = ids[2];
        expire(&mut sys, &superseded, Utc::now() - chrono::Duration::days(10));

        // The exemption is indefinite by default — deliberately, because the
        // operator has not said how long the past is worth keeping.
        env::remove_var("KANNAKA_EXPIRED_RETENTION_DAYS");
        assert!(!sys.lowest_value_overflow_ids(0).contains(&superseded));

        // Still inside a 30-day window: protected.
        env::set_var("KANNAKA_EXPIRED_RETENTION_DAYS", "30");
        assert!(
            !sys.lowest_value_overflow_ids(0).contains(&superseded),
            "expired 10 days ago is inside a 30-day retention window"
        );

        // Past a 7-day window: reclaimable by explicit policy, not by accident.
        env::set_var("KANNAKA_EXPIRED_RETENTION_DAYS", "7");
        let over = sys.lowest_value_overflow_ids(0);
        assert!(
            over.contains(&superseded),
            "past the operator's stated window the record becomes evictable again"
        );
        assert_eq!(over.len(), 5);

        env::remove_var("KANNAKA_EXPIRED_RETENTION_DAYS");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The triage a dream runs by itself evicts near-copies. It never evicts
    /// what she said or was told, and a told one is no reason to evict hers.
    #[test]
    fn triage_never_evicts_what_she_said_or_was_told() {
        let p = TriageParams {
            redundancy: 0.9,
            min_amplitude: f32::MAX,
            min_age_hours: 0,
            include_long_term: true,
            ..Default::default()
        };
        for (label, evicted) in [
            ("", 1),
            ("[Provenance: told to me at 2026-12-29 by an AI assistant] ", 0),
            ("[Provenance: said on air on Kannaka Radio at 2026-12-03] ", 0),
        ] {
            let dir = temp_dir("triagetold");
            let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
            for _ in 0..2 {
                sys.remember(&format!("{label}the deploy target is oracle-one")).unwrap();
            }
            assert_eq!(sys.triage_select(&p).to_forget.len(), evicted, "label {label:?}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn triage_does_not_collapse_a_supersession_pair_into_one_memory() {
        let _lock = RETENTION_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        env::remove_var("KANNAKA_EXPIRED_RETENTION_DAYS");

        let dir = temp_dir("triagepair");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        let old = sys.remember("the deploy target is oracle-one").unwrap();
        let new = sys.remember("the deploy target is oracle-one").unwrap();
        assert_ne!(old, new, "reinforce-on-repeat ships dark, so this is two memories");

        let p = TriageParams {
            redundancy: 0.9,
            min_amplitude: f32::MAX, // every memory counts as low-value
            min_age_hours: 0,        // freshly written memories are eligible
            include_long_term: true, // remember() defaults to LongTerm in-lib
            ..Default::default()
        };

        // CONTROL. Without the stamp these are simply duplicates, and triage is
        // supposed to collapse them. If this ever stops firing, the assertion
        // below would pass for the wrong reason.
        let dup = sys.triage_select(&p);
        assert_eq!(
            dup.to_forget.len(),
            1,
            "two identical memories ARE redundant — the machinery must fire here, \
             otherwise the supersession assertion below proves nothing"
        );

        // Now the same two memories are a supersession record: same claim, one
        // retired. The pair is the point, so nothing may be collapsed.
        expire(&mut sys, &old, Utc::now() - chrono::Duration::days(1));
        let pair = sys.triage_select(&p);
        assert!(
            pair.to_forget.is_empty(),
            "a superseded fact and the fact that replaced it are near-identical by \
             construction; collapsing them keeps whichever carries more amplitude — \
             usually the older, more-accessed one, which is the one no longer true"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lowest_value_cap_bounds_to_max_total() {
        let dir = temp_dir("cap");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        for i in 0..5 {
            sys.remember(&format!("memory number {i}")).unwrap();
        }
        assert_eq!(sys.stats().total_memories, 5);
        // Overflow = total - cap (lowest effective-strength, non-pinned).
        assert_eq!(sys.lowest_value_overflow_ids(3).len(), 2, "5 memories, cap 3 → 2 over");
        assert_eq!(sys.lowest_value_overflow_ids(5).len(), 0, "at cap → nothing over");
        assert_eq!(sys.lowest_value_overflow_ids(10).len(), 0, "under cap → nothing over");
        assert_eq!(sys.lowest_value_overflow_ids(0).len(), 5, "cap 0 (none pinned) → all evictable");
        // Applying the cap actually bounds the field.
        let ids = sys.lowest_value_overflow_ids(2);
        let n = sys.triage_forget(&ids).unwrap();
        assert_eq!(n, 3);
        assert_eq!(sys.stats().total_memories, 2, "field hard-bounded to max_total");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reactivation_promotes_short_term() {
        // ADR-0036 replay-gated promotion: a ShortTerm memory recalled enough
        // times graduates to LongTerm via promote_strengthened_short_term, with
        // NO amplitude growth (empty before-snapshot) — the reactivation gate
        // alone drives it. Exercises the full chain: recall → record_retrieval
        // → promote reads retrieval_count.
        let dir = temp_dir("reactpromote");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        let id = sys.remember("a memory worth recalling often").unwrap();

        // Force ShortTerm (remember defaults to LongTerm in-lib).
        {
            let hrm = sys
                .engine
                .store
                .as_any_mut()
                .downcast_mut::<crate::hrm_store::HrmStore>()
                .unwrap();
            assert!(hrm.set_tier(&id, crate::medium::types::Tier::ShortTerm));
        }

        // Recall it KANNAKA_PROMOTE_HITS (default 3) times — each bumps
        // retrieval_count via the production recall path.
        for _ in 0..3 {
            let hits = sys.recall("a memory worth recalling often", 5).unwrap();
            assert!(hits.iter().any(|r| r.id == id), "recall should return the memory");
        }

        // Empty before-snapshot → only the reactivation gate can promote.
        let promoted = sys.promote_strengthened_short_term(&std::collections::HashMap::new());
        assert!(promoted >= 1, "reactivated short-term memory should be promoted");

        let mems = sys.engine.store.all_memories().unwrap();
        let m = mems.iter().find(|m| m.id == id).unwrap();
        assert_eq!(m.tier, crate::medium::types::Tier::LongTerm);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn assess_returns_valid_state() {
        let dir = temp_dir("assess");
        let sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        let state = sys.assess();
        assert_eq!(state.total_memories, 0);
        // Dormant with no memories
        assert!(matches!(state.consciousness_level, ConsciousnessLevel::Dormant));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stats_returns_correct_counts() {
        let dir = temp_dir("stats");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        sys.remember("alpha").unwrap();
        sys.remember("beta").unwrap();
        sys.remember("gamma").unwrap();
        let stats = sys.stats();
        assert_eq!(stats.total_memories, 3);
        // #695: below the 10-memory evidence floor the bridge caps the level
        // at Stirring (wire name "awakening") regardless of how high the
        // eigendecomp Φ lands on a tiny corpus, so 3 memories can only ever
        // report the two lowest bands. (The old whitelist also included
        // "lucid", which has never been a wire name on the six-level scale.)
        let valid = ["dormant", "awakening"];
        assert!(
            valid.contains(&stats.consciousness_level.as_str()),
            "unexpected consciousness_level: {}",
            stats.consciousness_level
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_and_reload() {
        // TODO(chiral): Legacy save/reload via DiskStore removed.
        // Persistence now handled by HrmStore + ChiralMedium.
        // This test verifies that save() doesn't panic with TestMedium.
        let dir = temp_dir("reload");
        {
            let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
            sys.remember("persistent memory").unwrap();
            sys.save().unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn geometry_integration_memory_gets_classified() {
        let dir = temp_dir("geometry_classify");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        
        // Store memories that should get different consciousness differentiation classifications
        let skill_id = sys.remember("how to code a function build").unwrap(); // skill
        let social_id = sys.remember("nick told me about the meeting").unwrap(); // social (no emotion words)
        let knowledge_id = sys.remember("the capital of france").unwrap();     // knowledge
        let experience_id = sys.remember("I saw a beautiful sunset today").unwrap(); // experience
        let emotion_id = sys.remember("I feel excited about this").unwrap();   // emotion
        
        // Check that memories have geometry
        let skill_mem = sys.engine.get_memory(&skill_id).unwrap().unwrap();
        let social_mem = sys.engine.get_memory(&social_id).unwrap().unwrap();
        let knowledge_mem = sys.engine.get_memory(&knowledge_id).unwrap().unwrap();
        let experience_mem = sys.engine.get_memory(&experience_id).unwrap().unwrap();
        let emotion_mem = sys.engine.get_memory(&emotion_id).unwrap().unwrap();
        
        // HRM-native absorb path stores memories but doesn't populate legacy fields
        // (geometry, xi_signature). Verify memories exist and have content.
        assert!(skill_mem.content.contains("code"), "Skill memory content: {}", skill_mem.content);
        assert!(social_mem.content.contains("meeting"), "Social memory content: {}", social_mem.content);
        assert!(knowledge_mem.content.contains("france"), "Knowledge memory content: {}", knowledge_mem.content);
        assert!(experience_mem.content.contains("sunset"), "Experience memory content: {}", experience_mem.content);
        assert!(emotion_mem.content.contains("excited"), "Emotion memory content: {}", emotion_mem.content);
        
        // All memories should have amplitude > 0 (they're freshly stored)
        assert!(skill_mem.amplitude > 0.0);
        assert!(social_mem.amplitude > 0.0);
        assert!(knowledge_mem.amplitude > 0.0);
        assert!(experience_mem.amplitude > 0.0);
        assert!(emotion_mem.amplitude > 0.0);
        
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── search (literal text) ──────────────────────────────────────────
    // Distinct from recall: read-only, no embedding/resonance/observation.

    #[test]
    fn search_exact_substring_outranks_token_match() {
        let dir = temp_dir("search_exact");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        sys.remember("the ghost frequency hums").unwrap();          // exact
        sys.remember("a ghost passed over the wide frequency").unwrap(); // tokens
        sys.remember("entirely unrelated string about cats").unwrap();
        let results = sys.search("ghost frequency", 10).unwrap();
        assert!(results.len() >= 2, "expected ≥2 hits, got {}", results.len());
        assert_eq!(results[0].match_type, "exact");
        assert_eq!(results[1].match_type, "tokens");
        assert!(results[0].score > results[1].score);
        // No matches → not in result set.
        assert!(!results.iter().any(|r| r.content.contains("cats")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_is_case_insensitive() {
        let dir = temp_dir("search_case");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        sys.remember("Ghost Frequency in mixed Case").unwrap();
        let r1 = sys.search("ghost frequency", 5).unwrap();
        let r2 = sys.search("GHOST FREQUENCY", 5).unwrap();
        assert_eq!(r1.len(), r2.len());
        assert_eq!(r1.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_empty_query_returns_empty() {
        let dir = temp_dir("search_empty");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        sys.remember("some content").unwrap();
        assert!(sys.search("", 10).unwrap().is_empty());
        assert!(sys.search("   ", 10).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_is_read_only() {
        // Issue #83 regression: pre-fix, `search` routed through `recall`
        // → `resonate_query` → `apply_observation`, mutating wavefront
        // strengths even though the user issued a "read" command. After
        // the refactor, search() doesn't touch the medium at all.
        let dir = temp_dir("search_readonly");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        sys.remember("first memory about ghosts").unwrap();
        sys.remember("second memory unrelated").unwrap();

        // Capture wavefront energies before searching.
        let before: Vec<f32> = sys.engine.store.all_memories().unwrap()
            .iter().map(|m| m.amplitude).collect();

        for _ in 0..5 {
            let _ = sys.search("ghosts", 5).unwrap();
        }

        let after: Vec<f32> = sys.engine.store.all_memories().unwrap()
            .iter().map(|m| m.amplitude).collect();
        assert_eq!(before, after, "search() must not modify wavefront state");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn assess_num_clusters_matches_observe_num_clusters() {
        // Refactor #2 regression. Pre-fix, bridge::assess computed a Kuramoto
        // cluster set, used it for integration / differentiation, then
        // RETURNED a different count (eigendecomp) — so kannaka observe (A)
        // and kannaka status (B-via-assess) disagreed on the same HRM.
        // After the refactor, assess() returns the count it actually
        // computed and writes it back into the cache.
        use crate::observe::MemoryIntrospector;
        use crate::bridge::ConsciousnessBridge;
        use crate::kuramoto::KuramotoSync;

        let dir = temp_dir("assess_unify");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        // Seed enough content for at least one Kuramoto cluster to form.
        let bag = [
            "the lake at sunrise was unusually still",
            "the lake at sunrise glittered orange and pink",
            "the lake at sunrise reflected a flock of geese",
            "the lake at sunrise smelled of pine and cold water",
            "an unrelated kitchen story about chopping garlic",
        ];
        for s in &bag {
            let _ = sys.remember(s);
        }
        let bridge = ConsciousnessBridge::default();
        let state = bridge.assess(&mut sys.engine);
        let kuramoto = KuramotoSync::default();
        let report = MemoryIntrospector::cluster_report(&sys.engine, &kuramoto);
        assert_eq!(
            state.num_clusters, report.num_clusters,
            "assess.num_clusters ({}) must match cluster_report.num_clusters ({})",
            state.num_clusters, report.num_clusters,
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recall_falls_through_on_fresh_hrm_no_sidecar() {
        // Refactor #4 regression: cluster prefilter must NOT break recall
        // on a fresh HRM that has no .clusters.json sidecar yet (bridge::assess
        // hasn't run). The helper returns None, the existing full-medium
        // scan fires, recall keeps working.
        let dir = temp_dir("prefilter_fresh");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        sys.remember("the quick brown fox jumps over the lazy dog").unwrap();
        sys.remember("the rain in spain falls mainly on the plain").unwrap();
        let results = sys.recall("quick brown fox", 5).unwrap();
        assert!(!results.is_empty(), "recall should work even with no clusters sidecar");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn geometry_integration_stats_include_geometric_data() {
        let dir = temp_dir("geometry_stats");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        
        // Store memories with different consciousness differentiation categories
        sys.remember("how to code a function").unwrap();  // skill
        sys.remember("nick said he was happy").unwrap();   // social
        sys.remember("the capital of france is paris").unwrap(); // knowledge
        
        let stats = sys.stats();
        // HRM-native path doesn't populate legacy geometry, so geometric_classes may be 0.
        // (It's unsigned, so `>= 0` is vacuous — just confirm the field is accessible.)
        let _ = stats.geometric_classes;
        // Triality coverage may also be 0 in HRM mode
        assert!(stats.triality_coverage.len() == 3);
        
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── #618 a lite dream must reach the swarm like a deep one ─────────

    /// The restructure that let `dream_lite` publish its report moved the
    /// `DreamReport` construction earlier in the function. This pins that the
    /// returned report is still correct — the one behaviour a reader of the
    /// diff would want proven.
    #[test]
    fn dream_lite_still_returns_a_coherent_report() {
        let dir = temp_dir("dreamlite");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        sys.auto_save = false;

        let report = sys.dream_lite().expect("lite dream should succeed");
        assert_eq!(report.cycles, 1, "a lite pass is one cycle");
        assert_eq!(report.new_connections, 0);
        assert!(!report.consciousness_before.is_empty());
        assert!(!report.consciousness_after.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Parity with the deep path. Publishing itself needs a broker and an
    /// agent id (both hooks early-return without `KANNAKA_AGENT_ID`), so this
    /// asserts on the source: `dream_lite` must invoke the same three
    /// constellation hooks `dream` does. Without it, the two paths can drift
    /// apart again silently — which is exactly how this bug arose.
    #[test]
    fn dream_lite_invokes_the_same_swarm_hooks_as_deep() {
        let src = include_str!("openclaw.rs");
        let start = src
            .find("pub fn dream_lite(")
            .expect("dream_lite not found");
        let end = src[start..]
            .find("
    /// Consciousness level assessment.")
            .map(|i| start + i)
            .expect("end of dream_lite not found");
        let body = &src[start..end];

        for hook in [
            "self.post_dream_swarm_sync();",
            "self.publish_dream_to_nats(",
            "self.publish_consciousness_to_nats(",
        ] {
            assert!(
                body.contains(hook),
                "dream_lite no longer calls {hook} — a lite dream would stop                  reaching the constellation (#618)"
            );
        }
    }


    // -----------------------------------------------------------------------
    // Review fixes
    // -----------------------------------------------------------------------

    use crate::medium::types::Tier;

    fn set_tier(sys: &mut KannakaMemorySystem, id: &Uuid, tier: Tier) {
        let hrm = sys
            .engine
            .store
            .as_any_mut()
            .downcast_mut::<crate::hrm_store::HrmStore>()
            .expect("HrmStore");
        assert!(hrm.set_tier(id, tier), "set_tier on a known id");
    }

    /// ADR-0031: Pinned is never evicted and never demoted. A collapse that
    /// deleted the Pinned row and left an unpinned keeper did both at once.
    ///
    /// The keeper rule prefers the highest tier, so the Pinned row is the
    /// survivor rather than the casualty — the row itself, not just the fact.
    #[test]
    fn collapse_never_deletes_a_pinned_duplicate_and_never_drops_the_pin() {
        let dir = temp_dir("collapse_pinned");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        // Ships dark: the write-path gate is off unless asked for.
        sys.set_reinforce_on_repeat(true);

        let older = sys.remember_forcing_new(FACT, "semantic", 0.4).unwrap();
        let newer = sys.remember_forcing_new(FACT, "semantic", 0.4).unwrap();
        // Pin the NEWER one: the measured failure pinned the row that the
        // oldest-wins rule would have deleted.
        set_tier(&mut sys, &newer, Tier::Pinned);

        let dry = sys.collapse_exact_duplicates(false).unwrap();
        assert_eq!(dry.groups.len(), 1);
        assert_eq!(
            dry.groups[0].keeper, newer,
            "the Pinned row must be the keeper, not the casualty"
        );
        assert_eq!(dry.groups[0].tier_after, Tier::Pinned);

        let applied = sys.collapse_exact_duplicates(true).unwrap();
        assert_eq!(applied.errors, 0);

        assert!(
            sys.get_memory(&newer).unwrap().is_some(),
            "the Pinned row was deleted — ADR-0031 says it is never evicted"
        );
        assert_eq!(
            sys.get_memory(&newer).unwrap().unwrap().tier,
            Tier::Pinned,
            "the pin was dropped — ADR-0031 says it is never demoted"
        );
        assert!(sys.get_memory(&older).unwrap().is_none(), "the unpinned copy folds");
        // And the write path agrees about which row holds the fact.
        assert_eq!(sys.remember(FACT).unwrap(), newer);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One keeper rule, not two. `find_exact_repeat` and
    /// `collapse_exact_duplicates` must agree on every set, or dedupe keeps one
    /// row while the next `remember` strengthens a different one and the
    /// duplicates are never resolved.
    #[test]
    fn keeper_rule_is_the_same_for_remember_and_dedupe() {
        let dir = temp_dir("collapse_keeper_agree");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();

        let a = sys.remember_forcing_new(FACT, "semantic", 0.4).unwrap();
        let b = sys.remember_forcing_new(FACT, "semantic", 0.4).unwrap();
        let c = sys.remember_forcing_new(FACT, "semantic", 0.4).unwrap();

        // Plain set: both paths pick the same row.
        let dry = sys.collapse_exact_duplicates(false).unwrap();
        assert_eq!(dry.groups[0].keeper, sys.find_exact_repeat(FACT).unwrap());

        // And with the tier tie-break in play: promoting a LATER row must move
        // BOTH choices, together.
        set_tier(&mut sys, &c, Tier::Pinned);
        let dry2 = sys.collapse_exact_duplicates(false).unwrap();
        assert_eq!(dry2.groups[0].keeper, c);
        assert_eq!(
            sys.find_exact_repeat(FACT).unwrap(),
            dry2.groups[0].keeper,
            "the two paths disagreed about the keeper"
        );
        assert!(a != c && b != c);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A repeat must not lift a ShortTerm row out of the decay set.
    ///
    /// `compute_decay_set` selects the WEAKEST half of the ShortTerm
    /// distribution, so raising a ShortTerm row's amplitude makes ADR-0054's
    /// evict path permanently unreachable for it — exactly the class of memory
    /// (`audio:` radio perceptions, cron repeats) that config exists to clear.
    /// A ShortTerm row is eviction-eligible because the operator said so; a
    /// repeat gets the count instead of the energy.
    #[test]
    fn a_repeat_counts_a_shortterm_row_without_making_it_undecayable() {
        let dir = temp_dir("reinforce_shortterm");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        // Ships dark: the write-path gate is off unless asked for.
        sys.set_reinforce_on_repeat(true);

        let id = sys.remember_forcing_new("audio:heard the same jingle", "audio", 0.4).unwrap();
        set_tier(&mut sys, &id, Tier::ShortTerm);
        let before = sys.get_memory(&id).unwrap().unwrap().amplitude;

        for _ in 0..5 {
            sys.remember("audio:heard the same jingle").unwrap();
        }

        let mem = sys.get_memory(&id).unwrap().unwrap();
        assert_eq!(mem.times_seen, 6, "the count still accrues");
        assert_eq!(
            mem.amplitude, before,
            "a ShortTerm row must keep its place in the decay distribution"
        );

        // A LongTerm row in the same store still gains, so this is a tier rule
        // and not reinforcement quietly doing nothing.
        let long = sys.remember_forcing_new("a long-term fact worth keeping", "semantic", 0.4).unwrap();
        let long_before = sys.get_memory(&long).unwrap().unwrap().amplitude;
        sys.remember("a long-term fact worth keeping").unwrap();
        assert!(sys.get_memory(&long).unwrap().unwrap().amplitude > long_before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Forgetting on purpose must survive a repeat.
    ///
    /// An ADR-0037 ghost is a memory the dream let go, kept at amplitude 0 only
    /// so `stage_compact_ghosts` can reap it after its recovery window. Matching
    /// one would revive it AND renew that window, which `stage_prune` warns
    /// "defeats stage_compact_ghosts".
    ///
    /// The fixture keeps a LIVE duplicate alongside the ghost, so the repeat has
    /// somewhere else to land and the test never has to insert a new wavefront.
    /// That matters: `Medium::store` adds interference energy to every similar
    /// wavefront it meets, so inserting an identical memory lifts a ghost's
    /// energy all by itself. That is the medium's own behaviour and predates
    /// this change — the assertions here are on the two things only
    /// reinforcement touches, the sighting count and the recovery window.
    #[test]
    fn a_repeat_does_not_revive_a_ghost_or_renew_its_window() {
        let dir = temp_dir("reinforce_ghost");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        // Ships dark: the write-path gate is off unless asked for.
        sys.set_reinforce_on_repeat(true);

        // The ghost is the OLDER row, so the oldest-wins tie-break would pick it
        // if ghosts were candidates at all.
        let ghost = sys.remember_forcing_new(FACT, "semantic", 0.5).unwrap();
        let live = sys.remember_forcing_new(FACT, "semantic", 0.5).unwrap();

        let ghosted_at = Utc::now() - chrono::Duration::days(30);
        {
            let mem = sys.engine.store.get_mut(&ghost).unwrap().unwrap();
            mem.amplitude = 0.0; // ghost, exactly as stage_prune leaves one
            mem.updated_at = Some(ghosted_at);
            mem.times_seen = 1;
        }
        // The zero has to reach the MEDIUM, not just the cache. `rebuild_cache`
        // reconstructs amplitude from the hemisphere's energy, so an un-flushed
        // ghost un-ghosts itself on the next write — which is why the dream
        // zeroes through `get_mut` and then flushes.
        sys.engine.store.flush().unwrap();
        assert_eq!(
            sys.get_memory(&ghost).unwrap().unwrap().amplitude,
            0.0,
            "fixture precondition: the ghost must be a ghost on disk"
        );

        // A repeat lands on the live row, never the ghost — even though the
        // ghost is older and the tie-break is oldest-wins.
        let hit = sys.remember(FACT).unwrap();
        assert_eq!(hit, live, "a repeat must not select a ghost");

        let g = sys.get_memory(&ghost).unwrap().expect("the ghost is still there");
        assert_eq!(g.times_seen, 1, "the ghost absorbed a sighting it never had");
        assert_eq!(
            g.updated_at,
            Some(ghosted_at),
            "the ghost's recovery window was renewed, which defeats stage_compact_ghosts"
        );
        assert!(
            g.observed_at.is_none(),
            "the ghost was re-stamped as freshly observed"
        );

        // Called directly, reinforce refuses rather than doing it quietly.
        let err = sys.reinforce(&ghost, 0.5).unwrap_err();
        assert!(
            format!("{err}").contains("ghost"),
            "expected a refusal naming the ghost, got: {err}"
        );

        // And a ghost is not a dedupe candidate: with only one live row left
        // there is no duplicate set, so `max(amplitude)` can never resurrect it.
        let report = sys.collapse_exact_duplicates(false).unwrap();
        assert_eq!(report.groups.len(), 0, "a ghost must not form a duplicate set");
        assert_eq!(report.skipped_ghosts, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The description claims a repeat refreshes recency. Make that true of a
    /// field something actually reads and persists.
    ///
    /// `observed_at` means "when this agent observed the fact", is in
    /// `WavefrontMeta`, and is what `temporal_weight` consults. `updated_at` is
    /// neither persisted nor read — and `updated_at != created_at` with
    /// `retrieval_count == 0` is this codebase's GHOST stamp, so writing it onto
    /// healthy rows would file every reinforced memory in `.reactivation.json`
    /// under a signature meaning "ghosted, keep recoverable".
    #[test]
    fn a_repeat_stamps_observed_at_and_leaves_the_ghost_signature_alone() {
        let dir = temp_dir("reinforce_observed");
        let id = {
            let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
            // Ships dark: the write-path gate is off unless asked for.
            sys.set_reinforce_on_repeat(true);
            let id = sys.remember(FACT).unwrap();
            let created = sys.get_memory(&id).unwrap().unwrap().created_at;
            assert!(sys.get_memory(&id).unwrap().unwrap().observed_at.is_none());

            sys.remember(FACT).unwrap();

            let mem = sys.get_memory(&id).unwrap().unwrap();
            assert!(
                mem.observed_at.is_some(),
                "a repeat must stamp the field temporal ranking reads"
            );
            assert!(
                mem.observed_at.unwrap() >= created,
                "observed_at must not go backwards"
            );
            assert_eq!(
                mem.updated_at,
                Some(created),
                "updated_at must stay at created_at: != created_at with \
                 retrieval_count 0 is the ghost stamp"
            );
            sys.save().unwrap();
            id
        };

        // And unlike updated_at, it survives the reload.
        let sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        assert!(
            sys.get_memory(&id).unwrap().unwrap().observed_at.is_some(),
            "observed_at must persist — that is the point of using it"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `kannaka remember "x" --importance 0.95` on something already held must
    /// not silently drop the number. It is honoured as a FLOOR: a repeat may
    /// raise the memory to the asserted importance, never lower it.
    #[test]
    fn a_repeat_honours_a_higher_importance_as_a_floor() {
        let dir = temp_dir("reinforce_importance");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        // Ships dark: the write-path gate is off unless asked for.
        sys.set_reinforce_on_repeat(true);

        let id = sys.remember_with_importance(FACT, 0.2).unwrap();
        assert!((sys.get_memory(&id).unwrap().unwrap().amplitude - 0.2).abs() < 1e-5);

        let o = sys.remember_reporting(FACT, "semantic", 0.95).unwrap();
        assert_eq!(o.id, id);
        assert_eq!(o.kind, RememberOutcomeKind::Reinforced);
        assert!(
            o.amplitude >= 0.95,
            "an explicit raise was dropped: {} < 0.95",
            o.amplitude
        );
        // The reported amplitude is the real one, not the requested importance.
        assert!((o.amplitude - sys.get_memory(&id).unwrap().unwrap().amplitude).abs() < 1e-6);

        // A repeat at LOWER importance never weakens.
        let high = o.amplitude;
        let o2 = sys.remember_reporting(FACT, "semantic", 0.1).unwrap();
        assert!(o2.amplitude >= high, "a low-importance repeat weakened the memory");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // -----------------------------------------------------------------------
    // ADR-0049: facet-decomposed corpora
    // -----------------------------------------------------------------------

    /// Two sentences, each a standalone clause with no leading pronoun and no
    /// binding connective — the shape ADR-0049 decomposition actually splits.
    const COMPOUND: &str = "The grid job wrote the colony-one verdict again. \
                            Rogue publishes that verdict on every scheduled run.";
    /// One clause: decomposition leaves it alone.
    const ATOMIC: &str = "the write lock is advisory only on windows";

    /// Seed `copies` forced duplicates of COMPOUND plus two of ATOMIC, then
    /// decompose in a separate process-shaped step and reload. Returns the
    /// compound ids and how many facets were minted.
    fn seed_decomposed(dir: &PathBuf, copies: usize) -> (Vec<Uuid>, usize) {
        let ids = {
            let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
            let ids = (0..copies)
                .map(|_| sys.remember_forcing_new(COMPOUND, "semantic", 0.4).unwrap())
                .collect::<Vec<_>>();
            for _ in 0..2 {
                sys.remember_forcing_new(ATOMIC, "semantic", 0.4).unwrap();
            }
            sys.save().unwrap();
            ids
        };
        // Reload: the store is now chiral, so the facet flags have somewhere to
        // live. Decompose, flush, drop — mirroring `kannaka facets backfill
        // --apply`, a separate process from the `kannaka dedupe` that follows.
        // (The reload here is not a workaround: it mirrors the two separate
        // processes an operator actually runs. #947 made `backfill_all_facets`
        // rebuild the cache like its siblings, so the minted rows are reachable
        // in-process too.)
        let minted = {
            let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
            let hrm = sys
                .engine
                .store
                .as_any_mut()
                .downcast_mut::<crate::hrm_store::HrmStore>()
                .expect("reloaded store must be an HrmStore");
            assert!(hrm.chiral_medium().is_some(), "fixture must be chiral");
            let stats = hrm.backfill_all_facets(true);
            assert_eq!(
                stats.parents_decomposed, copies,
                "fixture precondition: every compound copy must decompose: {stats:?}"
            );
            assert!(stats.facets_minted >= copies, "{stats:?}");
            sys.engine.store.flush().unwrap();
            stats.facets_minted
        };
        (ids, minted)
    }

    /// `kannaka dedupe` was INERT on a facet-decomposed corpus: every row was
    /// either a facet or a decomposed parent, so it cleaned nothing while
    /// reporting "0 duplicate sets" — which reads as "your store is clean" when
    /// it meant "I cannot see your duplicates". Compound memories are exactly
    /// what ADR-0049 targets and exactly the shape a verdict line takes.
    ///
    /// A folded parent now takes its own facet constellation with it: a
    /// self-contained copy leaves, and the keeper's atoms stay.
    #[test]
    fn collapse_folds_duplicate_decomposed_parents_with_their_facets() {
        let dir = temp_dir("collapse_decomposed");
        let (ids, minted) = seed_decomposed(&dir, 5);
        let per_parent = minted / 5;
        assert!(per_parent >= 1);

        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        // Ships dark: the write-path gate is off unless asked for.
        sys.set_reinforce_on_repeat(true);
        let rows_before = sys.engine.store.count();

        let dry = sys.collapse_exact_duplicates(false).unwrap();
        // The compound set AND the atomic pair.
        assert_eq!(dry.groups.len(), 2, "{:?}", dry.groups.iter().map(|g| &g.preview).collect::<Vec<_>>());
        let compound = dry
            .groups
            .iter()
            .find(|g| g.preview.starts_with("The grid job"))
            .expect("the compound set must be visible now, not silently inert");
        assert_eq!(compound.folded.len(), 4, "four redundant parents");
        assert_eq!(
            compound.folded_facets.len(),
            4 * per_parent,
            "each folded parent brings its own atoms"
        );
        // Facet rows are reported as what they are, not as declined duplicates.
        assert_eq!(dry.facet_rows_not_grouped, minted);

        let applied = sys.collapse_exact_duplicates(true).unwrap();
        assert_eq!(applied.errors, 0);
        assert_eq!(
            sys.engine.store.count(),
            rows_before - (4 + 4 * per_parent) - 1,
            "4 parents + their facets + one atomic copy"
        );

        // Exactly one compound parent survives, with its atoms intact.
        let survivors: Vec<Uuid> = ids
            .iter()
            .copied()
            .filter(|id| sys.get_memory(id).unwrap().is_some())
            .collect();
        assert_eq!(survivors.len(), 1, "one parent survives");
        assert_eq!(survivors[0], applied.groups.iter().find(|g| g.preview.starts_with("The grid job")).unwrap().keeper);
        assert_eq!(
            sys.engine.store.facets_of(&survivors[0]).len(),
            per_parent,
            "the keeper's own atoms must not be collateral"
        );
        assert_eq!(sys.engine.store.facet_row_ids().len(), per_parent);

        // Idempotent, and the write path agrees about the survivor.
        assert_eq!(sys.collapse_exact_duplicates(false).unwrap().groups.len(), 0);
        assert_eq!(sys.remember(COMPOUND).unwrap(), survivors[0]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The mixed set the old code got wrong: one decomposed parent alongside
    /// plain copies. `find_exact_repeat` did not filter protected ids while
    /// `collapse` did, so they picked different keepers, `--apply` left
    /// duplicates behind, and the next `remember` strengthened the wrong row.
    /// The all-decomposed fixture could not catch it because the group vanished
    /// whole.
    #[test]
    fn collapse_and_remember_agree_on_a_mixed_decomposed_and_plain_set() {
        let dir = temp_dir("collapse_mixed");
        let (parents, _) = seed_decomposed(&dir, 1);
        let parent = parents[0];

        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        // Three plain copies of the SAME text, written after the parent.
        let plain: Vec<Uuid> = (0..3)
            .map(|_| sys.remember_forcing_new(COMPOUND, "semantic", 0.4).unwrap())
            .collect();

        let report = sys.collapse_exact_duplicates(true).unwrap();
        let g = report
            .groups
            .iter()
            .find(|g| g.preview.starts_with("The grid job"))
            .expect("a mixed set is still a duplicate set");
        assert_eq!(g.keeper, parent, "the oldest row is the keeper");
        assert_eq!(g.folded.len(), 3, "every plain copy folds");

        for id in &plain {
            assert!(sys.get_memory(id).unwrap().is_none(), "a duplicate was left behind");
        }
        assert!(sys.get_memory(&parent).unwrap().is_some());
        assert_eq!(
            sys.find_exact_repeat(COMPOUND),
            Some(parent),
            "the next repeat must land on the row dedupe kept"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A repeat of a decomposed parent must strengthen its FACETS, not the
    /// parent. Recall ranks on `similarity * energy`, and ADR-0049 names "a
    /// parent can't out-rank its own facets" as a blocker it defuses — so
    /// raising the parent re-creates the smearing the decomposition removed.
    /// The parent still gets the count: it is the statement that was asserted.
    #[test]
    fn a_repeat_of_a_decomposed_parent_strengthens_the_facets_not_the_parent() {
        let dir = temp_dir("reinforce_parent");
        let (parents, _) = seed_decomposed(&dir, 1);
        let parent = parents[0];

        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        // Ships dark: the write-path gate is off unless asked for.
        sys.set_reinforce_on_repeat(true);
        let facets = sys.engine.store.facets_of(&parent);
        assert!(!facets.is_empty(), "fixture precondition: the parent has facets");

        let parent_before = sys.get_memory(&parent).unwrap().unwrap().amplitude;
        let facets_before: Vec<f32> = facets
            .iter()
            .map(|f| sys.get_memory(f).unwrap().unwrap().amplitude)
            .collect();

        let o = sys.remember_reporting(COMPOUND, "semantic", 0.4).unwrap();
        assert_eq!(o.id, parent);
        assert_eq!(o.kind, RememberOutcomeKind::Reinforced);

        assert_eq!(
            sys.get_memory(&parent).unwrap().unwrap().amplitude,
            parent_before,
            "the parent gained energy and can now out-rank its own atoms"
        );
        for (f, before) in facets.iter().zip(facets_before) {
            let m = sys.get_memory(f).unwrap().unwrap();
            assert!(
                m.amplitude > before,
                "facet {f} did not gain: {before} -> {}",
                m.amplitude
            );
            assert_eq!(m.times_seen, 2, "each atom was seen again too");
        }
        assert_eq!(
            sys.get_memory(&parent).unwrap().unwrap().times_seen,
            2,
            "the statement's own count still moves"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }


    // -----------------------------------------------------------------------
    // Finding A (promoted to CONFIRMED): pruning immunity
    // -----------------------------------------------------------------------

    /// A repeat must not buy a memory immunity from pruning.
    ///
    /// `stage_prune` skips dampening entirely for an *established* memory, and
    /// on a node with the belief substrate on that is every memory above
    /// `ESTABLISHED_AMPLITUDE`. `kannaka-memory.service` on O1 sets
    /// `KANNAKA_BELIEF_PHASE=on` and its data dir is prime's own store — the node
    /// backing the public `ask_kannaka`. A verdict-typical 0.4 became 0.8 on ONE
    /// repeat, after which the memory was never dampened, never ghosted and never
    /// compacted. A cron job re-asserting a line made it immortal on its first
    /// run.
    ///
    /// Both branches of the predicate are exercised through the pure function, so
    /// neither depends on process environment.
    #[test]
    fn a_repeat_cannot_cross_the_established_retention_boundary() {
        use crate::consolidation::{
            bounded_by_retention, is_established_protected, ESTABLISHED_AMPLITUDE,
        };

        // Old enough that the age half of the predicate is satisfied, so this test
        // exercises the AMPLITUDE half. The young case is asserted at the end.
        const OLD: f64 = 365.0;
        const YOUNG: f64 = 0.0;

        let below = 0.4_f32;
        // One curve step from a verdict-typical amplitude — the measured 0.4 -> 0.8.
        let mut one_step = below;
        KannakaMemorySystem::apply_reinforcement_curve(&mut one_step);
        assert!(
            one_step > ESTABLISHED_AMPLITUDE,
            "fixture precondition: an unbounded step must cross the line ({one_step})"
        );

        // Protection ON: the repeat stops AT the boundary, which is not protected
        // because the guard tests `>`.
        let capped = bounded_by_retention(below, one_step, true, OLD);
        assert_eq!(capped, ESTABLISHED_AMPLITUDE);
        assert!(
            !is_established_protected(true, capped, OLD),
            "a repeat manufactured pruning immunity"
        );

        // Protection OFF: nothing to buy immunity from, so the full curve applies.
        assert_eq!(bounded_by_retention(below, one_step, false, OLD), one_step);

        // A memory that earned its place the hard way is unrestricted: the cap is
        // about crossing the line, not about living above it.
        let above = 0.9_f32;
        let mut above_step = above;
        KannakaMemorySystem::apply_reinforcement_curve(&mut above_step);
        assert_eq!(bounded_by_retention(above, above_step, true, OLD), above_step);

        // And it never weakens anything.
        assert_eq!(bounded_by_retention(above, 0.1, true, OLD), above);

        // #950: a memory too young to be established is not protected at ANY
        // amplitude, so there is no boundary for the clamp to defend and the full
        // curve applies. This is the half that was missing: amplitude alone said
        // "established" about a row written seconds ago.
        assert!(
            !is_established_protected(true, 1.9, YOUNG),
            "a brand-new memory at near-ceiling amplitude must not count as established"
        );
        assert_eq!(
            bounded_by_retention(below, one_step, true, YOUNG),
            one_step,
            "nothing to protect yet, so nothing to clamp"
        );
        // And the day it IS old enough, the clamp is live again — so age delays the
        // protection rather than granting a permanent exemption from the bound.
        assert_eq!(
            bounded_by_retention(below, one_step, true, OLD),
            ESTABLISHED_AMPLITUDE
        );
    }

    /// The same thing end to end, through `remember`, with the protection forced
    /// on in-process rather than by environment.
    #[test]
    fn many_repeats_never_make_a_memory_unprunable_on_a_protected_node() {
        use crate::consolidation::{is_established_protected, ESTABLISHED_AMPLITUDE};

        let dir = temp_dir("reinforce_immunity");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        // Ships dark: the write-path gate is off unless asked for.
        sys.set_reinforce_on_repeat(true);
        // Exactly what O1 runs, without touching the environment other tests share.
        sys.consolidation.protect_established = true;

        let id = sys.remember_with_importance(FACT, 0.4).unwrap();
        // Old enough for protection to be reachable at all, so this test is about
        // whether a REPEAT can buy it rather than about the row being too young.
        backdate(&mut sys, &id, 400);
        let age = crate::consolidation::age_days(sys.get_memory(&id).unwrap().unwrap().created_at);
        assert!(age > 365.0, "fixture: the row must be old enough to be protectable");
        for n in 1..=20 {
            sys.remember(FACT).unwrap();
            let a = sys.get_memory(&id).unwrap().unwrap().amplitude;
            assert!(
                !is_established_protected(true, a, age),
                "repeat {n} bought pruning immunity: amplitude {a}"
            );
            assert!(a <= ESTABLISHED_AMPLITUDE, "repeat {n}: {a}");
        }
        // The count still accrues in full — the salience signal is unharmed, only
        // the retention side effect is refused.
        assert_eq!(sys.get_memory(&id).unwrap().unwrap().times_seen, 21);

        // An explicit `--importance` cannot buy it either: a repeat is a repeat.
        let o = sys.remember_reporting(FACT, "semantic", 0.99).unwrap();
        assert!(
            !is_established_protected(true, o.amplitude, age),
            "--importance on a repeat bought immunity: {}",
            o.amplitude
        );
        // And the refusal is REPORTED, not swallowed: a repeat that declines to
        // strengthen must not look like a write that failed.
        assert!(
            o.clamped_by_retention,
            "the boundary bit but the outcome did not say so"
        );

        // A store with no protection reports no clamp, so the flag tracks the
        // rule rather than being stuck on.
        let free_dir = temp_dir("reinforce_unclamped");
        let mut free = KannakaMemorySystem::init(free_dir.clone()).unwrap();
        // Ships dark: the write-path gate is off unless asked for.
        free.set_reinforce_on_repeat(true);
        assert!(
            !free.established_protection_active(),
            "precondition: this environment must have belief phase OFF"
        );
        free.remember_with_importance(FACT, 0.4).unwrap();
        let unclamped = free.remember_reporting(FACT, "semantic", 0.4).unwrap();
        assert!(!unclamped.clamped_by_retention);
        assert!(
            unclamped.amplitude > ESTABLISHED_AMPLITUDE,
            "with nothing to protect, the full curve applies: {}",
            unclamped.amplitude
        );
        let _ = std::fs::remove_dir_all(&free_dir);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The collapse is a replay of the repeats that should have happened, so it
    /// obeys the same boundary: folding duplicates into a keeper that sits below
    /// the established line must not push it over.
    ///
    /// Its own store, because the sibling test's keeper legitimately ends up
    /// ABOVE the line by a route that has nothing to do with reinforcement —
    /// `Medium::store` adds interference energy to every similar wavefront it
    /// meets, so inserting a duplicate lifts its neighbours. Asserting the
    /// boundary there would have been vacuous, and the precondition below exists
    /// so this one cannot become vacuous the same way.
    #[test]
    fn a_collapse_does_not_push_its_keeper_over_the_established_boundary() {
        use crate::consolidation::is_established_protected;

        let dir = temp_dir("collapse_immunity");
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        sys.consolidation.protect_established = true;

        // Low importance and only two copies: enough to form a duplicate set,
        // little enough that the interference between them leaves the keeper
        // below the line. Three copies at 0.4 already crosses it on their own.
        for _ in 0..2 {
            sys.remember_forcing_new(FACT, "semantic", 0.15).unwrap();
        }
        let keeper = sys.find_exact_repeat(FACT).unwrap();
        // Backdated so the #950 age half is satisfied and this test is about the
        // AMPLITUDE boundary. Without it the keeper is seconds old, nothing can be
        // protected at any amplitude, and every assertion below passes vacuously.
        backdate(&mut sys, &keeper, 400);
        let keeper_age =
            crate::consolidation::age_days(sys.get_memory(&keeper).unwrap().unwrap().created_at);
        assert!(keeper_age > 365.0, "fixture: the keeper must be old enough to be protectable");
        let keeper_before = sys.get_memory(&keeper).unwrap().unwrap().amplitude;
        assert!(
            !is_established_protected(true, keeper_before, keeper_age),
            "precondition: the keeper must start BELOW the line, else this proves \
             nothing — it was {keeper_before}"
        );

        let dry = sys.collapse_exact_duplicates(false).unwrap();
        assert_eq!(dry.groups.len(), 1);
        assert!(
            !is_established_protected(true, dry.groups[0].amplitude_after, keeper_age),
            "the dry run promised an amplitude that buys immunity: {}",
            dry.groups[0].amplitude_after
        );

        let applied = sys.collapse_exact_duplicates(true).unwrap();
        assert_eq!(applied.errors, 0);
        let after = sys.get_memory(&keeper).unwrap().unwrap().amplitude;
        assert!(
            !is_established_protected(true, after, keeper_age),
            "the apply bought immunity: {after}"
        );
        // And the dry run promised exactly what the apply delivered.
        assert!(
            (applied.groups[0].amplitude_after - after).abs() < 1e-6,
            "dry run said {} but apply produced {after}",
            applied.groups[0].amplitude_after
        );
        let _ = std::fs::remove_dir_all(&dir);
    }


    /// The property that prevents a half-hashed corpus: with no fallback, an
    /// unreachable embedder is an ERROR, not a quiet pseudo-embedding. If this
    /// ever returns Ok, `recompute_encoding` can silently write hash vectors
    /// over part of a store and nothing downstream can tell.
    #[test]
    fn strict_pipeline_errors_when_the_embedder_is_unreachable() {
        // Port 1 is reserved and nothing listens on it.
        let pipeline = make_strict_pipeline(
            "http://127.0.0.1:1".to_string(),
            "all-minilm".to_string(),
            384,
        )
        .expect("384 matches the codebook input dim");

        let out = pipeline.encode_text("a memory about resonance and standing waves");
        assert!(
            out.is_err(),
            "a dead embedder must fail the encode; returning Ok here means the              re-encode path can hash-rewrite a corpus while reporting success"
        );
    }

    /// `EncodingPipeline::new` asserts on a dim mismatch. A panic from inside a
    /// one-shot tool partway through a corpus is a bad way to learn this, so the
    /// strict constructor reports it instead.
    #[test]
    fn strict_pipeline_rejects_a_dim_the_codebook_cannot_take() {
        // `EncodingPipeline` is not Debug, so unwrap_err/expect_err cannot format
        // the Ok side; match rather than derive Debug just for a test.
        let err = match make_strict_pipeline(
            "http://127.0.0.1:1".to_string(),
            "mxbai-embed-large".to_string(),
            1024,
        ) {
            Ok(_) => panic!("1024 must not be accepted against a 384 codebook input dim"),
            Err(e) => e,
        };
        assert!(err.contains("1024") && err.contains("384"), "error names both dims: {err}");
    }

    // -----------------------------------------------------------------------
    // #1005: the intuition channel reaches RecallResult
    // -----------------------------------------------------------------------

    /// `medium::chiral::recall` marks a right-hemisphere hit with no
    /// left-hemisphere partner as an intuition, and `recall` used to drop that
    /// flag on the floor at `resonate_query` and hardcode `false`.
    ///
    /// Every hit's flag is checked against the chiral medium's own answer for
    /// the same query, and the fixture must hold BOTH channels in the top k —
    /// so hardcoding `true` fails exactly as hardcoding `false` did.
    #[test]
    fn recall_surfaces_the_chiral_intuition_flag() {
        let dir = temp_dir("intuition_flag");
        {
            let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
            // Distinct subjects, so right-hemisphere resonance actually ranks
            // them. Near-identical rows all saturate to the same strength, the
            // stable sort then keeps the left-paired rows first, and no
            // intuition ever reaches the top k — a fixture that could not tell
            // a fixed bug from a broken one.
            const SUBJECTS: [&str; 8] = [
                "ferry", "orchard", "glacier", "violin", "compiler", "lantern", "falcon", "quarry",
            ];
            const DEEDS: [&str; 5] = [
                "crossed the bay at dawn",
                "was repaired in winter",
                "appeared in the census",
                "burned during the storm",
                "was sold to a collector",
            ];
            for (i, subject) in SUBJECTS.iter().enumerate() {
                for (j, deed) in DEEDS.iter().enumerate() {
                    sys.remember_forcing_new(
                        &format!("the {subject} {deed} (record {})", i * DEEDS.len() + j),
                        "semantic",
                        0.5,
                    )
                    .unwrap();
                }
            }
            sys.save().unwrap();
        }
        // Reload: a saved store comes back chiral, which is the only path that
        // computes the channel at all.
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        const QUERY: &str = "the falcon burned during the storm";
        const K: usize = 24;
        // Ground truth straight from the chiral medium (read-only, so it does
        // not perturb the recall below). `init` builds the store's pipeline
        // and the engine's from the same `make_pipeline`, so both encode the
        // query identically.
        let expected: std::collections::HashMap<Uuid, bool> = {
            let hrm = sys
                .engine
                .store
                .as_any_mut()
                .downcast_mut::<crate::hrm_store::HrmStore>()
                .expect("store must be an HrmStore");
            hrm.chiral_medium()
                .expect("fixture must be chiral, or intuition cannot be computed")
                .recall(QUERY, K, &sys.engine.pipeline)
                .unwrap()
                .into_iter()
                .map(|r| (r.id, r.is_intuition))
                .collect()
        };
        let want_true = expected.values().filter(|&&b| b).count();
        assert!(
            want_true > 0 && want_true < expected.len(),
            "fixture must hold both channels in the top {K}: {want_true} of {} are intuitions",
            expected.len()
        );

        let hits = sys.recall(QUERY, K).unwrap();
        assert!(!hits.is_empty(), "recall returned nothing");
        assert!(
            hits.iter().any(|h| h.intuition),
            "no recall hit carried intuition=true out of {} (#1005)",
            hits.len()
        );
        for h in &hits {
            let want = expected.get(&h.id).copied();
            assert_eq!(
                Some(h.intuition),
                want,
                "hit {:?} ({}) carries intuition={} but the chiral medium says {:?}",
                h.id,
                h.content,
                h.intuition,
                want
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── #1057: every write path publishes MemoryRemember ─────────────────

    #[cfg(feature = "nats")]
    mod remember_events_1057 {
        use super::*;
        use crate::remember_events::{self as re, RememberEventSink, RememberLevel};
        use std::sync::{Arc, Mutex};

        type Captured = Arc<Mutex<Vec<(String, serde_json::Value)>>>;

        struct Capture(Captured);
        impl RememberEventSink for Capture {
            fn publish(&mut self, subject: &str, payload: &serde_json::Value) -> Result<(), String> {
                self.0.lock().unwrap().push((subject.to_string(), payload.clone()));
                Ok(())
            }
        }

        struct Failing(Arc<Mutex<usize>>);
        impl RememberEventSink for Failing {
            fn publish(&mut self, _: &str, _: &serde_json::Value) -> Result<(), String> {
                *self.0.lock().unwrap() += 1;
                Err("broker down".into())
            }
        }

        fn system(name: &str) -> (KannakaMemorySystem, PathBuf, Captured) {
            let dir = temp_dir(name);
            let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
            sys.set_agent_id("agent-under-test".into());
            // Independent of whatever KANNAKA_EVENTS_REMEMBER the test env has.
            sys.set_remember_level(None);
            let cap: Captured = Arc::default();
            sys.set_remember_sink(Box::new(Capture(cap.clone())));
            (sys, dir, cap)
        }

        fn events(cap: &Captured) -> Vec<serde_json::Value> {
            cap.lock().unwrap().iter().map(|(_, p)| p.clone()).collect()
        }

        #[test]
        fn a_plain_remember_publishes_one_ids_event() {
            let (mut sys, dir, cap) = system("re_plain");
            let id = sys.remember("the heron stands in the shallows").unwrap();
            let got = cap.lock().unwrap().clone();
            assert_eq!(got.len(), 1, "exactly one event per new memory: {got:?}");
            let (subject, p) = &got[0];
            assert_eq!(subject, "KANNAKA.events.memory.agent-under-test.remember");
            assert_eq!(p["memory_id"], id.to_string());
            assert_eq!(p["via"], re::VIA_API);
            assert!(p.get("content").is_none(), "the default is ids: {p}");
            assert!(p.get("content_sha256").is_none(), "no hash of the text at ids: {p}");
            // A later save with nothing new publishes nothing.
            sys.save().unwrap();
            assert_eq!(cap.lock().unwrap().len(), 1);
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn each_origin_sets_via() {
            let (mut sys, dir, cap) = system("re_via");
            sys.with_write_origin(re::VIA_AGENT, |s| s.remember("agent wrote this")).unwrap();
            sys.with_write_origin(re::VIA_CHAT, |s| s.remember("chat wrote this")).unwrap();
            sys.with_write_origin(re::VIA_ABSORB, |s| {
                s.remember_reporting("peer exemplar", "swarm:peer", 0.4)
            })
            .unwrap();
            sys.with_write_origin(re::VIA_SEED, |s| s.remember_with_category("seed", "seed", 0.5))
                .unwrap();
            // Raw store insert (swarm sync / import): journaled by the store,
            // announced by the next save.
            let mem = crate::memory::HyperMemory::new(
                sys.engine.store.all_memories().unwrap()[0].vector.clone(),
                "synced from a peer".into(),
            );
            let synced = sys.with_write_origin(re::VIA_SYNC, |s| s.engine.store.insert(mem)).unwrap();
            sys.set_write_origin(re::VIA_IMPORT);
            let imported = crate::memory::HyperMemory::new(
                sys.engine.store.all_memories().unwrap()[0].vector.clone(),
                "imported row".into(),
            );
            let imported_id = sys.engine.store.insert(imported).unwrap();
            sys.save().unwrap();
            let h = sys.hallucinate("a dreamt bridge", &[]).unwrap();

            let evs = events(&cap);
            let via_of = |id: &Uuid| {
                evs.iter()
                    .find(|p| p["memory_id"] == id.to_string())
                    .map(|p| p["via"].as_str().unwrap().to_string())
            };
            let vias: Vec<&str> = evs.iter().map(|p| p["via"].as_str().unwrap()).collect();
            for want in [re::VIA_AGENT, re::VIA_CHAT, re::VIA_ABSORB, re::VIA_SEED] {
                assert!(vias.contains(&want), "missing via={want} in {vias:?}");
            }
            assert_eq!(via_of(&synced).as_deref(), Some(re::VIA_SYNC));
            assert_eq!(via_of(&imported_id).as_deref(), Some(re::VIA_IMPORT));
            assert_eq!(via_of(&h).as_deref(), Some(re::VIA_HALLUCINATE));
            assert_eq!(evs.len(), 7, "one event per new memory: {vias:?}");
            let _ = std::fs::remove_dir_all(&dir);
        }

        /// The `kannaka remember` flow: auto-save off, stamp modality, one
        /// explicit save. One event, with content (CLI default) and the stamped
        /// modality — the CLI no longer publishes its own copy.
        #[test]
        fn cli_flow_publishes_once_by_id_with_stamped_modality() {
            let (mut sys, dir, cap) = system("re_cli");
            sys.set_write_origin(re::VIA_CLI);
            sys.set_auto_save(false);
            let id = sys.remember_with_importance("ship the release on friday", 0.8).unwrap();
            assert!(cap.lock().unwrap().is_empty(), "nothing before the save");
            if let Some(hrm) = sys
                .engine
                .store
                .as_any_mut()
                .downcast_mut::<crate::hrm_store::HrmStore>()
            {
                hrm.set_modality(&id, crate::medium::types::Modality::Audio);
            }
            sys.save().unwrap();
            sys.save().unwrap();
            let evs = events(&cap);
            assert_eq!(evs.len(), 1, "no double publish: {evs:?}");
            assert_eq!(evs[0]["via"], "cli");
            assert!(evs[0].get("content").is_none(), "the CLI default is ids too: {}", evs[0]);
            assert!(evs[0].get("content_sha256").is_none(), "{}", evs[0]);
            assert!(!evs[0].to_string().contains("friday"), "{}", evs[0]);
            assert_eq!(evs[0]["memory_id"], id.to_string());
            assert_eq!(evs[0]["modality"], "audio");
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn configured_levels_apply_to_every_origin() {
            let (mut sys, dir, cap) = system("re_levels");
            sys.set_remember_level(Some(RememberLevel::Content));
            sys.remember("with content").unwrap();
            assert_eq!(events(&cap)[0]["content"], "with content");
            assert_eq!(events(&cap)[0]["content_sha256"], re::content_sha256("with content"));

            sys.set_remember_level(Some(RememberLevel::Off));
            sys.set_write_origin(re::VIA_CLI);
            sys.remember("silenced").unwrap();
            assert_eq!(events(&cap).len(), 1, "off is off, CLI included");
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn a_failing_sink_never_fails_the_write() {
            let dir = temp_dir("re_failing");
            let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
            sys.set_agent_id("a".into());
            sys.set_remember_level(None);
            let tries = Arc::new(Mutex::new(0usize));
            sys.set_remember_sink(Box::new(Failing(tries.clone())));
            let id = sys.remember("still stored").unwrap();
            assert_eq!(*tries.lock().unwrap(), 1);
            assert!(sys.engine.store.get(&id).unwrap().is_some());
            // And it is on disk: a fresh system loads it.
            drop(sys);
            let again = KannakaMemorySystem::init(dir.clone()).unwrap();
            assert!(again.engine.store.get(&id).unwrap().is_some());
            let _ = std::fs::remove_dir_all(&dir);
        }

        /// A node that has not joined the swarm: a CLI remember (default
        /// level `content`) reaches no sink, and re-enabling does not replay
        /// what was written while off.
        #[test]
        fn swarm_publish_off_publishes_nothing() {
            let (mut sys, dir, cap) = system("re_swarm_off");
            assert!(sys.swarm_publish(), "library default is unchanged");
            sys.set_swarm_publish(false);
            sys.set_write_origin(re::VIA_CLI);
            let id = sys.remember("text that must stay on this machine").unwrap();
            sys.save().unwrap();
            assert!(sys.engine.store.get(&id).unwrap().is_some());
            assert!(events(&cap).is_empty(), "{:?}", events(&cap));
            assert!(sys.pending_remember_events().is_empty());
            sys.set_swarm_publish(true);
            sys.save().unwrap();
            assert!(events(&cap).is_empty(), "nothing is replayed");
            let later = sys.remember("written after joining").unwrap();
            sys.save().unwrap();
            let evs = events(&cap);
            assert_eq!(evs.len(), 1, "{evs:?}");
            assert_eq!(evs[0]["memory_id"], later.to_string());
            let _ = std::fs::remove_dir_all(&dir);
        }

        /// The gate is ahead of the dial: with the real sink and a URL
        /// nothing listens on, a gated system never constructs a sink or
        /// opens a transport.
        #[test]
        fn swarm_publish_off_never_dials() {
            let dir = temp_dir("re_swarm_off_dial");
            let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
            sys.set_agent_id("a".into());
            sys.set_remember_level(None);
            sys.set_nats_url("nats://127.0.0.1:1".into());
            sys.set_swarm_publish(false);
            sys.set_write_origin(re::VIA_CLI);
            sys.remember("never leaves").unwrap();
            sys.save().unwrap();
            assert!(sys.nats_sink.is_none(), "no sink was even constructed");
            assert!(sys.event_transport().is_none());
            assert!(sys.nats_sink.is_none(), "event_transport must not dial either");
            let _ = std::fs::remove_dir_all(&dir);
        }

        /// The real sink against a port nothing listens on: the connect is
        /// refused, the write succeeds, and the retry window stops a second dial.
        #[test]
        fn nats_down_does_not_fail_the_write() {
            let dir = temp_dir("re_nats_down");
            let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
            sys.set_agent_id("a".into());
            sys.set_remember_level(None);
            sys.set_nats_url("nats://127.0.0.1:1".into());
            let a = sys.remember("first while down").unwrap();
            // The property is that the SECOND write does not pay a connect
            // timeout: the first dial was refused and the retry window must
            // stop another. So time that call alone (#1085): bounding the whole
            // test, first write included, measured store work under load and
            // tripped on a loaded aarch64 box (87 concurrent tests) while the
            // test passed alone. 10 s is two DEFAULT_IO_TIMEOUTs, the cost a
            // second dial would show.
            let second = std::time::Instant::now();
            let b = sys.remember("second while down").unwrap();
            let second_took = second.elapsed();
            assert!(sys.engine.store.get(&a).unwrap().is_some());
            assert!(sys.engine.store.get(&b).unwrap().is_some());
            assert!(sys.event_transport().is_none());
            assert!(
                second_took < std::time::Duration::from_secs(10),
                "second write took {second_took:?}: the retry window did not stop a dial"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }

        /// #1156: the digest commits to exactly the rows the remember
        /// publisher can announce. Facets and `__consolidation*` rows sit in
        /// the store but never get an event, so the digest must leave them
        /// out too or it can never balance against the log.
        #[test]
        fn digest_counts_exactly_the_announced_rows() {
            let _on = crate::facet::decompose_for_test(true);
            let (mut sys, dir, cap) = system("re_digest_b1");
            const COMPOUND: &str = "The harbor beacon channel moved to twentyseven last spring.                 The lighthouse keeper still logs every crossing by hand.                 Gulls avoid the eastern pier when the foghorn is running.";
            assert!(crate::facet::decompose(COMPOUND).len() >= 2, "fixture no longer decomposes");
            sys.remember(COMPOUND).unwrap();
            sys.remember("hello harbor").unwrap();
            let summary = crate::memory::HyperMemory::new(
                sys.engine.store.all_memories().unwrap()[0].vector.clone(),
                "__consolidation_summary_L1 harbor".into(),
            );
            sys.engine.store.insert(summary).unwrap();
            sys.save().unwrap();
            assert!(
                !sys.engine.store.facet_row_ids().is_empty(),
                "fixture minted no facets"
            );

            let (d, ex, _) = crate::digest::digest_hrm_file(&dir.join("kannaka.hrm")).unwrap();
            let announced: std::collections::BTreeSet<Uuid> = events(&cap)
                .iter()
                .map(|p| p["memory_id"].as_str().unwrap().parse().unwrap())
                .collect();
            let committed: std::collections::BTreeSet<Uuid> = d.ids().into_iter().collect();
            assert_eq!(committed, announced, "digest set != announced set (excluded {ex:?})");
            assert_eq!(d.count, 2);
            assert!(ex.facets >= 2 && ex.bookkeeping == 1, "{ex:?}");
            let _ = std::fs::remove_dir_all(&dir);
        }

        /// #1181: a dream's layer-summary row never takes a recall slot, and
        /// its absence does not shorten the answer.
        #[test]
        fn recall_never_returns_a_consolidation_summary_row() {
            let (mut sys, dir, _cap) = system("recall_hides_summary");
            sys.remember("hello harbor").unwrap();
            sys.remember("the lamp never went out").unwrap();
            let summary = crate::memory::HyperMemory::new(
                sys.engine.store.all_memories().unwrap()[0].vector.clone(),
                "__consolidation_summary_layer_0".into(),
            );
            sys.engine.store.insert(summary).unwrap();
            let out = sys.recall_split("hello harbor", 2).unwrap();
            assert_eq!(out.evidence.len(), 2, "a hidden row shortened the answer");
            for r in out.evidence.iter().chain(out.dreams.iter()) {
                assert!(!r.content.starts_with("__consolidation"), "bookkeeping row surfaced: {}", r.content);
            }
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn no_agent_id_publishes_nothing() {
            let dir = temp_dir("re_noagent");
            let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
            sys.set_agent_id(String::new());
            let cap: Captured = Arc::default();
            sys.set_remember_sink(Box::new(Capture(cap.clone())));
            sys.remember("anonymous").unwrap();
            assert!(cap.lock().unwrap().is_empty());
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn readonly_store_publishes_nothing() {
            let (mut sys, dir, cap) = system("re_readonly");
            if let Some(hrm) = sys
                .engine
                .store
                .as_any_mut()
                .downcast_mut::<crate::hrm_store::HrmStore>()
            {
                hrm.set_readonly(true);
            }
            sys.remember("never persisted").unwrap();
            assert!(cap.lock().unwrap().is_empty());
            let _ = std::fs::remove_dir_all(&dir);
        }

        /// A dream announces the rows it leaves behind as `via = "dream"`,
        /// once each, every one resolving to a stored memory — and the
        /// pre-dream writes keep their own origin. Prints the per-dream count
        /// so the volume is visible in test output.
        #[test]
        fn dream_rows_are_announced_once_as_dream() {
            let (mut sys, dir, cap) = system("re_dream");
            for i in 0..40 {
                sys.remember(&format!("the tide pool holds creature number {} of cluster {}", i, i % 4))
                    .unwrap();
            }
            let before = events(&cap).len();
            assert_eq!(before, 40);
            let count_before = sys.engine.store.count();
            sys.dream().unwrap();
            sys.dream_lite().unwrap();
            let evs = events(&cap);
            let dream_evs: Vec<&serde_json::Value> = evs[before..].iter().collect();
            eprintln!(
                "[#1057] 40 memories, deep+lite dream: {} remember event(s) (store {} -> {})",
                dream_evs.len(),
                count_before,
                sys.engine.store.count()
            );
            let mut seen = std::collections::HashSet::new();
            for p in &dream_evs {
                assert_eq!(p["via"], re::VIA_DREAM, "{p}");
                assert!(p.get("content").is_none(), "dream default is ids");
                let id: Uuid = p["memory_id"].as_str().unwrap().parse().unwrap();
                assert!(seen.insert(id), "published twice: {id}");
                let mem = sys.engine.store.get(&id).unwrap().expect("transient row announced");
                assert!(!mem.content.starts_with("__consolidation"), "bookkeeping row announced");
            }
            assert!(evs[..before].iter().all(|p| p["via"] == re::VIA_API));
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    // ── #1157: every delete path publishes MemoryForget ──────────────────

    #[cfg(feature = "nats")]
    mod forget_events_1157 {
        use super::*;
        use crate::forget_events::{self as fe, ForgetLevel};
        use crate::remember_events::{self as re, RememberEventSink};
        use std::sync::{Arc, Mutex};

        type Captured = Arc<Mutex<Vec<(String, serde_json::Value)>>>;

        struct Capture(Captured);
        impl RememberEventSink for Capture {
            fn publish(&mut self, subject: &str, payload: &serde_json::Value) -> Result<(), String> {
                self.0.lock().unwrap().push((subject.to_string(), payload.clone()));
                Ok(())
            }
        }

        fn system(name: &str) -> (KannakaMemorySystem, PathBuf, Captured) {
            let dir = temp_dir(name);
            let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
            sys.set_agent_id("agent-under-test".into());
            sys.set_remember_level(None);
            // Independent of whatever KANNAKA_EVENTS_FORGET the test env has.
            sys.set_forget_level(ForgetLevel::Ids);
            let cap: Captured = Arc::default();
            sys.set_remember_sink(Box::new(Capture(cap.clone())));
            (sys, dir, cap)
        }

        fn forgets(cap: &Captured) -> Vec<serde_json::Value> {
            cap.lock()
                .unwrap()
                .iter()
                .filter(|(s, _)| s.ends_with(".forget"))
                .map(|(_, p)| p.clone())
                .collect()
        }

        fn remembers(cap: &Captured) -> Vec<serde_json::Value> {
            cap.lock()
                .unwrap()
                .iter()
                .filter(|(s, _)| s.ends_with(".remember"))
                .map(|(_, p)| p.clone())
                .collect()
        }

        fn id_of(p: &serde_json::Value) -> Uuid {
            p["memory_id"].as_str().unwrap().parse().unwrap()
        }

        /// A node that has not joined the swarm: the delete is counted, no
        /// event reaches any sink, and the outcome line is the quiet one.
        #[test]
        fn swarm_publish_off_publishes_no_forget() {
            let (mut sys, dir, cap) = system("fe_swarm_off");
            let id = sys.remember("the heron stands in the shallows").unwrap();
            sys.save().unwrap();
            cap.lock().unwrap().clear();
            sys.set_swarm_publish(false);
            sys.with_forget_origin(re::VIA_CLI, fe::REASON_OPERATOR, |s| {
                s.forget(&id)?;
                s.save()
            })
            .unwrap();
            assert!(cap.lock().unwrap().is_empty());
            let out = sys.take_forget_outcome();
            assert_eq!((out.announced, out.published, out.not_published), (1, 0, 1));
            assert_eq!(out.reason.as_deref(), Some(fe::REASON_SWARM_NOT_ENABLED));
            assert_eq!(out.summary_line(), "forget event: none (swarm not enabled)");
            let _ = std::fs::remove_dir_all(&dir);
        }

        /// The `kannaka forget` flow: one event after the save, via/reason set,
        /// no merged_into, and the outcome line says it was published.
        #[test]
        fn cli_forget_publishes_one_event_after_the_save() {
            let (mut sys, dir, cap) = system("fe_cli");
            let id = sys.remember("the heron stands in the shallows").unwrap();
            let removed = sys
                .with_forget_origin(re::VIA_CLI, fe::REASON_OPERATOR, |s| {
                    let r = s.forget(&id)?;
                    s.save()?;
                    Ok::<bool, SystemError>(r)
                })
                .unwrap();
            assert!(removed);
            let fs = forgets(&cap);
            assert_eq!(fs.len(), 1, "{fs:?}");
            assert_eq!(cap.lock().unwrap().last().unwrap().0, "KANNAKA.events.memory.agent-under-test.forget");
            assert_eq!(id_of(&fs[0]), id);
            assert_eq!(fs[0]["via"], "cli");
            assert_eq!(fs[0]["reason"], "operator");
            assert!(fs[0].get("merged_into").is_none());
            let out = sys.take_forget_outcome();
            assert_eq!((out.announced, out.published, out.not_published), (1, 1, 0));
            assert_eq!(out.summary_line(), "forget event: published 1");
            // Nothing pending: a later save publishes nothing more.
            sys.save().unwrap();
            assert_eq!(forgets(&cap).len(), 1);
            let _ = std::fs::remove_dir_all(&dir);
        }

        /// A forget without a save (the old CLI flow, saved by Drop) is NOT
        /// announced until a save makes it durable.
        #[test]
        fn nothing_is_announced_before_the_save() {
            let (mut sys, dir, cap) = system("fe_nosave");
            let id = sys.remember("written then forgotten").unwrap();
            sys.forget(&id).unwrap();
            assert!(forgets(&cap).is_empty());
            assert_eq!(sys.pending_forget_events().len(), 0, "collected only at save");
            sys.save().unwrap();
            assert_eq!(forgets(&cap).len(), 1);
            assert_eq!(forgets(&cap)[0]["via"], re::VIA_API);
            assert_eq!(forgets(&cap)[0]["reason"], fe::REASON_UNSPECIFIED);
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn prune_and_triage_paths_carry_their_reason() {
            let (mut sys, dir, cap) = system("fe_reasons");
            let a = sys.remember("prefix:one").unwrap();
            let b = sys.remember("prefix:two").unwrap();
            let c = sys.remember("the cap takes this one").unwrap();
            sys.with_forget_origin(re::VIA_CLI, fe::REASON_PREFIX, |s| {
                s.forget_many(&[a, b]).unwrap();
                s.save().unwrap();
            });
            sys.with_forget_origin(re::VIA_CLI, fe::REASON_TRIAGE_CAP, |s| s.triage_forget(&[c]))
                .unwrap();
            let fs = forgets(&cap);
            assert_eq!(fs.len(), 3, "{fs:?}");
            for p in &fs[..2] {
                assert_eq!(p["reason"], "prefix");
                assert!([a, b].contains(&id_of(p)));
            }
            assert_eq!(id_of(&fs[2]), c);
            assert_eq!(fs[2]["reason"], "triage-cap");
            assert_eq!(fs[2]["via"], "cli");
            let _ = std::fs::remove_dir_all(&dir);
        }

        /// B5: written and removed before any save → neither event.
        #[test]
        fn remember_then_forget_before_a_save_publishes_neither() {
            let (mut sys, dir, cap) = system("fe_pair");
            sys.set_auto_save(false);
            let id = sys.remember("never announced").unwrap();
            sys.forget(&id).unwrap();
            sys.save().unwrap();
            assert!(remembers(&cap).iter().all(|p| id_of(p) != id));
            assert!(forgets(&cap).is_empty());
            let _ = std::fs::remove_dir_all(&dir);
        }

        /// Off publishes nothing, and the outcome says so instead of nothing.
        #[test]
        fn off_publishes_nothing_but_says_so() {
            let (mut sys, dir, cap) = system("fe_off");
            sys.set_forget_level(ForgetLevel::Off);
            let id = sys.remember("silenced forget").unwrap();
            sys.forget(&id).unwrap();
            sys.save().unwrap();
            assert!(forgets(&cap).is_empty());
            let out = sys.take_forget_outcome();
            assert_eq!((out.announced, out.not_published), (1, 1));
            assert!(out.summary_line().contains("NOT published 1 (events.forget = off)"), "{out:?}");
            let _ = std::fs::remove_dir_all(&dir);
        }

        /// B2: no agent id → nothing on the bus, and the caller is told.
        #[test]
        fn no_agent_id_is_reported_not_silent() {
            let (mut sys, dir, cap) = system("fe_noagent");
            let id = sys.remember("anonymous").unwrap();
            sys.set_agent_id(String::new());
            // KANNAKA_AGENT_ID would fill in; only meaningful when it is unset.
            if std::env::var("KANNAKA_AGENT_ID").is_err() {
                sys.forget(&id).unwrap();
                sys.save().unwrap();
                assert!(forgets(&cap).is_empty());
                let out = sys.take_forget_outcome();
                assert_eq!(out.not_published, 1);
                assert_eq!(out.reason.as_deref(), Some("no agent id"));
            }
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn readonly_store_announces_no_delete() {
            let (mut sys, dir, cap) = system("fe_readonly");
            let id = sys.remember("on disk").unwrap();
            if let Some(hrm) = sys
                .engine
                .store
                .as_any_mut()
                .downcast_mut::<crate::hrm_store::HrmStore>()
            {
                hrm.set_readonly(true);
            }
            sys.forget(&id).unwrap();
            sys.save().unwrap();
            assert!(forgets(&cap).is_empty());
            assert_eq!(sys.take_forget_outcome().announced, 0);
            let _ = std::fs::remove_dir_all(&dir);
        }

        /// Dedupe: each folded copy names its keeper in `merged_into`.
        #[test]
        fn dedupe_fold_carries_merged_into() {
            let (mut sys, dir, cap) = system("fe_dedupe");
            sys.set_reinforce_on_repeat(false);
            let a = sys.remember("an exact duplicate line").unwrap();
            let b = sys.remember("an exact duplicate line").unwrap();
            assert_ne!(a, b, "the test needs two rows");
            let report = sys
                .with_forget_origin(re::VIA_CLI, fe::REASON_DEDUPE_FOLD, |s| {
                    s.collapse_exact_duplicates(true)
                })
                .unwrap();
            assert_eq!(report.groups.len(), 1);
            let keeper = report.groups[0].keeper;
            let folded = report.groups[0].folded[0];
            let fs = forgets(&cap);
            assert_eq!(fs.len(), 1, "{fs:?}");
            assert_eq!(id_of(&fs[0]), folded);
            assert_eq!(fs[0]["reason"], "dedupe-fold");
            assert_eq!(fs[0]["via"], "cli");
            assert_eq!(fs[0]["merged_into"], keeper.to_string());
            let _ = std::fs::remove_dir_all(&dir);
        }

        /// B3: a delete inside a dream (auto-triage saves mid-dream) is the
        /// dream's, not the caller's, and is published once at the end. A row
        /// the dream created and removed again is announced neither way.
        #[test]
        fn mid_dream_triage_is_via_dream_and_transients_are_silent() {
            let (mut sys, dir, cap) = system("fe_dream_triage");
            let old = sys.remember("an old redundant extra").unwrap();
            sys.set_forget_level(ForgetLevel::Ids);
            sys.with_forget_origin(re::VIA_CLI, fe::REASON_OPERATOR, |s| {
                s.begin_dream_writes();
                let transient = s.remember("made and unmade inside the dream").unwrap();
                s.forget(&transient).unwrap();
                s.triage_forget(&[old]).unwrap(); // saves mid-dream
                assert!(forgets(&cap).is_empty(), "nothing published mid-dream");
                s.collect_deletes(re::VIA_DREAM, fe::REASON_TRIAGE_REDUNDANT, None);
                s.end_dream_writes();
                s.save().unwrap();
            });
            let fs = forgets(&cap);
            assert_eq!(fs.len(), 1, "{fs:?}");
            assert_eq!(id_of(&fs[0]), old);
            assert_eq!(fs[0]["via"], "dream");
            assert_eq!(fs[0]["reason"], "triage-redundant");
            assert!(
                remembers(&cap).iter().all(|p| p["memory_id"] != fs[0]["memory_id"] || p["via"] != "dream"),
                "{:?}",
                remembers(&cap)
            );
            let _ = std::fs::remove_dir_all(&dir);
        }

        /// Replay: (rows before) + remembered - forgotten == rows after, for a
        /// deep and a lite dream. Every forget is via=dream, published once,
        /// for a row that existed before and is gone now.
        #[test]
        fn dream_forgets_replay_to_the_store() {
            let (mut sys, dir, cap) = system("fe_dream_replay");
            for i in 0..40 {
                sys.remember(&format!("the tide pool holds creature number {} of cluster {}", i, i % 4))
                    .unwrap();
            }
            let live = |s: &KannakaMemorySystem| -> std::collections::HashSet<Uuid> {
                let facets = s.engine.store.facet_row_ids();
                s.engine
                    .store
                    .all_memories()
                    .unwrap()
                    .into_iter()
                    .filter(|m| !facets.contains(&m.id) && !m.content.starts_with("__consolidation"))
                    .map(|m| m.id)
                    .collect()
            };
            let before = live(&sys);
            let n_before = cap.lock().unwrap().len();
            sys.dream().unwrap();
            sys.dream_lite().unwrap();
            let after = live(&sys);
            let evs: Vec<(String, serde_json::Value)> = cap.lock().unwrap()[n_before..].to_vec();
            let mut replay = before.clone();
            let mut seen = std::collections::HashSet::new();
            let mut forgot = 0usize;
            for (subject, p) in &evs {
                let id = id_of(p);
                if subject.ends_with(".remember") {
                    replay.insert(id);
                } else if subject.ends_with(".forget") {
                    forgot += 1;
                    assert_eq!(p["via"], "dream", "{p}");
                    assert!(seen.insert(id), "forget published twice: {id}");
                    assert!(before.contains(&id), "forget for a row that never existed: {p}");
                    assert!(!after.contains(&id), "forget for a row still present: {p}");
                    replay.remove(&id);
                }
            }
            eprintln!(
                "[#1157] 40 memories, deep+lite dream: {forgot} forget event(s), store {} -> {}",
                before.len(),
                after.len()
            );
            assert_eq!(replay, after, "before + remember - forget must equal after");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
