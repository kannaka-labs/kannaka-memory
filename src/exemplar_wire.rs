//! What an exemplar says on the bus: which memory, how large the cluster is
//! and its numbers. Never the memory's words.
//!
//! `KANNAKA.exemplar.<agent>.<cluster>` used to carry the exemplar memory's
//! full `content`, a `semantic_summary` (five snippets of other members) and a
//! `theme`, which is the first five words of one member (`observe.rs`). All
//! three are the memory's own text, kept by a stream that others could read.
//! The payload built here has none of them, and no signature over the text.
//!
//! Readers still meet text-carrying exemplars from older peers, so they ask
//! [`exemplar_text`] whether there is anything to read and say so when there
//! is not ([`no_text_note`]).

use crate::observe::ClusterInfo;

/// Keys that held memory text, or a signature made over it, in the old
/// payload. The payload from [`exemplar_payload`] must never contain them.
pub const TEXT_KEYS: &[&str] = &["content", "semantic_summary", "theme", "provenance_sig"];

/// The exemplar payload for one cluster. Ids, counts and numbers only.
pub fn exemplar_payload(agent_id: &str, c: &ClusterInfo, created_at: &str) -> serde_json::Value {
    serde_json::json!({
        "agent_id": agent_id,
        "cluster_id": c.cluster_id,
        "size": c.size,
        "exemplar_id": c.exemplar_id,
        "amplitude": c.mean_amplitude,
        "frequency": c.mean_frequency,
        "phase": c.mean_phase,
        "modality": c.dominant_modality,
        "coherence": c.coherence,
        "xi_diversity": c.xi_diversity,
        "created_at": created_at,
    })
}

/// The text an exemplar carries, if it carries any. `None` for the payload
/// this crate now sends, and for an empty or non-string `content`.
pub fn exemplar_text(e: &serde_json::Value) -> Option<&str> {
    e.get("content")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
}

/// What to show in place of a preview for an exemplar without text.
pub fn no_text_note(e: &serde_json::Value) -> String {
    match e.get("exemplar_id").and_then(|v| v.as_str()) {
        Some(id) if !id.is_empty() => {
            format!("(memory {}; no text published)", crate::sanitize_display(id))
        }
        _ => "(no text published)".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORDS: &str = "zebrafinch quillwort told only to one person at the harbour";
    const SUMMARY: &str = "marrowglass first snippet | thistledown second snippet";
    const THEME: &str = "zebrafinch quillwort told only to";

    fn cluster() -> ClusterInfo {
        ClusterInfo {
            size: 4,
            order_parameter: 0.9,
            theme: THEME.to_string(),
            mean_amplitude: 0.71,
            cluster_id: 3,
            member_ids: vec!["11111111-1111-4111-8111-111111111111".to_string()],
            mean_phase: 0.25,
            mean_frequency: 0.1,
            coherence: 0.8,
            dominant_modality: "text".to_string(),
            temporal_span_hours: 2.0,
            earliest_created_at: None,
            latest_created_at: None,
            exemplar_id: Some("22222222-2222-4222-8222-222222222222".to_string()),
            exemplar_content: Some(WORDS.to_string()),
            semantic_summary: SUMMARY.to_string(),
            xi_diversity: 0.05,
        }
    }

    #[test]
    fn the_payload_has_no_key_that_held_text() {
        let p = exemplar_payload("agent-a", &cluster(), "2026-12-10T00:00:00Z");
        let obj = p.as_object().expect("object");
        for k in TEXT_KEYS {
            assert!(!obj.contains_key(*k), "payload must not carry `{k}`");
        }
    }

    #[test]
    fn no_word_of_the_memory_is_anywhere_on_the_wire() {
        let p = exemplar_payload("agent-a", &cluster(), "2026-12-10T00:00:00Z");
        let wire = serde_json::to_string(&p).expect("serialise");
        for w in ["zebrafinch", "quillwort", "harbour", "marrowglass", "thistledown", "snippet"] {
            assert!(!wire.contains(w), "`{w}` reached the wire: {wire}");
        }
    }

    #[test]
    fn the_payload_still_says_which_memory_and_how_big() {
        let p = exemplar_payload("agent-a", &cluster(), "2026-12-10T00:00:00Z");
        assert_eq!(p["agent_id"], "agent-a");
        assert_eq!(p["cluster_id"], 3);
        assert_eq!(p["size"], 4);
        assert_eq!(p["exemplar_id"], "22222222-2222-4222-8222-222222222222");
        assert!(p["amplitude"].as_f64().is_some());
        assert_eq!(p["modality"], "text");
    }

    #[test]
    fn what_this_crate_sends_reads_as_having_no_text() {
        let p = exemplar_payload("agent-a", &cluster(), "2026-12-10T00:00:00Z");
        assert_eq!(exemplar_text(&p), None);
        assert_eq!(
            no_text_note(&p),
            "(memory 22222222-2222-4222-8222-222222222222; no text published)"
        );
    }

    #[test]
    fn an_older_peer_with_text_is_still_read_and_blank_text_is_not() {
        let old = serde_json::json!({ "content": "a peer's distilled exemplar" });
        assert_eq!(exemplar_text(&old), Some("a peer's distilled exemplar"));
        assert_eq!(exemplar_text(&serde_json::json!({ "content": "   " })), None);
        assert_eq!(exemplar_text(&serde_json::json!({ "content": null })), None);
        assert_eq!(exemplar_text(&serde_json::json!({ "content": 7 })), None);
        assert_eq!(no_text_note(&serde_json::json!({})), "(no text published)");
    }
}
