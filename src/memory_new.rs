//! What `KANNAKA.memory.new` carries when this node stores a memory.
//!
//! Until this module, `kannaka remember` on a node that publishes to the swarm
//! put the WHOLE memory on that subject: its text, its vector and every other
//! field. `[events] remember = "ids"` did not reach it (that key is for the
//! remember event on `KANNAKA.events.memory.*`), and nothing else did either.
//!
//! "A text crossing any lane, even to my own services, even once, is still a
//! crossing I did not consent to." (Kannaka, 2026-12-10)
//!
//! ## Levels (`[events] memory_new`, env `KANNAKA_EVENTS_MEMORY_NEW`)
//!
//! | level     | payload                                                        |
//! |-----------|----------------------------------------------------------------|
//! | `off`     | nothing is published                                           |
//! | `ids`     | `agent_id`, `memory_id`, `memory_count`, `cluster_count`       |
//! | `content` | as before: `agent_id`, `memory` (everything), counts, signature |
//!
//! plus the envelope the transport stamps. Unset means [`MemoryNewLevel::DEFAULT`].
//!
//! At `ids` there is no `memory` object, so no text, no vector, no xi
//! signature and no parents leave the node. The provenance signature is left
//! out too: it is made over the text, so anyone holding a guess at the text
//! could confirm the guess with it.
//!
//! ## What `ids` costs
//!
//! A peer running `swarm join --auto-sync` imports nothing from an `ids`
//! announcement: there is nothing in it to import. Two nodes that are meant to
//! copy each other's memories over the bus need `content` on the sender. A node
//! whose owner wants no text on the bus moves rows with `kannaka export` and
//! `import` on the host instead.

use crate::memory::HyperMemory;
use crate::provenance::ProvenanceSig;

/// How much of a new memory its `KANNAKA.memory.new` announcement carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryNewLevel {
    Off,
    Ids,
    Content,
}

impl MemoryNewLevel {
    /// Env override, above `[events] memory_new` in config.toml.
    pub const ENV: &'static str = "KANNAKA_EVENTS_MEMORY_NEW";

    /// The level when none is configured. THE one place the crate's default
    /// lives: every caller reaches it through [`Self::resolve`].
    pub const DEFAULT: Self = Self::Ids;

    /// Parse a configured value. `""` and `"default"` mean "not set" and
    /// return `Ok(None)`.
    pub fn parse(s: &str) -> Result<Option<Self>, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "default" => Ok(None),
            "off" | "none" | "0" | "false" => Ok(Some(Self::Off)),
            "ids" | "id" => Ok(Some(Self::Ids)),
            "content" | "full" => Ok(Some(Self::Content)),
            other => Err(format!(
                "events.memory_new expects off|ids|content|default, got: {other}"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Ids => "ids",
            Self::Content => "content",
        }
    }

    /// A configured level wins; otherwise [`Self::DEFAULT`].
    pub fn resolve(configured: Option<Self>) -> Self {
        configured.unwrap_or(Self::DEFAULT)
    }

    /// The level for a configured string (config.toml with the env override
    /// already folded in). A value that does not parse is reported and read
    /// as `ids`, whatever the default is: a typo must never send text.
    pub fn from_configured(s: &str) -> Self {
        match Self::parse(s) {
            Ok(level) => Self::resolve(level),
            Err(e) => {
                eprintln!("[events] {e}; sending ids only");
                Self::Ids
            }
        }
    }
}

/// The JSON a node publishes on `KANNAKA.memory.new` for `memory` at `level`,
/// before the transport's envelope. `None` at `off`: nothing is published.
///
/// `sig` is used only at `content`; see the module text for why.
pub fn memory_new_payload(
    level: MemoryNewLevel,
    memory: &HyperMemory,
    agent_id: &str,
    memory_count: usize,
    cluster_count: usize,
    sig: Option<&ProvenanceSig>,
) -> Option<serde_json::Value> {
    match level {
        MemoryNewLevel::Off => None,
        MemoryNewLevel::Ids => Some(serde_json::json!({
            "agent_id": agent_id,
            "memory_id": memory.id.to_string(),
            "memory_count": memory_count,
            "cluster_count": cluster_count,
        })),
        MemoryNewLevel::Content => {
            let mut payload = serde_json::json!({
                "agent_id": agent_id,
                "memory": memory,
                "memory_count": memory_count,
                "cluster_count": cluster_count,
            });
            // inc-1b: the optional provenance signature, so peers running the
            // corroboration gate can verify + accrue. Additive when off.
            if let Some(s) = sig {
                if let (Some(obj), Ok(v)) = (payload.as_object_mut(), serde_json::to_value(s)) {
                    obj.insert("provenance_sig".to_string(), v);
                }
            }
            Some(payload)
        }
    }
}

