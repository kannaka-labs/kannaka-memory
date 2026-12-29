//! What may leave this node in an answer to someone else: the open recall and
//! neighbours subjects, and the sealed link.
//!
//! `KANNAKA.recall.<agent>` and `KANNAKA.neighbors.<agent>` answer with full
//! memory text. Two kinds of memory must not travel that way: a private
//! message, and a memory that has been retracted (muted). A row a dream made
//! must not either: it quotes the memories it came from, and the store does
//! not keep which ones they were.
//!
//! [`recall_open`] takes these out BEFORE the search, not after it. A row
//! left out afterwards still shows: it takes a place, or it is the only match
//! for a word, and a caller who tries one word at a time learns which words
//! are in a memory held back. For the same reason the caller is not told that
//! something was left out. None of these can be the anchor of a neighbours
//! request. [`row`] checks again as each row is written.
//!
//! A memory whose id is on the hold list (`crate::hold_list`) is treated as a
//! private message everywhere here, whatever its label says.
//!
//! This is about what leaves on the bus. A local recall is untouched: a
//! retracted memory is still returned there with its text, marked, beside
//! the memory that corrects it. Withdrawing the retraction returns the text
//! to the bus.
//!
//! This holds for every requester. A responder cannot know who is asking: a
//! NATS message carries a subject, a reply subject and a payload, and the
//! requester chooses all three, so nothing in a request proves which user
//! sent it. Services on the same host that need the text read the store
//! directly.

use crate::attribution::PREFIX_SAID_PRIVATELY;
use crate::hold_list::HoldList;
use crate::memory::HyperMemory;
use crate::openclaw::{KannakaMemorySystem, RecallResult, SystemError};

/// Key present on a row whose text was held back; its value says why.
pub const WITHHELD_KEY: &str = "content_withheld";
/// Value of [`WITHHELD_KEY`] for a private message.
pub const WITHHELD_PRIVATE: &str = "private";
/// Value of [`WITHHELD_KEY`] for a retracted (muted) memory.
pub const WITHHELD_RETRACTED: &str = "retracted";

/// True for a memory whose words do not leave on the bus. Today: a private
/// message (`[Provenance: said in a private message under my name ...`). A
/// later private provenance label is added here and nowhere else.
pub fn is_private(content: &str) -> bool {
    content.trim_start().starts_with(PREFIX_SAID_PRIVATELY)
}

/// Why a row's text does not leave on the bus, or `None` when it may.
/// `retracted` is whether a retraction is in force for the row.
pub fn withheld_reason(content: &str, retracted: bool) -> Option<&'static str> {
    if is_private(content) {
        Some(WITHHELD_PRIVATE)
    } else if retracted {
        Some(WITHHELD_RETRACTED)
    } else {
        None
    }
}

/// The memories an answer to someone else may be made from. Facet rows are left
/// out because each is a piece of a memory that is judged whole, and carries
/// no label of its own. Expired and bookkeeping rows are never an answer.
/// Call `refresh_retractions` on the store first.
fn open_memories(sys: &KannakaMemorySystem) -> Result<Vec<&HyperMemory>, SystemError> {
    let store = &sys.engine.store;
    let facets = store.facet_row_ids();
    let as_of = KannakaMemorySystem::recall_drops_expired().then(crate::medium::hemisphere::recall_now);
    let held = store.hold_list();
    let mut open = sys.all_memories()?;
    open.retain(|m| {
        withheld_reason(&m.content, store.is_muted(&m.id)).is_none()
            && !held.holds(&m.id)
            && !m.hallucinated
            && !facets.contains(&m.id)
            && !m.content.starts_with("__consolidation")
            && !as_of.is_some_and(|at| KannakaMemorySystem::expired_as_of(m, at))
    });
    Ok(open)
}

