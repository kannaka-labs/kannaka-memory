//! `kannaka restore-rows`: copy whole rows from one store file into another,
//! exactly.
//!
//! Every other way a row can enter a store builds a new row: `import` caps the
//! amplitude at 1.0, makes the row long-term and mints a new left twin; swarm
//! sync and absorb cap at 0.95 and mint ids; `events restore` replaces the
//! whole store. This command builds nothing. It reads a row out of the source
//! file and appends the same values to the target file.
//!
//! # What a row is
//!
//! A `.hrm` v2 file holds two hemispheres and three small sections. For one
//! memory the file holds:
//!
//! - its row in the RIGHT hemisphere: the vector, the energy (amplitude), the
//!   frequency, the phase, the row timestamp and the metadata record (id,
//!   content, tags, created_at, hallucinated, is_self_referential, modality,
//!   tier, effective_at, observed_at, expires_at, provenance, parent_id,
//!   is_facet, decomposed);
//! - the rows of its facets (right rows whose `parent_id` is the memory and
//!   whose `is_facet` is set);
//! - for each of those right rows, its LEFT twin: a row of the same shape in
//!   the left hemisphere, with its own id, and the pair (left id, right id) in
//!   the id map;
//! - for each of those right rows, its chiral scale (three numbers).
//!
//! All of that is copied bit for bit. Numbers are compared and copied as bit
//! patterns, never as values, so nothing is rounded, capped or normalised. An
//! energy above 1.0 (the store allows up to 2.0) stays what it was. Nothing
//! is re-encoded and no phase, frequency, twin or facet is derived again.
//!
//! "Said" is not a stored flag: it is read from the content, and the content
//! is copied byte for byte, so a row that counted as said still does.
//!
//! # What does not come from the row
//!
//! - **Position.** A delete moves the last row into the gap, so the place a
//!   row had in the file is already gone. Restored rows are appended after
//!   the rows the target already has, in the order they are selected.
//! - **The header.** The save time, the content id and the file digest are
//!   written anew, as on every save.
//! - **The callosum section** (bridge settings and a log of the last 100
//!   transfers) belongs to the store, not to a row. The target's is kept as
//!   it is; the source's is not read.
//! - **Sidecar files.** Skip links (`.links.json`), recall counts
//!   (`.reactivation.json`) and repeat counts (`.times_seen.json`) live next
//!   to a store, not in it. When the source file has such a file next to it
//!   under the store's own naming rule, the entries of the restored rows are
//!   copied: counts as they are; a link only when both ends are in the target
//!   after the restore (a link whose other end is gone is dropped and
//!   counted in the report, because a link to a missing row is what the store
//!   itself removes on every rebuild). Links that surviving rows held to a
//!   restored row are put back the same way. When the source has no such
//!   file, nothing can be copied and the report says so: the row then reads
//!   as never recalled, seen once, with no skip links.
//! - **Values a running process keeps only in memory** (layer depth, last
//!   consolidation time, cluster and Gram caches). They are in no file, so
//!   there is nothing to copy; each process builds them when it loads.
//! - **Retractions** are a separate chained log beside the target. The
//!   restore does not read the source's and does not change the target's. A
//!   restored row that the target's log retracts comes back muted, and the
//!   report names it.
//!
//! # What is refused
//!
//! Nothing is written when any of these holds:
//!
//! - an id asked for is not in the source, or names a facet row;
//! - an id to be written (memory, facet, left twin) is already in the
//!   target, or the target still holds a scale or a map entry for it
//!   (`--missing-only` skips, and reports, memories already present; a
//!   memory that is only partly present is always refused);
//! - either file is not `.hrm` v2, or their hemisphere widths differ;
//! - the encoder stamp of the target is missing, the stamp of the source is
//!   not known (no `.encoder` beside it and none stated with
//!   `--source-encoder`), or the two name different encoders;
//! - the two files share rows and not one shared row has the same vector in
//!   both (the sign of a re-encoded store);
//! - the store's one-shot lock or a nightly dream's lock is held, the lock is
//!   switched off, or the process is read-only (checked by the command);
//! - the target file changed between the read and the write.
//!
//! # How it is written and checked
//!
//! The new store is first written to a staging file beside the target, with
//! the store's own writer (temp file, digest, fsync, rename). The staging
//! file is then loaded from disk and checked: every restored row field by
//! field against the source, every row the target had before against a
//! digest taken before the change (same place, same bits), the id map, the
//! scales and the callosum section. Only when all of that holds is the
//! staging file renamed over the target. On any mismatch the staging file is
//! deleted, the target is left as it was, and the exit code is 2.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use ndarray::{s, Array1, Array2};
use serde::Serialize;
use uuid::Uuid;

use crate::medium::chiral::ChiralMedium;
use crate::medium::hemisphere::Hemisphere;
use crate::medium::types::{ChiralScale, WavefrontMeta, HRM_MAGIC_V2, HRM_VERSION_CHIRAL};

/// Everything went as asked (including "nothing to restore").
pub const EXIT_OK: i32 = 0;
/// Bad arguments, or a file could not be read or written.
pub const EXIT_ERROR: i32 = 1;
/// The check after the write found a difference. The target was not replaced.
pub const EXIT_MISMATCH: i32 = 2;
/// A guard refused. Nothing was written.
pub const EXIT_REFUSED: i32 = 3;

