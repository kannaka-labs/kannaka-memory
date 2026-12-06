//! The cheaper load path must produce the store the old one produced.
//!
//! `HrmStore::load` reads the file in one pass and fills the flat view in one
//! allocation; `HrmStore::load_reference` is the load as it was (two passes,
//! one `read_exact` per value, one `add_wavefront` per row). Everything here
//! loads the same file both ways and compares the results field by field,
//! floats by bit pattern.
//!
//! Two fields cannot be compared for equality, and never could be between two
//! loads of the same file: the flat view's `timestamps` and the `created_at`
//! of its fresh metadata are the wall clock at the moment each row is copied
//! into the flat view. Both loaders stamp them the same way; the tests check
//! that both fall inside the window in which the loads ran.

use super::*;
use crate::codebook::Codebook;
use crate::encoding::SimpleHashEncoder;
use crate::medium::callosum::CorpusCallosum;
use crate::medium::chiral_persistence::content_digest;
use crate::medium::fano::FanoPlane;
use crate::medium::hemisphere::Hemisphere;
use crate::medium::types::{ChiralScale, Hand, MediumError, Modality, WavefrontMeta};
use crate::medium::WAVEFRONT_DIM;
use chrono::TimeZone;
use ndarray::{Array1, Array2};
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use std::path::Path;

/// A pipeline with a deliberately tiny encoder (8 inputs instead of 384). A
/// load only carries the pipeline along, and building a full-size codebook
/// for every load in this file would dominate its running time.
fn pipeline() -> EncodingPipeline {
    EncodingPipeline::new(Box::new(SimpleHashEncoder::new(8, 42)), Codebook::new(8, WAVEFRONT_DIM, 42))
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

// ── synthetic stores ────────────────────────────────────────────────────────

/// One metadata record, cycling through every kind of row a store can hold:
/// plain, dream (hallucinated), decomposed parent, facet, self-referential;
/// every modality and tier; with and without the temporal fields; with and
/// without provenance.
fn synth_meta(rng: &mut ChaCha8Rng, i: usize, label: &str, prev: Option<Uuid>) -> WavefrontMeta {
    let id = Uuid::from_u128(rng.gen());
    let filler: String = (0..rng.gen_range(0..40)).map(|_| rng.gen_range(b'a'..=b'z') as char).collect();
    let mut m = WavefrontMeta::new(id, format!("{label} row {i} — {filler} ünïcödé"));
    m.created_at = Utc.timestamp_opt(1_760_000_000 + i as i64 * 977, 123_000_000).unwrap();
    m.tags = (0..i % 3).map(|t| format!("tag{t}")).collect();
    match i % 6 {
        1 => {
            m.hallucinated = true;
            m.tags.push("dream".to_string());
        }
        2 => m.decomposed = true,
        3 => {
            m.is_facet = true;
            m.parent_id = prev;
        }
        4 => m.is_self_referential = true,
        _ => {}
    }
    m.modality = [
        Modality::Audio,
        Modality::Visual,
        Modality::Semantic,
        Modality::Network,
        Modality::Mixed,
        Modality::Unknown,
    ][i % 6];
    m.tier = [Tier::ShortTerm, Tier::LongTerm, Tier::Pinned][i % 3];
    if i % 4 == 0 {
        m.effective_at = Some(Utc.timestamp_opt(1_750_000_000 + i as i64, 0).unwrap());
        m.observed_at = Some(Utc.timestamp_opt(1_751_000_000 + i as i64, 5).unwrap());
        m.expires_at = Some(Utc.timestamp_opt(1_790_000_000 + i as i64, 0).unwrap());
    }
    match i % 5 {
        0 => m.provenance = Some(crate::entropy::Provenance::prng()),
        2 => {
            m.provenance = Some(crate::entropy::Provenance::reservoir(
                "raw",
                vec![format!("job-{i}")],
                vec!["device-a".to_string()],
            ))
        }
        _ => {}
    }
    m
}

/// A hemisphere of `n` seeded rows. With `specials`, the tensors also carry
/// the float values a careless conversion would damage: NaNs with payloads,
/// negative zero, infinities, a subnormal, the extremes.
fn synth_hemisphere(
    rng: &mut ChaCha8Rng,
    hand: Hand,
    dims: usize,
    n: usize,
    label: &str,
    specials: bool,
) -> Hemisphere {
    let mut data: Vec<f32> = (0..n * dims).map(|_| rng.gen_range(-1.0f32..1.0)).collect();
    if specials && data.len() >= 8 {
        let odd = [
            f32::from_bits(0x7fc1_2345),
            -0.0,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::from_bits(1),
            f32::MAX,
            f32::MIN_POSITIVE,
            f32::from_bits(0xffc0_0001),
        ];
        let last = data.len() - odd.len();
        data[..odd.len()].copy_from_slice(&odd);
        data[last..].copy_from_slice(&odd);
    }
    let wavefronts =
        if n > 0 { Array2::from_shape_vec((n, dims), data).unwrap() } else { Array2::zeros((0, dims)) };
    // Energies up to 2.6: some sit above ENERGY_CAP (2.0), so the clamp on
    // load has work to do in both loaders.
    let mut energy: Vec<f32> = (0..n).map(|_| rng.gen_range(0.0f32..2.6)).collect();
    let mut frequency: Vec<f32> = (0..n).map(|_| rng.gen_range(0.05f32..3.0)).collect();
    let mut phase: Vec<f32> = (0..n).map(|_| rng.gen_range(-3.2f32..3.2)).collect();
    if specials && n >= 3 {
        energy[n - 1] = f32::from_bits(0x7fc0_0abc);
        energy[n - 2] = -0.0;
        frequency[n - 1] = f32::INFINITY;
        phase[n - 1] = f32::from_bits(0xffc0_0002);
        phase[n - 2] = -0.0;
    }
    let timestamps: Vec<i64> = (0..n).map(|i| 1_760_000_000_000 + i as i64 * 31_337 - rng.gen_range(0..1000)).collect();
    let mut metadata = Vec::with_capacity(n);
    let mut prev = None;
    for i in 0..n {
        let m = synth_meta(rng, i, label, prev);
        prev = Some(m.id);
        metadata.push(m);
    }
    let mut id_to_index = HashMap::new();
    for (i, m) in metadata.iter().enumerate() {
        id_to_index.insert(m.id, i);
    }
    Hemisphere {
        hand,
        wavefronts,
        energy: Array1::from_vec(energy),
        frequency: Array1::from_vec(frequency),
        phase: Array1::from_vec(phase),
        timestamps,
        metadata,
        id_to_index,
        dims,
        len: n,
        muted: Default::default(),
    }
}

/// A whole chiral medium: both hemispheres, a callosum with a transfer log,
/// scales with non-default weights, and a left-to-right id map.
fn synth_chiral(
    seed: u64,
    right: (usize, usize),
    left: (usize, usize),
    specials: bool,
) -> ChiralMedium {
    let mut rng = ChaCha8Rng::seed_from_u64(seed);
    let right_h = synth_hemisphere(&mut rng, Hand::Right, right.1, right.0, "right", specials);
    let left_h = synth_hemisphere(&mut rng, Hand::Left, left.1, left.0, "left", specials);
    let mut callosum = CorpusCallosum::new();
    callosum.bandwidth = rng.gen_range(0.1f32..4.0);
    callosum.asymmetry = rng.gen_range(-1.0f32..1.0);
    for m in right_h.metadata.iter().take(3) {
        callosum.transfer_log.push(crate::medium::callosum::TransferRecord {
            wavefront_id: m.id,
            direction_label: "right→left".to_string(),
            energy: rng.gen_range(0.0f32..1.0),
            timestamp: 1_760_000_000_000 + rng.gen_range(0..10_000),
        });
    }
    let mut scales = HashMap::new();
    for (i, m) in right_h.metadata.iter().enumerate() {
        let scale = if i % 2 == 0 {
            ChiralScale::deep_memory()
        } else {
            ChiralScale {
                positions: (i % 7) as u8 + 1,
                left_weight: rng.gen_range(0.0f32..9.0),
                right_weight: rng.gen_range(0.0f32..9.0),
            }
        };
        scales.insert(m.id, scale);
    }
    let mut left_to_right = HashMap::new();
    let mut right_to_left = HashMap::new();
    for (l, r) in left_h.metadata.iter().zip(right_h.metadata.iter()) {
        left_to_right.insert(l.id, r.id);
        right_to_left.insert(r.id, l.id);
    }
    ChiralMedium {
        left: left_h,
        right: right_h,
        callosum,
        fano: FanoPlane::new(),
        scales,
        left_to_right,
        right_to_left,
    }
}

// ── comparisons ─────────────────────────────────────────────────────────────

fn bits<'a>(values: impl IntoIterator<Item = &'a f32>) -> Vec<u32> {
    values.into_iter().map(|v| v.to_bits()).collect()
}