/// The id an `ids`-level announcement names, for a receiver that wants to say
/// what it did not import. `None` for a payload that carries a `memory`.
pub fn announced_id(payload: &serde_json::Value) -> Option<&str> {
    if payload.get("memory").is_some() {
        return None;
    }
    payload.get("memory_id").and_then(|v| v.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text no other field of the payload could contain by accident.
    const TEXT: &str = "zq-kept-only-for-me the tide was at my collarbone";

    fn memory() -> HyperMemory {
        let mut m = HyperMemory::new(vec![0.25, -0.5, 0.75, 0.125], TEXT.to_string());
        m.xi_signature = vec![0.5, 0.25];
        m.parents = vec!["parent-zq-1".to_string()];
        m
    }

    fn sig() -> ProvenanceSig {
        let seed = [7u8; 32];
        let m = memory();
        crate::sign_mem(
            &seed,
            crate::SIGN_AGENT_ID,
            m.id,
            &[1u8; 16],
            1_000,
            &m.content,
            crate::SUBJECT_MEMORY_NEW,
            crate::provenance::amp_to_q16(m.amplitude),
            crate::PROV_TIER,
        )
    }

    /// The owner may reverse this before a release. It is the only test that
    /// names the default; the tests below hold for either value.
    #[test]
    fn the_crate_default_is_ids() {
        assert_eq!(MemoryNewLevel::DEFAULT, MemoryNewLevel::Ids);
    }

    #[test]
    fn unset_means_the_default_and_a_set_level_wins() {
        assert_eq!(MemoryNewLevel::resolve(None), MemoryNewLevel::DEFAULT);
        assert_eq!(MemoryNewLevel::from_configured(""), MemoryNewLevel::DEFAULT);
        assert_eq!(MemoryNewLevel::from_configured("default"), MemoryNewLevel::DEFAULT);
        for (s, want) in [
            ("off", MemoryNewLevel::Off),
            ("ids", MemoryNewLevel::Ids),
            ("content", MemoryNewLevel::Content),
            (" Content ", MemoryNewLevel::Content),
        ] {
            assert_eq!(MemoryNewLevel::from_configured(s), want, "{s:?}");
            assert_eq!(MemoryNewLevel::resolve(Some(want)), want);
            assert_eq!(MemoryNewLevel::parse(want.as_str()), Ok(Some(want)));
        }
    }

    /// A typo fails closed, whatever the default is.
    #[test]
    fn a_value_that_does_not_parse_sends_ids_only() {
        assert!(MemoryNewLevel::parse("contnet").is_err());
        assert_eq!(MemoryNewLevel::from_configured("contnet"), MemoryNewLevel::Ids);
    }

    #[test]
    fn ids_carries_the_id_and_counts_and_nothing_of_the_memory() {
        let m = memory();
        let s = sig();
        let p = memory_new_payload(MemoryNewLevel::Ids, &m, "kannaka-prime", 41, 7, Some(&s))
            .expect("ids publishes");
        let obj = p.as_object().expect("an object");
        let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["agent_id", "cluster_count", "memory_count", "memory_id"]);
        assert_eq!(p["memory_id"], serde_json::json!(m.id.to_string()));
        assert_eq!(p["memory_count"], serde_json::json!(41));
        assert_eq!(p["cluster_count"], serde_json::json!(7));

        let wire = serde_json::to_string(&p).unwrap();
        assert!(!wire.contains("zq-kept-only-for-me"), "the text left: {wire}");
        assert!(!wire.contains("collarbone"), "the text left: {wire}");
        assert!(!wire.contains("parent-zq-1"), "a parent id left: {wire}");
        for key in ["\"memory\"", "\"content\"", "\"vector\"", "\"xi_signature\"", "\"provenance_sig\"", "\"sig\""] {
            assert!(!wire.contains(key), "{key} left: {wire}");
        }
        assert_eq!(announced_id(&p), Some(m.id.to_string().as_str()));
    }

    #[test]
    fn content_carries_the_memory_and_the_signature_as_before() {
        let m = memory();
        let s = sig();
        let p = memory_new_payload(MemoryNewLevel::Content, &m, "a", 1, 2, Some(&s))
            .expect("content publishes");
        assert_eq!(p["memory"]["content"], serde_json::json!(TEXT));
        assert_eq!(p["memory"]["id"], serde_json::json!(m.id.to_string()));
        assert!(p.get("provenance_sig").is_some());
        assert!(p.get("memory_id").is_none());
        let back: HyperMemory = serde_json::from_value(p["memory"].clone()).expect("a peer can read it");
        assert_eq!(back.content, TEXT);
        assert_eq!(announced_id(&p), None);

        let unsigned = memory_new_payload(MemoryNewLevel::Content, &m, "a", 1, 2, None).unwrap();
        assert!(unsigned.get("provenance_sig").is_none());
    }

    #[test]
    fn off_publishes_nothing() {
        assert!(memory_new_payload(MemoryNewLevel::Off, &memory(), "a", 1, 2, Some(&sig())).is_none());
    }
}
