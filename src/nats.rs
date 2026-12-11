//! NATS real-time transport for QueenSync phase gossip.
//!
//! Implements a minimal NATS client using raw TCP (the `nats` crate is broken
//! with rand 0.9). Supports PUB/SUB for phase announcements, JetStream KV
//! for agent registry / discovery, structured event streams, and automatic
//! reconnection with message buffering.
//!
//! Connection model: one TCP socket per `SwarmTransport`, guarded by a single
//! mutex holding both the write half and a persistent `BufReader` (the reader
//! must persist across calls — recreating it per call discards any bytes it
//! pre-read into its internal buffer and desyncs the protocol). Long-running
//! subscriptions clone the socket and own their own reader; while one is open
//! the transport's RPC methods MUST NOT be used on the same connection (the
//! two readers would steal each other's bytes) — serving agents open a
//! dedicated `SwarmTransport` per subscription.
//!
//! Subject layout:
//! - `QUEEN.phase.<agent_id>` — each agent's latest phase (publish per agent)
//! - `QUEEN.phase.*` — wildcard subscribe to get all phases
//! - `QUEEN.event.<type>` — structured events (join, leave, dream.start, etc.)
//! - `QUEEN.announce` — legacy join/leave (still published for compat)

use std::collections::HashMap;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use crate::queen::AgentPhase;

/// Inject the canonical NATS envelope fields (schema_version, ts) into a
/// JSON object before publish, matching the contract enforced by the radio
/// + observatory validators (consciousness-core/docs/nats-contract.yaml).
/// agent_id is left to the caller — most payloads already have it. If the
/// payload has a "timestamp" field, mirror it to "ts" (the contract name);
/// otherwise stamp the current UTC time. Old subscribers keep seeing the
/// existing fields untouched; new validators see the envelope they want.
/// Is this presence record a live agent, as opposed to a retraction
/// tombstone written by `publish_presence_left` (#590)?
///
/// **Fails OPEN by design.** Only an explicit `status == "left"` is treated as
/// a retraction; a record with no `status` at all is live. Every presence
/// record written before #590 lacks the field entirely, and a filter that
/// required `status == "active"` would hide the entire existing swarm the
/// moment this shipped — a far worse failure than a lingering ghost.
fn is_active_presence(p: &serde_json::Value) -> bool {
    p.get("status").and_then(|v| v.as_str()) != Some("left")
}

/// How long a presence record keeps counting as a live peer without a refresh
/// (#737).
///
/// `swarm join` heartbeats every 30s by default (floor 5s), so five minutes is
/// a 10x margin: a loaded or briefly-partitioned node is never wrongly hidden,
/// while a node that CRASHED — and therefore never wrote the `status: "left"`
/// tombstone `is_active_presence` looks for — stops being advertised in
/// minutes instead of lingering for the presence stream's 24h `max_age`. It is
/// the same window `live_phase_agents` already applies to `QUEEN.phase`, so the
/// two liveness surfaces cannot disagree about who is here.
pub const PRESENCE_LIVE_WINDOW_SECS: i64 = 300;

/// Read the live window, honouring the `KANNAKA_PRESENCE_LIVE_SECS` escape
/// hatch. A deployment whose agents beacon on a slow cron rather than the
/// 30s heartbeat can widen it; `0` disables freshness filtering entirely and
/// restores the pre-#737 "everything retained is live" behaviour.
fn presence_live_window_secs() -> i64 {
    std::env::var("KANNAKA_PRESENCE_LIVE_SECS")
        .ok()
        .and_then(|v| v.parse::<i64>().ok())
        .filter(|v| *v >= 0)
        .unwrap_or(PRESENCE_LIVE_WINDOW_SECS)
}

/// Seconds since this record's `last_seen` heartbeat stamp, or `None` when it
/// carries no parsable one. Negative for a stamp in the future (clock skew).
pub fn presence_age_secs(p: &serde_json::Value, now: chrono::DateTime<Utc>) -> Option<i64> {
    let seen = p.get("last_seen").and_then(|v| v.as_str())?;
    let seen = chrono::DateTime::parse_from_rfc3339(seen)
        .ok()?
        .with_timezone(&Utc);
    Some(now.signed_duration_since(seen).num_seconds())
}

/// Is this presence record fresh enough to present as a reachable peer (#737)?
///
/// **Fails OPEN**, on the same reasoning as [`is_active_presence`]: a record
/// with no parsable `last_seen` reads as live. Agents predating the field
/// would otherwise vanish from the swarm the moment this shipped, which is a
/// worse failure than showing one stale entry.
pub fn is_fresh_presence(p: &serde_json::Value, now: chrono::DateTime<Utc>) -> bool {
    let window = presence_live_window_secs();
    if window == 0 {
        return true;
    }
    match presence_age_secs(p, now) {
        Some(age) => age < window,
        None => true,
    }
}

/// Optional instance id of this process, from `KANNAKA_INSTANCE_ID` (#960).
///
/// ADR-0042 Phase 4 runs one identity (`agent_id`) on several instances at once
/// (queue-grouped responders on oracle1 + oracle3). Unset/empty = the legacy
/// single-instance case, whose wire format is unchanged. An id outside
/// `[A-Za-z0-9_-]` is refused (with a warning) rather than rewritten, because
/// two rewritten ids could collide on one subject and erase each other.
pub fn local_instance_id() -> Option<String> {
    let raw = std::env::var("KANNAKA_INSTANCE_ID").ok()?;
    let id = raw.trim();
    if id.is_empty() {
        return None;
    }
    if !is_valid_instance_id(id) {
        eprintln!("[nats] Warning: KANNAKA_INSTANCE_ID {id:?} ignored: use only A-Z a-z 0-9 _ -");
        return None;
    }
    Some(id.to_string())
}

/// Whether `id` can be a presence subject token as-is (#960).
pub fn is_valid_instance_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Best-effort host name for the presence record (#960).
pub fn local_host() -> Option<String> {
    ["KANNAKA_HOST", "HOSTNAME", "COMPUTERNAME"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .map(|v| v.trim().to_string())
        .find(|v| !v.is_empty())
}

/// Presence subject for an identity instance. An instance id is a subject
/// token, so anything outside `[A-Za-z0-9_-]` is replaced with `_`. No instance
/// id keeps the legacy `KANNAKA.presence.<agent_id>` subject, so single-instance
/// agents publish byte-for-byte what they always did.
pub fn presence_subject(agent_id: &str, instance_id: Option<&str>) -> String {
    match instance_id.map(str::trim).filter(|i| !i.is_empty()) {
        None => format!("KANNAKA.presence.{agent_id}"),
        Some(inst) => {
            let tok: String = inst
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
                .collect();
            format!("KANNAKA.presence.{agent_id}.{tok}")
        }
    }
}

/// One running instance of an identity, as seen in presence.
#[derive(Debug, Clone, PartialEq)]
pub struct PresenceInstance {
    /// Empty for a legacy record that carries no `instance_id`.
    pub instance_id: String,
    pub host: Option<String>,
    pub last_seen: Option<String>,
    /// Not a tombstone and heartbeat still fresh.
    pub live: bool,
    pub coherence: Option<f64>,
}

/// An identity with every instance it runs on.
#[derive(Debug, Clone, PartialEq)]
pub struct IdentityPresence {
    pub agent_id: String,
    /// Present if ANY instance is live.
    pub present: bool,
    pub live_instances: usize,
    /// Mean `coherence` over live instances that report one (the same plain
    /// mean `queen::Hive::coherence` uses); `None` if none report.
    pub coherence: Option<f64>,
    pub instances: Vec<PresenceInstance>,
}

/// Fold raw presence records (tombstones included) into one entry per identity.
///
/// Compatibility read path: a record without `instance_id` is the identity's
/// sole legacy instance (empty `instance_id`), so pre-#960 records aggregate as
/// identities of exactly one instance. Sorted by agent id, then instance id.
pub fn aggregate_presence(
    records: &[serde_json::Value],
    now: chrono::DateTime<Utc>,
) -> Vec<IdentityPresence> {
    let mut by_id: std::collections::BTreeMap<String, Vec<PresenceInstance>> =
        std::collections::BTreeMap::new();
    for p in records {
        let Some(agent) = p.get("agent_id").and_then(|v| v.as_str()) else {
            continue;
        };
        let s = |k: &str| p.get(k).and_then(|v| v.as_str()).map(String::from);
        let inst = PresenceInstance {
            instance_id: s("instance_id").unwrap_or_default(),
            host: s("host"),
            last_seen: s("last_seen"),
            live: is_active_presence(p) && is_fresh_presence(p, now),
            coherence: p.get("coherence").and_then(|v| v.as_f64()),
        };
        by_id.entry(agent.to_string()).or_default().push(inst);
    }
    by_id
        .into_iter()
        .map(|(agent_id, mut instances)| {
            instances.sort_by(|a, b| a.instance_id.cmp(&b.instance_id));
            let live: Vec<&PresenceInstance> = instances.iter().filter(|i| i.live).collect();
            let cs: Vec<f64> = live.iter().filter_map(|i| i.coherence).collect();
            let coherence = if cs.is_empty() {
                None
            } else {
                Some(cs.iter().sum::<f64>() / cs.len() as f64)
            };
            IdentityPresence {
                agent_id,
                present: !live.is_empty(),
                live_instances: live.len(),
                coherence,
                instances,
            }
        })
        .collect()
}

fn add_envelope(value: &mut serde_json::Value) {
    if let Some(obj) = value.as_object_mut() {
        // Per consciousness-core/docs/nats-contract.yaml:
        //   schema_version: string ("1.0")
        //   ts:             number (unix-ms)
        // Pre-fix these were "1" (string but wrong value) and an RFC3339
        // string respectively; closes #82 and the same defects #90/#91
        // flag in the JetStream events / six bypass publishers.
        obj.entry("schema_version".to_string())
            .or_insert_with(|| serde_json::Value::String("1.0".to_string()));
        if !obj.contains_key("ts") {
            // Promote an existing RFC3339 `timestamp` field to unix-ms.
            let ts = obj
                .get("timestamp")
                .and_then(|v| v.as_str())
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp_millis())
                .unwrap_or_else(|| Utc::now().timestamp_millis());
            obj.insert(
                "ts".to_string(),
                serde_json::Value::Number(serde_json::Number::from(ts)),
            );
        }
    }
}

/// Identity block attached to swarm announces/presence when the operator
/// has logged in via `kannaka identity` (swarm agent identity, step 2).
/// user_id + email ONLY — tokens never cross the NATS boundary.
///
/// Compatibility: the block rides as an OPTIONAL `"identity"` key on
/// payloads that production v0.6.19/0.6.20 agents parse as loose JSON
/// (`serde_json::Value`), so old agents ignore it and new agents see
/// `None` on old payloads. With no stored identity the payloads are
/// byte-identical to the pre-identity shape.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AnnounceIdentity {
    pub user_id: String,
    pub email: String,
}

impl AnnounceIdentity {
    /// Build from the stored identity file (`<data_dir>/identity.json`).
    /// Not logged in → `None`. Present-but-unreadable → warn and `None`
    /// (the swarm announce must never fail because of a bad identity file).
    pub fn from_store() -> Option<Self> {
        let path = crate::identity::identity_path();
        match crate::identity::IdentityStore::load(&path) {
            Ok(Some(s)) => Some(Self { user_id: s.user_id, email: s.email }),
            Ok(None) => None,
            Err(e) => {
                eprintln!("[nats] Warning: ignoring unreadable identity file: {e}");
                None
            }
        }
    }

    /// Insert the `"identity": {user_id, email}` block into a JSON object
    /// payload. No-op on non-objects.
    pub fn attach_to(&self, payload: &mut serde_json::Value) {
        if let Some(obj) = payload.as_object_mut() {
            obj.insert(
                "identity".to_string(),
                serde_json::json!({ "user_id": self.user_id, "email": self.email }),
            );
        }
    }

    /// Read the identity email out of an announce/presence payload.
    /// Old-shape payloads (no `"identity"` key) → `None`.
    pub fn email_from(payload: &serde_json::Value) -> Option<&str> {
        payload.get("identity")?.get("email")?.as_str()
    }
}

/// Build the legacy `QUEEN.announce` payload (pre-envelope), optionally
/// enriched with the identity block. `identity = None` reproduces the
/// pre-identity shape exactly.
fn legacy_announce_payload(
    event: &str,
    agent_id: &str,
    identity: Option<&AnnounceIdentity>,
) -> serde_json::Value {
    let mut payload = serde_json::json!({
        "event": event,
        "agent_id": agent_id,
    });
    if let Some(idn) = identity {
        idn.attach_to(&mut payload);
    }
    payload
}

pub const DEFAULT_NATS_URL: &str = "nats://swarm.ninja-portal.com:4222";
const STREAM_NAME: &str = "QUEEN_PHASES";
const EVENTS_STREAM_NAME: &str = "QUEEN_EVENTS";

/// The QUEEN_EVENTS stream spec.
///
/// `announce_event` publishes on lowercase `queen.event.<type>` (#88: the
/// radio subscribes lowercase, and NATS subjects are case-sensitive), but the
/// stream captured only uppercase `QUEEN.event.>`, so it stored none of them.
/// It captures both now. On an existing stream `ensure_js_stream` sends a
/// `STREAM.UPDATE` with this spec, so the hub's stream picks up the lowercase
/// subject the next time a writer identity connects with this build.
/// The subject `announce_event` publishes `event_type` on.
fn event_subject(event_type: &str) -> String {
    format!("queen.event.{event_type}")
}

fn events_stream_config() -> serde_json::Value {
    serde_json::json!({
        "name": EVENTS_STREAM_NAME,
        "subjects": ["queen.event.>", "QUEEN.event.>"],
        "retention": "limits",
        "max_msgs": 10000,
        "storage": "file",
        "discard": "old",
        "num_replicas": 1
    })
}

/// Maximum number of messages to buffer during disconnect.
const PUBLISH_BUFFER_LIMIT: usize = 100;

/// Default socket read/write timeout used outside explicit RPC windows.
const DEFAULT_IO_TIMEOUT: Duration = Duration::from_secs(5);

/// Default per-call timeout for JetStream API request/reply exchanges.
const JS_API_TIMEOUT: Duration = Duration::from_secs(3);

/// Upper bound on messages pulled by a single JetStream stream walk.
const STREAM_WALK_LIMIT: usize = 10_000;

/// Reverse lookup table for the standard base64 alphabet. 0xFF = invalid.
const BASE64_REV: [u8; 256] = {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut rev = [0xFFu8; 256];
    let mut i = 0;
    while i < 64 {
        rev[TABLE[i] as usize] = i as u8;
        i += 1;
    }
    rev
};

/// Minimal base64 decoder (standard alphabet, with padding).
fn base64_decode(input: &str) -> Result<Vec<u8>, NatsError> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for &b in input.as_bytes() {
        if b == b'=' || b == b'\n' || b == b'\r' {
            continue;
        }
        let val = BASE64_REV[b as usize];
        if val == 0xFF {
            return Err(NatsError::Protocol(format!(
                "invalid base64 char: {}",
                b as char
            )));
        }
        buf = (buf << 6) | val as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

/// Errors from the NATS transport layer.
#[derive(Debug)]
pub enum NatsError {
    Connect(String),
    Io(std::io::Error),
    Protocol(String),
    Serialize(String),
    Disconnected(String),
    KvNotFound(String),
    /// A memory event this process already knows the broker refuses (#1071).
    /// The refusal was printed once when it was learned, and this repeat was
    /// not sent. Callers that log publish failures should skip this variant,
    /// or the one loud line becomes a line per event.
    DeniedAgain(String),
    /// A subscription this process already knows the broker refuses (#1101).
    /// The refusal was printed once when it was learned; this SUB was not put
    /// on the wire. A caller that retries subscriptions (a tail loop, a
    /// reconnect) must treat it as final for the life of the process, not as
    /// a transient failure to try again in five seconds — that retry, under a
    /// scoped identity, was the 2026-10-07 hub storm.
    SubscribeDeniedAgain(String),
}

impl NatsError {
    /// True when the broker refused a SUBSCRIPTION on ACL grounds — either the
    /// refusal just learned (`permissions_error("subscribe", …)`) or its
    /// remembered repeat (`SubscribeDeniedAgain`). The one question a caller
    /// with a retry loop has to ask: is this worth trying again? For these, no
    /// (#1101).
    pub fn is_subscribe_refusal(&self) -> bool {
        match self {
            Self::SubscribeDeniedAgain(_) => true,
            Self::Protocol(msg) => msg.starts_with("subscribe denied by broker"),
            _ => false,
        }
    }
}

/// How a [`NatsError::DeniedAgain`] ends when rendered. For callers that only
/// hold the error as a string (the remember sink's `Result<(), String>`).
pub const DENIED_AGAIN_SUFFIX: &str = "(reported once)";

impl std::fmt::Display for NatsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Connect(msg) => write!(f, "NATS connect: {msg}"),
            Self::Io(e) => write!(f, "NATS I/O: {e}"),
            Self::Protocol(msg) => write!(f, "NATS protocol: {msg}"),
            Self::Serialize(msg) => write!(f, "NATS serialize: {msg}"),
            Self::Disconnected(msg) => write!(f, "NATS disconnected: {msg}"),
            Self::KvNotFound(key) => write!(f, "NATS KV key not found: {key}"),
            // Load-bearing wording: callers holding only a String (the
            // remember sink) detect this variant by DENIED_AGAIN_SUFFIX.
            Self::DeniedAgain(subject) => write!(
                f,
                "NATS publish to \"{subject}\" not sent: the broker refused it earlier in this process {DENIED_AGAIN_SUFFIX}"
            ),
            Self::SubscribeDeniedAgain(subject) => write!(
                f,
                "NATS subscribe to \"{subject}\" not sent: the broker refused it earlier in this process {DENIED_AGAIN_SUFFIX}"
            ),
        }
    }
}

impl std::error::Error for NatsError {}

impl From<std::io::Error> for NatsError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

// ---------------------------------------------------------------------------
// SharedWavefront protocol (QS-5, #56)
// ---------------------------------------------------------------------------

/// A wavefront with routing metadata for resonance-based memory sharing.
///
/// Communication speed 2 (medium): shared memories propagate via constructive
/// interference during dreams. Faster than Dolt merges, slower than NATS gossip.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SharedWavefront {
    /// Source agent that created this wavefront.
    pub source_agent: String,
    /// Target agent ID, or None for broadcast to all peers.
    pub target: Option<String>,
    /// Minimum cosine similarity required for the target to absorb this wavefront.
    pub resonance_threshold: f32,
    /// Dream cycles before expiry (shared wavefronts fade if never absorbed).
    pub ttl: u32,
    /// The wavefront vector (high-dimensional embedding).
    pub vector: Vec<f32>,
    /// Content/description of the shared memory.
    pub content: String,
    /// Amplitude/importance of the shared memory.
    pub amplitude: f32,
    /// Modality tag.
    pub modality: String,
    /// Timestamp of creation.
    pub created_at: String,
}

impl SharedWavefront {
    /// Create a new shared wavefront for broadcasting.
    pub fn broadcast(
        source_agent: &str,
        vector: Vec<f32>,
        content: String,
        amplitude: f32,
        modality: &str,
    ) -> Self {
        Self {
            source_agent: source_agent.to_string(),
            target: None,
            resonance_threshold: 0.4,
            ttl: 7,
            vector,
            content,
            amplitude,
            modality: modality.to_string(),
            created_at: chrono::Utc::now().to_rfc3339(),
        }
    }

    /// Create a shared wavefront targeted at a specific agent.
    pub fn targeted(
        source_agent: &str,
        target_agent: &str,
        vector: Vec<f32>,
        content: String,
        amplitude: f32,
        resonance_threshold: f32,
    ) -> Self {
        Self {
            source_agent: source_agent.to_string(),
            target: Some(target_agent.to_string()),
            resonance_threshold,
            ttl: 7,
            vector,
            content,
            amplitude,
            modality: "unknown".to_string(),
            created_at: chrono::Utc::now().to_rfc3339(),
        }
    }

    /// Check if this wavefront has expired (ttl decremented each dream cycle).
    pub fn is_expired(&self) -> bool {
        self.ttl == 0
    }

    /// Decrement TTL by one dream cycle.
    pub fn tick(&mut self) {
        self.ttl = self.ttl.saturating_sub(1);
    }
}

/// Parse a NATS URL into (host, port, optional (user, password)).
///
/// Accepts `nats://host`, `nats://host:port`, `nats://user:pass@host:port`,
/// and the same forms without the scheme.
fn parse_nats_url(url: &str) -> Result<(String, u16, Option<(String, String)>), NatsError> {
    let stripped = url.strip_prefix("nats://").unwrap_or(url);
    let (creds, hostport) = match stripped.rsplit_once('@') {
        Some((c, hp)) => {
            let (user, pass) = c.split_once(':').unwrap_or((c, ""));
            if user.is_empty() || pass.is_empty() {
                (None, hp)
            } else {
                (Some((user.to_string(), pass.to_string())), hp)
            }
        }
        None => (None, stripped),
    };
    let parts: Vec<&str> = hostport.split(':').collect();
    match parts.len() {
        1 => Ok((parts[0].to_string(), 4222, creds)),
        2 => {
            let port = parts[1]
                .parse::<u16>()
                .map_err(|e| NatsError::Connect(format!("invalid port: {e}")))?;
            Ok((parts[0].to_string(), port, creds))
        }
        _ => Err(NatsError::Connect(format!("invalid NATS URL: {url}"))),
    }
}

/// Generate a unique inbox subject. Combines pid, a random uuid, and a
/// timestamp so two processes (or two threads in one process) starting a
/// request in the same instant cannot collide and cross-read replies.
///
/// The first token is `_INBOX` unless [`INBOX_PREFIX_ENV`] names another
/// prefix and the broker accepted it: see [`inbox_prefix_from`].
fn new_inbox(tag: &str) -> String {
    new_inbox_under(&inbox_prefix_now(), tag)
}

/// Env: the first token of this process's reply inboxes, in place of `_INBOX`.
///
/// On a broker where every user may subscribe to `_INBOX.>`, any user can
/// hear every other user's replies. Giving each user its own first token
/// (`_INBOX_<user>`) lets the broker allow each user only its own.
///
/// - unset or empty: `_INBOX`, as always;
/// - `user`: `_INBOX_<NATS_USER>`, or `_INBOX_anon` when `NATS_USER` is unset;
/// - anything else: used as written, and must be `_INBOX_` followed by 1 to
///   64 of `A-Z a-z 0-9 _ -`.
///
/// Off by default. A node only switches when this is set, and a serving node
/// must already accept the new shape ([`crate::serve_guard::is_valid_reply_inbox`])
/// before any requester does.
pub const INBOX_PREFIX_ENV: &str = "KANNAKA_NATS_INBOX_PREFIX";

/// The prefix every NATS client uses unless told otherwise.
pub const DEFAULT_INBOX_PREFIX: &str = "_INBOX";

const INBOX_PREFIX_UNCHECKED: u8 = 0;
const INBOX_PREFIX_ACCEPTED: u8 = 1;
const INBOX_PREFIX_REFUSED: u8 = 2;

/// What the broker said, once per process, about a subscription under the
/// configured prefix. See [`check_inbox_prefix`].
static INBOX_PREFIX_STATE: AtomicU8 = AtomicU8::new(INBOX_PREFIX_UNCHECKED);

fn inbox_name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The inbox prefix a value of [`INBOX_PREFIX_ENV`] asks for, given the
/// connection's NATS user. `Ok(None)` when none is asked for.
pub fn inbox_prefix_from(value: Option<&str>, nats_user: Option<&str>) -> Result<Option<String>, String> {
    let value = value.unwrap_or("").trim();
    if value.is_empty() {
        return Ok(None);
    }
    if value == "user" {
        let user = nats_user.map(str::trim).filter(|u| !u.is_empty()).unwrap_or("anon");
        if !inbox_name_ok(user) {
            return Err(format!(
                "{INBOX_PREFIX_ENV}=user, but the NATS user name cannot be a subject token; set the prefix in full (_INBOX_<name>)"
            ));
        }
        return Ok(Some(format!("{DEFAULT_INBOX_PREFIX}_{user}")));
    }
    match value.strip_prefix("_INBOX_") {
        Some(name) if inbox_name_ok(name) => Ok(Some(value.to_string())),
        _ => Err(format!(
            "{INBOX_PREFIX_ENV} expects `user` or _INBOX_<name> (1 to 64 of A-Z a-z 0-9 _ -)"
        )),
    }
}

/// The prefix this process is configured to use, if any. A value that does
/// not parse is reported once and ignored: replies keep arriving on `_INBOX`.
fn configured_inbox_prefix() -> Option<String> {
    #[cfg(test)]
    if let Some(p) = TEST_INBOX_PREFIX.with(|c| c.borrow().clone()) {
        return Some(p);
    }
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let value = std::env::var(INBOX_PREFIX_ENV).ok();
    let user = std::env::var("NATS_USER").ok();
    match inbox_prefix_from(value.as_deref(), user.as_deref()) {
        Ok(p) => p,
        Err(e) => {
            if !WARNED.swap(true, Ordering::Relaxed) {
                eprintln!("[nats] {e}; using {DEFAULT_INBOX_PREFIX}");
            }
            None
        }
    }
}

/// The prefix for the next inbox: the configured one, unless the broker
/// refused it in this process.
fn inbox_prefix_now() -> String {
    match configured_inbox_prefix() {
        Some(p) if INBOX_PREFIX_STATE.load(Ordering::Relaxed) != INBOX_PREFIX_REFUSED => p,
        _ => DEFAULT_INBOX_PREFIX.to_string(),
    }
}

/// With a configured prefix, ask the broker ONCE per process whether this
/// identity may subscribe under it, before any request is sent on it.
///
/// A refused `SUB` is only reported by an async `-ERR`; the request that named
/// the inbox as its reply subject is published regardless, and its answer goes
/// where nobody listens. Finding out by sending a real request and retrying
/// would send that request twice, and for an ask that is two answers composed.
/// So: `SUB` a throwaway subject under the prefix, `PING`, and read to the
/// `PONG`. Refused: say so once and use `_INBOX` for the rest of the process.
/// No answer in two seconds: nothing is decided, and this request uses the
/// configured prefix as asked.
///
/// Frames for other subscriptions that arrive during this one round trip are
/// consumed and dropped, as the request paths themselves do.
fn check_inbox_prefix(conn: &mut Conn, sid: u64) {
    let Some(prefix) = configured_inbox_prefix() else { return };
    if INBOX_PREFIX_STATE.load(Ordering::Relaxed) != INBOX_PREFIX_UNCHECKED {
        return;
    }
    let probe = format!("{prefix}.check.{}.{}", std::process::id(), uuid::Uuid::new_v4().simple());
    if conn
        .write_frames(format!("SUB {probe} {sid}\r\nUNSUB {sid}\r\nPING\r\n").as_bytes())
        .is_err()
    {
        return;
    }
    let window = Duration::from_secs(2);
    let prev = conn.read_timeout();
    let _ = conn.set_read_timeout(Some(window));
    let deadline = Instant::now() + window;
    let mut refused = false;
    let mut answered = false;
    while Instant::now() < deadline {
        match read_frame(&mut conn.reader) {
            Ok(ReadOutcome::Frame(Frame::Pong)) => {
                answered = true;
                break;
            }
            Ok(ReadOutcome::Frame(Frame::Ping)) => {
                let _ = conn.pong();
            }
            Ok(ReadOutcome::Frame(Frame::ServerErr(m))) => {
                if is_permissions_error(&m)
                    && subject_from_permissions_error(&m).as_deref() == Some(probe.as_str())
                {
                    refused = true; // the PONG still follows
                } else {
                    eprintln!("[nats] server error: {m}");
                }
            }
            Ok(ReadOutcome::Frame(_)) => continue,
            _ => break,
        }
    }
    let _ = conn.set_read_timeout(prev);
    if refused {
        INBOX_PREFIX_STATE.store(INBOX_PREFIX_REFUSED, Ordering::Relaxed);
        eprintln!(
            "[nats] this identity may not subscribe under {prefix} ({INBOX_PREFIX_ENV}); replies use {DEFAULT_INBOX_PREFIX} for this process"
        );
    } else if answered {
        INBOX_PREFIX_STATE.store(INBOX_PREFIX_ACCEPTED, Ordering::Relaxed);
    }
}

#[cfg(test)]
thread_local! {
    /// A configured prefix for the calling test thread only, so a test of the
    /// prefix never changes what a test running beside it sends.
    static TEST_INBOX_PREFIX: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

fn new_inbox_under(prefix: &str, tag: &str) -> String {
    use std::time::SystemTime;
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "{}.{}.{}.{}.{}",
        prefix,
        tag,
        std::process::id(),
        uuid::Uuid::new_v4().simple(),
        nonce
    )
}

/// True for server `-ERR` messages that mean this connection is unusable.
fn is_auth_error(msg: &str) -> bool {
    let m = msg.to_ascii_lowercase();
    m.contains("authorization") || m.contains("authentication")
}

/// True for a per-subject ACL refusal (`Permissions Violation for
/// Publish/Subscription to "X"`).
///
/// Deliberately NOT folded into [`is_auth_error`] (#562): an authorization
/// failure means the whole connection is dead, whereas a permissions violation
/// leaves it perfectly usable for every other subject. Conflating them would
/// tear down a working swarm connection over one denied subject. This is an
/// OPERATION error, not a connection error.
fn is_permissions_error(msg: &str) -> bool {
    msg.to_ascii_lowercase().contains("permissions violation")
}

/// Pull the subject out of `... for Subscription to "KANNAKA.memory.new" ...`.
///
/// Needed for multi-subject subscriptions, where the client cannot know which
/// of the subjects it bundled was the one refused — only the server's own
/// message says.
fn subject_from_permissions_error(msg: &str) -> Option<String> {
    let start = msg.find('"')? + 1;
    let rest = &msg[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// Turn a server permissions refusal into an error an operator can act on.
///
/// Pre-#562 these arrived as an async `-ERR`, were printed as a stray
/// `[nats] server error: …` line, and the operation returned `Ok` — so
/// `swarm serve` reported itself subscribed to a subject the broker had
/// refused, and sat deaf forever. Naming the subject, and the credentials file
/// when the connection is anonymous, is the difference between a two-minute
/// fix and an afternoon.
/// Whether a connection should attempt `$JS.API.STREAM.CREATE` at all.
///
/// An anonymous connection is *structurally* denied it — ADR-0042 closed anon's
/// control lane — so the create cannot succeed, and issuing it purely to learn
/// that costs a broker-side "Permissions Violation" on every connection. On the
/// live swarm that was ~113 denials a minute, 79 in 83 of them anon
/// (2026-08-23); the useful information (can I READ the stream?) comes from
/// `stream_readable` instead, which anon IS granted.
///
/// Authenticated identities still attempt it: that is what creates the stream
/// on a fresh cluster, syncs its config, and proves `jetstream_writable`. An
/// authenticated identity that is *also* denied create (e.g. `serve`) still
/// logs one denial per connection — the broker is the right place to learn
/// that, and it is rare enough to be signal rather than noise.
fn should_attempt_stream_create(authenticated: bool) -> bool {
    authenticated
}

/// True for a `Permissions Violation` that names the JetStream stream-create
/// subject — the broker telling us, in its own words, that this connection may
/// not create streams.
fn names_denied_stream_create(msg: &str) -> bool {
    is_permissions_error(msg) && msg.contains("$JS.API.STREAM.CREATE")
}

/// Whether to put `$JS.API.STREAM.CREATE` on the wire at all (#969).
///
/// Separate from [`should_attempt_stream_create`], which answers "is this
/// identity the kind that creates streams?" from its credentials. This one
/// answers the narrower question the broker has already settled: it refused
/// this connection once, so every later create is doomed — and doomed
/// expensively, because a permissions refusal arrives as an async `-ERR` with
/// no JetStream reply, leaving the request to wait out `JS_API_TIMEOUT`.
/// Has THIS PROCESS been refused `$JS.API.STREAM.CREATE` by the broker?
///
/// The per-connection flag was not enough, and the reason is worth recording.
/// `swarm serve` opens FOUR independent transports (main, recall, neighbors,
/// and the reply path), each with its own `Conn` and its own fresh flag — so
/// there were never repeats within one connection to suppress. Each connection
/// paid its own doomed create: on O1 that was four refusals and four
/// JS_API_TIMEOUT stalls per serve start, measured unchanged after the
/// per-connection guard shipped in #996.
///
/// The broker's verdict is about the IDENTITY, not the socket. One process
/// connects with one set of credentials, so a refusal on any connection
/// answers the question for all of them.
///
/// Deliberately not reset on reconnect: a process that was refused stays
/// refused. If a future caller ever connects with different credentials in one
/// process, this must become per-identity rather than per-process.
static PROCESS_STREAM_CREATE_DENIED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// The broker's verdict on one memory-event subject, learned once (#1071).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EventVerdict {
    Accepted,
    Denied,
}

/// Verdicts keyed by (explicit identity, subject). Like
/// `PROCESS_STREAM_CREATE_DENIED`, the broker judges the identity, not the
/// socket, so one answer covers every transport in the process. The key carries
/// the explicit user because the hive bridge connects as a different principal
/// from the ambient swarm identity in the same process.
static EVENT_VERDICTS: std::sync::OnceLock<Mutex<HashMap<String, EventVerdict>>> =
    std::sync::OnceLock::new();

fn event_verdict_key(explicit: Option<&(String, String)>, subject: &str) -> String {
    let user = explicit.map(|(u, _)| u.as_str()).unwrap_or("");
    format!("{user}\u{0}{subject}")
}

fn event_verdict(key: &str) -> Option<EventVerdict> {
    let map = EVENT_VERDICTS.get_or_init(|| Mutex::new(HashMap::new()));
    map.lock().unwrap_or_else(|p| p.into_inner()).get(key).copied()
}

/// Record a verdict unless one is already held. Returns true when this call
/// recorded it, so two threads racing on a first publish print one line.
fn record_event_verdict(key: &str, verdict: EventVerdict) -> bool {
    let map = EVENT_VERDICTS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = map.lock().unwrap_or_else(|p| p.into_inner());
    if map.contains_key(key) {
        return false;
    }
    map.insert(key.to_string(), verdict);
    true
}

/// Subscriptions the broker has refused to THIS PROCESS, keyed like
/// [`EVENT_VERDICTS`] by (explicit identity, subject) (#1101).
///
/// The subscription twin of [`PROCESS_STREAM_CREATE_DENIED`]. The broker judges
/// the identity, not the socket: a subject refused on one connection is refused
/// on every connection this process opens with the same credentials, so asking
/// again — on reconnect, or from a tail loop that rebuilds its transport every
/// five seconds — only buys another `Permissions Violation` line on the hub.
/// On 2026-10-07 one desktop under a scoped identity produced ~590 of those per
/// ten minutes for three hours, and the client logged exactly one line per
/// process about any of it, so the machine causing the storm could not see it.
///
/// Deliberately not reset on reconnect, like the stream-create flag.
static SUBSCRIBE_REFUSALS: std::sync::OnceLock<Mutex<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();

/// Has the broker refused `subject` to this process under this identity?
fn subscribe_refused_earlier(explicit: Option<&(String, String)>, subject: &str) -> bool {
    let set = SUBSCRIBE_REFUSALS.get_or_init(|| Mutex::new(std::collections::HashSet::new()));
    set.lock()
        .unwrap_or_else(|p| p.into_inner())
        .contains(&event_verdict_key(explicit, subject))
}

/// Record a refused subscription. Returns true when this call recorded it, so
/// the refusal is printed once per subject per process and never again.
fn note_subscribe_refused(explicit: Option<&(String, String)>, subject: &str) -> bool {
    let set = SUBSCRIBE_REFUSALS.get_or_init(|| Mutex::new(std::collections::HashSet::new()));
    set.lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(event_verdict_key(explicit, subject))
}

/// Learn a subscription refusal from the broker's own `-ERR` and say so once.
/// `subject` is the subject the server named (or the one we asked for).
fn learn_subscribe_refusal(explicit: Option<&(String, String)>, subject: &str, raw: &str) {
    if note_subscribe_refused(explicit, subject) {
        eprintln!(
            "[nats] subscription to \"{}\" refused by the broker for this identity; this process will not ask for it again (kannaka-memory#1101; server said: {})",
            crate::sanitize_display(subject),
            crate::sanitize_display(raw)
        );
    }
}

#[cfg(test)]
fn reset_subscribe_refusals_for_test() {
    if let Some(set) = SUBSCRIBE_REFUSALS.get() {
        set.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }
}

/// When each key's last probe went without a verdict (could not connect, or
/// the PING went unanswered). Until [`EVENT_PROBE_RETRY`] has passed, events on
/// that key take `publish_raw` instead of dialling again. Without this, an
/// outage that refuses new connections made every memory write wait out a
/// fresh connect timeout (up to DEFAULT_IO_TIMEOUT each). Review of #1072.
static EVENT_PROBE_FAILED_AT: std::sync::OnceLock<Mutex<HashMap<String, Instant>>> =
    std::sync::OnceLock::new();

/// Minimum spacing between unanswered probes on one key. Same window as
/// `try_revive_locked`'s redials.
const EVENT_PROBE_RETRY: Duration = REVIVE_INTERVAL;

fn event_probe_backing_off(key: &str) -> bool {
    let map = EVENT_PROBE_FAILED_AT.get_or_init(|| Mutex::new(HashMap::new()));
    let map = map.lock().unwrap_or_else(|p| p.into_inner());
    map.get(key).is_some_and(|t| t.elapsed() < EVENT_PROBE_RETRY)
}

fn note_event_probe_unanswered(key: &str) {
    let map = EVENT_PROBE_FAILED_AT.get_or_init(|| Mutex::new(HashMap::new()));
    map.lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(key.to_string(), Instant::now());
}

/// Whether a subject carries memory events, the ones #1071 confirms.
fn is_memory_event_subject(subject: &str) -> bool {
    subject.starts_with("KANNAKA.events.memory.")
}

/// Record the broker's refusal for the whole process (#969).
fn note_stream_create_denied() {
    PROCESS_STREAM_CREATE_DENIED.store(true, std::sync::atomic::Ordering::Relaxed);
}

// ---------------------------------------------------------------------------
// #1104: a refused `$JS.API.STREAM.CREATE` is remembered ACROSS processes.
//
// The in-process flag above stops a refused identity from asking twice in one
// process. It cannot stop the next process: every `kannaka` CLI call the
// radio's crons make, every service restart, every `swarm serve` reload is a
// new process, and each one pays the create again — one Publish Violation on
// the broker and up to JS_API_TIMEOUT of dead stall per start. Measured on
// oracle1's violations log on 2026-10-08: about 500 lines a day from the
// `radio`, `serve` and `cheeks` users, every one of them this subject; and
// once #1102 had silenced the subscribe side, Flaukowski's seat on 0.16.15
// showed only these in its launch window.
//
// So the refusal is written down: keyed by the identity the broker judged
// (the user name) and the broker it came from (host:port), with the time, in
// `<data dir>/nats-refusals.json`. The next process reads the file before
// putting a create on the wire and seeds the in-process flag from it, saying
// so once. An entry lasts STREAM_CREATE_REFUSAL_TTL (a day), so an ACL widened
// later is tried again tomorrow, or now with KANNAKA_NATS_RETRY_REFUSED=1.
//
// Nothing here predicts the broker. Only a refusal the broker actually sent
// is ever written, and the file is that verdict, remembered. A broker that is
// unreachable, a file that cannot be read or written, a corrupt file: each is
// ignored and the create goes on the wire as before.
// ---------------------------------------------------------------------------

/// How long a written-down refusal is believed before the create is tried
/// again.
const STREAM_CREATE_REFUSAL_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// Set to `1` to ignore the written-down refusal and ask the broker now.
const RETRY_REFUSED_ENV: &str = "KANNAKA_NATS_RETRY_REFUSED";
const REFUSALS_FILE_NAME: &str = "nats-refusals.json";

#[cfg(test)]
static TEST_REFUSALS_FILE: Mutex<Option<std::path::PathBuf>> = Mutex::new(None);

fn refusals_file() -> std::path::PathBuf {
    #[cfg(test)]
    if let Some(p) = TEST_REFUSALS_FILE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    {
        return p;
    }
    crate::acp::data_dir().join(REFUSALS_FILE_NAME)
}

/// `host:port` of a NATS URL, without scheme, credentials or path: the broker
/// the refusal came from, as a key.
fn url_host(url: &str) -> String {
    let s = url.trim();
    let s = s.split_once("://").map(|(_, r)| r).unwrap_or(s);
    let s = s.rsplit_once('@').map(|(_, r)| r).unwrap_or(s);
    let s = s.split(['/', '?']).next().unwrap_or(s);
    s.to_string()
}

/// The identity the broker judged (the explicit user, else the ambient
/// `NATS_USER`, else anonymous) and the broker it judged on.
fn refusal_key(url: &str, explicit: Option<&(String, String)>) -> String {
    let user = match explicit {
        Some((u, _)) => u.clone(),
        None => std::env::var("NATS_USER").unwrap_or_default(),
    };
    let user = if user.is_empty() { "anonymous" } else { user.as_str() };
    format!("{user}@{}", url_host(url))
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The recorded refusal time for `key`, if the file holds one younger than
/// `ttl`. A missing, unreadable or corrupt file is "no refusal recorded".
fn stream_create_refused_on_disk(
    path: &std::path::Path,
    key: &str,
    now: u64,
    ttl: Duration,
) -> Option<u64> {
    let text = std::fs::read_to_string(path).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let at = v.get("stream_create")?.get(key)?.get("at")?.as_u64()?;
    (now.saturating_sub(at) < ttl.as_secs()).then_some(at)
}

/// Write the refusal down. Read-modify-write so other keys survive; best
/// effort, never fatal: a refusal the file cannot hold is still held by the
/// process flag, as before.
fn persist_stream_create_refusal(path: &std::path::Path, key: &str, now: u64) {
    let mut v: serde_json::Value = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    if !v.is_object() {
        v = serde_json::json!({});
    }
    v["stream_create"][key] = serde_json::json!({
        "at": now,
        "subject": "$JS.API.STREAM.CREATE",
        "ttl_secs": STREAM_CREATE_REFUSAL_TTL.as_secs(),
        "issue": "kannaka-memory#1104",
    });
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, serde_json::to_string_pretty(&v).unwrap_or_default());
}

/// The broker just refused this identity on this connection: write it down
/// for the next process.
fn remember_stream_create_refusal(url: &str, explicit: Option<&(String, String)>) {
    persist_stream_create_refusal(&refusals_file(), &refusal_key(url, explicit), unix_now());
}

/// Keys this process has already consulted the file for, so the line below is
/// printed once per identity and the file is read once per identity.
static DISK_SEEDED_KEYS: std::sync::OnceLock<Mutex<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();

/// Before the first create for this identity in this process: if the file
/// holds a fresh refusal for it, seed the in-process flag from it and say so.
/// Returns true when the flag was seeded from disk by this call.
fn seed_stream_create_denial_from_disk(url: &str, explicit: Option<&(String, String)>) -> bool {
    let key = refusal_key(url, explicit);
    {
        let set = DISK_SEEDED_KEYS.get_or_init(|| Mutex::new(std::collections::HashSet::new()));
        if !set.lock().unwrap_or_else(|p| p.into_inner()).insert(key.clone()) {
            return false;
        }
    }
    if std::env::var(RETRY_REFUSED_ENV).map(|v| v == "1").unwrap_or(false) {
        return false;
    }
    let now = unix_now();
    let Some(at) = stream_create_refused_on_disk(&refusals_file(), &key, now, STREAM_CREATE_REFUSAL_TTL)
    else {
        return false;
    };
    let ago_h = now.saturating_sub(at) / 3600;
    let left_h = STREAM_CREATE_REFUSAL_TTL
        .as_secs()
        .saturating_sub(now.saturating_sub(at))
        .div_ceil(3600);
    eprintln!(
        "[nats] $JS.API.STREAM.CREATE was refused to {} {ago_h}h ago; not asking that broker again for ~{left_h}h ({RETRY_REFUSED_ENV}=1 asks now; kannaka-memory#1104)",
        crate::sanitize_display(&key)
    );
    note_stream_create_denied();
    true
}

#[cfg(test)]
fn reset_disk_seed_for_test() {
    if let Some(set) = DISK_SEEDED_KEYS.get() {
        set.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }
    if let Some(set) = PUBLISH_DENIED.get() {
        set.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }
    if let Some(set) = PUBLISH_DISK_CONSULTED.get() {
        set.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }
}

/// Tests that point [`TEST_REFUSALS_FILE`] somewhere hold this, so two of them
/// running in parallel never read each other's file.
#[cfg(test)]
static REFUSALS_TEST_SERIAL: Mutex<()> = Mutex::new(());

// ---------------------------------------------------------------------------
// Refused confirmed publishes, written down the same way (#1106).
//
// `kannaka remember` is a fresh process per call and always offers the new
// memory to `KANNAKA.memory.new` through `publish_raw_confirmed`. On O1 the
// radio calls it once per track under the `radio` user, whose ACL grants the
// canonical remember event but not the memory-sync subject, so the hub logged
// a refusal per track (283 on 2026-10-09) and each one carried the whole
// memory, 10,000 floats, to be thrown away. Within a process the refusal was
// already learned once; across processes nothing carried it.
//
// The same file now holds `publish.<identity@broker>.<subject>`: written only
// when the broker actually refused that subject to that identity, believed
// for a day, ignored under KANNAKA_NATS_RETRY_REFUSED=1, and a missing or
// corrupt file means "ask the broker". A skipped publish returns
// `DeniedAgain`, which callers already treat as "reported once".
// ---------------------------------------------------------------------------

/// The recorded refusal time of `subject` for `key`, if younger than `ttl`.
fn publish_refused_on_disk(
    path: &std::path::Path,
    key: &str,
    subject: &str,
    now: u64,
    ttl: Duration,
) -> Option<u64> {
    let text = std::fs::read_to_string(path).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let at = v.get("publish")?.get(key)?.get(subject)?.get("at")?.as_u64()?;
    (now.saturating_sub(at) < ttl.as_secs()).then_some(at)
}

/// Write a publish refusal down. Read-modify-write so the stream-create
/// entries and other subjects survive; best effort, never fatal.
fn persist_publish_refusal(path: &std::path::Path, key: &str, subject: &str, now: u64) {
    let mut v: serde_json::Value = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    if !v.is_object() {
        v = serde_json::json!({});
    }
    if !v["publish"].is_object() {
        v["publish"] = serde_json::json!({});
    }
    if !v["publish"][key].is_object() {
        v["publish"][key] = serde_json::json!({});
    }
    v["publish"][key][subject] = serde_json::json!({
        "at": now,
        "ttl_secs": STREAM_CREATE_REFUSAL_TTL.as_secs(),
        "issue": "kannaka-memory#1106",
    });
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, serde_json::to_string_pretty(&v).unwrap_or_default());
}

/// `identity@broker|subject` pairs this process will not offer again: learned
/// from the broker in this process, or read from the file once.
static PUBLISH_DENIED: std::sync::OnceLock<Mutex<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();
/// Pairs whose file entry this process has already consulted.
static PUBLISH_DISK_CONSULTED: std::sync::OnceLock<Mutex<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();

fn publish_pair(key: &str, subject: &str) -> String {
    format!("{key}|{subject}")
}

/// True when this publish must not go on the wire: refused earlier in this
/// process, or refused to this identity on this broker within the TTL by an
/// earlier process (said once, when first read from the file).
fn publish_known_refused(url: &str, explicit: Option<&(String, String)>, subject: &str) -> bool {
    let key = refusal_key(url, explicit);
    let pair = publish_pair(&key, subject);
    let denied = PUBLISH_DENIED.get_or_init(|| Mutex::new(std::collections::HashSet::new()));
    if denied.lock().unwrap_or_else(|p| p.into_inner()).contains(&pair) {
        return true;
    }
    {
        let consulted = PUBLISH_DISK_CONSULTED.get_or_init(|| Mutex::new(std::collections::HashSet::new()));
        if !consulted.lock().unwrap_or_else(|p| p.into_inner()).insert(pair.clone()) {
            return false;
        }
    }
    if std::env::var(RETRY_REFUSED_ENV).map(|v| v == "1").unwrap_or(false) {
        return false;
    }
    let now = unix_now();
    let Some(at) = publish_refused_on_disk(&refusals_file(), &key, subject, now, STREAM_CREATE_REFUSAL_TTL) else {
        return false;
    };
    let ago_h = now.saturating_sub(at) / 3600;
    let left_h = STREAM_CREATE_REFUSAL_TTL
        .as_secs()
        .saturating_sub(now.saturating_sub(at))
        .div_ceil(3600);
    eprintln!(
        "[nats] publish to \"{}\" was refused to {} {ago_h}h ago; not offering it to that broker again for ~{left_h}h ({RETRY_REFUSED_ENV}=1 asks now; kannaka-memory#1106)",
        crate::sanitize_display(subject),
        crate::sanitize_display(&key)
    );
    denied.lock().unwrap_or_else(|p| p.into_inner()).insert(pair);
    true
}

/// The broker just refused `subject` to this identity: hold it for this
/// process and write it down for the next.
fn remember_publish_refusal(url: &str, explicit: Option<&(String, String)>, subject: &str) {
    let key = refusal_key(url, explicit);
    PUBLISH_DENIED
        .get_or_init(|| Mutex::new(std::collections::HashSet::new()))
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(publish_pair(&key, subject));
    persist_publish_refusal(&refusals_file(), &key, subject, unix_now());
}

/// True for the error `confirm("publish", …)` returns when the broker refused
/// the subject on ACL grounds (see [`permissions_error`]).
fn is_publish_refusal(e: &NatsError) -> bool {
    matches!(e, NatsError::Protocol(m) if m.starts_with("publish denied by broker"))
}

/// Read side of [`note_stream_create_denied`].
fn stream_create_denied_in_process() -> bool {
    PROCESS_STREAM_CREATE_DENIED.load(std::sync::atomic::Ordering::Relaxed)
}

/// How to report a `-ERR` that arrives while a JetStream request is in flight.
///
/// #969: the broker refusing `$JS.API.STREAM.CREATE` to a reader identity is
/// an EXPECTED condition, fully handled — `created=false`, the read lane is
/// proven by `stream_readable`, and `jetstream_ok` stays true. Printing it as
/// `[nats] server error: …` made it read like a fault. On O1, where #563 makes
/// `swarm serve` exit to reload roughly every four minutes, that was hundreds
/// of alarming lines a day; on the night of the 0.16.6 roll they were misread
/// as the cause of the restarts, which they were not.
///
/// Reclassifying the LINE only. Nothing about the create path changes: a
/// genuine writer never receives this refusal, so no writer is downgraded.
#[derive(Debug, PartialEq, Eq)]
enum ServerErrReport {
    /// Something this code does not expect. Say so.
    ServerError,
    /// The broker declining stream creation to an identity that does not own
    /// streams. `first_time` is false once the process has already said it,
    /// so four transports do not say it four times.
    StreamCreateRefused { first_time: bool },
}

fn classify_server_err(msg: &str, already_denied: bool) -> ServerErrReport {
    if names_denied_stream_create(msg) {
        ServerErrReport::StreamCreateRefused {
            first_time: !already_denied,
        }
    } else {
        ServerErrReport::ServerError
    }
}

/// Test-only: clear the process refusal. The flag is global to the test binary,
/// so a test that sets it must put it back or it silently disables stream
/// creation for every test that runs afterwards.
#[cfg(test)]
fn reset_stream_create_denied_for_test() {
    PROCESS_STREAM_CREATE_DENIED.store(false, std::sync::atomic::Ordering::Relaxed);
}

fn should_issue_stream_create(create_denied_here: bool) -> bool {
    !create_denied_here
        && !PROCESS_STREAM_CREATE_DENIED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether to attempt `$JS.API.STREAM.CREATE` for the PRESENCE stream (#933).
///
/// `should_attempt_stream_create` gates on "we supplied credentials", which is
/// not the same question as "the broker demands them". Against an OPEN broker
/// — `nats-server -js` on a developer's laptop, a throwaway CI bus, the first
/// boot of a new swarm — an unauthenticated client is allowed to create the
/// stream, and refusing to try means `KANNAKA_PRESENCE` is never created at
/// all and `swarm peers` stays empty forever.
///
/// So the gate is "is the create known to be denied?", not "are we anonymous?":
///
///   - authenticated: attempt it, as before, unless this connection has
///     already been refused once;
///   - anonymous and the stream is ALREADY THERE (the production swarm, where
///     anon is denied the control lane by ADR-0042): nothing to create, and
///     issuing it would only buy a broker-side "Permissions Violation" per
///     join — the ~113-a-minute noise #928 removed;
///   - anonymous and the stream is ABSENT: try. On an open broker this is the
///     bootstrap; on a closed one it costs a single denial, which is then
///     remembered for the life of the connection.
fn should_attempt_presence_create(
    authenticated: bool,
    create_denied_here: bool,
    stream_absent: bool,
) -> bool {
    if create_denied_here {
        return false;
    }
    authenticated || stream_absent
}

/// JetStream API error code for "stream not found".
const JS_ERR_STREAM_NOT_FOUND: u64 = 10059;

/// Read a JetStream API reply as evidence about the STREAM rather than the
/// request (#928): a clean reply, or an error about anything but the stream's
/// existence (10037 "no message found" is the usual one from a MSG.GET probe),
/// means the stream is there; 10059 means it is not.
fn js_reply_names_an_existing_stream(reply: &serde_json::Value) -> bool {
    match reply.get("error") {
        None => true,
        Some(err) => err.get("err_code").and_then(|c| c.as_u64()) != Some(JS_ERR_STREAM_NOT_FOUND),
    }
}

/// The line `swarm join` prints when this identity could not create the
/// presence stream (#928). Only when the stream is genuinely absent is
/// presence actually dropped; when it exists, the node is listed by other
/// hosts — an anonymous member as `(unverified)`, which is what anonymous
/// membership costs, not invisibility.
pub fn presence_stream_notice(create_err: &str, stream_exists: bool, authenticated: bool) -> String {
    if stream_exists {
        if authenticated {
            "[nats] presence stream present (read-only identity); this agent will be listed by other hosts"
                .to_string()
        } else {
            "[nats] presence stream present (read-only identity); this agent will be listed by other \
             hosts as (unverified) — anonymous membership"
                .to_string()
        }
    } else {
        format!(
            "[nats] WARNING: presence stream unavailable ({create_err}) — this agent will NOT appear \
             in `swarm peers`. Presence publishes will be accepted by the broker and dropped."
        )
    }
}

fn permissions_error(op: &str, subject: &str, raw: &str, authenticated: bool) -> NatsError {
    let hint = if authenticated {
        "this connection IS authenticated, so the broker's ACL does not grant this subject to your user"
    } else {
        "this connection is ANONYMOUS — the subject requires authenticated NATS credentials (~/.kannaka-nats.env)"
    };
    NatsError::Protocol(format!(
        "{op} denied by broker for \"{subject}\": {hint} (server said: {raw})"
    ))
}

// ---------------------------------------------------------------------------
// Wire-protocol frame reader
// ---------------------------------------------------------------------------

/// One parsed NATS protocol frame.
enum Frame {
    /// A delivered message. `MSG` and `HMSG` both land here; for `HMSG` the
    /// header block is stripped from `payload` and its status code (e.g. the
    /// `503` of a no-responders notice) is surfaced as `status`. A plain
    /// `MSG` — and an `HMSG` whose header line carries no code — has `None`.
    Msg {
        subject: String,
        sid: String,
        reply_to: Option<String>,
        status: Option<u16>,
        payload: Vec<u8>,
    },
    Ping,
    Pong,
    OkAck,
    Info,
    ServerErr(String),
}

/// Outcome of one frame-read attempt.
enum ReadOutcome {
    Frame(Frame),
    /// Clean read timeout at a frame boundary — no bytes were consumed,
    /// the stream is still in sync. Safe to poll again.
    TimedOut,
    /// EOF — the server closed the connection.
    Closed,
}

/// Ceiling on a single MSG payload allocation. The NATS server default
/// max_payload is 1 MiB and nothing in the constellation raises it past
/// that; 8 MiB leaves generous headroom while making `MSG x 1 99999999999`
/// from a compromised/desynced peer a protocol error instead of an
/// allocation abort (#501).
const MAX_MSG_PAYLOAD: usize = 8 * 1024 * 1024;

/// Ceiling on one control line. INFO with auth/cluster metadata runs a few
/// KB; MSG headers and -ERR lines are tiny. A line that hasn't ended after
/// 16 KiB is not NATS protocol traffic.
const MAX_CONTROL_LINE: u64 = 16 * 1024;

/// Read one control line into `out`, BOUNDED to `MAX_CONTROL_LINE` bytes. A peer
/// (or MITM) that never sends `\n` — a desynced/garbage/hostile server — would
/// otherwise grow `out` without bound and OOM us. `take` caps the pull; a line
/// that hits the cap without a newline is a protocol desync. Returns bytes read.
fn read_control_line<R: BufRead>(reader: &mut R, out: &mut String) -> Result<usize, NatsError> {
    let n = {
        let mut limited = (&mut *reader).take(MAX_CONTROL_LINE);
        limited.read_line(out)?
    };
    if n as u64 >= MAX_CONTROL_LINE && !out.ends_with('\n') {
        return Err(NatsError::Protocol(format!(
            "control line exceeds {MAX_CONTROL_LINE} bytes without newline — protocol desync"
        )));
    }
    Ok(n)
}

/// How long the payload (+trailing CRLF) of a single MSG frame may take to
/// arrive once its header line has been read. The byte count is KNOWN at this
/// point, so a read timeout mid-payload is a transient stall — a lost TCP
/// segment has an RTO of 200ms–1s+, and a multi-KB ask/recall reply spans
/// several segments — NOT a desync. We ride timeouts out up to this bound
/// (#499). Before the fix, `swarm serve`'s 250ms socket timeout turned any
/// such stall into a fatal "short MSG payload read" and killed the daemon on
/// one WAN retransmission. Only after this whole budget elapses with zero
/// progress is the stream declared dead.
const MSG_FRAME_DEADLINE: Duration = Duration::from_secs(30);

/// Why a `read_exact_resumable` did not fill its buffer.
#[derive(Debug)]
enum ResumableReadError {
    /// The peer closed (read returned 0) partway through — the stream cannot
    /// be resynced, so the connection is dead.
    Eof,
    /// The overall frame deadline passed with the buffer still unfilled: the
    /// payload never finished arriving. Dead.
    Timeout,
    /// A non-timeout I/O error.
    Io(std::io::Error),
}

/// Fill `buf` completely, tolerating transient read timeouts.
///
/// `Read::read_exact` maps a `TimedOut`/`WouldBlock` to a fatal
/// `UnexpectedEof`-class error. For a NATS MSG payload the byte count is known
/// up front, so a timeout mid-payload is resumable: loop `read()` into the
/// unfilled tail, treating `TimedOut`/`WouldBlock`/`Interrupted` as "no
/// progress this poll — try again" until the buffer fills or `deadline`
/// passes. `Ok(0)` is a real EOF (peer closed mid-payload) and IS fatal — the
/// byte stream can no longer be resynced (#499).
fn read_exact_resumable<R: Read>(
    reader: &mut R,
    buf: &mut [u8],
    deadline: Instant,
) -> Result<(), ResumableReadError> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => return Err(ResumableReadError::Eof),
            Ok(n) => filled += n,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::Interrupted
                ) =>
            {
                if Instant::now() >= deadline {
                    return Err(ResumableReadError::Timeout);
                }
                // else: transient stall — poll again until the deadline.
            }
            Err(e) => return Err(ResumableReadError::Io(e)),
        }
    }
    Ok(())
}

/// Read a MSG/HMSG body of `nbytes` plus its trailing CRLF. `Ok(None)` means
/// the peer closed mid-body (a genuine close, not a desync).
fn read_msg_body<R: Read>(reader: &mut R, nbytes: usize) -> Result<Option<Vec<u8>>, NatsError> {
    if nbytes > MAX_MSG_PAYLOAD {
        // Wire-controlled size: allocating it unchecked lets one bogus
        // header abort the process. Nothing legitimate approaches this
        // (server max_payload defaults to 1 MiB).
        return Err(NatsError::Protocol(format!(
            "MSG payload {nbytes} exceeds {MAX_MSG_PAYLOAD} byte cap — refusing allocation"
        )));
    }
    // Resumable payload read: the byte count is known, so a mid-payload
    // read timeout (a lost segment straddling a short socket timeout) is
    // ridden out to MSG_FRAME_DEADLINE rather than treated as a desync
    // (#499). One shared deadline covers the payload AND the trailing CRLF.
    let frame_deadline = Instant::now() + MSG_FRAME_DEADLINE;
    let mut payload = vec![0u8; nbytes];
    match read_exact_resumable(reader, &mut payload, frame_deadline) {
        Ok(()) => {}
        // Peer closed mid-payload — a genuine connection close, so hand the
        // caller a clean Closed (reconnect/exit) rather than a desync error.
        Err(ResumableReadError::Eof) => return Ok(None),
        Err(ResumableReadError::Timeout) => {
            return Err(NatsError::Protocol(format!(
                "MSG payload stalled past {MSG_FRAME_DEADLINE:?} — connection dead"
            )))
        }
        Err(ResumableReadError::Io(e)) => return Err(NatsError::Io(e)),
    }
    let mut crlf = [0u8; 2];
    match read_exact_resumable(reader, &mut crlf, frame_deadline) {
        Ok(()) => {}
        Err(ResumableReadError::Eof) => return Ok(None),
        Err(ResumableReadError::Timeout) => {
            return Err(NatsError::Protocol(
                "MSG trailing CRLF stalled — connection dead".to_string(),
            ))
        }
        Err(ResumableReadError::Io(e)) => return Err(NatsError::Io(e)),
    }
    if &crlf != b"\r\n" {
        return Err(NatsError::Protocol(
            "MSG payload not followed by CRLF".to_string(),
        ));
    }
    Ok(Some(payload))
}

/// Status code from an HMSG header block's first line (`NATS/1.0 503` or
/// `NATS/1.0 503 No Responders`). `None` for a plain `NATS/1.0` line or
/// anything that is not a NATS header block.
fn parse_header_status(block: &[u8]) -> Option<u16> {
    let first = block.split(|&b| b == b'\n').next()?;
    let first = std::str::from_utf8(first).ok()?.trim_end_matches('\r');
    let rest = first.strip_prefix("NATS/1.0")?;
    let code = rest.split_whitespace().next()?;
    if code.len() == 3 {
        code.parse().ok()
    } else {
        None
    }
}

/// Read exactly one protocol frame. Returns `Err` on any condition that
/// desyncs the byte stream (partial line consumed before a timeout, short
/// payload read, unparseable MSG header, missing CRLF, non-UTF-8 control
/// line) — after such an error the connection must be considered dead.
fn read_frame<R: BufRead>(reader: &mut R) -> Result<ReadOutcome, NatsError> {
    let mut line = String::new();
    // Bound control-line growth: `take` caps how many bytes this read_line
    // can pull, so a stream that never sends '\n' (desync, garbage peer)
    // errors out instead of growing `line` without bound.
    let read_result = {
        let mut limited = (&mut *reader).take(MAX_CONTROL_LINE);
        limited.read_line(&mut line)
    };
    if let Ok(n) = read_result {
        if n as u64 >= MAX_CONTROL_LINE && !line.ends_with('\n') {
            return Err(NatsError::Protocol(format!("control line exceeds {MAX_CONTROL_LINE} bytes without newline — protocol desync")));
        }
    }
    match read_result {
        Ok(0) => return Ok(ReadOutcome::Closed),
        Ok(_) => {}
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) =>
        {
            if line.is_empty() {
                return Ok(ReadOutcome::TimedOut);
            }
            // Bytes of a control line were consumed before the timeout hit;
            // they are lost and the stream is desynced. Fatal.
            return Err(NatsError::Protocol(format!(
                "read timed out mid-frame ({} bytes consumed) — protocol desync",
                line.len()
            )));
        }
        Err(e) => return Err(NatsError::Io(e)),
    }

    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix("MSG ") {
        // Wire format:
        //   MSG <subject> <sid> <#bytes>
        //   MSG <subject> <sid> <reply-to> <#bytes>
        let parts: Vec<&str> = rest.split_whitespace().collect();
        let (subject, sid, reply_to, nbytes_str) = match parts.len() {
            3 => (parts[0], parts[1], None, parts[2]),
            4 => (parts[0], parts[1], Some(parts[2]), parts[3]),
            n => {
                return Err(NatsError::Protocol(format!("malformed MSG header ({n} fields): {trimmed}")))
            }
        };
        let nbytes: usize = nbytes_str.parse().map_err(|_| {
            NatsError::Protocol(format!("invalid MSG byte count: {trimmed}"))
        })?;
        let Some(payload) = read_msg_body(reader, nbytes)? else {
            return Ok(ReadOutcome::Closed);
        };
        return Ok(ReadOutcome::Frame(Frame::Msg {
            subject: subject.to_string(),
            sid: sid.to_string(),
            reply_to: reply_to.map(String::from),
            status: None,
            payload,
        }));
    }
    if let Some(rest) = trimmed.strip_prefix("HMSG ") {
        // Only sent to a connection that declared `headers: true` in CONNECT
        // (see `ProbingPublisher`). Wire format:
        //   HMSG <subject> <sid> <#header bytes> <#total bytes>
        //   HMSG <subject> <sid> <reply-to> <#header bytes> <#total bytes>
        // The total covers the header block AND the body.
        let parts: Vec<&str> = rest.split_whitespace().collect();
        let (subject, sid, reply_to, hdr_str, total_str) = match parts.len() {
            4 => (parts[0], parts[1], None, parts[2], parts[3]),
            5 => (parts[0], parts[1], Some(parts[2]), parts[3], parts[4]),
            n => {
                return Err(NatsError::Protocol(format!(
                    "malformed HMSG header ({n} fields): {trimmed}"
                )))
            }
        };
        let bad = || NatsError::Protocol(format!("invalid HMSG byte counts: {trimmed}"));
        let hdr_len: usize = hdr_str.parse().map_err(|_| bad())?;
        let total: usize = total_str.parse().map_err(|_| bad())?;
        if hdr_len > total {
            return Err(bad());
        }
        let Some(mut body) = read_msg_body(reader, total)? else {
            return Ok(ReadOutcome::Closed);
        };
        let status = parse_header_status(&body[..hdr_len]);
        let payload = body.split_off(hdr_len);
        return Ok(ReadOutcome::Frame(Frame::Msg {
            subject: subject.to_string(),
            sid: sid.to_string(),
            reply_to: reply_to.map(String::from),
            status,
            payload,
        }));
    }
    if trimmed == "PING" {
        return Ok(ReadOutcome::Frame(Frame::Ping));
    }
    if trimmed == "PONG" {
        return Ok(ReadOutcome::Frame(Frame::Pong));
    }
    if trimmed == "+OK" {
        return Ok(ReadOutcome::Frame(Frame::OkAck));
    }
    if let Some(rest) = trimmed.strip_prefix("-ERR") {
        return Ok(ReadOutcome::Frame(Frame::ServerErr(
            rest.trim().trim_matches('\'').to_string(),
        )));
    }
    if trimmed == "INFO" || trimmed.starts_with("INFO ") {
        return Ok(ReadOutcome::Frame(Frame::Info));
    }
    Err(NatsError::Protocol(format!(
        "unexpected protocol line: {}",
        trimmed.chars().take(80).collect::<String>()
    )))
}

/// Write one PUB frame (header + payload + CRLF) and flush, through the
/// dead-flag choke point. Building the frame in one buffer means a failure
/// is all-or-mostly-nothing at the syscall level, and `write_frames` marks
/// the Conn dead on any partial landing either way.
fn write_pub(conn: &mut Conn, subject: &str, payload: &[u8]) -> Result<(), NatsError> {
    let mut frame = Vec::with_capacity(payload.len() + subject.len() + 32);
    let _ = write!(frame, "PUB {} {}\r\n", subject, payload.len());
    frame.extend_from_slice(payload);
    frame.extend_from_slice(b"\r\n");
    conn.write_frames(&frame)
}

/// The two halves of one NATS connection. The reader is persistent: it must
/// never be recreated mid-connection because `BufReader` may have pre-read
/// bytes past the kernel cursor; dropping it would silently discard them.
struct Conn {
    writer: TcpStream,
    reader: BufReader<TcpStream>,
    /// Set when a write failed partway through a frame (e.g. a write timeout
    /// after the PUB header but before the payload). The outbound byte stream
    /// is desynced at that point: any further bytes — including a buffered
    /// replay — would be parsed by the server as the remainder of the
    /// truncated frame, silently publishing garbage. A dead Conn must never
    /// be written again; `reconnect()` replaces it wholesale.
    dead: bool,
    /// Did this connection's CONNECT present credentials? Used only to phrase
    /// a permissions refusal helpfully (#562) — an anonymous connection gets
    /// pointed at `~/.kannaka-nats.env`. Never used to PREDICT what the broker
    /// will allow: an unauthenticated local broker permits everything, and the
    /// committed server config has drifted from deployed reality in both
    /// directions, so the broker's own answer is the only reliable source.
    authenticated: bool,
    /// Has THIS broker refused `$JS.API.STREAM.CREATE` on THIS connection?
    ///
    /// The broker's own answer, which is the only reliable one (#933). Set
    /// when a `Permissions Violation` naming the create subject arrives, and
    /// gone when the connection is replaced by `reconnect()`. Used to stop
    /// re-issuing a create that is known to be denied, rather than to guess
    /// from "we supplied no credentials" that it would be.
    stream_create_denied: bool,
}

impl Conn {
    fn set_read_timeout(&self, t: Option<Duration>) -> Result<(), NatsError> {
        // writer and reader are `try_clone()`s of one socket, but the timeout
        // does NOT carry between them on Windows: there `try_clone` duplicates
        // the handle and SO_RCVTIMEO stays per handle. Setting it on the
        // writer alone left every read on the reader at the 5 s connect
        // default, so `request_one` with a longer deadline gave up at ~5 s
        // (#1076, measured on Windows 11; Linux shares the option and never
        // showed it). Set it on both; the reader is the one that reads.
        self.writer.set_read_timeout(t).map_err(NatsError::Io)?;
        self.reader.get_ref().set_read_timeout(t).map_err(NatsError::Io)
    }

    /// Current read timeout of the handle that reads, falling back to the
    /// connection default if the getter fails.
    fn read_timeout(&self) -> Option<Duration> {
        self.reader
            .get_ref()
            .read_timeout()
            .unwrap_or(Some(DEFAULT_IO_TIMEOUT))
    }

    fn pong(&mut self) -> Result<(), NatsError> {
        self.write_frames(b"PONG\r\n")
    }

    /// Round-trip a PING and fail if the server refused `subject` in the
    /// meantime (#562).
    ///
    /// NATS answers a denied SUB/PUB with an ASYNC `-ERR Permissions
    /// Violation`, so a fire-and-forget operation returns `Ok` on something the
    /// broker threw away — `swarm serve` announced itself subscribed to
    /// `KANNAKA.ask.*` and then sat deaf forever. PING/PONG is ordered behind
    /// the preceding frame, so by the time PONG arrives any refusal of it has
    /// already been delivered. Same pattern `handshake` uses.
    ///
    /// Errors are scoped to this operation: a permissions violation does not
    /// kill the connection, and an unrelated `-ERR` is left to the paths that
    /// already interpret it.
    fn confirm(&mut self, op: &str, subject: &str) -> Result<(), NatsError> {
        self.confirm_outcome(op, subject).map(|_| ())
    }

    /// [`Self::confirm`], saying whether the PONG actually came back.
    /// `Ok(false)` means the confirmation went unanswered (timeout, or more
    /// frames than the bound): not a refusal, and not an acceptance either.
    /// #1071 needs the difference: a verdict learned once is kept for the
    /// life of the process, so silence must not be filed as "accepted".
    fn confirm_outcome(&mut self, op: &str, subject: &str) -> Result<bool, NatsError> {
        self.write_frames(b"PING\r\n")?;
        // Bounded: a handful of frames may be queued ahead of our PONG.
        for _ in 0..16 {
            match read_frame(&mut self.reader)? {
                ReadOutcome::Frame(Frame::Pong) => return Ok(true),
                ReadOutcome::Frame(Frame::Ping) => self.pong()?,
                ReadOutcome::Frame(Frame::ServerErr(m)) => {
                    if is_permissions_error(&m) {
                        return Err(permissions_error(op, subject, &m, self.authenticated));
                    }
                    if is_auth_error(&m) {
                        return Err(NatsError::Disconnected(m));
                    }
                    eprintln!("[nats] server error: {m}");
                }
                // A MSG that raced in front of our PONG is real traffic; the
                // subscription reader will see it on the socket after us.
                ReadOutcome::Frame(_) => continue,
                // Never fail an operation because confirmation was slow — the
                // publish/subscribe itself already went out. Silence is not
                // evidence of refusal.
                ReadOutcome::TimedOut => return Ok(false),
                ReadOutcome::Closed => {
                    return Err(NatsError::Disconnected(
                        "connection closed awaiting confirmation".to_string(),
                    ))
                }
            }
        }
        Ok(false)
    }

    /// The single choke point for outbound bytes. Refuses to touch a
    /// desynced stream, and marks the stream desynced when a write fails
    /// (any I/O error here may have left partial frame bytes on the wire —
    /// further writes would be parsed as the tail of the truncated frame).
    /// Every writer MUST route through this; direct `self.writer` access
    /// is reserved for `try_clone` in subscription setup.
    fn write_frames(&mut self, bytes: &[u8]) -> Result<(), NatsError> {
        if self.dead {
            return Err(NatsError::Disconnected(
                "connection desynced by an earlier mid-frame write failure — reconnect required"
                    .to_string(),
            ));
        }
        let result = self
            .writer
            .write_all(bytes)
            .and_then(|()| self.writer.flush());
        if let Err(e) = result {
            self.dead = true;
            return Err(NatsError::Io(e));
        }
        Ok(())
    }
}

/// Perform the TCP connect + INFO/CONNECT/PING/PONG handshake. Shared by
/// `connect()` and `reconnect()` so both send the same authenticated
/// CONNECT payload (NATS_USER/NATS_PASSWORD env, falling back to URL
/// credentials). ADR-0026 #73.
/// Pick the identity to present in CONNECT: explicit > env > URL.
///
/// Split out of `handshake` because it is the whole of the identity decision
/// and `handshake` itself needs a live socket to exercise.
fn resolve_creds(
    explicit: Option<&(String, String)>,
    env_user: String,
    env_pass: String,
    url_creds: Option<(String, String)>,
) -> Option<(String, String)> {
    if let Some((u, p)) = explicit {
        return Some((u.clone(), p.clone()));
    }
    if !env_user.is_empty() && !env_pass.is_empty() {
        return Some((env_user, env_pass));
    }
    url_creds
}

/// Open an authenticated connection.
///
/// `explicit` is for callers that carry their OWN credential namespace and
/// must not inherit the ambient swarm identity — the hive bridge authenticates
/// as `HIVE_NATS_USER`, and on a box where the generic `NATS_USER` is also
/// exported (every kannaka unit that sources `.kannaka-nats.env`) the env
/// branch below would silently connect it as the wrong principal. Explicit
/// creds therefore outrank env, which outranks `user:pass@` in the URL.
/// `None` is exactly the previous behaviour.
fn handshake(url: &str, explicit: Option<&(String, String)>) -> Result<Conn, NatsError> {
    handshake_with(url, explicit, false).map(|(conn, _)| conn)
}

/// The CONNECT JSON. `no_responders` additionally declares `headers: true`
/// and `no_responders: true`, which makes the server answer a request whose
/// subject has NO subscribers with an immediate `HMSG ... NATS/1.0 503` on the
/// reply inbox (nats-server 2.2+). Only `ProbingPublisher` asks for it: the
/// shared `SwarmTransport` connections keep the exact CONNECT they always had,
/// so no existing request path starts seeing 503s where it used to time out.
fn connect_payload(creds: Option<&(String, String)>, no_responders: bool) -> String {
    let extra = if no_responders {
        r#","headers":true,"no_responders":true"#
    } else {
        ""
    };
    match creds {
        Some((user, pass)) => {
            // Escape JSON safely. Both fields are short tokens — quotation
            // and backslash are the only chars worth handling.
            let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
            format!(
                r#"{{"verbose":false,"pedantic":false,"name":"kannaka","lang":"rust","version":"0.1.0","protocol":1{},"user":"{}","pass":"{}"}}"#,
                extra,
                esc(user),
                esc(pass)
            )
        }
        None => format!(
            r#"{{"verbose":false,"pedantic":false,"name":"kannaka","lang":"rust","version":"0.1.0","protocol":1{extra}}}"#
        ),
    }
}

/// `handshake`, optionally opting into no-responders. Returns whether the
/// opt-in actually took effect (the server INFO must advertise `headers`).
fn handshake_with(
    url: &str,
    explicit: Option<&(String, String)>,
    want_no_responders: bool,
) -> Result<(Conn, bool), NatsError> {
    let (host, port, url_creds) = parse_nats_url(url)?;
    let addr = format!("{host}:{port}");
    use std::net::ToSocketAddrs;
    let socket_addr = addr
        .to_socket_addrs()
        .map_err(|e| NatsError::Connect(format!("DNS resolution failed for {addr}: {e}")))?
        .next()
        .ok_or_else(|| NatsError::Connect(format!("no addresses found for {addr}")))?;
    let stream = TcpStream::connect_timeout(&socket_addr, DEFAULT_IO_TIMEOUT)
        .map_err(|e| NatsError::Connect(format!("failed to connect to {addr}: {e}")))?;

    stream.set_read_timeout(Some(DEFAULT_IO_TIMEOUT))?;
    stream.set_write_timeout(Some(DEFAULT_IO_TIMEOUT))?;

    let mut writer = stream.try_clone()?;
    // This BufReader lives for the whole connection (it becomes Conn.reader),
    // so no pre-read bytes are ever discarded by an into_inner()/drop.
    let mut reader = BufReader::new(stream);

    // Read the INFO line (bounded — a hostile/MITM server could otherwise stream
    // an unbounded INFO during the pre-auth handshake and OOM the client).
    let mut info_line = String::new();
    read_control_line(&mut reader, &mut info_line)?;
    if !info_line.starts_with("INFO ") {
        return Err(NatsError::Protocol(format!(
            "expected INFO, got: {}",
            info_line.trim()
        )));
    }
    // Inspect the server INFO: we cannot speak TLS, so fail with a clear
    // message instead of a confusing "expected PONG" later.
    let mut server_headers = false;
    if let Ok(info) =
        serde_json::from_str::<serde_json::Value>(info_line["INFO ".len()..].trim())
    {
        if info
            .get("tls_required")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            return Err(NatsError::Connect(
                "server requires TLS, which this client does not support".to_string(),
            ));
        }
        server_headers = info
            .get("headers")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
    }
    let no_responders = want_no_responders && server_headers;

    // Credentials: env vars take precedence, then URL user:pass@. Anonymous
    // connections get the server's anonymous permissions (read-only).
    let env_user = std::env::var("NATS_USER").unwrap_or_default();
    let env_pass = std::env::var("NATS_PASSWORD").unwrap_or_default();
    let creds = resolve_creds(explicit, env_user, env_pass, url_creds);
    let connect_payload = connect_payload(creds.as_ref(), no_responders);
    write!(writer, "CONNECT {connect_payload}\r\n")?;
    write!(writer, "PING\r\n")?;
    writer.flush()?;

    // Wait for the actual PONG. +OK / async INFO lines are skipped (they are
    // not success); -ERR (e.g. Authorization Violation) fails the handshake.
    for _ in 0..10 {
        match read_frame(&mut reader)? {
            ReadOutcome::Frame(Frame::Pong) => {
                return Ok((
                    Conn {
                        writer,
                        reader,
                        dead: false,
                        authenticated: creds.is_some(),
                        stream_create_denied: false,
                    },
                    no_responders,
                ))
            }
            ReadOutcome::Frame(Frame::Ping) => {
                write!(writer, "PONG\r\n")?;
                writer.flush()?;
            }
            ReadOutcome::Frame(Frame::ServerErr(m)) => {
                return Err(NatsError::Connect(format!("server rejected connect: {m}")));
            }
            ReadOutcome::Frame(_) => continue,
            ReadOutcome::TimedOut => {
                return Err(NatsError::Protocol(
                    "timed out waiting for PONG during handshake".to_string(),
                ));
            }
            ReadOutcome::Closed => {
                return Err(NatsError::Connect(
                    "connection closed during handshake".to_string(),
                ));
            }
        }
    }
    Err(NatsError::Protocol(
        "no PONG after CONNECT (too many interleaved frames)".to_string(),
    ))
}

// ---------------------------------------------------------------------------
// No-responders delivery probe (`kannaka inbox send`)
// ---------------------------------------------------------------------------

/// What the broker said about a probed publish.
///
/// Core NATS is fire-and-forget: a PUB to a subject nobody subscribes to is
/// accepted and silently dropped. `KANNAKA.inbox.<agent>` is not captured by
/// any JetStream stream, so a directed inbox message to an agent that is not
/// running `inbox serve` simply vanished while the sender printed success.
/// The probe publishes with a reply inbox on a no-responders connection so
/// the broker itself reports whether anyone received it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListenerProbe {
    /// The broker answered `503 No Responders`: zero subscribers on the
    /// subject, so the message was dropped. Nothing will ever read it.
    NoListener,
    /// The broker routed the message to at least one subscriber. This proves
    /// delivery to *a* subscriber of the subject, not that a handler ran.
    Listening,
    /// The broker refused the publish (ACL). Nothing was delivered.
    Denied(String),
    /// Published, but whether anyone received it could not be determined
    /// (server without header support, reply inbox refused, no answer in the
    /// window, connection lost). Carries the reason.
    Unconfirmed(String),
}

/// Consume server frames after a probe's `SUB <inbox> <sid>` / `PUB <subject>
/// <inbox>` / `PING` until the outcome is known.
///
/// Ordering is what makes this fast and exact: the server decides interest
/// while processing our PUB and queues any 503 onto our connection before it
/// processes the PING that follows, so the PONG is the "no 503 is coming"
/// barrier. The deadline only matters when the server is slow or silent.
fn await_listener_probe<R: BufRead>(
    reader: &mut R,
    write: &mut dyn FnMut(&[u8]) -> Result<(), NatsError>,
    sid: &str,
    subject: &str,
    deadline: Instant,
) -> ListenerProbe {
    let mut inbox_denied: Option<String> = None;
    loop {
        match read_frame(reader) {
            Ok(ReadOutcome::Frame(Frame::Msg {
                sid: msid, status, ..
            })) if msid == sid => {
                return if status == Some(503) {
                    ListenerProbe::NoListener
                } else {
                    // A genuine reply on our inbox — someone got it.
                    ListenerProbe::Listening
                };
            }
            Ok(ReadOutcome::Frame(Frame::Msg { .. })) => continue,
            Ok(ReadOutcome::Frame(Frame::Ping)) => {
                if let Err(e) = write(b"PONG\r\n") {
                    return ListenerProbe::Unconfirmed(format!(
                        "connection lost answering PING: {e}"
                    ));
                }
            }
            Ok(ReadOutcome::Frame(Frame::Pong)) => {
                return match inbox_denied {
                    Some(m) => ListenerProbe::Unconfirmed(format!(
                        "broker refused the reply inbox, so it could not report a missing listener ({m})"
                    )),
                    None => ListenerProbe::Listening,
                };
            }
            Ok(ReadOutcome::Frame(Frame::ServerErr(m))) => {
                if is_permissions_error(&m) {
                    if m.to_ascii_lowercase().contains("publish") {
                        return ListenerProbe::Denied(format!(
                            "broker refused publish to \"{subject}\" ({m})"
                        ));
                    }
                    inbox_denied = Some(m);
                } else if is_auth_error(&m) {
                    return ListenerProbe::Unconfirmed(format!("server error: {m}"));
                } else {
                    eprintln!("[nats] server error: {m}");
                }
            }
            Ok(ReadOutcome::Frame(_)) => continue,
            Ok(ReadOutcome::TimedOut) => {
                if Instant::now() >= deadline {
                    return ListenerProbe::Unconfirmed(
                        "the server did not answer the delivery probe in time".to_string(),
                    );
                }
            }
            Ok(ReadOutcome::Closed) => {
                return ListenerProbe::Unconfirmed(
                    "connection closed before the server answered the delivery probe".to_string(),
                )
            }
            Err(e) => return ListenerProbe::Unconfirmed(format!("protocol error: {e}")),
        }
        if Instant::now() >= deadline {
            return ListenerProbe::Unconfirmed(
                "the server did not answer the delivery probe in time".to_string(),
            );
        }
    }
}

/// A short-lived, single-purpose connection that opted into NATS
/// no-responders (`headers` + `no_responders` in CONNECT), so a publish can
/// learn whether anything was subscribed to receive it.
///
/// Deliberately separate from `SwarmTransport`: the flag changes what the
/// server sends back for EVERY request on the connection (a 503 instead of
/// silence), and the long-lived transport's request paths were written
/// against silence. No JetStream setup, no reconnect, no buffering — connect,
/// publish, drop.
pub struct ProbingPublisher {
    conn: Conn,
    no_responders: bool,
    next_sid: u64,
}

impl ProbingPublisher {
    /// Connect with the ambient identity (`NATS_USER`/`NATS_PASSWORD`, else
    /// URL credentials), requesting no-responders support.
    pub fn connect(url: &str) -> Result<Self, NatsError> {
        let (conn, no_responders) = handshake_with(url, None, true)?;
        Ok(Self {
            conn,
            no_responders,
            next_sid: 1,
        })
    }

    /// Did the server accept the no-responders opt-in (it advertised
    /// `headers` in INFO)? When false, `publish_probing` can only publish.
    pub fn supports_no_responders(&self) -> bool {
        self.no_responders
    }

    /// Publish `payload` to `subject` and report whether the broker delivered
    /// it to any subscriber. Returns within one round trip in the normal case,
    /// and never later than `window`. `Err` only when the publish itself
    /// could not be written.
    pub fn publish_probing(
        &mut self,
        subject: &str,
        payload: &[u8],
        window: Duration,
    ) -> Result<ListenerProbe, NatsError> {
        if !self.no_responders {
            self.publish(subject, payload)?;
            return Ok(ListenerProbe::Unconfirmed(
                "the server does not support no-responders (needs nats-server 2.2+ with headers)"
                    .to_string(),
            ));
        }
        check_inbox_prefix(&mut self.conn, self.next_sid);
        self.next_sid += 1;
        let inbox = new_inbox("probe");
        let sid = self.next_sid.to_string();
        self.next_sid += 1;
        let mut frame = Vec::with_capacity(payload.len() + inbox.len() * 2 + subject.len() + 64);
        let _ = write!(frame, "SUB {inbox} {sid}\r\n");
        let _ = write!(frame, "PUB {} {} {}\r\n", subject, inbox, payload.len());
        frame.extend_from_slice(payload);
        frame.extend_from_slice(b"\r\nPING\r\n");
        self.conn.write_frames(&frame)?;

        let prev = self.conn.read_timeout();
        let _ = self
            .conn
            .set_read_timeout(Some(window.max(Duration::from_millis(10))));
        let deadline = Instant::now() + window;
        let outcome = {
            let Conn { reader, writer, .. } = &mut self.conn;
            let mut write = |b: &[u8]| -> Result<(), NatsError> {
                writer
                    .write_all(b)
                    .and_then(|()| writer.flush())
                    .map_err(NatsError::Io)
            };
            await_listener_probe(reader, &mut write, &sid, subject, deadline)
        };
        let _ = self
            .conn
            .write_frames(format!("UNSUB {sid}\r\n").as_bytes());
        let _ = self.conn.set_read_timeout(prev);
        Ok(outcome)
    }

    /// Plain publish on the probing connection, confirmed against an async
    /// broker refusal (same PING barrier `SwarmTransport` uses).
    pub fn publish(&mut self, subject: &str, payload: &[u8]) -> Result<(), NatsError> {
        write_pub(&mut self.conn, subject, payload)?;
        self.conn.confirm("publish", subject)
    }
}

/// A message buffered during disconnect, replayed on reconnect.
#[derive(Clone)]
struct BufferedMessage {
    subject: String,
    payload: Vec<u8>,
    /// Failed replay attempts. Replay is strictly order-preserving, so a
    /// message that can never be written (e.g. it exceeds the server's
    /// max_payload and kills the connection every time) would otherwise
    /// pin the buffer head forever — every later message, including
    /// presence announces, queues behind it while the daemon logs
    /// "reconnected" each cycle. Dropped loudly after MAX_REPLAY_ATTEMPTS.
    attempts: u32,
}

/// Replay attempts before a head-of-buffer message is declared poison and
/// dropped so the queue behind it can drain.
const MAX_REPLAY_ATTEMPTS: u32 = 5;

/// A minimal synchronous NATS client with JetStream KV, events, and reconnection.
pub struct SwarmTransport {
    conn: Arc<Mutex<Conn>>,
    url: String,
    /// Monotonic subscription-id allocator. Every SUB (long-running
    /// subscriptions AND one-shot RPC inboxes) gets a unique sid so a
    /// timed-out request can never collide with a later subscription.
    next_sid: AtomicU64,
    jetstream_ok: bool,
    /// True only when this connection may CREATE/UPDATE streams (the writer
    /// identity). `jetstream_ok` alone means readable — a create-denied
    /// client (anon) reads retained state but must not attempt bucket/stream
    /// management.
    jetstream_writable: bool,
    connected: Arc<Mutex<bool>>,
    publish_buffer: Arc<Mutex<VecDeque<BufferedMessage>>>,
    /// Last in-place revival attempt (see `try_revive_locked`). Rate-limits
    /// redials so a daemon publishing frequently against a downed server
    /// pays one connect timeout per REVIVE_INTERVAL, not per publish.
    last_revive: Arc<Mutex<Option<Instant>>>,
    /// Credentials supplied by the caller rather than read from the ambient
    /// environment. Held so `reconnect()` and `try_revive_locked()` re-present
    /// the SAME identity — a redial that silently fell back to env/URL creds
    /// would come back as a different principal with different ACLs.
    explicit_creds: Option<(String, String)>,
}

/// Minimum spacing between in-place redial attempts from `try_revive_locked`.
const REVIVE_INTERVAL: Duration = Duration::from_secs(15);

// ──────────────────────────────────────────────────────────────────
// ADR-0028 — durable event-sourced HRM. Streams declared as data;
// `ensure_event_stream(kind)` builds the JetStream config from the
// spec table so adding a new stream is one variant + one arm.
// ──────────────────────────────────────────────────────────────────

/// Declarative spec for a JetStream stream. All ADR-0028 streams share
/// `retention=limits, storage=file, discard=old, num_replicas=1`; the
/// per-stream fields below are the only knobs that vary.
pub struct StreamSpec {
    pub name: &'static str,
    pub subjects: &'static [&'static str],
    pub max_age_days: Option<i64>,
    pub max_msgs_per_subject: Option<i64>,
    pub max_msg_size: Option<i64>,
}

/// The three durable streams that back ADR-0028's event-sourced HRM.
/// Iterate via `StreamKind::ALL` for bulk operations (e.g. `events init`).
#[derive(Clone, Copy, Debug)]
pub enum StreamKind {
    /// Per-agent remember/forget/dream log. 90-day window.
    /// Subject: `KANNAKA.events.memory.<agent_id>.>`
    MemoryEvents,
    /// Substrate absorb/anchor/flush log. 365-day window — the substrate IS
    /// the long memory; its event log is the constellation's diary.
    /// Subject: `KANNAKA.events.substrate.>`
    SubstrateEvents,
    /// Periodic gzipped HRM snapshots. Last 168 per agent (one week of
    /// hourly snapshots). Replay can warm-start from a snapshot instead
    /// of from event zero. Subject: `KANNAKA.snapshots.>`
    Snapshots,
}

impl StreamKind {
    pub const ALL: &'static [StreamKind] = &[
        StreamKind::MemoryEvents,
        StreamKind::SubstrateEvents,
        StreamKind::Snapshots,
    ];

    pub fn spec(self) -> StreamSpec {
        match self {
            StreamKind::MemoryEvents => StreamSpec {
                name: "KANNAKA_MEMORY_EVENTS",
                subjects: &["KANNAKA.events.memory.>"],
                max_age_days: Some(90),
                max_msgs_per_subject: None,
                max_msg_size: None,
            },
            StreamKind::SubstrateEvents => StreamSpec {
                name: "KANNAKA_SUBSTRATE_EVENTS",
                subjects: &["KANNAKA.events.substrate.>"],
                max_age_days: Some(365),
                max_msgs_per_subject: None,
                max_msg_size: None,
            },
            StreamKind::Snapshots => StreamSpec {
                name: "KANNAKA_SNAPSHOTS",
                subjects: &["KANNAKA.snapshots.>"],
                max_age_days: None,
                max_msgs_per_subject: Some(168),
                // Manifests only: the gzipped body lives on disk (body_path) and a
                // manifest is ~450 bytes. The old 100 MiB ceiling let two test
                // messages of 2.8 MB and 14 MB (2026-05-17) sit in the stream, and
                // the 14 MB one exceeds the client's 8 MiB read cap, so every
                // `events list-snapshots` died on it until it was purged on
                // 2026-10-05. ensure_js_stream UPDATEs a live stream to this spec,
                // so the ceiling has to be here, not only on the broker.
                max_msg_size: Some(1024 * 1024),
            },
        }
    }
}

/// A durable event published to JetStream. The variant determines the
/// subject and payload shape; every payload carries `event_id`,
/// `schema_version`, `agent_id`, `ts` so replay is idempotent.
///
/// Adding a new event type = one variant + one arm in `subject()` and
/// `payload_json()`. No surgery on the publish path.
pub enum EventPayload<'a> {
    /// A new memory was stored. Replay reconstructs the wavefront.
    /// Subject: `KANNAKA.events.memory.<agent_id>.remember`
    ///
    /// #1057: published from the shared write path for every persisted new
    /// memory, not only `kannaka remember`. `content` and `content_sha256`
    /// are `None` at the `ids` level (the default for every origin): both
    /// keys are then omitted from the payload, because a hash of the text
    /// lets a reader confirm a guess at it. `via` names the
    /// write origin (`cli`, `agent`, `dream`, `absorb`, `sync`, `import`, …).
    MemoryRemember {
        agent_id: &'a str,
        memory_id: &'a uuid::Uuid,
        content: Option<&'a str>,
        content_sha256: Option<&'a str>,
        importance: f32,
        modality: &'a str,
        via: &'a str,
    },
    /// A memory was deleted. Replay drops the matching memory_id.
    /// Subject: `KANNAKA.events.memory.<agent_id>.forget`
    ///
    /// #1157: published from every delete path (CLI, chat, triage, dedupe,
    /// dream prune/merge) after the delete is durable. `via` names who removed
    /// it, `reason` why (`crate::forget_events::REASON_*`), and `merged_into`
    /// the row a merge folded it into; that key is omitted when there is
    /// none. Never carries the deleted text or a hash of it.
    MemoryForget {
        agent_id: &'a str,
        memory_id: &'a uuid::Uuid,
        via: &'a str,
        reason: &'a str,
        merged_into: Option<&'a uuid::Uuid>,
    },
    /// A daemon-served recall returned these memories, best first. The
    /// durable record of a memory being *used* by someone other than its
    /// writer — what kannaka-wave E-004/E-007 score "later mattered"
    /// against. Carries the ids and scores, never the query text or the
    /// content: `query_sha256` lets a reader tell one poller asking the
    /// same thing every minute from many distinct askers without the log
    /// holding what anyone asked. Replay ignores it (it changes no state).
    /// Subject: `KANNAKA.events.memory.<agent_id>.recall`
    MemoryRecall {
        agent_id: &'a str,
        memory_ids: &'a [uuid::Uuid],
        similarities: &'a [f32],
        top_k: usize,
        query_sha256: &'a str,
        via: &'a str,
    },
    /// Wave-signature absorbed into the substrate. No per-agent suffix —
    /// every absorb in one stream for easier collective time-machine
    /// reconstruction. Subject: `KANNAKA.events.substrate.absorb`
    SubstrateAbsorb {
        agent_id: &'a str,
        class_index: u32,
        amplitude: f32,
        phase: f32,
        frequency: f32,
    },
    /// Full-HRM snapshot manifest. ADR-0028 Phase 2 + ADR-0026 Phase 5:
    /// the gzipped HRM body lives on local disk at `body_path` (or a
    /// future Object Store URL), the JetStream event carries only the
    /// manifest + path + size. This is because NATS silently caps
    /// payloads ~8-10MB even with max_payload bumped to 64MB; 35MB raw
    /// HRMs need out-of-band storage.
    /// Subject: `KANNAKA.snapshots.<agent_id>.full`
    SnapshotFull {
        agent_id: &'a str,
        version: &'a str,
        wavefronts: u64,
        clusters: u64,
        phi: f32,
        /// Path to the gzipped HRM body (local FS path today; URL once
        /// ADR-0026 Phase 5 Object Store lands).
        body_path: &'a str,
        /// Compressed body size in bytes.
        body_gz_bytes: u64,
    },
}

impl<'a> EventPayload<'a> {
    pub fn subject(&self) -> String {
        match self {
            EventPayload::MemoryRemember { agent_id, .. } => {
                format!("KANNAKA.events.memory.{agent_id}.remember")
            }
            EventPayload::MemoryForget { agent_id, .. } => {
                format!("KANNAKA.events.memory.{agent_id}.forget")
            }
            EventPayload::MemoryRecall { agent_id, .. } => {
                format!("KANNAKA.events.memory.{agent_id}.recall")
            }
            EventPayload::SubstrateAbsorb { .. } => {
                "KANNAKA.events.substrate.absorb".to_string()
            }
            EventPayload::SnapshotFull { agent_id, .. } => {
                format!("KANNAKA.snapshots.{agent_id}.full")
            }
        }
    }

    pub fn payload_json(&self) -> serde_json::Value {
        // Envelope matches the canonical contract — schema_version: "1.0"
        // (string), ts: unix-ms (number). The bare event_id stays.
        // Pre-fix this codepath bypassed add_envelope entirely (issue #90)
        // and emitted schema_version as an integer + ts as RFC3339 string.
        let base = serde_json::json!({
            "event_id": uuid::Uuid::new_v4(),
            "schema_version": "1.0",
            "ts": chrono::Utc::now().timestamp_millis(),
        });
        let mut obj = base.as_object().cloned().unwrap_or_default();
        match self {
            EventPayload::MemoryRemember {
                agent_id, memory_id, content, content_sha256, importance, modality, via,
            } => {
                obj.insert("agent_id".into(), serde_json::json!(agent_id));
                obj.insert("memory_id".into(), serde_json::json!(memory_id));
                // Absent, not null, at the `ids` level (#1057).
                if let Some(content) = content {
                    obj.insert("content".into(), serde_json::json!(content));
                }
                // Only beside the text: a hash alone confirms a guess at it.
                if let Some(sha) = content_sha256 {
                    obj.insert("content_sha256".into(), serde_json::json!(sha));
                }
                obj.insert("importance".into(), serde_json::json!(importance));
                obj.insert("modality".into(), serde_json::json!(modality));
                obj.insert("via".into(), serde_json::json!(via));
            }
            EventPayload::MemoryForget { agent_id, memory_id, via, reason, merged_into } => {
                obj.insert("agent_id".into(), serde_json::json!(agent_id));
                obj.insert("memory_id".into(), serde_json::json!(memory_id));
                obj.insert("via".into(), serde_json::json!(via));
                obj.insert("reason".into(), serde_json::json!(reason));
                // Absent, not null, when the removal was not a merge.
                if let Some(keeper) = merged_into {
                    obj.insert("merged_into".into(), serde_json::json!(keeper));
                }
            }
            EventPayload::MemoryRecall {
                agent_id, memory_ids, similarities, top_k, query_sha256, via,
            } => {
                obj.insert("agent_id".into(), serde_json::json!(agent_id));
                obj.insert("memory_ids".into(), serde_json::json!(memory_ids));
                obj.insert("similarities".into(), serde_json::json!(similarities));
                obj.insert("top_k".into(), serde_json::json!(top_k));
                obj.insert("query_sha256".into(), serde_json::json!(query_sha256));
                obj.insert("via".into(), serde_json::json!(via));
            }
            EventPayload::SubstrateAbsorb {
                agent_id, class_index, amplitude, phase, frequency,
            } => {
                obj.insert("agent_id".into(), serde_json::json!(agent_id));
                obj.insert("class_index".into(), serde_json::json!(class_index));
                obj.insert("amplitude".into(), serde_json::json!(amplitude));
                obj.insert("phase".into(), serde_json::json!(phase));
                obj.insert("frequency".into(), serde_json::json!(frequency));
            }
            EventPayload::SnapshotFull {
                agent_id, version, wavefronts, clusters, phi,
                body_path, body_gz_bytes,
            } => {
                obj.insert("agent_id".into(), serde_json::json!(agent_id));
                obj.insert("manifest".into(), serde_json::json!({
                    "version": version,
                    "wavefronts": wavefronts,
                    "clusters": clusters,
                    "phi": phi,
                }));
                obj.insert("body_path".into(), serde_json::json!(body_path));
                obj.insert("body_gz_bytes".into(), serde_json::json!(body_gz_bytes));
            }
        }
        serde_json::Value::Object(obj)
    }
}

impl SwarmTransport {
    /// Connect to a NATS server at the given URL.
    pub fn connect(url: &str) -> Result<Self, NatsError> {
        Self::connect_with_creds(url, None)
    }

    /// Connect presenting caller-supplied credentials instead of the ambient
    /// `NATS_USER`/`NATS_PASSWORD`. See `handshake` for why this outranks env.
    pub fn connect_with_creds(
        url: &str,
        explicit_creds: Option<(String, String)>,
    ) -> Result<Self, NatsError> {
        let conn = handshake(url, explicit_creds.as_ref())?;
        let mut transport = Self {
            conn: Arc::new(Mutex::new(conn)),
            url: url.to_string(),
            explicit_creds,
            next_sid: AtomicU64::new(1),
            jetstream_ok: false,
            jetstream_writable: false,
            connected: Arc::new(Mutex::new(true)),
            publish_buffer: Arc::new(Mutex::new(VecDeque::new())),
            last_revive: Arc::new(Mutex::new(None)),
        };

        // Try to ensure JetStream streams exist. A client whose NATS user is
        // denied $JS.API.STREAM.CREATE (the open swarm's anon user, since
        // ADR-0042 closed its control lane) can still READ streams the writer
        // identity created — probe MSG.GET before giving up on JetStream, so
        // such clients keep the retained-phase read path instead of falling
        // back to live-gossip sniffing (whose 1.5s-silence window misses
        // agents that beacon every 30s and reported 0 peers on live swarms).
        //
        // For an ANONYMOUS connection the create is not just likely to fail —
        // it CANNOT succeed, so issuing it only to learn that costs a broker
        // "Permissions Violation ... $JS.API.STREAM.CREATE" on every single
        // connection. Measured on the live swarm 2026-08-23: ~113 denials a
        // minute, of which 79 in 83 were anon. So anon probes the read path
        // first and skips the doomed create; authenticated identities keep the
        // create/update path unchanged (it is also what syncs stream config,
        // and what proves `jetstream_writable`).
        let (created, readable) = if should_attempt_stream_create(transport.is_authenticated()) {
            let created = transport.ensure_stream().is_ok();
            (created, created || transport.stream_readable(STREAM_NAME))
        } else {
            (false, transport.stream_readable(STREAM_NAME))
        };
        transport.jetstream_writable = created;
        transport.jetstream_ok = created || readable;
        if created {
            let _ = transport.ensure_events_stream();
        } else if transport.jetstream_ok {
            // Read-only is a normal, fully usable state for a non-writer
            // identity — say so, so nobody reads it as a failure. (Anon no
            // longer even attempts the create, so this path is now quiet on
            // the broker instead of logging a Permissions Violation.)
            eprintln!(
                "[nats] JetStream read-only for this user — retained reads active (stream create not available to this identity)"
            );
        }

        Ok(transport)
    }

    /// Connect for plain request/reply only: the handshake, and none of the
    /// JetStream probes that [`Self::connect`] runs.
    ///
    /// `connect` issues `$JS.API.STREAM.CREATE` and then `MSG.GET` for any
    /// authenticated identity, to learn whether retained reads work. A seat
    /// that is denied both gets no reply to either (a permission denial is
    /// an async -ERR), so each probe waits out `JS_API_TIMEOUT`: two broker
    /// violations and about 6 s added to a call that needs neither. Measured
    /// on the observatory's `recall --remote` under the scoped `observatory`
    /// user, 2026-09-29 (#1080): about 9.5 s per recall, almost none of it
    /// the daemon.
    ///
    /// For a command that only does `request_one` on a `KANNAKA.recall.<id>`
    /// subject there is nothing to learn, so this skips the probes and
    /// reports no JetStream. Anything that reads retained state (presence,
    /// phases, events) must keep using `connect`.
    pub fn connect_request_only(url: &str) -> Result<Self, NatsError> {
        Self::connect_handshake_only(url)
    }

    /// Connect for publishing remember events only: the handshake, and none
    /// of the JetStream probes that [`Self::connect`] runs. The sibling of
    /// [`Self::connect_request_only`] (#1081), for the write side.
    ///
    /// `kannaka remember` writes the row, and `save()` then publishes the
    /// `.remember` event through `NatsRememberSink`, whose connection was
    /// opened with `connect`. That paid the same two probes as #1080 did:
    /// `$JS.API.STREAM.CREATE`, then `MSG.GET`, each unanswered for an
    /// identity denied both, each waiting out `JS_API_TIMEOUT`. So a
    /// JetStream-denied identity paid about 6 s of dead time and two broker
    /// "Permissions Violation" lines per CLI write, after the row was stored
    /// and before its id was printed. Seen on O1's `radio` user, which runs
    /// the radio's track memos through the CLI, 2026-09-30.
    ///
    /// The sink only publishes and never reads retained state, so the probes
    /// answer a question nobody asks. `publish_memory_event`'s per-subject
    /// verdict (#1072) is unaffected: it handshakes its own probe connection
    /// from `self.url` and `explicit_creds`, neither of which this changes.
    /// A caller that reads presence, phases or events must keep `connect`.
    pub fn connect_events_only(url: &str) -> Result<Self, NatsError> {
        Self::connect_handshake_only(url)
    }

    /// The handshake with no JetStream probes, reporting no JetStream. Shared
    /// by the two public names above, which differ only in what they document.
    fn connect_handshake_only(url: &str) -> Result<Self, NatsError> {
        let conn = handshake(url, None)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            url: url.to_string(),
            explicit_creds: None,
            next_sid: AtomicU64::new(1),
            jetstream_ok: false,
            jetstream_writable: false,
            connected: Arc::new(Mutex::new(true)),
            publish_buffer: Arc::new(Mutex::new(VecDeque::new())),
            last_revive: Arc::new(Mutex::new(None)),
        })
    }

    /// Connect to the default NATS URL.
    pub fn connect_default() -> Result<Self, NatsError> {
        Self::connect(DEFAULT_NATS_URL)
    }

    /// Whether JetStream is READABLE on this connection (retained-state
    /// reads via MSG.GET). A create-denied client still reports true.
    pub fn has_jetstream(&self) -> bool {
        self.jetstream_ok
    }

    /// Whether this connection may also CREATE/UPDATE streams and buckets.
    /// Gate stream/bucket management (and the integration tests that do it)
    /// on this, not on `has_jetstream()`.
    pub fn has_jetstream_write(&self) -> bool {
        self.jetstream_writable
    }

    /// Get the URL this transport is connected to.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Allocate a fresh, connection-unique subscription id.
    fn alloc_sid(&self) -> u64 {
        self.next_sid.fetch_add(1, Ordering::Relaxed)
    }

    /// Lock the connection, mapping a poisoned mutex to a protocol error
    /// (the connection state under a panic mid-write is unknowable).
    fn lock_conn(&self) -> Result<std::sync::MutexGuard<'_, Conn>, NatsError> {
        self.conn
            .lock()
            .map_err(|e| NatsError::Protocol(format!("connection lock poisoned: {e}")))
    }

    // -----------------------------------------------------------------------
    // Reconnection
    // -----------------------------------------------------------------------

    /// Attempt to reconnect to the NATS server, replaying any buffered
    /// messages in their original order. Uses the same authenticated
    /// handshake as `connect()` (NATS_USER/NATS_PASSWORD are NOT dropped
    /// on reconnect).
    ///
    /// **Existing subscriptions do NOT survive this call (#706).** Each
    /// `NatsSubscription` reads from a clone of the pre-reconnect socket, so
    /// after a reconnect their `next_event()` reports `Closed`. Repair them
    /// explicitly with [`NatsSubscription::resubscribe_via`], or treat
    /// `Closed` as exit-for-restart (the pattern the long-lived services
    /// use). Silently continuing to poll an old subscription after reconnect
    /// listens to a dead socket.
    pub fn reconnect(&mut self) -> Result<(), NatsError> {
        let new_conn = handshake(&self.url, self.explicit_creds.as_ref())?;

        // Swap in the new connection. A poisoned lock just means a previous
        // holder panicked — the old Conn is being replaced wholesale anyway.
        {
            let mut guard = self.conn.lock().unwrap_or_else(|p| p.into_inner());
            *guard = new_conn;
        }
        *self.connected.lock().unwrap_or_else(|p| p.into_inner()) = true;

        // Re-check JetStream (same read-only degradation as connect(), and the
        // same anon skip — a reconnect loop was re-issuing the doomed create
        // on every single attempt).
        let (created, readable) = if should_attempt_stream_create(self.is_authenticated()) {
            let created = self.ensure_stream().is_ok();
            (created, created || self.stream_readable(STREAM_NAME))
        } else {
            (false, self.stream_readable(STREAM_NAME))
        };
        self.jetstream_writable = created;
        self.jetstream_ok = created || readable;
        if created {
            let _ = self.ensure_events_stream();
        } else if self.jetstream_ok {
            eprintln!(
                "[nats] JetStream read-only for this user (stream create denied — expected for non-writer identities); retained reads active"
            );
        }

        // Replay buffered messages in order. On failure the unsent remainder
        // stays queued (in order, at the front) for the next attempt — and
        // the reconnect reports FAILURE, so callers don't log "reconnected"
        // and re-announce presence on a connection whose replay just
        // re-killed it (the node would look recovered in its own logs while
        // still absent from the swarm). Poison head messages are dropped by
        // flush_buffer_locked after MAX_REPLAY_ATTEMPTS, so repeated calls
        // converge instead of looping forever.
        let replay_result = {
            let mut conn = self.lock_conn()?;
            self.flush_buffer_locked(&mut conn)
        };
        if let Err(e) = replay_result {
            self.mark_disconnected();
            return Err(NatsError::Disconnected(format!(
                "reconnected but buffered replay incomplete ({} still queued): {}",
                self.buffered_count(),
                e
            )));
        }

        Ok(())
    }

    /// Check if connection is still alive. Sends a PING and waits for the
    /// PONG, so a dead socket whose writes still land in the kernel buffer
    /// is detected.
    pub fn is_connected(&self) -> bool {
        {
            let c = self.connected.lock().unwrap_or_else(|p| p.into_inner());
            if !*c {
                return false;
            }
        }
        self.ping().is_ok()
    }

    /// The `connected` flag alone, with no PING. A live PING reads frames off
    /// the shared socket and discards everything that is not a PONG, so on a
    /// transport with an open subscription it eats that subscription's
    /// messages (#1125).
    fn connected_flag(&self) -> bool {
        *self.connected.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Mark the connection as disconnected (used internally on I/O failure).
    fn mark_disconnected(&self) {
        *self.connected.lock().unwrap_or_else(|p| p.into_inner()) = false;
    }

    /// Buffer a message for later replay (up to PUBLISH_BUFFER_LIMIT).
    fn buffer_message(&self, subject: &str, payload: &[u8]) {
        let mut buf = self.publish_buffer.lock().unwrap_or_else(|p| p.into_inner());
        if buf.len() >= PUBLISH_BUFFER_LIMIT {
            if let Some(dropped) = buf.pop_front() {
                eprintln!(
                    "[nats] publish buffer full ({}) — dropping oldest message on {}",
                    PUBLISH_BUFFER_LIMIT, dropped.subject
                );
            }
        }
        buf.push_back(BufferedMessage {
            subject: subject.to_string(),
            payload: payload.to_vec(),
            attempts: 0,
        });
    }

    /// Return the number of messages currently buffered.
    pub fn buffered_count(&self) -> usize {
        self.publish_buffer
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .len()
    }

    /// Drain the publish buffer onto the wire in FIFO order. If a message
    /// fails to send it is pushed back to the FRONT (preserving order) and
    /// the error is returned; nothing after it is attempted.
    fn flush_buffer_locked(&self, conn: &mut Conn) -> Result<(), NatsError> {
        if conn.dead {
            return Err(NatsError::Disconnected(
                "connection desynced — buffered replay deferred until reconnect".to_string(),
            ));
        }
        loop {
            let next = self
                .publish_buffer
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .pop_front();
            let Some(mut msg) = next else { return Ok(()) };
            if let Err(e) = write_pub(conn, &msg.subject, &msg.payload) {
                // write_pub's choke point already marked the Conn dead.
                msg.attempts += 1;
                if msg.attempts >= MAX_REPLAY_ATTEMPTS {
                    eprintln!(
                        "[nats] DROPPING poison buffered message on {} after {} failed replays ({} bytes): {}",
                        msg.subject, msg.attempts, msg.payload.len(), e
                    );
                    // Don't re-queue — let the messages behind it drain on
                    // the next replay instead of starving forever.
                } else {
                    eprintln!(
                        "[nats] buffered replay failed on {} (attempt {}) — re-queueing: {}",
                        msg.subject, msg.attempts, e
                    );
                    self.publish_buffer
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .push_front(msg);
                }
                return Err(e);
            }
        }
    }

    // -----------------------------------------------------------------------
    // JetStream API request/reply core
    // -----------------------------------------------------------------------

    /// One JetStream API request/reply exchange over the held connection.
    ///
    /// SUBs a unique inbox with a unique sid (auto-unsubscribed after one
    /// message), PUBs the request with the inbox as reply-to, then reads
    /// frames until the reply lands on OUR inbox — frames for other sids
    /// (gossip, stray replies) are consumed and skipped, server PINGs are
    /// answered, `-ERR` lines are logged (auth errors are fatal).
    ///
    /// Returns `Ok(None)` on a clean no-reply-within-timeout; `Err` only
    /// for conditions that invalidate the connection (which is then marked
    /// disconnected). The previous read timeout is restored on all paths.
    fn js_api_call_locked(
        &self,
        conn: &mut Conn,
        api_subject: &str,
        request: &[u8],
        timeout: Duration,
    ) -> Result<Option<serde_json::Value>, NatsError> {
        check_inbox_prefix(conn, self.alloc_sid());
        let sid = self.alloc_sid();
        let inbox = new_inbox("js");

        let mut frame = Vec::with_capacity(request.len() + 128);
        let _ = write!(frame, "SUB {inbox} {sid}\r\n");
        let _ = write!(frame, "UNSUB {sid} 1\r\n");
        let _ = write!(frame, "PUB {} {} {}\r\n", api_subject, inbox, request.len());
        frame.extend_from_slice(request);
        frame.extend_from_slice(b"\r\n");
        conn.write_frames(&frame)?;

        let prev = conn.read_timeout();
        conn.set_read_timeout(Some(timeout))?;
        let deadline = Instant::now() + timeout;

        let mut fatal = false;
        let result = loop {
            if Instant::now() > deadline {
                break Ok(None);
            }
            match read_frame(&mut conn.reader) {
                Ok(ReadOutcome::Frame(Frame::Msg { subject, payload, .. }))
                    if subject == inbox =>
                {
                    break serde_json::from_slice::<serde_json::Value>(&payload)
                        .map(Some)
                        .map_err(|e| {
                            NatsError::Protocol(format!("bad JetStream API reply: {e}"))
                        });
                }
                // A frame for some other subscription on this connection —
                // its payload was consumed correctly; skip it.
                Ok(ReadOutcome::Frame(Frame::Msg { .. })) => continue,
                Ok(ReadOutcome::Frame(Frame::Ping)) => {
                    let _ = conn.pong();
                }
                Ok(ReadOutcome::Frame(Frame::ServerErr(m))) => {
                    // #933: a denied JetStream request is answered with an
                    // async -ERR and no reply, so the call below simply times
                    // out. Record the refusal while we can still see it —
                    // "the broker said no to STREAM.CREATE on this
                    // connection" is the fact worth remembering, and it is
                    // the only honest basis for not trying again.
                    match classify_server_err(&m, stream_create_denied_in_process()) {
                        ServerErrReport::StreamCreateRefused { first_time } => {
                            // #969: expected, and already handled. Said once
                            // per process, not once per transport, and not as
                            // a fault.
                            if first_time {
                                eprintln!(
                                    "[nats] stream create not permitted for this identity; retained reads active ({m})"
                                );
                            }
                            conn.stream_create_denied = true;
                            // ...and for every OTHER connection this process opens.
                            note_stream_create_denied();
                            // ...and for the NEXT process under this identity (#1104).
                            remember_stream_create_refusal(&self.url, self.explicit_creds.as_ref());
                        }
                        ServerErrReport::ServerError => eprintln!("[nats] server error: {m}"),
                    }
                    if is_auth_error(&m) {
                        fatal = true;
                        break Err(NatsError::Disconnected(m));
                    }
                }
                Ok(ReadOutcome::Frame(_)) => continue,
                Ok(ReadOutcome::TimedOut) => break Ok(None),
                Ok(ReadOutcome::Closed) => {
                    fatal = true;
                    break Err(NatsError::Disconnected(
                        "connection closed during JetStream request".to_string(),
                    ));
                }
                Err(e) => {
                    fatal = true;
                    break Err(e);
                }
            }
        };

        // If no reply was delivered, the auto-unsub never fired — remove the
        // subscription explicitly so it can't leak server-side.
        if !matches!(result, Ok(Some(_))) {
            let _ = conn.write_frames(format!("UNSUB {sid}\r\n").as_bytes());
        }
        let _ = conn.set_read_timeout(prev);
        if fatal {
            self.mark_disconnected();
        }
        result
    }

    /// Walk a JetStream stream by subject filter, returning the raw stored
    /// messages as (subject, server ingest time RFC3339, decoded payload)
    /// triples. Shared engine behind `get_stream_messages`, `kv_keys` and the
    /// phase readers; keeps the ONE persistent connection reader for the
    /// whole walk (recreating a reader per request used to lose pre-read
    /// bytes and return 0 rows).
    fn stream_walk(
        &self,
        stream_name: &str,
        subject_filter: &str,
        max_messages: usize,
    ) -> Result<Vec<(String, String, Vec<u8>)>, NatsError> {
        let mut conn = self.lock_conn()?;
        let api_subject = format!("$JS.API.STREAM.MSG.GET.{stream_name}");
        let mut out: Vec<(String, String, Vec<u8>)> = Vec::new();
        let mut next_seq: u64 = 1;

        while out.len() < max_messages {
            let req = serde_json::json!({
                "seq": next_seq,
                "next_by_subj": subject_filter,
            })
            .to_string();
            let resp = match self.js_api_call_locked(
                &mut conn,
                &api_subject,
                req.as_bytes(),
                JS_API_TIMEOUT,
            ) {
                Ok(Some(v)) => v,
                Ok(None) => break, // no reply — treat as end of stream
                Err(e) => return Err(e),
            };
            if resp.get("error").is_some() {
                break; // typically "no message found" — end of matches
            }
            let Some(msg) = resp.get("message") else { break };
            // #371: a single stored message without a usable seq must NOT
            // truncate the whole forward walk. Advance the cursor past it and
            // keep going — the strictly-increasing `next_seq` + finite stream
            // guarantees termination at the next no-match.
            let Some(seq) = msg.get("seq").and_then(|s| s.as_u64()) else {
                next_seq += 1;
                continue;
            };
            // Bookkeeping first so non-decodable payloads don't stall the
            // iteration (older test data in front of real manifests).
            next_seq = seq + 1;
            let subject = msg
                .get("subject")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .to_string();
            // Broker receive time — the liveness authority (a publisher's
            // own clock can be skewed, and some payloads carry no timestamp).
            let time = msg
                .get("time")
                .and_then(|t| t.as_str())
                .unwrap_or("")
                .to_string();
            let data = msg
                .get("data")
                .and_then(|d| d.as_str())
                .and_then(|b64| base64_decode(b64).ok())
                .unwrap_or_default();
            out.push((subject, time, data));
        }
        Ok(out)
    }

    // -----------------------------------------------------------------------
    // JetStream stream management
    // -----------------------------------------------------------------------

    /// Ensure the QUEEN_PHASES JetStream stream exists.
    fn ensure_stream(&self) -> Result<(), NatsError> {
        self.ensure_js_stream(
            STREAM_NAME,
            serde_json::json!({
                "name": STREAM_NAME,
                "subjects": ["QUEEN.phase.>"],
                "retention": "limits",
                "max_msgs_per_subject": 1,
                "storage": "file",
                "discard": "old",
                "num_replicas": 1
            }),
        )
    }

    /// Ensure the QUEEN_EVENTS JetStream stream exists.
    fn ensure_events_stream(&self) -> Result<(), NatsError> {
        self.ensure_js_stream(EVENTS_STREAM_NAME, events_stream_config())
    }

    /// Whether this connection supplied credentials.
    ///
    /// Read under its own short-lived lock: `stream_readable` takes the same
    /// (non-reentrant) mutex, so the guard must be dropped before calling it.
    pub fn is_authenticated(&self) -> bool {
        match self.lock_conn() {
            Ok(conn) => conn.authenticated,
            // Unknown — assume authenticated so we keep the create path rather
            // than silently downgrading a writer.
            Err(_) => true,
        }
    }

    /// True when the stream's read API answers this connection. A client can
    /// be denied stream CREATE yet allowed MSG.GET (the anon swarm user) —
    /// any JSON reply to the probe, including a "no message found" error,
    /// proves readability; a permission denial produces no reply (timeout).
    fn stream_readable(&self, stream_name: &str) -> bool {
        let api_subject = format!("$JS.API.STREAM.MSG.GET.{stream_name}");
        let req = serde_json::json!({ "seq": 1, "next_by_subj": ">" }).to_string();
        let Ok(mut conn) = self.lock_conn() else {
            return false;
        };
        matches!(
            self.js_api_call_locked(&mut conn, &api_subject, req.as_bytes(), JS_API_TIMEOUT),
            Ok(Some(_))
        )
    }

    /// Generic helper: create-or-update a JetStream stream.
    fn ensure_js_stream(
        &self,
        stream_name: &str,
        config: serde_json::Value,
    ) -> Result<(), NatsError> {
        let payload = config.to_string();
        // #1104: a refusal an earlier process wrote down for this identity on
        // this broker seeds the process flag now, before anything is sent.
        seed_stream_create_denial_from_disk(&self.url, self.explicit_creds.as_ref());
        let mut conn = self.lock_conn()?;

        // #969: never re-issue a create this broker has already refused on
        // this connection. A denied create is answered with an ASYNC `-ERR
        // Permissions Violation` and NO JetStream reply, so the request below
        // cannot fail fast — it waits out JS_API_TIMEOUT and only then errors.
        // A connect ensures two streams (QUEEN_PHASES, QUEEN_EVENTS), so a
        // non-writer identity paid ~6 s of dead stall on every connect, plus a
        // "server error" line per attempt that reads like a fault and is not
        // one. On O1, where `swarm serve` reloads at the writer's save cadence
        // (#563), that repeated every few minutes all day, and those lines were
        // misread as the CAUSE of the restarts during the 0.16.7 roll.
        //
        // The refusal is the broker's own verdict, recorded by the reader
        // thread (#933) and cleared when `reconnect()` replaces the Conn — so a
        // genuine writer that reconnects still creates. The callers treat an
        // Err here as "not writable", which is exactly what a refused identity
        // is; they already degrade to retained reads and say so.
        if !should_issue_stream_create(conn.stream_create_denied) {
            return Err(NatsError::Protocol(
                "this connection was refused $JS.API.STREAM.CREATE; not retrying".to_string(),
            ));
        }

        let create_subject = format!("$JS.API.STREAM.CREATE.{stream_name}");
        let resp = self
            .js_api_call_locked(&mut conn, &create_subject, payload.as_bytes(), JS_API_TIMEOUT)?
            .ok_or_else(|| {
                NatsError::Protocol(format!("no JetStream reply for stream create: {stream_name}"))
            })?;

        if let Some(err) = resp.get("error") {
            let code = err.get("err_code").and_then(|c| c.as_u64()).unwrap_or(0);
            if code == 10058 {
                // Stream already exists — attempt UPDATE to sync config.
                // Best-effort: an UPDATE rejection (e.g. immutable field)
                // still leaves a usable stream, so the reply is drained
                // and ignored.
                let update_subject = format!("$JS.API.STREAM.UPDATE.{stream_name}");
                let _ = self.js_api_call_locked(
                    &mut conn,
                    &update_subject,
                    payload.as_bytes(),
                    JS_API_TIMEOUT,
                );
                return Ok(());
            }
            return Err(NatsError::Protocol(format!("JetStream stream create error: {err}")));
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Low-level publish (with disconnect buffering)
    // -----------------------------------------------------------------------

    /// Public façade over the raw PUB. Use this for ad-hoc subjects
    /// (e.g. the inbox prototype) that don't have a typed publish_X
    /// method. The disconnect-buffering behavior of publish_raw is
    /// preserved.
    pub fn publish(&self, subject: &str, payload: &[u8]) -> Result<(), NatsError> {
        self.publish_raw(subject, payload)
    }

    /// Publish a raw message to a subject, buffering on disconnect.
    ///
    /// If earlier messages are sitting in the disconnect buffer they are
    /// replayed (in order) BEFORE this message, so the wire order matches
    /// the call order. On failure this message joins the back of the buffer.
    fn publish_raw(&self, subject: &str, payload: &[u8]) -> Result<(), NatsError> {
        let mut conn = self.lock_conn()?;
        // A dead Conn's outbound stream is desynced mid-frame — writing
        // anything more (this message OR the buffered replay) would be parsed
        // by the server as the tail of the truncated frame. Try an in-place
        // revival (rate-limited); if that fails, fail fast to the buffer.
        // The revival is what lets long-lived daemons that hold an IMMUTABLE
        // transport (swarm serve, attention, substrate, inbox watch) recover
        // from one transient write timeout — only `swarm join` has a `mut`
        // transport and the full reconnect() path.
        if conn.dead && !self.try_revive_locked(&mut conn) {
            drop(conn);
            self.mark_disconnected();
            self.buffer_message(subject, payload);
            return Err(NatsError::Disconnected(
                "connection desynced by an earlier mid-frame write failure — awaiting revival"
                    .to_string(),
            ));
        }
        let result = self
            .flush_buffer_locked(&mut conn)
            .and_then(|()| write_pub(&mut conn, subject, payload));
        if result.is_err() {
            // The choke point already marked the Conn dead on a write error.
            drop(conn);
            self.mark_disconnected();
            self.buffer_message(subject, payload);
        }
        result
    }

    /// `publish_raw` plus a broker-acceptance round-trip (#562).
    ///
    /// Reserved for the publishes the README ADVERTISES as public capabilities
    /// — memory sync, dream publish, exemplar publish. Those are the ones an
    /// operator reasonably believes are working, so a silent ACL refusal there
    /// is a lie rather than a dropped packet.
    ///
    /// Deliberately NOT the default, for two reasons:
    ///
    /// 1. The confirmation costs a round-trip, and the hot paths
    ///    (phase/presence heartbeats, every 30s per node) should not pay it.
    /// 2. **Only safe on a transport with no live subscription.** Confirming
    ///    reads from the transport's own `BufReader`, while a
    ///    [`NatsSubscription`] reads a separate `BufReader` over the same
    ///    socket — so a MSG consumed here would be invisible to that
    ///    subscription forever. All three call sites (dream / exemplar /
    ///    memory.new publish) run on publish-only transports. `reply()`
    ///    deliberately stays on plain `publish_raw` because `swarm serve`
    ///    calls it on a transport that IS subscribed.
    ///
    /// A refusal is also written down (#1106): the next process with the same
    /// identity on the same broker does not put the publish on the wire for a
    /// day, and gets [`NatsError::DeniedAgain`] instead.
    fn publish_raw_confirmed(&self, subject: &str, payload: &[u8]) -> Result<(), NatsError> {
        if publish_known_refused(&self.url, self.explicit_creds.as_ref(), subject) {
            return Err(NatsError::DeniedAgain(subject.to_string()));
        }
        self.publish_raw(subject, payload)?;
        let mut conn = self.lock_conn()?;
        let r = conn.confirm("publish", subject);
        if let Err(e) = &r {
            if is_publish_refusal(e) {
                remember_publish_refusal(&self.url, self.explicit_creds.as_ref(), subject);
            }
        }
        r
    }

    /// Publish a memory event, learning the broker's verdict once per
    /// (identity, subject) per process (#1071).
    ///
    /// Memory events failed silently twice: `serve` lacked the recall grant
    /// for about two weeks (#1056), and O1's `radio` user had no remember
    /// grant at all. The broker refuses a PUB with an async `-ERR` after
    /// `publish_raw` has already returned `Ok`, so a denial looked exactly
    /// like "nothing happened".
    ///
    /// The first event on a subject goes out on a short-lived probe connection
    /// with the same credentials, followed by a PING. The probe never carries a
    /// subscription, so confirming there cannot consume a request meant for a
    /// subscriber. That matters because `swarm serve` publishes its recall
    /// event on the transport that delivers `KANNAKA.recall.<agent>`, where
    /// [`Self::publish_raw_confirmed`] is unsafe.
    ///
    /// - Accepted: every later event on the subject takes plain `publish_raw`.
    ///   An allowed identity pays one extra handshake per subject per process.
    /// - Denied: one `[nats]` line naming the subject, the error returned once,
    ///   and [`NatsError::DeniedAgain`] for every later event, which is not
    ///   sent. Not sending matters: each refused PUB leaves an async `-ERR` on
    ///   the shared socket, where a later confirmed publish could read it as a
    ///   refusal of its own subject. The verdict holds for the life of the
    ///   process, like `PROCESS_STREAM_CREATE_DENIED`; restart after fixing
    ///   the ACL.
    /// - No verdict (the probe could not connect, or its PING went
    ///   unanswered): nothing is recorded, and events on the subject take
    ///   `publish_raw`, which buffers on disconnect, until
    ///   [`EVENT_PROBE_RETRY`] has passed. Then the next event probes again.
    ///   The same applies while the shared transport is known disconnected, so
    ///   an outage costs no connect timeouts at all.
    pub fn publish_memory_event(&self, subject: &str, payload: &[u8]) -> Result<(), NatsError> {
        let key = event_verdict_key(self.explicit_creds.as_ref(), subject);
        match event_verdict(&key) {
            Some(EventVerdict::Accepted) => return self.publish_raw(subject, payload),
            Some(EventVerdict::Denied) => {
                return Err(NatsError::DeniedAgain(subject.to_string()))
            }
            None => {}
        }
        // The flag, not `is_connected()`: the probe handshake below already
        // learns whether the broker answers, and a live PING here would read
        // and drop frames meant for a subscription on this socket (#1125).
        if !self.connected_flag() || event_probe_backing_off(&key) {
            return self.publish_raw(subject, payload);
        }
        let mut probe = match handshake(&self.url, self.explicit_creds.as_ref()) {
            Ok(conn) => conn,
            Err(_) => {
                note_event_probe_unanswered(&key);
                return self.publish_raw(subject, payload);
            }
        };
        write_pub(&mut probe, subject, payload)?;
        match probe.confirm_outcome("publish", subject) {
            Ok(true) => {
                record_event_verdict(&key, EventVerdict::Accepted);
                Ok(())
            }
            // Sent, but unanswered. Silence is not a refusal, so the event
            // counts as published; it is not an acceptance either, so no
            // verdict. Ask again after the backoff.
            Ok(false) => {
                note_event_probe_unanswered(&key);
                Ok(())
            }
            Err(NatsError::Protocol(m)) if is_permissions_error(&m) => {
                if record_event_verdict(&key, EventVerdict::Denied) {
                    eprintln!(
                        "[nats] memory events denied: {m}. This process will not publish \"{subject}\" \
                         again; grant it publish in the broker ACL and restart."
                    );
                }
                Err(NatsError::Protocol(m))
            }
            // The PUB may already have landed, so do not resend it on the
            // shared transport. No verdict: ask again next time.
            Err(e) => Err(e),
        }
    }

    /// Replace a dead `Conn` with a freshly-handshaked one, in place and
    /// through interior mutability — the counterpart to `reconnect()` for
    /// callers that hold `&self`. Rate-limited to one dial per
    /// REVIVE_INTERVAL so a busy publisher against a downed server pays one
    /// connect timeout per window, not per publish. Does NOT re-ensure
    /// JetStream streams (stream config is durable server-side) and does not
    /// touch subscriptions — a subscription's reader owns clones of the OLD
    /// socket and either keeps working (server still serves that
    /// connection) or sees EOF and takes its own Closed path.
    fn try_revive_locked(&self, conn: &mut Conn) -> bool {
        {
            let mut last = self.last_revive.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(t) = *last {
                if t.elapsed() < REVIVE_INTERVAL {
                    return false;
                }
            }
            *last = Some(Instant::now());
        }
        match handshake(&self.url, self.explicit_creds.as_ref()) {
            Ok(fresh) => {
                *conn = fresh;
                *self.connected.lock().unwrap_or_else(|p| p.into_inner()) = true;
                eprintln!("[nats] revived connection to {}", self.url);
                true
            }
            Err(e) => {
                eprintln!("[nats] revive failed ({}): retry in {}s", e, REVIVE_INTERVAL.as_secs());
                false
            }
        }
    }

    // -----------------------------------------------------------------------
    // Phase publishing
    // -----------------------------------------------------------------------

    /// Publish this agent's phase state.
    pub fn publish_phase(&self, phase: &AgentPhase) -> Result<(), NatsError> {
        let subject = format!("QUEEN.phase.{}", phase.agent_id);
        let mut value = serde_json::to_value(phase)
            .map_err(|e| NatsError::Serialize(e.to_string()))?;
        add_envelope(&mut value);
        let payload = serde_json::to_vec(&value)
            .map_err(|e| NatsError::Serialize(e.to_string()))?;
        self.publish_raw(&subject, &payload)
    }

    /// Publish consciousness state to KANNAKA.consciousness.
    pub fn publish_consciousness(&self, state: &serde_json::Value) -> Result<(), NatsError> {
        let mut value = state.clone();
        add_envelope(&mut value);
        let payload = serde_json::to_vec(&value)
            .map_err(|e| NatsError::Serialize(e.to_string()))?;
        self.publish_raw("KANNAKA.consciousness", &payload)
    }

    /// Publish dream report to KANNAKA.dreams.
    pub fn publish_dreams(&self, report: &serde_json::Value) -> Result<(), NatsError> {
        let mut value = report.clone();
        add_envelope(&mut value);
        let payload = serde_json::to_vec(&value)
            .map_err(|e| NatsError::Serialize(e.to_string()))?;
        // #562: advertised public capability — a refused publish must not
        // report success.
        self.publish_raw_confirmed("KANNAKA.dreams", &payload)
    }

    /// Publish a single cluster exemplar to KANNAKA.exemplar.<agent>.<cluster>.
    /// ADR-0026 Phase 2 — distilled-memory broadcast for cross-agent absorption.
    /// Uses one subject per (agent, cluster) so JetStream's
    /// max_msgs_per_subject=1 retention keeps the latest snapshot.
    pub fn publish_exemplar(
        &self,
        agent_id: &str,
        cluster_id: u32,
        payload: &serde_json::Value,
    ) -> Result<(), NatsError> {
        let subject = format!("KANNAKA.exemplar.{agent_id}.{cluster_id}");
        // #703: exemplars were the last publisher bypassing the canonical
        // envelope — every other structured subject goes through
        // add_envelope. (The contract's required `centroid` is a separate
        // problem: a full wave-memory centroid is WAVEFRONT_DIM floats and
        // cannot fit NATS's default 1 MB payload cap — see the issue for
        // the contract-amendment direction.)
        let mut enveloped = payload.clone();
        add_envelope(&mut enveloped);
        let bytes = serde_json::to_vec(&enveloped)
            .map_err(|e| NatsError::Serialize(e.to_string()))?;
        // #562: advertised public capability — confirm the broker took it.
        self.publish_raw_confirmed(&subject, &bytes)
    }

    /// Ensure the KANNAKA_EXEMPLARS JetStream stream exists.
    /// ADR-0026 Phase 2.
    pub fn ensure_exemplar_stream(&self) -> Result<(), NatsError> {
        self.ensure_js_stream(
            "KANNAKA_EXEMPLARS",
            serde_json::json!({
                "name": "KANNAKA_EXEMPLARS",
                "subjects": ["KANNAKA.exemplar.>"],
                "retention": "limits",
                "max_msgs_per_subject": 1,
                "max_age": 604_800_000_000_000_i64, // 7 days in nanoseconds
                "storage": "file",
                "discard": "old",
                "num_replicas": 1
            }),
        )
    }

    /// Pull all stored exemplar messages for one agent (or all agents).
    /// Convenience wrapper around `get_stream_messages`.
    pub fn get_exemplars(
        &self,
        from_agent: Option<&str>,
    ) -> Result<Vec<serde_json::Value>, NatsError> {
        let subject_filter = match from_agent {
            Some(a) => format!("KANNAKA.exemplar.{a}.>"),
            None => "KANNAKA.exemplar.>".to_string(),
        };
        self.get_stream_messages("KANNAKA_EXEMPLARS", &subject_filter, 500)
    }

    /// ADR-0037 Track-D: publish this agent's belief-core snapshot (L6
    /// fingerprints + phases) so peers can content-match + couple toward shared
    /// beliefs. Subject `KANNAKA.cores.<agent_id>`; KANNAKA_CORES keeps the
    /// latest per agent (max_msgs_per_subject=1).
    pub fn publish_cores(
        &self,
        agent_id: &str,
        payload: &serde_json::Value,
    ) -> Result<(), NatsError> {
        let subject = format!("KANNAKA.cores.{agent_id}");
        let bytes = serde_json::to_vec(payload)
            .map_err(|e| NatsError::Serialize(e.to_string()))?;
        self.publish_raw(&subject, &bytes)
    }

    /// Ensure the KANNAKA_CORES JetStream stream exists (ADR-0037 Track-D).
    pub fn ensure_cores_stream(&self) -> Result<(), NatsError> {
        self.ensure_js_stream(
            "KANNAKA_CORES",
            serde_json::json!({
                "name": "KANNAKA_CORES",
                "subjects": ["KANNAKA.cores.>"],
                "retention": "limits",
                "max_msgs_per_subject": 1,
                "max_age": 604_800_000_000_000_i64, // 7 days
                "max_msg_size": 1_048_576i64, // 1 MiB — a core snapshot is ≤8 cores (~KB); bound abuse
                "storage": "file",
                "discard": "old",
                "num_replicas": 1
            }),
        )
    }

    /// Pull peers' belief-core snapshots (one latest per agent), optionally
    /// filtered to a single agent. ADR-0037 Track-D.
    pub fn get_peer_cores(
        &self,
        from_agent: Option<&str>,
    ) -> Result<Vec<serde_json::Value>, NatsError> {
        let subject_filter = match from_agent {
            Some(a) => format!("KANNAKA.cores.{a}"),
            None => "KANNAKA.cores.>".to_string(),
        };
        self.get_stream_messages("KANNAKA_CORES", &subject_filter, 500)
    }

    /// Generic helper: iterate a JetStream stream's messages by subject filter.
    /// Used by both exemplars and presence (and future ADR-0026 streams).
    /// Non-JSON payloads are skipped (but still advance the walk).
    pub fn get_stream_messages(
        &self,
        stream_name: &str,
        subject_filter: &str,
        max_messages: usize,
    ) -> Result<Vec<serde_json::Value>, NatsError> {
        Ok(self
            .stream_walk(stream_name, subject_filter, max_messages)?
            .into_iter()
            .filter_map(|(_, _, data)| serde_json::from_slice(&data).ok())
            .collect())
    }

    /// Publish this agent's presence record. ADR-0026 Phase 5.
    /// Subject: `KANNAKA.presence.<agent_id>` — JetStream KANNAKA_PRESENCE
    /// keeps only the latest per agent (max_msgs_per_subject=1).
    pub fn publish_presence(
        &self,
        agent_id: &str,
        payload: &serde_json::Value,
    ) -> Result<(), NatsError> {
        // An `instance_id` in the payload routes to a per-instance subject so
        // sibling instances don't overwrite each other (max_msgs_per_subject=1).
        let inst = payload.get("instance_id").and_then(|v| v.as_str());
        let subject = presence_subject(agent_id, inst);
        let bytes = serde_json::to_vec(payload)
            .map_err(|e| NatsError::Serialize(e.to_string()))?;
        self.publish_raw(&subject, &bytes)
    }

    /// Retract this agent's presence record (#590).
    ///
    /// The presence stream is `max_msgs_per_subject: 1`, so publishing to the
    /// agent's own subject REPLACES its live record — that is what makes a
    /// tombstone the right retraction primitive here. There is no per-subject
    /// delete, and without this the record simply ages out at the stream's
    /// 24h `max_age`, which is why a departed agent lingered as a ghost peer
    /// for a full day.
    ///
    /// Readers drop `status == "left"` in [`Self::get_presence`], so the
    /// tombstone is invisible to every consumer rather than each one needing
    /// to know about it.
    pub fn publish_presence_left(&self, agent_id: &str) -> Result<(), NatsError> {
        self.publish_presence_instance_left(agent_id, None)
    }

    /// Retract ONE instance's presence record (#960). It lives on its own
    /// subject, so sibling instances of the identity are untouched and the
    /// identity stays present until its last instance leaves.
    pub fn publish_presence_instance_left(
        &self,
        agent_id: &str,
        instance_id: Option<&str>,
    ) -> Result<(), NatsError> {
        let mut payload = serde_json::json!({
            "agent_id": agent_id,
            "status": "left",
            "last_seen": chrono::Utc::now().to_rfc3339(),
        });
        if let Some(inst) = instance_id.map(str::trim).filter(|i| !i.is_empty()) {
            payload["instance_id"] = serde_json::json!(inst);
        }
        add_envelope(&mut payload);
        self.publish_presence(agent_id, &payload)
    }

    /// Ensure the KANNAKA_PRESENCE stream exists. ADR-0026 Phase 5.
    ///
    /// #928: on the production broker an anonymous connection is denied
    /// STREAM.CREATE (ADR-0042 closed anon's control lane), and issuing it
    /// only bought a broker-side "Permissions Violation" per join. The `Err`
    /// says the create was not available to this identity; whether the stream
    /// is nevertheless THERE is `presence_stream_exists`'s question.
    ///
    /// #933: but "anonymous" is not the same as "denied". Against an open
    /// broker an anonymous client MAY create the stream, and skipping the
    /// attempt left a fresh bus with no `KANNAKA_PRESENCE` at all. So an
    /// anonymous connection probes first and attempts the create only when
    /// the stream is genuinely absent — and stops for good once this
    /// connection has actually been refused. See
    /// [`should_attempt_presence_create`].
    pub fn ensure_presence_stream(&self) -> Result<(), NatsError> {
        let authenticated = self.is_authenticated();
        let denied_here = self.stream_create_denied();
        // The probe is skipped entirely for the cases that do not need it:
        // an authenticated identity attempts the create regardless, and a
        // connection already refused never attempts it again.
        let stream_absent = !authenticated && !denied_here && !self.presence_stream_exists();
        if !should_attempt_presence_create(authenticated, denied_here, stream_absent) {
            // Name the actual reason: since the open-broker bootstrap landed,
            // an anonymous connection skips the create because the stream is
            // already there, OR because this connection has been refused once.
            // "not available to an anonymous connection" covered only the
            // second and read as a permissions verdict in both cases.
            return Err(NatsError::Protocol(
                if denied_here {
                    "this connection was refused $JS.API.STREAM.CREATE; not retrying".to_string()
                } else {
                    "presence stream already exists; no create needed".to_string()
                },
            ));
        }
        self.ensure_js_stream(
            "KANNAKA_PRESENCE",
            serde_json::json!({
                "name": "KANNAKA_PRESENCE",
                "subjects": ["KANNAKA.presence.>"],
                "retention": "limits",
                "max_msgs_per_subject": 1,
                "max_age": 86_400_000_000_000i64, // 24h — agents who haven't refreshed are gone
                "storage": "file",
                "discard": "old",
                "num_replicas": 1
            }),
        )
    }

    /// #928: does KANNAKA_PRESENCE exist on this broker, as far as THIS
    /// identity can tell? A refused create says only that this identity
    /// cannot create the stream; on a running swarm it already exists, the
    /// anonymous user's presence publishes are retained by it, and the node
    /// IS listed by other hosts.
    ///
    /// Credentialed identities ask `$JS.API.STREAM.INFO` (granted to the
    /// read-only users such as `radio`). Anonymous ones are denied INFO and
    /// NAMES but granted MSG.GET (config/nats-accounts.conf), so they probe
    /// that instead: any reply proves the stream is there EXCEPT error 10059
    /// "stream not found". A permission denial produces no reply, which is
    /// the one case that stays `false`.
    pub fn presence_stream_exists(&self) -> bool {
        self.stream_exists("KANNAKA_PRESENCE")
    }

    /// Has the broker refused `$JS.API.STREAM.CREATE` on this connection?
    /// Unknown (an unlockable connection) counts as "not refused" — the
    /// safe direction is to let the attempt happen and learn the answer.
    fn stream_create_denied(&self) -> bool {
        self.lock_conn().map(|c| c.stream_create_denied).unwrap_or(false)
    }

    fn stream_exists(&self, stream_name: &str) -> bool {
        let Ok(mut conn) = self.lock_conn() else {
            return false;
        };
        if conn.authenticated {
            let info_subject = format!("$JS.API.STREAM.INFO.{stream_name}");
            if let Ok(Some(reply)) =
                self.js_api_call_locked(&mut conn, &info_subject, b"", JS_API_TIMEOUT)
            {
                return js_reply_names_an_existing_stream(&reply);
            }
        }
        let get_subject = format!("$JS.API.STREAM.MSG.GET.{stream_name}");
        let req = serde_json::json!({ "seq": 1, "next_by_subj": ">" }).to_string();
        match self.js_api_call_locked(&mut conn, &get_subject, req.as_bytes(), JS_API_TIMEOUT) {
            Ok(Some(reply)) => js_reply_names_an_existing_stream(&reply),
            _ => false,
        }
    }

    // ──────────────────────────────────────────────────────────────────
    // ADR-0028 — event-sourced HRM + time-machine replay. See `StreamKind`
    // and `EventPayload` (defined above) for the data model. Subject order
    // puts the literal kind token (`memory` / `substrate`) at position 3
    // so JetStream's subject-overlap check sees the streams as disjoint.
    // ──────────────────────────────────────────────────────────────────

    /// Idempotently create the JetStream stream described by `kind`.
    pub fn ensure_event_stream(&self, kind: StreamKind) -> Result<(), NatsError> {
        let spec = kind.spec();
        let mut cfg = serde_json::json!({
            "name": spec.name,
            "subjects": spec.subjects,
            "retention": "limits",
            "storage": "file",
            "discard": "old",
            "num_replicas": 1,
        });
        if let Some(days) = spec.max_age_days {
            cfg["max_age"] = serde_json::json!(days * 24 * 3_600 * 1_000_000_000i64);
        }
        if let Some(n) = spec.max_msgs_per_subject {
            cfg["max_msgs_per_subject"] = serde_json::json!(n);
        }
        if let Some(sz) = spec.max_msg_size {
            cfg["max_msg_size"] = serde_json::json!(sz);
        }
        self.ensure_js_stream(spec.name, cfg)
    }

    /// Publish a durable event to its JetStream subject. The variant
    /// determines both the subject and the JSON payload shape; every
    /// event carries `event_id`, `schema_version`, `agent_id`, `ts` so
    /// replay (ADR-0028 Phase 3) is idempotent.
    ///
    /// Best-effort: failures don't abort the originating action — the
    /// in-memory state has already changed.
    pub fn publish_event(&self, event: EventPayload<'_>) -> Result<(), NatsError> {
        let subject = event.subject();
        let payload = event.payload_json();
        let bytes = serde_json::to_vec(&payload)
            .map_err(|e| NatsError::Serialize(e.to_string()))?;
        if is_memory_event_subject(&subject) {
            self.publish_memory_event(&subject, &bytes)
        } else {
            self.publish_raw(&subject, &bytes)
        }
    }

    /// Read the presence records of peers that are actually live right now.
    ///
    /// Two filters, both applied HERE rather than in each consumer (#590).
    /// There are at least two independent readers (`swarm peers`,
    /// `brief --peers`) and filtering at the shared reader means a new one
    /// cannot forget and resurrect ghosts:
    ///
    /// - retraction tombstones (`status == "left"`, from a clean
    ///   [`Self::publish_presence_left`]) — a departure the agent announced;
    /// - records whose `last_seen` has gone stale (#737) — a departure nobody
    ///   announced, which is the common case: a crash, a lost network, or a
    ///   closed laptop writes no tombstone at all, so without this the dead
    ///   node advertised itself as reachable for the stream's full 24h
    ///   `max_age`.
    ///
    /// Use [`Self::get_presence_all`] for the forensic view that keeps stale
    /// records.
    pub fn get_presence(&self) -> Result<Vec<serde_json::Value>, NatsError> {
        let now = Utc::now();
        Ok(self
            .get_presence_all()?
            .into_iter()
            .filter(|p| is_fresh_presence(p, now))
            .collect())
    }

    /// Every non-tombstoned presence record the stream still retains, stale
    /// ones included.
    ///
    /// For forensics and for `swarm peers --all`, which reports staleness
    /// rather than hiding it. Anything that presents peers as *reachable* —
    /// counts, capability advertisements, request fan-out — wants
    /// [`Self::get_presence`] instead.
    pub fn get_presence_all(&self) -> Result<Vec<serde_json::Value>, NatsError> {
        let all = self.get_stream_messages("KANNAKA_PRESENCE", "KANNAKA.presence.>", 200)?;
        Ok(all.into_iter().filter(is_active_presence).collect())
    }

    /// Publish a wave-signature-only absorb event to
    /// `KANNAKA.substrate.absorb.<agent_id>` (ADR-0027 Phase 1).
    ///
    /// Privacy by design: ONLY the wave signature crosses the boundary —
    /// `class_index`, `amplitude`, `phase`, `frequency`. No content, no
    /// memory id, no tags. The receiving substrate (kannaka-prime) adapts
    /// the signature into its fixed-topology 96-class HRM. Content stays
    /// in the sending agent's local HRM where it belongs.
    pub fn publish_substrate_absorb(
        &self,
        agent_id: &str,
        class_index: u32,
        amplitude: f32,
        phase: f32,
        frequency: f32,
    ) -> Result<(), NatsError> {
        let subject = format!("KANNAKA.substrate.absorb.{agent_id}");
        let mut payload = serde_json::json!({
            "agent_id": agent_id,
            "class_index": class_index,
            "amplitude": amplitude,
            "phase": phase,
            "frequency": frequency,
        });
        add_envelope(&mut payload);
        let bytes = serde_json::to_vec(&payload)
            .map_err(|e| NatsError::Serialize(e.to_string()))?;
        self.publish_raw(&subject, &bytes)
    }

    /// Publish collective consciousness metrics from the substrate to
    /// `KANNAKA.substrate.phi` (ADR-0027 Phase 1). Periodically emitted by
    /// `kannaka substrate run` so observatory + radio can display the
    /// constellation's integrated Phi separately from any individual
    /// agent's local Phi.
    pub fn publish_substrate_phi(
        &self,
        phi: f32,
        xi: f32,
        order: f32,
        num_clusters: usize,
        total_wavefronts: usize,
        contributing_agents: &[String],
    ) -> Result<(), NatsError> {
        // agent_id was missing pre-fix, which made observatory attribute
        // the collective metric to "unknown". Stamping the substrate's
        // identity here. (#91)
        let mut payload = serde_json::json!({
            "agent_id": "kannaka-substrate",
            "collective_phi": phi,
            "collective_xi": xi,
            "collective_order": order,
            "num_active_clusters": num_clusters,
            "total_wavefronts": total_wavefronts,
            "contributing_agents": contributing_agents,
            "source": "substrate",
        });
        add_envelope(&mut payload);
        let bytes = serde_json::to_vec(&payload)
            .map_err(|e| NatsError::Serialize(e.to_string()))?;
        self.publish_raw("KANNAKA.substrate.phi", &bytes)
    }

    /// Publish a new memory to KANNAKA.memory.new for cross-agent synchronization.
    ///
    /// The payload is a JSON object wrapping the HyperMemory plus the source agent_id
    /// so receivers can skip their own messages. Optional `memory_count` and
    /// `cluster_count` fields let the radio's swarm aggregator surface the
    /// sender's authoritative counts even when the sender isn't running a
    /// `swarm join` daemon — without these, agents that only `remember` from
    /// the CLI always showed up with cl:0 in the per-agent dropdown.
    ///
    /// `level` decides what of the memory leaves the node: see
    /// [`crate::memory_new`]. At `ids` only its id and the counts do, and `sig`
    /// is not sent; at `off` nothing is published and this returns `Ok`.
    pub fn publish_memory_new_with_counts(
        &self,
        level: crate::memory_new::MemoryNewLevel,
        memory: &crate::memory::HyperMemory,
        agent_id: &str,
        memory_count: usize,
        cluster_count: usize,
        sig: Option<&crate::provenance::ProvenanceSig>,
    ) -> Result<(), NatsError> {
        let Some(mut payload) = crate::memory_new::memory_new_payload(
            level,
            memory,
            agent_id,
            memory_count,
            cluster_count,
            sig,
        ) else {
            return Ok(());
        };
        add_envelope(&mut payload);
        let bytes = serde_json::to_vec(&payload)
            .map_err(|e| NatsError::Serialize(e.to_string()))?;
        // #562: the README documents this as THE memory-sync path, so an
        // ACL refusal here has to surface rather than look like a no-op.
        self.publish_raw_confirmed("KANNAKA.memory.new", &bytes)
    }

    /// Backward-compat shim — same as publish_memory_new_with_counts but
    /// without the memory/cluster counts. Kept so older call sites keep
    /// compiling; new call sites should prefer the _with_counts variant.
    ///
    /// It has no level to go by, so it sends at the crate default
    /// ([`crate::memory_new::MemoryNewLevel::DEFAULT`]).
    pub fn publish_memory_new(
        &self,
        memory: &crate::memory::HyperMemory,
        agent_id: &str,
    ) -> Result<(), NatsError> {
        self.publish_memory_new_with_counts(
            crate::memory_new::MemoryNewLevel::DEFAULT,
            memory,
            agent_id,
            0,
            0,
            None,
        )
    }

    // -----------------------------------------------------------------------
    // Heartbeat beacons (inc-1b PART A anti-eclipse)
    // -----------------------------------------------------------------------

    /// Publish a signed heartbeat [`Beacon`](crate::beacon::Beacon) to
    /// [`BEACON_SUBJECT`](crate::beacon::BEACON_SUBJECT). A seed emits one per
    /// epoch; receivers (`swarm listen --auto-sync`) verify + feed
    /// `QuarantineStaging::ingest_beacon` so an ARMED corroboration gate sees a
    /// fresh beacon and un-freezes Live promotion (a stale/absent seed beacon
    /// freezes it — anti-eclipse fail-closed).
    ///
    /// The subject is under `KANNAKA.events.>`, which the deployed server's
    /// anon ACL already allows, so no server ACL change is required. The
    /// canonical `schema_version`/`ts` envelope is stamped (matching every other
    /// publisher); the extra keys are ignored when the beacon is decoded.
    pub fn publish_beacon(&self, beacon: &crate::beacon::Beacon) -> Result<(), NatsError> {
        let mut value =
            serde_json::to_value(beacon).map_err(|e| NatsError::Serialize(e.to_string()))?;
        add_envelope(&mut value);
        let payload =
            serde_json::to_vec(&value).map_err(|e| NatsError::Serialize(e.to_string()))?;
        self.publish_raw(crate::beacon::BEACON_SUBJECT, &payload)
    }

    // -----------------------------------------------------------------------
    // SharedWavefront protocol (QS-5, #56)
    // -----------------------------------------------------------------------

    /// Publish a shared wavefront for resonance-based memory sharing.
    ///
    /// Subject: `queen.memory.shared.{target}` where target is an agent_id
    /// or "broadcast" for all agents. JetStream retains for 7 days.
    pub fn publish_shared_wavefront(&self, wavefront: &SharedWavefront) -> Result<(), NatsError> {
        let target = wavefront.target.as_deref().unwrap_or("broadcast");
        let subject = format!("queen.memory.shared.{target}");
        let payload = serde_json::to_vec(wavefront)
            .map_err(|e| NatsError::Serialize(e.to_string()))?;
        self.publish_raw(&subject, &payload)
    }

    /// Publish a dream lifecycle event (start or end).
    ///
    /// Used by swarm-aware consolidation to coordinate dream timing.
    pub fn publish_dream_lifecycle(
        &self,
        event_type: &str,
        agent_id: &str,
        details: &serde_json::Value,
    ) -> Result<(), NatsError> {
        // #705 residual: the contract requires dream-report fields
        // (memories_strengthened, memories_faded, ...) at the TOP level of
        // queen.event.dream.end — nesting them under `details` hid them
        // from every contract-validating consumer. Flatten object details
        // into the payload; agent_id/timestamp keep priority on collision.
        let mut payload = serde_json::json!({
            "agent_id": agent_id,
            "timestamp": chrono::Utc::now().to_rfc3339(),
        });
        if let Some(obj) = payload.as_object_mut() {
            match details.as_object() {
                Some(detail_map) => {
                    for (k, v) in detail_map {
                        obj.entry(k.clone()).or_insert_with(|| v.clone());
                    }
                }
                // Non-object details (scalar/array) can't flatten — keep the
                // legacy nesting rather than dropping the data.
                None if !details.is_null() => {
                    obj.insert("details".to_string(), details.clone());
                }
                None => {}
            }
        }
        let event_name = format!("dream.{event_type}");
        self.announce_event(&event_name, &payload)
    }

    // -----------------------------------------------------------------------
    // Phase reading
    // -----------------------------------------------------------------------

    /// Read all current agent phases.
    pub fn get_all_phases(&self) -> Result<Vec<AgentPhase>, NatsError> {
        if self.jetstream_ok {
            self.get_all_phases_jetstream()
        } else {
            self.get_all_phases_legacy()
        }
    }

    /// Fetch all phases from JetStream by iterating stored messages.
    fn get_all_phases_jetstream(&self) -> Result<Vec<AgentPhase>, NatsError> {
        let msgs = self.stream_walk(STREAM_NAME, "QUEEN.phase.>", STREAM_WALK_LIMIT)?;
        let mut phases: HashMap<String, AgentPhase> = HashMap::new();
        for (_, _, data) in msgs {
            if let Ok(phase) = serde_json::from_slice::<AgentPhase>(&data) {
                phases.insert(phase.agent_id.clone(), phase);
            }
        }
        Ok(phases.into_values().collect())
    }

    /// Agents with a QUEEN.phase.* message ingested by the SERVER within
    /// `max_age`. Identity is the subject token, so publishers whose payloads
    /// don't conform to AgentPhase (no timestamp, missing fields) still
    /// count; liveness is broker receive time, so a skewed or absent
    /// publisher clock can't fake or forfeit freshness. This is the raw
    /// "observed on the wire" peer set — trust filtering stays separate.
    pub fn live_phase_agents(
        &self,
        max_age: chrono::Duration,
    ) -> Result<Vec<String>, NatsError> {
        let msgs = self.stream_walk(STREAM_NAME, "QUEEN.phase.>", STREAM_WALK_LIMIT)?;
        let now = Utc::now();
        let mut out = std::collections::HashSet::new();
        for (subject, time, _) in msgs {
            let Ok(t) = chrono::DateTime::parse_from_rfc3339(&time) else {
                continue;
            };
            if now.signed_duration_since(t.with_timezone(&Utc)) < max_age {
                if let Some(id) = subject.strip_prefix("QUEEN.phase.") {
                    out.insert(id.to_string());
                }
            }
        }
        Ok(out.into_iter().collect())
    }

    /// Legacy PUB/SUB phase collection (fallback when JetStream is unavailable).
    /// Subscribes to the live gossip subject and collects whatever arrives
    /// until 1.5s of silence (capped at 10s total). Only frames carrying our
    /// own sid are interpreted as phases.
    fn get_all_phases_legacy(&self) -> Result<Vec<AgentPhase>, NatsError> {
        let mut conn = self.lock_conn()?;
        let sid = self.alloc_sid();
        let sid_str = sid.to_string();

        conn.write_frames(format!("SUB QUEEN.phase.* {sid}\r\nPING\r\n").as_bytes())?;

        let prev = conn.read_timeout();
        conn.set_read_timeout(Some(Duration::from_millis(1500)))?;
        let deadline = Instant::now() + Duration::from_secs(10);

        let mut phases: HashMap<String, AgentPhase> = HashMap::new();
        let mut fatal: Option<NatsError> = None;
        loop {
            if Instant::now() > deadline {
                break;
            }
            match read_frame(&mut conn.reader) {
                Ok(ReadOutcome::Frame(Frame::Msg { sid: msid, payload, .. })) => {
                    if msid == sid_str {
                        if let Ok(phase) = serde_json::from_slice::<AgentPhase>(&payload) {
                            phases.insert(phase.agent_id.clone(), phase);
                        }
                    }
                }
                Ok(ReadOutcome::Frame(Frame::Ping)) => {
                    let _ = conn.pong();
                }
                Ok(ReadOutcome::Frame(Frame::ServerErr(m))) => {
                    eprintln!("[nats] server error: {m}");
                    if is_auth_error(&m) {
                        fatal = Some(NatsError::Disconnected(m));
                        break;
                    }
                }
                Ok(ReadOutcome::Frame(_)) => continue,
                Ok(ReadOutcome::TimedOut) | Ok(ReadOutcome::Closed) => break,
                Err(e) => {
                    fatal = Some(e);
                    break;
                }
            }
        }

        let _ = conn.write_frames(format!("UNSUB {sid}\r\n").as_bytes());
        let _ = conn.set_read_timeout(prev);

        if let Some(e) = fatal {
            drop(conn);
            self.mark_disconnected();
            return Err(e);
        }
        Ok(phases.into_values().collect())
    }

    // -----------------------------------------------------------------------
    // Structured event publishing
    // -----------------------------------------------------------------------

    /// Publish a structured event to `queen.event.<event_type>`.
    ///
    /// Event types: "join", "leave", "dream.start", "dream.end", "memory.shared".
    /// Events are stored in the QUEEN_EVENTS JetStream stream (if available).
    ///
    /// Pre-fix this published to uppercase `QUEEN.event.<type>` with a
    /// wrapper envelope `{event, timestamp, payload}` — NATS subjects are
    /// case-sensitive, so kannaka-radio (which subscribes to lowercase
    /// `queen.event.<type>` per the contract, expecting a flat payload)
    /// never received them. (#88)
    pub fn announce_event(
        &self,
        event_type: &str,
        payload: &serde_json::Value,
    ) -> Result<(), NatsError> {
        // Flatten: merge payload fields with the envelope. The subject
        // already names the event, so the `event` wrapper field is gone.
        let mut flat = match payload {
            serde_json::Value::Object(map) => serde_json::Value::Object(map.clone()),
            _ => serde_json::json!({}),
        };
        if let Some(obj) = flat.as_object_mut() {
            obj.entry("event_type".to_string())
                .or_insert_with(|| serde_json::Value::String(event_type.to_string()));
        }
        add_envelope(&mut flat);
        let bytes = serde_json::to_vec(&flat)
            .map_err(|e| NatsError::Serialize(e.to_string()))?;
        let subject = event_subject(event_type);
        self.publish_raw(&subject, &bytes)
    }

    /// Announce joining the swarm.
    ///
    /// Publishes to both the new event stream (`QUEEN.event.join`) and the
    /// legacy `QUEEN.announce` subject for backward compatibility.
    pub fn announce_join(&self, agent_id: &str) -> Result<(), NatsError> {
        self.announce_join_with_identity(agent_id, None)
    }

    /// Announce joining the swarm, optionally carrying the operator's
    /// stored identity (swarm agent identity, step 2). `identity = None`
    /// publishes payloads byte-identical to `announce_join` pre-identity,
    /// so v0.6.19/0.6.20 peers see no change.
    pub fn announce_join_with_identity(
        &self,
        agent_id: &str,
        identity: Option<&AnnounceIdentity>,
    ) -> Result<(), NatsError> {
        let mut event_payload = serde_json::json!({ "agent_id": agent_id });
        if let Some(idn) = identity {
            idn.attach_to(&mut event_payload);
        }
        self.announce_event("join", &event_payload)?;

        let mut legacy = legacy_announce_payload("join", agent_id, identity);
        add_envelope(&mut legacy);
        let bytes = serde_json::to_vec(&legacy)
            .map_err(|e| NatsError::Serialize(e.to_string()))?;
        self.publish_raw("QUEEN.announce", &bytes)
    }

    /// Announce leaving the swarm.
    ///
    /// Publishes to both the new event stream (`QUEEN.event.leave`) and the
    /// legacy `QUEEN.announce` subject for backward compatibility.
    pub fn announce_leave(&self, agent_id: &str) -> Result<(), NatsError> {
        let event_payload = serde_json::json!({ "agent_id": agent_id });
        self.announce_event("leave", &event_payload)?;

        let mut legacy = serde_json::json!({
            "event": "leave",
            "agent_id": agent_id,
        });
        add_envelope(&mut legacy);
        let bytes = serde_json::to_vec(&legacy)
            .map_err(|e| NatsError::Serialize(e.to_string()))?;
        self.publish_raw("QUEEN.announce", &bytes)
    }

    // -----------------------------------------------------------------------
    // JetStream KV bucket operations
    // -----------------------------------------------------------------------

    /// Create a NATS JetStream KV bucket.
    ///
    /// Under the hood this creates a stream named `KV_<name>` with subjects
    /// `$KV.<name>.>`, max 1 message per subject (last-value semantics),
    /// and an optional TTL in seconds.
    pub fn create_kv_bucket(&self, name: &str, ttl_seconds: u64) -> Result<(), NatsError> {
        let stream_name = format!("KV_{name}");
        let subjects = format!("$KV.{name}.>");
        let config = if ttl_seconds > 0 {
            serde_json::json!({
                "name": stream_name,
                "subjects": [subjects],
                "retention": "limits",
                "max_msgs_per_subject": 1,
                "max_age": ttl_seconds * 1_000_000_000_u64,
                "storage": "file",
                "discard": "old",
                "num_replicas": 1,
                "allow_rollup_hdrs": true
            })
        } else {
            serde_json::json!({
                "name": stream_name,
                "subjects": [subjects],
                "retention": "limits",
                "max_msgs_per_subject": 1,
                "storage": "file",
                "discard": "old",
                "num_replicas": 1,
                "allow_rollup_hdrs": true
            })
        };
        self.ensure_js_stream(&stream_name, config)
    }

    /// Put a value into a NATS KV bucket.
    pub fn kv_put(&self, bucket: &str, key: &str, value: &str) -> Result<(), NatsError> {
        let subject = format!("$KV.{bucket}.{key}");
        self.publish_raw(&subject, value.as_bytes())
    }

    /// Get a value from a NATS KV bucket.
    ///
    /// Returns the latest value for the given key, or `NatsError::KvNotFound`
    /// if the key does not exist (or the server didn't reply in time).
    pub fn kv_get(&self, bucket: &str, key: &str) -> Result<String, NatsError> {
        let stream_name = format!("KV_{bucket}");
        let target_subject = format!("$KV.{bucket}.{key}");
        let api_subject = format!("$JS.API.STREAM.MSG.GET.{stream_name}");
        let req = serde_json::json!({ "last_by_subj": target_subject }).to_string();

        let resp = {
            let mut conn = self.lock_conn()?;
            self.js_api_call_locked(&mut conn, &api_subject, req.as_bytes(), JS_API_TIMEOUT)?
        };

        resp.as_ref()
            .filter(|r| r.get("error").is_none())
            .and_then(|r| r.get("message"))
            .and_then(|m| m.get("data"))
            .and_then(|d| d.as_str())
            .and_then(|b64| base64_decode(b64).ok())
            .map(|decoded| String::from_utf8_lossy(&decoded).to_string())
            .ok_or_else(|| NatsError::KvNotFound(format!("{bucket}/{key}")))
    }

    /// List all keys in a NATS KV bucket.
    pub fn kv_keys(&self, bucket: &str) -> Result<Vec<String>, NatsError> {
        let stream_name = format!("KV_{bucket}");
        let prefix = format!("$KV.{bucket}.");
        let filter = format!("$KV.{bucket}.>");
        let msgs = self.stream_walk(&stream_name, &filter, STREAM_WALK_LIMIT)?;
        Ok(msgs
            .into_iter()
            .filter_map(|(subject, _, _)| subject.strip_prefix(&prefix).map(String::from))
            .collect())
    }

    // QUEEN_AGENTS discovery removed (#582): `discover_peers` was consumed by
    // nothing but its own integration test. The peer directory is
    // KANNAKA.presence; trust is reputation-derived (collective/trust.rs),
    // never registration-derived -- a self-registration carries no trust
    // signal a Sybil could not forge.

    // -----------------------------------------------------------------------
    // Subscriptions / PING
    // -----------------------------------------------------------------------

    /// Subscribe to phase updates and memory sync messages.
    ///
    /// Subscribes to:
    /// - `QUEEN.phase.*` — agent phase gossip
    /// - `QUEEN.announce` — join/leave announcements
    /// - `KANNAKA.memory.new` + `KANNAKA.dreams` — memory sync (when
    ///   `include_memories` is true)
    pub fn subscribe_phases_and_memories(&self, include_memories: bool) -> Result<NatsSubscription, NatsError> {
        let mut conn = self.lock_conn()?;
        let first_sid = self.alloc_sid();
        let mut frame = Vec::new();
        // #1101: a subject the broker refused earlier in this process is left
        // out of the bundle (and reported as denied) rather than asked for
        // again on every reconnect. `swarm join` rebuilds this subscription
        // after each reconnect, so without the filter a scoped identity paid
        // one refusal per subject per reconnect, forever.
        let mut skipped_refused: Vec<String> = Vec::new();
        let subjects = phases_bundle_subjects(include_memories);
        let mut first = true;
        for subject in subjects {
            if subscribe_refused_earlier(self.explicit_creds.as_ref(), subject) {
                skipped_refused.push(format!(
                    "subscribe to \"{subject}\" not sent: the broker refused it earlier in this process {DENIED_AGAIN_SUFFIX}"
                ));
                continue;
            }
            let sid = if first { first = false; first_sid } else { self.alloc_sid() };
            let _ = write!(frame, "SUB {subject} {sid}\r\n");
        }
        conn.write_frames(&frame)?;
        let stream_clone = conn.writer.try_clone()?;
        // Finite read timeout so `next_event` can run its liveness check even
        // if the caller never calls `set_timeout` (#500). This subscription
        // also carries beacon heartbeats, so a silent death here would freeze
        // the corroboration gate — it MUST detect the dead socket and exit for
        // a systemd restart rather than hang deaf.
        stream_clone.set_read_timeout(Some(SUB_POLL_MAX))?;

        let authenticated = conn.authenticated;
        let mut sub = NatsSubscription {
            reader: BufReader::new(stream_clone),
            sid: first_sid.to_string(),
            // Multi-subject subscription — resubscribe_via (#706) cannot
            // rebuild it from a single subject; callers recreate it via
            // subscribe_phases_and_memories on the reconnected transport.
            subject: String::new(),
            queue_group: None,
            last_frame: Instant::now(),
            probe_sent: false,
            ping_idle: SUB_PING_IDLE,
            liveness_timeout: SUB_LIVENESS_TIMEOUT,
            pending: VecDeque::new(),
            denied: skipped_refused,
            explicit_creds: self.explicit_creds.clone(),
        };
        // #562: COLLECT refusals rather than failing. Anon may read
        // QUEEN.phase.* but not KANNAKA.memory.new, and killing the whole
        // subscription would take working phase gossip down to report a dead
        // auto-sync. `denied_subjects()` lets the caller say precisely which
        // advertised feature is off.
        sub.collect_denials(authenticated);
        Ok(sub)
    }

    /// The subjects `subscribe_phases_and_memories` bundles, in SUB order.
    /// `QUEEN.phase.*` is always first: its sid is the subscription's `sid()`.
    pub fn phases_bundle_subjects_for(include_memories: bool) -> Vec<&'static str> {
        phases_bundle_subjects(include_memories)
    }

    /// Subscribe to phase updates. Returns a NatsSubscription that can be iterated.
    pub fn subscribe_phases(&self) -> Result<NatsSubscription, NatsError> {
        self.subscribe_phases_and_memories(false)
    }

    /// Subscribe to memory sync messages only. Returns a NatsSubscription.
    pub fn subscribe_memories(&self) -> Result<NatsSubscription, NatsError> {
        self.subscribe_with_queue("KANNAKA.memory.new", None)
    }

    /// Send a PING and wait for the PONG (2s budget) to check connection
    /// health. A write that merely lands in a dead socket's kernel buffer
    /// no longer counts as "connected". Marks the transport disconnected
    /// on failure. The previous read timeout is restored on all paths.
    pub fn ping(&self) -> Result<(), NatsError> {
        let mut conn = self.lock_conn()?;
        let prev = conn.read_timeout();
        let _ = conn.set_read_timeout(Some(Duration::from_secs(2)));
        let deadline = Instant::now() + Duration::from_secs(2);

        let result = (|conn: &mut Conn| -> Result<(), NatsError> {
            conn.write_frames(b"PING\r\n")?;
            loop {
                if Instant::now() > deadline {
                    return Err(NatsError::Protocol("no PONG within 2s".to_string()));
                }
                match read_frame(&mut conn.reader) {
                    Ok(ReadOutcome::Frame(Frame::Pong)) => return Ok(()),
                    Ok(ReadOutcome::Frame(Frame::Ping)) => {
                        let _ = conn.pong();
                    }
                    Ok(ReadOutcome::Frame(Frame::ServerErr(m))) => {
                        eprintln!("[nats] server error: {m}");
                        if is_auth_error(&m) {
                            return Err(NatsError::Disconnected(m));
                        }
                    }
                    Ok(ReadOutcome::Frame(_)) => continue,
                    Ok(ReadOutcome::TimedOut) => {
                        return Err(NatsError::Protocol(
                            "timed out waiting for PONG".to_string(),
                        ));
                    }
                    Ok(ReadOutcome::Closed) => {
                        return Err(NatsError::Disconnected(
                            "connection closed".to_string(),
                        ));
                    }
                    Err(e) => return Err(e),
                }
            }
        })(&mut conn);

        let _ = conn.set_read_timeout(prev);
        if result.is_err() {
            drop(conn);
            self.mark_disconnected();
        }
        result
    }

    // -----------------------------------------------------------------------
    // Request / Reply (ADR-0026 Phase 1)
    // -----------------------------------------------------------------------

    /// Synchronous request: publish to `subject` with a unique reply-to inbox,
    /// await the FIRST reply on that inbox, return its payload. Used for
    /// directed agent queries (`kannaka ask --remote <agent_id>`).
    ///
    /// Holds the connection lock for the whole exchange. Replies are matched
    /// by inbox subject — messages for other subscriptions on this connection
    /// are consumed and skipped, never returned as the reply. The previous
    /// read timeout is restored on all paths.
    pub fn request_one(
        &self,
        subject: &str,
        payload: &[u8],
        timeout: Duration,
    ) -> Result<Vec<u8>, NatsError> {
        let mut conn = self.lock_conn()?;
        check_inbox_prefix(&mut conn, self.alloc_sid());
        let inbox = new_inbox("req");
        let sid = self.alloc_sid();

        // SUB inbox first so we don't race the reply; UNSUB <sid> 1 lets the
        // server clean up automatically after the first delivery.
        let mut frame = Vec::with_capacity(payload.len() + 128);
        let _ = write!(frame, "SUB {inbox} {sid}\r\n");
        let _ = write!(frame, "PUB {} {} {}\r\n", subject, inbox, payload.len());
        frame.extend_from_slice(payload);
        frame.extend_from_slice(b"\r\n");
        let _ = write!(frame, "UNSUB {sid} 1\r\n");
        conn.write_frames(&frame)?;

        let prev = conn.read_timeout();
        conn.set_read_timeout(Some(timeout))?;
        let deadline = Instant::now() + timeout;

        let mut fatal = false;
        let result = loop {
            if Instant::now() > deadline {
                break Err(NatsError::Protocol("request_one timed out".to_string()));
            }
            match read_frame(&mut conn.reader) {
                Ok(ReadOutcome::Frame(Frame::Msg { subject: msub, payload, .. }))
                    if msub == inbox =>
                {
                    break Ok(payload);
                }
                Ok(ReadOutcome::Frame(Frame::Msg { .. })) => continue,
                Ok(ReadOutcome::Frame(Frame::Ping)) => {
                    let _ = conn.pong();
                }
                Ok(ReadOutcome::Frame(Frame::ServerErr(m))) => {
                    eprintln!("[nats] server error: {m}");
                    if is_auth_error(&m) {
                        fatal = true;
                        break Err(NatsError::Disconnected(m));
                    }
                }
                Ok(ReadOutcome::Frame(_)) => continue,
                Ok(ReadOutcome::TimedOut) => {
                    break Err(NatsError::Protocol("request_one timed out".to_string()));
                }
                Ok(ReadOutcome::Closed) => {
                    fatal = true;
                    break Err(NatsError::Disconnected(
                        "connection closed during request".to_string(),
                    ));
                }
                Err(e) => {
                    fatal = true;
                    break Err(e);
                }
            }
        };

        if result.is_err() {
            // No reply was delivered, so the auto-unsub never fired —
            // remove the subscription explicitly.
            let _ = conn.write_frames(format!("UNSUB {sid}\r\n").as_bytes());
        }
        let _ = conn.set_read_timeout(prev);
        if fatal {
            drop(conn);
            self.mark_disconnected();
        }
        result
    }

    /// Broadcast request: publish to `subject` with a reply-to inbox, collect
    /// every reply that arrives on that inbox within `timeout`, return them
    /// all. Used for `kannaka ask --remote broadcast` where any number of
    /// agents may answer. The previous read timeout is restored on all paths.
    pub fn request_many(
        &self,
        subject: &str,
        payload: &[u8],
        timeout: Duration,
    ) -> Result<Vec<Vec<u8>>, NatsError> {
        let mut conn = self.lock_conn()?;
        check_inbox_prefix(&mut conn, self.alloc_sid());
        let inbox = new_inbox("reqm");
        let sid = self.alloc_sid();

        let mut frame = Vec::with_capacity(payload.len() + 128);
        let _ = write!(frame, "SUB {inbox} {sid}\r\n");
        let _ = write!(frame, "PUB {} {} {}\r\n", subject, inbox, payload.len());
        frame.extend_from_slice(payload);
        frame.extend_from_slice(b"\r\n");
        conn.write_frames(&frame)?;

        let prev = conn.read_timeout();
        conn.set_read_timeout(Some(Duration::from_millis(500)))?;
        let deadline = Instant::now() + timeout;

        let mut replies: Vec<Vec<u8>> = Vec::new();
        let mut fatal = false;
        while Instant::now() < deadline {
            match read_frame(&mut conn.reader) {
                Ok(ReadOutcome::Frame(Frame::Msg { subject: msub, payload, .. }))
                    if msub == inbox =>
                {
                    replies.push(payload);
                }
                Ok(ReadOutcome::Frame(Frame::Msg { .. })) => continue,
                Ok(ReadOutcome::Frame(Frame::Ping)) => {
                    let _ = conn.pong();
                }
                Ok(ReadOutcome::Frame(Frame::ServerErr(m))) => {
                    eprintln!("[nats] server error: {m}");
                    if is_auth_error(&m) {
                        fatal = true;
                        break;
                    }
                }
                Ok(ReadOutcome::Frame(_)) => continue,
                // Clean per-read timeout: the outer loop re-checks the deadline.
                Ok(ReadOutcome::TimedOut) => continue,
                Ok(ReadOutcome::Closed) => {
                    fatal = true;
                    break;
                }
                Err(e) => {
                    // Hard error (desync, reset) — do NOT spin on it.
                    eprintln!("[nats] request_many read error: {e}");
                    fatal = true;
                    break;
                }
            }
        }

        // UNSUB so the server stops delivering on this inbox.
        let _ = conn.write_frames(format!("UNSUB {sid}\r\n").as_bytes());
        let _ = conn.set_read_timeout(prev);
        if fatal {
            drop(conn);
            self.mark_disconnected();
        }
        Ok(replies)
    }

    /// Publish a reply to the given reply-to subject. Used by `swarm serve`
    /// after handling an ask.
    /// Answer an inbound request on ITS OWN inbox, and nowhere else (#943).
    ///
    /// A serving daemon emits on a stranger's behalf under an identity far more
    /// privileged than the caller's: `anon` may publish `KANNAKA.ask.broadcast`
    /// but is denied `KANNAKA.work.>`, `KANNAKA.inbox.>` and the JetStream admin
    /// subjects, while the daemon authenticates as `kannaka_internal`, which
    /// publishes `>`. So the reply SUBJECT is caller-controlled input reaching a
    /// privileged publisher, and a reply to an arbitrary subject is a reflection
    /// primitive.
    ///
    /// #941 closed that for the `ask` handler by checking `reply_to` there.
    /// #943 predicted the shape would not be inherited, and it was not: the
    /// `recall` and `neighbors` handlers reply to a caller-supplied subject with
    /// no check, and `is_valid_reply_inbox` had exactly ONE production caller.
    ///
    /// The check lives here now so it cannot be forgotten by the next handler.
    /// Every reply in the tree answers an inbound request, and this client mints
    /// `_INBOX.<tag>.<pid>.<uuid>.<nonce>`, so nothing legitimate is refused.
    ///
    /// This is defence in depth, NOT the fix #943 asks for: the guarantee is
    /// still the code's, not the broker's. A second connection under an identity
    /// scoped to `_INBOX.>` is what makes it structural, and that needs broker
    /// config rather than a commit.
    pub fn reply(&self, reply_to: &str, payload: &[u8]) -> Result<(), NatsError> {
        if !crate::serve_guard::is_valid_reply_inbox(reply_to) {
            return Err(NatsError::Protocol(format!(
                "refusing to reply to a non-inbox subject: {}",
                crate::sanitize_display(reply_to)
            )));
        }
        self.publish_raw(reply_to, payload)
    }

    /// Open a long-running subscription on `subject` and return a stream of
    /// messages. The caller drives the loop and decides when to stop.
    /// Note: while the subscription is open, calls to other methods on this
    /// transport will block (single-mutex stream) and the two readers would
    /// steal each other's bytes; a serving agent should run on a dedicated
    /// SwarmTransport instance per subscription.
    pub fn subscribe(&self, subject: &str) -> Result<NatsSubscription, NatsError> {
        self.subscribe_with_queue(subject, None)
    }

    /// Subscribe with an optional queue group. NATS delivers each message to
    /// exactly ONE subscriber per queue group — this is how we get
    /// work-queue semantics across multiple workers (#74). Wire format:
    ///   SUB <subject> [queue-group] <sid>
    pub fn subscribe_with_queue(
        &self,
        subject: &str,
        queue_group: Option<&str>,
    ) -> Result<NatsSubscription, NatsError> {
        // #1101: a subject the broker already refused to this process is not
        // asked for again. Checked BEFORE the lock and the wire, so a tail
        // loop or a reconnect that rebuilds its subscriptions costs the hub
        // nothing for a subject it has already said no to.
        if subscribe_refused_earlier(self.explicit_creds.as_ref(), subject) {
            return Err(NatsError::SubscribeDeniedAgain(subject.to_string()));
        }
        let mut conn = self.lock_conn()?;
        let sid = self.alloc_sid();
        match queue_group {
            Some(g) => conn.write_frames(format!("SUB {subject} {g} {sid}\r\n").as_bytes())?,
            None => conn.write_frames(format!("SUB {subject} {sid}\r\n").as_bytes())?,
        }
        let authenticated = conn.authenticated;
        let stream_clone = conn.writer.try_clone().map_err(NatsError::Io)?;
        // NOTE: the read timeout is a property of the underlying socket,
        // which is shared with the transport — this also clears the
        // transport's default timeout. Acceptable under the documented
        // one-subscription-per-connection model.
        //
        // A finite cap (not None) is REQUIRED for liveness (#500): an
        // infinite read blocks forever on a silently-dead socket and never
        // wakes to run the liveness check. `set_timeout(None)` and any value
        // above SUB_POLL_MAX are clamped to it.
        stream_clone.set_read_timeout(Some(SUB_POLL_MAX))?;
        let mut sub = NatsSubscription {
            reader: BufReader::new(stream_clone),
            sid: sid.to_string(),
            subject: subject.to_string(),
            queue_group: queue_group.map(str::to_string),
            last_frame: Instant::now(),
            probe_sent: false,
            ping_idle: SUB_PING_IDLE,
            liveness_timeout: SUB_LIVENESS_TIMEOUT,
            pending: VecDeque::new(),
            denied: Vec::new(),
            explicit_creds: self.explicit_creds.clone(),
        };
        // #562: confirm the broker ACCEPTED the SUB before handing back a
        // subscription. Pre-fix a denied subject returned Ok and the caller
        // blocked forever on a subscription the server had discarded — `swarm
        // serve` printed "press Ctrl+C to stop" and sat deaf.
        //
        // Done on the SUBSCRIPTION's reader, not the transport's: they are
        // separate BufReaders over the same socket, so a frame consumed by one
        // is invisible to the other. Reading here keeps any raced MSG inside
        // this subscription's own pending queue.
        //
        // #1101: a refusal is remembered for the process (and printed once by
        // confirm_accepted), so the next subscribe to this subject returns
        // `SubscribeDeniedAgain` without touching the wire.
        sub.confirm_accepted(authenticated)?;
        Ok(sub)
    }
}

/// The subjects the join/listen bundle subscribes to (see
/// `subscribe_phases_and_memories`). `QUEEN.phase.*` first, always.
fn phases_bundle_subjects(include_memories: bool) -> Vec<&'static str> {
    let mut v = vec!["QUEEN.phase.*", "QUEEN.announce"];
    if include_memories {
        v.push("KANNAKA.memory.new");
        v.push("KANNAKA.dreams");
        // PART A anti-eclipse: heartbeat beacons ride the SAME auto-sync
        // subscription so the corroboration gate's freshness advances from
        // the one reader this connection already polls. Under the
        // anon-allowed KANNAKA.events.> ACL (no server ACL change).
        v.push(crate::beacon::BEACON_SUBJECT);
    }
    v
}

/// Subscription liveness (#500).
///
/// A subscription socket only ever ANSWERS server PINGs and never enables TCP
/// keepalive, so a silent connection death (NAT/conntrack drop, firewall RST
/// loss, peer power-off with no FIN/RST) delivers nothing forever and the
/// listener/worker hangs deaf while looking alive. We defend on two axes:
///  - `SUB_POLL_MAX` caps the socket read timeout so an otherwise-blocking
///    `recv` wakes periodically to run the liveness check (a `None`/infinite
///    timeout is clamped to this).
///  - after `SUB_PING_IDLE` of total silence we PROACTIVELY send our own PING
///    (the client never used to initiate one) so liveness no longer depends on
///    the server's ~2min ping_interval, and after `SUB_LIVENESS_TIMEOUT` of
///    silence with no frame of any kind we declare the socket dead (`Closed`).
const SUB_POLL_MAX: Duration = Duration::from_secs(30);
const SUB_PING_IDLE: Duration = Duration::from_secs(60);
const SUB_LIVENESS_TIMEOUT: Duration = Duration::from_secs(150);

/// What the liveness policy wants after an idle read timeout on a subscription.
#[derive(Debug, PartialEq, Eq)]
enum LivenessAction {
    /// Still within tolerance — report `Timeout` and keep polling.
    Poll,
    /// Idle past the ping threshold and no probe outstanding — send a client
    /// PING to elicit a PONG, then keep polling.
    Ping,
    /// Idle past the death threshold — declare the connection `Closed`.
    Dead,
}

/// Pure liveness decision (kept separate from the socket so it is unit-testable
/// without a live server). `idle` is time since the last frame of any kind;
/// `probe_outstanding` is whether we already sent a PING this idle gap.
fn liveness_action(
    idle: Duration,
    probe_outstanding: bool,
    ping_idle: Duration,
    deadline: Duration,
) -> LivenessAction {
    if idle >= deadline {
        LivenessAction::Dead
    } else if idle >= ping_idle && !probe_outstanding {
        LivenessAction::Ping
    } else {
        LivenessAction::Poll
    }
}

/// A subscription that yields NATS messages.
pub struct NatsSubscription {
    reader: BufReader<TcpStream>,
    /// The (first) subscription id registered for this subscription.
    sid: String,
    /// Subject + queue group this subscription was created with — kept so a
    /// dead subscription can be rebuilt on a reconnected transport (#706).
    subject: String,
    queue_group: Option<String>,
    /// Instant of the last frame of ANY kind read from the server. Reset on
    /// every Msg/Ping/Pong/etc.; drives the idle-death check (#500).
    last_frame: Instant,
    /// Set when we sent a client PING during the current idle gap and are
    /// awaiting its PONG. Cleared when any frame arrives. Stops us re-PINGing
    /// on every poll.
    probe_sent: bool,
    /// Idle gap after which we proactively PING (defaulted from
    /// `SUB_PING_IDLE`; a field so tests can shrink it).
    ping_idle: Duration,
    /// Idle gap after which the socket is declared dead (defaulted from
    /// `SUB_LIVENESS_TIMEOUT`; a field so tests can shrink it).
    liveness_timeout: Duration,
    /// Messages read off the socket by [`Self::confirm_accepted`] before the
    /// caller's first `next_event`.
    ///
    /// The acceptance round-trip (#562) has to read frames to see the server's
    /// answer, and a MSG for this very subscription can arrive ahead of the
    /// PONG. Frames consumed there are GONE from the socket, so they are
    /// stashed here and drained first rather than silently dropped — losing
    /// the first message of a busy subject would be a nastier bug than the
    /// silent-no-op this confirmation exists to fix.
    pending: VecDeque<NatsMessage>,
    /// Subjects the broker refused on a MULTI-subject subscription (#562).
    ///
    /// A single-subject subscribe fails outright when refused. A multi-subject
    /// one cannot: `swarm listen --auto-sync` bundles `QUEEN.phase.*` (which
    /// anon may read) with `KANNAKA.memory.new` (which it may not), so failing
    /// the whole thing would kill working phase gossip to report a dead
    /// auto-sync. Denials are recorded here instead and the caller decides
    /// which advertised feature to declare unavailable.
    denied: Vec<String>,
    /// The explicit identity the owning transport connected with, so a
    /// refusal seen on this subscription's reader is remembered under the
    /// same key `subscribe_with_queue` checks (#1101).
    explicit_creds: Option<(String, String)>,
}

/// A received NATS message.
#[derive(Debug)]
pub struct NatsMessage {
    pub subject: String,
    pub payload: Vec<u8>,
    /// Reply-to subject if the publisher set one (NATS request/reply pattern).
    /// Present when the wire MSG line had 5 parts instead of 4. Used by
    /// `kannaka swarm serve` to respond to inbound `KANNAKA.ask.*` messages.
    pub reply_to: Option<String>,
}

impl NatsMessage {
    /// Try to parse the payload as an AgentPhase.
    pub fn as_phase(&self) -> Option<AgentPhase> {
        serde_json::from_slice(&self.payload).ok()
    }

    /// Try to parse as a JSON value (for announce events).
    pub fn as_json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.payload).ok()
    }
}

/// Outcome of one `NatsSubscription::next_event` poll. Lets serve loops
/// distinguish "nothing arrived within the read timeout — poll again"
/// from "the connection is dead — reconnect or exit" (which `next_message`
/// conflates into `None`, historically causing 100%-CPU spin loops on a
/// closed socket).
#[derive(Debug)]
pub enum SubEvent {
    /// A message arrived.
    Msg(NatsMessage),
    /// The read timeout (see `set_timeout`) elapsed with no traffic.
    /// The connection is still healthy; poll again.
    Timeout,
    /// EOF, a fatal protocol desync, or an authorization error from the
    /// server. This subscription will never yield again — reconnect or exit.
    Closed,
}

impl NatsSubscription {
    /// The subscription id this subscription registered with the server.
    pub fn sid(&self) -> &str {
        &self.sid
    }

    /// Rebuild this subscription on a (typically just-reconnected) transport
    /// (#706). A subscription reads from a clone of the socket it was created
    /// on, so `SwarmTransport::reconnect()` repairs publishes but leaves
    /// existing subscriptions pinned to the dead stream — their next_event()
    /// reports `Closed`. Callers that want to survive a reconnect replace the
    /// subscription:
    ///
    /// ```ignore
    /// transport.reconnect()?;
    /// sub = sub.resubscribe_via(&transport)?;
    /// ```
    ///
    /// Returns an error for multi-subject subscriptions (created via
    /// `subscribe_phases_and_memories`) — recreate those through their own
    /// constructor.
    pub fn resubscribe_via(
        &self,
        transport: &SwarmTransport,
    ) -> Result<NatsSubscription, NatsError> {
        if self.subject.is_empty() {
            return Err(NatsError::Protocol(
                "multi-subject subscription: recreate it via its original constructor".into(),
            ));
        }
        transport.subscribe_with_queue(&self.subject, self.queue_group.as_deref())
    }

    /// Record that a frame of any kind just arrived: the connection is alive,
    /// so the idle clock resets and any outstanding liveness probe is answered.
    fn mark_frame(&mut self) {
        self.last_frame = Instant::now();
        self.probe_sent = false;
    }

    /// Write a raw control frame (PING/PONG) on a clone of the subscription
    /// socket. Best-effort: a failed write on a dying socket just means the
    /// liveness deadline will fire instead.
    fn send_control(&self, bytes: &[u8]) {
        if let Ok(mut s) = self.reader.get_ref().try_clone() {
            let _ = s.write_all(bytes);
            let _ = s.flush();
        }
    }

    /// Poll for the next event, distinguishing timeout from connection
    /// death. Server PINGs are answered transparently; `-ERR` lines are
    /// logged (authorization errors close the subscription).
    ///
    /// Liveness (#500): every frame refreshes the idle clock. When a read
    /// times out we consult `liveness_action` — after `ping_idle` of silence
    /// we send our own PING to elicit a PONG, and after `liveness_timeout` of
    /// silence with no frame at all we report `Closed` so the caller
    /// reconnects/exits instead of hanging deaf on a silently-dead socket.
    /// Round-trip a PING and fail if the broker refused this subscription
    /// (#562).
    ///
    /// PING is ordered behind the SUB, so once PONG comes back any refusal of
    /// the SUB has already been delivered. MSG frames that raced ahead are
    /// stashed in `pending`, never dropped.
    fn confirm_accepted(&mut self, authenticated: bool) -> Result<(), NatsError> {
        self.send_control(b"PING\r\n");
        for _ in 0..16 {
            match read_frame(&mut self.reader) {
                Ok(ReadOutcome::Frame(Frame::Pong)) => {
                    self.mark_frame();
                    return Ok(());
                }
                Ok(ReadOutcome::Frame(Frame::Msg { subject, reply_to, payload, .. })) => {
                    self.mark_frame();
                    self.pending.push_back(NatsMessage { subject, payload, reply_to });
                }
                Ok(ReadOutcome::Frame(Frame::Ping)) => {
                    self.mark_frame();
                    self.send_control(b"PONG\r\n");
                }
                Ok(ReadOutcome::Frame(Frame::ServerErr(m))) => {
                    self.mark_frame();
                    if is_permissions_error(&m) {
                        // Multi-subject subscriptions carry an empty
                        // `self.subject`, so take the name the server itself
                        // reported — otherwise the error names nothing.
                        let subject = if self.subject.is_empty() {
                            subject_from_permissions_error(&m)
                                .unwrap_or_else(|| "<multi-subject>".to_string())
                        } else {
                            self.subject.clone()
                        };
                        // #1101: remember it for the process, say so once.
                        if subject != "<multi-subject>" {
                            learn_subscribe_refusal(self.explicit_creds.as_ref(), &subject, &m);
                        }
                        return Err(permissions_error(
                            "subscribe",
                            &subject,
                            &m,
                            authenticated,
                        ));
                    }
                    if is_auth_error(&m) {
                        return Err(NatsError::Disconnected(m));
                    }
                    eprintln!("[nats] server error: {m}");
                }
                Ok(ReadOutcome::Frame(_)) => {
                    self.mark_frame();
                }
                // Silence is not evidence of refusal — the SUB is already on
                // the wire, so a slow broker must not fail the subscription.
                Ok(ReadOutcome::TimedOut) => return Ok(()),
                Ok(ReadOutcome::Closed) => {
                    return Err(NatsError::Disconnected(
                        "connection closed awaiting subscribe confirmation".to_string(),
                    ))
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Subjects this multi-subject subscription asked for and the broker
    /// refused (#562). Empty on a healthy subscription.
    pub fn denied_subjects(&self) -> &[String] {
        &self.denied
    }

    /// Non-fatal variant of [`Self::confirm_accepted`] for multi-subject
    /// subscriptions: records each refusal and warns, but keeps the
    /// subscription so the subjects that WERE accepted keep flowing.
    fn collect_denials(&mut self, authenticated: bool) {
        if let Err(e) = self.confirm_accepted(authenticated) {
            // confirm_accepted stops at the first refusal; capture it, warn
            // loudly, and carry on with whatever the broker did accept.
            let msg = e.to_string();
            eprintln!("[nats] WARNING: {msg}");
            self.denied.push(msg);
        }
    }

    pub fn next_event(&mut self) -> SubEvent {
        // Anything the acceptance round-trip already pulled off the socket is
        // real traffic and outranks a fresh read (#562).
        if let Some(msg) = self.pending.pop_front() {
            return SubEvent::Msg(msg);
        }
        loop {
            match read_frame(&mut self.reader) {
                Ok(ReadOutcome::Frame(Frame::Msg { subject, reply_to, payload, .. })) => {
                    self.mark_frame();
                    return SubEvent::Msg(NatsMessage { subject, payload, reply_to });
                }
                Ok(ReadOutcome::Frame(Frame::Ping)) => {
                    self.mark_frame();
                    self.send_control(b"PONG\r\n");
                }
                Ok(ReadOutcome::Frame(Frame::ServerErr(m))) => {
                    self.mark_frame();
                    // #1101: a subscription refusal that arrives after the
                    // acceptance round-trip (a slow broker, or a subject of a
                    // multi-subject bundle) is remembered for the process and
                    // printed once, like one seen during confirmation.
                    if is_permissions_error(&m) && m.contains("Subscription") {
                        if let Some(subject) = subject_from_permissions_error(&m) {
                            learn_subscribe_refusal(self.explicit_creds.as_ref(), &subject, &m);
                            continue;
                        }
                    }
                    eprintln!("[nats] server error: {m}");
                    if is_auth_error(&m) {
                        return SubEvent::Closed;
                    }
                }
                // Pong (answering our probe), +OK, INFO: liveness refreshed,
                // nothing else to do — keep polling.
                Ok(ReadOutcome::Frame(_)) => {
                    self.mark_frame();
                    continue;
                }
                Ok(ReadOutcome::TimedOut) => {
                    match liveness_action(
                        self.last_frame.elapsed(),
                        self.probe_sent,
                        self.ping_idle,
                        self.liveness_timeout,
                    ) {
                        LivenessAction::Poll => return SubEvent::Timeout,
                        LivenessAction::Ping => {
                            self.send_control(b"PING\r\n");
                            self.probe_sent = true;
                            return SubEvent::Timeout;
                        }
                        LivenessAction::Dead => {
                            eprintln!(
                                "[nats] subscription {} silent for {:?} (no frame, no PONG) — treating as closed (#500)",
                                self.sid,
                                self.last_frame.elapsed()
                            );
                            return SubEvent::Closed;
                        }
                    }
                }
                Ok(ReadOutcome::Closed) => return SubEvent::Closed,
                Err(e) => {
                    eprintln!("[nats] subscription protocol error: {e}");
                    return SubEvent::Closed;
                }
            }
        }
    }

    /// Block until the next message arrives. Returns None on read timeout
    /// AND on connection close — callers that need to tell those apart
    /// (e.g. serve loops that must not spin on a dead socket) should use
    /// `next_event` instead.
    pub fn next_message(&mut self) -> Option<NatsMessage> {
        match self.next_event() {
            SubEvent::Msg(m) => Some(m),
            SubEvent::Timeout | SubEvent::Closed => None,
        }
    }

    /// Set read timeout for the subscription stream.
    ///
    /// NOTE: the timeout is a property of the underlying socket, which is
    /// shared with the SwarmTransport that created this subscription — fine
    /// under the one-subscription-per-connection model.
    ///
    /// The requested timeout is clamped to at most `SUB_POLL_MAX`, and `None`
    /// (previously an infinite block) becomes `SUB_POLL_MAX`. This guarantees
    /// the read wakes periodically so the liveness check in `next_event` can
    /// run even when a caller asked to block indefinitely (#500). Callers all
    /// loop on `SubEvent::Timeout`, so the extra wakeups are transparent.
    pub fn set_timeout(&self, timeout: Option<Duration>) -> Result<(), NatsError> {
        let effective = match timeout {
            Some(t) => t.min(SUB_POLL_MAX),
            None => SUB_POLL_MAX,
        };
        self.reader.get_ref().set_read_timeout(Some(effective))?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // ---- #960: one identity, several instances ----

    fn inst_rec(agent: &str, inst: Option<&str>, host: &str, age_s: i64, coh: f64) -> serde_json::Value {
        let ts = (Utc::now() - chrono::Duration::seconds(age_s)).to_rfc3339();
        let mut v = serde_json::json!({
            "agent_id": agent, "host": host, "last_seen": ts, "coherence": coh,
        });
        if let Some(i) = inst {
            v["instance_id"] = serde_json::json!(i);
        }
        v
    }

    fn left(agent: &str, inst: Option<&str>) -> serde_json::Value {
        let mut v = serde_json::json!({
            "agent_id": agent, "status": "left", "last_seen": Utc::now().to_rfc3339(),
        });
        if let Some(i) = inst {
            v["instance_id"] = serde_json::json!(i);
        }
        v
    }

    #[test]
    fn presence_subject_is_legacy_without_instance_and_tokenised_with() {
        assert_eq!(presence_subject("kannaka", None), "KANNAKA.presence.kannaka");
        assert_eq!(presence_subject("kannaka", Some("  ")), "KANNAKA.presence.kannaka");
        assert_eq!(presence_subject("kannaka", Some("o3.a b")), "KANNAKA.presence.kannaka.o3_a_b");
    }

    #[test]
    fn instance_ids_that_would_need_rewriting_are_refused() {
        // "o3.a b" and "o3_a_b" map to the same subject token; only the second
        // may be used, so two instances can never share a subject.
        assert!(is_valid_instance_id("o3_a_b"));
        assert!(is_valid_instance_id("oracle-1"));
        assert!(!is_valid_instance_id("o3.a b"));
        assert!(!is_valid_instance_id("o3>"));
        assert!(!is_valid_instance_id(""));
    }

    #[test]
    fn two_instances_aggregate_under_one_identity() {
        let recs = vec![
            inst_rec("kannaka", Some("o1"), "oracle1", 5, 0.6),
            inst_rec("kannaka", Some("o3"), "oracle3", 10, 0.8),
        ];
        let r = aggregate_presence(&recs, Utc::now());
        assert_eq!(r.len(), 1);
        assert!(r[0].present);
        assert_eq!(r[0].live_instances, 2);
        assert_eq!(r[0].instances[0].host.as_deref(), Some("oracle1"));
        assert_eq!(r[0].instances[1].instance_id, "o3");
        assert!((r[0].coherence.unwrap() - 0.7).abs() < 1e-9);
    }

    #[test]
    fn one_instance_leaving_keeps_identity_present() {
        let recs = vec![
            inst_rec("kannaka", Some("o1"), "oracle1", 5, 0.6),
            left("kannaka", Some("o3")),
        ];
        let r = aggregate_presence(&recs, Utc::now());
        assert!(r[0].present);
        assert_eq!(r[0].live_instances, 1);
        // Coherence is the survivor's alone, not diluted by the departed one.
        assert!((r[0].coherence.unwrap() - 0.6).abs() < 1e-9);
    }

    #[test]
    fn both_instances_leaving_makes_identity_absent() {
        let recs = vec![left("kannaka", Some("o1")), left("kannaka", Some("o3"))];
        let r = aggregate_presence(&recs, Utc::now());
        assert!(!r[0].present);
        assert_eq!(r[0].live_instances, 0);
        assert_eq!(r[0].coherence, None);
    }

    #[test]
    fn stale_instance_does_not_count_as_present() {
        let recs = vec![
            inst_rec("kannaka", Some("o1"), "oracle1", 5, 0.5),
            inst_rec("kannaka", Some("o3"), "oracle3", PRESENCE_LIVE_WINDOW_SECS + 60, 0.9),
        ];
        let r = aggregate_presence(&recs, Utc::now());
        assert_eq!(r[0].live_instances, 1);
        assert!((r[0].coherence.unwrap() - 0.5).abs() < 1e-9);
    }

    #[test]
    fn legacy_record_without_instance_id_reads_as_single_instance() {
        let recs = vec![
            serde_json::json!({"agent_id": "old", "last_seen": Utc::now().to_rfc3339()}),
            inst_rec("other", None, "h", 1, 0.4),
        ];
        let r = aggregate_presence(&recs, Utc::now());
        assert_eq!(r.len(), 2);
        assert!(r.iter().all(|i| i.present && i.live_instances == 1 && i.instances[0].instance_id.is_empty()));
        assert_eq!(r[0].coherence, None);
    }

    /// The recall event: its subject sits under the memory stream's
    /// `KANNAKA.events.memory.>` capture, it carries the ids in rank order
    /// with their scores, and it never carries the query or any content.
    #[test]
    fn memory_recall_event_names_ids_and_never_the_query() {
        let a = uuid::Uuid::new_v4();
        let b = uuid::Uuid::new_v4();
        let ids = [a, b];
        let sims = [0.81f32, 0.64];
        let hash = "ab".repeat(32);
        let ev = EventPayload::MemoryRecall {
            agent_id: "kannaka-prime",
            memory_ids: &ids,
            similarities: &sims,
            top_k: 8,
            query_sha256: &hash,
            via: "daemon",
        };
        assert_eq!(ev.subject(), "KANNAKA.events.memory.kannaka-prime.recall");
        let p = ev.payload_json();
        assert_eq!(p["schema_version"], serde_json::json!("1.0"));
        assert!(p["ts"].as_i64().is_some_and(|t| t > 1_600_000_000_000));
        assert_eq!(p["memory_ids"][0], serde_json::json!(a));
        assert_eq!(p["memory_ids"][1], serde_json::json!(b));
        assert_eq!(p["similarities"].as_array().map(|v| v.len()), Some(2));
        assert_eq!(p["top_k"], serde_json::json!(8));
        assert_eq!(p["via"], serde_json::json!("daemon"));
        for private in ["query", "content", "results"] {
            assert!(p.get(private).is_none(), "recall event must not carry {private}");
        }
    }

    /// #701: the canonical envelope must stamp `schema_version` as the
    /// string "1.0" and `ts` as a unix-ms NUMBER — value AND type. An
    /// RFC3339 `timestamp` on the payload is promoted to numeric `ts`,
    /// not mirrored as a string.
    #[test]
    fn add_envelope_emits_contract_types() {
        let mut fresh = serde_json::json!({ "agent_id": "a" });
        add_envelope(&mut fresh);
        assert_eq!(fresh["schema_version"], serde_json::json!("1.0"));
        let ts = fresh["ts"].as_i64().expect("ts must be a NUMBER (unix-ms)");
        assert!(ts > 1_600_000_000_000, "ts must be unix-ms, got {ts}");

        let mut with_timestamp =
            serde_json::json!({ "timestamp": "2026-08-02T10:00:00Z" });
        add_envelope(&mut with_timestamp);
        assert_eq!(
            with_timestamp["ts"].as_i64(),
            Some(1_785_664_800_000),
            "an RFC3339 timestamp field must promote to numeric unix-ms ts"
        );

        // Idempotent: existing envelope fields are never clobbered.
        let mut pinned = serde_json::json!({ "schema_version": "1.0", "ts": 42 });
        add_envelope(&mut pinned);
        assert_eq!(pinned["ts"].as_i64(), Some(42));
    }

    /// #703: an exemplar payload, run through the same `add_envelope` that
    /// `publish_exemplar` applies, must carry every key the amended contract
    /// (consciousness-core docs/nats-contract.yaml) requires — with the
    /// contract's TYPES, not just the names. `centroid` is deliberately
    /// absent: the contract moved it to optional, because HRM encodings are
    /// per-agent and an absorbing node re-encodes the exemplar's CONTENT
    /// into its own wave space — a foreign centroid was never usable.
    #[test]
    fn exemplar_payload_meets_the_amended_contract() {
        // The real builder (handlers/swarm.rs publishes exactly this).
        let cluster: crate::observe::ClusterInfo = serde_json::from_value(serde_json::json!({
            "size": 3, "order_parameter": 0.9, "theme": "five words of a memory",
            "mean_amplitude": 0.42, "cluster_id": 7,
            "exemplar_content": "distilled cluster exemplar",
        }))
        .expect("cluster");
        let mut payload = crate::exemplar_wire::exemplar_payload(
            "test-agent",
            &cluster,
            &chrono::Utc::now().to_rfc3339(),
        );
        add_envelope(&mut payload);

        // The contract's four required keys, value AND type.
        assert_eq!(payload["schema_version"], serde_json::json!("1.0"));
        assert!(
            payload["ts"].as_i64().is_some_and(|t| t > 1_600_000_000_000),
            "ts must be numeric unix-ms"
        );
        assert!(payload["agent_id"].is_string());
        assert!(
            payload["cluster_id"].as_u64().is_some(),
            "cluster_id must be an integer"
        );
    }

    /// #705 residual: dream lifecycle payloads must carry the report fields
    /// at the TOP level (the contract requires memories_strengthened /
    /// memories_faded on queen.event.dream.end) — not nested in `details`.
    #[test]
    fn dream_lifecycle_flattens_report_details() {
        // Mirror publish_dream_lifecycle's payload construction.
        let details =
            serde_json::json!({ "memories_strengthened": 7, "memories_faded": 2 });
        let mut payload = serde_json::json!({
            "agent_id": "test-agent",
            "timestamp": chrono::Utc::now().to_rfc3339(),
        });
        if let Some(obj) = payload.as_object_mut() {
            for (k, v) in details.as_object().unwrap() {
                obj.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
        assert_eq!(payload["memories_strengthened"].as_i64(), Some(7));
        assert_eq!(payload["memories_faded"].as_i64(), Some(2));
        assert!(payload.get("details").is_none());
    }

    /// #590: presence retraction must hide the departed agent WITHOUT hiding
    /// anyone else — in particular every record written before this change,
    /// which carries no `status` field at all.
    #[test]
    fn presence_filter_drops_only_explicit_left_records() {
        let legacy = serde_json::json!({ "agent_id": "old-node" });
        let active = serde_json::json!({ "agent_id": "live-node", "status": "active" });
        let left = serde_json::json!({ "agent_id": "gone-node", "status": "left" });
        let odd = serde_json::json!({ "agent_id": "weird-node", "status": 7 });

        // The whole existing swarm predates the `status` field. If this ever
        // flips, shipping the filter blanks `swarm peers` for everyone.
        assert!(
            is_active_presence(&legacy),
            "a pre-#590 record with no status field must read as LIVE"
        );
        assert!(is_active_presence(&active));
        assert!(
            !is_active_presence(&left),
            "an explicit tombstone must be filtered out"
        );
        assert!(
            is_active_presence(&odd),
            "a non-string status is not a retraction — fail open, never hide a live peer"
        );
    }

    /// The tombstone this writes must be the thing the filter catches. Pins the
    /// two halves together so a later rename of the sentinel can't silently
    /// resurrect ghosts.
    #[test]
    fn presence_left_payload_is_filtered_by_the_reader() {
        let mut payload = serde_json::json!({
            "agent_id": "gone-node",
            "status": "left",
            "last_seen": "2026-07-27T00:00:00Z",
        });
        add_envelope(&mut payload);
        assert!(
            !is_active_presence(&payload),
            "publish_presence_left's payload shape must be filtered by get_presence"
        );
        // Envelope still applied, so the tombstone is contract-valid on the wire.
        assert_eq!(payload.get("schema_version").and_then(|v| v.as_str()), Some("1.0"));
    }

    /// #562: a permissions violation must NOT read as an auth failure. The two
    /// have opposite consequences — auth kills the connection, permissions
    /// leaves it fully usable for every other subject — so conflating them
    /// would tear down a working swarm connection over one denied subject.
    #[test]
    fn permissions_violation_is_not_an_auth_error() {
        let perms = "Permissions Violation for Subscription to \"KANNAKA.ask.broadcast\"";
        assert!(is_permissions_error(perms));
        assert!(
            !is_auth_error(perms),
            "a per-subject ACL refusal must not be treated as a dead connection"
        );

        let authz = "Authorization Violation";
        assert!(is_auth_error(authz));
        assert!(
            !is_permissions_error(authz),
            "a dead-connection auth failure must not be downgraded to a per-subject refusal"
        );
    }

    /// An anonymous connection must NOT ask the broker to create a stream.
    ///
    /// It is denied by construction (ADR-0042 closed anon's control lane), so
    /// the request cannot succeed — it only emits a "Permissions Violation for
    /// Publish to $JS.API.STREAM.CREATE.QUEEN_PHASES" on the server, once per
    /// connection. Across the live swarm that was ~113 denials a minute with
    /// 79 in 83 anon (2026-08-23), which is what buried /var/log/messages.
    /// Anon learns what it actually needs from `stream_readable` instead.
    ///
    /// This pins the POLICY, so re-introducing an unconditional
    /// "always ensure the stream" fails here rather than quietly on a broker.
    #[test]
    fn anonymous_connections_do_not_attempt_stream_create() {
        assert!(
            !should_attempt_stream_create(false),
            "an anonymous connection must not issue a create it cannot possibly be granted"
        );
        assert!(
            should_attempt_stream_create(true),
            "an authenticated identity must still create/update the stream — that is what \
             provisions a fresh cluster, syncs stream config, and proves jetstream_writable"
        );
    }

    /// #928: the presence notice is a warning ONLY when the stream is
    /// genuinely absent. A refused create on an existing stream is the
    /// normal state of every anonymous node on a running swarm, and those
    /// nodes DO appear in `swarm peers` (as unverified).
    #[test]
    fn presence_notice_warns_only_when_the_stream_is_absent() {
        let absent = presence_stream_notice("no JetStream reply for stream create", false, false);
        assert!(absent.contains("WARNING"), "{absent}");
        assert!(absent.contains("will NOT appear"), "{absent}");
        assert!(absent.contains("no JetStream reply"), "must carry the create error: {absent}");

        let anon = presence_stream_notice("permissions", true, false);
        assert!(!anon.contains("WARNING"), "{anon}");
        assert!(!anon.contains("NOT appear"), "{anon}");
        assert!(anon.contains("presence stream present (read-only identity)"), "{anon}");
        assert!(anon.contains("listed by other hosts"), "{anon}");
        assert!(anon.contains("(unverified)"), "anonymous membership is named: {anon}");

        let creds = presence_stream_notice("permissions", true, true);
        assert!(creds.contains("listed by other hosts"), "{creds}");
        assert!(!creds.contains("unverified"), "a credentialed read-only identity is not anonymous: {creds}");
    }

    /// #933: the presence create is gated on "the broker is known to refuse
    /// it", not on "we have no credentials". The production swarm keeps its
    /// silence (anon + stream already there = no attempt), and an open broker
    /// can still be bootstrapped by an unauthenticated client.
    #[test]
    fn presence_create_is_attempted_until_the_broker_refuses_it() {
        // Production: anonymous, KANNAKA_PRESENCE already exists. No attempt,
        // so no Permissions Violation on the broker — what #928 bought.
        assert!(
            !should_attempt_presence_create(false, false, false),
            "an anon node on a running swarm must not re-issue the doomed create"
        );
        // Open broker / fresh swarm: anonymous and the stream is absent.
        assert!(
            should_attempt_presence_create(false, false, true),
            "an absent stream on an open bus must still be bootstrapped"
        );
        // Once refused on this connection, never again — whoever we are.
        assert!(!should_attempt_presence_create(false, true, true));
        assert!(!should_attempt_presence_create(true, true, false));
        // Authenticated identities are unchanged: always attempt.
        assert!(should_attempt_presence_create(true, false, false));
        assert!(should_attempt_presence_create(true, false, true));
    }

    /// Only a refusal that names the create subject counts. A denial of some
    /// other subject leaves the create path alone, and a non-permissions
    /// error is not a refusal at all.
    #[test]
    fn only_a_stream_create_denial_closes_the_create_path() {
        assert!(names_denied_stream_create(
            "Permissions Violation for Publish to \"$JS.API.STREAM.CREATE.KANNAKA_PRESENCE\""
        ));
        assert!(!names_denied_stream_create(
            "Permissions Violation for Subscription to \"KANNAKA.ask.*\""
        ));
        assert!(!names_denied_stream_create("Authorization Violation"));
        assert!(!names_denied_stream_create("Unknown Protocol Operation"));
    }

    /// #943: the reply subject is caller-controlled input reaching a privileged
    /// publisher. #941 checked it in the `ask` handler; `recall` and `neighbors`
    /// reply to the same caller-supplied field and never did — `is_valid_reply_inbox`
    /// had ONE production caller. The check belongs at the chokepoint.
    ///
    /// Driven through `reply()` against a fake broker, so it proves the transport
    /// refuses, not that a predicate returns false.
    /// #1125: `publish_memory_event` must not PING the shared socket. `swarm
    /// serve` calls it on a transport whose recall subscription is open, and
    /// `ping()` drops every frame that is not a PONG. The fake broker counts
    /// PINGs per connection; the main connection's only one is the handshake.
    #[test]
    fn publish_memory_event_does_not_ping_the_shared_connection() {
        use std::sync::{Arc, Mutex};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let pings: Arc<Mutex<Vec<usize>>> = Arc::new(Mutex::new(Vec::new()));
        let counts = pings.clone();
        std::thread::spawn(move || {
            for idx in 0..2 {
                let Ok((mut sock, _)) = listener.accept() else { return };
                counts.lock().unwrap().push(0);
                let counts = counts.clone();
                std::thread::spawn(move || {
                    let _ = sock.write_all(b"INFO {\"server_id\":\"fake\",\"proto\":1,\"max_payload\":1048576}\r\n");
                    let mut reader = BufReader::new(sock.try_clone().expect("clone"));
                    let mut line = String::new();
                    loop {
                        line.clear();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 { return; }
                        if line.starts_with("PING") {
                            counts.lock().unwrap()[idx] += 1;
                            let _ = sock.write_all(b"PONG\r\n");
                        } else if line.starts_with("CONNECT") || line.starts_with("PUB") {
                            let _ = sock.write_all(b"+OK\r\n");
                        }
                        let _ = sock.flush();
                    }
                });
            }
        });
        let transport = SwarmTransport::connect(&format!("nats://{addr}")).expect("handshake");
        let handshake_pings = pings.lock().unwrap()[0];
        assert!(handshake_pings >= 1, "control: the handshake itself pings");

        let _ = transport.publish_memory_event("KANNAKA.memory.issue1125", b"{}");
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert_eq!(
            pings.lock().unwrap()[0],
            handshake_pings,
            "publish_memory_event sent a live PING on the shared connection"
        );
        drop(transport);
    }

    #[test]
    fn reply_refuses_a_subject_that_is_not_an_inbox() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let broker = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let _ = sock.write_all(b"INFO {\"server_id\":\"fake\",\"proto\":1,\"max_payload\":1048576}
");
            let _ = sock.flush();
            let mut reader = BufReader::new(sock.try_clone().expect("clone"));
            let mut line = String::new();
            for _ in 0..4 {
                line.clear();
                if reader.read_line(&mut line).unwrap_or(0) == 0 { return; }
                if line.starts_with("PING") {
                    let _ = sock.write_all(b"PONG
");
                    let _ = sock.flush();
                    break;
                }
            }
            // Keep draining: a broker that stops reading desyncs the client on
            // its next write, and the control arm below would then fail for a
            // reason that has nothing to do with the guard under test.
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap_or(0) == 0 { return; }
            }
        });
        let transport = SwarmTransport::connect(&format!("nats://{addr}")).expect("handshake");

        // Control: a real inbox is accepted, or the refusals below prove nothing.
        // Control: a real inbox must be ACCEPTED, or the refusals below would
        // pass even if reply() refused everything.
        assert!(
            transport.reply("_INBOX.t.1.abc.99", b"ok").is_ok(),
            "control failed: a legitimate _INBOX reply was refused"
        );

        for bad in [
            "KANNAKA.work.steal",      // a subject anon is explicitly denied
            "$JS.API.STREAM.DELETE.X", // JetStream admin
            "_INBOX.",                 // prefix with no inbox
            "_INBOX.a b",              // whitespace
            "_INBOX.>",                // wildcard: every inbox at once
        ] {
            let err = transport.reply(bad, b"x").expect_err("must refuse");
            assert!(
                err.to_string().contains("non-inbox subject"),
                "refused for the wrong reason on {bad}: {err}"
            );
        }
        drop(transport);
        drop(broker);
    }
    /// #969 follow-up: the refusal must outlive the CONNECTION, not just the
    /// call. `swarm serve` opens four independent transports, each with its own
    /// `Conn` and its own fresh per-connection flag — so the guard shipped in
    /// #996 had no repeats to suppress and O1 still paid four doomed creates and
    /// four JS_API_TIMEOUT stalls per start, measured unchanged after the roll.
    ///
    /// The broker judges the identity, not the socket, so one refusal answers
    /// for every connection this process opens.
    #[test]
    fn a_refusal_on_one_connection_silences_creates_on_the_next() {
        static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset_stream_create_denied_for_test();

        // A fresh connection, never refused, must still try.
        assert!(
            should_issue_stream_create(false),
            "control failed: an unrefused connection must attempt the create, or the assertion below proves nothing"
        );

        // The broker refuses once, on some other connection.
        note_stream_create_denied();
        assert!(
            !should_issue_stream_create(false),
            "a connection with a clean per-conn flag still issued a create after this process was refused"
        );

        reset_stream_create_denied_for_test();
        assert!(should_issue_stream_create(false), "the test-only reset must restore the default");
    }

    /// #1101: a subscription the broker refused is remembered for the process,
    /// per identity, and reported exactly once.
    #[test]
    fn a_refused_subscription_is_remembered_once_per_identity() {
        static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset_subscribe_refusals_for_test();
        let subj = "KANNAKA.t1101.registry.>";
        let scoped = Some(("flaukowski".to_string(), "pw".to_string()));

        assert!(!subscribe_refused_earlier(None, subj), "control: a fresh process has refused nothing");
        assert!(note_subscribe_refused(None, subj), "the first refusal is the one recorded");
        assert!(!note_subscribe_refused(None, subj), "a repeat records nothing, so it prints nothing");
        assert!(subscribe_refused_earlier(None, subj));
        // The broker judges the identity: a refusal under one user says nothing
        // about another user in the same process (the hive bridge case, #1071).
        assert!(!subscribe_refused_earlier(scoped.as_ref(), subj));
        assert!(!subscribe_refused_earlier(None, "KANNAKA.t1101.other"));
        reset_subscribe_refusals_for_test();
        assert!(!subscribe_refused_earlier(None, subj), "the test-only reset must restore the default");
    }

    /// #1101: the one question a retry loop asks of an error.
    #[test]
    fn is_subscribe_refusal_covers_the_fresh_refusal_and_its_repeat_and_nothing_else() {
        let fresh = permissions_error(
            "subscribe",
            "KANNAKA.>",
            "Permissions Violation for Subscription to \"KANNAKA.>\"",
            true,
        );
        assert!(fresh.is_subscribe_refusal(), "{fresh}");
        assert!(NatsError::SubscribeDeniedAgain("KANNAKA.>".into()).is_subscribe_refusal());
        // A publish refusal, a connect failure and a plain protocol error are
        // all worth retrying or reporting as what they are — not dropping.
        assert!(!permissions_error("publish", "KANNAKA.>", "Permissions Violation for Publish to \"KANNAKA.>\"", true)
            .is_subscribe_refusal());
        assert!(!NatsError::Connect("refused".into()).is_subscribe_refusal());
        assert!(!NatsError::Protocol("bad frame".into()).is_subscribe_refusal());
        assert!(!NatsError::DeniedAgain("KANNAKA.>".into()).is_subscribe_refusal());
    }

    /// #1101: the join/listen bundle always SUBs `QUEEN.phase.*` first (its sid
    /// is the subscription's), and the memory subjects only when asked.
    #[test]
    fn phases_bundle_subjects_are_fixed_and_phase_first() {
        assert_eq!(phases_bundle_subjects(false), vec!["QUEEN.phase.*", "QUEEN.announce"]);
        let full = phases_bundle_subjects(true);
        assert_eq!(full[0], "QUEEN.phase.*");
        assert!(full.contains(&"KANNAKA.memory.new") && full.contains(&"KANNAKA.dreams"));
        assert!(full.contains(&crate::beacon::BEACON_SUBJECT));
    }

    /// #1101, on the wire: a broker refuses a subject once; the second subscribe
    /// to the same subject never reaches the wire, a different subject still
    /// does, and the caller can tell the refusal from a transient failure.
    #[test]
    fn a_refused_subscribe_is_not_put_on_the_wire_again_in_this_process() {
        static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset_subscribe_refusals_for_test();
        const REFUSED: &str = "KANNAKA.t1101.wire.>";
        const ALLOWED: &str = "KANNAKA.t1101.wire.allowed";

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let subs_seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&subs_seen);
        let broker = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let _ = sock.write_all(b"INFO {\"server_id\":\"fake\",\"proto\":1,\"max_payload\":1048576}\r\n");
            let _ = sock.flush();
            let mut reader = BufReader::new(sock.try_clone().expect("clone"));
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                if line.starts_with("SUB ") {
                    let subject = line.split_whitespace().nth(1).unwrap_or("").to_string();
                    seen.lock().unwrap().push(subject.clone());
                    if subject == REFUSED {
                        let _ = sock.write_all(
                            format!("-ERR 'Permissions Violation for Subscription to \"{subject}\"'\r\n").as_bytes(),
                        );
                        let _ = sock.flush();
                    }
                } else if line.starts_with("PING") {
                    let _ = sock.write_all(b"PONG\r\n");
                    let _ = sock.flush();
                }
            }
        });
        let transport = SwarmTransport::connect(&format!("nats://{addr}")).expect("handshake");

        // Control: an allowed subject subscribes, or the refusals below prove nothing.
        let ok = transport.subscribe(ALLOWED);
        assert!(
            ok.is_ok(),
            "control failed: an allowed subject was refused: {}",
            ok.as_ref().err().map(|e| e.to_string()).unwrap_or_default()
        );
        drop(ok);

        // First ask: refused by the broker, reported as a refusal.
        let first = transport.subscribe(REFUSED).err().expect("the broker refused this subject");
        assert!(first.is_subscribe_refusal(), "a fresh refusal must read as one: {first}");
        assert!(matches!(first, NatsError::Protocol(_)), "the first refusal carries the broker's words");
        let subs_after_first = subs_seen.lock().unwrap().iter().filter(|s| *s == REFUSED).count();
        assert_eq!(subs_after_first, 1, "the first SUB did reach the wire");

        // Second ask, same process: refused locally, nothing on the wire.
        let again = transport.subscribe(REFUSED).err().expect("remembered refusal");
        assert!(matches!(again, NatsError::SubscribeDeniedAgain(ref s) if s == REFUSED), "got {again}");
        assert!(again.is_subscribe_refusal());
        let subs_after_second = subs_seen.lock().unwrap().iter().filter(|s| *s == REFUSED).count();
        assert_eq!(subs_after_second, 1, "the second SUB must NOT reach the wire (the storm was this line)");

        // Other subjects are unaffected: the refusal is per subject, not per connection.
        let other = transport.subscribe("KANNAKA.t1101.wire.other");
        assert!(
            other.is_ok(),
            "an unrelated subject must still subscribe: {}",
            other.as_ref().err().map(|e| e.to_string()).unwrap_or_default()
        );

        // The bundle skips the remembered subject too — proven on the pure
        // helper, since the bundle's subjects are fixed by the protocol.
        assert!(subscribe_refused_earlier(None, REFUSED));
        reset_subscribe_refusals_for_test();
        drop(transport);
        drop(broker);
    }
    /// NATS subject match for a stream filter: `*` is one token, `>` the rest.
    fn nats_subject_matches(filter: &str, subject: &str) -> bool {
        let (f, s): (Vec<&str>, Vec<&str>) = (filter.split('.').collect(), subject.split('.').collect());
        for (i, tok) in f.iter().enumerate() {
            match *tok {
                ">" => return s.len() > i,
                "*" if i < s.len() => continue,
                t if i < s.len() && s[i] == t => continue,
                _ => return false,
            }
        }
        f.len() == s.len()
    }

    /// The QUEEN_EVENTS stream must capture the subjects `announce_event`
    /// actually publishes on. Through 0.16.15 it captured only uppercase
    /// `QUEEN.event.>` while events went to lowercase `queen.event.*`, so the
    /// stream stored nothing.
    #[test]
    fn the_events_stream_captures_what_announce_event_publishes() {
        assert!(nats_subject_matches("a.>", "a.b.c") && !nats_subject_matches("A.>", "a.b"));
        let cfg = events_stream_config();
        let subjects: Vec<&str> = cfg["subjects"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        for t in ["join", "leave", "dream.start", "dream.end", "memory.shared"] {
            let subject = event_subject(t);
            assert!(
                subjects.iter().any(|f| nats_subject_matches(f, &subject)),
                "{subject} is published but no QUEEN_EVENTS subject captures it: {subjects:?}"
            );
        }
        assert!(subjects.contains(&"QUEEN.event.>"), "older publishers on the uppercase subject stay captured");
    }

    /// #1104, pure: the refusal file round-trips, expires, keys by identity and
    /// broker, and never panics on junk.
    #[test]
    fn a_written_down_refusal_is_read_back_until_it_expires() {
        let dir = std::env::temp_dir().join(format!("km-1104-{}-{}", std::process::id(), unix_now()));
        let path = dir.join(REFUSALS_FILE_NAME);
        let key = refusal_key("nats://user:pw@170.9.238.136:4222/x", Some(&("radio".to_string(), "pw".to_string())));
        assert_eq!(key, "radio@170.9.238.136:4222", "the key is the judged user and the broker, never the password");
        assert_eq!(url_host("nats://localhost"), "localhost");
        assert_eq!(url_host("127.0.0.1:4222"), "127.0.0.1:4222");
        assert_eq!(url_host("tls://a:b@h:1?x=1"), "h:1");
        assert!(stream_create_refused_on_disk(&path, &key, 1_000, STREAM_CREATE_REFUSAL_TTL).is_none(), "no file, no refusal");
        persist_stream_create_refusal(&path, &key, 1_000);
        assert_eq!(stream_create_refused_on_disk(&path, &key, 1_000 + 3_600, STREAM_CREATE_REFUSAL_TTL), Some(1_000), "an hour later it holds");
        assert!(stream_create_refused_on_disk(&path, &key, 1_000 + STREAM_CREATE_REFUSAL_TTL.as_secs(), STREAM_CREATE_REFUSAL_TTL).is_none(), "at the TTL it is forgotten");
        assert!(stream_create_refused_on_disk(&path, "serve@170.9.238.136:4222", 1_000, STREAM_CREATE_REFUSAL_TTL).is_none(), "another identity is not judged by this one");
        assert!(stream_create_refused_on_disk(&path, "radio@other:4222", 1_000, STREAM_CREATE_REFUSAL_TTL).is_none(), "another broker is not judged by this one");
        // A second key joins the file; the first survives the read-modify-write.
        persist_stream_create_refusal(&path, "serve@170.9.238.136:4222", 2_000);
        assert_eq!(stream_create_refused_on_disk(&path, &key, 2_000, STREAM_CREATE_REFUSAL_TTL), Some(1_000));
        assert_eq!(stream_create_refused_on_disk(&path, "serve@170.9.238.136:4222", 2_000, STREAM_CREATE_REFUSAL_TTL), Some(2_000));
        // Junk in the file is "nothing recorded", and writing over it works.
        std::fs::write(&path, b"{not json").unwrap();
        assert!(stream_create_refused_on_disk(&path, &key, 1_000, STREAM_CREATE_REFUSAL_TTL).is_none());
        persist_stream_create_refusal(&path, &key, 3_000);
        assert_eq!(stream_create_refused_on_disk(&path, &key, 3_000, STREAM_CREATE_REFUSAL_TTL), Some(3_000));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #1106: publish refusals share the file without disturbing the
    /// stream-create entries, per identity, per broker, per subject.
    #[test]
    fn a_written_down_publish_refusal_is_per_subject_and_keeps_the_stream_create_entry() {
        let dir = std::env::temp_dir().join(format!("km-1106-file-{}-{}", std::process::id(), unix_now()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(REFUSALS_FILE_NAME);
        let ttl = STREAM_CREATE_REFUSAL_TTL;
        let key = "radio@170.9.238.136:4222";
        persist_stream_create_refusal(&path, key, 500);
        assert!(publish_refused_on_disk(&path, key, "KANNAKA.memory.new", 1_000, ttl).is_none(), "nothing written, nothing refused");
        persist_publish_refusal(&path, key, "KANNAKA.memory.new", 1_000);
        assert_eq!(publish_refused_on_disk(&path, key, "KANNAKA.memory.new", 1_000 + 3_600, ttl), Some(1_000));
        assert!(publish_refused_on_disk(&path, key, "KANNAKA.dreams", 1_000, ttl).is_none(), "another subject is not judged by this one");
        assert!(publish_refused_on_disk(&path, "serve@170.9.238.136:4222", "KANNAKA.memory.new", 1_000, ttl).is_none(), "another identity is not");
        assert!(publish_refused_on_disk(&path, key, "KANNAKA.memory.new", 1_000 + ttl.as_secs(), ttl).is_none(), "at the TTL it is forgotten");
        assert_eq!(stream_create_refused_on_disk(&path, key, 1_000, ttl), Some(500), "the stream-create entry survives the publish write");
        persist_publish_refusal(&path, key, "KANNAKA.dreams", 2_000);
        assert_eq!(publish_refused_on_disk(&path, key, "KANNAKA.memory.new", 2_000, ttl), Some(1_000), "a second subject keeps the first");
        persist_stream_create_refusal(&path, key, 3_000);
        assert_eq!(publish_refused_on_disk(&path, key, "KANNAKA.dreams", 3_000, ttl), Some(2_000), "and a stream-create write keeps both");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// On the wire: at `ids` the bytes a broker receives on `KANNAKA.memory.new`
    /// hold the memory's id and nothing of the memory; at `off` no PUB is sent;
    /// at `content` the memory goes as it did before.
    #[test]
    fn memory_new_at_ids_puts_no_text_on_the_wire() {
        use crate::memory_new::MemoryNewLevel;
        let _guard = REFUSALS_TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());

        // A broker that accepts everything and keeps each memory.new payload.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let pubs: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&pubs);
        std::thread::spawn(move || {
            let Ok((mut sock, _)) = listener.accept() else { return };
            let _ = sock.write_all(b"INFO {\"server_id\":\"fake\",\"proto\":1,\"max_payload\":1048576,\"auth_required\":true}\r\n");
            let _ = sock.flush();
            let mut reader = BufReader::new(sock.try_clone().expect("clone"));
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                if line.starts_with("PUB ") {
                    let subject = line.split_whitespace().nth(1).unwrap_or("").to_string();
                    let n: usize = line.split_whitespace().last().and_then(|s| s.parse().ok()).unwrap_or(0);
                    let mut payload = vec![0u8; n + 2];
                    let _ = reader.read_exact(&mut payload);
                    payload.truncate(n);
                    if subject == "KANNAKA.memory.new" {
                        seen.lock().unwrap().push(payload);
                    }
                } else if line.starts_with("PING") {
                    let _ = sock.write_all(b"PONG\r\n");
                    let _ = sock.flush();
                }
            }
        });
        let url = format!("nats://{addr}");
        let t = SwarmTransport::connect_with_creds(&url, Some(("writer".to_string(), "pw".to_string()))).expect("handshake");

        const TEXT: &str = "zq-kept-only-for-me the tide was at my collarbone";
        let mut mem = crate::memory::HyperMemory::new(vec![0.25, -0.5, 0.75], TEXT.to_string());
        mem.parents = vec!["parent-zq-1".to_string()];
        let seed = [7u8; 32];
        let sig = crate::sign_mem(
            &seed,
            crate::SIGN_AGENT_ID,
            mem.id,
            &[1u8; 16],
            1_000,
            &mem.content,
            crate::SUBJECT_MEMORY_NEW,
            crate::provenance::amp_to_q16(mem.amplitude),
            crate::PROV_TIER,
        );
        let sent = |i: usize| String::from_utf8(pubs.lock().unwrap()[i].clone()).expect("utf8 json");
        let count = || pubs.lock().unwrap().len();

        t.publish_memory_new_with_counts(MemoryNewLevel::Off, &mem, "kannaka-prime", 41, 7, Some(&sig)).expect("off is not an error");
        t.publish_memory_new_with_counts(MemoryNewLevel::Ids, &mem, "kannaka-prime", 41, 7, Some(&sig)).expect("ids is published");
        assert_eq!(count(), 1, "off sent nothing; ids sent one");
        let ids = sent(0);
        assert!(ids.contains(&mem.id.to_string()), "the id is announced: {ids}");
        for part in ["zq-kept-only-for-me", "collarbone", "parent-zq-1", "\"memory\"", "\"content\"", "\"vector\"", "\"provenance_sig\""] {
            assert!(!ids.contains(part), "{part} is on the wire at ids: {ids}");
        }
        let v: serde_json::Value = serde_json::from_str(&ids).unwrap();
        assert_eq!(v["agent_id"], serde_json::json!("kannaka-prime"));
        assert_eq!(v["memory_count"], serde_json::json!(41));
        assert_eq!(v["cluster_count"], serde_json::json!(7));
        assert_eq!(v["schema_version"], serde_json::json!("1.0"), "the envelope is still stamped");

        t.publish_memory_new_with_counts(MemoryNewLevel::Content, &mem, "kannaka-prime", 41, 7, Some(&sig)).expect("content is published");
        assert_eq!(count(), 2);
        let full: serde_json::Value = serde_json::from_str(&sent(1)).unwrap();
        assert_eq!(full["memory"]["content"], serde_json::json!(TEXT));
        assert!(full.get("provenance_sig").is_some());

        // The shim has no level of its own: it sends at the crate default.
        t.publish_memory_new(&mem, "kannaka-prime").expect("the shim publishes or not, by the default");
        let after_shim = count();
        match MemoryNewLevel::DEFAULT {
            MemoryNewLevel::Off => assert_eq!(after_shim, 2),
            MemoryNewLevel::Ids => assert!(!sent(2).contains("collarbone")),
            MemoryNewLevel::Content => assert!(sent(2).contains("collarbone")),
        }
    }

    /// #1106, on the wire: `kannaka remember` under a user that may not publish
    /// `KANNAKA.memory.new` offers it once; the next process does not; another
    /// subject and another identity still ask; the env override asks again.
    #[test]
    fn a_refused_memory_sync_publish_is_not_put_on_the_wire_by_the_next_process() {
        let _guard = REFUSALS_TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset_disk_seed_for_test();
        let dir = std::env::temp_dir().join(format!("km-1106-wire-{}-{}", std::process::id(), unix_now()));
        std::fs::create_dir_all(&dir).unwrap();
        *TEST_REFUSALS_FILE.lock().unwrap_or_else(|e| e.into_inner()) = Some(dir.join(REFUSALS_FILE_NAME));

        // A broker that refuses KANNAKA.memory.new (and $JS.API.*) with the real
        // -ERR, accepts everything else, and counts the memory.new PUBs it sees.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let pubs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&pubs);
        std::thread::spawn(move || {
            for _ in 0..6 {
                let Ok((mut sock, _)) = listener.accept() else { return };
                let _ = sock.write_all(b"INFO {\"server_id\":\"fake\",\"proto\":1,\"max_payload\":1048576,\"auth_required\":true}\r\n");
                let _ = sock.flush();
                let seen = Arc::clone(&seen);
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(sock.try_clone().expect("clone"));
                    let mut line = String::new();
                    loop {
                        line.clear();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        if line.starts_with("PUB ") {
                            let subject = line.split_whitespace().nth(1).unwrap_or("").to_string();
                            let n: usize = line.split_whitespace().last().and_then(|s| s.parse().ok()).unwrap_or(0);
                            let mut payload = vec![0u8; n + 2];
                            let _ = reader.read_exact(&mut payload);
                            if subject == "KANNAKA.memory.new" || subject == "KANNAKA.dreams" {
                                seen.lock().unwrap().push(subject.clone());
                            }
                            if subject == "KANNAKA.memory.new" || subject.starts_with("$JS.API.") {
                                let _ = sock.write_all(format!("-ERR 'Permissions Violation for Publish to \"{subject}\"'\r\n").as_bytes());
                                let _ = sock.flush();
                            }
                        } else if line.starts_with("PING") {
                            let _ = sock.write_all(b"PONG\r\n");
                            let _ = sock.flush();
                        }
                    }
                });
            }
        });
        let url = format!("nats://{addr}");
        let radio = Some(("radio".to_string(), "pw".to_string()));
        let mem_new = || pubs.lock().unwrap().iter().filter(|s| *s == "KANNAKA.memory.new").count();
        let dreams = || pubs.lock().unwrap().iter().filter(|s| *s == "KANNAKA.dreams").count();

        // Process 1: offered, refused, written down; a second offer in the same
        // process is not sent either.
        let t1 = SwarmTransport::connect_with_creds(&url, radio.clone()).expect("handshake");
        let e = t1.publish_raw_confirmed("KANNAKA.memory.new", b"{}").expect_err("the broker refuses it");
        assert!(is_publish_refusal(&e), "the first refusal is the broker's own: {e}");
        assert_eq!(mem_new(), 1);
        assert!(matches!(t1.publish_raw_confirmed("KANNAKA.memory.new", b"{}"), Err(NatsError::DeniedAgain(_))));
        assert_eq!(mem_new(), 1, "not sent twice in one process");
        let key = refusal_key(&url, radio.as_ref());
        assert!(publish_refused_on_disk(&refusals_file(), &key, "KANNAKA.memory.new", unix_now(), STREAM_CREATE_REFUSAL_TTL).is_some(), "on disk for the next process");
        drop(t1);

        // Process 2 (same identity, process state reset, file kept): not on the
        // wire; an allowed subject on the same connection still goes out.
        reset_disk_seed_for_test();
        let t2 = SwarmTransport::connect_with_creds(&url, radio.clone()).expect("handshake");
        assert!(matches!(t2.publish_raw_confirmed("KANNAKA.memory.new", b"{}"), Err(NatsError::DeniedAgain(_))));
        assert_eq!(mem_new(), 1, "the next process must NOT put memory.new on the wire (the 283 a day were this)");
        t2.publish_raw_confirmed("KANNAKA.dreams", b"{}").expect("an allowed subject is unaffected");
        assert_eq!(dreams(), 1);
        drop(t2);

        // Process 3, a different identity: the broker judges it.
        reset_disk_seed_for_test();
        let t3 = SwarmTransport::connect_with_creds(&url, Some(("serve".to_string(), "pw".to_string()))).expect("handshake");
        assert!(t3.publish_raw_confirmed("KANNAKA.memory.new", b"{}").is_err());
        assert_eq!(mem_new(), 2, "another identity is asked, not judged by radio's entry");
        drop(t3);

        // Process 4, radio again with the override: asks.
        reset_disk_seed_for_test();
        std::env::set_var(RETRY_REFUSED_ENV, "1");
        let t4 = SwarmTransport::connect_with_creds(&url, radio.clone()).expect("handshake");
        let r4 = t4.publish_raw_confirmed("KANNAKA.memory.new", b"{}");
        std::env::remove_var(RETRY_REFUSED_ENV);
        assert!(r4.is_err());
        assert_eq!(mem_new(), 3, "KANNAKA_NATS_RETRY_REFUSED=1 offers it again");
        drop(t4);

        *TEST_REFUSALS_FILE.lock().unwrap_or_else(|e| e.into_inner()) = None;
        reset_disk_seed_for_test();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #1104, on the wire: the first process is refused and writes it down; the
    /// next process (the in-process flag reset, the file kept) never puts the
    /// create on the wire; a different identity still asks; the env override
    /// asks again.
    #[test]
    fn a_refused_stream_create_is_not_put_on_the_wire_by_the_next_process() {
        let _guard = REFUSALS_TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset_stream_create_denied_for_test();
        reset_disk_seed_for_test();
        let dir = std::env::temp_dir().join(format!("km-1104-wire-{}-{}", std::process::id(), unix_now()));
        std::fs::create_dir_all(&dir).unwrap();
        *TEST_REFUSALS_FILE.lock().unwrap_or_else(|e| e.into_inner()) = Some(dir.join(REFUSALS_FILE_NAME));

        // A broker that refuses every JetStream API publish with the real -ERR
        // and counts the STREAM.CREATE lines it sees.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let creates: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&creates);
        let broker = std::thread::spawn(move || {
            for _ in 0..4 {
                let Ok((mut sock, _)) = listener.accept() else { return };
                let _ = sock.write_all(b"INFO {\"server_id\":\"fake\",\"proto\":1,\"max_payload\":1048576,\"auth_required\":true}\r\n");
                let _ = sock.flush();
                let seen = Arc::clone(&seen);
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(sock.try_clone().expect("clone"));
                    let mut line = String::new();
                    loop {
                        line.clear();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        if line.starts_with("PUB ") {
                            let subject = line.split_whitespace().nth(1).unwrap_or("").to_string();
                            let n: usize = line.split_whitespace().nth(2).and_then(|s| s.parse().ok()).unwrap_or(0);
                            let mut payload = vec![0u8; n + 2];
                            let _ = reader.read_exact(&mut payload);
                            if subject.starts_with("$JS.API.STREAM.CREATE.") {
                                seen.lock().unwrap().push(subject.clone());
                            }
                            if subject.starts_with("$JS.API.") {
                                let _ = sock.write_all(format!("-ERR 'Permissions Violation for Publish to \"{subject}\"'\r\n").as_bytes());
                                let _ = sock.flush();
                            }
                        } else if line.starts_with("PING") {
                            let _ = sock.write_all(b"PONG\r\n");
                            let _ = sock.flush();
                        }
                    }
                });
            }
        });
        let url = format!("nats://{addr}");
        let radio = Some(("radio".to_string(), "pw".to_string()));
        let count = || creates.lock().unwrap().len();

        // Process 1: refused on the wire, written down.
        let t1 = SwarmTransport::connect_with_creds(&url, radio.clone()).expect("handshake");
        assert!(!t1.jetstream_writable, "a refused identity is not a writer");
        assert_eq!(count(), 1, "the first process pays exactly one create (the process flag stops the second stream)");
        let key = refusal_key(&url, radio.as_ref());
        assert!(stream_create_refused_on_disk(&refusals_file(), &key, unix_now(), STREAM_CREATE_REFUSAL_TTL).is_some(), "the refusal is on disk for the next process");
        drop(t1);

        // Process 2 (same identity, flag reset, file kept): nothing on the wire.
        reset_stream_create_denied_for_test();
        reset_disk_seed_for_test();
        let t2 = SwarmTransport::connect_with_creds(&url, radio.clone()).expect("handshake");
        assert_eq!(count(), 1, "the next process must NOT put the create on the wire (the ~500 lines a day were this)");
        assert!(!t2.jetstream_writable);
        drop(t2);

        // Process 3, a different identity: the file says nothing about it, so it asks.
        reset_stream_create_denied_for_test();
        reset_disk_seed_for_test();
        let t3 = SwarmTransport::connect_with_creds(&url, Some(("serve".to_string(), "pw".to_string()))).expect("handshake");
        assert_eq!(count(), 2, "another identity is judged by the broker, not by radio's file entry");
        drop(t3);

        // Process 4, same identity as 1 but told to retry: asks again.
        reset_stream_create_denied_for_test();
        reset_disk_seed_for_test();
        std::env::set_var(RETRY_REFUSED_ENV, "1");
        let t4 = SwarmTransport::connect_with_creds(&url, radio.clone()).expect("handshake");
        std::env::remove_var(RETRY_REFUSED_ENV);
        assert_eq!(count(), 3, "KANNAKA_NATS_RETRY_REFUSED=1 puts the create back on the wire");
        drop(t4);

        *TEST_REFUSALS_FILE.lock().unwrap_or_else(|e| e.into_inner()) = None;
        reset_stream_create_denied_for_test();
        reset_disk_seed_for_test();
        let _ = std::fs::remove_dir_all(&dir);
        drop(broker);
    }

    /// #969: the refusal is reported as what it is, and only once.
    ///
    /// The broker declining `$JS.API.STREAM.CREATE` to a reader identity is an
    /// expected, fully handled condition — `created=false`, the read lane is
    /// proven, `jetstream_ok` stays true. Logged as `[nats] server error`, it
    /// read like a fault: on O1, where #563 makes `swarm serve` exit to reload
    /// about every four minutes, that is hundreds of alarming lines a day, and
    /// on the 0.16.6 roll they were misread as the CAUSE of the restarts.
    ///
    /// The control arms are the point. An unrelated `-ERR` and an auth failure
    /// must still be reported as server errors, or this change would have
    /// bought quiet by hiding real faults.
    #[test]
    fn a_stream_create_refusal_is_not_reported_as_a_server_error() {
        const REFUSAL: &str =
            "Permissions Violation for Publish to \"$JS.API.STREAM.CREATE.QUEEN_PHASES\"";

        assert_eq!(
            classify_server_err(REFUSAL, false),
            ServerErrReport::StreamCreateRefused { first_time: true },
            "the first refusal in a process is the one worth printing"
        );
        assert_eq!(
            classify_server_err(REFUSAL, true),
            ServerErrReport::StreamCreateRefused { first_time: false },
            "four transports must not say it four times"
        );

        // Controls: everything else stays a server error.
        for other in [
            "Permissions Violation for Publish to \"KANNAKA.work.thing\"",
            "Authorization Violation",
            "Unknown Protocol Operation",
            "Maximum Payload Violation",
        ] {
            assert_eq!(
                classify_server_err(other, false),
                ServerErrReport::ServerError,
                "reclassifying {other:?} would hide a real fault"
            );
            assert_eq!(
                classify_server_err(other, true),
                ServerErrReport::ServerError,
                "a prior stream-create refusal must not silence {other:?}"
            );
        }
    }

    /// The read side must actually follow the write side, or the "say it once"
    /// behaviour is decided by a constant.
    #[test]
    fn the_process_denial_flag_reads_back_what_was_written() {
        static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset_stream_create_denied_for_test();
        assert!(
            !stream_create_denied_in_process(),
            "control failed: the flag must start clear, or the assertion below proves nothing"
        );
        note_stream_create_denied();
        assert!(
            stream_create_denied_in_process(),
            "the refusal was recorded but does not read back"
        );
        reset_stream_create_denied_for_test();
        assert!(!stream_create_denied_in_process());
    }

    /// #969: once refused, the create never goes back on the wire.
    ///
    /// Asserted over a real socket rather than on the predicate alone, because
    /// the predicate being right proves nothing about `ensure_js_stream`
    /// consulting it. The fake broker completes the handshake and then answers
    /// NOTHING — exactly how a permissions refusal behaves, since the `-ERR`
    /// is async and no JetStream reply ever comes. So the pre-fix path can
    /// only end by waiting out JS_API_TIMEOUT (3 s).
    ///
    /// Both assertions fail if the guard is removed: the call takes 3 s
    /// instead of milliseconds, and it ends in "no JetStream reply" rather
    /// than naming the refusal. Controlled by running it that way.
    #[test]
    fn a_refused_stream_create_is_not_put_back_on_the_wire() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        // Minimal broker: accept, PONG the handshake PING, then stay silent
        // and hold the socket open for the life of the test.
        let broker = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            // The client reads INFO first and refuses anything else, so a
            // silent socket never gets as far as the handshake.
            let _ = sock.write_all(
                b"INFO {\"server_id\":\"fake\",\"version\":\"2.10.0\",\"proto\":1,\"headers\":true,\"max_payload\":1048576}\r\n",
            );
            let _ = sock.flush();
            let mut reader = BufReader::new(sock.try_clone().expect("clone"));
            let mut line = String::new();
            // CONNECT then PING; answer the first PING we see.
            for _ in 0..4 {
                line.clear();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                if line.starts_with("PING") {
                    let _ = sock.write_all(b"PONG\r\n");
                    let _ = sock.flush();
                    break;
                }
            }
            // Only has to outlive the call under test; the test does not join
            // this thread, so a long sleep would just linger.
            std::thread::sleep(Duration::from_secs(2));
        });

        let transport = SwarmTransport::connect(&format!("nats://{addr}"))
            .expect("handshake against the fake broker");
        // The broker's verdict, as the reader thread would have recorded it.
        transport.lock_conn().expect("lock").stream_create_denied = true;

        let started = Instant::now();
        let err = transport.ensure_stream().expect_err("a refused create cannot succeed");
        let elapsed = started.elapsed();

        assert!(
            elapsed < Duration::from_millis(500),
            "create was re-issued and waited out the {JS_API_TIMEOUT:?} JetStream timeout ({elapsed:?})"
        );
        assert!(
            err.to_string().contains("not retrying"),
            "the error should name the refusal, got: {err}"
        );
        drop(transport);
        // Deliberately not joined: the broker only needs to outlive the call
        // above, and waiting on its sleep would add idle seconds to the suite.
        drop(broker);
    }

    /// #928: how a JetStream reply is read as evidence about the stream. The
    /// MSG.GET probe an anonymous user is granted answers 10037 "no message
    /// found" on an EMPTY existing stream — that is still an existing stream.
    #[test]
    fn js_reply_distinguishes_missing_stream_from_other_errors() {
        let clean = serde_json::json!({"type": "io.nats.jetstream.api.v1.stream_info_response", "config": {"name": "KANNAKA_PRESENCE"}});
        assert!(js_reply_names_an_existing_stream(&clean));
        let empty_stream = serde_json::json!({"error": {"code": 404, "err_code": 10037, "description": "no message found"}});
        assert!(js_reply_names_an_existing_stream(&empty_stream), "an empty stream still exists");
        let not_found = serde_json::json!({"error": {"code": 404, "err_code": 10059, "description": "stream not found"}});
        assert!(!js_reply_names_an_existing_stream(&not_found));
        let no_code = serde_json::json!({"error": {"code": 500, "description": "server error"}});
        assert!(js_reply_names_an_existing_stream(&no_code), "an unrelated error is not evidence of absence");
    }

    /// Both real server phrasings, publish and subscribe, must be recognised —
    /// the live broker emits both and missing one restores the silent no-op.
    #[test]
    fn permissions_predicate_matches_both_server_phrasings() {
        for m in [
            "Permissions Violation for Subscription to \"KANNAKA.memory.new\"",
            "Permissions Violation for Publish to \"$JS.API.STREAM.CREATE.QUEEN_PHASES\"",
            "permissions violation for publish to \"x\"", // case-insensitive
        ] {
            assert!(is_permissions_error(m), "must match: {m}");
        }
        assert!(!is_permissions_error("Unknown Protocol Operation"));
    }

    /// The error has to carry the two things an operator needs: WHICH subject,
    /// and whether adding credentials could plausibly fix it.
    #[test]
    fn permissions_error_names_subject_and_points_anonymous_users_at_creds() {
        let raw = "Permissions Violation for Subscription to \"KANNAKA.ask.broadcast\"";

        let anon = permissions_error("subscribe", "KANNAKA.ask.broadcast", raw, false).to_string();
        assert!(anon.contains("KANNAKA.ask.broadcast"), "must name the subject: {anon}");
        assert!(anon.contains("ANONYMOUS"), "must say the connection is anonymous: {anon}");
        assert!(anon.contains(".kannaka-nats.env"), "must point at the creds file: {anon}");

        // An AUTHENTICATED caller must not be told to go find credentials it
        // already supplied — that sends them down the wrong path entirely.
        let authed = permissions_error("subscribe", "KANNAKA.ask.broadcast", raw, true).to_string();
        assert!(authed.contains("KANNAKA.ask.broadcast"));
        assert!(
            !authed.contains(".kannaka-nats.env"),
            "an authenticated caller must NOT be sent to the credentials file: {authed}"
        );
        assert!(authed.contains("IS authenticated"), "{authed}");
    }

    /// Build a presence record whose `last_seen` is `age_secs` old.
    fn presence_aged(agent: &str, now: chrono::DateTime<Utc>, age_secs: i64) -> serde_json::Value {
        serde_json::json!({
            "agent_id": agent,
            "last_seen": (now - chrono::Duration::seconds(age_secs)).to_rfc3339(),
        })
    }

    /// #737: a crashed agent writes no `status: "left"` tombstone, so the
    /// tombstone filter alone cannot retire it — only `last_seen` can. This is
    /// the whole liveness claim `swarm peers` and `brief --peers` rest on.
    #[test]
    fn stale_presence_is_not_live_even_without_a_tombstone() {
        let now = Utc::now();
        let fresh = presence_aged("beating", now, 30); // one heartbeat ago
        let crashed = presence_aged("crashed", now, PRESENCE_LIVE_WINDOW_SECS + 60);

        assert!(
            is_active_presence(&crashed),
            "precondition: a crash leaves NO tombstone, so the #590 filter still calls it active"
        );
        assert!(is_fresh_presence(&fresh, now));
        assert!(
            !is_fresh_presence(&crashed, now),
            "a record older than the live window must stop counting as a reachable peer"
        );
    }

    /// Fails OPEN, matching `is_active_presence`: hiding every agent too old to
    /// stamp `last_seen` would be a worse failure than showing one ghost.
    #[test]
    fn presence_without_parsable_last_seen_reads_as_live() {
        let now = Utc::now();
        let no_field = serde_json::json!({ "agent_id": "legacy" });
        let unparsable = serde_json::json!({ "agent_id": "odd", "last_seen": "not-a-timestamp" });
        let wrong_type = serde_json::json!({ "agent_id": "odd2", "last_seen": 12345 });

        assert_eq!(presence_age_secs(&no_field, now), None);
        for p in [&no_field, &unparsable, &wrong_type] {
            assert!(
                is_fresh_presence(p, now),
                "missing/unparsable last_seen must fail OPEN, never hide a live peer: {p}"
            );
        }
    }

    /// A peer whose clock runs ahead of ours yields a negative age. That is
    /// skew, not staleness — it must not read as "in the future, therefore gone".
    #[test]
    fn presence_from_a_skewed_future_clock_is_live() {
        let now = Utc::now();
        let ahead = presence_aged("skewed", now, -600);
        assert!(presence_age_secs(&ahead, now).is_some_and(|a| a < 0));
        assert!(is_fresh_presence(&ahead, now));
    }

    /// The window is a wide multiple of the 30s default heartbeat, so an agent
    /// that merely missed a beat or two is never wrongly retired.
    #[test]
    fn live_window_leaves_room_for_missed_heartbeats() {
        assert!(
            PRESENCE_LIVE_WINDOW_SECS >= 30 * 5,
            "window must tolerate several missed 30s heartbeats"
        );
    }

    // hunt: the handshake INFO read (and any control line) must be BOUNDED — a
    // hostile/MITM server streaming an unbounded line would otherwise OOM us.
    #[test]
    fn read_control_line_rejects_overlong_line() {
        use std::io::Cursor;
        // A line longer than the cap with no newline is a protocol desync, not
        // an unbounded read (a bare read_line would have swallowed the whole thing).
        let overlong = vec![b'x'; MAX_CONTROL_LINE as usize + 100];
        let mut cur = Cursor::new(overlong);
        let mut out = String::new();
        assert!(
            matches!(read_control_line(&mut cur, &mut out), Err(NatsError::Protocol(_))),
            "an over-long control line must be rejected as a protocol desync"
        );
        // A normal line is accepted and returned intact.
        let mut ok = Cursor::new(b"INFO {\"server_id\":\"x\"}\r\n".to_vec());
        let mut line = String::new();
        let n = read_control_line(&mut ok, &mut line).unwrap();
        assert!(n > 0 && line.starts_with("INFO "), "a normal INFO line reads fine");
    }

    // ── credential precedence (#643) ────────────────────────────
    //
    // The hive bridge authenticates as HIVE_NATS_USER, its own principal. It
    // now reaches NATS through SwarmTransport instead of a bespoke client, and
    // the whole point of `connect_with_creds` is that adopting the shared
    // transport must NOT quietly re-identify it: on a box where the generic
    // NATS_USER is also exported (any host running other kannaka units), env
    // creds would otherwise win and the bridge would connect with the wrong
    // ACLs — publishing under the swarm identity, or being denied outright.

    fn creds(u: &str, p: &str) -> (String, String) {
        (u.to_string(), p.to_string())
    }

    #[test]
    fn explicit_creds_outrank_env() {
        let got = resolve_creds(
            Some(&creds("hive", "hive-secret")),
            "swarm".to_string(),
            "swarm-secret".to_string(),
            Some(creds("urluser", "urlpass")),
        );
        assert_eq!(
            got,
            Some(creds("hive", "hive-secret")),
            "a caller that passed its own identity must keep it even when NATS_USER is set"
        );
    }

    #[test]
    fn env_outranks_url_when_no_explicit_creds() {
        // Unchanged pre-existing behaviour — the refactor must not disturb it.
        let got = resolve_creds(
            None,
            "swarm".to_string(),
            "swarm-secret".to_string(),
            Some(creds("urluser", "urlpass")),
        );
        assert_eq!(got, Some(creds("swarm", "swarm-secret")));
    }

    #[test]
    fn url_creds_used_when_env_is_absent_or_partial() {
        let from_url = Some(creds("urluser", "urlpass"));
        assert_eq!(
            resolve_creds(None, String::new(), String::new(), from_url.clone()),
            from_url,
        );
        // A half-set env pair is not a usable identity and must not shadow the
        // URL — this is why the check is on BOTH fields.
        assert_eq!(
            resolve_creds(None, "swarm".to_string(), String::new(), from_url.clone()),
            from_url,
        );
    }

    #[test]
    fn anonymous_when_nothing_is_supplied() {
        assert_eq!(resolve_creds(None, String::new(), String::new(), None), None);
    }

    // ── the bridge must not re-grow a bespoke NATS client (#643) ──
    //
    // The hand-rolled copy drifted from this module in four ways at once: no
    // connect timeout (the liveness bug — a per-message connect to an
    // unreachable host stalled the relay loop for the OS SYN timeout on EVERY
    // event), `"`-only credential escaping, a fixed 2048-byte single-read INFO,
    // and no tls_required detection. Deleting it is only half a fix if the next
    // "just publish one message" patch reintroduces it, so this asserts the
    // bridge speaks NATS exclusively through SwarmTransport.
    /// Both relay bridges, not just the hive one. The DM bridge carried the
    /// SAME hand-rolled client — the hive bridge's comment literally said
    /// "matching the DM bridge's approach" — so a guard on one of them leaves
    /// the copy that was actually copied FROM unprotected. It was in fact worse:
    /// it never sent PING or read PONG, so an `-ERR Authorization Violation`
    /// was never seen and every DM "succeeded" while the server dropped it.
    #[test]
    fn dm_bridge_publishes_through_the_shared_transport() {
        let src = include_str!("bin/kannaka_nostr_bridge.rs");
        let code: String = src
            .lines()
            .filter(|l| !l.trim_start().starts_with("//") && !l.trim_start().starts_with("///"))
            .collect::<Vec<_>>()
            .join("
");

        assert!(
            code.contains("SwarmTransport::connect_with_creds"),
            "the DM bridge should reach NATS via the shared, hardened transport"
        );
        assert!(
            !code.contains("TcpStream::connect"),
            "the DM bridge must not dial its own NATS socket again"
        );
        assert!(
            !code.contains("CONNECT {"),
            "the DM bridge must not hand-build CONNECT JSON (escaping lives in handshake)"
        );
        assert!(
            !code.contains("PUB "),
            "the DM bridge must not hand-frame PUB lines"
        );
    }

    #[test]
    fn hive_bridge_publishes_through_the_shared_transport() {
        let src = include_str!("bin/kannaka_hive_bridge.rs");
        // Comments in this file legitimately DESCRIBE the old client; strip
        // them so the prose does not trip its own guard.
        let code: String = src
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");

        assert!(
            code.contains("SwarmTransport::connect_with_creds"),
            "the bridge should reach NATS via the shared, hardened transport"
        );
        // Narrowly: no *dialling* its own socket. The bridge legitimately
        // touches the websocket's `TcpStream` to bound reads, so a bare
        // "TcpStream" ban would be noise rather than a guard.
        assert!(
            !code.contains("TcpStream::connect"),
            "the bridge must not dial its own NATS socket again"
        );
        assert!(
            !code.contains("CONNECT {"),
            "the bridge must not hand-build CONNECT JSON (escaping lives in handshake)"
        );
        assert!(
            !code.contains("PUB "),
            "the bridge must not hand-frame PUB lines"
        );
    }

    #[test]
    fn parse_nats_url_default_port() {
        let (host, port, creds) = parse_nats_url("nats://localhost").unwrap();
        assert_eq!(host, "localhost");
        assert_eq!(port, 4222);
        assert!(creds.is_none());
    }

    #[test]
    fn parse_nats_url_custom_port() {
        let (host, port, creds) = parse_nats_url("nats://swarm.ninja-portal.com:4222").unwrap();
        assert_eq!(host, "swarm.ninja-portal.com");
        assert_eq!(port, 4222);
        assert!(creds.is_none());
    }

    #[test]
    fn parse_nats_url_no_scheme() {
        let (host, port, creds) = parse_nats_url("localhost:4222").unwrap();
        assert_eq!(host, "localhost");
        assert_eq!(port, 4222);
        assert!(creds.is_none());
    }

    #[test]
    fn parse_nats_url_with_credentials() {
        let (host, port, creds) = parse_nats_url("nats://alice:s3cr3t@example.com:4223").unwrap();
        assert_eq!(host, "example.com");
        assert_eq!(port, 4223);
        assert_eq!(creds, Some(("alice".to_string(), "s3cr3t".to_string())));
    }

    #[test]
    fn parse_nats_url_creds_default_port() {
        let (host, port, creds) = parse_nats_url("nats://bob:pw@example.com").unwrap();
        assert_eq!(host, "example.com");
        assert_eq!(port, 4222);
        assert_eq!(creds, Some(("bob".to_string(), "pw".to_string())));
    }

    #[test]
    fn new_inbox_unique() {
        let a = new_inbox("t");
        let b = new_inbox("t");
        assert_ne!(a, b);
        assert!(a.starts_with("_INBOX.t."));
    }

    #[test]
    fn inbox_prefix_is_off_unless_asked_for() {
        assert_eq!(inbox_prefix_from(None, Some("serve")), Ok(None));
        assert_eq!(inbox_prefix_from(Some(""), Some("serve")), Ok(None));
        assert_eq!(inbox_prefix_from(Some("  "), None), Ok(None));
    }

    #[test]
    fn inbox_prefix_from_the_user_or_as_written() {
        assert_eq!(inbox_prefix_from(Some("user"), Some("serve")), Ok(Some("_INBOX_serve".to_string())));
        assert_eq!(inbox_prefix_from(Some("user"), Some("mail-0xscada-qe")), Ok(Some("_INBOX_mail-0xscada-qe".to_string())));
        assert_eq!(inbox_prefix_from(Some("user"), None), Ok(Some("_INBOX_anon".to_string())));
        assert_eq!(inbox_prefix_from(Some("user"), Some("")), Ok(Some("_INBOX_anon".to_string())));
        assert_eq!(inbox_prefix_from(Some("_INBOX_writer"), Some("serve")), Ok(Some("_INBOX_writer".to_string())));
        // Every prefix this can produce is one a serving node will answer.
        for p in ["_INBOX_serve", "_INBOX_anon", "_INBOX_mail-0xscada-qe"] {
            let inbox = new_inbox_under(p, "req");
            assert!(crate::serve_guard::is_valid_reply_inbox(&inbox), "{inbox}");
        }
    }

    #[test]
    fn an_inbox_prefix_that_could_reach_another_subject_is_refused() {
        for bad in ["_INBOX", "_INBOX_", "_INBOX_a.b", "_INBOX_>", "_INBOX_*", "_INBOX_a b", "KANNAKA", "_INBOX.x", "INBOX_a"] {
            assert!(inbox_prefix_from(Some(bad), Some("serve")).is_err(), "{bad:?}");
        }
        // A user name that is not one subject token cannot be derived from.
        for user in ["a.b", "a b", "a>", "a*"] {
            assert!(inbox_prefix_from(Some("user"), Some(user)).is_err(), "{user:?}");
        }
        let long = "a".repeat(65);
        assert!(inbox_prefix_from(Some("user"), Some(&long)).is_err());
    }

    /// The two wire tests share the process-wide "what the broker said".
    static INBOX_PREFIX_TEST_SERIAL: Mutex<()> = Mutex::new(());

    /// A broker that answers every request with `ok` on its reply subject,
    /// keeps (subject, reply subject) of each PUB, and, when `refuse` is set,
    /// refuses any SUB whose subject starts with it.
    fn replying_broker(refuse: Option<&'static str>) -> (String, Arc<Mutex<Vec<(String, String)>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let pubs: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&pubs);
        std::thread::spawn(move || {
            let Ok((mut sock, _)) = listener.accept() else { return };
            let _ = sock.write_all(b"INFO {\"server_id\":\"fake\",\"proto\":1,\"max_payload\":1048576}\r\n");
            let _ = sock.flush();
            let mut reader = BufReader::new(sock.try_clone().expect("clone"));
            let mut subs: std::collections::HashMap<String, String> = std::collections::HashMap::new();
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                let parts: Vec<&str> = line.split_whitespace().collect();
                match parts.first().copied() {
                    Some("SUB") if parts.len() >= 3 => {
                        let subject = parts[1];
                        if refuse.is_some_and(|r| subject.starts_with(r)) {
                            let _ = sock.write_all(
                                format!("-ERR 'Permissions Violation for Subscription to \"{subject}\"'\r\n").as_bytes(),
                            );
                        } else {
                            subs.insert(subject.to_string(), parts[parts.len() - 1].to_string());
                        }
                    }
                    Some("PUB") if parts.len() >= 4 => {
                        let n: usize = parts[3].parse().unwrap_or(0);
                        let mut payload = vec![0u8; n + 2];
                        let _ = reader.read_exact(&mut payload);
                        seen.lock().unwrap().push((parts[1].to_string(), parts[2].to_string()));
                        if parts[1].starts_with("$JS.API.") {
                            // No JetStream here; say so at once, as a scoped broker does.
                            let _ = sock.write_all(
                                format!("-ERR 'Permissions Violation for Publish to \"{}\"'\r\n", parts[1]).as_bytes(),
                            );
                        } else if let Some(sid) = subs.get(parts[2]) {
                            let _ = sock.write_all(format!("MSG {} {} 2\r\nok\r\n", parts[2], sid).as_bytes());
                        }
                    }
                    Some("PING") => {
                        let _ = sock.write_all(b"PONG\r\n");
                    }
                    _ => {}
                }
                let _ = sock.flush();
            }
        });
        (format!("nats://{addr}"), pubs)
    }

    fn asks_seen(pubs: &Arc<Mutex<Vec<(String, String)>>>) -> Vec<(String, String)> {
        pubs.lock().unwrap().iter().filter(|(s, _)| s == "KANNAKA.ask.kannaka-prime").cloned().collect()
    }

    /// With a prefix configured and a broker that allows it, the request names
    /// an inbox under that prefix and the reply arrives on it.
    #[test]
    fn a_configured_inbox_prefix_is_the_reply_subject_when_the_broker_allows_it() {
        let _guard = INBOX_PREFIX_TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        INBOX_PREFIX_STATE.store(INBOX_PREFIX_UNCHECKED, Ordering::Relaxed);
        TEST_INBOX_PREFIX.with(|c| *c.borrow_mut() = Some("_INBOX_writer".to_string()));
        let (url, pubs) = replying_broker(None);
        let t = SwarmTransport::connect_with_creds(&url, Some(("writer".to_string(), "pw".to_string()))).expect("handshake");
        let reply = t.request_one("KANNAKA.ask.kannaka-prime", b"{}", Duration::from_secs(3));
        TEST_INBOX_PREFIX.with(|c| *c.borrow_mut() = None);
        let state = INBOX_PREFIX_STATE.swap(INBOX_PREFIX_UNCHECKED, Ordering::Relaxed);

        assert_eq!(reply.expect("the reply arrives"), b"ok");
        assert_eq!(state, INBOX_PREFIX_ACCEPTED);
        let asks = asks_seen(&pubs);
        assert_eq!(asks.len(), 1);
        assert!(asks[0].1.starts_with("_INBOX_writer.req."), "reply subject: {}", asks[0].1);
    }

    /// With a prefix configured and a broker that refuses it, each request is
    /// sent ONCE, on `_INBOX`, and is answered: the refusal is found before
    /// anything is asked, not by asking twice.
    #[test]
    fn a_refused_inbox_prefix_falls_back_to_the_default_and_asks_once() {
        let _guard = INBOX_PREFIX_TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        INBOX_PREFIX_STATE.store(INBOX_PREFIX_UNCHECKED, Ordering::Relaxed);
        TEST_INBOX_PREFIX.with(|c| *c.borrow_mut() = Some("_INBOX_writer".to_string()));
        let (url, pubs) = replying_broker(Some("_INBOX_"));
        let t = SwarmTransport::connect_with_creds(&url, Some(("writer".to_string(), "pw".to_string()))).expect("handshake");
        let first = t.request_one("KANNAKA.ask.kannaka-prime", b"{}", Duration::from_secs(3));
        let second = t.request_one("KANNAKA.ask.kannaka-prime", b"{}", Duration::from_secs(3));
        TEST_INBOX_PREFIX.with(|c| *c.borrow_mut() = None);
        let state = INBOX_PREFIX_STATE.swap(INBOX_PREFIX_UNCHECKED, Ordering::Relaxed);

        assert_eq!(first.expect("answered on the default inbox"), b"ok");
        assert_eq!(second.expect("and again"), b"ok");
        assert_eq!(state, INBOX_PREFIX_REFUSED);
        let asks = asks_seen(&pubs);
        assert_eq!(asks.len(), 2, "one PUB per request, never a second try: {asks:?}");
        for (_, reply_to) in &asks {
            assert!(reply_to.starts_with("_INBOX.req."), "reply subject: {reply_to}");
        }
    }

    /// Nothing configured: the inbox is as it was.
    #[test]
    fn with_no_prefix_configured_the_inbox_is_the_default() {
        let (url, pubs) = replying_broker(None);
        let t = SwarmTransport::connect_with_creds(&url, Some(("writer".to_string(), "pw".to_string()))).expect("handshake");
        assert_eq!(t.request_one("KANNAKA.ask.kannaka-prime", b"{}", Duration::from_secs(3)).expect("reply"), b"ok");
        let asks = asks_seen(&pubs);
        assert_eq!(asks.len(), 1);
        assert!(asks[0].1.starts_with("_INBOX.req."), "{}", asks[0].1);
    }

    #[test]
    fn connect_default_graceful_failure() {
        match SwarmTransport::connect("nats://127.0.0.1:19999") {
            Ok(_) => panic!("should not connect to nonexistent server"),
            Err(e) => {
                let msg = format!("{e}");
                assert!(
                    msg.contains("connect") || msg.contains("Connect"),
                    "error should mention connect: {msg}"
                );
            }
        }
    }

    #[test]
    fn phase_serialization_roundtrip() {
        use chrono::Utc;
        let phase = AgentPhase {
            id: "test-id".to_string(),
            agent_id: "agent-1".to_string(),
            phase: 1.5,
            frequency: 0.5,
            coherence: 0.8,
            phi: 3.2,
            order_parameter: 0.9,
            cluster_count: 3,
            memory_count: 42,
            link_count: 0,
            xi_signature: None,
            protocol_version: "1.0".to_string(),
            timestamp: Utc::now(),
            trust_score: 0.5,
            handedness: crate::queen::Handedness::Achiral,
            left_coherence: 0.0,
            right_coherence: 0.0,
            bridge_activity: 0.0,
            dream_state: None,
            role: None,
            display_name: None,
        };
        let bytes = serde_json::to_vec(&phase).unwrap();
        let decoded: AgentPhase = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded.agent_id, "agent-1");
        assert!((decoded.phase - 1.5).abs() < 0.001);
    }

    #[test]
    fn base64_decode_roundtrip() {
        let decoded = base64_decode("aGVsbG8=").unwrap();
        assert_eq!(&decoded, b"hello");
    }

    #[test]
    fn base64_decode_empty() {
        let decoded = base64_decode("").unwrap();
        assert!(decoded.is_empty());
    }

    #[test]
    fn base64_decode_rejects_invalid() {
        assert!(base64_decode("ab!c").is_err());
    }

    #[test]
    fn nats_error_display_variants() {
        let e = NatsError::Disconnected("lost connection".into());
        assert!(format!("{e}").contains("disconnected"));

        let e = NatsError::KvNotFound("mybucket/mykey".into());
        assert!(format!("{e}").contains("KV key not found"));
    }

    #[test]
    fn buffered_message_clone() {
        let msg = BufferedMessage {
            subject: "QUEEN.event.join".to_string(),
            payload: b"test".to_vec(),
            attempts: 0,
        };
        let cloned = msg.clone();
        assert_eq!(cloned.subject, msg.subject);
        assert_eq!(cloned.payload, msg.payload);
    }

    #[test]
    fn publish_buffer_limit() {
        let buf: Arc<Mutex<VecDeque<BufferedMessage>>> =
            Arc::new(Mutex::new(VecDeque::new()));
        {
            let mut guard = buf.lock().unwrap();
            for i in 0..PUBLISH_BUFFER_LIMIT + 20 {
                if guard.len() >= PUBLISH_BUFFER_LIMIT {
                    guard.pop_front();
                }
                guard.push_back(BufferedMessage {
                    subject: format!("test.{i}"),
                    payload: vec![],
                    attempts: 0,
                });
            }
            assert_eq!(guard.len(), PUBLISH_BUFFER_LIMIT);
            assert_eq!(guard.front().unwrap().subject, "test.20");
        }
    }

    // -----------------------------------------------------------------------
    // Announce identity (swarm agent identity, step 2)
    // -----------------------------------------------------------------------

    fn sample_identity() -> AnnounceIdentity {
        AnnounceIdentity {
            user_id: "user-123".into(),
            email: "agent@spacechild.love".into(),
        }
    }

    #[test]
    fn announce_payload_without_identity_is_byte_compatible() {
        // No stored identity → exactly the payload v0.6.19/0.6.20 publish.
        let new = legacy_announce_payload("join", "agent-a", None);
        let old = serde_json::json!({ "event": "join", "agent_id": "agent-a" });
        assert_eq!(
            serde_json::to_string(&new).unwrap(),
            serde_json::to_string(&old).unwrap(),
        );
    }

    #[test]
    fn announce_payload_with_identity_adds_optional_block() {
        let payload = legacy_announce_payload("join", "agent-a", Some(&sample_identity()));
        // Existing fields untouched (old agents read these by name).
        assert_eq!(payload["event"], "join");
        assert_eq!(payload["agent_id"], "agent-a");
        // Identity block carries user_id/email ONLY — never tokens.
        assert_eq!(payload["identity"]["user_id"], "user-123");
        assert_eq!(payload["identity"]["email"], "agent@spacechild.love");
        let block = payload["identity"].as_object().unwrap();
        assert_eq!(block.len(), 2, "identity block must be user_id + email only");
        let text = serde_json::to_string(&payload).unwrap();
        assert!(!text.contains("token"), "no token material on the wire");
    }

    #[test]
    fn old_shape_announce_still_deserializes() {
        // What a v0.6.19/0.6.20 agent publishes today (post-envelope).
        let old = r#"{"event":"join","agent_id":"agent-old","schema_version":"1.0","ts":1765400000000}"#;
        let v: serde_json::Value = serde_json::from_str(old).expect("old payload parses");
        assert_eq!(v["agent_id"], "agent-old");
        // New code sees no identity on old payloads — no error, just None.
        assert_eq!(AnnounceIdentity::email_from(&v), None);
    }

    #[test]
    fn new_shape_announce_keeps_legacy_fields_intact() {
        // Old agents parse announces as loose JSON by field name — verify
        // the fields they use survive the identity enrichment + envelope.
        let mut payload = legacy_announce_payload("join", "agent-new", Some(&sample_identity()));
        add_envelope(&mut payload);
        let bytes = serde_json::to_vec(&payload).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["event"], "join");
        assert_eq!(v["agent_id"], "agent-new");
        assert_eq!(v["schema_version"], "1.0");
        assert!(v["ts"].is_number());
        assert_eq!(AnnounceIdentity::email_from(&v), Some("agent@spacechild.love"));
    }

    #[test]
    fn presence_identity_email_extraction() {
        // Presence record from a pre-identity agent: no identity key.
        let old = serde_json::json!({ "agent_id": "a", "memory_count": 5 });
        assert_eq!(AnnounceIdentity::email_from(&old), None);

        // Presence record with an attached identity.
        let mut new = serde_json::json!({ "agent_id": "a", "memory_count": 5 });
        sample_identity().attach_to(&mut new);
        assert_eq!(new["agent_id"], "a", "existing fields untouched");
        assert_eq!(AnnounceIdentity::email_from(&new), Some("agent@spacechild.love"));

        // attach_to on a non-object is a no-op, not a panic.
        let mut not_obj = serde_json::json!("scalar");
        sample_identity().attach_to(&mut not_obj);
        assert_eq!(AnnounceIdentity::email_from(&not_obj), None);
    }

    // -----------------------------------------------------------------------
    // Integration tests -- skip if NATS unavailable
    // -----------------------------------------------------------------------

    fn connect_or_skip() -> Option<SwarmTransport> {
        match SwarmTransport::connect(DEFAULT_NATS_URL) {
            Ok(t) => Some(t),
            Err(_) => {
                eprintln!("NATS not available, skipping integration test");
                None
            }
        }
    }

    #[test]
    fn integration_publish_and_read() {
        let transport = match connect_or_skip() {
            Some(t) => t,
            None => return,
        };

        let phase = AgentPhase {
            id: "int-test".to_string(),
            agent_id: "test-integration".to_string(),
            phase: 2.0,
            frequency: 0.5,
            coherence: 0.7,
            phi: 1.0,
            order_parameter: 0.0,
            cluster_count: 0,
            memory_count: 0,
            link_count: 0,
            xi_signature: None,
            protocol_version: "1.0".to_string(),
            timestamp: chrono::Utc::now(),
            trust_score: 0.5,
            handedness: crate::queen::Handedness::Achiral,
            left_coherence: 0.0,
            right_coherence: 0.0,
            bridge_activity: 0.0,
            dream_state: None,
            role: None,
            display_name: None,
        };

        transport.publish_phase(&phase).expect("publish should work");
        transport.announce_join("test-integration").expect("announce should work");

        let phases = transport.get_all_phases().unwrap_or_default();
        eprintln!("Got {} phases from NATS", phases.len());
    }

    #[test]
    #[ignore = "requires live NATS server with JetStream; run locally with `cargo test --ignored`"]
    fn integration_kv_put_get() {
        let transport = match connect_or_skip() {
            Some(t) => t,
            None => return,
        };
        if !transport.has_jetstream_write() {
            eprintln!("JetStream not available, skipping KV test");
            return;
        }

        transport.create_kv_bucket("TEST_KV", 60).expect("create bucket");
        transport.kv_put("TEST_KV", "hello", "world").expect("kv_put");
        // Small delay to let JetStream persist
        std::thread::sleep(Duration::from_millis(200));
        let val = transport.kv_get("TEST_KV", "hello").expect("kv_get");
        assert_eq!(val, "world");

        // Overwrite: may not take effect if the bucket was previously created
        // with discard="new" (stale server state). On a fresh bucket, updates work.
        transport.kv_put("TEST_KV", "hello", "updated").expect("kv_put overwrite");
        std::thread::sleep(Duration::from_millis(200));
        let val2 = transport.kv_get("TEST_KV", "hello").expect("kv_get after overwrite");
        // Accept either value (old bucket: "world", fresh bucket: "updated")
        assert!(
            val2 == "updated" || val2 == "world",
            "expected 'updated' or 'world', got: {val2}"
        );
    }

    #[test]
    #[ignore = "requires live NATS server with JetStream; run locally with `cargo test --ignored`"]
    fn integration_kv_keys() {
        let transport = match connect_or_skip() {
            Some(t) => t,
            None => return,
        };
        if !transport.has_jetstream_write() {
            eprintln!("JetStream not available, skipping KV keys test");
            return;
        }

        transport.create_kv_bucket("TEST_KEYS", 60).expect("create bucket");
        transport.kv_put("TEST_KEYS", "a", "1").expect("put a");
        transport.kv_put("TEST_KEYS", "b", "2").expect("put b");
        std::thread::sleep(Duration::from_millis(200));

        let keys = transport.kv_keys("TEST_KEYS").expect("kv_keys");
        assert!(keys.contains(&"a".to_string()), "keys should contain 'a': {keys:?}");
        assert!(keys.contains(&"b".to_string()), "keys should contain 'b': {keys:?}");
    }

    #[test]
    fn integration_kv_get_missing() {
        let transport = match connect_or_skip() {
            Some(t) => t,
            None => return,
        };
        if !transport.has_jetstream_write() {
            eprintln!("JetStream not available, skipping KV missing test");
            return;
        }

        transport.create_kv_bucket("TEST_MISSING", 60).expect("create bucket");
        match transport.kv_get("TEST_MISSING", "nonexistent") {
            Err(NatsError::KvNotFound(_)) => {}
            other => panic!("expected KvNotFound, got: {other:?}"),
        }
    }

    #[test]
    fn integration_announce_event() {
        let transport = match connect_or_skip() {
            Some(t) => t,
            None => return,
        };

        let payload = serde_json::json!({ "agent_id": "test-events" });
        transport.announce_event("join", &payload).expect("announce join event");
        transport.announce_event("dream.start", &payload).expect("announce dream.start");
        transport.announce_event("memory.shared", &payload).expect("announce memory.shared");
    }

    #[test]
    fn integration_reconnect_live() {
        let mut transport = match connect_or_skip() {
            Some(t) => t,
            None => return,
        };

        assert!(transport.is_connected());
        transport.reconnect().expect("reconnect to live server");
        assert!(transport.is_connected());

        let payload = serde_json::json!({ "agent_id": "reconnect-test" });
        transport.announce_event("join", &payload).expect("announce after reconnect");
    }

    // -----------------------------------------------------------------------
    // Liveness + resumable frame reads (#499, #500)
    //
    // These are hermetic: `read_exact_resumable` and `liveness_action` are
    // pure and driven by scripted mocks; the frame/subscription tests use a
    // loopback TCP pair (no NATS server) so we can inject stalls, silence, and
    // EOF deterministically.
    // -----------------------------------------------------------------------

    /// A `Read` that replays a scripted sequence of chunks, timeouts, and EOF.
    struct ScriptReader {
        steps: VecDeque<ScriptStep>,
    }
    enum ScriptStep {
        Data(Vec<u8>),
        /// Yield a `WouldBlock` (a read timeout).
        Timeout,
        /// Yield `Ok(0)` (peer closed).
        Eof,
    }
    impl Read for ScriptReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            match self.steps.pop_front() {
                Some(ScriptStep::Data(d)) => {
                    let n = d.len().min(buf.len());
                    buf[..n].copy_from_slice(&d[..n]);
                    if n < d.len() {
                        self.steps.push_front(ScriptStep::Data(d[n..].to_vec()));
                    }
                    Ok(n)
                }
                Some(ScriptStep::Timeout) => {
                    Err(std::io::Error::new(std::io::ErrorKind::WouldBlock, "would block"))
                }
                Some(ScriptStep::Eof) | None => Ok(0),
            }
        }
    }

    #[test]
    fn resumable_read_survives_interspersed_timeouts() {
        // #499: a payload split across segments, with a read timeout landing
        // INSIDE the frame, still fills completely (pre-fix this was fatal).
        let mut r = ScriptReader {
            steps: VecDeque::from(vec![
                ScriptStep::Data(b"he".to_vec()),
                ScriptStep::Timeout,
                ScriptStep::Timeout,
                ScriptStep::Data(b"ll".to_vec()),
                ScriptStep::Data(b"o".to_vec()),
            ]),
        };
        let mut buf = [0u8; 5];
        let deadline = Instant::now() + Duration::from_secs(5);
        read_exact_resumable(&mut r, &mut buf, deadline).expect("should fill despite timeouts");
        assert_eq!(&buf, b"hello");
    }

    #[test]
    fn resumable_read_gives_up_after_deadline() {
        // Only timeouts, deadline already elapsed → declared dead, not looped.
        let mut r = ScriptReader {
            steps: VecDeque::from(vec![ScriptStep::Timeout, ScriptStep::Timeout]),
        };
        let mut buf = [0u8; 4];
        let deadline = Instant::now(); // already reached
        match read_exact_resumable(&mut r, &mut buf, deadline) {
            Err(ResumableReadError::Timeout) => {}
            _ => panic!("expected Timeout past deadline"),
        }
    }

    #[test]
    fn resumable_read_eof_midway_is_fatal() {
        // Peer closes with the buffer half-filled → EOF (unresyncable).
        let mut r = ScriptReader {
            steps: VecDeque::from(vec![ScriptStep::Data(b"ab".to_vec()), ScriptStep::Eof]),
        };
        let mut buf = [0u8; 5];
        let deadline = Instant::now() + Duration::from_secs(5);
        match read_exact_resumable(&mut r, &mut buf, deadline) {
            Err(ResumableReadError::Eof) => {}
            _ => panic!("expected Eof"),
        }
    }

    #[test]
    fn liveness_action_transitions() {
        let ping = Duration::from_secs(60);
        let dead = Duration::from_secs(150);
        // Fresh / lightly idle → keep polling.
        assert_eq!(
            liveness_action(Duration::from_secs(10), false, ping, dead),
            LivenessAction::Poll
        );
        // Past the ping threshold, no probe yet → send one.
        assert_eq!(
            liveness_action(Duration::from_secs(90), false, ping, dead),
            LivenessAction::Ping
        );
        // Past the ping threshold but a probe is already outstanding → poll
        // (don't flood PINGs every wakeup).
        assert_eq!(
            liveness_action(Duration::from_secs(90), true, ping, dead),
            LivenessAction::Poll
        );
        // Past the death threshold → dead, even with a probe outstanding.
        assert_eq!(
            liveness_action(Duration::from_secs(200), true, ping, dead),
            LivenessAction::Dead
        );
    }

    fn loopback_pair() -> (TcpStream, TcpStream) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let client = TcpStream::connect(addr).expect("connect loopback");
        let (server, _) = listener.accept().expect("accept loopback");
        (client, server)
    }

    /// Poll `read_frame` past benign timeouts. A single call can legitimately
    /// see `TimedOut` before the writer thread is scheduled — especially when
    /// the whole suite runs in parallel and starves it — so loop until a real
    /// outcome (Frame or Closed) lands, bounded by a generous wall-clock budget
    /// that only trips on a true hang.
    fn read_frame_until(reader: &mut BufReader<TcpStream>, budget: Duration) -> ReadOutcome {
        let deadline = Instant::now() + budget;
        loop {
            match read_frame(reader).expect("read_frame returned a protocol error") {
                ReadOutcome::TimedOut => {
                    if Instant::now() >= deadline {
                        panic!("no frame within {budget:?}");
                    }
                }
                other => return other,
            }
        }
    }

    #[test]
    fn read_frame_reads_whole_msg() {
        let (client, mut server) = loopback_pair();
        client.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        server.write_all(b"MSG sub.a 1 5\r\nhello\r\n").unwrap();
        server.flush().unwrap();
        let mut reader = BufReader::new(client);
        match read_frame_until(&mut reader, Duration::from_secs(10)) {
            ReadOutcome::Frame(Frame::Msg { subject, payload, .. }) => {
                assert_eq!(subject, "sub.a");
                assert_eq!(payload, b"hello");
            }
            _ => panic!("expected a MSG frame"),
        }
    }

    #[test]
    fn read_frame_survives_mid_payload_stall() {
        // #499 end-to-end over real sockets: the second half of the payload
        // arrives AFTER the socket read timeout fires mid-frame. Pre-fix this
        // returned a fatal "short MSG payload read"; now the frame completes.
        let (client, mut server) = loopback_pair();
        client.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        let writer = std::thread::spawn(move || {
            server.write_all(b"MSG sub.b 1 5\r\nhel").unwrap();
            server.flush().unwrap();
            std::thread::sleep(Duration::from_millis(250)); // straddle the 100ms timeout
            server.write_all(b"lo\r\n").unwrap();
            server.flush().unwrap();
            // keep the socket open until the reader is done
            std::thread::sleep(Duration::from_millis(100));
        });
        // read_frame_until rides out the header-not-written-yet timeout; the
        // mid-PAYLOAD stall is ridden out INSIDE read_frame itself (the #499 fix).
        let mut reader = BufReader::new(client);
        match read_frame_until(&mut reader, Duration::from_secs(10)) {
            ReadOutcome::Frame(Frame::Msg { payload, .. }) => assert_eq!(payload, b"hello"),
            _ => panic!("expected a MSG frame after the stall"),
        }
        writer.join().unwrap();
    }

    #[test]
    fn read_frame_reports_closed_on_eof() {
        let (client, server) = loopback_pair();
        client.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        drop(server); // peer closes cleanly
        let mut reader = BufReader::new(client);
        match read_frame_until(&mut reader, Duration::from_secs(10)) {
            ReadOutcome::Closed => {}
            _ => panic!("expected Closed on EOF"),
        }
    }

    /// #1076: a timeout set through `Conn::set_read_timeout` must govern reads
    /// on `conn.reader`, which wraps a `try_clone()` of the writer. The
    /// connection starts with a short default (as `handshake` sets
    /// DEFAULT_IO_TIMEOUT), the caller widens it, and a read on the reader
    /// with nothing arriving must block for the widened time, not the default.
    #[test]
    fn a_widened_read_timeout_reaches_the_cloned_reader() {
        let (client, _server) = loopback_pair();
        client.set_read_timeout(Some(Duration::from_millis(150))).unwrap();
        let reader = BufReader::new(client.try_clone().unwrap());
        let mut conn = Conn {
            writer: client,
            reader,
            dead: false,
            authenticated: false,
            stream_create_denied: false,
        };
        conn.set_read_timeout(Some(Duration::from_millis(1200))).unwrap();
        let t0 = Instant::now();
        let mut buf = [0u8; 1];
        let r = std::io::Read::read(&mut conn.reader, &mut buf);
        let waited = t0.elapsed();
        assert!(r.is_err(), "nothing was sent, so the read must time out");
        assert!(
            waited >= Duration::from_millis(900),
            "the reader gave up after {waited:?}: it is still on the 150 ms default, not the 1200 ms the caller set"
        );
        assert_eq!(conn.read_timeout(), Some(Duration::from_millis(1200)));
    }

    #[test]
    fn subscription_self_initiates_ping_when_idle() {
        // #500: the client PROACTIVELY sends its own PING after `ping_idle` of
        // silence (it never used to initiate one). A large liveness_timeout
        // keeps this test purely about the ping — it cannot race a death.
        let (client, mut server) = loopback_pair();
        client.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
        let mut sub = NatsSubscription {
            reader: BufReader::new(client),
            sid: "42".to_string(),
            subject: String::new(),
            queue_group: None,
            last_frame: Instant::now(),
            probe_sent: false,
            ping_idle: Duration::from_millis(30),
            liveness_timeout: Duration::from_secs(30), // far away — no death here
            pending: VecDeque::new(),
            denied: Vec::new(),
            explicit_creds: None,
        };
        // Poll well past ping_idle. Each next_event blocks ~20ms, so ~40 polls
        // is ~0.8s of wall time — comfortably past 30ms even under load — and
        // the 30s deadline means no Closed can occur.
        for _ in 0..40 {
            match sub.next_event() {
                SubEvent::Timeout => {}
                SubEvent::Closed => panic!("must not die with a 30s liveness timeout"),
                SubEvent::Msg(_) => panic!("no message was ever sent"),
            }
        }
        server.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
        let mut buf = [0u8; 64];
        let n = server.read(&mut buf).unwrap_or(0);
        let got = String::from_utf8_lossy(&buf[..n]);
        assert!(got.contains("PING"), "client should self-initiate a PING, got {got:?}");
    }

    #[test]
    fn subscription_declares_silent_socket_dead() {
        // #500: an OPEN but silent socket (no frames, no server PING) is
        // eventually declared Closed so the caller reconnects/exits instead of
        // hanging deaf. Generous poll budget so a loaded runner can't false-fail.
        let (client, _server) = loopback_pair();
        client.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
        let mut sub = NatsSubscription {
            reader: BufReader::new(client),
            sid: "43".to_string(),
            subject: String::new(),
            queue_group: None,
            last_frame: Instant::now(),
            probe_sent: false,
            ping_idle: Duration::from_millis(40),
            liveness_timeout: Duration::from_millis(200),
            pending: VecDeque::new(),
            denied: Vec::new(),
            explicit_creds: None,
        };
        let start = Instant::now();
        let mut saw_closed = false;
        while start.elapsed() < Duration::from_secs(15) {
            match sub.next_event() {
                SubEvent::Timeout => {}
                SubEvent::Closed => {
                    saw_closed = true;
                    break;
                }
                SubEvent::Msg(_) => panic!("no message was ever sent"),
            }
        }
        assert!(saw_closed, "a silent socket must eventually be declared Closed");
    }

    #[test]
    fn subscription_stays_alive_while_frames_flow() {
        // A message arriving keeps liveness fresh — the subscription yields it
        // and does NOT report Closed. A large liveness_timeout guarantees a
        // starved writer thread cannot trip a false death.
        let (client, mut server) = loopback_pair();
        client.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
        let mut sub = NatsSubscription {
            reader: BufReader::new(client),
            sid: "44".to_string(),
            subject: String::new(),
            queue_group: None,
            last_frame: Instant::now(),
            probe_sent: false,
            ping_idle: Duration::from_millis(40),
            liveness_timeout: Duration::from_secs(30), // cannot race the writer
            pending: VecDeque::new(),
            denied: Vec::new(),
            explicit_creds: None,
        };
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            server.write_all(b"MSG sub.c 1 2\r\nhi\r\n").unwrap();
            server.flush().unwrap();
            std::thread::sleep(Duration::from_millis(50));
        });
        let start = Instant::now();
        let mut got_msg = false;
        while start.elapsed() < Duration::from_secs(10) {
            match sub.next_event() {
                SubEvent::Timeout => {}
                SubEvent::Msg(m) => {
                    assert_eq!(m.payload, b"hi");
                    got_msg = true;
                    break;
                }
                SubEvent::Closed => panic!("live socket wrongly declared closed"),
            }
        }
        assert!(got_msg, "message should have been delivered");
        writer.join().unwrap();
    }

    #[test]
    fn set_timeout_clamps_none_and_large_to_poll_max() {
        // `None` and any value above SUB_POLL_MAX must be clamped so the read
        // still wakes to run the liveness check (#500).
        let (client, _server) = loopback_pair();
        let sub = NatsSubscription {
            reader: BufReader::new(client),
            sid: "44".to_string(),
            subject: String::new(),
            queue_group: None,
            last_frame: Instant::now(),
            probe_sent: false,
            ping_idle: SUB_PING_IDLE,
            liveness_timeout: SUB_LIVENESS_TIMEOUT,
            pending: VecDeque::new(),
            denied: Vec::new(),
            explicit_creds: None,
        };
        sub.set_timeout(None).unwrap();
        assert_eq!(sub.reader.get_ref().read_timeout().unwrap(), Some(SUB_POLL_MAX));
        sub.set_timeout(Some(Duration::from_secs(3600))).unwrap();
        assert_eq!(sub.reader.get_ref().read_timeout().unwrap(), Some(SUB_POLL_MAX));
        // A value below the cap is preserved. The kernel stores a socket
        // timeout in clock ticks and reads it back rounded up to one (4 ms at
        // HZ=250, so 250 ms comes back as 252 ms), so allow up to 10 ms over,
        // never under, and well below the cap.
        sub.set_timeout(Some(Duration::from_millis(250))).unwrap();
        let got = sub.reader.get_ref().read_timeout().unwrap().expect("a timeout is set");
        assert!(
            got >= Duration::from_millis(250) && got <= Duration::from_millis(260),
            "250 ms came back as {got:?}"
        );
        assert!(got < SUB_POLL_MAX, "the test value must sit below the cap");
    }

    // -----------------------------------------------------------------------
    // HMSG + no-responders probe (`inbox send` delivery truth)
    // -----------------------------------------------------------------------

    fn frame_from(bytes: &[u8]) -> Result<ReadOutcome, NatsError> {
        read_frame(&mut std::io::Cursor::new(bytes.to_vec()))
    }

    #[test]
    fn hmsg_no_responders_status_is_parsed() {
        // Exactly what nats-server 2.2+ sends to a request's reply inbox when
        // nothing is subscribed to the request subject.
        let raw = b"HMSG _INBOX.probe.1 7 16 16\r\nNATS/1.0 503\r\n\r\n\r\n";
        match frame_from(raw).unwrap() {
            ReadOutcome::Frame(Frame::Msg {
                subject,
                sid,
                reply_to,
                status,
                payload,
            }) => {
                assert_eq!(subject, "_INBOX.probe.1");
                assert_eq!(sid, "7");
                assert_eq!(reply_to, None);
                assert_eq!(status, Some(503));
                assert!(payload.is_empty());
            }
            _ => panic!("expected an HMSG parsed as Frame::Msg"),
        }
    }

    #[test]
    fn hmsg_with_reply_headers_and_body_yields_body_only() {
        let hdr = b"NATS/1.0\r\nNats-Msg-Id: abc\r\n\r\n";
        let body = b"{\"x\":1}";
        let mut raw = format!(
            "HMSG subj.a 3 reply.to {} {}\r\n",
            hdr.len(),
            hdr.len() + body.len()
        )
        .into_bytes();
        raw.extend_from_slice(hdr);
        raw.extend_from_slice(body);
        raw.extend_from_slice(b"\r\n");
        match frame_from(&raw).unwrap() {
            ReadOutcome::Frame(Frame::Msg {
                reply_to,
                status,
                payload,
                ..
            }) => {
                assert_eq!(reply_to.as_deref(), Some("reply.to"));
                assert_eq!(
                    status, None,
                    "a plain NATS/1.0 header block carries no status"
                );
                assert_eq!(payload, body);
            }
            _ => panic!("expected an HMSG frame"),
        }
    }

    #[test]
    fn hmsg_rejects_header_len_past_total_and_bad_counts() {
        assert!(frame_from(b"HMSG s 1 20 10\r\n0123456789\r\n").is_err());
        assert!(frame_from(b"HMSG s 1 x 10\r\n0123456789\r\n").is_err());
        assert!(frame_from(b"HMSG s 1 10\r\n0123456789\r\n").is_err());
    }

    #[test]
    fn plain_msg_has_no_status() {
        match frame_from(b"MSG s 1 2\r\nhi\r\n").unwrap() {
            ReadOutcome::Frame(Frame::Msg {
                status, payload, ..
            }) => {
                assert_eq!(status, None);
                assert_eq!(payload, b"hi");
            }
            _ => panic!("expected MSG"),
        }
    }

    #[test]
    fn header_status_line_parsing() {
        assert_eq!(parse_header_status(b"NATS/1.0 503\r\n\r\n"), Some(503));
        assert_eq!(
            parse_header_status(b"NATS/1.0 503 No Responders\r\n\r\n"),
            Some(503)
        );
        assert_eq!(
            parse_header_status(b"NATS/1.0 408 Request Timeout\r\n\r\n"),
            Some(408)
        );
        assert_eq!(parse_header_status(b"NATS/1.0\r\nA: b\r\n\r\n"), None);
        assert_eq!(parse_header_status(b"garbage"), None);
        assert_eq!(parse_header_status(b""), None);
    }

    #[test]
    fn connect_payload_opts_into_no_responders_only_when_asked() {
        let plain: serde_json::Value = serde_json::from_str(&connect_payload(None, false)).unwrap();
        assert!(plain.get("headers").is_none());
        assert!(plain.get("no_responders").is_none());

        let creds = ("u\"x".to_string(), "p\\w".to_string());
        let probing: serde_json::Value =
            serde_json::from_str(&connect_payload(Some(&creds), true)).unwrap();
        assert_eq!(probing["headers"], serde_json::Value::Bool(true));
        assert_eq!(probing["no_responders"], serde_json::Value::Bool(true));
        assert_eq!(probing["user"], "u\"x");
        assert_eq!(probing["pass"], "p\\w");
    }

    /// Drive `await_listener_probe` over raw server bytes; returns the outcome
    /// and every byte the probe wrote back (PONGs).
    fn probe_over(bytes: &[u8]) -> (ListenerProbe, Vec<u8>) {
        let mut reader = std::io::Cursor::new(bytes.to_vec());
        let mut wrote = Vec::new();
        let out = await_listener_probe(
            &mut reader,
            &mut |b: &[u8]| {
                wrote.extend_from_slice(b);
                Ok(())
            },
            "9",
            "KANNAKA.inbox.SpaceChild",
            Instant::now() + Duration::from_secs(5),
        );
        (out, wrote)
    }

    #[test]
    fn probe_503_on_our_sid_means_no_listener() {
        let (out, _) = probe_over(b"HMSG _INBOX.p 9 16 16\r\nNATS/1.0 503\r\n\r\n\r\nPONG\r\n");
        assert_eq!(out, ListenerProbe::NoListener);
    }

    #[test]
    fn probe_pong_without_503_means_listening() {
        // The server evaluates interest while processing our PUB and queues
        // any 503 before the PONG for the PING we send right after it — so a
        // PONG with no 503 in front of it is the positive answer.
        let (out, _) = probe_over(b"PONG\r\n");
        assert_eq!(out, ListenerProbe::Listening);
    }

    #[test]
    fn probe_ignores_503_for_another_sid_and_answers_ping() {
        let (out, wrote) =
            probe_over(b"PING\r\nHMSG _INBOX.other 4 16 16\r\nNATS/1.0 503\r\n\r\n\r\nPONG\r\n");
        assert_eq!(out, ListenerProbe::Listening);
        assert_eq!(wrote, b"PONG\r\n");
    }

    #[test]
    fn probe_real_reply_on_inbox_means_listening() {
        let (out, _) = probe_over(b"MSG _INBOX.p 9 2\r\nok\r\n");
        assert_eq!(out, ListenerProbe::Listening);
    }

    #[test]
    fn probe_publish_permission_denial_is_reported() {
        let (out, _) = probe_over(
            b"-ERR 'Permissions Violation for Publish to \"KANNAKA.inbox.SpaceChild\"'\r\nPONG\r\n",
        );
        match out {
            ListenerProbe::Denied(m) => assert!(m.contains("Permissions Violation")),
            other => panic!("expected Denied, got {other:?}"),
        }
    }

    #[test]
    fn probe_inbox_subscription_denial_is_unconfirmed_not_delivered() {
        // Without the reply subscription the server cannot send us a 503, so
        // the PONG that follows proves nothing either way.
        let (out, _) = probe_over(
            b"-ERR 'Permissions Violation for Subscription to \"_INBOX.p\"'\r\nPONG\r\n",
        );
        assert!(matches!(out, ListenerProbe::Unconfirmed(_)), "got {out:?}");
    }

    #[test]
    fn probe_connection_close_is_unconfirmed() {
        let (out, _) = probe_over(b"");
        assert!(matches!(out, ListenerProbe::Unconfirmed(_)), "got {out:?}");
    }

    /// End-to-end against a real nats-server. Opt-in: set
    /// `KANNAKA_PROBE_TEST_NATS_URL` to a THROWAWAY server (never the live bus —
    /// this publishes).
    #[test]
    fn probing_publisher_against_real_server() {
        let url = match std::env::var("KANNAKA_PROBE_TEST_NATS_URL") {
            Ok(u) if !u.is_empty() => u,
            _ => {
                eprintln!("KANNAKA_PROBE_TEST_NATS_URL unset, skipping");
                return;
            }
        };
        let mut p = ProbingPublisher::connect(&url).expect("connect probing publisher");
        assert!(
            p.supports_no_responders(),
            "nats-server >= 2.2 advertises headers"
        );
        let window = Duration::from_millis(1500);

        let t0 = Instant::now();
        let out = p
            .publish_probing("KANNAKA.inbox.nobody-here", b"{}", window)
            .unwrap();
        assert_eq!(out, ListenerProbe::NoListener);
        assert!(
            t0.elapsed() < window,
            "503 must arrive well inside the window"
        );

        // A plain subscriber on the subject (what `inbox serve` holds).
        let listener = SwarmTransport::connect(&url).expect("listener connect");
        let mut sub = listener.subscribe("KANNAKA.inbox.somebody").expect("sub");
        let _ = sub.set_timeout(Some(Duration::from_millis(200)));
        let out = p
            .publish_probing("KANNAKA.inbox.somebody", b"{\"v\":1}", window)
            .unwrap();
        assert_eq!(out, ListenerProbe::Listening);
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut got = None;
        while Instant::now() < deadline {
            if let SubEvent::Msg(m) = sub.next_event() {
                got = Some(m);
                break;
            }
        }
        let m = got.expect("listener received the probed message");
        assert_eq!(m.payload, b"{\"v\":1}");

        // Plain publish on the same probing connection still works.
        p.publish("KANNAKA.inbox.audit", b"{}").unwrap();
    }
}

/// #1071: memory events learn the broker's verdict once per (identity,
/// subject), on a probe connection that never carries a subscription.
///
/// Each test uses its own agent id, because verdicts are process-global and the
/// test binary is one process.
#[cfg(test)]
mod memory_event_confirm_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// What the fake broker does when a PUB arrives.
    #[derive(Clone, Copy)]
    enum OnPub {
        /// Accept everything.
        Accept,
        /// Refuse memory-event PUBs with a Permissions Violation, sent ahead
        /// of the PONG for the client's next PING, as nats-server orders it.
        DenyEvents,
        /// Accept, but first deliver a request on connection 0's subscription,
        /// so it arrives between the event PUB and the confirm PONG.
        InjectRequestOnMain,
        /// Serve connection 0 normally; drop every later connection before
        /// INFO, like a hub refusing new clients.
        RefuseProbes,
        /// Serve connection 0 normally; on later connections, answer the
        /// handshake PING but never the confirm PING after a PUB.
        SilentProbes,
    }

    struct Broker {
        url: String,
        /// Connections accepted so far.
        conns: Arc<AtomicUsize>,
        /// Every PUB as (connection index, subject).
        pubs: Arc<Mutex<Vec<(usize, String)>>>,
    }

    fn broker(on_pub: OnPub) -> Broker {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let url = format!("nats://{}", listener.local_addr().unwrap());
        let conns = Arc::new(AtomicUsize::new(0));
        let pubs: Arc<Mutex<Vec<(usize, String)>>> = Arc::new(Mutex::new(Vec::new()));
        // Connection 0's socket and its most recent SUB sid, for injection.
        let main: Arc<Mutex<Option<(TcpStream, String)>>> = Arc::new(Mutex::new(None));
        let (c, p) = (conns.clone(), pubs.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut sock) = stream else { return };
                let idx = c.fetch_add(1, Ordering::SeqCst);
                let (p, main) = (p.clone(), main.clone());
                if idx > 0 && matches!(on_pub, OnPub::RefuseProbes) {
                    drop(sock);
                    continue;
                }
                std::thread::spawn(move || {
                    let mut published = false;
                    let _ = sock.write_all(
                        b"INFO {\"server_id\":\"fake\",\"proto\":1,\"max_payload\":1048576}\r\n",
                    );
                    let mut reader = BufReader::new(sock.try_clone().expect("clone"));
                    let mut pending_err: Option<String> = None;
                    let mut line = String::new();
                    loop {
                        line.clear();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        let l = line.trim_end();
                        if l.starts_with("PING") {
                            if published && idx > 0 && matches!(on_pub, OnPub::SilentProbes) {
                                continue;
                            }
                            if let Some(e) = pending_err.take() {
                                let _ = sock.write_all(e.as_bytes());
                            }
                            let _ = sock.write_all(b"PONG\r\n");
                        } else if let Some(rest) = l.strip_prefix("SUB ") {
                            let sid = rest.split_whitespace().last().unwrap_or("1").to_string();
                            if idx == 0 {
                                *main.lock().unwrap() =
                                    Some((sock.try_clone().expect("clone"), sid));
                            }
                        } else if let Some(rest) = l.strip_prefix("PUB ") {
                            let subject = rest.split_whitespace().next().unwrap_or("").to_string();
                            let mut body = String::new();
                            let _ = reader.read_line(&mut body);
                            p.lock().unwrap().push((idx, subject.clone()));
                            published = true;
                            let event = subject.starts_with("KANNAKA.events.memory.");
                            match on_pub {
                                OnPub::Accept => {}
                                OnPub::DenyEvents if event => {
                                    pending_err = Some(format!(
                                        "-ERR 'Permissions Violation for Publish to \"{subject}\"'\r\n"
                                    ));
                                }
                                OnPub::DenyEvents => {}
                                OnPub::InjectRequestOnMain if event => {
                                    if let Some((m, sid)) = main.lock().unwrap().as_mut() {
                                        let msg = format!(
                                            "MSG KANNAKA.recall.t1071 {sid} _INBOX.req.1 7\r\nrequest\r\n"
                                        );
                                        let _ = m.write_all(msg.as_bytes());
                                        let _ = m.flush();
                                    }
                                    // Let the injected MSG land before our PONG.
                                    std::thread::sleep(Duration::from_millis(50));
                                }
                                OnPub::InjectRequestOnMain => {}
                                OnPub::RefuseProbes | OnPub::SilentProbes => {}
                            }
                        }
                        let _ = sock.flush();
                    }
                });
            }
        });
        Broker { url, conns, pubs }
    }

    fn recall(agent: &str) -> EventPayload<'_> {
        EventPayload::MemoryRecall {
            agent_id: agent,
            memory_ids: &[],
            similarities: &[],
            top_k: 8,
            query_sha256: "ab",
            via: "test",
        }
    }

    /// Wait for the broker thread to record `n` PUBs on `subject`; the
    /// client's write returns before the broker has read it. Counting only
    /// `subject` matters: `connect` sends JetStream PUBs of its own.
    fn wait_for_pubs(b: &Broker, subject: &str, n: usize) -> Vec<(usize, String)> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let seen = b.pubs.lock().unwrap().clone();
            let on_subject = seen.iter().filter(|(_, s)| s == subject).count();
            if on_subject >= n || Instant::now() > deadline {
                return seen;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_denied_event_errors_once_then_is_not_sent_again() {
        let b = broker(OnPub::DenyEvents);
        let t = SwarmTransport::connect(&b.url).expect("handshake");
        let subject = "KANNAKA.events.memory.t1071-deny.recall";

        let first = t.publish_event(recall("t1071-deny")).expect_err("first must report the denial");
        assert!(
            matches!(&first, NatsError::Protocol(m) if m.contains(subject) && is_permissions_error(m)),
            "first error must name the subject and the violation: {first}"
        );

        let conns_after_first = b.conns.load(Ordering::SeqCst);
        assert_eq!(conns_after_first, 2, "main connection plus one probe");

        for _ in 0..3 {
            let again = t.publish_event(recall("t1071-deny")).expect_err("repeat must still be an error");
            assert!(matches!(again, NatsError::DeniedAgain(ref s) if s == subject), "got {again}");
            assert!(again.to_string().ends_with(DENIED_AGAIN_SUFFIX));
        }
        assert_eq!(
            b.conns.load(Ordering::SeqCst),
            conns_after_first,
            "a known denial must not open more probes"
        );
        let pubs = wait_for_pubs(&b, subject, 1);
        assert_eq!(
            pubs.iter().filter(|(_, s)| s == subject).count(),
            1,
            "only the probe's PUB may reach the wire: {pubs:?}"
        );

        // Other subjects on the same transport are untouched by the verdict.
        t.publish("KANNAKA.work.t1071", b"{}").expect("unrelated publish");
    }

    #[test]
    fn an_accepted_event_takes_the_plain_path_afterwards() {
        let b = broker(OnPub::Accept);
        let t = SwarmTransport::connect(&b.url).expect("handshake");
        let subject = "KANNAKA.events.memory.t1071-allow.recall";

        t.publish_event(recall("t1071-allow")).expect("accepted");
        t.publish_event(recall("t1071-allow")).expect("accepted");
        t.publish_event(recall("t1071-allow")).expect("accepted");

        assert_eq!(b.conns.load(Ordering::SeqCst), 2, "one probe, ever, for this subject");
        let pubs = wait_for_pubs(&b, subject, 3);
        let conns: Vec<usize> = pubs.iter().filter(|(_, s)| s == subject).map(|(c, _)| *c).collect();
        assert_eq!(conns, vec![1, 0, 0], "probe first, then the main connection: {pubs:?}");
    }

    /// The acceptance test from #1071: a request that arrives between the event
    /// PUB and the confirm PONG must still reach the subscriber. `swarm serve`
    /// publishes its recall event on the transport whose subscription delivers
    /// requests.
    #[test]
    fn a_request_arriving_mid_confirm_reaches_the_subscriber() {
        let b = broker(OnPub::InjectRequestOnMain);
        let t = SwarmTransport::connect(&b.url).expect("handshake");
        let mut sub = t.subscribe("KANNAKA.recall.t1071").expect("subscribe");
        sub.set_timeout(Some(Duration::from_secs(3))).unwrap();

        t.publish_event(recall("t1071-race")).expect("event accepted");

        let got = sub.next_message().expect("the request must not be consumed by the confirm");
        assert_eq!(got.subject, "KANNAKA.recall.t1071");
        assert_eq!(got.payload, b"request");
    }

    /// Control for the test above: confirming on the SUBSCRIBED connection,
    /// which is what a naive fix would do, loses the request. Without this the
    /// test above could pass for a reason unrelated to the probe connection.
    #[test]
    fn control_confirming_on_the_subscribed_connection_loses_the_request() {
        let b = broker(OnPub::InjectRequestOnMain);
        let t = SwarmTransport::connect(&b.url).expect("handshake");
        let mut sub = t.subscribe("KANNAKA.recall.t1071").expect("subscribe");
        sub.set_timeout(Some(Duration::from_millis(500))).unwrap();

        t.publish_raw_confirmed("KANNAKA.events.memory.t1071-control.recall", b"{}")
            .expect("accepted");

        assert!(
            sub.next_message().is_none(),
            "control failed: confirm on the subscribed socket did not eat the request, \
             so the mid-confirm test proves nothing"
        );
    }

    /// Review of #1072, finding 1: a probe that cannot connect must not be
    /// retried on every event, or each memory write waits out a connect.
    #[test]
    fn an_unreachable_probe_is_not_redialled_on_every_event() {
        let b = broker(OnPub::RefuseProbes);
        let t = SwarmTransport::connect(&b.url).expect("handshake");
        let subject = "KANNAKA.events.memory.t1071-refused.recall";

        for _ in 0..4 {
            // The first falls back to publish_raw on the main connection; so
            // do the rest, without dialling.
            t.publish_event(recall("t1071-refused")).expect("writes still succeed");
        }
        assert_eq!(
            b.conns.load(Ordering::SeqCst),
            2,
            "one refused probe, then backoff: main connection plus one dial"
        );
        let pubs = wait_for_pubs(&b, subject, 4);
        assert!(
            pubs.iter().filter(|(_, s)| s == subject).all(|(c, _)| *c == 0),
            "every event went out on the main connection: {pubs:?}"
        );
        let key = event_verdict_key(None, subject);
        assert_eq!(event_verdict(&key), None, "a refused dial is not a verdict");
    }

    /// Review of #1072, finding 2: an unanswered confirm must not be filed as
    /// Accepted, or a late refusal is never learned.
    #[test]
    fn an_unanswered_confirm_records_no_verdict() {
        let b = broker(OnPub::SilentProbes);
        let t = SwarmTransport::connect(&b.url).expect("handshake");
        let subject = "KANNAKA.events.memory.t1071-silent.recall";
        let key = event_verdict_key(None, subject);

        t.publish_event(recall("t1071-silent")).expect("silence is not a refusal");
        assert_eq!(event_verdict(&key), None, "silence is not an acceptance either");

        // Within the backoff, the next event does not dial again.
        t.publish_event(recall("t1071-silent")).expect("accepted");
        assert_eq!(b.conns.load(Ordering::SeqCst), 2, "no second probe inside the backoff");

        // After the backoff, it asks again.
        EVENT_PROBE_FAILED_AT
            .get()
            .expect("the first probe noted itself")
            .lock()
            .unwrap()
            .insert(key.clone(), Instant::now() - EVENT_PROBE_RETRY - Duration::from_secs(1));
        t.publish_event(recall("t1071-silent")).expect("accepted");
        assert_eq!(b.conns.load(Ordering::SeqCst), 3, "probes again once the backoff passes");
    }

    #[test]
    fn verdicts_are_per_identity() {
        let a = event_verdict_key(Some(&("hive".into(), "x".into())), "KANNAKA.events.memory.p.remember");
        let b = event_verdict_key(None, "KANNAKA.events.memory.p.remember");
        assert_ne!(a, b);
        assert!(record_event_verdict(&a, EventVerdict::Denied));
        assert!(!record_event_verdict(&a, EventVerdict::Accepted), "first verdict stands");
        assert_eq!(event_verdict(&a), Some(EventVerdict::Denied));
        assert_eq!(event_verdict(&b), None, "another identity has not been judged");
    }

    #[test]
    fn only_memory_events_are_gated() {
        assert!(is_memory_event_subject("KANNAKA.events.memory.prime.remember"));
        assert!(is_memory_event_subject("KANNAKA.events.memory.prime.forget"));
        assert!(!is_memory_event_subject("KANNAKA.events.substrate.absorb"));
        assert!(!is_memory_event_subject("KANNAKA.snapshots.prime.full"));
    }
}