fn assert_same_tensor(a: &Array2<f32>, b: &Array2<f32>, ctx: &str) {
    assert_eq!(a.dim(), b.dim(), "{ctx}: tensor shape");
    assert_eq!(a.is_standard_layout(), b.is_standard_layout(), "{ctx}: tensor layout");
    assert!(
        a.iter().zip(b.iter()).all(|(x, y)| x.to_bits() == y.to_bits()),
        "{ctx}: tensor contents differ"
    );
}

fn sorted_index(map: &HashMap<Uuid, usize>) -> Vec<(Uuid, usize)> {
    let mut v: Vec<(Uuid, usize)> = map.iter().map(|(k, v)| (*k, *v)).collect();
    v.sort();
    v
}

fn sorted_ids(map: &HashMap<Uuid, Uuid>) -> Vec<(Uuid, Uuid)> {
    let mut v: Vec<(Uuid, Uuid)> = map.iter().map(|(k, v)| (*k, *v)).collect();
    v.sort();
    v
}

fn assert_same_hemisphere(a: &Hemisphere, b: &Hemisphere, ctx: &str) {
    // Destructured in full so a field added to `Hemisphere` fails to compile
    // here until it is compared.
    let Hemisphere { hand, wavefronts, energy, frequency, phase, timestamps, metadata, id_to_index, dims, len, muted } =
        a;
    // Retraction: derived from the sidecar, not from the file; both loaders
    // must install the same set.
    assert_eq!(**muted, *b.muted, "{ctx}: muted rows");
    assert_eq!(*hand, b.hand, "{ctx}: hand");
    assert_eq!((*dims, *len), (b.dims, b.len), "{ctx}: dims/len");
    assert_same_tensor(wavefronts, &b.wavefronts, ctx);
    assert_eq!(bits(energy), bits(&b.energy), "{ctx}: energy");
    assert_eq!(bits(frequency), bits(&b.frequency), "{ctx}: frequency");
    assert_eq!(bits(phase), bits(&b.phase), "{ctx}: phase");
    assert_eq!(timestamps, &b.timestamps, "{ctx}: timestamps");
    assert_eq!(metadata.len(), b.metadata.len(), "{ctx}: metadata length");
    // Debug covers every field, including the `#[serde(skip)]` ones; bincode
    // covers the bytes a save would write.
    assert_eq!(format!("{metadata:?}"), format!("{:?}", b.metadata), "{ctx}: metadata");
    assert_eq!(
        bincode::serialize(metadata).unwrap(),
        bincode::serialize(&b.metadata).unwrap(),
        "{ctx}: metadata bytes"
    );
    assert_eq!(sorted_index(id_to_index), sorted_index(&b.id_to_index), "{ctx}: id index");
}

fn assert_same_chiral(a: &ChiralMedium, b: &ChiralMedium, ctx: &str) {
    let ChiralMedium { left, right, callosum, fano, scales, left_to_right, right_to_left } = a;
    assert_same_hemisphere(left, &b.left, &format!("{ctx}: left"));
    assert_same_hemisphere(right, &b.right, &format!("{ctx}: right"));
    assert_eq!(
        bincode::serialize(callosum).unwrap(),
        bincode::serialize(&b.callosum).unwrap(),
        "{ctx}: callosum"
    );
    assert_eq!(format!("{fano:?}"), format!("{:?}", b.fano), "{ctx}: fano");
    let scale_rows = |m: &HashMap<Uuid, ChiralScale>| {
        let mut v: Vec<(Uuid, u8, u32, u32)> = m
            .iter()
            .map(|(k, s)| (*k, s.positions, s.left_weight.to_bits(), s.right_weight.to_bits()))
            .collect();
        v.sort();
        v
    };
    assert_eq!(scale_rows(scales), scale_rows(&b.scales), "{ctx}: scales");
    assert_eq!(sorted_ids(left_to_right), sorted_ids(&b.left_to_right), "{ctx}: left_to_right");
    assert_eq!(sorted_ids(right_to_left), sorted_ids(&b.right_to_left), "{ctx}: right_to_left");
}