#[derive(Debug)]
pub enum RestoreError {
    /// A guard refused; nothing was written.
    Refused(String),
    /// A file could not be read or written.
    Io(String),
    /// The staged file did not match; the target was not replaced.
    Mismatch(Vec<String>),
}

impl RestoreError {
    pub fn exit_code(&self) -> i32 {
        match self {
            RestoreError::Refused(_) => EXIT_REFUSED,
            RestoreError::Io(_) => EXIT_ERROR,
            RestoreError::Mismatch(_) => EXIT_MISMATCH,
        }
    }
}

impl std::fmt::Display for RestoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RestoreError::Refused(why) => write!(f, "REFUSED: {why}. Nothing was written."),
            RestoreError::Io(why) => write!(f, "{why}"),
            RestoreError::Mismatch(m) => write!(
                f,
                "VERIFICATION FAILED: {} difference(s). The target was not replaced.",
                m.len()
            ),
        }
    }
}

fn refused<T>(why: impl Into<String>) -> Result<T, RestoreError> {
    Err(RestoreError::Refused(why.into()))
}

fn ser<T: Serialize>(v: &T) -> Vec<u8> {
    bincode::serialize(v).unwrap_or_default()
}

/// One hemisphere row, as the file holds it.
#[derive(Debug, Clone)]
pub struct RowImage {
    pub vector: Vec<f32>,
    pub energy: f32,
    pub frequency: f32,
    pub phase: f32,
    pub timestamp: i64,
    pub meta: WavefrontMeta,
}

impl RowImage {
    /// Row `idx` of `h`. The timestamp of a row past the end of a short
    /// `timestamps` list reads as 0, which is what the writer saves for it.
    pub fn read(h: &Hemisphere, idx: usize) -> Self {
        Self {
            vector: h.wavefronts.row(idx).to_vec(),
            energy: h.energy[idx],
            frequency: h.frequency[idx],
            phase: h.phase[idx],
            timestamp: h.timestamps.get(idx).copied().unwrap_or(0),
            meta: h.metadata[idx].clone(),
        }
    }

    /// The row's bytes in the order and encoding the file uses.
    pub fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.vector.len() * 4 + 256);
        for v in &self.vector {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&self.energy.to_le_bytes());
        out.extend_from_slice(&self.frequency.to_le_bytes());
        out.extend_from_slice(&self.phase.to_le_bytes());
        out.extend_from_slice(&self.timestamp.to_le_bytes());
        out.extend_from_slice(&ser(&self.meta));
        out
    }

    pub fn digest(&self) -> blake3::Hash {
        blake3::hash(&self.bytes())
    }

    /// Names of the fields in which `self` and `other` differ. Numbers are
    /// compared as bit patterns.
    pub fn diff(&self, other: &Self) -> Vec<&'static str> {
        let mut d = Vec::new();
        let same_vector = self.vector.len() == other.vector.len()
            && self.vector.iter().zip(&other.vector).all(|(a, b)| a.to_bits() == b.to_bits());
        if !same_vector {
            d.push("vector");
        }
        if self.energy.to_bits() != other.energy.to_bits() {
            d.push("energy");
        }
        if self.frequency.to_bits() != other.frequency.to_bits() {
            d.push("frequency");
        }
        if self.phase.to_bits() != other.phase.to_bits() {
            d.push("phase");
        }
        if self.timestamp != other.timestamp {
            d.push("timestamp");
        }
        let (a, b) = (&self.meta, &other.meta);
        let mut field = |name: &'static str, x: Vec<u8>, y: Vec<u8>| {
            if x != y {
                d.push(name);
            }
        };
        field("id", ser(&a.id), ser(&b.id));
        field("content", ser(&a.content), ser(&b.content));
        field("tags", ser(&a.tags), ser(&b.tags));
        field("created_at", ser(&a.created_at), ser(&b.created_at));
        field("hallucinated", ser(&a.hallucinated), ser(&b.hallucinated));
        field("is_self_referential", ser(&a.is_self_referential), ser(&b.is_self_referential));
        field("modality", ser(&a.modality), ser(&b.modality));
        field("tier", ser(&a.tier), ser(&b.tier));
        field("effective_at", ser(&a.effective_at), ser(&b.effective_at));
        field("observed_at", ser(&a.observed_at), ser(&b.observed_at));
        field("expires_at", ser(&a.expires_at), ser(&b.expires_at));
        field("provenance", ser(&a.provenance), ser(&b.provenance));
        field("parent_id", ser(&a.parent_id), ser(&b.parent_id));
        field("is_facet", ser(&a.is_facet), ser(&b.is_facet));
        field("decomposed", ser(&a.decomposed), ser(&b.decomposed));
        // A field added to the record later and not listed above still counts.
        if d.is_empty() && ser(a) != ser(b) {
            d.push("metadata record");
        }
        d
    }
}

fn scale_bits(s: &ChiralScale) -> (u8, u32, u32) {
    (s.positions, s.left_weight.to_bits(), s.right_weight.to_bits())
}

/// What to restore.
#[derive(Debug, Clone, Default)]
pub struct Selection {
    /// Memory ids named one by one.
    pub ids: Vec<Uuid>,
    /// Every memory of the source whose content starts with this and that is
    /// absent from the target. Only valid together with `missing_only`.
    pub prefix: Option<String>,
    /// Skip (and report) a memory already in the target instead of refusing.
    pub missing_only: bool,
}

