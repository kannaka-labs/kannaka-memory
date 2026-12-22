//! A memory row as it leaves on the bus in a recall or neighbours reply.
//!
//! `KANNAKA.recall.<agent>` and `KANNAKA.neighbors.<agent>` answer with full
//! memory text. Two kinds of row must not travel that way: a private message,
//! and a memory that has been retracted (muted). Each goes out as its id and
//! strength and nothing else, with a marker saying text was withheld and why.
//! Neither can be the anchor of a neighbours request.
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

/// The text a neighbours request may anchor on, by memory id. `None` for an
/// id that is not in the store, for a private message and for a retracted
/// memory alike, so the caller gives all three the same answer and a refusal
/// does not confirm that the id exists. Re-reads the retractions first, so a
/// retraction or a withdrawal written since the last recall counts.
pub fn anchor_text(store: &mut dyn crate::store::MediumBackend, id: &uuid::Uuid) -> Option<String> {
    store.refresh_retractions();
    if store.is_muted(id) {
        return None;
    }
    let m = store.get(id).ok().flatten()?;
    if is_private(&m.content) {
        return None;
    }
    Some(m.content.clone())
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

    /// What a responder sends for a recall: every result through [`row`].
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

    #[test]
    fn a_private_message_cannot_anchor_and_reads_as_a_missing_id() {
        let (mut sys, dir) = temp_sys("anchor");
        let private = sys.remember(PRIVATE).unwrap();
        let open = sys.remember("the tide table is on the harbour office door").unwrap();
        assert_eq!(anchor_text(&mut *sys.engine.store, &private), None);
        assert!(anchor_text(&mut *sys.engine.store, &open).is_some());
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
}