/// Two wall-clock values written by two loads: equal, or both inside the
/// window in which the loads ran.
fn same_or_in_window(a: i64, b: i64, window: (i64, i64)) -> bool {
    let inside = |t: i64| window.0 <= t && t <= window.1;
    a == b || (inside(a) && inside(b))
}

fn assert_same_flat(a: &Medium, b: &Medium, window: (i64, i64), ctx: &str) {
    let Medium { store, audio_codebook, visual_codebook, total_energy_added, total_energy_dampened, muted, activity } = a;
    assert_eq!(**muted, *b.muted, "{ctx}: flat muted rows");
    assert_eq!(*activity, b.activity, "{ctx}: flat activity modulation");
    assert_eq!((store.len, store.dims), (b.store.len, b.store.dims), "{ctx}: flat len/dims");
    // Capacity is part of the comparison: the whole tensor, spare rows too.
    assert_same_tensor(flat_rows(store), flat_rows(&b.store), &format!("{ctx}: flat"));
    assert_eq!(bits(&store.energy), bits(&b.store.energy), "{ctx}: flat energy");
    assert_eq!(bits(&store.frequency), bits(&b.store.frequency), "{ctx}: flat frequency");
    assert_eq!(bits(&store.phase), bits(&b.store.phase), "{ctx}: flat phase");
    assert_eq!(sorted_index(&store.id_to_index), sorted_index(&b.store.id_to_index), "{ctx}: flat id index");
    assert_eq!(store.timestamps.len(), b.store.timestamps.len(), "{ctx}: flat timestamps length");
    for (i, (x, y)) in store.timestamps.iter().zip(&b.store.timestamps).enumerate() {
        assert!(same_or_in_window(*x, *y, window), "{ctx}: flat timestamp {i}: {x} vs {y}, window {window:?}");
    }
    assert!(
        store.timestamps.windows(2).all(|w| w[0] <= w[1]) == b.store.timestamps.windows(2).all(|w| w[0] <= w[1]),
        "{ctx}: flat timestamp ordering"
    );
    assert_eq!(store.metadata.len(), b.store.metadata.len(), "{ctx}: flat metadata length");
    let epoch = Utc.timestamp_opt(0, 0).unwrap();
    for (i, (x, y)) in store.metadata.iter().zip(&b.store.metadata).enumerate() {
        assert!(
            same_or_in_window(x.created_at.timestamp_millis(), y.created_at.timestamp_millis(), window),
            "{ctx}: flat metadata {i} created_at: {} vs {}",
            x.created_at,
            y.created_at
        );
        let (mut x, mut y) = (x.clone(), y.clone());
        x.created_at = epoch;
        y.created_at = epoch;
        assert_eq!(format!("{x:?}"), format!("{y:?}"), "{ctx}: flat metadata {i}");
    }
    assert_eq!(total_energy_added.to_bits(), b.total_energy_added.to_bits(), "{ctx}: total_energy_added");
    assert_eq!(
        total_energy_dampened.to_bits(),
        b.total_energy_dampened.to_bits(),
        "{ctx}: total_energy_dampened"
    );
    for (name, x, y) in [
        ("audio", audio_codebook, &b.audio_codebook),
        ("visual", visual_codebook, &b.visual_codebook),
    ] {
        assert_eq!(
            (x.input_dim, x.output_dim, x.seed()),
            (y.input_dim, y.output_dim, y.seed()),
            "{ctx}: {name} codebook"
        );
    }
}

fn assert_same_store(a: &HrmStore, b: &HrmStore, window: (i64, i64), ctx: &str) {
    // In full, for the same reason as `assert_same_hemisphere`.
    let HrmStore {
        medium,
        chiral,
        pipeline,
        hrm_path,
        memory_cache,
        dirty,
        retrieval_dirty,
        include_dreams_override,
        readonly,
        new_ids,
        deleted,
        merge_carriers,
        retractions,
        retractions_stamp: _,
        retractions_chain_ok,
        muted,
    } = a;
    assert_eq!(retractions.keys().collect::<Vec<_>>(), b.retractions.keys().collect::<Vec<_>>(), "{ctx}: retractions");
    assert_eq!(*retractions_chain_ok, b.retractions_chain_ok, "{ctx}: retraction chain state");
    assert_eq!(**muted, *b.muted, "{ctx}: store muted rows");
    assert_eq!(chiral.is_some(), b.chiral.is_some(), "{ctx}: chiral present");
    if let (Some(x), Some(y)) = (chiral.as_ref(), b.chiral.as_ref()) {
        assert_same_chiral(x, y, ctx);
    }
    assert_same_flat(medium, &b.medium, window, ctx);
    assert_eq!((&pipeline.stamp, pipeline.adopted), (&b.pipeline.stamp, b.pipeline.adopted), "{ctx}: pipeline");
    assert_eq!(hrm_path, &b.hrm_path, "{ctx}: path");
    assert_eq!(
        (*dirty, *retrieval_dirty, *include_dreams_override, *readonly),
        (b.dirty, b.retrieval_dirty, b.include_dreams_override, b.readonly),
        "{ctx}: flags"
    );
    assert_eq!(new_ids, &b.new_ids, "{ctx}: new_ids");
    assert_eq!(deleted, &b.deleted, "{ctx}: deleted");
    assert_eq!(sorted_ids(merge_carriers), sorted_ids(&b.merge_carriers), "{ctx}: merge_carriers");

    let mut ids_a: Vec<Uuid> = memory_cache.keys().copied().collect();
    let mut ids_b: Vec<Uuid> = b.memory_cache.keys().copied().collect();
    ids_a.sort();
    ids_b.sort();
    assert_eq!(ids_a, ids_b, "{ctx}: cached ids");
    for id in ids_a {
        let (x, y) = (&memory_cache[&id], &b.memory_cache[&id]);
        assert_eq!(bits(&x.vector), bits(&y.vector), "{ctx}: cached vector of {id}");
        assert_eq!(
            (x.amplitude.to_bits(), x.frequency.to_bits(), x.phase.to_bits(), x.decay_rate.to_bits()),
            (y.amplitude.to_bits(), y.frequency.to_bits(), y.phase.to_bits(), y.decay_rate.to_bits()),
            "{ctx}: cached wave parameters of {id}"
        );
        // Every other field, through Debug, without printing 10,000 floats.
        let (mut x, mut y) = (x.clone(), y.clone());
        x.vector.clear();
        y.vector.clear();
        assert_eq!(format!("{x:?}"), format!("{y:?}"), "{ctx}: cached memory {id}");
    }
}