/// One right-hemisphere row to copy, with what belongs to it.
#[derive(Debug, Clone)]
pub struct PlannedRow {
    pub id: Uuid,
    /// The memory this row belongs to: itself, or its parent when it is a facet.
    pub memory: Uuid,
    pub right: RowImage,
    /// Left twins (normally one, or none when the source had none).
    pub left: Vec<(Uuid, RowImage)>,
    pub scale: Option<ChiralScale>,
    /// Left ids the source's id map names for this row without holding a row
    /// for them. Not copied.
    pub dangling_left: Vec<Uuid>,
}

#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub rows: Vec<PlannedRow>,
    /// The memories being restored, in order.
    pub memories: Vec<Uuid>,
    /// Memories already in the target, skipped under `missing_only`.
    pub skipped_present: Vec<Uuid>,
    /// Right rows present in both files, and how many of those have the same
    /// vector, bit for bit, in both.
    pub shared_rows: usize,
    pub shared_identical_vectors: usize,
}

impl Plan {
    pub fn left_rows(&self) -> usize {
        self.rows.iter().map(|r| r.left.len()).sum()
    }
    pub fn facet_rows(&self) -> usize {
        self.rows.iter().filter(|r| r.id != r.memory).count()
    }
}

/// Work out what would be copied, and refuse what must not be.
pub fn plan(source: &ChiralMedium, target: &ChiralMedium, sel: &Selection) -> Result<Plan, RestoreError> {
    if source.right.dims != target.right.dims || source.left.dims != target.left.dims {
        return refused(format!(
            "the two files have different row widths (source right {} left {}, target right {} left {}): they were not written by the same encoder and store layout",
            source.right.dims, source.left.dims, target.right.dims, target.left.dims
        ));
    }
    if sel.prefix.is_some() && !sel.missing_only {
        return refused("--prefix selects by absence and needs --missing-only");
    }
    if let Some(p) = &sel.prefix {
        if p.trim().is_empty() {
            return refused("the prefix is empty");
        }
    }

    // Evidence that both files hold vectors from one encoding.
    let mut shared_rows = 0usize;
    let mut shared_identical_vectors = 0usize;
    for (id, &si) in &source.right.id_to_index {
        if let Some(&ti) = target.right.id_to_index.get(id) {
            shared_rows += 1;
            let same = source
                .right
                .wavefronts
                .row(si)
                .iter()
                .zip(target.right.wavefronts.row(ti).iter())
                .all(|(a, b)| a.to_bits() == b.to_bits());
            if same {
                shared_identical_vectors += 1;
            }
        }
    }
    if shared_rows > 0 && shared_identical_vectors == 0 {
        return refused(format!(
            "the two files share {shared_rows} row(s) and not one has the same vector in both: one of them was re-encoded"
        ));
    }

    // The memories asked for, each once, in a stable order.
    let mut wanted: Vec<Uuid> = Vec::new();
    let mut seen: HashSet<Uuid> = HashSet::new();
    for id in &sel.ids {
        if seen.insert(*id) {
            wanted.push(*id);
        }
    }
    if let Some(prefix) = &sel.prefix {
        let mut by_prefix: Vec<Uuid> = source
            .right
            .metadata
            .iter()
            .take(source.right.count())
            .filter(|m| !m.is_facet && m.content.starts_with(prefix.as_str()))
            .filter(|m| !target.right.id_to_index.contains_key(&m.id))
            .map(|m| m.id)
            .collect();
        by_prefix.sort();
        for id in by_prefix {
            if seen.insert(id) {
                wanted.push(id);
            }
        }
    }
    if sel.ids.is_empty() && sel.prefix.is_none() {
        return refused("no memory was selected (give --ids, or --prefix with --missing-only)");
    }

    // Facets and left twins of the source, by the row they belong to.
    let mut facets_of: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for m in source.right.metadata.iter().take(source.right.count()) {
        if m.is_facet {
            if let Some(p) = m.parent_id {
                facets_of.entry(p).or_default().push(m.id);
            }
        }
    }
    let mut lefts_of: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (l, r) in &source.left_to_right {
        lefts_of.entry(*r).or_default().push(*l);
    }
    for v in facets_of.values_mut() {
        v.sort();
    }
    for v in lefts_of.values_mut() {
        v.sort();
    }

    let mut out = Plan { shared_rows, shared_identical_vectors, ..Plan::default() };
    let mut right_ids: HashSet<Uuid> = HashSet::new();
    let mut left_ids: HashSet<Uuid> = HashSet::new();

    for memory in wanted {
        let Some(&idx) = source.right.id_to_index.get(&memory) else {
            return refused(format!("memory {memory} is not in the source file"));
        };
        if source.right.metadata[idx].is_facet {
            return refused(format!(
                "{memory} is a facet row, not a memory: restore its parent {} instead",
                source.right.metadata[idx]
                    .parent_id
                    .map(|p| p.to_string())
                    .unwrap_or_else(|| "(none recorded)".into())
            ));
        }
        if target.right.id_to_index.contains_key(&memory) {
            if sel.missing_only {
                out.skipped_present.push(memory);
                continue;
            }
            return refused(format!(
                "memory {memory} is already in the target; an existing row is never overwritten"
            ));
        }

        let mut rows = vec![memory];
        rows.extend(facets_of.get(&memory).cloned().unwrap_or_default());
        for id in rows {
            let ridx = source.right.id_to_index[&id];
            if target.right.id_to_index.contains_key(&id) {
                return refused(format!(
                    "facet row {id} of memory {memory} is already in the target while the memory is not; a partly present memory is not completed"
                ));
            }
            if target.right_to_left.contains_key(&id) || target.scales.contains_key(&id) {
                return refused(format!(
                    "the target has no row {id} but still holds a twin mapping or a scale for it"
                ));
            }
            if !right_ids.insert(id) {
                return refused(format!("row {id} is selected twice (as a facet of two memories)"));
            }
            let mut left = Vec::new();
            let mut dangling_left = Vec::new();
            for l in lefts_of.get(&id).cloned().unwrap_or_default() {
                match source.left.id_to_index.get(&l) {
                    Some(&lidx) => {
                        if target.left.id_to_index.contains_key(&l) || target.left_to_right.contains_key(&l) {
                            return refused(format!(
                                "left twin {l} of row {id} is already in the target; an existing row is never overwritten"
                            ));
                        }
                        if !left_ids.insert(l) {
                            return refused(format!("left twin {l} is mapped twice in the source"));
                        }
                        left.push((l, RowImage::read(&source.left, lidx)));
                    }
                    None => dangling_left.push(l),
                }
            }
            out.rows.push(PlannedRow {
                id,
                memory,
                right: RowImage::read(&source.right, ridx),
                left,
                scale: source.scales.get(&id).copied(),
                dangling_left,
            });
        }
        out.memories.push(memory);
    }
    Ok(out)
}