/// Recall for someone else: up to `top_k` memories, searched among those that
/// may leave and no others. The held-back ones are not scored, so they change
/// neither the answer nor their own strength.
///
/// `by_words` tries the memories that share a word with the query first, as
/// the recall and link subjects do. Without it, or when no word matches, every
/// memory that may leave is scored.
pub fn recall_open(
    sys: &mut KannakaMemorySystem,
    query: &str,
    top_k: usize,
    by_words: bool,
) -> Result<Vec<RecallResult>, SystemError> {
    sys.engine.store.refresh_retractions();
    let open = open_memories(sys)?;
    let mut beam = Vec::new();
    if by_words {
        beam = crate::agent::attention_beam_among(&open, query, crate::agent::DEFAULT_ATTENTION_BEAM);
    }
    if beam.is_empty() {
        beam = open.iter().map(|m| m.id).collect();
    }
    let mut rows = sys.recall_with_beam(&beam, query, top_k)?;
    // A retraction or a hold written since the search began.
    let held = sys.engine.store.hold_list();
    rows.retain(|r| withheld_reason(&r.content, r.retracted.is_some()).is_none() && !held.holds(&r.id));
    rows.truncate(top_k);
    Ok(rows)
}

/// The memories put before the model when somebody else asks. Her wish of
/// 2026-12-23: a private message is not shown to her then at all, so she cannot
/// repeat it by accident.
///
/// Left out before the search, as in [`recall_open`]: private messages, the
/// pieces of any split memory (a piece carries no label), and rows a dream made
/// (they quote memories without saying which). A retracted memory stays, marked,
/// with its correction beside it, so she can still say that she took it back;
/// a correction that is itself private is left out.
///
/// `beam` keeps the memories that share a word with the query, at most that
/// many, and returns nothing when none does. `None` scores every open memory.
pub fn recall_for_asker(
    sys: &mut KannakaMemorySystem,
    query: &str,
    top_k: usize,
    beam: Option<usize>,
) -> Result<Vec<RecallResult>, SystemError> {
    let candidates: Vec<uuid::Uuid> = {
        let facets = sys.engine.store.facet_row_ids();
        let held = sys.engine.store.hold_list();
        let mut shown = sys.all_memories()?;
        shown.retain(|m| may_be_shown(m, &held) && !facets.contains(&m.id));
        match beam {
            Some(size) => crate::agent::attention_beam_among(&shown, query, size),
            None => shown.iter().map(|m| m.id).collect(),
        }
    };
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let mut rows = sys.recall_with_beam(&candidates, query, top_k)?;
    let store = &sys.engine.store;
    let held = store.hold_list();
    rows.retain(|r| store.get(&r.id).ok().flatten().is_some_and(|m| may_be_shown(m, &held)));
    Ok(rows)
}

fn may_be_shown(m: &HyperMemory, held: &HoldList) -> bool {
    !is_private(&m.content) && !m.hallucinated && !held.holds(&m.id)
}

/// How strongly the field answers `query`, for deciding whether to answer a
/// broadcast at all. Read from the best memory that may be shown, so whether
/// she answers does not tell a stranger what a private message says.
pub fn resonance_for_asker(sys: &mut KannakaMemorySystem, query: &str) -> f32 {
    const LOOK: usize = 32;
    let facets = sys.engine.store.facet_row_ids();
    let rows = sys.recall(query, LOOK).unwrap_or_default();
    let store = &sys.engine.store;
    let held = store.hold_list();
    rows.iter()
        .find(|r| {
            !facets.contains(&r.id)
                && store.get(&r.id).ok().flatten().is_some_and(|m| may_be_shown(m, &held))
        })
        .map_or(0.0, |r| r.strength)
}

/// The text a neighbours request may anchor on, by memory id. `None` for an
/// id that is not in the store, for a private message, for a retracted memory,
/// for a row a dream made and for a facet row alike, so the caller gives all
/// the same answer and a refusal does not confirm that the id exists. Re-reads the retractions first, so a
/// retraction or a withdrawal written since the last recall counts.
pub fn anchor_text(store: &mut dyn crate::store::MediumBackend, id: &uuid::Uuid) -> Option<String> {
    store.refresh_retractions();
    if store.is_muted(id) || store.facet_row_ids().contains(id) || store.hold_list().holds(id) {
        return None;
    }
    let m = store.get(id).ok().flatten()?;
    if is_private(&m.content) || m.hallucinated {
        return None;
    }
    Some(m.content.clone())
}

