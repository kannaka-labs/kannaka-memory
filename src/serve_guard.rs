//! Serve guard — what a node will and will not spend on an inbound ask (#932).
//!
//! `swarm serve` subscribes to `KANNAKA.ask.broadcast`, which the anonymous
//! NATS identity may publish to. Before this module, an inbound ask reached
//! `agent::ask_notools_ex` behind nothing but a 0.4 resonance gate: a node
//! configured with a paid provider was a public, unmetered endpoint for anyone
//! on the bus.
//!
//! ## The invariant
//!
//! > A served (inbound) ask must never be able to spend without a ceiling, and
//! > must never let the caller choose what it costs.
//!
//! That is deliberately *not* ADR-0059 §3's literal wording ("an inbound ask is
//! pinned to local providers"). `kannaka-prime` — the node that *is* the public
//! `ask_kannaka` product — answers from a **remote** gateway
//! (`https://ninja-portal.com/v1`) on a virtual key already capped at $25/30d.
//! Pinning served asks to local providers would take the product off the air to
//! fix an exposure prime does not have. The ceiling is what matters, not where
//! the ceiling lives. See [`SpendPosture`].
//!
//! ## The four things this module decides
//!
//! 1. **The wire never chooses the route** — [`resolve_served_route`] derives
//!    provider and model from the node's own config and from nothing else. Any
//!    routing-shaped field on the envelope is collected by [`wire_route_fields`]
//!    so `serve` can log that it was ignored.
//! 2. **A per-requester rate limit** — [`ServeRateLimiter`], on by default.
//!    This is the actual abuse control in this PR. It is deliberately split in
//!    two: [`ServeRateLimiter::check`] before the work, and
//!    [`ServeRateLimiter::commit_global`] at the spend. An abuse control that a
//!    stranger can turn into an outage cheaper than the abuse is not a control,
//!    and metering the hourly ceiling before the resonance gate did exactly
//!    that — see `check`'s own doc comment.
//! 3. **`hops`, ceiling [`MAX_HOPS`]** — [`may_forward`] / [`outbound_hops`]. A
//!    hired ask never hires, so two brainless nodes cannot bounce one question
//!    between them forever.
//! 4. **Refuse to start unbounded** — [`spend_posture`] classifies the
//!    configured provider so `serve` can warn loudly (default) or refuse
//!    (opt-in, `KANNAKA_SERVE_REFUSE_UNBOUNDED=1`).
//!
//! Everything here is pure and takes its clock as a parameter, so all four are
//! testable without a broker, without a model and without a wall clock.

use serde_json::Value;
use std::collections::HashMap;

use crate::config::LlmConfig;

// ── 1. The wire never chooses the route ────────────────────────────────────

/// Envelope fields that a future router (#931) could mistake for routing input.
///
/// None of these has ever been honoured by the serve path, and this module
/// exists so none of them ever is. They are listed — rather than simply
/// ignored by omission — because "we happen not to read it" is not a property a
/// test can hold onto, and #931 adds a router right next to this code.
pub const WIRE_ROUTE_FIELDS: &[&str] = &[
    "provider",
    "model",
    "base_url",
    "api_key",
    "api_key_env",
    "kind",
    "route",
    "llm",
    "max_usd_per_day",
];

/// Which routing-shaped fields this envelope carried, in [`WIRE_ROUTE_FIELDS`]
/// order. Non-empty means a caller tried to steer what its ask costs us.
pub fn wire_route_fields(req: &Value) -> Vec<&'static str> {
    WIRE_ROUTE_FIELDS
        .iter()
        .copied()
        .filter(|f| req.get(*f).is_some_and(|v| !v.is_null()))
        .collect()
}

/// The provider and model a served ask will be answered with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServedRoute {
    pub provider: String,
    pub model: String,
    /// Routing-shaped fields the envelope carried and this node ignored.
    pub ignored_wire_fields: Vec<&'static str>,
}

/// Resolve the route for an inbound ask.
///
/// `req` is read **only** to report what was ignored. Provider and model come
/// from `llm` and from nothing else: same config in, same route out, whatever
/// the caller put on the wire. That is the whole of behaviour 1, and the
/// `served_route_ignores_wire_*` tests are what keep it true.
pub fn resolve_served_route(llm: &LlmConfig, req: &Value) -> ServedRoute {
    ServedRoute {
        provider: llm.provider.clone(),
        model: llm.model.clone(),
        ignored_wire_fields: wire_route_fields(req),
    }
}

// ── An ask that is not kept ────────────────────────────────────────────────

/// Environment variable listing the `from` ids (comma-separated, exact) that
/// may mark an ask `"keep": "none"`. Unset or blank: nobody may.
pub const UNKEPT_FROM_ENV: &str = "KANNAKA_ASK_UNKEPT_FROM";

/// Environment variable naming the bus server's monitoring address
/// (`http://127.0.0.1:8222`), read when an unkept ask arrives to say who is
/// listening. Loopback only. Unset: the line says "not checked".
pub const NATS_MONITOR_ENV: &str = "KANNAKA_NATS_MONITOR_URL";

/// Environment variable listing the sign-ins whose subscription to this node's
/// asks the bus server blocks by rule, and the day somebody last checked that:
/// `2026-12-27 ui_bridge,writer`. The monitoring pages show who subscribes and
/// not what is let through, so this is the operator's word, always shown with
/// its date. Without a readable date the whole value is ignored.
pub const SEATS_BLOCKED_ENV: &str = "KANNAKA_ASK_SEATS_BLOCKED";

/// The names in `hearing` with those listed in a [`SEATS_BLOCKED_ENV`] value
/// marked. Nobody is dropped: a blocked seat still reaches for the question.
pub fn mark_blocked(hearing: Vec<String>, value: &str) -> Vec<String> {
    let (date, names) = value.trim().split_once(char::is_whitespace).unwrap_or(("", ""));
    if chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_err() || date.len() != 10 {
        return hearing;
    }
    let blocked: Vec<&str> = names.split(',').map(str::trim).filter(|n| !n.is_empty()).collect();
    hearing
        .into_iter()
        .map(|n| if blocked.contains(&n.as_str()) { format!("{n} (blocked by rule, as checked {date})") } else { n })
        .collect()
}

/// How the line of an unkept ask starts. A proxy between this node and the
/// model can look for a line of the system message that starts like this and
/// leave its own logs empty too.
pub const UNKEPT_START: &str = "[not kept] This question carries the do-not-keep mark:";

/// The line an unkept ask puts in the system prompt, so that she knows what
/// the mark covers and what it does not. `question` and `answer` are
/// [`seats_hearing`]'s results for the subject the ask came in on and the one
/// the reply goes out on; `None` when that check was not made or failed.
pub fn unkept_line(question: Option<&[String]>, answer: Option<&[String]>) -> String {
    let seats = |found: Option<&[String]>| match found {
        None => "not checked".to_string(),
        Some([]) => "none found besides your own sign-in, which your serve and your city loop share".to_string(),
        Some(names) => names.join(", "),
    };
    let (question, answer) = (seats(question), seats(answer));
    format!(
        "{UNKEPT_START} neither it nor your answer goes in your short-term journal or the ask log. \
         Listening to the question when checked: {question}. Listening for your answer when checked: {answer}. \
         A seat that joined just after could be missed, and other seats may be allowed to listen. \
         Whether any listener keeps its own copy is unknown. \
         It also passes through the model that gives you words. What the model provider keeps is unknown."
    )
}

