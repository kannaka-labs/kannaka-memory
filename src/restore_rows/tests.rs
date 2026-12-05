use super::*;
use crate::codebook::Codebook;
use crate::encoding::{EncodingPipeline, SimpleHashEncoder};
use crate::hrm_store::HrmStore;
use crate::medium::types::Tier;
use crate::medium::{Medium, WAVEFRONT_DIM};
use crate::store::MediumBackend;

const STAMP: &str = "hash:384:42";

fn pipeline() -> EncodingPipeline {
    EncodingPipeline::new(Box::new(SimpleHashEncoder::new(384, 42)), Codebook::new(384, WAVEFRONT_DIM, 42))
}

/// A store before a prune (`source`, kept aside) and after it (`target`).
struct Fx {
    _dir: tempfile::TempDir,
    source: PathBuf,
    target: PathBuf,
    /// The pruned memories.
    heard: Vec<Uuid>,
    /// A facet row of `heard[0]`, pruned with it.
    facet: Uuid,
    /// Memories the prune left alone.
    kept: Vec<Uuid>,
}

impl Fx {
    fn opts(&self, selection: Selection) -> Options {
        Options {
            source: self.source.clone(),
            target: self.target.clone(),
            selection,
            dry_run: false,
            source_encoder: None,
        }
    }
    fn all_heard(&self) -> Selection {
        Selection { ids: self.heard.clone(), ..Selection::default() }
    }
}

fn fixture() -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let live = dir.path().join("live");
    let keep = dir.path().join("keep");
    std::fs::create_dir_all(&live).unwrap();
    std::fs::create_dir_all(&keep).unwrap();
    std::fs::write(live.join(".encoder"), STAMP).unwrap();
    std::fs::write(keep.join(".encoder"), STAMP).unwrap();
    let target = live.join("kannaka.hrm");
    let source = keep.join("kannaka.hrm.pre-prune.KEEP");

    let p = pipeline();
    let mut m = ChiralMedium::from_medium(&Medium::new());
    let mut kept = Vec::new();
    let mut heard = Vec::new();
    for i in 0..4 {
        kept.push(m.store(&format!("a memory that stays, number {i}"), 0.9, &p).unwrap());
    }
    for i in 0..4 {
        heard.push(m.store(&format!("audio:heard test note {i}"), 0.9, &p).unwrap());
        kept.push(m.store(&format!("another memory that stays, number {i}"), 0.8, &p).unwrap());
    }
    let facet = m.store("a facet of the first heard note", 0.9, &p).unwrap();
    m.link_facets(heard[0], &[facet]);

    // Values the other write paths would not keep.
    let at = |m: &ChiralMedium, id: &Uuid| m.right.id_to_index[id];
    let i0 = at(&m, &heard[0]);
    m.right.energy[i0] = 2.0;
    m.right.metadata[i0].tier = Tier::ShortTerm;
    let i1 = at(&m, &heard[1]);
    m.right.energy[i1] = 1.37;
    m.right.frequency[i1] = 3.25;
    m.right.phase[i1] = f32::from_bits(0x3f9d_70a5);
    m.right.metadata[i1].tier = Tier::ShortTerm;
    m.right.metadata[i1].tags = vec!["radio".into(), "heard".into()];
    m.right.metadata[i1].expires_at = Some(chrono::Utc::now() - chrono::Duration::days(1));
    m.right.metadata[i1].effective_at = Some(chrono::Utc::now() - chrono::Duration::days(9));
    let i2 = at(&m, &heard[2]);
    m.right.energy[i2] = 0.0;
    m.right.timestamps[i2] = 1_700_000_000_123;
    let i3 = at(&m, &heard[3]);
    m.right.metadata[i3].tier = Tier::Pinned;
    m.right.metadata[i3].hallucinated = true;
    if let Some(l) = m.right_to_left.get(&heard[0]).copied() {
        let li = m.left.id_to_index[&l];
        m.left.energy[li] = 1.9;
        m.left.phase[li] = -0.0;
    }
    assert!(heard.iter().any(|h| m.right_to_left.contains_key(h)), "the fixture needs a left twin");
    m.save(&target).unwrap();
    std::fs::copy(&target, &source).unwrap();

    // The prune, through the store's own delete path.
    {
        let mut store = HrmStore::load(pipeline(), target.clone()).unwrap();
        store.set_readonly(false);
        for id in heard.iter().chain(std::iter::once(&facet)) {
            assert!(store.delete(id).unwrap());
        }
        store.flush().unwrap();
    }
    let pruned = ChiralMedium::load(&target).unwrap();
    for id in heard.iter().chain(std::iter::once(&facet)) {
        assert!(!pruned.right.id_to_index.contains_key(id), "the prune must have removed {id}");
    }
    Fx { _dir: dir, source, target, heard, facet, kept }
}