/// Load `path` with the reference loader and the live one and compare the two
/// stores. Returns the live one.
fn load_both_and_compare(path: &Path, ctx: &str) -> HrmStore {
    let t0 = now_ms();
    let mut old = HrmStore::load_reference(pipeline(), path.to_path_buf()).expect("reference load");
    let mut new = HrmStore::load(pipeline(), path.to_path_buf()).expect("load");
    let t1 = now_ms();
    assert_same_store(&old, &new, (t0, t1), ctx);
    // Neither store may write on drop.
    old.set_readonly(true);
    new.set_readonly(true);
    new
}

/// The chiral loaders alone, plus the digest check: what each loader read,
/// saved again, has the same content digest — and, for a file the current
/// writer produced, the digest the file itself carries.
fn chiral_both_and_compare(path: &Path, expect_source_digest: bool, ctx: &str) {
    let old = ChiralMedium::load_reference(path).expect("reference load");
    let new = ChiralMedium::load(path).expect("load");
    assert_same_chiral(&old, &new, ctx);
    let dir = tempfile::tempdir().unwrap();
    let (old_out, new_out) = (dir.path().join("old.hrm"), dir.path().join("new.hrm"));
    old.save(&old_out).unwrap();
    new.save(&new_out).unwrap();
    let (d_old, d_new) = (content_digest(&old_out).unwrap(), content_digest(&new_out).unwrap());
    assert_eq!(d_old, d_new, "{ctx}: content digest of what each loader read");
    if expect_source_digest {
        assert_eq!(d_new, content_digest(path).unwrap(), "{ctx}: content digest against the source file");
    }
}

fn save_fixture(cm: &ChiralMedium, name: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    cm.save(&path).unwrap();
    (dir, path)
}

// ── old loader == new loader ────────────────────────────────────────────────

#[test]
fn empty_stores_load_identically() {
    // No rows at all, at the width a store is born with.
    let cm = synth_chiral(1, (0, WAVEFRONT_DIM), (0, WAVEFRONT_DIM), false);
    let (_d, path) = save_fixture(&cm, "empty.hrm");
    chiral_both_and_compare(&path, true, "empty");
    let store = load_both_and_compare(&path, "empty");
    assert_eq!(store.count(), 0);
    assert_eq!(store.medium.capacity(), 0, "an empty flat view has no capacity");

    // `ChiralMedium::new()`: empty, and 1344 wide.
    let (_d, path) = save_fixture(&ChiralMedium::new(), "new.hrm");
    chiral_both_and_compare(&path, true, "ChiralMedium::new");
    load_both_and_compare(&path, "ChiralMedium::new");

    // A store created and flushed by `HrmStore` with nothing in it.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("born.hrm");
    {
        let mut s = HrmStore::new(pipeline(), path.clone());
        s.mark_dirty();
        s.flush().unwrap();
    }
    assert!(path.exists(), "the empty store was not written");
    chiral_both_and_compare(&path, true, "born empty");
    load_both_and_compare(&path, "born empty");
}

#[test]
fn a_store_with_every_row_kind_in_both_hemispheres_loads_identically() {
    // 13 right rows (capacity lands on 16), 7 left rows, special floats.
    let cm = synth_chiral(2, (13, WAVEFRONT_DIM), (7, WAVEFRONT_DIM), true);
    // The fixture really holds every kind.
    let r = &cm.right.metadata;
    assert!(r.iter().any(|m| m.hallucinated), "no dream row");
    assert!(r.iter().any(|m| m.is_facet && m.parent_id.is_some()), "no facet row");
    assert!(r.iter().any(|m| m.decomposed), "no decomposed parent");
    assert!(r.iter().any(|m| m.provenance.is_some()) && r.iter().any(|m| m.provenance.is_none()));
    assert!(r.iter().any(|m| m.effective_at.is_some()));
    assert!(cm.left.count() > 0 && cm.right.count() > 0);
    assert!(cm.right.energy.iter().any(|e| *e > ENERGY_CAP), "no over-cap energy to clamp");
    assert!(cm.right.wavefronts.iter().any(|v| v.is_nan()), "no NaN in the tensor");

    let (_d, path) = save_fixture(&cm, "mixed.hrm");
    chiral_both_and_compare(&path, true, "mixed");
    let store = load_both_and_compare(&path, "mixed");
    assert_eq!(store.count(), 13);
    assert_eq!(store.medium.capacity(), 16, "13 rows reach capacity 16 by doubling from 8");
    // The loaded store is the fixture, not merely equal to another load.
    let loaded = store.chiral.as_ref().unwrap();
    assert_same_tensor(&loaded.right.wavefronts, &cm.right.wavefronts, "mixed: against the fixture");
    assert_same_tensor(&loaded.left.wavefronts, &cm.left.wavefronts, "mixed: left against the fixture");
    assert_same_tensor(
        &flat_rows(&store.medium.store).slice(ndarray::s![..13, ..]).to_owned(),
        &cm.right.wavefronts,
        "mixed: flat view against the fixture",
    );
    assert!(loaded.right.energy.iter().all(|e| !(*e > ENERGY_CAP)), "an over-cap energy survived the load");
}

#[test]
fn row_counts_around_the_capacity_steps_load_identically() {
    // 1 → capacity 8; 8 → exactly 8 (no spare row); 9 → 16; 17 → 32.
    for (n, cap) in [(1usize, 8usize), (8, 8), (9, 16), (17, 32)] {
        let cm = synth_chiral(10 + n as u64, (n, WAVEFRONT_DIM), (0, WAVEFRONT_DIM), false);
        let (_d, path) = save_fixture(&cm, "steps.hrm");
        chiral_both_and_compare(&path, true, &format!("n={n}"));
        let store = load_both_and_compare(&path, &format!("n={n}"));
        assert_eq!(store.medium.capacity(), cap, "n={n}");
        assert_eq!(store.medium.wavefront_count(), n);
    }
}

#[test]
fn hemispheres_of_different_widths_load_identically() {
    // The left hemisphere may be narrower than the right; only the right
    // feeds the flat view.
    let cm = synth_chiral(3, (6, WAVEFRONT_DIM), (5, 1344), true);
    let (_d, path) = save_fixture(&cm, "widths.hrm");
    chiral_both_and_compare(&path, true, "widths");
    load_both_and_compare(&path, "widths");
}