/// Append `rows` to `h` exactly. Rows already in `h` keep their place and
/// their bits.
fn append_rows(h: &mut Hemisphere, rows: &[&RowImage]) -> Result<(), RestoreError> {
    if rows.is_empty() {
        return Ok(());
    }
    let n = h.count();
    if h.metadata.len() != n {
        return Err(RestoreError::Io(format!(
            "hemisphere {:?} is inconsistent (count {} metadata {}); not touching it",
            h.hand,
            n,
            h.metadata.len()
        )));
    }
    let k = rows.len();
    for r in rows {
        if r.vector.len() != h.dims {
            return refused(format!(
                "row {} is {} wide and the hemisphere is {}",
                r.meta.id,
                r.vector.len(),
                h.dims
            ));
        }
        if h.id_to_index.contains_key(&r.meta.id) {
            return refused(format!("row {} is already present", r.meta.id));
        }
    }
    let mut wf = Array2::<f32>::zeros((n + k, h.dims));
    if n > 0 {
        wf.slice_mut(s![..n, ..]).assign(&h.wavefronts.slice(s![..n, ..]));
    }
    let mut energy: Vec<f32> = h.energy.iter().take(n).copied().collect();
    let mut frequency: Vec<f32> = h.frequency.iter().take(n).copied().collect();
    let mut phase: Vec<f32> = h.phase.iter().take(n).copied().collect();
    // The writer saves 0 for a row past the end of a short list; make that
    // explicit so the appended rows land at their own index.
    h.timestamps.resize(n, 0);
    for (j, r) in rows.iter().enumerate() {
        for (dst, src) in wf.row_mut(n + j).iter_mut().zip(&r.vector) {
            *dst = *src;
        }
        energy.push(r.energy);
        frequency.push(r.frequency);
        phase.push(r.phase);
        h.timestamps.push(r.timestamp);
        h.metadata.push(r.meta.clone());
        h.id_to_index.insert(r.meta.id, n + j);
    }
    h.wavefronts = wf;
    h.energy = Array1::from_vec(energy);
    h.frequency = Array1::from_vec(frequency);
    h.phase = Array1::from_vec(phase);
    h.len = n + k;
    Ok(())
}

/// Put the planned rows into `target` (in memory).
pub fn apply(target: &mut ChiralMedium, plan: &Plan) -> Result<(), RestoreError> {
    let rights: Vec<&RowImage> = plan.rows.iter().map(|r| &r.right).collect();
    let lefts: Vec<&RowImage> = plan.rows.iter().flat_map(|r| r.left.iter().map(|(_, img)| img)).collect();
    append_rows(&mut target.right, &rights)?;
    append_rows(&mut target.left, &lefts)?;
    for r in &plan.rows {
        if let Some(scale) = r.scale {
            target.scales.insert(r.id, scale);
        }
        for (l, _) in &r.left {
            target.left_to_right.insert(*l, r.id);
            target.right_to_left.insert(r.id, *l);
        }
    }
    Ok(())
}

/// What the target held before the change, reduced to what the check needs.
pub struct Baseline {
    right: Vec<(Uuid, blake3::Hash)>,
    left: Vec<(Uuid, blake3::Hash)>,
    scales: BTreeMap<Uuid, (u8, u32, u32)>,
    left_to_right: BTreeMap<Uuid, Uuid>,
    callosum: Vec<u8>,
}

fn row_digests(h: &Hemisphere) -> Vec<(Uuid, blake3::Hash)> {
    (0..h.count()).map(|i| (h.metadata[i].id, RowImage::read(h, i).digest())).collect()
}

pub fn baseline(m: &ChiralMedium) -> Baseline {
    Baseline {
        right: row_digests(&m.right),
        left: row_digests(&m.left),
        scales: m.scales.iter().map(|(k, v)| (*k, scale_bits(v))).collect(),
        left_to_right: m.left_to_right.iter().map(|(k, v)| (*k, *v)).collect(),
        callosum: ser(&m.callosum),
    }
}