fn rows(h: &Hemisphere) -> Vec<Vec<u8>> {
    (0..h.count()).map(|i| RowImage::read(h, i).bytes()).collect()
}

fn row(h: &Hemisphere, id: &Uuid) -> Vec<u8> {
    RowImage::read(h, h.id_to_index[id]).bytes()
}

fn refusal(r: Result<Outcome, RestoreError>) -> String {
    match r {
        Err(RestoreError::Refused(why)) => why,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn staging_files(target: &Path) -> usize {
    std::fs::read_dir(target.parent().unwrap())
        .unwrap()
        .filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().contains("restore-staging"))
        .count()
}

#[test]
fn prune_then_restore_is_byte_equal_and_touches_nothing_else() {
    let fx = fixture();
    let src = ChiralMedium::load(&fx.source).unwrap();
    let before = ChiralMedium::load(&fx.target).unwrap();
    let mut log = Vec::new();
    let outcome = run(&fx.opts(fx.all_heard()), &mut log).unwrap();
    let log = String::from_utf8(log).unwrap();
    assert!(outcome.wrote, "{log}");
    assert!(!log.contains("audio:heard"), "the report must not carry memory text:\n{log}");
    let after = ChiralMedium::load(&fx.target).unwrap();

    // Every restored row, its facet and every left twin: the source's bytes.
    let restored: Vec<Uuid> = fx.heard.iter().copied().chain(std::iter::once(fx.facet)).collect();
    let mut twins = 0;
    for id in &restored {
        assert_eq!(row(&after.right, id), row(&src.right, id), "right row {id}");
        assert_eq!(
            after.scales.get(id).map(scale_bits),
            src.scales.get(id).map(scale_bits),
            "scale of {id}"
        );
        assert_eq!(after.right_to_left.get(id), src.right_to_left.get(id), "twin id of {id}");
        if let Some(l) = src.right_to_left.get(id) {
            twins += 1;
            assert_eq!(row(&after.left, l), row(&src.left, l), "left twin {l}");
            assert_eq!(after.left_to_right.get(l), Some(id));
        }
    }
    assert!(twins > 0, "no left twin was exercised");
    assert_eq!(outcome.rows_right, restored.len());
    assert_eq!(outcome.rows_left, twins);

    // The values the other paths lose.
    let i0 = after.right.id_to_index[&fx.heard[0]];
    assert_eq!(after.right.energy[i0].to_bits(), 2.0f32.to_bits());
    assert_eq!(after.right.metadata[i0].tier, Tier::ShortTerm);
    assert!(after.right.metadata[i0].decomposed);
    let fi = after.right.id_to_index[&fx.facet];
    assert!(after.right.metadata[fi].is_facet);
    assert_eq!(after.right.metadata[fi].parent_id, Some(fx.heard[0]));
    let i1 = after.right.id_to_index[&fx.heard[1]];
    assert_eq!(after.right.phase[i1].to_bits(), 0x3f9d_70a5);
    assert_eq!(after.right.metadata[i1].tags, vec!["radio".to_string(), "heard".to_string()]);

    // Every row the target had: same place, same bytes.
    let (rb, ra) = (rows(&before.right), rows(&after.right));
    let (lb, la) = (rows(&before.left), rows(&after.left));
    assert_eq!(ra.len(), rb.len() + restored.len());
    assert_eq!(la.len(), lb.len() + twins);
    assert_eq!(&ra[..rb.len()], &rb[..], "a right row the target already had changed");
    assert_eq!(&la[..lb.len()], &lb[..], "a left row the target already had changed");
    assert_eq!(ser(&after.callosum), ser(&before.callosum));
    for id in &fx.kept {
        assert_eq!(after.scales.get(id).map(scale_bits), before.scales.get(id).map(scale_bits));
    }

    let v = outcome.verification.unwrap();
    assert!(v.ok());
    assert_eq!(v.restored_identical, restored.len() + twins);
    assert_eq!(v.untouched_identical, rb.len() + lb.len());
    assert_eq!(outcome.memories.len(), fx.heard.len(), "facets are not announced as memories");
    assert_eq!(staging_files(&fx.target), 0);

    // The store loads and answers for the restored memory.
    let store = HrmStore::load(pipeline(), fx.target.clone()).unwrap();
    assert_eq!(store.count(), ra.len());
    assert_eq!(store.get(&fx.heard[3]).unwrap().unwrap().content, "audio:heard test note 3");

    // A second run finds everything present and refuses.
    let why = refusal(run(&fx.opts(fx.all_heard()), &mut Vec::new()));
    assert!(why.contains("already in the target"), "{why}");
}

#[test]
fn prefix_with_missing_only_selects_exactly_the_pruned_rows() {
    let fx = fixture();
    let sel = Selection { prefix: Some("audio:heard".into()), missing_only: true, ..Selection::default() };
    let outcome = run(&fx.opts(sel.clone()), &mut Vec::new()).unwrap();
    assert_eq!(outcome.memories.len(), fx.heard.len());
    let mut got: Vec<Uuid> = outcome.memories.iter().map(|m| m.id).collect();
    let mut want = fx.heard.clone();
    got.sort();
    want.sort();
    assert_eq!(got, want);
    // Again: nothing is missing any more, nothing is written.
    let before = std::fs::read(&fx.target).unwrap();
    let again = run(&fx.opts(sel), &mut Vec::new()).unwrap();
    assert!(!again.wrote);
    assert_eq!(std::fs::read(&fx.target).unwrap(), before);
}

#[test]
fn dry_run_writes_nothing() {
    let fx = fixture();
    let before = std::fs::read(&fx.target).unwrap();
    let listing = |p: &Path| {
        let mut v: Vec<String> = std::fs::read_dir(p.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    };
    let files = listing(&fx.target);
    let mut opts = fx.opts(fx.all_heard());
    opts.dry_run = true;
    let mut log = Vec::new();
    let outcome = run(&opts, &mut log).unwrap();
    let log = String::from_utf8(log).unwrap();
    assert!(!outcome.wrote);
    assert_eq!(outcome.rows_right, fx.heard.len() + 1);
    assert!(log.contains("would copy") && log.contains("dry run: nothing was written"), "{log}");
    assert_eq!(std::fs::read(&fx.target).unwrap(), before);
    assert_eq!(listing(&fx.target), files);
}

#[test]
fn an_id_already_present_is_refused_and_missing_only_skips_it() {
    let fx = fixture();
    let before = std::fs::read(&fx.target).unwrap();
    let mut ids = fx.heard.clone();
    ids.push(fx.kept[0]);
    let why = refusal(run(&fx.opts(Selection { ids: ids.clone(), ..Selection::default() }), &mut Vec::new()));
    assert!(why.contains(&fx.kept[0].to_string()) && why.contains("never overwritten"), "{why}");
    assert_eq!(std::fs::read(&fx.target).unwrap(), before, "a refusal must write nothing");

    let outcome =
        run(&fx.opts(Selection { ids, missing_only: true, ..Selection::default() }), &mut Vec::new()).unwrap();
    assert_eq!(outcome.skipped_present, 1);
    assert_eq!(outcome.memories.len(), fx.heard.len());
}

#[test]
fn an_unknown_id_a_facet_id_and_an_empty_selection_are_refused() {
    let fx = fixture();
    let before = std::fs::read(&fx.target).unwrap();
    let stranger = Uuid::new_v4();
    let why = refusal(run(&fx.opts(Selection { ids: vec![fx.heard[0], stranger], ..Selection::default() }), &mut Vec::new()));
    assert!(why.contains("not in the source"), "{why}");
    let why = refusal(run(&fx.opts(Selection { ids: vec![fx.facet], ..Selection::default() }), &mut Vec::new()));
    assert!(why.contains("facet row"), "{why}");
    let why = refusal(run(&fx.opts(Selection::default()), &mut Vec::new()));
    assert!(why.contains("no memory was selected"), "{why}");
    let why = refusal(run(
        &fx.opts(Selection { prefix: Some("audio:heard".into()), ..Selection::default() }),
        &mut Vec::new(),
    ));
    assert!(why.contains("--missing-only"), "{why}");
    assert_eq!(std::fs::read(&fx.target).unwrap(), before);
}

/// Put one row of the source into the target by hand, to stage a target
/// that holds part of a memory.
fn plant(fx: &Fx, f: impl FnOnce(&ChiralMedium, &mut ChiralMedium)) {
    let src = ChiralMedium::load(&fx.source).unwrap();
    let mut tgt = ChiralMedium::load(&fx.target).unwrap();
    f(&src, &mut tgt);
    tgt.save(&fx.target).unwrap();
}

#[test]
fn a_partly_present_memory_is_refused() {
    // The facet is there, the memory is not.
    let fx = fixture();
    plant(&fx, |src, tgt| {
        let img = RowImage::read(&src.right, src.right.id_to_index[&fx.facet]);
        append_rows(&mut tgt.right, &[&img]).unwrap();
    });
    let before = std::fs::read(&fx.target).unwrap();
    let sel = Selection { ids: vec![fx.heard[0]], missing_only: true, ..Selection::default() };
    let why = refusal(run(&fx.opts(sel), &mut Vec::new()));
    assert!(why.contains("partly present"), "{why}");
    assert_eq!(std::fs::read(&fx.target).unwrap(), before);

    // The left twin is there, the memory is not.
    let fx = fixture();
    let mut twin_owner = None;
    plant(&fx, |src, tgt| {
        let owner = fx.heard.iter().find(|h| src.right_to_left.contains_key(h)).unwrap();
        let l = src.right_to_left[owner];
        let img = RowImage::read(&src.left, src.left.id_to_index[&l]);
        append_rows(&mut tgt.left, &[&img]).unwrap();
        twin_owner = Some(*owner);
    });
    let sel = Selection { ids: vec![twin_owner.unwrap()], ..Selection::default() };
    let why = refusal(run(&fx.opts(sel), &mut Vec::new()));
    assert!(why.contains("left twin"), "{why}");

    // No row, but a scale left behind.
    let fx = fixture();
    plant(&fx, |src, tgt| {
        tgt.scales.insert(fx.heard[1], src.scales[&fx.heard[1]]);
    });
    let sel = Selection { ids: vec![fx.heard[1]], ..Selection::default() };
    let why = refusal(run(&fx.opts(sel), &mut Vec::new()));
    assert!(why.contains("still holds"), "{why}");
}

#[test]
fn encoder_stamps_must_be_known_and_agree() {
    let fx = fixture();
    let before = std::fs::read(&fx.target).unwrap();
    let source_stamp = fx.source.parent().unwrap().join(".encoder");
    let target_stamp = fx.target.parent().unwrap().join(".encoder");

    std::fs::write(&source_stamp, "ollama:all-minilm:384").unwrap();
    let why = refusal(run(&fx.opts(fx.all_heard()), &mut Vec::new()));
    assert!(why.contains("ollama:all-minilm:384") && why.contains(STAMP), "{why}");

    // Unknown source stamp: refused until stated, and the statement is checked.
    std::fs::remove_file(&source_stamp).unwrap();
    let why = refusal(run(&fx.opts(fx.all_heard()), &mut Vec::new()));
    assert!(why.contains("--source-encoder"), "{why}");
    let mut opts = fx.opts(fx.all_heard());
    opts.source_encoder = Some("hash2:384:42".into());
    let why = refusal(run(&opts, &mut Vec::new()));
    assert!(why.contains("hash2:384:42"), "{why}");

    // A statement that contradicts the file beside the source.
    std::fs::write(&source_stamp, STAMP).unwrap();
    let why = refusal(run(&opts, &mut Vec::new()));
    assert!(why.contains("--source-encoder says"), "{why}");

    // No stamp on the target: nothing to compare with.
    std::fs::remove_file(&target_stamp).unwrap();
    let why = refusal(run(&fx.opts(fx.all_heard()), &mut Vec::new()));
    assert!(why.contains("no .encoder stamp"), "{why}");
    assert_eq!(std::fs::read(&fx.target).unwrap(), before);

    // Stated and equal: goes through.
    std::fs::write(&target_stamp, STAMP).unwrap();
    std::fs::remove_file(&source_stamp).unwrap();
    let mut opts = fx.opts(fx.all_heard());
    opts.source_encoder = Some(STAMP.into());
    assert!(run(&opts, &mut Vec::new()).unwrap().wrote);
}

#[test]
fn a_file_that_is_not_v2_is_refused() {
    let fx = fixture();
    let before = std::fs::read(&fx.target).unwrap();
    // A flat v1 store as the source.
    let v1 = fx.source.with_file_name("flat.hrm");
    let mut flat = Medium::new();
    flat.store("a flat row", 0.5, &pipeline()).unwrap();
    flat.save(&v1).unwrap();
    let mut opts = fx.opts(fx.all_heard());
    opts.source = v1.clone();
    let why = refusal(run(&opts, &mut Vec::new()));
    assert!(why.contains("source") && why.contains("not a .hrm v2"), "{why}");
    // And as the target.
    let mut opts = fx.opts(fx.all_heard());
    opts.target = v1;
    std::fs::write(opts.target.parent().unwrap().join(".encoder"), STAMP).unwrap();
    let why = refusal(run(&opts, &mut Vec::new()));
    assert!(why.contains("target") && why.contains("not a .hrm v2"), "{why}");
    assert_eq!(std::fs::read(&fx.target).unwrap(), before);
}

#[test]
fn different_row_widths_and_a_re_encoded_store_are_refused() {
    let fx = fixture();
    let src = ChiralMedium::load(&fx.source).unwrap();
    let tgt = ChiralMedium::load(&fx.target).unwrap();

    let narrow = ChiralMedium::new();
    assert_ne!(narrow.right.dims, src.right.dims);
    let why = match plan(&src, &narrow, &fx.all_heard()) {
        Err(RestoreError::Refused(w)) => w,
        other => panic!("expected a refusal, got {other:?}"),
    };
    assert!(why.contains("different row widths"), "{why}");

    // Same ids, every shared vector different: a re-encoded store.
    let mut recoded = tgt.clone();
    let first = recoded.right.wavefronts[[0, 0]];
    for i in 0..recoded.right.count() {
        recoded.right.wavefronts[[i, 0]] += 1.0;
    }
    let why = match plan(&src, &recoded, &fx.all_heard()) {
        Err(RestoreError::Refused(w)) => w,
        other => panic!("expected a refusal, got {other:?}"),
    };
    assert!(why.contains("re-encoded"), "{why}");
    // Control: one shared vector still equal is not a refusal.
    recoded.right.wavefronts[[0, 0]] = first;
    let p = plan(&src, &recoded, &fx.all_heard()).unwrap();
    assert_eq!(p.shared_identical_vectors, 1);
}

#[test]
fn a_target_written_meanwhile_is_refused_and_kept() {
    let fx = fixture();
    let target = fx.target.clone();
    let mut written = Vec::new();
    let result = run_inner(&fx.opts(fx.all_heard()), &mut Vec::new(), &mut || {
        // Another process saves the store while the restore is staged.
        let mut other = ChiralMedium::load(&target).unwrap();
        other.store("stored by another writer", 0.9, &pipeline()).unwrap();
        other.save(&target).unwrap();
        written = std::fs::read(&target).unwrap();
    });
    let why = refusal(result);
    assert!(why.contains("another process"), "{why}");
    assert_eq!(std::fs::read(&fx.target).unwrap(), written, "the other writer's file must stand");
    assert_eq!(staging_files(&fx.target), 0, "the staging file must be removed");
}

#[test]
fn the_check_catches_every_kind_of_difference() {
    let fx = fixture();
    let src = ChiralMedium::load(&fx.source).unwrap();
    let mut tgt = ChiralMedium::load(&fx.target).unwrap();
    let p = plan(&src, &tgt, &fx.all_heard()).unwrap();
    let base = baseline(&tgt);
    apply(&mut tgt, &p).unwrap();
    assert!(verify(&tgt, &base, &p).ok());

    let restored = tgt.right.id_to_index[&fx.heard[0]];
    let twin = fx.heard.iter().find_map(|h| tgt.right_to_left.get(h).copied()).unwrap();
    let twin_at = tgt.left.id_to_index[&twin];
    let cases: Vec<(&str, Box<dyn Fn(&mut ChiralMedium)>, &str)> = vec![
        ("energy capped", Box::new(move |m: &mut ChiralMedium| m.right.energy[restored] = 1.0), "energy"),
        ("phase", Box::new(move |m: &mut ChiralMedium| m.right.phase[restored] = f32::from_bits(m.right.phase[restored].to_bits() ^ 1)), "phase"),
        ("frequency", Box::new(move |m: &mut ChiralMedium| m.right.frequency[restored] += 0.5), "frequency"),
        ("one vector element", Box::new(move |m: &mut ChiralMedium| m.right.wavefronts[[restored, 77]] += 1e-6), "vector"),
        ("timestamp", Box::new(move |m: &mut ChiralMedium| m.right.timestamps[restored] += 1), "timestamp"),
        ("tier", Box::new(move |m: &mut ChiralMedium| m.right.metadata[restored].tier = Tier::LongTerm), "tier"),
        ("content", Box::new(move |m: &mut ChiralMedium| m.right.metadata[restored].content.push('x')), "content"),
        ("created_at", Box::new(move |m: &mut ChiralMedium| m.right.metadata[restored].created_at += chrono::Duration::milliseconds(1)), "created_at"),
        ("decomposed flag", Box::new(move |m: &mut ChiralMedium| m.right.metadata[restored].decomposed = false), "decomposed"),
        ("left twin energy", Box::new(move |m: &mut ChiralMedium| m.left.energy[twin_at] *= 0.8), "left twin"),
        ("an old right row", Box::new(|m: &mut ChiralMedium| m.right.wavefronts[[0, 0]] += 1.0), "changed"),
        ("an old left row", Box::new(|m: &mut ChiralMedium| m.left.energy[0] += 0.25), "changed"),
        ("an old row moved", Box::new(|m: &mut ChiralMedium| m.right.metadata.swap(0, 1)), "no longer at place"),
        ("a twin pair lost", Box::new(move |m: &mut ChiralMedium| { m.left_to_right.remove(&twin); }), "twin id map"),
        ("a scale changed", Box::new(|m: &mut ChiralMedium| { let k = *m.scales.keys().next().unwrap(); m.scales.get_mut(&k).unwrap().left_weight += 1.0; }), "scales"),
        ("the callosum changed", Box::new(|m: &mut ChiralMedium| m.callosum.bandwidth += 1.0), "callosum"),
    ];
    for (name, mutate, expect) in cases {
        let mut bad = tgt.clone();
        mutate(&mut bad);
        let v = verify(&bad, &base, &p);
        assert!(!v.ok(), "{name}: not caught");
        assert!(v.mismatches.iter().any(|m| m.contains(expect)), "{name}: {:?}", v.mismatches);
    }
    // A row missing from the written file.
    let mut bad = tgt.clone();
    let last = *bad.right.metadata.last().map(|m| &m.id).unwrap();
    bad.right.remove_wavefront(&last);
    assert!(!verify(&bad, &base, &p).ok());
}

#[test]
fn bit_patterns_survive_the_file_including_nan_and_negative_zero() {
    let fx = fixture();
    let mut src = ChiralMedium::load(&fx.source).unwrap();
    let i = src.right.id_to_index[&fx.heard[2]];
    src.right.phase[i] = f32::from_bits(0x7fc0_0001);
    src.right.frequency[i] = -0.0;
    src.right.energy[i] = 1.999_999_9;
    src.right.wavefronts[[i, 5]] = f32::MIN_POSITIVE / 2.0;
    src.save(&fx.source).unwrap();
    let sel = Selection { ids: vec![fx.heard[2]], ..Selection::default() };
    assert!(run(&fx.opts(sel), &mut Vec::new()).unwrap().wrote);
    let after = ChiralMedium::load(&fx.target).unwrap();
    let j = after.right.id_to_index[&fx.heard[2]];
    assert_eq!(after.right.phase[j].to_bits(), 0x7fc0_0001);
    assert_eq!(after.right.frequency[j].to_bits(), (-0.0f32).to_bits());
    assert_eq!(after.right.energy[j].to_bits(), 1.999_999_9f32.to_bits());
    assert_eq!(after.right.wavefronts[[j, 5]].to_bits(), (f32::MIN_POSITIVE / 2.0).to_bits());
}

#[test]
fn sidecar_entries_are_copied_and_a_link_to_a_missing_row_is_dropped() {
    let fx = fixture();
    let (h0, h1, k0, k1) = (fx.heard[0], fx.heard[1], fx.kept[0], fx.kept[1]);
    let gone = Uuid::new_v4();
    let link = |t: Uuid, s: f32| serde_json::json!({"target_id": t, "strength": s, "resonance_key": [], "span": 1});
    let write = |p: PathBuf, v: serde_json::Value| std::fs::write(p, serde_json::to_vec(&v).unwrap()).unwrap();
    write(
        fx.source.with_extension("links.json"),
        serde_json::json!({
            h0.to_string(): [link(k0, 0.5), link(gone, 0.25), link(h1, 0.75)],
            k1.to_string(): [link(h0, 0.125), link(k0, 0.375)],
            gone.to_string(): [link(h0, 0.9)],
        }),
    );
    write(fx.target.with_extension("links.json"), serde_json::json!({ k1.to_string(): [link(k0, 0.375)] }));
    write(
        fx.source.with_extension("reactivation.json"),
        serde_json::json!({ h0.to_string(): [3, "2026-12-01T00:00:00Z"], k0.to_string(): [9, null] }),
    );
    write(fx.target.with_extension("reactivation.json"), serde_json::json!({ k0.to_string(): [1, null] }));
    write(fx.source.with_extension("times_seen.json"), serde_json::json!({ h1.to_string(): 4 }));

    let mut log = Vec::new();
    assert!(run(&fx.opts(fx.all_heard()), &mut log).unwrap().wrote);
    let log = String::from_utf8(log).unwrap();
    assert!(log.contains("2 copied from restored rows, 1 put back on surviving rows, 1 dropped"), "{log}");

    let read = |p: PathBuf| read_json_map(&p).unwrap();
    let links = read(fx.target.with_extension("links.json"));
    let targets = |id: Uuid| -> Vec<Uuid> {
        links[&id.to_string()].as_array().unwrap().iter().map(|l| link_target(l).unwrap()).collect()
    };
    assert_eq!(targets(h0), vec![k0, h1]);
    assert_eq!(targets(k1), vec![k0, h0]);
    assert!(!links.contains_key(&gone.to_string()));
    let strength = links[&h0.to_string()][0]["strength"].as_f64().unwrap() as f32;
    assert_eq!(strength.to_bits(), 0.5f32.to_bits());

    let react = read(fx.target.with_extension("reactivation.json"));
    assert_eq!(react[&h0.to_string()], serde_json::json!([3, "2026-12-01T00:00:00Z"]));
    assert_eq!(react[&k0.to_string()], serde_json::json!([1, null]), "a surviving row's count is not the restore's to change");
    let seen = read(fx.target.with_extension("times_seen.json"));
    assert_eq!(seen[&h1.to_string()], serde_json::json!(4));

    // The store reads them back onto the restored rows.
    let store = HrmStore::load(pipeline(), fx.target.clone()).unwrap();
    let m = store.get(&h0).unwrap().unwrap();
    assert_eq!(m.retrieval_count, 3);
    assert_eq!(m.connections.len(), 2);
    assert_eq!(store.get(&h1).unwrap().unwrap().times_seen, 4);
}

#[test]
fn without_sidecars_beside_the_source_the_report_says_so() {
    let fx = fixture();
    let mut log = Vec::new();
    run(&fx.opts(fx.all_heard()), &mut log).unwrap();
    let log = String::from_utf8(log).unwrap();
    for what in ["recall counts", "repeat counts", "skip links"] {
        assert!(log.contains(&format!("{what}: no readable")), "{what}:\n{log}");
    }
}

#[test]
fn ids_parse_from_a_list_or_a_file() {
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    assert_eq!(parse_ids(&format!("{a},{b}")).unwrap(), vec![a, b]);
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("ids.txt");
    std::fs::write(&f, format!("# the 07:37Z prune\n{a}\n\n{b}  # second\n")).unwrap();
    assert_eq!(parse_ids(f.to_str().unwrap()).unwrap(), vec![a, b]);
    assert!(parse_ids("not-an-id").is_err());
    assert!(parse_ids(",").is_err());
}