/// Whether a NATS subscription `pattern` receives messages on `subject`.
fn subject_matches(pattern: &str, subject: &str) -> bool {
    let mut p = pattern.split('.');
    let mut s = subject.split('.');
    loop {
        match (p.next(), s.next()) {
            (Some(">"), Some(_)) => return true,
            (Some("*"), Some(_)) => {}
            (Some(a), Some(b)) if a == b => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

/// Who is subscribed to `subject`, from the bus server's own monitoring pages:
/// `connz` (`subs=1&auth=1`), `routez` (`subs=1`) and `jsz`
/// (`streams=1&config=1`). `own_user` is left out. Names are sign-in names,
/// sorted, each once.
///
/// `None` whenever the pages do not settle it: a missing field, a page that
/// lists fewer connections than it counts, a link that counts subscriptions it
/// does not list. A partial list would read as a complete one.
pub fn seats_hearing(
    connz: &Value,
    routez: &Value,
    jsz: &Value,
    subject: &str,
    own_user: &str,
) -> Option<Vec<String>> {
    let mut names = std::collections::BTreeSet::new();
    let hears = |list: &Value| -> Option<bool> {
        let list = list.as_array()?;
        Some(list.iter().any(|s| s.as_str().is_some_and(|p| subject_matches(p, subject))))
    };
    let listed = |of: &Value| -> Option<bool> {
        let count = of.get("subscriptions")?.as_u64()?;
        match of.get("subscriptions_list") {
            Some(l) if l.as_array()?.len() as u64 >= count => hears(l),
            None if count == 0 => Some(false),
            _ => None,
        }
    };

    let conns = connz.get("connections")?.as_array()?;
    if (conns.len() as u64) < connz.get("total")?.as_u64()? {
        return None;
    }
    for c in conns {
        if listed(c)? {
            let user = c.get("authorized_user").and_then(|u| u.as_str()).unwrap_or("").trim();
            if user.is_empty() {
                names.insert("a seat without a name".to_string());
            } else if user != own_user {
                names.insert(crate::sanitize_display(user).to_string());
            }
        }
    }
    let routes = routez.get("num_routes")?.as_u64()?;
    if routes > 0 {
        let links = routez.get("routes")?.as_array()?;
        if (links.len() as u64) < routes {
            return None;
        }
        for r in links {
            if listed(r)? {
                let at = r.get("remote_name").and_then(|n| n.as_str()).unwrap_or("another server");
                names.insert(format!("a seat on {}", crate::sanitize_display(at)));
            }
        }
    }
    if jsz.get("streams")?.as_u64()? > 0 {
        let mut seen = 0;
        for account in jsz.get("account_details")?.as_array()? {
            for stream in account.get("stream_detail").and_then(|s| s.as_array()).into_iter().flatten() {
                seen += 1;
                let config = stream.get("config")?;
                if config.get("subjects").map_or(Some(false), hears)? {
                    let name = stream.get("name").and_then(|n| n.as_str()).unwrap_or("?");
                    names.insert(format!("the stream {} (which stores it)", crate::sanitize_display(name)));
                }
            }
        }
        if seen < jsz.get("streams")?.as_u64()? {
            return None;
        }
    }
    Some(names.into_iter().collect())
}

/// [`seats_hearing`] over the pages at `monitor` right now. `None` when the
/// address is not on this machine or any page does not load or parse.
pub fn seats_hearing_now(monitor: &str, subject: &str, own_user: &str) -> Option<Vec<String>> {
    let base = monitor.trim().trim_end_matches('/');
    if !is_local_base_url(base) {
        return None;
    }
    let page = |path: &str| -> Option<Value> {
        ureq::get(&format!("{base}/{path}"))
            .timeout(std::time::Duration::from_secs(2))
            .call()
            .ok()?
            .into_json()
            .ok()
    };
    seats_hearing(
        &page("connz?subs=1&auth=1&limit=4096")?,
        &page("routez?subs=1")?,
        &page("jsz?streams=1&config=1")?,
        subject,
        own_user,
    )
}

/// The ids in an [`UNKEPT_FROM_ENV`] value.
pub fn unkept_from_value(raw: Option<String>) -> Vec<String> {
    raw.unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Whether this ask is kept in the journal and the ask log.
///
/// `Ok(true)`: no `keep` field, today's behaviour. `Ok(false)`: `"keep":
/// "none"` from a listed id on a directed ask. Everything else that carries
/// the field is `Err` with the refusal to send back: an asker who wanted an
/// ask left out must never have it kept without being told.
///
/// The list exists because the journal is the agent's own record of what she
/// was asked, and any asker could otherwise stay out of it. `from` is
/// caller-declared, so the list bounds honest callers and does not prove who
/// asked.
pub fn ask_is_kept(
    req: &Value,
    from: &str,
    is_broadcast: bool,
    unkept_from: &[String],
) -> Result<bool, &'static str> {
    match req.get("keep") {
        None => Ok(true),
        Some(v) if v.as_str() != Some("none") => {
            Err("`keep` accepts only \"none\"; nothing was asked and nothing was kept")
        }
        Some(_) if is_broadcast => {
            Err("a broadcast ask cannot be left out of the record; nothing was asked and nothing was kept")
        }
        Some(_) if !unkept_from.iter().any(|id| id == from) => {
            Err("this node does not take unkept asks from this id; nothing was asked and nothing was kept")
        }
        Some(_) => Ok(false),
    }
}

// ── 3. hops: a hired ask never hires ───────────────────────────────────────

/// How many times an ask may be forwarded between nodes. One node may hire a
/// second; the second may not hire a third.
pub const MAX_HOPS: u32 = 1;

/// Every hop count at or above this one means the same thing — do not forward —
/// so a wire value is clamped here rather than carried through the code as the
/// number a stranger chose.
pub const HOPS_CLAMP: u32 = MAX_HOPS + 1;

/// The hop count an envelope declares. A missing, non-numeric or negative field
/// is 0 — an envelope written before this field existed is a first-hop ask, and
/// must keep working exactly as it always did.
///
/// The clamp is [`HOPS_CLAMP`], not `u32::MAX`. An earlier revision clamped to
/// `u32::MAX` while `u32::MAX` was also the in-band sentinel for "this process
/// is not serving anything", so a wire value of `4294967295` round-tripped
/// through [`set_serving_hops`] and came back as "I originated this ask" — a
/// forged number reinstating the hop budget it was supposed to exhaust. The
/// sentinel is gone (see [`serving_hops`]) and the clamp no longer reaches it;
/// both halves of that bug are closed independently, because the wire is the
/// threat model and reasoning about the values *this* code produces is not a
/// defence against values it merely receives.
pub fn hops_of(req: &Value) -> u32 {
    req.get("hops")
        .and_then(|v| v.as_u64())
        .unwrap_or(0)
        .min(HOPS_CLAMP as u64) as u32
}

/// May a node holding an ask at `inbound` hops forward it to another node?
///
/// Answering locally is always allowed — that is what terminates the chain.
/// Only *re-hiring* is capped.
pub fn may_forward(inbound: u32) -> bool {
    inbound < MAX_HOPS
}

/// The `hops` value to stamp on an ask this node is sending. `None` = this node
/// originated the ask.
pub fn outbound_hops(inbound: Option<u32>) -> u32 {
    match inbound {
        None => 0,
        Some(h) => h.saturating_add(1),
    }
}

/// Hop count of the served ask this process is currently answering, or `None`
/// when it is not serving one.
///
/// A process-wide cell rather than a parameter because the outbound publisher
/// ([`crate`]'s `ask --remote` handler) and the serve loop do not share a call
/// stack.
///
/// `Option<u32>` behind a mutex, **not** an atomic with an in-band sentinel.
/// "Not serving" and "serving an ask whose hop count happens to equal the
/// sentinel" are different facts, and a wire-supplied number must never be able
/// to become the first by spelling the second. The type keeps them apart, so no
/// clamp anywhere else in this module can reintroduce the collision.
static SERVING_HOPS: std::sync::Mutex<Option<u32>> = std::sync::Mutex::new(None);

/// Mark this process as answering a served ask at `hops` (or, with `None`, as
/// no longer serving one). Call it around the answer, not around the whole loop.
pub fn set_serving_hops(hops: Option<u32>) {
    // A poisoned lock means some other thread panicked mid-update. The cell is
    // one `Option<u32>` with no invariant spanning two fields, so recovering
    // the value is sound — and failing closed here would be worse than the
    // panic it inherited: `serve` would stop being able to say it is serving.
    let mut cell = SERVING_HOPS.lock().unwrap_or_else(|e| e.into_inner());
    *cell = hops;
}

/// The hop count of the ask being served right now, if any.
pub fn serving_hops() -> Option<u32> {
    *SERVING_HOPS.lock().unwrap_or_else(|e| e.into_inner())
}

// ── 2. Per-requester rate limit ────────────────────────────────────────────

/// Window the per-requester and global counters roll over on.
pub const WINDOW_SECS: u64 = 3600;

/// Asks one requester may have answered per hour before this node declines.
///
/// **Not calibrated against a measured prime load**: no JetStream stream
/// captures `KANNAKA.ask.>`, so there is no history to derive a real rate from.
/// 60/hour is one ask a minute sustained — comfortably above what the public
/// `ask_kannaka` tool drives and far below a drain loop. An operator who finds
/// it low raises it with `KANNAKA_SERVE_ASKS_PER_HOUR`; `serve` prints both
/// numbers at startup so the knob is discoverable from the log alone.
pub const DEFAULT_ASKS_PER_HOUR: u32 = 60;

/// Asks this node answers per hour across *all* requesters. The backstop for
/// the identity problem below: a caller who rotates identity gets past the
/// per-requester limit and lands here.
pub const DEFAULT_ASKS_PER_HOUR_TOTAL: u32 = 300;

/// Requesters tracked at once. A caller who rotates `from` on every ask would
/// otherwise grow this map without bound — the rate limit's own memory becoming
/// the DoS. Past this, new identities are refused rather than recorded.
pub const MAX_TRACKED_REQUESTERS: usize = 4096;

/// Longest requester id this node will store verbatim, in bytes.
///
/// A cap on the *number* of tracked requesters bounds entries, not bytes, and
/// the bytes are the ones an attacker picks: `from` comes off the wire and the
/// broker's `max_payload` is 64MB (`config/nats-accounts.conf`), so ~85 asks
/// under distinct 64MB ids would retain ~5.4GB — more than O1 has, and well
/// inside a 300/hour ceiling. Anything longer than this is replaced by a hash
/// of itself, which bounds what one entry can retain to a constant while
/// keeping two different long ids in two different buckets.
pub const MAX_REQUESTER_ID_BYTES: usize = 128;

/// Bound on the bytes one tracked requester can retain: two capped components
/// plus their tags. Multiplied by [`MAX_TRACKED_REQUESTERS`] this is the
/// limiter's whole memory footprint, and it is what
/// [`ServeRateLimiter::tracked_bytes`] measures.
pub const MAX_REQUESTER_KEY_BYTES: usize = 2 * MAX_REQUESTER_ID_BYTES + 16;

/// Identity this node will rate-limit an inbound ask against.
///
/// **Both inputs are chosen by the caller.** NATS core carries no publisher
/// identity on a message — `NatsMessage` has a subject, a payload and a
/// reply-to, and nothing else — so there is no authenticated user to key on,
/// even when the connection itself was authenticated. What is available:
///
/// - `from`, the id the envelope declares. Honest clients set their agent id;
///   an anonymous caller sets whatever it likes.
/// - the reply inbox, `_INBOX.<tag>.<pid>.<uuid>.<nonce>`. The uuid and nonce
///   are fresh per request, so only the `_INBOX.<tag>.<pid>` prefix is stable —
///   stable across one calling *process*, rotated by restarting it.
///
/// The key is **the pair**, not whichever is present. Keying on `from` alone
/// was not merely evadable, it was aimable: three asks declaring
/// `from = "kannaka-prime"` exhausted that peer's bucket, so any caller could
/// spend an honest neighbour's quota by claiming its name. Keying on the inbox
/// alone has the same shape, because `reply_to` is caller-chosen too. Requiring
/// both means a caller can only exhaust the bucket it actually owns unless it
/// also guesses the victim's calling process — strictly harder than either
/// half, and the most this layer can do.
///
/// Because it is the most this layer can do, say the rest plainly: **there is
/// no unforgeable identity on this path.** NATS core attaches none to a message
/// even on an authenticated connection. So the per-requester limit is not
/// meaningful on its own — it raises the cost of abuse and keeps honest
/// neighbours from spending each other's quota. The hourly total is the bound
/// that holds against a determined caller. The startup banner says this too.
///
/// Every returned key is at most [`MAX_REQUESTER_KEY_BYTES`] bytes, whatever
/// the caller sent — see [`bounded_id`].
pub fn requester_key(from: Option<&str>, reply_to: Option<&str>) -> String {
    let declared = from
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "?")
        .map(bounded_id)
        .unwrap_or_else(|| "-".to_string());
    let inbox = reply_to
        .map(|r| bounded_id(&inbox_identity(r)))
        .unwrap_or_else(|| "-".to_string());
    format!("inbox:{inbox}+from:{declared}")
}

/// Is this reply subject one a serving node will publish to?
///
/// Only `_INBOX.<something>` — the subject space NATS reserves for request
/// inboxes — and never a wildcard.
///
/// `reply_to` comes off the wire, so without this a stranger can aim any of
/// this handler's replies at a third party, or at an ordinary subject. The
/// sharp edge is not volume (a refusal is ~110 bytes against a ~30-byte ask)
/// but **privilege**: the serving node authenticates with publish `>`, while
/// `anon` is explicitly denied publish on `KANNAKA.work.>`, `KANNAKA.inbox.>`
/// and the JetStream admin subjects (`config/nats-accounts.conf`). Reflecting
/// through a serving node is therefore a way to emit onto subjects the caller
/// may not publish to itself.
///
/// This guard runs before every reply in the handler, including the two that
/// predate this work (`bad json`, `empty text`), so it closes the primitive
/// rather than only the refusal this change added.
///
/// The first token is `_INBOX`, or `_INBOX_<name>` with `<name>` 1 to 64 of
/// `A-Z a-z 0-9 _ -`: a requester whose broker gives each user its own inbox
/// prefix (`KANNAKA_NATS_INBOX_PREFIX`, see `nats::INBOX_PREFIX_ENV`) names
/// such a subject. Nothing but a reply inbox starts with either.
pub fn is_valid_reply_inbox(reply_to: &str) -> bool {
    let Some((first, rest)) = reply_to.split_once('.') else {
        return false;
    };
    let first_ok = first == "_INBOX"
        || first.strip_prefix("_INBOX_").is_some_and(|name| {
            !name.is_empty()
                && name.len() <= 64
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        });
    first_ok && !rest.is_empty() && !reply_to.contains(['*', '>', ' ', '\t', '\r', '\n'])
}

/// Is this declared id short enough to be worth answering at all?
///
/// `requester_key` never stores an oversized id, so this is not what bounds the
/// limiter — `serve` uses it to refuse an absurd envelope before it costs a
/// recall, and because an id that long is not a name, it is a payload.
pub fn id_is_oversized(from: &str) -> bool {
    from.len() > MAX_REQUESTER_ID_BYTES
}

/// An id capped at [`MAX_REQUESTER_ID_BYTES`] bytes.
///
/// Short ids pass through unchanged, so the common case stays readable in the
/// log. A long one becomes `#<32 hex>` — a hash, not a truncation, because
/// truncating to a shared prefix would let one caller choose which *other*
/// caller's bucket to exhaust by prefixing its id.
pub fn bounded_id(id: &str) -> String {
    if id.len() <= MAX_REQUESTER_ID_BYTES {
        return id.to_string();
    }
    let digest = blake3::hash(id.as_bytes());
    format!("#{}", &digest.to_hex().as_str()[..32])
}

/// The stable prefix of a reply inbox: `_INBOX.<tag>.<pid>`. Anything past the
/// third token is fresh per request and would make every ask a new identity.
///
/// The tokens themselves are wire-sized, so the result still goes through
/// [`bounded_id`] before it is stored.
pub fn inbox_identity(reply_to: &str) -> String {
    reply_to
        .split('.')
        .take(3)
        .collect::<Vec<_>>()
        .join(".")
}

/// What the limiter decided about one inbound ask.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RateDecision {
    /// Answer it.
    Allow,
    /// This requester is over [`ServeRateLimiter::per_requester`] for the hour.
    Requester {
        limit: u32,
        /// First refusal for this requester in this window. `serve` logs on
        /// `true` only, so a caller hammering the bus produces one line an
        /// hour, not one line an ask.
        first_in_window: bool,
        /// Seconds until this requester's window ends, 1 to [`WINDOW_SECS`].
        retry_after_secs: u64,
    },
    /// The node is over its hourly ceiling across all requesters.
    Global {
        limit: u32,
        first_in_window: bool,
        /// Seconds until the node's window ends, 1 to [`WINDOW_SECS`].
        retry_after_secs: u64,
    },
}

impl RateDecision {
    pub fn is_allow(&self) -> bool {
        matches!(self, RateDecision::Allow)
    }

    /// Short, polite sentence for the requester. Names no internal state beyond
    /// the limit it hit — a refusal is not a reconnaissance surface.
    pub fn refusal_text(&self) -> Option<String> {
        match self {
            RateDecision::Allow => None,
            RateDecision::Requester { limit, .. } => Some(format!(
                "rate limited: this node answers at most {limit} asks per requester per hour. Try again later."
            )),
            RateDecision::Global { limit, .. } => Some(format!(
                "rate limited: this node answers at most {limit} asks per hour in total. Try again later."
            )),
        }
    }

    /// Which limit refused the ask: `"requester"` or `"total"`.
    pub fn limited_by(&self) -> Option<&'static str> {
        match self {
            RateDecision::Allow => None,
            RateDecision::Requester { .. } => Some("requester"),
            RateDecision::Global { .. } => Some("total"),
        }
    }

    /// Seconds left in the window that refused the ask.
    pub fn retry_after_secs(&self) -> Option<u64> {
        match self {
            RateDecision::Allow => None,
            RateDecision::Requester { retry_after_secs, .. }
            | RateDecision::Global { retry_after_secs, .. } => Some(*retry_after_secs),
        }
    }

    /// The whole reply a refused asker gets, `node` being this node's id.
    ///
    /// `error` is the sentence of [`refusal_text`](Self::refusal_text),
    /// unchanged, because clients match it. The other three fields are for a
    /// program: `refused` is always `"limit"`, so a client can tell a refusal
    /// from an answer and from silence without reading the sentence.
    pub fn refusal_reply(&self, node: &str) -> Option<Value> {
        Some(serde_json::json!({
            "from": node,
            "error": self.refusal_text()?,
            "refused": "limit",
            "limited_by": self.limited_by()?,
            "retry_after_secs": self.retry_after_secs()?,
        }))
    }
}

