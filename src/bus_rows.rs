//! A memory row as it leaves on the bus in a recall or neighbours reply.
//!
//! `KANNAKA.recall.<agent>` and `KANNAKA.neighbors.<agent>` answer with full
//! memory text. A row that is a private message must not travel that way: it
//! goes out as its id and strength and nothing else, with a marker saying
//! text was withheld and why.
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

/// True for a memory whose words do not leave on the bus. Today: a private
/// message (`[Provenance: said in a private message under my name ...`). A
/// later private provenance label is added here and nowhere else.
pub fn is_private(content: &str) -> bool {
    content.trim_start().starts_with(PREFIX_SAID_PRIVATELY)
}

/// One row of a bus reply.
///
/// Not private: `id`, `content`, `strength`, then every key of `extra`.
/// Private: `id`, `strength` and [`WITHHELD_KEY`] only. `extra` is dropped
/// whole, so a later caller cannot add a text-derived field to it by mistake.
pub fn row(id: &str, content: &str, strength: f32, extra: serde_json::Value) -> serde_json::Value {
    if is_private(content) {
        return serde_json::json!({
            "id": id,
            "strength": strength,
            WITHHELD_KEY: WITHHELD_PRIVATE,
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
        let r = row("id-1", PRIVATE, 0.75, extra());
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
        let wire = row("id-1", PRIVATE, 0.75, extra()).to_string();
        for w in ["quillwort", "zebrafinch", "only for you", "nostr", "Provenance"] {
            assert!(!wire.contains(w), "`{w}` reached the wire: {wire}");
        }
    }

    #[test]
    fn a_row_that_is_not_private_keeps_its_text_and_fields() {
        for content in [PUBLIC, "a plain note about the harbour"] {
            let r = row("id-2", content, 0.5, extra());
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
            serde_json::json!({ "id": "other", "content": "other", "strength": 9.0 }),
        );
        assert_eq!(r["id"], "id-3");
        assert_eq!(r["content"], "plain");
        assert_eq!(r["strength"], 0.4_f32 as f64);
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