#[test]
fn a_duplicated_id_in_the_right_hemisphere_loads_identically() {
    // Two right rows carrying one id: the flat view keeps the first and skips
    // the second, and the hemisphere's own index points at the last.
    let mut cm = synth_chiral(4, (9, WAVEFRONT_DIM), (2, WAVEFRONT_DIM), false);
    let dup = cm.right.metadata[1].id;
    let gone = cm.right.metadata[5].id;
    cm.right.metadata[5].id = dup;
    cm.right.id_to_index.remove(&gone);
    cm.right.id_to_index.insert(dup, 5);
    let (_d, path) = save_fixture(&cm, "dup.hrm");
    chiral_both_and_compare(&path, true, "duplicate id");
    let store = load_both_and_compare(&path, "duplicate id");
    assert_eq!(store.medium.wavefront_count(), 8, "the duplicate row must be skipped in the flat view");
    assert_eq!(store.medium.get_wavefront_index(&dup), Some(1), "the first row with the id wins");
}

#[test]
fn a_flat_v1_file_loads_identically() {
    let p = pipeline();
    let mut medium = Medium::new();
    for (i, text) in ["first flat memory", "second flat memory", "third flat memory"].iter().enumerate() {
        medium.store(text, 0.4 + 0.2 * i as f32, &p).unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flat.hrm");
    medium.save(&path).unwrap();
    // v1 converts on load, so its digest is not the v2 digest of a re-save.
    chiral_both_and_compare(&path, false, "v1");
    let store = load_both_and_compare(&path, "v1");
    assert_eq!(store.count(), 3);
}

/// A store produced by the code that writes stores today: inserts through the
/// backend, a dream row, a deletion (swap-remove reorders rows), links,
/// recall counts and repeat counts in their sidecars.
#[test]
fn a_store_written_by_the_current_writer_loads_identically() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kannaka.hrm");
    let p = pipeline();
    let texts = [
        "the harbor light is green",
        "trail seven floods in april",
        "the relay moved to channel nine",
        "a dream about the harbor",
        "the generator needs a new belt",
        "plant seven alarms at dawn",
        "the cabin stove draws badly in fog",
        "sled two has a cracked ski",
        "the witness stands at resonance point",
        "moon trips leave from the stadium",
        "this one is deleted before the save",
    ];
    let mut ids = Vec::new();
    {
        let mut store = HrmStore::new(pipeline(), path.clone());
        for (i, text) in texts.iter().enumerate() {
            let mut m = HyperMemory::new(p.encode_text(text).unwrap(), (*text).to_string());
            m.amplitude = 0.3 + 0.07 * i as f32;
            m.hallucinated = i == 3;
            ids.push(store.insert(m).unwrap());
        }
        assert!(store.delete(&ids[10]).unwrap());
        assert!(store.delete(&ids[4]).unwrap());
        {
            let m = store.get_mut(&ids[0]).unwrap().unwrap();
            m.connections.push(crate::memory::LegacyLink {
                target_id: ids[1],
                strength: 0.75,
                resonance_key: vec![0.25, -0.5],
                span: 2,
            });
            m.retrieval_count = 4;
            m.times_seen = 3;
        }
        {
            let m = store.get_mut(&ids[2]).unwrap().unwrap();
            m.retrieval_count = 1;
            m.amplitude = 0.0; // a ghost
        }
        store.mark_dirty();
        store.flush().unwrap();
    }
    for sidecar in ["links.json", "reactivation.json", "times_seen.json"] {
        assert!(path.with_extension(sidecar).exists(), "the writer left no {sidecar}");
    }

    chiral_both_and_compare(&path, true, "current writer");
    let store = load_both_and_compare(&path, "current writer");
    assert_eq!(store.count(), 9);
    let first = store.get(&ids[0]).unwrap().unwrap();
    assert_eq!((first.connections.len(), first.retrieval_count, first.times_seen), (1, 4, 3));
    assert!(store.get(&ids[3]).unwrap().unwrap().hallucinated);
}

/// A right hemisphere that is not `WAVEFRONT_DIM` wide cannot be mirrored
/// into the flat view; the row-wise fill has always panicked on it. The bulk
/// fill declines such a store and hands it to the row-wise one, so the
/// outcome is the same.
#[test]
fn a_right_hemisphere_of_the_wrong_width_ends_the_same_way() {
    let cm = synth_chiral(5, (2, 64), (0, 64), false);
    let (_d, path) = save_fixture(&cm, "narrow.hrm");
    chiral_both_and_compare(&path, true, "narrow");
    let outcome = |reference: bool| {
        let path = path.clone();
        std::panic::catch_unwind(move || {
            let loaded = if reference {
                HrmStore::load_reference(pipeline(), path)
            } else {
                HrmStore::load(pipeline(), path)
            };
            loaded.map(|mut s| {
                s.set_readonly(true);
                s.count()
            })
            .map_err(|e| e.to_string())
        })
        .map_err(|_| "panicked")
    };
    assert_eq!(outcome(true), outcome(false));
}

// ── the flat-view fill on a store that already has rows ─────────────────────