#[derive(Debug, Clone)]
struct Bucket {
    window_start: u64,
    count: u32,
    refusal_logged: bool,
}

impl Bucket {
    fn new(now: u64) -> Self {
        Self { window_start: now, count: 0, refusal_logged: false }
    }

    /// Roll the window if it has expired. A clock that jumped backwards
    /// (`now < window_start`) also rolls — the alternative is a counter frozen
    /// at its limit until the clock catches up.
    fn roll(&mut self, now: u64) {
        let expired = now < self.window_start || now - self.window_start >= WINDOW_SECS;
        if expired {
            *self = Bucket::new(now);
        }
    }

    /// Seconds until this window ends. Call it after [`roll`](Self::roll), so
    /// the result is 1 to [`WINDOW_SECS`].
    fn secs_left(&self, now: u64) -> u64 {
        WINDOW_SECS.saturating_sub(now.saturating_sub(self.window_start)).max(1)
    }

    /// Record a refusal; returns true the first time in this window.
    fn mark_refused(&mut self) -> bool {
        let first = !self.refusal_logged;
        self.refusal_logged = true;
        first
    }
}

/// Per-requester and global hourly ceilings for a serving node.
///
/// Counts **answers attempted**, not tokens: this PR has no per-call cost
/// accounting (that arrives with the providers table, #931), so an ask is the
/// unit it can actually meter.
#[derive(Debug)]
pub struct ServeRateLimiter {
    per_requester: u32,
    /// Hourly limits for declared `from` names that differ from
    /// `per_requester`. See [`PER_NAME_ENV`].
    per_name: HashMap<String, u32>,
    /// Entries of [`PER_NAME_ENV`] that were not understood and so not used.
    per_name_ignored: Vec<String>,
    global_limit: u32,
    requesters: HashMap<String, Bucket>,
    global: Bucket,
}

impl ServeRateLimiter {
    pub fn new(per_requester: u32, global_limit: u32) -> Self {
        Self {
            per_requester,
            per_name: HashMap::new(),
            per_name_ignored: Vec::new(),
            global_limit,
            requesters: HashMap::new(),
            global: Bucket::new(0),
        }
    }

    /// The same limiter with the per-name limits of a [`PER_NAME_ENV`] value.
    pub fn with_per_name(mut self, value: &str) -> Self {
        let (limits, ignored) = per_name_limits(value);
        self.per_name = limits;
        self.per_name_ignored = ignored;
        self
    }

    /// Limits from the environment, falling back to the documented defaults.
    /// A malformed or zero value is ignored rather than treated as "refuse
    /// everything" — a typo in a unit file must not silently take a node off
    /// the air.
    pub fn from_env() -> Self {
        Self::new(
            env_limit("KANNAKA_SERVE_ASKS_PER_HOUR", DEFAULT_ASKS_PER_HOUR),
            env_limit("KANNAKA_SERVE_ASKS_PER_HOUR_TOTAL", DEFAULT_ASKS_PER_HOUR_TOTAL),
        )
        .with_per_name(&std::env::var(PER_NAME_ENV).unwrap_or_default())
    }

    pub fn per_requester(&self) -> u32 {
        self.per_requester
    }

    pub fn global_limit(&self) -> u32 {
        self.global_limit
    }

    /// The per-name limits as `name=number`, sorted by name. For the startup
    /// line.
    pub fn per_name(&self) -> Vec<String> {
        let mut list: Vec<String> = self.per_name.iter().map(|(n, l)| format!("{n}={l}")).collect();
        list.sort();
        list
    }

    /// The [`PER_NAME_ENV`] entries that were ignored. For the startup line.
    pub fn per_name_ignored(&self) -> &[String] {
        &self.per_name_ignored
    }

    /// Asks per hour for one requester declaring `from`. The name is looked up
    /// whole: a name that only contains a listed one gets the common limit.
    pub fn limit_for(&self, from: Option<&str>) -> u32 {
        from.and_then(|name| self.per_name.get(name).copied()).unwrap_or(self.per_requester)
    }