#[derive(Debug, Default, Clone)]
pub struct Verification {
    pub restored_right_checked: usize,
    pub restored_left_checked: usize,
    pub restored_identical: usize,
    pub untouched_right_checked: usize,
    pub untouched_left_checked: usize,
    pub untouched_identical: usize,
    pub right_before: usize,
    pub right_after: usize,
    pub left_before: usize,
    pub left_after: usize,
    /// One line per difference: ids and field names only, never content.
    pub mismatches: Vec<String>,
}

impl Verification {
    pub fn ok(&self) -> bool {
        self.mismatches.is_empty()
    }
}

/// Compare a store read back from disk with the baseline and the plan.
pub fn verify(after: &ChiralMedium, base: &Baseline, plan: &Plan) -> Verification {
    let mut v = Verification {
        right_before: base.right.len(),
        right_after: after.right.count(),
        left_before: base.left.len(),
        left_after: after.left.count(),
        ..Verification::default()
    };
    if v.right_after != v.right_before + plan.rows.len() {
        v.mismatches.push(format!(
            "right hemisphere holds {} rows, expected {} + {}",
            v.right_after,
            v.right_before,
            plan.rows.len()
        ));
    }
    if v.left_after != v.left_before + plan.left_rows() {
        v.mismatches.push(format!(
            "left hemisphere holds {} rows, expected {} + {}",
            v.left_after,
            v.left_before,
            plan.left_rows()
        ));
    }

    // Rows the target already had: same place, same bits.
    for (hand, h, before) in [("right", &after.right, &base.right), ("left", &after.left, &base.left)] {
        for (i, (id, digest)) in before.iter().enumerate() {
            if hand == "right" {
                v.untouched_right_checked += 1;
            } else {
                v.untouched_left_checked += 1;
            }
            if i >= h.count() {
                v.mismatches.push(format!("{hand} row {id} (place {i}) is gone"));
                continue;
            }
            if h.metadata[i].id != *id {
                v.mismatches.push(format!("{hand} row {id} is no longer at place {i}"));
                continue;
            }
            if RowImage::read(h, i).digest() != *digest {
                v.mismatches.push(format!("{hand} row {id} changed"));
                continue;
            }
            v.untouched_identical += 1;
        }
    }

    // Restored rows: field by field against the source.
    let mut right_place = base.right.len();
    let mut left_place = base.left.len();
    let mut expect_scales = base.scales.clone();
    let mut expect_map = base.left_to_right.clone();
    for r in &plan.rows {
        v.restored_right_checked += 1;
        match after.right.id_to_index.get(&r.id) {
            None => v.mismatches.push(format!("restored right row {} is missing", r.id)),
            Some(&idx) => {
                let d = RowImage::read(&after.right, idx).diff(&r.right);
                if idx != right_place {
                    v.mismatches.push(format!("restored right row {} is at place {idx}, expected {right_place}", r.id));
                } else if !d.is_empty() {
                    v.mismatches.push(format!("restored right row {} differs in: {}", r.id, d.join(", ")));
                } else {
                    v.restored_identical += 1;
                }
            }
        }
        right_place += 1;
        for (l, img) in &r.left {
            v.restored_left_checked += 1;
            match after.left.id_to_index.get(l) {
                None => v.mismatches.push(format!("restored left twin {l} of {} is missing", r.id)),
                Some(&idx) => {
                    let d = RowImage::read(&after.left, idx).diff(img);
                    if idx != left_place {
                        v.mismatches.push(format!("restored left twin {l} is at place {idx}, expected {left_place}"));
                    } else if !d.is_empty() {
                        v.mismatches.push(format!("restored left twin {l} of {} differs in: {}", r.id, d.join(", ")));
                    } else {
                        v.restored_identical += 1;
                    }
                }
            }
            left_place += 1;
            expect_map.insert(*l, r.id);
        }
        if let Some(s) = &r.scale {
            expect_scales.insert(r.id, scale_bits(s));
        }
    }

    let scales_after: BTreeMap<Uuid, (u8, u32, u32)> =
        after.scales.iter().map(|(k, s)| (*k, scale_bits(s))).collect();
    if scales_after != expect_scales {
        v.mismatches.push("the chiral scales are not the old ones plus the restored ones".into());
    }
    let map_after: BTreeMap<Uuid, Uuid> = after.left_to_right.iter().map(|(k, x)| (*k, *x)).collect();
    if map_after != expect_map {
        v.mismatches.push("the twin id map is not the old one plus the restored pairs".into());
    }
    if ser(&after.callosum) != base.callosum {
        v.mismatches.push("the callosum section changed".into());
    }
    v
}

/// Refuse a file that is not `.hrm` v2. (`ChiralMedium::load` would quietly
/// convert a v1 file, which is a re-derivation.)
pub fn check_v2(path: &Path, what: &str) -> Result<(), RestoreError> {
    let mut f = std::fs::File::open(path)
        .map_err(|e| RestoreError::Io(format!("cannot open the {what} file {}: {e}", path.display())))?;
    let mut head = [0u8; 8];
    f.read_exact(&mut head)
        .map_err(|e| RestoreError::Io(format!("cannot read the {what} file {}: {e}", path.display())))?;
    let version = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
    if head[..4] != HRM_MAGIC_V2 || version != HRM_VERSION_CHIRAL {
        return refused(format!(
            "the {what} file {} is not a .hrm v2 store (format stamp {:02x?}, version {version})",
            path.display(),
            &head[..4]
        ));
    }
    Ok(())
}