/// `sync_medium_from_chiral` also runs after every write, on a flat view that
/// already holds rows, may have spare capacity, and may hold a stale row past
/// its live count. Bulk and row-wise must leave the same view there too.
#[test]
fn the_bulk_flat_fill_matches_the_row_wise_one_on_a_live_store() {
    let cm = synth_chiral(6, (6, WAVEFRONT_DIM), (0, WAVEFRONT_DIM), false);
    let (_d, path) = save_fixture(&cm, "live.hrm");

    // Rows to append to the right hemisphere after load, the same in both arms.
    let extra = |count: usize, seed: u64| -> Hemisphere {
        let mut rng = ChaCha8Rng::seed_from_u64(seed);
        synth_hemisphere(&mut rng, Hand::Right, WAVEFRONT_DIM, count, "late", false)
    };
    let append = |store: &mut HrmStore, rows: &Hemisphere| {
        let right = &mut store.chiral.as_mut().unwrap().right;
        let n = right.count();
        let mut data: Vec<f32> = right.wavefronts.slice(ndarray::s![..n, ..]).iter().copied().collect();
        data.extend(rows.wavefronts.iter().copied());
        let total = n + rows.count();
        right.wavefronts = Array2::from_shape_vec((total, WAVEFRONT_DIM), data).unwrap();
        let join = |a: &Array1<f32>, b: &Array1<f32>| {
            Array1::from_vec(a.iter().take(n).chain(b.iter()).copied().collect::<Vec<f32>>())
        };
        right.energy = join(&right.energy, &rows.energy);
        right.frequency = join(&right.frequency, &rows.frequency);
        right.phase = join(&right.phase, &rows.phase);
        right.timestamps.extend(rows.timestamps.iter().copied());
        for (k, m) in rows.metadata.iter().enumerate() {
            right.id_to_index.insert(m.id, n + k);
            right.metadata.push(m.clone());
        }
        right.len = total;
    };

    // Both arms start as copies of one loaded store (read-only, so neither
    // writes the file when dropped).
    let t0 = now_ms();
    let mut base = HrmStore::load_reference(pipeline(), path.clone()).unwrap();
    base.set_readonly(true);
    let arm = || HrmStore {
        medium: base.medium.clone(),
        chiral: base.chiral.clone(),
        pipeline: pipeline(),
        hrm_path: path.clone(),
        memory_cache: HashMap::new(),
        dirty: false,
        retrieval_dirty: false,
        include_dreams_override: None,
        readonly: true,
        new_ids: Vec::new(),
        deleted: Vec::new(),
        merge_carriers: HashMap::new(),
        retractions: Default::default(),
        retractions_stamp: None,
        retractions_chain_ok: true,
        muted: Default::default(),
    };

    // (rows appended, flat rows removed first, expected capacity after)
    //  - 1 row, room to spare: no growth, 6 → 7 of 8.
    //  - 3 rows: grows 8 → 16.
    //  - 30 rows: grows 8 → 64, several doublings in one call.
    //  - a flat row removed first: it is "missing" again and re-appended, and
    //    the swap-remove leaves a stale row past the live count.
    //  - nothing to do.
    for (case, (add, remove_flat, want_cap)) in
        [(1usize, false, 8usize), (3, false, 16), (30, false, 64), (1, true, 8), (4, true, 16), (0, false, 8)]
            .into_iter()
            .enumerate()
    {
        let ctx = format!("case {case} (add {add}, remove_flat {remove_flat})");
        let mut rowwise = arm();
        let mut bulk = arm();
        if remove_flat {
            let victim = cm.right.metadata[2].id;
            assert!(rowwise.medium.remove_wavefront(&victim).unwrap());
            assert!(bulk.medium.remove_wavefront(&victim).unwrap());
        }
        if add > 0 {
            let rows = extra(add, 100 + case as u64);
            append(&mut rowwise, &rows);
            append(&mut bulk, &rows);
        }
        rowwise.sync_medium_from_chiral_rowwise();
        assert!(bulk.sync_medium_from_chiral_bulk(), "{ctx}: the bulk fill declined an ordinary store");
        let t1 = now_ms();
        assert_same_flat(&rowwise.medium, &bulk.medium, (t0, t1), &ctx);
        assert_eq!(bulk.medium.capacity(), want_cap, "{ctx}: capacity");
        assert_eq!(bulk.medium.wavefront_count(), 6 + add, "{ctx}: live rows");
        // And calling it again changes nothing.
        let before = bulk.medium.total_energy_added.to_bits();
        bulk.sync_medium_from_chiral();
        assert_eq!(bulk.medium.wavefront_count(), 6 + add);
        assert_eq!(bulk.medium.total_energy_added.to_bits(), before);
    }
}

// ── a file that should not load fails the same way ──────────────────────────

/// Recompute the trailing digest so a damaged body is no longer caught by the
/// checksum and the parser's own errors surface.
fn reseal(mut bytes: Vec<u8>) -> Vec<u8> {
    if bytes.len() >= 40 {
        let body = bytes.len() - 32;
        let digest = blake3::hash(&bytes[..body]);
        bytes[body..].copy_from_slice(digest.as_bytes());
    }
    bytes
}

/// Would the value-at-a-time reference loader allocate a huge tensor for
/// these bytes? It sizes its buffers from the header counts before it finds
/// the file too short, so a damaged count can ask it for gigabytes (its own
/// guard allows 4 GiB per hemisphere). Those cases are run on the live loader
/// only. Byte sections need no such care: both loaders cap them at 256 MiB.
fn reference_would_overallocate(bytes: &[u8]) -> bool {
    const LIMIT: u64 = 16 * 1024 * 1024;
    let u32_at = |at: usize| -> Option<u64> {
        bytes.get(at..at.checked_add(4)?).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as u64)
    };
    // It only gets as far as a hemisphere header on a v2 file of the right
    // version.
    if bytes.get(..4) != Some(&crate::medium::types::HRM_MAGIC_V2[..]) || u32_at(4) != Some(2) {
        return false;
    }
    let mut pos = 16usize;
    for _ in 0..2 {
        let (Some(dims), Some(n)) = (u32_at(pos + 1), u32_at(pos + 5)) else {
            return false;
        };
        let elems = n.saturating_mul(dims);
        if elems > 1024 * 1024 * 1024 {
            // Past the loaders' own ceiling: both refuse before allocating.
            return false;
        }
        if n > LIMIT || elems > LIMIT {
            return true;
        }
        pos += 9 + (n * dims * 4 + n * 20) as usize;
        let Some(meta_len) = u32_at(pos) else {
            return false;
        };
        pos += 4 + meta_len as usize;
    }
    false
}

/// How a load ended, coarsely: for counting which failures a sweep exercised.
fn kind_of(e: &MediumError) -> &'static str {
    match e {
        MediumError::ChecksumMismatch => "checksum",
        MediumError::Io(_) => "io",
        MediumError::CorruptHrm(_) => "corrupt",
        MediumError::Serialization(_) => "serialization",
        MediumError::InvalidMagic => "magic",
        MediumError::UnsupportedVersion(_) => "version",
        _ => "other",
    }
}

/// Run both loaders on `bytes` and require the same outcome: the same store,
/// or the same error (variant, payload and message). Returns how it ended.
fn compare_on_bytes(dir: &Path, bytes: &[u8], ctx: &str) -> &'static str {
    let path = dir.join("case.hrm");
    std::fs::write(&path, bytes).unwrap();
    let new = ChiralMedium::load(&path);
    if reference_would_overallocate(bytes) {
        // The live loader refuses a section the file cannot hold before
        // allocating it, so it must come back with an error.
        assert!(new.is_err(), "{ctx}: a file with an impossible count loaded");
        return "skipped";
    }
    let old = ChiralMedium::load_reference(&path);
    match (old, new) {
        (Ok(a), Ok(b)) => {
            assert_same_chiral(&a, &b, ctx);
            "loaded"
        }
        (Err(a), Err(b)) => {
            // Debug and Display: the variant, its payload and the message.
            assert_eq!(format!("{a:?} | {a}"), format!("{b:?} | {b}"), "{ctx}: the two loaders failed differently");
            kind_of(&b)
        }
        (Ok(_), Err(b)) => panic!("{ctx}: reference loaded, live failed: {b}"),
        (Err(a), Ok(_)) => panic!("{ctx}: reference failed ({a}), live loaded"),
    }
}