    /// Decide one inbound ask.
    ///
    /// Counts it against **the requester's** bucket when the answer is yes, and
    /// leaves the global bucket alone: the global ceiling is committed by
    /// [`commit_global`](Self::commit_global), at the point the ask actually
    /// reaches the model.
    ///
    /// That split is the whole design, and getting it wrong made the control
    /// worse than the problem. `swarm serve` decides whether to answer a
    /// broadcast at all with a resonance gate *after* this call. If this
    /// function committed the global bucket, a stranger publishing ~30-byte
    /// non-resonant asks — every one silently dropped by that gate, none of
    /// them costing a token — would still burn the node's hourly ceiling at one
    /// ask every twelve seconds and take the public `ask_kannaka` off the air
    /// for everybody. An abuse control that a 30-byte publish can turn into an
    /// outage is a cheaper attack than the one it was written to stop.
    ///
    /// The per-requester bucket *is* committed here, because everything past
    /// this point costs a full recall against the medium on a 1-vCPU hub. That
    /// is CPU the caller spends on itself, and it denies nobody else.
    ///
    /// The global ceiling is still *checked* first, so a caller who rotates
    /// identity cannot seed a hundred fresh buckets past an exhausted node.
    ///
    /// `from` is the name the envelope declares, as it came off the wire. It
    /// picks the number ([`limit_for`](Self::limit_for)) and nothing else: the
    /// bucket is still `key`, and the key is never searched for a name.
    pub fn check(&mut self, key: &str, from: Option<&str>, now_secs: u64) -> RateDecision {
        self.global.roll(now_secs);
        if self.global.count >= self.global_limit {
            let first = self.global.mark_refused();
            return RateDecision::Global {
                limit: self.global_limit,
                first_in_window: first,
                retry_after_secs: self.global.secs_left(now_secs),
            };
        }

        // Drop expired entries before consulting capacity, so an hour of
        // honest traffic never counts against a rotating attacker's budget.
        if self.requesters.len() >= MAX_TRACKED_REQUESTERS {
            self.requesters
                .retain(|_, b| now_secs >= b.window_start && now_secs - b.window_start < WINDOW_SECS);
        }
        // Still full: make room by evicting the bucket whose window started
        // first. Refusing every untracked key instead let one caller with 4096
        // throwaway ids lock every NEW caller out for the whole window — the
        // cheap outage this limiter exists to prevent (#1124). Memory stays
        // bounded either way; a rotating caller only resets its own oldest
        // buckets, and the global ceiling above still bounds the total.
        if !self.requesters.contains_key(key) && self.requesters.len() >= MAX_TRACKED_REQUESTERS {
            if let Some(oldest) = self
                .requesters
                .iter()
                .min_by_key(|(_, b)| b.window_start)
                .map(|(k, _)| k.clone())
            {
                self.requesters.remove(&oldest);
            }
        }

        let limit = self.limit_for(from);
        let bucket = self
            .requesters
            .entry(key.to_string())
            .or_insert_with(|| Bucket::new(now_secs));
        bucket.roll(now_secs);
        if bucket.count >= limit {
            let first = bucket.mark_refused();
            return RateDecision::Requester {
                limit,
                first_in_window: first,
                retry_after_secs: bucket.secs_left(now_secs),
            };
        }

        bucket.count += 1;
        RateDecision::Allow
    }

    /// Commit one ask against the hourly ceiling. Call it where the spend
    /// happens — after every gate that could still drop the ask, immediately
    /// before the model call — so the ceiling bounds what it claims to bound.
    pub fn commit_global(&mut self, now_secs: u64) {
        self.global.roll(now_secs);
        self.global.count = self.global.count.saturating_add(1);
    }

    /// Requesters currently tracked. For the log line only.
    pub fn tracked(&self) -> usize {
        self.requesters.len()
    }

    /// Bytes the tracked keys retain. The cap that matters is this one, not the
    /// entry count: entries are bounded by [`MAX_TRACKED_REQUESTERS`], but the
    /// bytes inside them come off the wire, so a test that counts entries would
    /// pass while the map held gigabytes.
    pub fn tracked_bytes(&self) -> usize {
        self.requesters.keys().map(|k| k.len()).sum()
    }

    /// Asks committed against the hourly ceiling in the current window.
    pub fn global_committed(&self) -> u32 {
        self.global.count
    }
}

fn env_limit(var: &str, default: u32) -> u32 {
    match std::env::var(var) {
        Ok(v) => v.trim().parse::<u32>().ok().filter(|n| *n > 0).unwrap_or(default),
        Err(_) => default,
    }
}

/// Environment variable giving some declared `from` names their own hourly
/// limit: `city-private=300`, more than one separated by commas. Every other
/// requester keeps `KANNAKA_SERVE_ASKS_PER_HOUR`.
///
/// **The name is declared by the caller**, like everything else a requester is
/// keyed on (see [`requester_key`]): anyone on the bus who declares a listed
/// name gets its number, per calling process. So a higher number here is only
/// as safe as the hourly total, which still stops everybody.
pub const PER_NAME_ENV: &str = "KANNAKA_SERVE_ASKS_PER_HOUR_FOR";

/// The limits in a [`PER_NAME_ENV`] value, and the entries that were ignored.
///
/// An entry is ignored when it has no `=`, no name, a name no requester can
/// declare (`?`, or longer than [`MAX_REQUESTER_ID_BYTES`]), or a number that
/// is zero or not a number: as with the other two limits, a typo must not take
/// anybody off the air. The rest of the list still counts. A name given twice
/// keeps its last number.
pub fn per_name_limits(value: &str) -> (HashMap<String, u32>, Vec<String>) {
    let mut limits = HashMap::new();
    let mut ignored = Vec::new();
    for entry in value.split(',').map(str::trim).filter(|e| !e.is_empty()) {
        let parsed = entry.rsplit_once('=').and_then(|(name, number)| {
            let name = name.trim();
            let limit = number.trim().parse::<u32>().ok().filter(|n| *n > 0)?;
            (!name.is_empty() && name != "?" && !id_is_oversized(name)).then_some((name, limit))
        });
        match parsed {
            Some((name, limit)) => {
                limits.insert(name.to_string(), limit);
            }
            None => ignored.push(entry.to_string()),
        }
    }
    (limits, ignored)
}

// ── 4. Refuse to start unbounded ───────────────────────────────────────────

/// Can this node's configured provider spend money, and is that spend bounded?
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpendPosture {
    /// Nothing to spend: no provider, or a local model on this box.
    Free { why: &'static str },
    /// A keyed provider with a ceiling the operator has declared.
    Capped { how: String },
    /// A keyed provider with no declared ceiling, reached through a gateway the
    /// operator interposed — a `base_url` that is neither this box nor the
    /// vendor's own API host.
    ///
    /// This is `kannaka-prime`'s shape, and a gateway is where budgets live: the
    /// operator put something in front of the vendor, and a virtual key with a
    /// cap is the usual reason. That is evidence, not proof, so this still says
    /// something — it just does not shout. Shouting at the one node everybody
    /// watches, about a key that *is* capped, is how a banner stops being read.
    UndeclaredGateway { base_url: String },
    /// A keyed provider with no declared ceiling, against the vendor's own API.
    /// This is the #932 exposure at its plainest: every anonymous broadcast this
    /// node answers spends the operator's money against no stated limit and
    /// nothing in between.
    Unbounded,
}

impl SpendPosture {
    /// The vendor-direct, no-ceiling case — the one that gets the loud banner.
    pub fn is_unbounded(&self) -> bool {
        matches!(self, SpendPosture::Unbounded)
    }

    /// This node can spend and has declared no ceiling *here*, whether or not
    /// something upstream caps it. What `KANNAKA_SERVE_REFUSE_UNBOUNDED` acts on.
    pub fn declares_no_ceiling(&self) -> bool {
        matches!(self, SpendPosture::Unbounded | SpendPosture::UndeclaredGateway { .. })
    }
}

/// Classify the configured provider.
///
/// `key_present` is passed in rather than read here so the decision stays pure;
/// [`api_key_present`] is the thin impure wrapper `serve` actually calls.
///
/// The order of the tests matters. `provider = "openai"` says nothing on its
/// own: the installer writes it for both the hosted gateway and a local Ollama
/// brain on `localhost:11434` (ADR-0059 §3 migrates by `(base_url, model)` for
/// exactly this reason), so the base URL decides before the provider string does.
pub fn spend_posture(llm: &LlmConfig, key_present: bool) -> SpendPosture {
    match llm.provider.as_str() {
        "" | "none" => return SpendPosture::Free { why: "no provider configured" },
        "ollama" => return SpendPosture::Free { why: "ollama is a local model" },
        _ => {}
    }
    if is_local_base_url(&llm.base_url) {
        return SpendPosture::Free { why: "base_url is on this box" };
    }
    if !key_present {
        return SpendPosture::Free { why: "no API key — this node cannot spend" };
    }
    // A ceiling of zero or less is not a ceiling; treat it as undeclared rather
    // than as "spend nothing", which is not what this PR enforces either way.
    if let Some(usd) = llm.max_usd_per_day.filter(|v| *v > 0.0) {
        return SpendPosture::Capped { how: format!("declared max_usd_per_day = ${usd:.2}") };
    }
    if llm.externally_capped {
        return SpendPosture::Capped {
            how: "operator declares the key is capped upstream (externally_capped = true)".to_string(),
        };
    }
    if !is_vendor_api_host(&llm.base_url) {
        return SpendPosture::UndeclaredGateway { base_url: llm.base_url.clone() };
    }
    SpendPosture::Unbounded
}

/// Does this `base_url` point at the model vendor's own API, rather than at
/// something the operator put in front of it?
///
/// Empty counts as vendor: `client_from_config` fills in `api.anthropic.com` /
/// `api.openai.com` for an empty `base_url`, so an unset URL is the vendor
/// direct. Callers reach here only after the local check, so a gateway on this
/// box has already been classified as free.
pub fn is_vendor_api_host(base_url: &str) -> bool {
    let u = base_url.trim();
    if u.is_empty() {
        return true;
    }
    let after_scheme = u.split("://").nth(1).unwrap_or(u);
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority
        .rsplit('@')
        .next()
        .unwrap_or(authority)
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        host.as_str(),
        "api.anthropic.com" | "api.openai.com" | "anthropic.com" | "openai.com"
    )
}