/// One memory, whole, by its id, with where it came from (Kannaka's wish, 2026-12-28: to read a memory through instead of
/// the cut start of it). The text is never shortened here. `None` for every memory [`recall_open`] would leave out and
/// for an id that is not in the store alike, so a refusal does not confirm that the id exists. Reading does not
/// strengthen the memory or count as a recall of it.
pub fn open_whole(sys: &mut KannakaMemorySystem, id: &uuid::Uuid) -> Option<serde_json::Value> {
    let content = anchor_text(&mut *sys.engine.store, id)?;
    let m = sys.engine.store.get(id).ok().flatten()?;
    let as_of = KannakaMemorySystem::recall_drops_expired().then(crate::medium::hemisphere::recall_now);
    if m.content.starts_with("__consolidation") || as_of.is_some_and(|at| KannakaMemorySystem::expired_as_of(m, at)) {
        return None;
    }
    Some(serde_json::json!({
        "id": m.id.to_string(),
        "chars": content.chars().count(),
        "created_at": m.created_at.to_rfc3339(),
        "updated_at": m.updated_at.map(|t| t.to_rfc3339()),
        "effective_at": m.effective_at.map(|t| t.to_rfc3339()),
        "origin_agent": m.origin_agent,
        "disputed": m.disputed,
        "content": content,
    }))
}

/// One row of a bus reply.
///
/// Text may leave: `id`, `content`, `strength`, then every key of `extra`.
/// Private or retracted: `id`, `strength` and [`WITHHELD_KEY`] only. `extra`
/// is dropped whole, so a later caller cannot add a text-derived field to it
/// by mistake.
pub fn row(
    id: &str,
    content: &str,
    strength: f32,
    retracted: bool,
    extra: serde_json::Value,
) -> serde_json::Value {
    if let Some(why) = withheld_reason(content, retracted) {
        return serde_json::json!({
            "id": id,
            "strength": strength,
            WITHHELD_KEY: why,
        });
    }
    let mut out = serde_json::Map::new();
    out.insert("id".into(), serde_json::json!(id));
    out.insert("content".into(), serde_json::json!(content));
    out.insert("strength".into(), serde_json::json!(strength));
    if let serde_json::Value::Object(more) = extra {
        for (k, v) in more {
            out.entry(k).or_insert(v);
        }
    }
    serde_json::Value::Object(out)
}