/// A valid file small enough that every byte offset can be visited: two
/// right rows and one left row, two values wide.
fn small_valid_file() -> Vec<u8> {
    let mut cm = synth_chiral(7, (2, 2), (1, 2), false);
    for m in cm.right.metadata.iter_mut().chain(cm.left.metadata.iter_mut()) {
        m.content.truncate(10);
    }
    cm.callosum.transfer_log.truncate(1);
    let (_d, path) = save_fixture(&cm, "small.hrm");
    let good = std::fs::read(&path).unwrap();
    assert!(good.len() > 200 && good.len() < 1200, "fixture size {}", good.len());
    good
}

/// Every truncation of a valid file, with the stale digest (the checksum must
/// catch it) and with the digest recomputed (the parser must). The live
/// loader checks the digest in the same pass that parses, so the thing to
/// prove is that it still reports what the two-pass loader reported: the
/// checksum verdict first, then the parse error, with the same text.
#[test]
fn truncated_files_fail_the_same_way_in_both_loaders() {
    let good = small_valid_file();
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    assert_eq!(compare_on_bytes(dir, &good, "intact"), "loaded");

    let mut seen = std::collections::BTreeMap::<&'static str, usize>::new();
    for len in 0..good.len() {
        // With the stale digest (every third length, and all the short ones
        // where no digest is checked): never loads.
        if len < 48 || len % 3 == 0 {
            let kind = compare_on_bytes(dir, &good[..len], &format!("truncated to {len}"));
            assert_ne!(kind, "loaded", "a file truncated to {len} bytes loaded");
            *seen.entry(kind).or_default() += 1;
        }
        let resealed = reseal(good[..len].to_vec());
        *seen.entry(compare_on_bytes(dir, &resealed, &format!("truncated to {len}, resealed"))).or_default() += 1;
    }
    // Trailing garbage after a valid file, and a file that is only garbage.
    let mut longer = good.clone();
    longer.extend_from_slice(&[0xAB; 57]);
    *seen.entry(compare_on_bytes(dir, &longer, "57 bytes appended")).or_default() += 1;
    *seen.entry(compare_on_bytes(dir, &reseal(longer), "57 bytes appended, resealed")).or_default() += 1;
    *seen.entry(compare_on_bytes(dir, &[0x5A; 300], "garbage")).or_default() += 1;
    *seen.entry(compare_on_bytes(dir, &reseal(vec![0x5A; 300]), "garbage, resealed")).or_default() += 1;

    // The sweep must have exercised the failures a short file produces;
    // otherwise "the same error" proves little.
    for kind in ["checksum", "io", "magic"] {
        assert!(seen.get(kind).copied().unwrap_or(0) > 0, "no {kind} failure was exercised: {seen:?}");
    }
    // Some resealed truncations are valid files and load, in both loaders
    // and to the same store: the file cut before its content-id trailer (the
    // layout every v2 file had before #984) is one.
    assert!(seen.get("loaded").copied().unwrap_or(0) > 0, "no resealed truncation loaded: {seen:?}");
}

/// One byte changed at every offset of a valid file, again with the stale
/// digest and with the digest recomputed. With the digest recomputed the
/// damage reaches the parser: wrong magic, wrong version, wrong hand byte,
/// counts that no longer fit the file, lengths past the caps, metadata that
/// no longer decodes — or a value that simply differs, which must then load
/// to the same store in both.
#[test]
fn files_with_one_byte_changed_end_the_same_way_in_both_loaders() {
    let good = small_valid_file();
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();

    let mut seen = std::collections::BTreeMap::<&'static str, usize>::new();
    for at in 0..good.len() {
        for mask in [0x01u8, 0xff] {
            // The low bit at every offset; all bits at every other one.
            if mask == 0xff && at % 2 == 1 {
                continue;
            }
            let mut bad = good.clone();
            bad[at] ^= mask;
            if mask == 0x01 && at % 8 == 0 {
                let kind = compare_on_bytes(dir, &bad, &format!("byte {at} ^ {mask:#04x}"));
                assert!(
                    kind == "checksum" || kind == "skipped",
                    "byte {at}: a changed byte got past the digest ({kind})"
                );
            }
            let kind = compare_on_bytes(dir, &reseal(bad), &format!("byte {at} ^ {mask:#04x}, resealed"));
            *seen.entry(kind).or_default() += 1;
        }
    }
    for kind in ["loaded", "io", "corrupt", "serialization", "magic", "version"] {
        assert!(seen.get(kind).copied().unwrap_or(0) > 0, "no {kind} outcome was exercised: {seen:?}");
    }
}

/// The same check through `HrmStore::load`, whose error text is what an
/// operator sees and what `swarm serve` logs when a reload fails.
#[test]
fn a_damaged_store_file_reports_the_same_error_from_hrm_store_load() {
    let cm = synth_chiral(8, (4, WAVEFRONT_DIM), (2, WAVEFRONT_DIM), false);
    let (_d, path) = save_fixture(&cm, "store.hrm");
    let good = std::fs::read(&path).unwrap();
    let err = |reference: bool| -> String {
        let r = if reference {
            HrmStore::load_reference(pipeline(), path.clone())
        } else {
            HrmStore::load(pipeline(), path.clone())
        };
        match r {
            Ok(mut s) => {
                s.set_readonly(true);
                "loaded".to_string()
            }
            Err(e) => e.to_string(),
        }
    };
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("half a file (a copy caught mid-write)", good[..good.len() / 2].to_vec()),
        ("one tensor byte changed", {
            let mut b = good.clone();
            b[5000] ^= 0x40;
            b
        }),
        ("cut inside the tensor, resealed", reseal(good[..100_000].to_vec())),
        ("empty file", Vec::new()),
        ("wrong version, resealed", {
            let mut b = good.clone();
            b[4] = 9;
            reseal(b)
        }),
    ];
    for (name, bytes) in cases {
        std::fs::write(&path, &bytes).unwrap();
        let (old, new) = (err(true), err(false));
        assert_ne!(new, "loaded", "{name}: a damaged file loaded");
        assert_eq!(old, new, "{name}");
    }
    // And the intact file still loads after all that.
    std::fs::write(&path, &good).unwrap();
    assert_eq!(err(false), "loaded");
}