/// Is this base URL served from the machine `serve` runs on?
///
/// Empty counts as local only for providers that default to a local daemon;
/// callers reach here after the `ollama` arm, and an empty `base_url` on
/// `openai`/`anthropic` means the vendor's own host, so empty is **not** local.
pub fn is_local_base_url(url: &str) -> bool {
    let u = url.trim();
    if u.is_empty() {
        return false;
    }
    let after_scheme = u.split("://").nth(1).unwrap_or(u);
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    // Strip the port, taking care not to cut an unbracketed IPv6 literal.
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or(rest)
    } else {
        authority.split(':').next().unwrap_or(authority)
    };
    matches!(
        host.to_ascii_lowercase().as_str(),
        "localhost" | "127.0.0.1" | "0.0.0.0" | "::1" | "host.docker.internal"
    ) || host.starts_with("127.")
}

/// Whether `cfg.llm` has an API key available, from the config or from the same
/// environment variables [`crate::agent::client_from_config`] reads. Impure by
/// design; kept next to [`spend_posture`] so the two cannot drift.
pub fn api_key_present(llm: &LlmConfig) -> bool {
    if !llm.api_key.is_empty() {
        return true;
    }
    let vendor_var = match llm.provider.as_str() {
        "anthropic" => "ANTHROPIC_API_KEY",
        "openai" => "OPENAI_API_KEY",
        _ => "",
    };
    (!vendor_var.is_empty() && std::env::var(vendor_var).is_ok_and(|v| !v.is_empty()))
        || std::env::var("KANNAKA_LLM_API_KEY").is_ok_and(|v| !v.is_empty())
}