/// The encoder stamps of both stores, refused unless they name one encoder.
/// Returns (source stamp, target stamp, where the source stamp came from).
pub fn check_encoder_stamps(
    source: &Path,
    target: &Path,
    stated: Option<&str>,
) -> Result<(String, String, &'static str), RestoreError> {
    let read = |hrm: &Path| -> Option<String> {
        let dir = hrm.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        std::fs::read_to_string(dir.join(".encoder"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let Some(target_stamp) = read(target) else {
        return refused(format!(
            "the target store has no .encoder stamp beside {}, so the encoders cannot be compared",
            target.display()
        ));
    };
    let beside = read(source);
    let stated = stated.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let (source_stamp, origin) = match (beside, stated) {
        (Some(b), Some(s)) => {
            if !crate::encoder_select::stamps_equivalent(&b, &s) {
                return refused(format!(
                    "--source-encoder says '{s}' and the .encoder file beside the source says '{b}'"
                ));
            }
            (b, "the .encoder file beside the source")
        }
        (Some(b), None) => (b, "the .encoder file beside the source"),
        (None, Some(s)) => (s, "stated with --source-encoder"),
        (None, None) => {
            return refused(
                "the source file has no .encoder stamp beside it; state the encoder it was written with using --source-encoder <stamp>",
            )
        }
    };
    if !crate::encoder_select::stamps_equivalent(&source_stamp, &target_stamp) {
        return refused(format!(
            "the source was written with '{source_stamp}' and the target with '{target_stamp}'"
        ));
    }
    Ok((source_stamp, target_stamp, origin))
}

/// Size, modified time and (unix) inode of a file: what a save replaces.
fn file_stamp(path: &Path) -> Option<(u64, Option<std::time::SystemTime>, u64)> {
    let md = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    let inode = {
        use std::os::unix::fs::MetadataExt;
        md.ino()
    };
    #[cfg(not(unix))]
    let inode = 0u64;
    Some((md.len(), md.modified().ok(), inode))
}

/// Deletes the staging file unless the rename took it.
struct Staging(PathBuf, bool);
impl Drop for Staging {
    fn drop(&mut self) {
        if !self.1 {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    pub source: PathBuf,
    pub target: PathBuf,
    pub selection: Selection,
    pub dry_run: bool,
    /// The encoder stamp the operator states for the source, when no
    /// `.encoder` file sits beside it.
    pub source_encoder: Option<String>,
}

/// A restored memory, for the record the caller publishes.
#[derive(Debug, Clone)]
pub struct RestoredMemory {
    pub id: Uuid,
    pub content: String,
    pub energy: f32,
    pub modality: String,
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub wrote: bool,
    pub memories: Vec<RestoredMemory>,
    pub rows_right: usize,
    pub rows_left: usize,
    pub skipped_present: usize,
    pub verification: Option<Verification>,
}

fn short_sha(content: &str) -> String {
    crate::remember_events::content_sha256(content).chars().take(12).collect()
}

fn print_plan(out: &mut dyn Write, p: &Plan, target: &ChiralMedium, target_path: &Path, dry_run: bool) {
    let verb = if dry_run { "would copy" } else { "copy" };
    let retracted = crate::retraction::read(&crate::retraction::sidecar_path(target_path))
        .map(|(records, _)| crate::retraction::active(&records))
        .unwrap_or_default();
    let now = chrono::Utc::now();
    let mut expired = 0usize;
    for r in &p.rows {
        let kind = if r.id == r.memory { "memory".to_string() } else { format!("facet of {}", r.memory) };
        let twins = if r.left.is_empty() {
            "no left twin in the source".to_string()
        } else {
            r.left.iter().map(|(l, _)| format!("left twin {l}")).collect::<Vec<_>>().join(", ")
        };
        let mut notes = String::new();
        if !r.dangling_left.is_empty() {
            notes.push_str(&format!(
                "; the source maps {} left id(s) to it that have no row, not copied",
                r.dangling_left.len()
            ));
        }
        if r.scale.is_none() {
            notes.push_str("; no scale in the source");
        }
        if retracted.contains_key(&r.id) || retracted.contains_key(&r.memory) {
            notes.push_str("; RETRACTED in the target's log, it comes back muted");
        }
        if r.right.meta.expires_at.map(|t| t < now).unwrap_or(false) {
            expired += 1;
            notes.push_str("; its expires_at is in the past, copied as it is");
        }
        let _ = writeln!(
            out,
            "[restore-rows] {verb} {} ({kind}) tier={:?} energy={} frequency={} phase={} created_at={} content_sha256={} {twins}{notes}",
            r.id,
            r.right.meta.tier,
            r.right.energy,
            r.right.frequency,
            r.right.phase,
            r.right.meta.created_at.to_rfc3339(),
            short_sha(&r.right.meta.content),
        );
    }
    for id in &p.skipped_present {
        let _ = writeln!(out, "[restore-rows] already in the target, not touched: {id}");
    }
    let above_one = p.rows.iter().filter(|r| r.right.energy > 1.0).count();
    let _ = writeln!(
        out,
        "[restore-rows] {verb}: {} memories, {} right rows ({} facet rows), {} left twins; {} right rows have energy above 1.0; {} already expired; {} already present and skipped",
        p.memories.len(),
        p.rows.len(),
        p.facet_rows(),
        p.left_rows(),
        above_one,
        expired,
        p.skipped_present.len(),
    );
    let _ = writeln!(
        out,
        "[restore-rows] target now: {} right rows, {} left rows; rows in both files: {}, of which {} have the same vector bit for bit",
        target.right.count(),
        target.left.count(),
        p.shared_rows,
        p.shared_identical_vectors,
    );
}

/// Read both files, plan, and (unless `dry_run`) write and check. The caller
/// holds the store's locks.
pub fn run(opts: &Options, out: &mut dyn Write) -> Result<Outcome, RestoreError> {
    run_inner(opts, out, &mut || {})
}

/// [`run`], with a hook called after the staged file has passed its check
/// and before the target is replaced. Tests use it to stand in for another
/// process writing the target in that window.
fn run_inner(opts: &Options, out: &mut dyn Write, before_commit: &mut dyn FnMut()) -> Result<Outcome, RestoreError> {
    check_v2(&opts.source, "source")?;
    check_v2(&opts.target, "target")?;
    let (source_stamp, target_stamp, origin) =
        check_encoder_stamps(&opts.source, &opts.target, opts.source_encoder.as_deref())?;
    let _ = writeln!(
        out,
        "[restore-rows] encoder: source '{source_stamp}' ({origin}), target '{target_stamp}'"
    );

    let stamp_at_read = file_stamp(&opts.target);
    let source = ChiralMedium::load(&opts.source)
        .map_err(|e| RestoreError::Io(format!("cannot load the source {}: {e}", opts.source.display())))?;
    let mut target = ChiralMedium::load(&opts.target)
        .map_err(|e| RestoreError::Io(format!("cannot load the target {}: {e}", opts.target.display())))?;
    let _ = writeln!(
        out,
        "[restore-rows] source {}: {} right rows, {} left rows",
        opts.source.display(),
        source.right.count(),
        source.left.count()
    );

    let p = plan(&source, &target, &opts.selection)?;
    drop(source);
    print_plan(out, &p, &target, &opts.target, opts.dry_run);

    let mut outcome = Outcome {
        rows_right: p.rows.len(),
        rows_left: p.left_rows(),
        skipped_present: p.skipped_present.len(),
        ..Outcome::default()
    };
    if opts.dry_run {
        let _ = writeln!(out, "[restore-rows] dry run: nothing was written");
        return Ok(outcome);
    }
    if p.rows.is_empty() {
        let _ = writeln!(out, "[restore-rows] nothing to restore; the target was not written");
        return Ok(outcome);
    }

    let base = baseline(&target);
    apply(&mut target, &p)?;

    let file_name = opts
        .target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "kannaka.hrm".into());
    let staging_path = opts
        .target
        .with_file_name(format!("{file_name}.restore-staging.{}", std::process::id()));
    let mut staging = Staging(staging_path.clone(), false);
    target
        .save(&staging_path)
        .map_err(|e| RestoreError::Io(format!("cannot write the staging file {}: {e}", staging_path.display())))?;
    drop(target);

    let staged = ChiralMedium::load(&staging_path)
        .map_err(|e| RestoreError::Io(format!("the staging file does not load back: {e}")))?;
    let v = verify(&staged, &base, &p);
    let all_right: HashSet<Uuid> = staged.right.id_to_index.keys().copied().collect();
    drop(staged);
    let _ = writeln!(
        out,
        "[restore-rows] check of the written file: restored rows {} of {} identical in every field (right {}, left {}); rows the target had before {} of {} unchanged, same place and same bits (right {}, left {})",
        v.restored_identical,
        v.restored_right_checked + v.restored_left_checked,
        v.restored_right_checked,
        v.restored_left_checked,
        v.untouched_identical,
        v.untouched_right_checked + v.untouched_left_checked,
        v.untouched_right_checked,
        v.untouched_left_checked,
    );
    let _ = writeln!(
        out,
        "[restore-rows] counts: right {} -> {}, left {} -> {}",
        v.right_before, v.right_after, v.left_before, v.left_after
    );
    if !v.ok() {
        for m in &v.mismatches {
            let _ = writeln!(out, "[restore-rows] MISMATCH: {m}");
        }
        return Err(RestoreError::Mismatch(v.mismatches));
    }

    before_commit();
    if file_stamp(&opts.target) != stamp_at_read {
        return refused(format!(
            "{} was written by another process while the restore was being prepared",
            opts.target.display()
        ));
    }
    let staged_id = crate::medium::chiral_persistence::stored_content_id(&staging_path).ok().flatten();
    std::fs::rename(&staging_path, &opts.target)
        .map_err(|e| RestoreError::Io(format!("cannot move the staging file over the target: {e}")))?;
    staging.1 = true;
    #[cfg(unix)]
    if let Some(dir) = opts.target.parent().filter(|p| !p.as_os_str().is_empty()) {
        if let Ok(d) = std::fs::File::open(dir) {
            let _ = d.sync_all();
        }
    }
    let final_id = crate::medium::chiral_persistence::stored_content_id(&opts.target).ok().flatten();
    if final_id != staged_id {
        return Err(RestoreError::Mismatch(vec![
            "the target's content id after the rename is not the checked file's".into(),
        ]));
    }
    let _ = writeln!(
        out,
        "[restore-rows] wrote {} (content id {})",
        opts.target.display(),
        final_id.unwrap_or_else(|| "none".into())
    );

    let restored: HashSet<Uuid> = p.rows.iter().map(|r| r.id).collect();
    restore_sidecars(&opts.source, &opts.target, &restored, &all_right, out);

    outcome.wrote = true;
    outcome.memories = p
        .rows
        .iter()
        .filter(|r| r.id == r.memory)
        .map(|r| RestoredMemory {
            id: r.id,
            content: r.right.meta.content.clone(),
            energy: r.right.energy,
            modality: r.right.meta.modality.to_string(),
        })
        .collect();
    outcome.verification = Some(v);
    Ok(outcome)
}

type JsonMap = serde_json::Map<String, serde_json::Value>;

fn read_json_map(path: &Path) -> Option<JsonMap> {
    let data = std::fs::read(path).ok()?;
    serde_json::from_slice::<JsonMap>(&data).ok()
}

fn link_target(link: &serde_json::Value) -> Option<Uuid> {
    link.get("target_id")?.as_str()?.parse().ok()
}

/// Copy the restored rows' entries from the sidecar files beside the source,
/// when there are any. `live` is every right row of the target after the
/// restore.
fn restore_sidecars(source: &Path, target: &Path, restored: &HashSet<Uuid>, live: &HashSet<Uuid>, out: &mut dyn Write) {
    let ordered: BTreeSet<Uuid> = restored.iter().copied().collect();

    for (ext, what) in [("reactivation.json", "recall counts"), ("times_seen.json", "repeat counts")] {
        let src_path = source.with_extension(ext);
        let Some(src) = read_json_map(&src_path) else {
            let _ = writeln!(
                out,
                "[restore-rows] {what}: no readable {} beside the source, nothing to copy",
                src_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
            );
            continue;
        };
        let dst_path = target.with_extension(ext);
        let mut dst = read_json_map(&dst_path).unwrap_or_default();
        let mut copied = 0usize;
        for id in &ordered {
            if let Some(v) = src.get(&id.to_string()) {
                dst.insert(id.to_string(), v.clone());
                copied += 1;
            }
        }
        if copied > 0 {
            match serde_json::to_vec(&dst).map_err(|e| e.to_string()).and_then(|b| crate::fs_util::atomic_write_bytes(&dst_path, &b)) {
                Ok(()) => {
                    let _ = writeln!(out, "[restore-rows] {what}: copied for {copied} row(s)");
                }
                Err(e) => {
                    let _ = writeln!(out, "[restore-rows] {what}: NOT copied, {e}");
                }
            }
        } else {
            let _ = writeln!(out, "[restore-rows] {what}: the source holds none for the restored rows");
        }
    }

    let src_path = source.with_extension("links.json");
    let Some(src) = read_json_map(&src_path) else {
        let _ = writeln!(
            out,
            "[restore-rows] skip links: no readable {} beside the source, nothing to copy",
            src_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        );
        return;
    };
    let dst_path = target.with_extension("links.json");
    let mut dst = read_json_map(&dst_path).unwrap_or_default();
    let (mut kept, mut dropped, mut inbound) = (0usize, 0usize, 0usize);
    let mut holders: Vec<&String> = src.keys().collect();
    holders.sort();
    for holder in holders {
        let Ok(holder_id) = holder.parse::<Uuid>() else { continue };
        let Some(links) = src.get(holder).and_then(|v| v.as_array()) else { continue };
        if restored.contains(&holder_id) {
            // Links a restored row held: keep those whose other end exists.
            let mut keep = Vec::new();
            for l in links {
                match link_target(l) {
                    Some(t) if live.contains(&t) => {
                        keep.push(l.clone());
                        kept += 1;
                    }
                    _ => dropped += 1,
                }
            }
            if !keep.is_empty() {
                dst.insert(holder.clone(), serde_json::Value::Array(keep));
            }
        } else if live.contains(&holder_id) {
            // Links a surviving row held to a restored row: put back, unless
            // the row already links there.
            for l in links {
                let Some(t) = link_target(l) else { continue };
                if !restored.contains(&t) {
                    continue;
                }
                let entry = dst.entry(holder.clone()).or_insert_with(|| serde_json::Value::Array(Vec::new()));
                if let Some(arr) = entry.as_array_mut() {
                    if !arr.iter().any(|x| link_target(x) == Some(t)) {
                        arr.push(l.clone());
                        inbound += 1;
                    }
                }
            }
        }
    }
    if kept + inbound > 0 {
        match serde_json::to_vec(&dst).map_err(|e| e.to_string()).and_then(|b| crate::fs_util::atomic_write_bytes(&dst_path, &b)) {
            Ok(()) => {
                let _ = writeln!(
                    out,
                    "[restore-rows] skip links: {kept} copied from restored rows, {inbound} put back on surviving rows, {dropped} dropped because the other end is not in the target"
                );
            }
            Err(e) => {
                let _ = writeln!(out, "[restore-rows] skip links: NOT copied, {e}");
            }
        }
    } else {
        let _ = writeln!(
            out,
            "[restore-rows] skip links: none to copy ({dropped} dropped because the other end is not in the target)"
        );
    }
}

/// Parse `--ids`: a file with one id per line (blank lines and `#` comments
/// allowed), or a comma-separated list.
pub fn parse_ids(arg: &str) -> Result<Vec<Uuid>, String> {
    let text = if Path::new(arg).is_file() {
        std::fs::read_to_string(arg).map_err(|e| format!("cannot read the id file {arg}: {e}"))?
    } else {
        arg.replace(',', "\n")
    };
    let mut ids = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        ids.push(line.parse::<Uuid>().map_err(|_| format!("'{line}' is not a memory id"))?);
    }
    if ids.is_empty() {
        return Err("--ids names no memory".into());
    }
    Ok(ids)
}

#[cfg(test)]
mod tests;