// ── timing and peak heap at production size ─────────────────────────────────

/// Load time and peak heap, reference loader against the live one, on a
/// synthetic store the size of the production one: 2 hemispheres x 2,890 rows
/// x 10,000 dims (about 232 MB on disk).
///
/// Ignored: it writes a quarter-gigabyte file and wants the machine to
/// itself. Run it optimised and alone, or the numbers mean nothing:
///
/// ```text
/// cargo test --release --lib bench_load_production_size -- --ignored --nocapture --test-threads=1
/// ```
///
/// `KANNAKA_LOAD_BENCH_ROWS` and `KANNAKA_LOAD_BENCH_RUNS` override the row
/// count per hemisphere (2890) and the number of timed runs per arm (10).
#[test]
#[ignore = "bench: run with --release --ignored --nocapture --test-threads=1"]
fn bench_load_production_size() {
    use std::time::{Duration, Instant};
    let rows: usize =
        std::env::var("KANNAKA_LOAD_BENCH_ROWS").ok().and_then(|v| v.parse().ok()).unwrap_or(2890);
    let runs: usize =
        std::env::var("KANNAKA_LOAD_BENCH_RUNS").ok().and_then(|v| v.parse().ok()).unwrap_or(10);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kannaka.hrm");
    {
        let cm = synth_chiral(2890, (rows, WAVEFRONT_DIM), (rows, WAVEFRONT_DIM), false);
        cm.save(&path).unwrap();
    }
    let file_mb = std::fs::metadata(&path).unwrap().len() as f64 / 1e6;
    println!("[load bench] store: 2 x {rows} rows x {WAVEFRONT_DIM} dims, file {file_mb:.1} MB, {runs} runs per arm");
    println!(
        "[load bench] build: {}",
        if cfg!(debug_assertions) { "DEBUG (timings are not representative)" } else { "release" }
    );

    let mb = |bytes: usize| bytes as f64 / (1024.0 * 1024.0);
    let stats = |times: &[Duration]| -> (f64, f64, f64) {
        let ms: Vec<f64> = times.iter().map(|d| d.as_secs_f64() * 1000.0).collect();
        let mean = ms.iter().sum::<f64>() / ms.len() as f64;
        let min = ms.iter().cloned().fold(f64::INFINITY, f64::min);
        let max = ms.iter().cloned().fold(0.0, f64::max);
        (mean, min, max)
    };
    let report = |name: &str, times: &[Duration], peak: usize, kept: usize| {
        let (mean, min, max) = stats(times);
        println!(
            "[load bench] {name:<34} mean {mean:8.1} ms  min {min:8.1}  max {max:8.1}  | peak heap {:7.1} MiB, kept {:7.1} MiB",
            mb(peak),
            mb(kept)
        );
        mean
    };

    // Warm the page cache so neither arm pays for the first read from disk.
    let _ = std::fs::read(&path).unwrap().len();

    // 1. The chiral medium alone (file → two hemispheres).
    let mut arms = Vec::new();
    for (name, reference) in [("ChiralMedium::load   (before)", true), ("ChiralMedium::load   (after)", false)] {
        let mut times = Vec::new();
        let (mut peak, mut kept) = (0usize, 0usize);
        for _ in 0..runs {
            let base = crate::alloc_meter::live();
            let t = Instant::now();
            let (cm, p) = crate::alloc_meter::peak_during(|| {
                if reference { ChiralMedium::load_reference(&path) } else { ChiralMedium::load(&path) }.unwrap()
            });
            times.push(t.elapsed());
            peak = peak.max(p);
            kept = kept.max(crate::alloc_meter::live() - base);
            drop(cm);
        }
        arms.push(report(name, &times, peak, kept));
    }
    println!("[load bench] ChiralMedium::load speed-up: {:.2}x", arms[0] / arms[1]);

    // 2. The whole store load (file → hemispheres → flat view → cache →
    //    sidecars). The pipeline is built outside the timed region: `load`
    //    takes it as an argument.
    let mut arms = Vec::new();
    for (name, reference) in [("HrmStore::load       (before)", true), ("HrmStore::load       (after)", false)] {
        let mut times = Vec::new();
        let (mut peak, mut kept) = (0usize, 0usize);
        for _ in 0..runs {
            let pl = pipeline();
            let base = crate::alloc_meter::live();
            let t = Instant::now();
            let (store, p) = crate::alloc_meter::peak_during(|| {
                if reference {
                    HrmStore::load_reference(pl, path.clone())
                } else {
                    HrmStore::load(pl, path.clone())
                }
                .unwrap()
            });
            times.push(t.elapsed());
            peak = peak.max(p);
            kept = kept.max(crate::alloc_meter::live() - base);
            let mut store = store;
            store.set_readonly(true);
            drop(store);
        }
        arms.push(report(name, &times, peak, kept));
    }
    println!("[load bench] HrmStore::load speed-up: {:.2}x", arms[0] / arms[1]);

    // 3. Where the rest of the time goes: the parts of a load this change
    //    does not touch.
    let t = Instant::now();
    let m = Medium::new();
    let medium_new = t.elapsed();
    drop(m);
    let t = Instant::now();
    let pl = EncodingPipeline::new(
        Box::new(SimpleHashEncoder::new(384, 42)),
        Codebook::new(384, WAVEFRONT_DIM, 42),
    );
    let pipeline_new = t.elapsed();
    drop(pl);
    println!(
        "[load bench] untouched fixed costs: Medium::new() {:.1} ms (two codebooks, inside every load); one encoding pipeline {:.1} ms (built by the caller, twice per system)",
        medium_new.as_secs_f64() * 1000.0,
        pipeline_new.as_secs_f64() * 1000.0
    );

    // 4. And the two loads agree at this size too.
    let t0 = now_ms();
    let mut old = HrmStore::load_reference(pipeline(), path.clone()).unwrap();
    let mut new = HrmStore::load(pipeline(), path.clone()).unwrap();
    let t1 = now_ms();
    assert_same_store(&old, &new, (t0, t1), "production size");
    old.set_readonly(true);
    new.set_readonly(true);
    println!("[load bench] reference and live loads are identical at this size");
}