/// Has the operator opted in to `serve` refusing to start when the posture is
/// [`SpendPosture::Unbounded`]?
///
/// Opt-in, never the default. `kannaka-prime` upgrades to this build the moment
/// it is deployed; a hard refusal on by default would take the public
/// `ask_kannaka` product off the air to close an exposure prime does not have
/// (its key is capped upstream). A loud warning plus the rate limit is the
/// default; the hard stop is for operators who want it.
pub fn refuse_unbounded_requested() -> bool {
    matches!(
        std::env::var("KANNAKA_SERVE_REFUSE_UNBOUNDED").as_deref(),
        Ok("1") | Ok("true") | Ok("yes")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// `SERVING_HOPS` is process-wide and `cargo test` runs tests in parallel
    /// threads, so the two tests that write it must not interleave.
    static CELL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn llm(provider: &str, model: &str, base_url: &str) -> LlmConfig {
        LlmConfig {
            provider: provider.to_string(),
            model: model.to_string(),
            api_key: String::new(),
            base_url: base_url.to_string(),
            max_usd_per_day: None,
            externally_capped: false,
            timeout_secs: crate::config::default_llm_timeout_secs(),
        }
    }

    // ── 1. the wire never chooses the route ────────────────────────────────

    #[test]
    fn served_route_ignores_wire_provider_and_model() {
        let cfg = llm("openai", "kannaka-claude-haiku", "https://ninja-portal.com/v1");
        let plain = json!({ "from": "someone", "text": "hello" });
        let steered = json!({
            "from": "someone",
            "text": "hello",
            "provider": "anthropic",
            "model": "claude-opus-5",
            "kind": "reason",
            "route": ["anthropic", "openai"],
            "api_key": "sk-not-yours",
        });

        let a = resolve_served_route(&cfg, &plain);
        let b = resolve_served_route(&cfg, &steered);

        assert_eq!(a.provider, "openai");
        assert_eq!(a.model, "kannaka-claude-haiku");
        assert_eq!(
            (a.provider.as_str(), a.model.as_str()),
            (b.provider.as_str(), b.model.as_str()),
            "an ask carrying routing fields must be answered by the configured provider"
        );
        assert!(a.ignored_wire_fields.is_empty());
        assert_eq!(
            b.ignored_wire_fields,
            vec!["provider", "model", "api_key", "kind", "route"],
            "serve must be able to say which fields it ignored"
        );
    }

    #[test]
    fn wire_route_fields_ignores_nulls_and_unrelated_keys() {
        let req = json!({ "text": "hi", "mode": "attention", "provider": null, "hops": 0 });
        assert!(wire_route_fields(&req).is_empty());
    }

    // ── 3. hops ────────────────────────────────────────────────────────────

    #[test]
    fn missing_hops_is_zero_so_old_envelopes_still_work() {
        assert_eq!(hops_of(&json!({ "text": "hi" })), 0);
        assert_eq!(hops_of(&json!({ "text": "hi", "hops": null })), 0);
        assert_eq!(hops_of(&json!({ "text": "hi", "hops": "two" })), 0);
        assert_eq!(hops_of(&json!({ "text": "hi", "hops": -1 })), 0);
        assert_eq!(hops_of(&json!({ "text": "hi", "hops": 1 })), 1);
    }

    #[test]
    fn a_hired_ask_never_hires() {
        assert!(may_forward(0), "a node may hire once");
        assert!(!may_forward(1), "an ask already hired once may not hire again");
        assert!(!may_forward(7));
        assert_eq!(outbound_hops(None), 0, "an originated ask starts at zero");
        assert_eq!(outbound_hops(Some(0)), 1, "forwarding increments");
        assert_eq!(outbound_hops(Some(u32::MAX)), u32::MAX, "no overflow");
    }

    #[test]
    fn a_forged_hop_count_cannot_become_not_serving() {
        let _guard = CELL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // The regression: `hops` clamped to u32::MAX, which was also the in-band
        // sentinel for "this process originated the ask". A wire value of
        // 4294967295 round-tripped back to None and handed the forger a fresh
        // hop budget. Both halves are closed — the clamp, and the sentinel.
        for forged in [u32::MAX as u64, u32::MAX as u64 + 1, u64::MAX, 9_999_999] {
            let h = hops_of(&json!({ "text": "hi", "hops": forged }));
            assert_eq!(h, HOPS_CLAMP, "wire {forged} must clamp below any sentinel");
            assert!(!may_forward(h), "a forged hop count must not be forwardable");
            set_serving_hops(Some(h));
            assert_eq!(
                serving_hops(),
                Some(h),
                "wire {forged} must not read back as `not serving`"
            );
            set_serving_hops(None);
        }
    }

    #[test]
    fn serving_hops_cell_round_trips() {
        let _guard = CELL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(serving_hops(), None, "idle process is not serving");
        set_serving_hops(Some(0));
        assert_eq!(serving_hops(), Some(0));
        set_serving_hops(Some(1));
        assert_eq!(serving_hops(), Some(1));
        set_serving_hops(Some(u32::MAX));
        assert_eq!(
            serving_hops(),
            Some(u32::MAX),
            "no u32 value may double as `not serving`"
        );
        set_serving_hops(None);
        assert_eq!(serving_hops(), None);
    }

    // ── 2. rate limit ──────────────────────────────────────────────────────

    #[test]
    fn requester_key_is_the_pair_of_inbox_and_declared_id() {
        assert_eq!(
            requester_key(Some("kannaka-prime"), Some("_INBOX.req.4242.deadbeef.17")),
            "inbox:_INBOX.req.4242+from:kannaka-prime"
        );
        // Neither half alone is an identity, so neither half alone is the key.
        assert_eq!(
            requester_key(Some("  "), Some("_INBOX.req.4242.cafe.18")),
            "inbox:_INBOX.req.4242+from:-"
        );
        assert_eq!(
            requester_key(Some("?"), Some("_INBOX.req.4242.cafe.18")),
            "inbox:_INBOX.req.4242+from:-",
            "the `?` placeholder is not an identity"
        );
        assert_eq!(
            requester_key(Some("a"), Some("_INBOX.req.4242.other.19")),
            requester_key(Some("a"), Some("_INBOX.req.4242.another.20")),
            "two requests from one process share an inbox prefix"
        );
        assert_ne!(
            requester_key(Some("a"), Some("_INBOX.req.4242.x.1")),
            requester_key(Some("a"), Some("_INBOX.req.9999.x.1")),
            "a different process is a different requester"
        );
    }

    #[test]
    fn claiming_another_peers_name_cannot_spend_its_quota() {
        // Keying on `from` alone was not merely evadable, it was AIMABLE: three
        // asks declaring `from = "kannaka-prime"` exhausted that peer's bucket.
        // The pair means a caller can only exhaust the bucket it actually owns.
        let victim_inbox = "_INBOX.req.1111.aaaa.1";
        let attacker_inbox = "_INBOX.req.2222.bbbb.1";
        let mut rl = ServeRateLimiter::new(3, 1000);

        for i in 0..3 {
            let forged = requester_key(Some("kannaka-prime"), Some(attacker_inbox));
            assert!(rl.check(&forged, None, 500).is_allow(), "forged ask {i}");
        }
        // The attacker has spent only its own bucket.
        assert!(
            !rl.check(
                &requester_key(Some("kannaka-prime"), Some(attacker_inbox)), None,
                500
            )
            .is_allow(),
            "the attacker must exhaust itself"
        );
        // The peer whose name was claimed is untouched.
        let victim = requester_key(Some("kannaka-prime"), Some(victim_inbox));
        for i in 0..3 {
            assert!(
                rl.check(&victim, None, 500).is_allow(),
                "the honest peer's ask {i} must still be answered"
            );
        }
    }

    #[test]
    fn a_reply_is_only_ever_sent_to_an_inbox() {
        // `reply_to` is caller-chosen, and a serving node authenticates with
        // publish `>` while anon is denied KANNAKA.work.> / KANNAKA.inbox.> and
        // the JetStream admin subjects. Reflecting through this handler must not
        // become a way to emit onto subjects the caller may not publish to.
        for ok in ["_INBOX.req.1.2.3", "_INBOX.x", "_INBOX.reqm.9.a.b"] {
            assert!(is_valid_reply_inbox(ok), "should be accepted: {ok}");
        }
        for bad in [
            // The subjects anon is DENIED publish on come first: if this guard
            // ever weakens, the failure should name the privileged reflection,
            // not an empty string.
            "KANNAKA.work.render",
            "KANNAKA.inbox.someone",
            "$JS.API.STREAM.DELETE.KANNAKA",
            "KANNAKA.ask.broadcast",
            "",
            "_INBOX.",
            "_INBOX.>",
            "_INBOX.*.x",
            "_INBOX.a b",
            "_INBOX.a\r\nPUB evil 0",
            " _INBOX.a",
        ] {
            assert!(!is_valid_reply_inbox(bad), "should be refused: {bad:?}");
        }
    }

    /// A requester on a broker with per-user inbox prefixes names
    /// `_INBOX_<user>.<…>`. That is still only ever an inbox.
    #[test]
    fn a_per_user_inbox_is_an_inbox_and_nothing_else_is() {
        for ok in [
            "_INBOX_serve.req.1.2.3",
            "_INBOX_anon.js.9.a.b",
            "_INBOX_mail-0xscada-qe.reqm.9.a.b",
            "_INBOX_pass_5741565842.x",
        ] {
            assert!(is_valid_reply_inbox(ok), "should be accepted: {ok}");
            assert!(inbox_identity(ok).starts_with("_INBOX_"), "{ok}");
        }
        let too_long = format!("_INBOX_{}.x", "a".repeat(65));
        for bad in [
            "_INBOX_.x",
            "_INBOX_serve",
            "_INBOX_serve.",
            "_INBOX_serve.>",
            "_INBOX_*.x",
            "_INBOX_a>b.x",
            "_INBOX_a b.x",
            "_INBOXserve.x",
            "_INBOX-serve.x",
            "X_INBOX_serve.x",
            "KANNAKA._INBOX_serve.x",
            "_INBOX_serve.a\r\nPUB evil 0",
            too_long.as_str(),
        ] {
            assert!(!is_valid_reply_inbox(bad), "should be refused: {bad:?}");
        }
    }

    #[test]
    fn per_requester_limit_refuses_and_logs_once_per_window() {
        let mut rl = ServeRateLimiter::new(3, 100);
        for i in 0..3 {
            assert!(rl.check("from:a", None, 1000).is_allow(), "ask {i} should pass");
        }
        match rl.check("from:a", None, 1000) {
            RateDecision::Requester { limit, first_in_window, .. } => {
                assert_eq!(limit, 3);
                assert!(first_in_window, "the first refusal in a window is logged");
            }
            other => panic!("expected a per-requester refusal, got {other:?}"),
        }
        match rl.check("from:a", None, 1000) {
            RateDecision::Requester { first_in_window, .. } => {
                assert!(!first_in_window, "later refusals must not log again");
            }
            other => panic!("expected a per-requester refusal, got {other:?}"),
        }
        // A different requester is unaffected by the first one's exhaustion.
        assert!(rl.check("from:b", None, 1000).is_allow());
        // ...and the window rolls.
        assert!(rl.check("from:a", None, 1000 + WINDOW_SECS).is_allow());
    }

    #[test]
    fn the_global_ceiling_holds_when_a_caller_rotates_identity() {
        let mut rl = ServeRateLimiter::new(2, 5);
        // Five asks, each under a fresh identity and each reaching the model:
        // the per-requester limit never fires, and the global ceiling is the
        // only thing standing.
        for i in 0..5 {
            assert!(rl.check(&format!("from:sock{i}"), None, 1000).is_allow(), "ask {i}");
            rl.commit_global(1000);
        }
        match rl.check("from:sock99", None, 1000) {
            RateDecision::Global { limit, first_in_window, .. } => {
                assert_eq!(limit, 5);
                assert!(first_in_window);
            }
            other => panic!("expected a global refusal, got {other:?}"),
        }
        assert!(
            !rl.check("from:honest", None, 1000).is_allow(),
            "the global ceiling is global — an honest caller waits too"
        );
        assert!(rl.check("from:honest", None, 1000 + WINDOW_SECS).is_allow());
    }

    #[test]
    fn asks_that_never_reach_the_model_do_not_consume_global_budget() {
        // The outage the earlier revision created: `swarm serve` decides whether
        // to answer a broadcast with a resonance gate AFTER the limiter runs, and
        // anon may publish KANNAKA.ask.broadcast. If passing `check` spent the
        // hourly ceiling, a stranger publishing ~30-byte non-resonant asks — every
        // one dropped by that gate, none of them costing a token — would take the
        // public ask_kannaka off the air at one publish every twelve seconds.
        let mut rl = ServeRateLimiter::new(u32::MAX, 5);
        for i in 0..500 {
            assert!(
                rl.check(&format!("from:flood{i}"), None, 1000).is_allow(),
                "non-resonant ask {i} passes the limiter"
            );
            // ...and is then dropped by the resonance gate. No commit_global.
        }
        assert_eq!(
            rl.global_committed(),
            0,
            "an ask that never reached the model must not have spent the ceiling"
        );
        // The product is still on the air for everybody.
        for i in 0..5 {
            assert!(rl.check("from:honest", None, 1000).is_allow(), "honest ask {i}");
            rl.commit_global(1000);
        }
        assert!(
            !rl.check("from:honest", None, 1000).is_allow(),
            "and the ceiling still bounds what actually spends"
        );
    }

    #[test]
    fn a_refusal_says_something_polite() {
        let mut rl = ServeRateLimiter::new(1, 10);
        assert!(rl.check("from:a", None, 0).is_allow());
        let d = rl.check("from:a", None, 0);
        let text = d.refusal_text().expect("a refusal must have something to say");
        assert!(text.contains("rate limited"), "{text}");
        assert!(!text.contains("from:a"), "a refusal is not a reconnaissance surface: {text}");
        assert_eq!(RateDecision::Allow.refusal_text(), None);
    }

    /// Two askers from two calling processes, the way `serve` keys them.
    fn asker(name: &str) -> String {
        requester_key(Some(name), Some(&format!("_INBOX.req.{}.x.1", name.len())))
    }

    #[test]
    fn a_listed_name_gets_its_own_number_and_everybody_else_the_common_one() {
        let mut rl = ServeRateLimiter::new(60, 10_000).with_per_name("city-private=300");
        assert_eq!(rl.per_name(), ["city-private=300"]);
        assert!(rl.per_name_ignored().is_empty());

        let (city, other) = (asker("city-private"), asker("kannaka-prime"));
        for i in 0..300 {
            assert!(rl.check(&city, Some("city-private"), 1000).is_allow(), "city-private ask {i}");
        }
        match rl.check(&city, Some("city-private"), 1000) {
            RateDecision::Requester { limit, .. } => assert_eq!(limit, 300),
            other => panic!("expected a per-requester refusal, got {other:?}"),
        }
        let d = rl.check(&city, Some("city-private"), 1000);
        assert_eq!(
            d.refusal_text().as_deref(),
            Some("rate limited: this node answers at most 300 asks per requester per hour. Try again later."),
            "the sentence names the number that applied"
        );

        for i in 0..60 {
            assert!(rl.check(&other, Some("kannaka-prime"), 1000).is_allow(), "other ask {i}");
        }
        match rl.check(&other, Some("kannaka-prime"), 1000) {
            RateDecision::Requester { limit, .. } => assert_eq!(limit, 60),
            other => panic!("expected a per-requester refusal, got {other:?}"),
        }
        // No name declared: the common number.
        for i in 0..60 {
            assert!(rl.check("inbox:_INBOX.req.9+from:-", None, 1000).is_allow(), "nameless ask {i}");
        }
        assert!(!rl.check("inbox:_INBOX.req.9+from:-", None, 1000).is_allow());
    }

    #[test]
    fn a_name_that_only_contains_a_listed_one_stays_at_the_common_number() {
        let near = [
            "xcity-private",
            "city-private2",
            "city-private ",
            " city-private",
            "City-Private",
            "city",
            "city-private=300",
            "from:city-private",
            "",
            "?",
        ];
        let mut rl = ServeRateLimiter::new(60, 10_000).with_per_name("city-private=300");
        for name in near {
            assert_eq!(rl.limit_for(Some(name)), 60, "{name:?}");
            // Its own bucket each, so only the number is under test.
            let key = format!("test-bucket:{name}");
            for i in 0..60 {
                assert!(rl.check(&key, Some(name), 1000).is_allow(), "{name:?} ask {i}");
            }
            match rl.check(&key, Some(name), 1000) {
                RateDecision::Requester { limit, .. } => assert_eq!(limit, 60, "{name:?}"),
                other => panic!("{name:?}: expected a per-requester refusal, got {other:?}"),
            }
        }
        // The key is never searched: a key that spells the listed name, asked
        // under another declared name, gets the common number.
        let key = requester_key(Some("city-private"), Some("_INBOX.req.5.x.1"));
        assert!(key.contains("city-private"));
        for _ in 0..60 {
            assert!(rl.check(&key, Some("someone-else"), 1000).is_allow());
        }
        assert!(!rl.check(&key, Some("someone-else"), 1000).is_allow());
        assert!(!rl.check(&key, None, 1000).is_allow());
        assert_eq!(rl.limit_for(Some("city-private")), 300, "control: the whole name does match");
    }

    #[test]
    fn the_total_still_stops_a_listed_name_and_everybody_else() {
        let mut rl = ServeRateLimiter::new(60, 600).with_per_name("city-private=300");
        let (city, other) = (asker("city-private"), asker("kannaka-prime"));
        // Two calling processes under the listed name spend the whole total.
        let second = requester_key(Some("city-private"), Some("_INBOX.req.777.x.1"));
        for key in [&city, &second] {
            for i in 0..300 {
                assert!(rl.check(key, Some("city-private"), 1000).is_allow(), "ask {i}");
                rl.commit_global(1000);
            }
        }
        assert_eq!(rl.global_committed(), 600);
        for (key, from) in [(&city, "city-private"), (&other, "kannaka-prime")] {
            match rl.check(key, Some(from), 1000) {
                RateDecision::Global { limit, .. } => assert_eq!(limit, 600, "{from}"),
                other => panic!("{from}: expected a refusal by the total, got {other:?}"),
            }
        }
        assert!(rl.check(&other, Some("kannaka-prime"), 1000 + WINDOW_SECS).is_allow());
    }

    #[test]
    fn a_bad_entry_in_the_per_name_list_is_ignored_and_the_rest_counts() {
        let (limits, ignored) = per_name_limits(
            " city-private = 300 , zero=0, word=many, =5, noequals, neg=-1, big=4294967296, ?=9, ,other=7,other=8",
        );
        assert_eq!(limits.len(), 2, "{limits:?}");
        assert_eq!(limits.get("city-private"), Some(&300));
        assert_eq!(limits.get("other"), Some(&8), "a name given twice keeps its last number");
        assert_eq!(ignored, ["zero=0", "word=many", "=5", "noequals", "neg=-1", "big=4294967296", "?=9"]);

        let long = format!("{}=5", "n".repeat(MAX_REQUESTER_ID_BYTES + 1));
        assert_eq!(per_name_limits(&long), (HashMap::new(), vec![long.clone()]));
        assert_eq!(per_name_limits(""), (HashMap::new(), vec![]));
        assert_eq!(per_name_limits(" , "), (HashMap::new(), vec![]));

        // A limiter built from a list with a bad entry still serves: the bad
        // name falls back to the common number, it is not refused.
        let mut rl = ServeRateLimiter::new(2, 100).with_per_name("zero=0,city-private=3");
        assert_eq!(rl.per_name(), ["city-private=3"]);
        assert_eq!(rl.per_name_ignored(), ["zero=0"]);
        assert_eq!(rl.limit_for(Some("zero")), 2);
        assert!(rl.check("k", Some("zero"), 0).is_allow());
        // No list at all is today's behaviour.
        let plain = ServeRateLimiter::new(2, 100);
        assert!(plain.per_name().is_empty());
        assert_eq!(plain.limit_for(Some("city-private")), 2);
    }

    #[test]
    fn a_refusal_can_be_read_by_a_program() {
        // By the requester's own limit, 100 seconds into its window.
        let mut rl = ServeRateLimiter::new(1, 2);
        assert!(rl.check("k", None, 5000).is_allow());
        assert_eq!(RateDecision::Allow.refusal_reply("kannaka-prime"), None);
        assert_eq!(RateDecision::Allow.limited_by(), None);
        assert_eq!(RateDecision::Allow.retry_after_secs(), None);
        let d = rl.check("k", None, 5100);
        assert_eq!(
            d.refusal_reply("kannaka-prime"),
            Some(json!({
                "from": "kannaka-prime",
                "error": "rate limited: this node answers at most 1 asks per requester per hour. Try again later.",
                "refused": "limit",
                "limited_by": "requester",
                "retry_after_secs": WINDOW_SECS - 100,
            }))
        );
        // The last second of the window still says one second, never zero.
        assert_eq!(rl.check("k", None, 5000 + WINDOW_SECS - 1).retry_after_secs(), Some(1));
        // The first second says the whole window.
        assert!(rl.check("fresh", None, 7000).is_allow());
        assert_eq!(rl.check("fresh", None, 7000).retry_after_secs(), Some(WINDOW_SECS));
        // ...and after it the ask is answered again.
        assert!(rl.check("k", None, 5000 + WINDOW_SECS).is_allow());

        // By the total, whose window is the node's own and not the requester's.
        let mut rl = ServeRateLimiter::new(60, 2);
        for now in [10_000, 10_500] {
            assert!(rl.check("a", None, now).is_allow());
            rl.commit_global(now);
        }
        let d = rl.check("b", None, 11_000);
        assert_eq!(
            d.refusal_reply("kannaka-prime"),
            Some(json!({
                "from": "kannaka-prime",
                "error": "rate limited: this node answers at most 2 asks per hour in total. Try again later.",
                "refused": "limit",
                "limited_by": "total",
                "retry_after_secs": WINDOW_SECS - 1000,
            }))
        );
        // Every refusal, at any second of a window, is within the window.
        let mut rl = ServeRateLimiter::new(1, 1000);
        assert!(rl.check("k", None, 20_000).is_allow());
        for now in 20_000..20_000 + WINDOW_SECS {
            let secs = rl.check("k", None, now).retry_after_secs().expect("a refusal");
            assert!((1..=WINDOW_SECS).contains(&secs), "{secs} at {now}");
            assert_eq!(now + secs, 20_000 + WINDOW_SECS, "it names the second the window ends");
        }
    }

    #[test]
    fn an_oversized_id_is_stored_as_a_bounded_hash() {
        // `from` comes off the wire and the broker's max_payload is 64MB, so the
        // id is attacker-SIZED, not just attacker-chosen. Counting entries would
        // pass while the map held gigabytes.
        let huge = "A".repeat(900_000);
        let key = requester_key(Some(&huge), None);
        assert!(
            key.len() <= MAX_REQUESTER_KEY_BYTES,
            "a 900KB id produced a {}-byte key",
            key.len()
        );
        assert!(id_is_oversized(&huge));
        assert!(!id_is_oversized("kannaka-prime"));
        // A hash, not a truncation: one caller must not be able to land in
        // another's bucket by sharing a prefix.
        let sibling = format!("{huge}-different-tail");
        assert_ne!(
            requester_key(Some(&huge), None),
            requester_key(Some(&sibling), None),
            "two long ids must stay two buckets"
        );
        assert_eq!(
            requester_key(Some(&huge), None),
            requester_key(Some(&huge), None),
            "and the same id must stay one bucket"
        );
        // Short ids are untouched, so the log stays readable.
        assert_eq!(
            requester_key(Some("kannaka-prime"), Some("_INBOX.req.7.a.b")),
            "inbox:_INBOX.req.7+from:kannaka-prime"
        );
        // The inbox fallback is bounded the same way — its tokens are wire-sized too.
        let huge_inbox = format!("_INBOX.req.{}", "9".repeat(900_000));
        assert!(requester_key(None, Some(&huge_inbox)).len() <= MAX_REQUESTER_KEY_BYTES);
    }

    #[test]
    fn identity_rotation_cannot_grow_the_limiter_beyond_a_byte_bound() {
        // Global ceiling above the tracking cap so the map, not the ceiling, is
        // what this test exercises.
        let mut rl = ServeRateLimiter::new(1, u32::MAX);
        // Fill it the way an attacker would: one huge distinct id per ask.
        let pad = "Z".repeat(4096);
        for i in 0..MAX_TRACKED_REQUESTERS {
            let key = requester_key(Some(&format!("{pad}{i}")), None);
            assert!(rl.check(&key, None, 1000).is_allow(), "ask {i}");
        }
        assert_eq!(rl.tracked(), MAX_TRACKED_REQUESTERS);
        // BYTES, not entries — the check has to be as strong as the thing it
        // checks. 4096 ids of 4KB each would be 16MiB retained; hashed, it is
        // two orders of magnitude less.
        let bytes = rl.tracked_bytes();
        assert!(
            bytes <= MAX_TRACKED_REQUESTERS * MAX_REQUESTER_KEY_BYTES,
            "limiter retained {bytes} bytes, over the {} byte bound",
            MAX_TRACKED_REQUESTERS * MAX_REQUESTER_KEY_BYTES
        );
        assert!(
            bytes < 4096 * MAX_TRACKED_REQUESTERS / 8,
            "retained {bytes} bytes — the cap is not actually bounding the keys"
        );
    }

    #[test]
    fn identity_rotation_cannot_grow_the_limiter_without_bound() {
        // Global ceiling above the tracking cap so the map, not the ceiling, is
        // what this test exercises.
        let mut rl = ServeRateLimiter::new(1, u32::MAX);
        for i in 0..MAX_TRACKED_REQUESTERS {
            assert!(rl.check(&format!("from:s{i}"), None, 1000).is_allow(), "ask {i}");
        }
        assert_eq!(rl.tracked(), MAX_TRACKED_REQUESTERS);
        // #1124: a new caller is served, not locked out, and the map stays bounded.
        assert!(rl.check("from:one-too-many", None, 1001).is_allow(), "a new caller must not be locked out by a full map");
        assert_eq!(rl.tracked(), MAX_TRACKED_REQUESTERS, "eviction keeps the map at its cap");
        // An hour later the stale entries are reclaimed and the node serves again.
        assert!(rl.check("from:later", None, 1000 + WINDOW_SECS).is_allow());
    }

    // #1124: the flood evicts its own oldest buckets, not a newer caller's.
    #[test]
    fn a_full_map_evicts_the_oldest_bucket() {
        let mut rl = ServeRateLimiter::new(1, u32::MAX);
        assert!(rl.check("from:early", None, 1000).is_allow());
        for i in 0..MAX_TRACKED_REQUESTERS - 2 {
            assert!(rl.check(&format!("from:flood{i}"), None, 1100).is_allow());
        }
        assert!(rl.check("from:honest", None, 1200).is_allow());
        assert!(!rl.check("from:honest", None, 1200).is_allow(), "control: the per-requester limit holds");
        assert_eq!(rl.tracked(), MAX_TRACKED_REQUESTERS);

        assert!(rl.check("from:newcomer", None, 1300).is_allow());
        assert!(!rl.requesters.contains_key("from:early"), "the oldest bucket is the one evicted");
        assert!(!rl.check("from:honest", None, 1300).is_allow(), "a newer caller's spent bucket is kept, not reset");
    }

    #[test]
    fn a_backwards_clock_does_not_freeze_a_bucket() {
        let mut rl = ServeRateLimiter::new(1, 10);
        assert!(rl.check("from:a", None, 10_000).is_allow());
        assert!(!rl.check("from:a", None, 10_000).is_allow());
        assert!(rl.check("from:a", None, 9_000).is_allow(), "a clock jump back rolls the window");
    }

    // ── 4. spend posture ───────────────────────────────────────────────────

    #[test]
    fn a_keyed_provider_with_no_ceiling_is_unbounded() {
        let mut c = llm("anthropic", "claude-sonnet-5", "");
        assert_eq!(spend_posture(&c, true), SpendPosture::Unbounded);
        assert!(spend_posture(&c, true).is_unbounded());
        // ...and a declared ceiling settles it.
        c.max_usd_per_day = Some(2.0);
        assert!(matches!(spend_posture(&c, true), SpendPosture::Capped { .. }));
        c.max_usd_per_day = Some(0.0);
        assert_eq!(
            spend_posture(&c, true),
            SpendPosture::Unbounded,
            "a ceiling of zero is not a ceiling"
        );
        c.max_usd_per_day = None;
        c.externally_capped = true;
        assert!(matches!(spend_posture(&c, true), SpendPosture::Capped { .. }));
    }

    #[test]
    fn prime_on_a_capped_remote_gateway_is_not_unbounded() {
        // The live kannaka-prime config, EXACTLY as it upgrades: the new
        // `externally_capped` field defaults to false, so nothing in the file
        // has changed. It must not draw the loud banner — prime is the one node
        // everybody watches, and a false alarm there is how a banner stops being
        // read. A gateway the operator interposed is evidence of a budget.
        let mut c = llm("openai", "kannaka-claude-haiku", "https://ninja-portal.com/v1");
        assert!(!c.externally_capped, "the field is new — prime upgrades with it unset");
        match spend_posture(&c, true) {
            SpendPosture::UndeclaredGateway { base_url } => {
                assert_eq!(base_url, "https://ninja-portal.com/v1");
            }
            other => panic!("expected UndeclaredGateway, got {other:?}"),
        }
        assert!(
            !spend_posture(&c, true).is_unbounded(),
            "prime must not draw the vendor-direct banner"
        );
        assert!(
            spend_posture(&c, true).declares_no_ceiling(),
            "it still has not declared one here, and the notice must say so"
        );
        // Once the operator sets the flag, it is settled outright.
        c.externally_capped = true;
        match spend_posture(&c, true) {
            SpendPosture::Capped { how } => assert!(how.contains("externally_capped"), "{how}"),
            other => panic!("expected Capped, got {other:?}"),
        }
        assert!(!spend_posture(&c, true).declares_no_ceiling());
    }

    #[test]
    fn a_vendor_direct_key_still_gets_the_loud_banner() {
        // The gateway carve-out must not swallow the plain case it exists beside.
        for base in ["", "https://api.anthropic.com", "https://api.openai.com/v1"] {
            let c = llm(
                if base.contains("openai") { "openai" } else { "anthropic" },
                "m",
                base,
            );
            assert_eq!(
                spend_posture(&c, true),
                SpendPosture::Unbounded,
                "a vendor-direct key with no ceiling is the plain #932 exposure: {base:?}"
            );
        }
        assert!(is_vendor_api_host(""));
        assert!(is_vendor_api_host("https://API.OpenAI.com/v1"));
        assert!(!is_vendor_api_host("https://ninja-portal.com/v1"));
        assert!(!is_vendor_api_host("https://api.openai.com.evil.example/v1"));
    }

    #[test]
    fn a_local_brain_never_warns() {
        // The installer writes provider = "openai" for the local Ollama brain,
        // so the base URL has to be what decides. `declares_no_ceiling` is the
        // assertion, not `is_unbounded`: a local node must draw NEITHER notice.
        let local_openai = llm("openai", "kannaka-brain", "http://localhost:11434/v1");
        assert!(!spend_posture(&local_openai, true).declares_no_ceiling());
        assert!(!spend_posture(&llm("ollama", "kannaka-brain", ""), true).declares_no_ceiling());
        assert!(!spend_posture(&llm("none", "", ""), true).declares_no_ceiling());
        assert!(!spend_posture(&llm("", "", ""), false).declares_no_ceiling());
        assert!(
            !spend_posture(&llm("anthropic", "claude-sonnet-5", ""), false).declares_no_ceiling(),
            "no key means nothing to spend"
        );
    }

    #[test]
    fn local_base_urls_are_recognised() {
        for u in [
            "http://localhost:11434",
            "https://127.0.0.1/v1",
            "http://127.0.0.53:11434/v1",
            "http://[::1]:11434/v1",
            "http://0.0.0.0:8080",
            "http://host.docker.internal:11434",
            "localhost:11434",
        ] {
            assert!(is_local_base_url(u), "should be local: {u}");
        }
        for u in [
            "",
            "https://ninja-portal.com/v1",
            "https://api.openai.com/v1",
            "http://10.30.0.20:11434/v1",
            "http://localhost.evil.example/v1",
            "http://notlocalhost/v1",
        ] {
            assert!(!is_local_base_url(u), "should NOT be local: {u}");
        }
    }

    #[test]
    fn only_a_listed_id_can_leave_a_directed_ask_unkept() {
        let ids = unkept_from_value(Some(" city-private , ,other ".into()));
        assert_eq!(ids, ["city-private", "other"]);
        let none = serde_json::json!({ "text": "q", "keep": "none" });
        assert_eq!(ask_is_kept(&none, "city-private", false, &ids), Ok(false));

        // No field: kept, whoever asks and however.
        let plain = serde_json::json!({ "text": "q" });
        assert_eq!(ask_is_kept(&plain, "city-private", false, &ids), Ok(true));
        assert_eq!(ask_is_kept(&plain, "?", true, &[]), Ok(true));

        // Refused, never quietly kept.
        assert!(ask_is_kept(&none, "city-private", true, &ids).is_err());
        for from in ["?", "", "city", "city-private2", "City-Private"] {
            assert!(ask_is_kept(&none, from, false, &ids).is_err(), "{from}");
        }
        assert!(ask_is_kept(&none, "city-private", false, &unkept_from_value(None)).is_err());
        assert!(ask_is_kept(&none, "", false, &unkept_from_value(Some(" , ".into()))).is_err());
        for bad in [
            serde_json::json!("None"),
            serde_json::json!("all"),
            serde_json::json!(false),
            serde_json::json!(null),
        ] {
            let req = serde_json::json!({ "text": "q", "keep": bad });
            assert!(ask_is_kept(&req, "city-private", false, &ids).is_err(), "{req}");
        }
    }

    #[test]
    fn seats_are_named_or_the_check_says_it_failed() {
        use serde_json::json;
        let subject = "KANNAKA.ask.a";
        let conn = |user: &str, subs: &[&str]| json!({ "authorized_user": user, "subscriptions": subs.len(), "subscriptions_list": subs });
        let connz = json!({ "total": 6, "connections": [
            conn("serve", &["KANNAKA.ask.a"]),
            conn("bridge", &["x.y", "KANNAKA.ask.>"]),
            conn("bridge", &["KANNAKA.>"]),
            conn("all", &[">"]),
            conn("deaf", &["KANNAKA.ask", "KANNAKA.ask.a.b", "KANNAKA.*", "KANNAKA.ask.b"]),
            { "authorized_user": "idle", "subscriptions": 0 },
        ]});
        let routez = json!({ "num_routes": 1, "routes": [{ "remote_name": "two", "subscriptions": 1, "subscriptions_list": ["x"] }] });
        let jsz = json!({ "streams": 1, "account_details": [{ "stream_detail": [{ "name": "S", "config": { "subjects": ["KANNAKA.events.>"] } }] }] });
        assert_eq!(seats_hearing(&connz, &routez, &jsz, subject, "serve").unwrap(), ["all", "bridge"]);

        let far = json!({ "num_routes": 1, "routes": [{ "remote_name": "two", "subscriptions": 1, "subscriptions_list": ["KANNAKA.*.a"] }] });
        let keeps = json!({ "streams": 1, "account_details": [{ "stream_detail": [{ "name": "S", "config": { "subjects": ["KANNAKA.>"] } }] }] });
        let got = seats_hearing(&connz, &far, &keeps, subject, "serve").unwrap();
        assert!(got.contains(&"a seat on two".to_string()) && got.contains(&"the stream S (which stores it)".to_string()), "{got:?}");
        let nameless = json!({ "total": 1, "connections": [{ "subscriptions": 1, "subscriptions_list": [">"] }] });
        assert_eq!(seats_hearing(&nameless, &routez, &jsz, subject, "").unwrap(), ["a seat without a name"]);

        // Anything the pages leave open is a failed check, not a shorter list.
        let cut = json!({ "total": 7, "connections": connz["connections"] });
        let unlisted = json!({ "total": 1, "connections": [{ "authorized_user": "u", "subscriptions": 3 }] });
        let far_unlisted = json!({ "num_routes": 1, "routes": [{ "remote_name": "two", "subscriptions": 9 }] });
        let far_cut = json!({ "num_routes": 2, "routes": routez["routes"] });
        let stream_cut = json!({ "streams": 2, "account_details": jsz["account_details"] });
        for (c, r, j) in [
            (&cut, &routez, &jsz),
            (&unlisted, &routez, &jsz),
            (&connz, &far_unlisted, &jsz),
            (&connz, &far_cut, &jsz),
            (&connz, &routez, &stream_cut),
            (&json!({}), &routez, &jsz),
            (&connz, &json!({}), &jsz),
            (&connz, &routez, &json!({})),
        ] {
            assert_eq!(seats_hearing(c, r, j, subject, "serve"), None);
        }
        assert_eq!(seats_hearing_now("http://10.0.0.1:8222", subject, "serve"), None);
        assert_eq!(seats_hearing_now("", subject, "serve"), None);
    }

    #[test]
    fn a_blocked_seat_keeps_its_name_and_shows_the_date() {
        let names = || vec!["a".to_string(), "ab".to_string(), "a seat on two".to_string()];
        assert_eq!(
            mark_blocked(names(), " 2026-12-27  a, zz ,"),
            ["a (blocked by rule, as checked 2026-12-27)", "ab", "a seat on two"]
        );
        for odd in ["", "a,ab", "2026-12-27", "27.12.2026 a", "2026-13-40 a", "2026-1-2 a", "yes a"] {
            assert_eq!(mark_blocked(names(), odd), names(), "{odd}");
        }
    }

    #[test]
    fn the_unkept_line_says_what_the_mark_does_not_cover() {
        let ab = ["a".to_string(), "b".to_string()];
        let line = unkept_line(Some(&ab), None);
        assert!(line.contains("to the question when checked: a, b. Listening for your answer when checked: not checked."), "{line}");
        assert!(line.starts_with(UNKEPT_START) && !line.contains('\n') && !line.contains("  "), "{line}");
        assert!(unkept_line(None, Some(&[])).contains("question when checked: not checked. Listening for your answer when checked: none found besides your own sign-in, which your serve and your city loop share."));
    }
}