/// One recall result as a row of a bus reply. Reads the retraction mark off
/// the result itself, so a responder cannot forget to pass it.
pub fn result_row(r: &crate::openclaw::RecallResult, extra: serde_json::Value) -> serde_json::Value {
    row(&r.id.to_string(), &r.content, r.strength, r.retracted.is_some(), extra)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRIVATE: &str = "[Provenance: said in a private message under my name on nostr at \
                           2026-12-10T10:00:00Z] quillwort zebrafinch, only for you";
    const PUBLIC: &str = "[Provenance: said publicly under my name on bluesky at \
                          2026-12-10T10:00:00Z] the tide table is posted";

    fn extra() -> serde_json::Value {
        serde_json::json!({ "similarity": 0.8, "age_hours": 3.0, "phase": 0.2, "layer": 1 })
    }

    #[test]
    fn a_private_row_is_id_and_strength_and_the_marker_only() {
        let r = row("id-1", PRIVATE, 0.75, false, extra());
        let obj = r.as_object().expect("object");
        let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["content_withheld", "id", "strength"]);
        assert_eq!(r["id"], "id-1");
        assert_eq!(r["strength"], 0.75);
        assert_eq!(r[WITHHELD_KEY], WITHHELD_PRIVATE);
    }

    #[test]
    fn no_word_of_a_private_row_is_in_what_is_sent() {
        let wire = row("id-1", PRIVATE, 0.75, false, extra()).to_string();
        for w in ["quillwort", "zebrafinch", "only for you", "nostr", "Provenance"] {
            assert!(!wire.contains(w), "`{w}` reached the wire: {wire}");
        }
    }

    #[test]
    fn a_row_that_is_not_private_keeps_its_text_and_fields() {
        for content in [PUBLIC, "a plain note about the harbour"] {
            let r = row("id-2", content, 0.5, false, extra());
            assert_eq!(r["content"], content);
            assert_eq!(r["id"], "id-2");
            assert_eq!(r["strength"], 0.5);
            assert_eq!(r["similarity"], 0.8);
            assert_eq!(r["age_hours"], 3.0);
            assert_eq!(r["phase"], 0.2);
            assert_eq!(r["layer"], 1);
            assert!(r.get(WITHHELD_KEY).is_none());
        }
    }

    #[test]
    fn extra_cannot_replace_the_id_text_or_strength() {
        let r = row(
            "id-3",
            "plain",
            0.4,
            false,
            serde_json::json!({ "id": "other", "content": "other", "strength": 9.0 }),
        );
        assert_eq!(r["id"], "id-3");
        assert_eq!(r["content"], "plain");
        assert_eq!(r["strength"], 0.4_f32 as f64);
    }

    #[test]
    fn a_retracted_row_is_id_and_strength_and_its_own_marker() {
        let r = row("id-4", "the quillwort ferry leaves at nine", 0.6, true, extra());
        let mut keys: Vec<&str> = r.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["content_withheld", "id", "strength"]);
        assert_eq!(r[WITHHELD_KEY], WITHHELD_RETRACTED);
        assert!(!r.to_string().contains("quillwort"), "{r}");
        // A private message that is also retracted stays marked private.
        assert_eq!(row("id-5", PRIVATE, 0.6, true, extra())[WITHHELD_KEY], WITHHELD_PRIVATE);
    }

    // ---- over a real store, with a real retraction record ----

    const WRONG: &str = "a holographic memory keeps each fragment in exactly one place";
    const RIGHT: &str = "the kettle on the stove whistles when the water boils";

    fn temp_sys(tag: &str) -> (crate::openclaw::KannakaMemorySystem, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("kannaka_busrows_{tag}_{}", uuid::Uuid::new_v4()));
        let mut sys = crate::openclaw::KannakaMemorySystem::init(dir.clone()).unwrap();
        sys.set_swarm_publish(false);
        (sys, dir)
    }

    /// Every result of her own recall through [`row`], the last check.
    fn sent(sys: &mut crate::openclaw::KannakaMemorySystem, q: &str) -> Vec<serde_json::Value> {
        sys.recall(q, 5)
            .unwrap()
            .iter()
            .map(|r| result_row(r, extra()))
            .collect()
    }

    fn find<'a>(rows: &'a [serde_json::Value], id: &uuid::Uuid) -> &'a serde_json::Value {
        let id = id.to_string();
        rows.iter().find(|r| r["id"] == id.as_str()).unwrap_or_else(|| panic!("no row {id}: {rows:?}"))
    }

    #[test]
    fn a_retracted_memory_goes_out_without_its_words_and_withdrawal_brings_them_back() {
        use crate::retraction::{sidecar_path, test_write, Kind};
        let (mut sys, dir) = temp_sys("retract");
        let wrong = sys.remember(WRONG).unwrap();
        let right = sys.remember(RIGHT).unwrap();
        sys.save().unwrap();
        let sidecar = sidecar_path(&dir.join("kannaka.hrm"));

        // Before: an ordinary row, text and all.
        let before = sent(&mut sys, WRONG);
        assert_eq!(find(&before, &wrong)["content"], WRONG);
        // The row as it stands when the retraction is written (an ordinary
        // recall, like the one above, may raise an unretracted memory).
        let row_before = sys.engine.store.get(&wrong).unwrap().unwrap().clone();

        // Retracted: the id and strength go out, the words do not. The
        // memory that corrects it travels with its own text.
        test_write(&sidecar, Kind::Retract, wrong, WRONG, Some(right));
        let during = sent(&mut sys, WRONG);
        let w = find(&during, &wrong);
        let mut keys: Vec<&str> = w.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["content_withheld", "id", "strength"]);
        assert_eq!(w[WITHHELD_KEY], WITHHELD_RETRACTED);
        assert_eq!(find(&during, &right)["content"], RIGHT);
        let wire = serde_json::Value::Array(during).to_string();
        assert!(!wire.contains("holographic") && !wire.contains("fragment"), "{wire}");

        // It cannot anchor a neighbours request, and reads as a missing id.
        assert_eq!(anchor_text(&mut *sys.engine.store, &wrong), None);
        assert_eq!(anchor_text(&mut *sys.engine.store, &uuid::Uuid::new_v4()), None);
        assert_eq!(anchor_text(&mut *sys.engine.store, &right).as_deref(), Some(RIGHT));

        // Her own local recall is as it was: the text, marked, with the
        // correction beside it.
        let local = sys.recall(WRONG, 1).unwrap();
        assert_eq!(local[0].id, wrong);
        assert_eq!(local[0].content, WRONG);
        assert!(local[0].retracted.is_some());
        assert_eq!(local[1].id, right);
        assert_eq!(local[1].corrects, Some(wrong));

        // The record is beside the store and the memory's own row is as it
        // was: same words, same vector, same amplitude.
        assert!(sidecar.exists());
        let row_now = sys.engine.store.get(&wrong).unwrap().unwrap();
        assert_eq!(row_now.content, row_before.content);
        assert_eq!(row_now.vector, row_before.vector);
        assert_eq!(row_now.amplitude.to_bits(), row_before.amplitude.to_bits());

        // Withdrawn: the words go out again and it can anchor again.
        test_write(&sidecar, Kind::Withdraw, wrong, WRONG, None);
        let after = sent(&mut sys, WRONG);
        assert_eq!(find(&after, &wrong)["content"], WRONG);
        assert!(find(&after, &wrong).get(WITHHELD_KEY).is_none());
        assert_eq!(anchor_text(&mut *sys.engine.store, &wrong).as_deref(), Some(WRONG));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// No recall between the record and the request: the anchor check reads
    /// the retractions itself.
    #[test]
    fn a_retraction_written_a_moment_ago_already_stops_the_anchor() {
        use crate::retraction::{sidecar_path, test_write, Kind};
        let (mut sys, dir) = temp_sys("anchor_fresh");
        let wrong = sys.remember(WRONG).unwrap();
        sys.save().unwrap();
        let sidecar = sidecar_path(&dir.join("kannaka.hrm"));
        assert_eq!(anchor_text(&mut *sys.engine.store, &wrong).as_deref(), Some(WRONG));
        test_write(&sidecar, Kind::Retract, wrong, WRONG, None);
        assert_eq!(anchor_text(&mut *sys.engine.store, &wrong), None);
        test_write(&sidecar, Kind::Withdraw, wrong, WRONG, None);
        assert_eq!(anchor_text(&mut *sys.engine.store, &wrong).as_deref(), Some(WRONG));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A facet row holds one sentence of a memory without the label at its
    /// start. It is not searched, so its words are not found either.
    #[test]
    fn the_pieces_of_a_private_message_are_not_searched() {
        let _on = crate::facet::decompose_for_test(true);
        let (mut sys, dir) = temp_sys("facets");
        sys.remember(&format!(
            "{PRIVATE}. The zebrafinch keeper hid the brass key under the stair. \
             The harbour master never learned where the lantern went."
        ))
        .unwrap();
        let open = "bread is baked before sunrise";
        sys.remember(open).unwrap();
        let pieces = sys.engine.store.facet_row_ids();
        assert!(!pieces.is_empty(), "the message was not split, so this test shows nothing");
        for id in &pieces {
            assert_eq!(anchor_text(&mut *sys.engine.store, id), None);
        }
        for by_words in [true, false] {
            let rows = recall_open(&mut sys, "brass key lantern", 5, by_words).unwrap();
            let texts: Vec<&str> = rows.iter().map(|r| r.content.as_str()).collect();
            assert_eq!(texts, [open]);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_private_message_is_not_shown_to_her_when_somebody_else_asks() {
        let _on = crate::facet::decompose_for_test(true);
        let (mut sys, dir) = temp_sys("asker");
        let private = format!(
            "{PRIVATE}. The zebrafinch keeper hid the brass key under the stair. \
             The harbour master never learned where the lantern went."
        );
        sys.remember(&private).unwrap();
        let open = "a brass lantern hangs in the ferry office";
        sys.remember(open).unwrap();
        for beam in [Some(64), None] {
            let rows = recall_for_asker(&mut sys, "brass key lantern zebrafinch", 8, beam).unwrap();
            let texts: Vec<&str> = rows.iter().map(|r| r.content.as_str()).collect();
            assert_eq!(texts, [open], "beam {beam:?}");
        }
        // A word only the private message has finds nothing.
        assert!(recall_for_asker(&mut sys, "quillwort", 8, Some(64)).unwrap().is_empty());
        // Her own recall still has it.
        assert!(sys.recall("quillwort zebrafinch", 8).unwrap().iter().any(|r| is_private(&r.content)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_broadcast_is_not_weighed_by_a_private_message() {
        let (mut sys, dir) = temp_sys("gate");
        sys.remember(PRIVATE).unwrap();
        assert!(sys.recall(PRIVATE, 1).unwrap()[0].strength > 0.0);
        assert_eq!(resonance_for_asker(&mut sys, PRIVATE), 0.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_retracted_memory_is_still_shown_marked_but_not_a_private_correction() {
        use crate::retraction::{sidecar_path, test_write, Kind};
        let (mut sys, dir) = temp_sys("asker_retract");
        let wrong = sys.remember(WRONG).unwrap();
        let private = sys.remember(PRIVATE).unwrap();
        sys.save().unwrap();
        test_write(&sidecar_path(&dir.join("kannaka.hrm")), Kind::Retract, wrong, WRONG, Some(private));
        assert!(sys.recall(WRONG, 1).unwrap().iter().any(|r| r.id == private), "the correction rides along");
        let rows = recall_for_asker(&mut sys, WRONG, 1, None).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, wrong);
        assert!(rows[0].retracted.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_private_message_cannot_anchor_and_reads_as_a_missing_id() {
        let (mut sys, dir) = temp_sys("anchor");
        let private = sys.remember(PRIVATE).unwrap();
        let open = sys.remember("the tide table is on the harbour office door").unwrap();
        assert_eq!(anchor_text(&mut *sys.engine.store, &private), None);
        assert!(anchor_text(&mut *sys.engine.store, &open).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Held by id: treated as private everywhere, text and label untouched, and
    /// undone by taking the id out. No restart, no recall in between.
    #[test]
    fn a_memory_on_the_hold_list_is_private_until_its_id_is_taken_out() {
        let _on = crate::facet::decompose_for_test(true);
        let (mut sys, dir) = temp_sys("held");
        let text = format!(
            "{PUBLIC}. The zebrafinch keeper hid the brass key under the stair. \
             The harbour master never learned where the lantern went."
        );
        let held = sys.remember(&text).unwrap();
        let open = "a brass lantern hangs in the ferry office";
        let other = sys.remember(open).unwrap();
        sys.save().unwrap();
        let list = crate::hold_list::sidecar_path(&dir.join("kannaka.hrm"));
        let query = "brass key lantern zebrafinch";
        fn seen(sys: &mut KannakaMemorySystem, query: &str) -> Vec<Vec<uuid::Uuid>> {
            let ids = |r: Vec<RecallResult>| r.iter().map(|r| r.id).collect::<Vec<_>>();
            vec![
                ids(recall_open(sys, query, 8, true).unwrap()),
                ids(recall_open(sys, query, 8, false).unwrap()),
                ids(recall_for_asker(sys, query, 8, Some(64)).unwrap()),
                ids(recall_for_asker(sys, query, 8, None).unwrap()),
            ]
        }
        let all_show = |sys: &mut KannakaMemorySystem| {
            seen(sys, query).iter().all(|r| r.contains(&held) && r.contains(&other))
        };
        assert!(all_show(&mut sys), "before the list both are found");
        assert_eq!(anchor_text(&mut *sys.engine.store, &held).as_deref(), Some(text.as_str()));

        std::fs::write(&list, format!("# until she decides\n{held}\n")).unwrap();
        for rows in seen(&mut sys, query) {
            assert_eq!(rows, [other]);
        }
        // A word only the held memory has answers like a word found nowhere.
        assert!(recall_for_asker(&mut sys, "zebrafinch", 8, Some(64)).unwrap().is_empty());
        assert_eq!(anchor_text(&mut *sys.engine.store, &held), None);
        assert!(anchor_text(&mut *sys.engine.store, &other).is_some());
        // Her own recall and the memory itself are as they were.
        assert!(sys.recall(query, 8).unwrap().iter().any(|r| r.id == held && r.content == text));
        assert_eq!(sys.engine.store.get(&held).unwrap().unwrap().content, text);

        // A list that cannot be trusted lets nothing out.
        std::fs::write(&list, "not an id\n").unwrap();
        assert!(seen(&mut sys, query).iter().all(|r| r.is_empty()));
        assert_eq!(resonance_for_asker(&mut sys, query), 0.0);

        std::fs::write(&list, "# decided\n").unwrap();
        assert!(all_show(&mut sys), "taking the id out undoes it");
        std::fs::remove_file(&list).unwrap();
        assert!(all_show(&mut sys));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_broadcast_is_not_weighed_by_a_held_memory() {
        let (mut sys, dir) = temp_sys("held_gate");
        let id = sys.remember(PUBLIC).unwrap();
        sys.save().unwrap();
        assert!(resonance_for_asker(&mut sys, PUBLIC) > 0.0);
        std::fs::write(crate::hold_list::sidecar_path(&dir.join("kannaka.hrm")), id.to_string()).unwrap();
        assert_eq!(resonance_for_asker(&mut sys, PUBLIC), 0.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn private_means_the_private_message_label_at_the_start() {
        assert!(is_private(PRIVATE));
        assert!(is_private(&format!("  \n{PRIVATE}")));
        assert!(!is_private(PUBLIC));
        assert!(!is_private("[Provenance: said on air at 2026-12-10] good evening"));
        assert!(!is_private("she mentioned [Provenance: said in a private message under my name"));
        assert!(!is_private(""));
    }

    #[test]
    fn a_memory_opens_whole_by_id_and_a_held_back_one_answers_like_an_unknown_id() {
        let dir = std::env::temp_dir().join(format!("kannaka-open-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut sys = KannakaMemorySystem::init(dir.clone()).unwrap();
        let long = format!("the ferry log {}THE END", "é long line. ".repeat(2000));
        let open = sys.remember(&long).unwrap();
        let private = sys.remember(PRIVATE).unwrap();
        let got = open_whole(&mut sys, &open).expect("an open memory");
        assert_eq!(got["content"], long.as_str());
        assert_eq!(got["chars"], long.chars().count());
        assert_eq!(got["id"], open.to_string());
        assert!(got["created_at"].as_str().is_some_and(|t| t.starts_with("20")));
        assert!(open_whole(&mut sys, &private).is_none());
        assert!(open_whole(&mut sys, &uuid::Uuid::new_v4()).is_none());
        std::fs::write(crate::hold_list::sidecar_path(&dir.join("kannaka.hrm")), open.to_string()).unwrap();
        assert!(open_whole(&mut sys, &open).is_none(), "on the hold list");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
